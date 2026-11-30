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
/// Windows: the balloon's "shown" message is waited for this long (design 4.4).
pub const BALLOON_WAIT: Duration = Duration::from_secs(10);
/// An unconfirmed notification is tried again this long after the wait ends (design 2.4, 4.4).
pub const RETRY_EVERY: Duration = Duration::from_secs(300);

/// What the system said about a notification the tray asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The system reports it shown: Windows `NIN_BALLOONSHOW`, or macOS and Linux accepted it
    /// under their rules (design 2.4). `notified_at` is written.
    Shown,
    /// The system refused it, or there is no service for it. Nothing is shown; nothing is retried.
    Refused,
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

/// What counts as shown on Windows (design 2.4): only the balloon's shown message
/// (`NIN_BALLOONSHOW`). Without it there is no answer yet, and the wait and the retry run.
pub fn answer_windows(balloon_show_message_seen: bool) -> Option<Answer> {
    balloon_show_message_seen.then_some(Answer::Shown)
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

/// The sign-in notification's state for one run (design sections 2.4 and 4.4). It is shown once
/// per run; it is tried again while the system has not confirmed it.
///
/// The timers are on the steady clock: `now` and the times it stores are steady times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// The icon is not added, or it was removed before the delay ended.
    Idle,
    /// The icon was added; the decision is taken at this steady time.
    Due(Duration),
    /// Shown; waiting for the system's answer until this steady time.
    Waiting(Duration),
    /// Not confirmed; tried again at this steady time.
    Retry(Duration),
    /// Decided for this run. `Some` carries the wall time of the confirmation, the presence file's
    /// `notified_at`. `None` means no notification is shown in this run.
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
    /// from the wake (design 4.4).
    pub fn wake(&mut self, now: Duration) {
        *self = match *self {
            Self::Due(_) => Self::Due(now.saturating_add(SIGN_IN_DELAY)),
            Self::Waiting(_) => Self::Waiting(now.saturating_add(BALLOON_WAIT)),
            Self::Retry(_) => Self::Retry(now.saturating_add(RETRY_EVERY)),
            other => other,
        };
    }

    /// Runs the timers at steady time `now`. Returns true when the notification is to be shown
    /// now (the caller shows it and then reports the answer).
    pub fn tick(&mut self, now: Duration, facts: &OfferFacts) -> bool {
        match *self {
            Self::Due(at) if now >= at => {
                if offer_allowed(facts) {
                    *self = Self::Waiting(now.saturating_add(BALLOON_WAIT));
                    true
                } else {
                    *self = Self::Done(None);
                    false
                }
            }
            Self::Waiting(until) if now >= until => {
                // No confirmation in time: not shown as far as the tray knows. Try again later.
                *self = Self::Retry(now.saturating_add(RETRY_EVERY));
                false
            }
            Self::Retry(at) if now >= at => {
                if offer_allowed(facts) {
                    *self = Self::Waiting(now.saturating_add(BALLOON_WAIT));
                    true
                } else {
                    *self = Self::Retry(now.saturating_add(RETRY_EVERY));
                    false
                }
            }
            _ => false,
        }
    }

    /// The system's answer for the notification shown. `Shown` confirms it at wall time `wall`,
    /// also when it arrives late in the retry state. `Refused` ends it, unshown, for this run.
    pub fn answer(&mut self, answer: Answer, wall: UtcTime) {
        match (answer, *self) {
            (Answer::Shown, Self::Waiting(_) | Self::Retry(_)) => *self = Self::Done(Some(wall)),
            (Answer::Refused, Self::Waiting(_)) => *self = Self::Done(None),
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
            Self::Due(at) | Self::Waiting(at) | Self::Retry(at) => Some(at),
            Self::Idle | Self::Done(_) => None,
        }
    }
}
