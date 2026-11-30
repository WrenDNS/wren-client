// SPDX-License-Identifier: AGPL-3.0-or-later
//! Process facts on macOS (design sections 3.4, 4.2, 4.3 and 5.2): whether a process is a live
//! process of this user with a given start value, and whether it is in this tray's session.
//!
//! The start value is `pbi_start_tvsec * 1000000 + pbi_start_tvusec` from `proc_pidinfo` with
//! `PROC_PIDTBSDINFO` (contract section 5). The session is the POSIX session from `getsid`: see the
//! note on [`session_of`].

use std::ffi::c_void;
use std::mem;

use wren_core::ifaces::{ProcessId, ProcessInfo};

use crate::system::effective_uid;

/// The state of a zombie process in `pbi_status` (`SZOMB` of `sys/proc.h`).
const SZOMB: u32 = 5;

/// The BSD facts of process `pid`, read in one call. `None` when the system gives them no answer,
/// including for a process that has ended and for an id that is not a positive number.
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let pid = libc::c_int::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let size = libc::c_int::try_from(mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: an all-zero `proc_bsdinfo` is a valid value of the C struct (integers only).
    let mut info: libc::proc_bsdinfo = unsafe { mem::zeroed() };
    // SAFETY: `info` is a `proc_bsdinfo` of `size` bytes, so the call writes only inside it. The
    // call returns the number of bytes it wrote, and only the full size is an answer.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast::<c_void>(),
            size,
        )
    };
    (written == size).then_some(info)
}

/// The start value of a process from its BSD facts. `None` when the sum does not fit in 64 bits.
fn start_of(info: &libc::proc_bsdinfo) -> Option<u64> {
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
}

/// The POSIX session of process `pid`, or `None` when the system does not say.
///
/// The design names the audit session (V43). The C library binds no call that gives the audit
/// session of another process, so the POSIX session stands in for it. On a Mac with one graphical
/// session per user, the two name the same session for the tray and for every process started from
/// the user's desktop. The lead has to confirm the reading (see the report of this step).
fn session_of(pid: u32) -> Option<libc::pid_t> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0)?;
    // SAFETY: `getsid` takes a process id and no pointer.
    let session = unsafe { libc::getsid(pid) };
    (session > 0).then_some(session)
}

/// Process facts of `proc_pidinfo`. It holds no state; each call asks the system afresh.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacosProcessInfo;

impl MacosProcessInfo {
    /// This process's own id and start value. `None` when the system does not give them.
    pub fn own_id(&self) -> Option<ProcessId> {
        let pid = std::process::id();
        Some(ProcessId {
            pid,
            start: self.start_of_process(pid)?,
        })
    }

    /// The start value of process `pid`, as the presence file writes it (contract section 5). `None`
    /// when the system gives no answer, including for a process that has ended.
    pub fn start_of_process(&self, pid: u32) -> Option<u64> {
        start_of(&bsd_info(pid)?)
    }
}

impl ProcessInfo for MacosProcessInfo {
    /// True for a process whose start value is `id.start`, whose owner is this user, and that is
    /// not a zombie. Any error is `false`.
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        let Some(info) = bsd_info(id.pid) else {
            return false;
        };
        info.pbi_status != SZOMB
            && info.pbi_uid == effective_uid()
            && start_of(&info) == Some(id.start)
    }

    /// Whether process `pid` and this process are in the same session. `None` when either session
    /// cannot be learned.
    fn same_session(&self, pid: u32) -> Option<bool> {
        let theirs = session_of(pid)?;
        let mine = session_of(std::process::id())?;
        Some(theirs == mine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(sec: u64, usec: u64) -> libc::proc_bsdinfo {
        // SAFETY: an all-zero `proc_bsdinfo` is a valid value of the C struct (integers only).
        let mut info: libc::proc_bsdinfo = unsafe { mem::zeroed() };
        info.pbi_start_tvsec = sec;
        info.pbi_start_tvusec = usec;
        info
    }

    #[test]
    fn the_start_value_is_seconds_times_a_million_plus_microseconds() {
        assert_eq!(start_of(&info(0, 0)), Some(0));
        assert_eq!(start_of(&info(5, 7)), Some(5_000_007));
        assert_eq!(
            start_of(&info(1_795_000_000, 999_999)),
            Some(1_795_000_000_999_999)
        );
    }

    #[test]
    fn a_start_that_does_not_fit_in_64_bits_is_none_and_never_wraps() {
        let most = u64::MAX / 1_000_000;
        // The largest value that fits is u64::MAX, which is `most` seconds and 551_615 microseconds.
        assert_eq!(start_of(&info(most, 551_615)), Some(u64::MAX));
        assert_eq!(start_of(&info(most, 551_616)), None);
        assert_eq!(start_of(&info(most + 1, 0)), None);
        assert_eq!(start_of(&info(u64::MAX, 0)), None);
        assert_eq!(start_of(&info(1, u64::MAX)), None);
    }
}
