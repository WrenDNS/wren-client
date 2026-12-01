// SPDX-License-Identifier: AGPL-3.0-or-later
//! The terminal commands' output on Windows (design 5.5, V66). The program is a windowed program, so
//! it has no console of its own when a person starts it from a terminal. It attaches to the parent's
//! console and points the standard output and error at it, but only when the process was given no
//! standard output (a pipe from a parent, as the tests use, is left as it is).

use std::ptr::null;

use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};

/// Attaches the standard output and error to the parent's console, when the process has no standard
/// output of its own and the parent has a console. Does nothing otherwise.
pub fn attach_to_parent_when_no_output() {
    // SAFETY: a plain query for the standard output handle of this process.
    let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !output.is_null() && output != INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: a plain call; it fails when the parent has no console, and then nothing changes.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    let name: Vec<u16> = "CONOUT$".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the name is NUL-terminated and lives for the call; no security attributes or template.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: `handle` is the console output opened above; it stays open for the life of the process.
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, handle);
        SetStdHandle(STD_ERROR_HANDLE, handle);
    }
}
