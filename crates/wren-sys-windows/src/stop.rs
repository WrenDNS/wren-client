// SPDX-License-Identifier: AGPL-3.0-or-later
//! The stop event on Windows (design section 5.3): the named event `Local\Wren.Stop`, with an access
//! list that lets only the user, SYSTEM and Administrators signal it. A second instance or the
//! installer signals it; the tray waits on it. If an event of that name already exists and its owner
//! is not this user, the tray does not use it and reports a refusal (the installer then ends the
//! process instead). The design names only the owner; this module takes the stricter reading: an
//! existing event is used only when its owner, its access list and its integrity label are the ones
//! the tray's own event gets, so that no one the designed list keeps out can signal the tray through
//! an event another program made first. Each `unsafe` block is one call, with a SAFETY comment.

use std::ffi::c_void;
use std::io;
use std::iter::once;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree, SetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, SYNCHRONIZE};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};

use crate::security::current_user_sid;

/// The name of the stop event in the user's session (design section 6).
pub const STOP_NAME: &str = r"Local\Wren.Stop";

/// The access list of the stop event as a security descriptor string (design 5.3): full rights to
/// SYSTEM and Administrators, and to the user only the right to signal and wait on the event. No
/// other principal gets a right. `user_sid` is the user's SID in string form. The owner is named in the
/// list as the user: an elevated process would otherwise own the event as the Administrators group, and
/// then its own watcher, the installer's check and a second start would all refuse it as not the user's
/// (design 5.3: "its owner is the user").
pub fn stop_sddl(user_sid: &str) -> String {
    // GA: generic all. 0x00100002 is SYNCHRONIZE plus EVENT_MODIFY_STATE, the signal and wait rights.
    format!("O:{user_sid}D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;{user_sid})")
}

/// A stop event this process holds or uses.
#[derive(Debug)]
pub struct StopEvent {
    handle: OwnedHandle,
}

/// Wide text with a terminating zero, for the wide-character calls.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

/// The user's SID as text, `S-1-...`. `None` when it cannot be read.
fn user_sid_text() -> Option<String> {
    let sid = current_user_sid()?;
    let mut text: *mut u16 = null_mut();
    // SAFETY: `sid` is a valid SID for the call, and `text` is written by it with memory the system
    // allocates with `LocalAlloc`, freed once below.
    let ok = unsafe { ConvertSidToStringSidW(sid.as_ptr() as PSID, &mut text) };
    if ok == 0 || text.is_null() {
        return None;
    }
    let mut len = 0_usize;
    // SAFETY: `text` is a NUL-terminated string from the call, read only up to its terminator.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the first `len` units are inside the string read above.
    let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: `text` came from `ConvertSidToStringSidW` and is freed once, here.
    unsafe { LocalFree(text.cast::<c_void>() as HLOCAL) };
    Some(out)
}

/// The owner's SID of a kernel object, in binary form. `None` when the system does not give it.
fn object_owner(handle: HANDLE) -> Option<Vec<u8>> {
    let mut owner: PSID = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is live for the call. `owner` and `descriptor` are written by the call with
    // the descriptor memory the system allocates, which is freed below after the owner is copied.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 || owner.is_null() {
        if !descriptor.is_null() {
            // SAFETY: the descriptor came from `GetSecurityInfo`, so it is freed with `LocalFree`.
            unsafe { LocalFree(descriptor as HLOCAL) };
        }
        return None;
    }
    // SAFETY: `owner` points into `descriptor`, which is alive until freed below. The SID's length is
    // read first, and then its bytes are copied out.
    let bytes = unsafe {
        let len = windows_sys::Win32::Security::GetLengthSid(owner) as usize;
        std::slice::from_raw_parts(owner as *const u8, len).to_vec()
    };
    // SAFETY: the descriptor came from `GetSecurityInfo` and is freed once, after the copy.
    unsafe { LocalFree(descriptor as HLOCAL) };
    Some(bytes)
}

/// The parts of an event's security that an existing event must share with the tray's own: the owner,
/// the access list and the integrity label.
const COMPARED: u32 =
    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;

/// The parts `what` of a kernel object's security as security descriptor text, read from the live
/// object. `None` when the system does not give them.
pub(crate) fn security_text(handle: HANDLE, what: u32) -> Option<String> {
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is live for the call. The descriptor is written by the call with memory the
    // system allocates, freed once below.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            what,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 || descriptor.is_null() {
        return None;
    }
    let mut text: *mut u16 = null_mut();
    // SAFETY: the descriptor is valid until freed below; `text` is written by the call with memory
    // freed once below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            what,
            &mut text,
            null_mut(),
        )
    };
    // SAFETY: the descriptor came from `GetSecurityInfo` and is freed once, here.
    unsafe { LocalFree(descriptor as HLOCAL) };
    if ok == 0 || text.is_null() {
        return None;
    }
    let mut len = 0_usize;
    // SAFETY: `text` is a NUL-terminated string from the call, read only up to its terminator.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the first `len` units are inside the string read above.
    let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: `text` came from the conversion and is freed once, here.
    unsafe { LocalFree(text.cast::<c_void>() as HLOCAL) };
    Some(out)
}

