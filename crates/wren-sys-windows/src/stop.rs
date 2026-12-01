// SPDX-License-Identifier: AGPL-3.0-or-later
//! The stop event on Windows (design section 5.3): the named event `Local\Wren.Stop`, with an access
//! list that lets only the user, SYSTEM and Administrators signal it. A second instance or the
//! installer signals it; the tray waits on it. If an event of that name already exists and its owner
//! is not this user, the tray does not use it and reports a refusal (the installer then ends the
//! process instead). Each `unsafe` block is one call, with a SAFETY comment.

use std::ffi::c_void;
use std::io;
use std::iter::once;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree, SetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{READ_CONTROL, SYNCHRONIZE};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};

use crate::security::current_user_sid;

/// The name of the stop event in the user's session (design section 6).
pub const STOP_NAME: &str = r"Local\Wren.Stop";

/// The access list of the stop event as a security descriptor string (design 5.3): full rights to
/// SYSTEM and Administrators, and to the user only the right to signal and wait on the event. No
/// other principal gets a right. `user_sid` is the user's SID in string form.
pub fn stop_sddl(user_sid: &str) -> String {
    // GA: generic all. 0x00100002 is SYNCHRONIZE plus EVENT_MODIFY_STATE, the signal and wait rights.
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;{user_sid})")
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

/// Creates the stop event named `name` for this user, with the access list of [`stop_sddl`]. When an
/// event of that name exists, it is used only when its owner is this user; otherwise the answer is
/// `Err("stop-name-not-ours")` and nothing is signalled through it.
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
    // The event can vanish between the failed create and the open of the existing one, when its last
    // holder ends at that moment (two starts, one stopping). The create is then tried again.
    for _ in 0..CREATE_TRIES {
        answer = create_once(&attributes, &text, name);
        if !matches!(answer, Err("stop-create")) {
            break;
        }
    }
    // SAFETY: the descriptor came from the conversion above and is freed once, here.
    unsafe { LocalFree(descriptor as HLOCAL) };
    answer
}

/// How many times [`create`] tries when the event vanishes between its two steps.
const CREATE_TRIES: u32 = 5;

/// One try of [`create`]: make the event, or use the existing one when this user owns it.
fn create_once(
    attributes: &SECURITY_ATTRIBUTES,
    text: &[u16],
    name: &str,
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
        // An event of that name existed and this call got a handle on it: its owner must be this user.
        return owned_by_this_user(owned).ok_or("stop-name-not-ours");
    }
    // The event exists and its access list does not give this user full rights (a second instance of
    // the same user gets only the signal right, by the list above). Its owner is still checked, with
    // the rights an owner has anyway: read the access list and signal.
    let existing = open_existing(name).ok_or("stop-create")?;
    owned_by_this_user(existing).ok_or("stop-name-not-ours")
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

/// The event if its owner is this user, else `None`. The handle is kept or dropped with the answer.
fn owned_by_this_user(event: OwnedHandle) -> Option<StopEvent> {
    let mine = current_user_sid()?;
    let owner = object_owner(event.as_raw_handle() as HANDLE)?;
    (owner == mine).then_some(StopEvent { handle: event })
}

impl StopEvent {
    /// The event's access list as security descriptor text, read from the live object. For tests and
    /// for a check by hand: the list the system holds, not the one this program asked for.
    pub fn access_list_text(&self) -> Option<String> {
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the handle is live for the call. The descriptor is written by the call with memory
        // the system allocates, freed once below.
        let status = unsafe {
            GetSecurityInfo(
                self.handle.as_raw_handle() as HANDLE,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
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
                DACL_SECURITY_INFORMATION,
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

    /// Whether the event is signalled now. Waits no time.
    pub fn is_set(&self) -> bool {
        // SAFETY: the handle is live for the call (owned by `self`), and the timeout is zero.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle() as HANDLE, 0) == WAIT_OBJECT_0 }
    }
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
            "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;S-1-5-21-1-2-3-1001)"
        );
        assert!(!text.contains("WD") && !text.contains("AU") && !text.contains("BU"));
    }

    #[test]
    fn the_stop_event_has_the_designed_name() {
        assert_eq!(STOP_NAME, r"Local\Wren.Stop");
    }
}
