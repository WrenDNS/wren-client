// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform test of the open that does not wait on an opportunistic lock (design section 4.1, steps 1
//! and 4), as a standard user. A file held under an exclusive oplock is opened by the reader with
//! `FILE_COMPLETE_IF_OPLOCKED`, and the system answers `STATUS_OPLOCK_BREAK_IN_PROGRESS`: a success code
//! that still gives a handle. The reader must report an error, at once, and must not keep that handle.
//!
//! This file holds one test, so the handle count of the process is not changed by other tests.

#![cfg(target_os = "windows")]

mod common;

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use common::{NOW_TEXT, Scratch};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, GetLastError, HANDLE};
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessHandleCount,
};
use wren_core::ifaces::{NoticeFiles, PresenceRead};
use wren_sys_windows::WindowsNoticeFiles;

/// `FSCTL_REQUEST_OPLOCK_LEVEL_1`: an exclusive oplock on a file that has no other open handle.
const FSCTL_REQUEST_OPLOCK_LEVEL_1: u32 = 0x0009_0000;
/// `FILE_FLAG_OVERLAPPED`: the holder's handle is asynchronous, as the oplock request needs.
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

/// The number of handles this process holds.
fn handle_count() -> u32 {
    let mut count = 0_u32;
    // SAFETY: the pseudo handle of this process is valid, and `count` is written by the call.
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert!(ok != 0, "the handle count is read");
    count
}

/// Holds an exclusive oplock on `path` until it is dropped.
struct OplockHolder {
    _file: std::fs::File,
    event: HANDLE,
    _overlapped: Box<OVERLAPPED>,
}

impl OplockHolder {
    fn take(path: &Path) -> Self {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(7)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path)
            .expect("the holder opens the file");
        // SAFETY: a manual-reset event with no name and no security descriptor.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        assert!(!event.is_null(), "the event is made");
        // SAFETY: `OVERLAPPED` is a plain C struct, and the zero value is valid for it.
        let mut overlapped: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        overlapped.hEvent = event;
        let mut returned = 0_u32;
        // SAFETY: the handle is live; `overlapped` is boxed and lives until the holder is dropped, after
        // the handle is closed; no buffers are used.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_REQUEST_OPLOCK_LEVEL_1,
                null(),
                0,
                null_mut(),
                0,
                &mut returned,
                &mut *overlapped,
            )
        };
        // SAFETY: the call has no arguments.
        let last = unsafe { GetLastError() };
        assert!(
            ok == 0 && last == ERROR_IO_PENDING,
            "the oplock is granted and pending: ok {ok}, error {last}"
        );
        Self {
            _file: file,
            event,
            _overlapped: overlapped,
        }
    }
}

impl Drop for OplockHolder {
    fn drop(&mut self) {
        // The file closes first (field order does not matter for the event, which only the holder uses).
        // SAFETY: the event is ours and is closed once.
        unsafe {
            CloseHandle(self.event);
        }
    }
}

#[test]
fn a_file_under_an_oplock_is_an_error_at_once_and_its_handle_is_not_kept() {
    let scratch = Scratch::new("oplock");
    let files = WindowsNoticeFiles::new(None, Some(scratch.path().to_path_buf()));
    files
        .write_presence(
            format!(
                "{{\"schema\":1,\"written_at\":\"{NOW_TEXT}\",\"pid\":1,\"pid_start\":\"2\",\"app_version\":\"0\",\"icon\":\"unknown\"}}"
            )
            .as_bytes(),
        )
        .expect("the presence file is written");
    let file = scratch.join("Wren").join("xdr-presence.json");
    let holder = OplockHolder::take(&file);

    // One read first, so anything the system opens once for the process is not counted.
    let _ = files.read_presence();
    let before = handle_count();
    let started = Instant::now();
    for _ in 0..20 {
        assert_eq!(
            files.read_presence(),
            PresenceRead::Unusable("presence-open"),
            "an oplock break in progress is an error, not a read"
        );
    }
    let elapsed = started.elapsed();
    let after = handle_count();
    drop(holder);

    assert!(
        elapsed < Duration::from_secs(3),
        "the open must not wait on the oplock: {elapsed:?}"
    );
    assert!(
        after <= before,
        "the reader kept handles: {before} before, {after} after 20 reads"
    );
}
