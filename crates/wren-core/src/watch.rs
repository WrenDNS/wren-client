// SPDX-License-Identifier: AGPL-3.0-or-later
//! The watcher's restart rule (design section 5.1). `wren` started with no argument on Windows
//! and Linux is a small watcher: it starts `wren --tray` and waits. A child that ends with code 0
//! (a clean stop, a second instance, the end of the session) ends the watcher too. Any other end
//! starts the child again after a wait: 1 second, doubling to at most 60 seconds, with no limit on
//! the count. A child that ran for 10 minutes resets the wait to 1 second.
//!
//! The watcher reads no file, holds no lock and shows nothing. This module is the decision; the
//! native layer starts the child and waits for it.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::time::Duration;

/// The first wait after a child ends in any other way than code 0.
pub const FIRST_WAIT: Duration = Duration::from_secs(1);
/// The longest wait between two starts.
pub const MAX_WAIT: Duration = Duration::from_secs(60);
/// A child that has run this long counts as healthy: the wait starts again from [`FIRST_WAIT`].
pub const HEALTHY_AFTER: Duration = Duration::from_secs(600);

/// What the watcher does after its child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// The watcher ends too, with code 0.
    Finish,
    /// Wait this long, then start the child again.
    Restart(Duration),
}

/// The watcher's state between two starts: the wait the next restart will use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    wait: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Backoff {
    /// The state before the first child: the first wait is [`FIRST_WAIT`].
    pub fn new() -> Self {
        Self { wait: FIRST_WAIT }
    }

    /// The child ended. `code` is its exit code, `None` when none came (a crash, a kill, a failed
    /// start). `ran_for` is how long it ran. Code 0 finishes; any other end restarts.
    pub fn after_exit(&mut self, code: Option<i32>, ran_for: Duration) -> Next {
        if code == Some(0) {
            return Next::Finish;
        }
        if ran_for >= HEALTHY_AFTER {
            self.wait = FIRST_WAIT;
        }
        let now = self.wait;
        self.wait = now.saturating_mul(2).min(MAX_WAIT);
        Next::Restart(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_clean_exit_ends_the_watcher() {
        let mut backoff = Backoff::new();
        assert_eq!(backoff.after_exit(Some(0), secs(3)), Next::Finish);
        assert_eq!(backoff.after_exit(Some(0), secs(0)), Next::Finish);
    }

    #[test]
    fn any_other_end_restarts_with_waits_doubling_to_sixty_seconds() {
        let mut backoff = Backoff::new();
        let waits: Vec<Duration> = (0..8)
            .map(|_| match backoff.after_exit(Some(1), secs(1)) {
                Next::Restart(wait) => wait,
                Next::Finish => Duration::ZERO,
            })
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60].map(secs).to_vec());
    }

    #[test]
    fn a_crash_with_no_exit_code_restarts_like_any_other_end() {
        let mut backoff = Backoff::new();
        assert_eq!(backoff.after_exit(None, secs(0)), Next::Restart(secs(1)));
        assert_eq!(backoff.after_exit(None, secs(0)), Next::Restart(secs(2)));
    }

    #[test]
    fn a_child_that_ran_ten_minutes_resets_the_wait_to_one_second() {
        let mut backoff = Backoff::new();
        for _ in 0..5 {
            backoff.after_exit(Some(9), secs(1));
        }
        assert_eq!(
            backoff.after_exit(Some(9), HEALTHY_AFTER),
            Next::Restart(secs(1)),
            "the wait after a healthy run starts again"
        );
        assert_eq!(backoff.after_exit(Some(9), secs(5)), Next::Restart(secs(2)));
    }

    #[test]
    fn a_child_just_under_ten_minutes_does_not_reset_the_wait() {
        let mut backoff = Backoff::new();
        backoff.after_exit(Some(9), secs(1));
        backoff.after_exit(Some(9), secs(1));
        let just_under = HEALTHY_AFTER
            .checked_sub(Duration::from_millis(1))
            .unwrap_or(Duration::ZERO);
        assert_eq!(
            backoff.after_exit(Some(9), just_under),
            Next::Restart(secs(4))
        );
    }
}
