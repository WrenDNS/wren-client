// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instance lock on Windows (design section 5.2): the mutex `Local\Wren.Instance`, which lives in
//! the session's own namespace. A process that finds it already made is a second instance; the
//! decision is `wren_core::instance::start_for`. Tests give the name, so the real name is never used
//! by a test.

use std::iter::once;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::ptr::null;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, SetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use wren_core::instance::{Holder, LockResult};

/// The mutex name of the program in the user's session (design section 6).
pub const INSTANCE_NAME: &str = r"Local\Wren.Instance";

/// A taken instance lock. It is held while this value lives.
#[derive(Debug)]
pub struct WindowsInstance {
    _mutex: OwnedHandle,
}

/// Takes the instance lock named `name`. A mutex that already exists is a live instance of this
/// session (its holder has not let go), so the answer is `Held(LiveSameSession)`. Any failure to make
/// it is `NoLock`, and the tray runs (design 5.2).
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
        drop(owned);
        return (LockResult::Held(Holder::LiveSameSession), None);
    }
    (LockResult::Taken, Some(WindowsInstance { _mutex: owned }))
}
