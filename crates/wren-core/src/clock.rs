// SPDX-License-Identifier: AGPL-3.0-or-later
//! The clock seam: wall time and steady time behind one trait, so a test can move them.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// A moment on the wall clock: whole seconds and nanoseconds after 1970-01-01T00:00:00Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTime {
    secs: i64,
    nanos: u32,
}

impl UtcTime {
    /// The Unix epoch, 1970-01-01T00:00:00Z. The fallback of a system clock that reads before it.
    pub const EPOCH: Self = Self { secs: 0, nanos: 0 };

    /// A moment from Unix seconds and nanoseconds. `None` when `nanos` is a billion or more.
    pub fn new(secs: i64, nanos: u32) -> Option<Self> {
        (nanos < 1_000_000_000).then_some(Self { secs, nanos })
    }

    /// Whole seconds since the Unix epoch.
    pub fn unix_secs(self) -> i64 {
        self.secs
    }

    /// Nanoseconds within the second.
    pub fn subsec_nanos(self) -> u32 {
        self.nanos
    }
}

/// The two clocks the tray reads.
pub trait Clock {
    /// The wall clock now. It can jump when the computer's time is set.
    fn wall(&self) -> UtcTime;

    /// Time since an origin the clock never moves back from. It does not follow the wall clock.
    fn steady(&self) -> Duration;
}

/// A clock that the test sets by hand. Nothing here reads the system clock.
#[derive(Debug)]
pub struct ManualClock {
    state: Mutex<(UtcTime, Duration)>,
}

impl ManualClock {
    /// A clock showing `wall` on the wall clock, with the steady clock at zero.
    pub fn new(wall: UtcTime) -> Self {
        Self {
            state: Mutex::new((wall, Duration::ZERO)),
        }
    }

    /// Moves both clocks forward by `by`, as time passing does.
    pub fn advance(&self, by: Duration) {
        let mut state = self.lock();
        let secs = i64::try_from(by.as_secs()).unwrap_or(i64::MAX);
        state.0 = UtcTime {
            secs: state.0.secs.saturating_add(secs),
            nanos: state.0.nanos,
        };
        state.1 = state.1.saturating_add(by);
    }

    /// Sets the wall clock to `wall` and leaves the steady clock as it is, as a change of the computer's time does.
    pub fn set_wall(&self, wall: UtcTime) {
        self.lock().0 = wall;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (UtcTime, Duration)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for ManualClock {
    fn wall(&self) -> UtcTime {
        self.lock().0
    }

    fn steady(&self) -> Duration {
        self.lock().1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> UtcTime {
        UtcTime::new(secs, 0).expect("valid nanos")
    }

    #[test]
    fn nanos_of_a_billion_or_more_are_refused() {
        assert!(UtcTime::new(1, 999_999_999).is_some());
        assert!(UtcTime::new(1, 1_000_000_000).is_none());
    }

    #[test]
    fn advance_moves_both_clocks() {
        let clock = ManualClock::new(at(100));
        clock.advance(Duration::from_secs(5));
        assert_eq!(clock.wall(), at(105));
        assert_eq!(clock.steady(), Duration::from_secs(5));
    }

    #[test]
    fn a_wall_clock_jump_leaves_the_steady_clock_alone() {
        let clock = ManualClock::new(at(100));
        clock.advance(Duration::from_secs(5));
        clock.set_wall(at(10));
        assert_eq!(clock.wall(), at(10));
        assert_eq!(clock.steady(), Duration::from_secs(5));
        clock.set_wall(at(9_000));
        assert_eq!(clock.wall(), at(9_000));
        assert_eq!(clock.steady(), Duration::from_secs(5));
    }

    #[test]
    fn advance_by_the_longest_duration_does_not_panic() {
        let clock = ManualClock::new(at(100));
        clock.advance(Duration::MAX);
        clock.advance(Duration::MAX);
        assert_eq!(clock.steady(), Duration::MAX);
    }
}
