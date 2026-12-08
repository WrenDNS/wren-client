// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sign-in notification (design sections 2.4, 4.4 and 5.2): when the tray shows it, once per
//! run, and the timers that wait for the system to confirm it.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::time::Duration;

use crate::clock::UtcTime;
use crate::ifaces::IconState;
use crate::status::{Outcome, WhenHidden};

/// The notification waits this long after the icon was added (design 4.4).
pub const SIGN_IN_DELAY: Duration = Duration::from_secs(5);
/// The system's answer to a notification is waited for this long (design 4.4). On Windows the answer
/// is synchronous, so the wait only guards against a lost message, a dropped re-entrant request or a
/// panic; on macOS it covers the authorisation round trip.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// An unconfirmed notification is tried again this long after the wait ends (design 2.4, 4.4).
pub const RETRY_EVERY: Duration = Duration::from_secs(300);
/// The most unconfirmed tries in which a notification may have been shown, in one run (design 4.4):
/// a `Withheld` answer that says `showed`, or an [`ANSWER_WAIT`] that ran out. About 30 minutes of
/// retries. All of them go out under one tag, so the system holds at most one.
pub const MAX_SHOWS: u8 = 6;
/// The most unconfirmed tries of any kind in one run (design 4.4): about 24 hours of five-minute
/// checks. It bounds the polling for a switch that stays off, a do-not-disturb mode, quiet time, an
/// absent user and an app identity the system does not know.
pub const MAX_CHECKS: u16 = 288;

/// What the system said about a notification the tray asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Windows: the toast was accepted while no known suppression was in force; macOS and Linux:
    /// accepted under their rules (design 2.4). `notified_at` is written.
    Shown,
    /// The system refused it, or there is no service for it. Nothing is shown; nothing is retried.
    /// macOS and Linux only: Windows never refuses (design 2.4).
    Refused,
    /// Windows: not shown now, and it may be tried again later (design 2.4). `showed` is true when
    /// the system may have been asked to show it (a show call was made), and counts toward
    /// [`MAX_SHOWS`]. The state moves from waiting to the retry at once.
    Withheld {
        /// A show call was made in this try.
        showed: bool,
    },
}

/// The notification settings macOS reports for the app (design 2.4, V5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacAuthorization {
    /// The person allowed notifications.
    Authorized,
    /// The person refused them.
    Denied,
    /// The person has not been asked yet.
    NotDetermined,
    /// Delivered quietly, without the person's choice.
    Provisional,
    /// Any other value the system reports, now or later.
    Other,
}

/// What counts as shown on macOS (design 2.4): the request was added with no error and the
/// settings say `Authorized`. Denied, not determined, provisional and any other value do not
/// count, and nothing is retried.
pub fn answer_macos(request_added: bool, settings: MacAuthorization) -> Answer {
    if request_added && settings == MacAuthorization::Authorized {
        Answer::Shown
    } else {
        Answer::Refused
    }
}

/// What counts as shown on Linux (design 2.4): `Notify` returned an id. With no service on the
/// bus there is no id, and nothing is shown.
pub fn answer_linux(notify_id: Option<u32>) -> Answer {
    if notify_id.is_some() {
        Answer::Shown
    } else {
        Answer::Refused
    }
}

/// The facts of the sign-in decision, at the moment it is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfferFacts {
    /// The notice part is on.
    pub notice_on: bool,
    /// This tray has yielded the notice to another app in this session.
    pub yielded: bool,
    /// The `when_hidden` value in force: the display's own, or `notify_and_report` where the
    /// panel shows the fixed sentence alone (design 2.4).
    pub when: WhenHidden,
    /// The icon's state now.
    pub icon: IconState,
}

/// Design section 2.4: the notification shows when the notice is on and not yielded, the
/// `when_hidden` in force is not `icon_only`, and the icon is not `shown`.
pub fn offer_allowed(facts: &OfferFacts) -> bool {
    facts.notice_on
        && !facts.yielded
        && facts.when != WhenHidden::IconOnly
        && facts.icon != IconState::Shown
}

/// Design section 5.2: the second instance offers the notice once more, by the running tray's rule
/// without the icon condition. An untrusted read or a read error counts as `notify_and_report`;
/// no notice (not found) offers nothing.
pub fn second_instance_offer(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::NotFound => false,
        Outcome::ReadError | Outcome::Untrusted(_) => true,
        Outcome::Good(status) => status.when_hidden != WhenHidden::IconOnly,
    }
}

/// The unconfirmed tries of one run (design 4.4), carried by the waiting and retry states.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tries {
    /// Tries in which a show call may have been made, against [`MAX_SHOWS`].
    pub shows: u8,
    /// Tries of every kind, against [`MAX_CHECKS`].
    pub checks: u16,
}

impl Tries {
    /// No try yet.
    pub const NONE: Self = Self {
        shows: 0,
        checks: 0,
    };

