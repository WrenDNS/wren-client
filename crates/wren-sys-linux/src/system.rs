// SPDX-License-Identifier: AGPL-3.0-or-later
//! The system clock and the local zone (design sections 4.4 and 3.3).

use std::mem;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wren_core::clock::{Clock, UtcTime};
use wren_core::ifaces::LocalTime;

/// The effective user id of this process. A call that cannot fail.
pub fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and has no failure mode.
    unsafe { libc::geteuid() }
}

/// The wall clock of the system and a steady clock from the moment it was made.
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock whose steady time starts at zero now.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn wall(&self) -> UtcTime {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO);
        let secs = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
        // `subsec_nanos` is always below one billion, so the constructor gives `Some`.
        UtcTime::new(secs, since.subsec_nanos()).unwrap_or(UtcTime::EPOCH)
    }

    fn steady(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// The local zone's offset from UTC, from the C library (design section 4.1, "Local time").
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxLocalTime;

impl LocalTime for LinuxLocalTime {
    fn offset_secs(&self, unix_secs: i64) -> Option<i32> {
        let time = libc::time_t::try_from(unix_secs).ok()?;
        // SAFETY: an all-zero `tm` is a valid value of the C struct (integers and null pointers).
        let mut tm: libc::tm = unsafe { mem::zeroed() };
        // SAFETY: `time` and `tm` are valid for the call, and localtime_r writes only into `tm`.
        // It returns null on failure, which is checked before `tm` is read.
        let out = unsafe { libc::localtime_r(&time, &mut tm) };
        if out.is_null() {
            return None;
        }
        i32::try_from(tm.tm_gmtoff).ok()
    }
}
