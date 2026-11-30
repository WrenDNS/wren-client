// SPDX-License-Identifier: AGPL-3.0-or-later
//! The yield decision (design section 4.3, contract section 5): whether this tray shows the
//! notice and whether it writes the presence file.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::clock::UtcTime;
use crate::ifaces::{PresenceRead, ProcessId, ProcessInfo};
use crate::parts::notice::presence::read_other;
use crate::status::is_fresh;

/// What this tray does with the notice, decided before it shows and before each write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Shows the notice and writes the presence file.
    Writer,
    /// Shows the notice and does not write: another session's app writes the file.
    ShowOnly,
    /// Shows nothing and writes nothing: an app of this session already holds the notice.
    Yield,
}

impl Role {
    /// Whether the notice (the icon and the panel) is shown in this role.
    pub fn shows(self) -> bool {
        !matches!(self, Self::Yield)
    }

    /// Whether the presence file is written in this role.
    pub fn writes(self) -> bool {
        matches!(self, Self::Writer)
    }
}

/// The yield decision of design section 4.3, row by row. Every doubt is "show and write", except
/// a live earlier writer whose session is unknown or different, which is "show and do not write".
///
/// `me` is this tray's own process, `now` the wall clock of this poll.
pub fn decide(read: &PresenceRead, me: ProcessId, now: UtcTime, procs: &dyn ProcessInfo) -> Role {
    let bytes = match read {
        PresenceRead::NoFile | PresenceRead::Unusable(_) => return Role::Writer,
        PresenceRead::Bytes(bytes) => bytes,
    };
    let Some(other) = read_other(bytes) else {
        return Role::Writer;
    };
    if !is_fresh(other.written_at, now) {
        return Role::Writer;
    }
    // "Not this process": by identity, and also by `pid` alone. A live process cannot share the
    // pid of this one, so a file naming this pid is our own, old or reused; yielding to it would
    // hide the notice from a file no other app wrote.
    if other.process == me || other.process.pid == me.pid {
        return Role::Writer;
    }
    if !procs.is_live_same_user(other.process) {
        return Role::Writer;
    }
    if !started_before(other.process, me) {
        return Role::Writer;
    }
    match procs.same_session(other.process.pid) {
        Some(true) => Role::Yield,
        Some(false) | None => Role::ShowOnly,
    }
}

/// Whether `theirs` started before `mine`: the start values as unsigned 64-bit integers, and on
/// an equal start the lower `pid` started first.
fn started_before(theirs: ProcessId, mine: ProcessId) -> bool {
    theirs.start < mine.start || (theirs.start == mine.start && theirs.pid < mine.pid)
}