    /// The count after one more unconfirmed try; `showed` is true when a show call may have been
    /// made in it.
    #[must_use]
    pub fn after(self, showed: bool) -> Self {
        Self {
            shows: if showed {
                self.shows.saturating_add(1)
            } else {
                self.shows
            },
            checks: self.checks.saturating_add(1),
        }
    }

    /// Whether a cap is reached: no further try is made in this run.
    pub fn exhausted(self) -> bool {
        self.shows >= MAX_SHOWS || self.checks >= MAX_CHECKS
    }
}

/// The sign-in notification's state for one run (design sections 2.4 and 4.4). It is shown once
/// per run; it is tried again while the system has not confirmed it, up to the caps of [`Tries`].
///
/// The timers are on the steady clock: `now` and the times it stores are steady times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// The icon is not added, or it was removed before the delay ended.
    Idle,
    /// The icon was added; the decision is taken at this steady time.
    Due(Duration),
    /// Asked; waiting for the system's answer until this steady time.
    Waiting(Duration, Tries),
    /// Not confirmed; tried again at this steady time.
    Retry(Duration, Tries),
    /// Decided for this run. `Some` carries the wall time of the confirmation, the presence file's
    /// `notified_at`. `None` means no notification is confirmed in this run.
    Done(Option<UtcTime>),
}

impl SignIn {
    /// The icon was added at steady time `now`. Starts the five-second delay, once per run.
    pub fn icon_added(&mut self, now: Duration) {
        if *self == Self::Idle {
            *self = Self::Due(now.saturating_add(SIGN_IN_DELAY));
        }
    }

    /// The icon was removed. A delay that has not ended is dropped, so a later add starts it again.
    pub fn icon_removed(&mut self) {
        if matches!(self, Self::Due(_)) {
            *self = Self::Idle;
        }
    }

    /// The machine was asleep and woke at steady time `now`. Each running timer starts again
    /// from the wake (design 4.4); the counters are kept.
    pub fn wake(&mut self, now: Duration) {
        *self = match *self {
            Self::Due(_) => Self::Due(now.saturating_add(SIGN_IN_DELAY)),
            Self::Waiting(_, tries) => Self::Waiting(now.saturating_add(ANSWER_WAIT), tries),
            Self::Retry(_, tries) => Self::Retry(now.saturating_add(RETRY_EVERY), tries),
            other => other,
        };
    }

    /// Runs the timers at steady time `now`. Returns true when the notification is to be shown
    /// now (the caller shows it and then reports the answer).
    pub fn tick(&mut self, now: Duration, facts: &OfferFacts) -> bool {
        match *self {
            Self::Due(at) if now >= at => {
                if offer_allowed(facts) {
                    *self = Self::Waiting(now.saturating_add(ANSWER_WAIT), Tries::NONE);
                    true
                } else {
                    *self = Self::Done(None);
                    false
                }
            }
            Self::Waiting(until, tries) if now >= until => {
                // No answer in time: whether a show call ran is not known, so it counts as one.
                *self = self.unconfirmed(now, tries.after(true));
                false
            }
            Self::Retry(at, tries) if now >= at => {
                if offer_allowed(facts) {
                    *self = Self::Waiting(now.saturating_add(ANSWER_WAIT), tries);
                    true
                } else {
                    *self = Self::Retry(now.saturating_add(RETRY_EVERY), tries);
                    false
                }
            }
            _ => false,
        }
    }

    /// The state after an unconfirmed try at steady time `now`: the retry, or, when a cap of
    /// [`Tries`] is reached, none for the rest of the run.
    fn unconfirmed(&self, now: Duration, tries: Tries) -> Self {
        if tries.exhausted() {
            Self::Done(None)
        } else {
            Self::Retry(now.saturating_add(RETRY_EVERY), tries)
        }
    }

    /// The system's answer for the notification asked for, at wall time `wall` and steady time
    /// `now`. `Shown` confirms it, also when it arrives late in the retry state. `Refused` ends it
    /// for this run. `Withheld` moves the waiting state to the retry at once, and ends the run's
    /// tries when a cap is reached. Any other answer outside its state is ignored.
    pub fn answer(&mut self, answer: Answer, wall: UtcTime, now: Duration) {
        match (answer, *self) {
            (Answer::Shown, Self::Waiting(..) | Self::Retry(..)) => *self = Self::Done(Some(wall)),
            (Answer::Refused, Self::Waiting(..)) => *self = Self::Done(None),
            (Answer::Withheld { showed }, Self::Waiting(_, tries)) => {
                *self = self.unconfirmed(now, tries.after(showed));
            }
            _ => {}
        }
    }

    /// The wall time to write as `notified_at`, once the notification is confirmed.
    pub fn notified_at(&self) -> Option<UtcTime> {
        match self {
            Self::Done(at) => *at,
            _ => None,
        }
    }

    /// The steady time of this timer's next step, when one is running.
    pub fn next_wake(&self) -> Option<Duration> {
        match *self {
            Self::Due(at) | Self::Waiting(at, _) | Self::Retry(at, _) => Some(at),
            Self::Idle | Self::Done(_) => None,
        }
    }
}
