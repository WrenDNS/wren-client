// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instance lock on Windows (design section 5.2): the mutex `Local\Wren.Instance`, which lives in
//! the session's own namespace. A process that finds it already made is a second instance; the
//! decision is `wren_core::instance::start_for`. Tests give the name, so the real name is never used
//! by a test.
//!
//! The design names only the mutex. This module takes the stricter reading of its rule that a lock
//! ends a new process only when its holder is a tray of this session: an existing mutex counts as a
//! tray's only when its owner and its integrity label are the ones a mutex of this process gets. A
//! sandboxed (low-integrity) program of the same user can make an object under the name, and its
//! mutex carries a low label; such a mutex never ends the tray.

use std::iter::once;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, SetLastError};
use windows_sys::Win32::Security::{LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
use windows_sys::Win32::System::Threading::CreateMutexW;
use wren_core::instance::{Holder, LockResult};

use crate::stop::security_text;

/// The mutex name of the program in the user's session (design section 6).
pub const INSTANCE_NAME: &str = r"Local\Wren.Instance";

/// A taken instance lock. It is held while this value lives.
#[derive(Debug)]
pub struct WindowsInstance {
    _mutex: OwnedHandle,
}

/// The parts of a mutex's security that an existing mutex must share with one of this process: the
/// owner and the integrity label.
const COMPARED: u32 = OWNER_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;

/// The security a named mutex of this process gets, as text of the [`COMPARED`] parts. It is read
/// from a mutex made for this and closed at once. A mutex with no name has no security of its own, so
/// the model has a name: one with 128 random bits, which no other program can know and make first. If
/// a mutex of that name exists all the same, there is no answer.
fn own_security() -> Option<String> {
    let text: Vec<u16> = format!(
        r"Local\Wren.Model.{:016x}{:016x}",
        random_bits(),
        random_bits()
    )
    .encode_utf16()
    .chain(once(0))
    .collect();
    // SAFETY: see `take_named`: the error value is cleared so an old value is not read below.
    unsafe { SetLastError(0) };
    // SAFETY: `text` is NUL-terminated and lives for the call; no security attributes are given.
    let handle = unsafe { CreateMutexW(null(), 0, text.as_ptr()) };
    // SAFETY: reads the last-error value of this thread, which the call above just set.
    let last_error = unsafe { GetLastError() };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is a new handle from `CreateMutexW`, owned by nothing else.
    let model = unsafe { OwnedHandle::from_raw_handle(handle) };
    if last_error == ERROR_ALREADY_EXISTS {
        return None;
    }
    security_text(model.as_raw_handle() as HANDLE, COMPARED)
}

/// 64 random bits from the keys the standard library draws from the system for its hash maps.
fn random_bits() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// Whether the existing mutex is one a tray of this user made: its owner and integrity label are
/// those of a mutex of this process. A security that cannot be read is not a tray's.
fn made_by_a_tray(existing: &OwnedHandle) -> bool {
    match (
        security_text(existing.as_raw_handle() as HANDLE, COMPARED),
        own_security(),
    ) {
        (Some(theirs), Some(own)) => theirs == own,
        _ => false,
    }
}

/// Takes the instance lock named `name`. A mutex that already exists and that a tray made is a live
/// instance of this session (its holder has not let go), so the answer is `Held(LiveSameSession)`. A
/// mutex with another owner or integrity label is `Held(Other)`, and the tray runs. Any failure to
/// make it is `NoLock`, and the tray runs (design 5.2).
pub fn take_named(name: &str) -> (LockResult, Option<WindowsInstance>) {
    let text: Vec<u16> = name.encode_utf16().chain(once(0)).collect();
    // SAFETY: sets the error value of this thread to 0, so a value left by an earlier call cannot be
    // read as "already exists" below.
    unsafe { SetLastError(0) };
    // SAFETY: `text` is NUL-terminated and lives for the call. No security attributes are given, so
    // the default access applies, and the mutex is not owned at once.
    let handle = unsafe { CreateMutexW(null(), 0, text.as_ptr()) };
    // The last error is read at once: nothing else runs between the call and this read.
    // SAFETY: reads the last-error value of this thread, which the call above just set.
    let last_error = unsafe { GetLastError() };
    if handle.is_null() {
        return (LockResult::NoLock, None);
    }
    // SAFETY: `handle` is a new handle from `CreateMutexW`, owned by nothing else.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    if last_error == ERROR_ALREADY_EXISTS {
        // The handle this process got is only a second handle on the same mutex: it is closed here,
        // and the answer is the existing holder's.
        let holder = if made_by_a_tray(&owned) {
            Holder::LiveSameSession
        } else {
            Holder::Other
        };
        drop(owned);
        return (LockResult::Held(holder), None);
    }
    (LockResult::Taken, Some(WindowsInstance { _mutex: owned }))
}
