// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single-instance decision and the lock file's content (design sections 5.2 and 6).
//!
//! The native layer takes the lock and reports what it found; the decisions here are pure. A lock
//! ends a new process only when its holder is a live process of this user in the same session. An
//! error, a dead holder, another session or an unreadable holder never ends a tray (design 5.2).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::ifaces::{ProcessId, ProcessInfo};

/// Most bytes a lock file's content may hold. The content is `pid`, a space, `pid_start`, a line feed.
pub const LOCK_MAX_BYTES: usize = 64;

/// Whether the lock's holder is a live process of this user in the same session (design 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// A live process of this user, in the session of this process: this process is a second instance.
    LiveSameSession,
    /// Anything else: dead, another user, another session, a session that cannot be learned, or an
    /// unreadable holder. The process runs as a tray without the lock.
    Other,
}

/// What the native layer found when it tried the instance lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockResult {
    /// The lock is ours.
    Taken,
    /// The lock is held by someone else, with the holder's status.
    Held(Holder),
    /// No lock is taken: the session cannot be learned, the lock file cannot be made, opened or
    /// checked, or there is no per-session folder. Two icons in one session is the safe failure.
    NoLock,
}

/// What this process does after the lock decision (design 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Run as the tray of this session.
    Tray,
    /// A second instance: change no file, hold no icon, offer the notice once more, then exit.
    SecondInstance,
}

/// The start decision of design section 5.2. Only a held lock with a live holder in this session
/// ends the process as a second instance; every other result runs the tray.
pub fn start_for(result: LockResult) -> Start {
    match result {
        LockResult::Held(Holder::LiveSameSession) => Start::SecondInstance,
        LockResult::Taken | LockResult::Held(Holder::Other) | LockResult::NoLock => Start::Tray,
    }
}

/// Whether a tray may take the per-session lock, given the session it learned for itself (design
/// 5.2). A session id of 1 to 32 letters and digits is the only one used (Linux). `None` means the
/// session cannot be learned, and then there is no lock.
pub fn session_name_ok(session: Option<&str>) -> bool {
    match session {
        Some(id) => (1..=32).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric()),
        None => false,
    }
}

/// The content the holder writes into the lock file: its `pid` and `pid_start`, as decimal digits,
/// the start with no leading zero, and one line feed.
pub fn lock_content(me: ProcessId) -> Vec<u8> {
    format!("{} {}\n", me.pid, me.start).into_bytes()
}

/// Reads the lock file's content. `None` for any text that is not `pid pid_start` followed by one
/// line feed, with a 32-bit `pid` and a 64-bit `pid_start` in canonical decimal digits.
pub fn parse_lock(bytes: &[u8]) -> Option<ProcessId> {
    if bytes.len() > LOCK_MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let line = text.strip_suffix('\n')?;
    let (pid_text, start_text) = line.split_once(' ')?;
    let pid = canonical(pid_text)?.parse::<u32>().ok()?;
    let start = canonical(start_text)?.parse::<u64>().ok()?;
    Some(ProcessId { pid, start })
}

/// Decimal digits with no leading zero (the value 0 is `0`). Anything else is `None`.
fn canonical(text: &str) -> Option<&str> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let no_leading_zero = text == "0" || !text.starts_with('0');
    (digits && no_leading_zero).then_some(text)
}

/// Classifies a lock holder from the lock file's bytes (Linux and macOS, design 5.2). The holder
/// counts as `LiveSameSession` only when its content parses, it is live with the same start value
/// in this user's processes, and it is in this process's session. Any missing piece is `Other`.
pub fn holder_of(content: Option<&[u8]>, procs: &dyn ProcessInfo, my_pid: u32) -> Holder {
    let Some(holder) = content.and_then(parse_lock) else {
        return Holder::Other;
    };
    if holder.pid == my_pid {
        return Holder::Other;
    }
    if !procs.is_live_same_user(holder) {
        return Holder::Other;
    }
    match procs.same_session(holder.pid) {
        Some(true) => Holder::LiveSameSession,
        Some(false) | None => Holder::Other,
    }
}