/// The security an event of this process gets from `attributes`, as text of the [`COMPARED`] parts.
/// It is read from an event with no name, made for this and closed at once, so the text is what the
/// system holds for such an event and not what this program asked for.
fn own_security(attributes: &SECURITY_ATTRIBUTES) -> Option<String> {
    // SAFETY: `attributes` lives for the call and its descriptor is alive for it. The name is null,
    // so the event has no name and no other process can find it.
    let handle = unsafe { CreateEventW(attributes, 1, 0, null()) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is a new handle from `CreateEventW`, owned by nothing else.
    let model = unsafe { OwnedHandle::from_raw_handle(handle) };
    security_text(model.as_raw_handle() as HANDLE, COMPARED)
}

/// Creates the stop event named `name` for this user, with the access list of [`stop_sddl`]. When an
/// event of that name exists, it is used only when its owner is this user and its security is the
/// one the tray's own event gets; otherwise the answer is `Err("stop-name-not-ours")` and nothing is
/// signalled through it.
pub fn create(name: &str) -> Result<StopEvent, &'static str> {
    let sid = user_sid_text().ok_or("stop-sid")?;
    let sddl = wide(&stop_sddl(&sid));
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `sddl` is NUL-terminated and lives for the call. The descriptor is written by the call
    // with memory freed below.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err("stop-descriptor");
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let text = wide(name);
    let mut answer = Err("stop-create");
    match own_security(&attributes) {
        // The event can vanish between the failed create and the open of the existing one, when its
        // last holder ends at that moment (two starts, one stopping). The create is then tried again.
        Some(own) => {
            for _ in 0..CREATE_TRIES {
                answer = create_once(&attributes, &text, name, &own);
                if !matches!(answer, Err("stop-create")) {
                    break;
                }
            }
        }
        // Without the text to compare with, an existing event cannot be checked, so none is made or
        // used.
        None => answer = Err("stop-descriptor"),
    }
    // SAFETY: the descriptor came from the conversion above and is freed once, here.
    unsafe { LocalFree(descriptor as HLOCAL) };
    answer
}

/// How many times [`create`] tries when the event vanishes between its two steps.
const CREATE_TRIES: u32 = 5;

/// One try of [`create`]: make the event, or use the existing one when it is this user's and has the
/// security `own`, the text of [`own_security`].
fn create_once(
    attributes: &SECURITY_ATTRIBUTES,
    text: &[u16],
    name: &str,
    own: &str,
) -> Result<StopEvent, &'static str> {
    // SAFETY: the error value of this thread is set to 0 first, so a value left by an earlier call
    // cannot be read as "already exists" below.
    unsafe { SetLastError(0) };
    // SAFETY: `attributes` and `text` live for the call; the descriptor in `attributes` is alive for
    // it. A manual-reset event that starts unsignalled.
    let handle = unsafe { CreateEventW(attributes, 1, 0, text.as_ptr()) };
    // The last error is read at once: the calls below may change it.
    // SAFETY: reads the last-error value of this thread, which the call above just set.
    let last_error = unsafe { GetLastError() };
    if !handle.is_null() {
        // SAFETY: `handle` is a new handle from `CreateEventW`, owned by nothing else.
        let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
        if last_error != ERROR_ALREADY_EXISTS {
            return Ok(StopEvent { handle: owned });
        }
        // An event of that name existed and this call got a handle on it: it must be this user's, with
        // the tray's own security.
        return ours(owned, own).ok_or("stop-name-not-ours");
    }
    // The event exists and its access list does not give this user full rights (a second instance of
    // the same user gets only the signal right, by the list above). It is still checked, with the
    // rights an owner has anyway: read the security and signal.
    let existing = open_existing(name).ok_or("stop-create")?;
    ours(existing, own).ok_or("stop-name-not-ours")
}

