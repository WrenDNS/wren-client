// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interfaces that `wren-core` needs from the system and that the native layer implements.

use std::fmt;

use crate::status::Handed;

/// The local time zone's offset from UTC, as the native layer works it out.
pub trait LocalTime {
    /// Seconds east of UTC at the moment `unix_secs`, or `None` when it cannot be worked out.
    fn offset_secs(&self, unix_secs: i64) -> Option<i32>;
}

/// A zone with one fixed offset, or none. Used by tests and by a zone that never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedOffset(pub Option<i32>);

impl LocalTime for FixedOffset {
    fn offset_secs(&self, _unix_secs: i64) -> Option<i32> {
        self.0
    }
}

/// A process as the presence file names it: its id and its start value (design sections 3.3 and
/// 4.2). The start is the per-system count of design 4.2, as an unsigned 64-bit integer; the
/// presence file writes it as decimal digits with no leading zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessId {
    /// The process id.
    pub pid: u32,
    /// The process start value.
    pub start: u64,
}

/// The tray icon's state as the system reports it (design section 4.2, contract section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    /// The system shows the icon.
    Shown,
    /// The system does not show the icon (overflow, hidden item, no tray host).
    Hidden,
    /// The system cannot tell.
    Unknown,
}

impl IconState {
    /// The word the presence file writes for this state.
    pub fn word(self) -> &'static str {
        match self {
            Self::Shown => "shown",
            Self::Hidden => "hidden",
            Self::Unknown => "unknown",
        }
    }
}

/// The presence file as the native layer read it, for the yield rule (design section 4.3). Any
/// failure to read it is `Unusable`, and the yield rule then shows and writes.
///
/// Its `Debug` prints the number of bytes, never the bytes (design section 10.5).
#[derive(Clone, PartialEq, Eq)]
pub enum PresenceRead {
    /// No file at the path.
    NoFile,
    /// The file could not be used: not a plain file, not owned by the user, unreadable, or too large.
    Unusable(&'static str),
    /// The bytes read, at most the size cap plus one. The yield rule checks the length again.
    Bytes(Vec<u8>),
}

impl fmt::Debug for PresenceRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFile => f.write_str("NoFile"),
            Self::Unusable(why) => write!(f, "Unusable({why})"),
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
        }
    }
}

/// The files of the notice part (design section 3.3). The native layer implements it per system.
pub trait NoticeFiles {
    /// Steps 1 to 7 of design section 4.1 on the open handles, as the native layer found them.
    fn read_status(&self) -> Handed;
    /// The presence file at the tray's own path, read for the yield rule.
    fn read_presence(&self) -> PresenceRead;
    /// Writes the presence file: temporary file, then rename over (design 4.2 steps 2 and 3).
    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str>;
    /// Deletes the presence file only when its `pid` and `pid_start` are `me` (design 4.2).
    fn delete_own_presence(&self, me: ProcessId) -> Result<(), &'static str>;
    /// Whether this tray may write the presence file (design 4.2: uid 0, the folder, the runtime folder).
    fn can_write_presence(&self) -> Result<(), &'static str>;
}

/// What the yield rule asks about processes (design section 3.3). Any error is the safe answer
/// of each method, stated on the method.
pub trait ProcessInfo {
    /// Whether `id` names a live process of this user with that start value. Any error is `false`.
    fn is_live_same_user(&self, id: ProcessId) -> bool;
    /// Whether process `pid` is in this tray's session. `None` when either session cannot be
    /// learned, which the yield rule counts as another session.
    fn same_session(&self, pid: u32) -> Option<bool>;
}
