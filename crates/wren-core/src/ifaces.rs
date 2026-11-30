// SPDX-License-Identifier: AGPL-3.0-or-later
//! Interfaces that `wren-core` needs from the system and that the native layer implements.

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