/// Opens an existing event with the rights to read its owner and to signal it, or `None`.
fn open_existing(name: &str) -> Option<OwnedHandle> {
    let text = wide(name);
    let access = READ_CONTROL | SYNCHRONIZE | EVENT_MODIFY_STATE;
    // SAFETY: `text` is NUL-terminated and lives for the call.
    let handle = unsafe { OpenEventW(access, 0, text.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is a new handle from `OpenEventW`, owned by nothing else.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The event if its owner is this user (design 5.3) and its owner, access list and integrity label
/// are those of the tray's own event (`own`), else `None`. An event of this user with another list or
/// a lower label lets someone signal it whom the designed list keeps out: a program of another user,
/// or a sandboxed program of this user. The handle is kept or dropped with the answer.
fn ours(event: OwnedHandle, own: &str) -> Option<StopEvent> {
    let mine = current_user_sid()?;
    let owner = object_owner(event.as_raw_handle() as HANDLE)?;
    let security = security_text(event.as_raw_handle() as HANDLE, COMPARED)?;
    (owner == mine && security == own).then_some(StopEvent { handle: event })
}

impl StopEvent {
    /// The event's access list as security descriptor text, read from the live object. For tests and
    /// for a check by hand: the list the system holds, not the one this program asked for.
    pub fn access_list_text(&self) -> Option<String> {
        security_text(
            self.handle.as_raw_handle() as HANDLE,
            DACL_SECURITY_INFORMATION,
        )
    }

    /// Whether the event is signalled now. Waits no time.
    pub fn is_set(&self) -> bool {
        // SAFETY: the handle is live for the call (owned by `self`), and the timeout is zero.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle() as HANDLE, 0) == WAIT_OBJECT_0 }
    }

    /// Waits until the event is signalled. Used by the thread that ends the tray on a stop.
    pub fn wait_forever(&self) {
        // SAFETY: the handle is live for the call (owned by `self`); the wait has no timeout.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle() as HANDLE, INFINITE) };
    }
}

/// The security text the tray's own stop event gets for this user (see [`own_security`]), or `None`
/// when it cannot be worked out.
fn own_event_security() -> Option<String> {
    let sid = user_sid_text()?;
    let sddl = wide(&stop_sddl(&sid));
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `sddl` is NUL-terminated and lives for the call. The descriptor is written by the call
    // with memory freed below.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let own = own_security(&attributes);
    // SAFETY: the descriptor came from the conversion above and is freed once, here.
    unsafe { LocalFree(descriptor as HLOCAL) };
    own
}

/// Opens the stop event named `name` for a wait only, when it exists and is a tray's own: this user
/// owns it, and its access list and integrity label are those of the tray's event (the rule of
/// [`create`]). An event another program made under the name is not a stop: a signalled one would end
/// the watcher after a crash of the tray, in place of the restart (design 5.1). The event is never
/// created here, so a watcher that looks at it leaves nothing behind.
fn open_for_wait(name: &str) -> Option<OwnedHandle> {
    let own = own_event_security()?;
    let text = wide(name);
    // SAFETY: `text` is NUL-terminated and lives for the call.
    let handle = unsafe { OpenEventW(READ_CONTROL | SYNCHRONIZE, 0, text.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is a new handle from `OpenEventW`, owned by nothing else.
    let event = unsafe { OwnedHandle::from_raw_handle(handle) };
    ours(event, &own).map(|event| event.handle)
}

/// Whether the event named `name` exists, is a tray's own and is signalled now. Waits no time; an
/// event that does not exist, or that another program made, is not signalled.
pub fn is_signalled(name: &str) -> bool {
    open_for_wait(name).is_some_and(|event| {
        // SAFETY: the handle is live for the call (owned by `event`); the timeout is zero.
        unsafe { WaitForSingleObject(event.as_raw_handle() as HANDLE, 0) == WAIT_OBJECT_0 }
    })
}

/// Waits up to `wait` for the event named `name` to be signalled. Returns true when it was. When the
/// event does not exist or is not a tray's own, the wait is a plain sleep and the answer is false (the
/// watcher then starts the tray again after its wait).
pub fn wait_named(name: &str, wait: std::time::Duration) -> bool {
    let Some(event) = open_for_wait(name) else {
        std::thread::sleep(wait);
        return false;
    };
    let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: the handle is live for the call (owned by `event`).
    unsafe { WaitForSingleObject(event.as_raw_handle() as HANDLE, millis) == WAIT_OBJECT_0 }
}

/// Signals the stop event named `name`, when it exists and this process may signal it. Used by a
/// second instance and by the tests; the installer does its own checks (design 5.3).
pub fn signal(name: &str) -> io::Result<()> {
    let text = wide(name);
    // SAFETY: `text` is NUL-terminated and lives for the call.
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZE, 0, text.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `handle` is a new handle from `OpenEventW`, closed once by the owner below.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    // SAFETY: the handle is live for the call, owned by `owned`.
    if unsafe { SetEvent(owned.as_raw_handle() as HANDLE) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_access_list_gives_system_and_administrators_full_rights_and_the_user_only_to_signal() {
        let text = stop_sddl("S-1-5-21-1-2-3-1001");
        assert_eq!(
            text,
            "O:S-1-5-21-1-2-3-1001D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;S-1-5-21-1-2-3-1001)"
        );
        assert!(!text.contains("WD") && !text.contains("AU") && !text.contains("BU"));
    }

    #[test]
    fn the_stop_event_has_the_designed_name() {
        assert_eq!(STOP_NAME, r"Local\Wren.Stop");
    }
}
