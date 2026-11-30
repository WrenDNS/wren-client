// SPDX-License-Identifier: AGPL-3.0-or-later
//! Process facts on Windows (design sections 3.4, 4.2, 4.3 and 5.2): whether a process is a live process
//! of this user with a given start value, and whether it is in this tray's session.
//!
//! The start value is the creation time from `GetProcessTimes`, as the unsigned 64-bit count of
//! 100-nanosecond intervals since 1601-01-01 UTC: `dwHighDateTime * 2^32 + dwLowDateTime` (contract
//! section 5). The facts of one process are read through one handle opened for it, so the start, the
//! owner and the liveness are facts of the same process even when its id is given to another.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{FILETIME, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use wren_core::ifaces::{ProcessId, ProcessInfo};

use crate::security::{current_user_sid, user_sid_of_process};

/// The start value of a process from its creation time, as the two halves of the `FILETIME` (contract
/// section 5). Every value of the two halves is one value: no conversion can drift.
pub fn start_value(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

/// The start value of the process behind a handle, from its creation time. `None` when the system does
/// not give it.
fn process_start(process: HANDLE) -> Option<u64> {
    // SAFETY: `FILETIME` is a plain C struct, and the zero value is valid for it.
    let mut created: FILETIME = unsafe { std::mem::zeroed() };
    let mut exited: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    // SAFETY: `process` is a live handle (or the pseudo handle of this process) for the call, and the four
    // `FILETIME` out-pointers are valid for the call.
    let ok = unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| start_value(created.dwHighDateTime, created.dwLowDateTime))
}

/// A handle to the process with this id, with the limited query right and the wait right. `None` when
/// the system refuses it, including for a process that has ended and an id that is not a process.
fn open_process(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: the call takes an id and rights, and returns a handle or null.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the call returned a new handle that nothing else holds, so the new owner closes it.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The session of process `pid`, when the system gives it.
fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0_u32;
    // SAFETY: `session` lives for the call, and the call writes it only on success.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
    (ok != 0).then_some(session)
}

/// Process facts of the system. It holds no state; each call asks the system afresh.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsProcessInfo;

impl WindowsProcessInfo {
    /// This process's own id and start value. `None` when the system does not give them.
    pub fn own_id(&self) -> Option<ProcessId> {
        // SAFETY: the call has no arguments and no failure mode.
        let pid = unsafe { GetCurrentProcessId() };
        // SAFETY: the pseudo handle of this process is always valid to pass.
        let start = process_start(unsafe { GetCurrentProcess() })?;
        Some(ProcessId { pid, start })
    }

    /// The start value of process `pid`, as the presence file writes it (contract section 5). `None` when
    /// the system gives no answer, including for a process that has ended.
    pub fn start_of_process(&self, pid: u32) -> Option<u64> {
        process_start(open_process(pid)?.as_raw_handle())
    }
}

impl ProcessInfo for WindowsProcessInfo {
    /// True for a process that has not ended, whose start value is `id.start`, and whose token names this
    /// user. Any error is `false`.
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        let Some(process) = open_process(id.pid) else {
            return false;
        };
        let handle = process.as_raw_handle();
        // SAFETY: the handle is live for the call. A zero wait only asks whether the process has ended.
        let waited = unsafe { WaitForSingleObject(handle, 0) };
        if waited != WAIT_TIMEOUT {
            return false;
        }
        if process_start(handle) != Some(id.start) {
            return false;
        }
        let Some(theirs) = user_sid_of_process(handle) else {
            return false;
        };
        current_user_sid().is_some_and(|mine| mine == theirs)
    }

    /// Whether process `pid` and this process are in the same session. `None` when either session cannot
    /// be learned.
    fn same_session(&self, pid: u32) -> Option<bool> {
        let theirs = session_of(pid)?;
        // SAFETY: the call has no arguments and no failure mode.
        let mine = session_of(unsafe { GetCurrentProcessId() })?;
        Some(theirs == mine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_value_is_the_high_half_times_two_to_the_32_plus_the_low_half() {
        assert_eq!(start_value(0, 0), 0);
        assert_eq!(start_value(0, 1), 1);
        assert_eq!(start_value(1, 0), 1 << 32);
        assert_eq!(start_value(1, 1), (1 << 32) + 1);
        assert_eq!(start_value(u32::MAX, u32::MAX), u64::MAX);
        assert_eq!(start_value(0x01DA_0000, 0x1234_5678), 0x01DA_0000_1234_5678);
    }

    #[test]
    fn the_start_value_orders_as_an_unsigned_integer_not_as_a_text() {
        // "9" sorts after "10" as text; the start values must compare as numbers.
        let later = start_value(0, 10);
        let earlier = start_value(0, 9);
        assert!(earlier < later);
        assert!(
            start_value(0, u32::MAX) < start_value(1, 0),
            "the high half counts first"
        );
    }

    #[test]
    fn this_process_has_a_start_value_and_its_own_id() {
        let me = WindowsProcessInfo.own_id().expect("this process has facts");
        assert_eq!(me.pid, std::process::id());
        assert!(me.start > 0);
    }

    #[test]
    fn this_process_is_live_with_its_own_start_and_not_with_another() {
        let info = WindowsProcessInfo;
        let me = info.own_id().expect("facts");
        assert!(info.is_live_same_user(me));
        let other = ProcessId {
            pid: me.pid,
            start: me.start.wrapping_add(1),
        };
        assert!(
            !info.is_live_same_user(other),
            "a different start is a different process"
        );
    }

    #[test]
    fn this_process_is_in_its_own_session() {
        assert_eq!(
            WindowsProcessInfo.same_session(std::process::id()),
            Some(true)
        );
    }
}
