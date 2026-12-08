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

/// The notification switch of the app, as the toast notifier's `Setting` reports it (Windows
/// `NotificationSetting`, design 2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// Notifications are on.
    Enabled,
    /// The person turned off this app's notifications.
    DisabledForApplication,
    /// The person turned off all notifications for this user.
    DisabledForUser,
    /// A group policy turned toast notifications off.
    DisabledByGroupPolicy,
    /// The app's manifest turned them off (not meaningful for an unpackaged app).
    DisabledByManifest,
    /// Any other value, now or later.
    Other(i32),
}

impl Setting {
    /// The setting for the value the system returns.
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Enabled,
            1 => Self::DisabledForApplication,
            2 => Self::DisabledForUser,
            3 => Self::DisabledByGroupPolicy,
            4 => Self::DisabledByManifest,
            other => Self::Other(other),
        }
    }

    fn is_off(self) -> bool {
        matches!(
            self,
            Self::DisabledForApplication | Self::DisabledForUser | Self::DisabledByGroupPolicy
        )
    }
}

/// What `SHQueryUserNotificationState` reports (values 1 to 7, design 2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserState {
    /// The screen is locked, a screen saver runs, or the session is not the active one.
    NotPresent,
    /// A full-screen application is running, or the computer is busy.
    Busy,
    /// A Direct3D full-screen application is running.
    FullScreen,
    /// Presentation mode.
    Presentation,
    /// The user can be notified.
    Accepts,
    /// The first hour of a new account.
    QuietTime,
    /// A Windows Store app is running full screen.
    App,
    /// Any other value, now or later.
    Other(i32),
}

impl UserState {
    /// The state for the value the system returns.
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::NotPresent,
            2 => Self::Busy,
            3 => Self::FullScreen,
            4 => Self::Presentation,
            5 => Self::Accepts,
            6 => Self::QuietTime,
            7 => Self::App,
            other => Self::Other(other),
        }
    }

    fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Busy | Self::FullScreen | Self::Presentation | Self::App
        )
    }
}

/// The toast notification mode (Windows `ToastNotificationMode`, build 23504 and later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// No do-not-disturb mode is on.
    Unrestricted,
    /// Do not disturb, with a priority list.
    PriorityOnly,
    /// Alarms only.
    AlarmsOnly,
    /// Any other value, now or later.
    Other(i32),
}

impl Mode {
    /// The mode for the value the system returns.
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Unrestricted,
            1 => Self::PriorityOnly,
            2 => Self::AlarmsOnly,
            other => Self::Other(other),
        }
    }
}

/// The step of the platform set-up that failed (design 2.4), before any toast fact was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformStep {
    /// The apartment of the thread could not be set up.
    ComInit,
    /// The WinRT entry points of `combase.dll` could not be found.
    WinrtMissing,
    /// A class factory or an interface of the toast platform could not be had.
    Factory,
}

/// The facts of one Windows toast try, in the order they are read (design 2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastFacts {
    /// An application ID is configured. The product: `Wren.Client`; a test run: its own; a run with
    /// none gives false.
    pub app_id: bool,
    /// The COM set-up, the entry points and the factories.
    pub platform: Result<(), PlatformStep>,
    /// What the user-state query says, or its `HRESULT` when it failed.
    pub user: Result<UserState, i32>,
    /// The toast mode, or its `HRESULT`; `None` when the build does not report one (before 23504).
    pub mode: Option<Result<Mode, i32>>,
    /// The app's switch before showing, or the `HRESULT` of a failed read.
    pub before: Result<Setting, i32>,
    /// The `HRESULT` of building the toast (document, XML, notification) after `pre_show` said
    /// show, when that failed; `None` when it worked or was not tried.
    pub build: Option<i32>,
    /// The `HRESULT` of the show call, or `None` when it was not made.
    pub show: Option<i32>,
    /// The switch read again right after a show call.
    pub after: Option<Result<Setting, i32>>,
}

/// Why a toast was not shown, as the log's fixed code says it (design 10.5). None carries text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    /// No application ID is configured.
    NoAppId,
    /// The apartment could not be set up.
    ComInit,
    /// The WinRT entry points are missing.
    WinrtMissing,
    /// A class factory or interface is missing.
    Factory,
    /// The system does not know the application ID (no shortcut indexed yet, or none).
    Unregistered,
    /// The person, all notifications or a policy turned the app's toasts off.
    SwitchedOff,
    /// The switch reports a value that is not meaningful for this app.
    SettingUnknown,
    /// A do-not-disturb or focus mode is on.
    DoNotDisturb,
    /// The mode could not be read.
    ModeUnknown,
    /// The first hour of a new account.
    QuietTime,
    /// The screen is locked, or the session is not the active one.
    Away,
    /// A busy or full-screen state, held for at most [`BUSY_HOLDS`] checks.
    Busy,
    /// Building the toast failed after the rules said show (counted as a show).
    BuildFailed,
    /// The show call failed, or the show was not made.
    ShowFailed,
}

impl HoldReason {
    /// The fixed code of the reason: a plain word for the log.
    pub fn code(self) -> &'static str {
        match self {
            Self::NoAppId => "no-app-id",
            Self::ComInit => "com-init",
            Self::WinrtMissing => "winrt-missing",
            Self::Factory => "factory",
            Self::Unregistered => "unregistered",
            Self::SwitchedOff => "switched-off",
            Self::SettingUnknown => "setting-unknown",
            Self::DoNotDisturb => "do-not-disturb",
            Self::ModeUnknown => "mode-unknown",
            Self::QuietTime => "quiet-time",
            Self::Away => "away",
            Self::Busy => "busy",
            Self::BuildFailed => "build-failed",
            Self::ShowFailed => "show-failed",
        }
    }
}

/// A busy or full-screen state holds the toast for this many consecutive checks (15 minutes at
/// five-minute checks); the next check shows it (design 2.4, owner decision 2).
pub const BUSY_HOLDS: u8 = 3;

/// Whether the show call is made (rule 10 of design 2.4), or why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreShow {
    /// No known suppression is in force: make the show call.
    Show,
    /// Do not show now.
    Hold(HoldReason),
}

/// Rules 1 to 9 of design 2.4, from the facts read before a show call, in order; the first match
/// wins. `busy_streak` is the number of consecutive busy holds so far.
pub fn pre_show(facts: &ToastFacts, busy_streak: u8) -> PreShow {
    if !facts.app_id {
        return PreShow::Hold(HoldReason::NoAppId);
    }
    if let Err(step) = facts.platform {
        return PreShow::Hold(match step {
            PlatformStep::ComInit => HoldReason::ComInit,
            PlatformStep::WinrtMissing => HoldReason::WinrtMissing,
            PlatformStep::Factory => HoldReason::Factory,
        });
    }
    let setting = match facts.before {
        Err(_) => return PreShow::Hold(HoldReason::Unregistered),
        Ok(setting) => setting,
    };
    if setting.is_off() {
        return PreShow::Hold(HoldReason::SwitchedOff);
    }
    if setting != Setting::Enabled {
        return PreShow::Hold(HoldReason::SettingUnknown);
    }
    match facts.mode {
        Some(Ok(Mode::Unrestricted)) | None => {}
        Some(Ok(_)) => return PreShow::Hold(HoldReason::DoNotDisturb),
        Some(Err(_)) => return PreShow::Hold(HoldReason::ModeUnknown),
    }
    match facts.user {
        Ok(UserState::QuietTime) => PreShow::Hold(HoldReason::QuietTime),
        Ok(UserState::NotPresent) => PreShow::Hold(HoldReason::Away),
        Ok(state) if state.is_busy() && busy_streak < BUSY_HOLDS => PreShow::Hold(HoldReason::Busy),
        // Accepts, a failed query, a value not known, or the busy bound reached.
        _ => PreShow::Show,
    }
}

/// The result of one toast try (design 2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastVerdict {
    /// What the sign-in machine is told. Never `Refused`.
    pub answer: Answer,
    /// Why it was not shown; `None` when it was.
    pub hold: Option<HoldReason>,
    /// The busy streak after this try: one more for a busy hold, zero otherwise.
    pub busy_streak: u8,
}

/// The verdict of a try from its facts (design 2.4, rules 1 to 10). Shown means the system
/// accepted the toast while it reported the app's notifications on, before and after the show,
/// and no do-not-disturb mode, quiet time or absent user. It does not mean seen. Every other
/// result is `Withheld`; Windows never refuses.
pub fn toast_verdict(facts: &ToastFacts, busy_streak: u8) -> ToastVerdict {
    let held = |hold: HoldReason, showed: bool| ToastVerdict {
        answer: Answer::Withheld { showed },
        hold: Some(hold),
        busy_streak: if hold == HoldReason::Busy {
            busy_streak.saturating_add(1)
        } else {
            0
        },
    };
    if let PreShow::Hold(reason) = pre_show(facts, busy_streak) {
        return held(reason, false);
    }
    if facts.build.is_some_and(|hr| hr < 0) {
        return held(HoldReason::BuildFailed, true);
    }
    let Some(show) = facts.show else {
        // A show was due and not made: nothing was shown.
        return held(HoldReason::ShowFailed, false);
    };
    if show < 0 {
        return held(HoldReason::ShowFailed, true);
    }
    match facts.after {
        Some(Ok(Setting::Enabled)) => ToastVerdict {
            answer: Answer::Shown,
            hold: None,
            busy_streak: 0,
        },
        Some(Ok(Setting::Other(_) | Setting::DisabledByManifest)) => {
            held(HoldReason::SettingUnknown, true)
        }
        Some(Ok(_)) => held(HoldReason::SwitchedOff, true),
        Some(Err(_)) | None => held(HoldReason::Unregistered, true),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The facts of a try with every condition clear and a successful show.
    fn clear() -> ToastFacts {
        ToastFacts {
            app_id: true,
            platform: Ok(()),
            user: Ok(UserState::Accepts),
            mode: Some(Ok(Mode::Unrestricted)),
            before: Ok(Setting::Enabled),
            build: None,
            show: Some(0),
            after: Some(Ok(Setting::Enabled)),
        }
    }

    fn held(reason: HoldReason, showed: bool) -> Answer {
        let _ = reason;
        Answer::Withheld { showed }
    }

    #[test]
    fn the_clear_try_is_shown() {
        let verdict = toast_verdict(&clear(), 0);
        assert_eq!(verdict.answer, Answer::Shown);
        assert_eq!(verdict.hold, None);
        assert_eq!(verdict.busy_streak, 0);
        assert_eq!(pre_show(&clear(), 0), PreShow::Show);
    }

    #[test]
    fn the_rules_in_order_one_to_ten() {
        use HoldReason::*;
        let base = clear();
        // (facts, busy streak, hold, showed)
        let table: Vec<(ToastFacts, u8, HoldReason, bool)> = vec![
            // 1
            (
                ToastFacts {
                    app_id: false,
                    ..base
                },
                0,
                NoAppId,
                false,
            ),
            (
                ToastFacts {
                    platform: Err(PlatformStep::ComInit),
                    ..base
                },
                0,
                ComInit,
                false,
            ),
            (
                ToastFacts {
                    platform: Err(PlatformStep::WinrtMissing),
                    ..base
                },
                0,
                WinrtMissing,
                false,
            ),
            (
                ToastFacts {
                    platform: Err(PlatformStep::Factory),
                    ..base
                },
                0,
                Factory,
                false,
            ),
            // 2
            (
                ToastFacts {
                    before: Err(-2_147_023_696),
                    ..base
                },
                0,
                Unregistered,
                false,
            ),
            // 3
            (
                ToastFacts {
                    before: Ok(Setting::DisabledForApplication),
                    ..base
                },
                0,
                SwitchedOff,
                false,
            ),
            (
                ToastFacts {
                    before: Ok(Setting::DisabledForUser),
                    ..base
                },
                0,
                SwitchedOff,
                false,
            ),
            (
                ToastFacts {
                    before: Ok(Setting::DisabledByGroupPolicy),
                    ..base
                },
                0,
                SwitchedOff,
                false,
            ),
            // 4
            (
                ToastFacts {
                    before: Ok(Setting::DisabledByManifest),
                    ..base
                },
                0,
                SettingUnknown,
                false,
            ),
            (
                ToastFacts {
                    before: Ok(Setting::Other(9)),
                    ..base
                },
                0,
                SettingUnknown,
                false,
            ),
            // 5
            (
                ToastFacts {
                    mode: Some(Ok(Mode::PriorityOnly)),
                    ..base
                },
                0,
                DoNotDisturb,
                false,
            ),
            (
                ToastFacts {
                    mode: Some(Ok(Mode::AlarmsOnly)),
                    ..base
                },
                0,
                DoNotDisturb,
                false,
            ),
            (
                ToastFacts {
                    mode: Some(Ok(Mode::Other(7))),
                    ..base
                },
                0,
                DoNotDisturb,
                false,
            ),
            // 6
            (
                ToastFacts {
                    mode: Some(Err(-1)),
                    ..base
                },
                0,
                ModeUnknown,
                false,
            ),
            // 7
            (
                ToastFacts {
                    user: Ok(UserState::QuietTime),
                    ..base
                },
                0,
                QuietTime,
                false,
            ),
            // 8
            (
                ToastFacts {
                    user: Ok(UserState::NotPresent),
                    ..base
                },
                0,
                Away,
                false,
            ),
            // 9
            (
                ToastFacts {
                    user: Ok(UserState::Busy),
                    ..base
                },
                0,
                Busy,
                false,
            ),
            (
                ToastFacts {
                    user: Ok(UserState::FullScreen),
                    ..base
                },
                1,
                Busy,
                false,
            ),
            (
                ToastFacts {
                    user: Ok(UserState::Presentation),
                    ..base
                },
                2,
                Busy,
                false,
            ),
            (
                ToastFacts {
                    user: Ok(UserState::App),
                    ..base
                },
                2,
                Busy,
                false,
            ),
            // 10
            (
                ToastFacts {
                    show: Some(-2_147_467_259),
                    after: None,
                    ..base
                },
                0,
                ShowFailed,
                true,
            ),
            (
                ToastFacts {
                    after: Some(Ok(Setting::DisabledForApplication)),
                    ..base
                },
                0,
                SwitchedOff,
                true,
            ),
            (
                ToastFacts {
                    after: Some(Ok(Setting::DisabledByManifest)),
                    ..base
                },
                0,
                SettingUnknown,
                true,
            ),
            (
                ToastFacts {
                    build: Some(-2_147_024_809),
                    show: None,
                    after: None,
                    ..base
                },
                0,
                BuildFailed,
                true,
            ),
            (
                ToastFacts {
                    after: Some(Ok(Setting::Other(5))),
                    ..base
                },
                0,
                SettingUnknown,
                true,
            ),
            (
                ToastFacts {
                    after: Some(Err(-1)),
                    ..base
                },
                0,
                Unregistered,
                true,
            ),
            (
                ToastFacts {
                    after: None,
                    ..base
                },
                0,
                Unregistered,
                true,
            ),
            (
                ToastFacts {
                    show: None,
                    after: None,
                    ..base
                },
                0,
                ShowFailed,
                false,
            ),
        ];
        for (facts, streak, reason, showed) in table {
            let verdict = toast_verdict(&facts, streak);
            assert_eq!(verdict.hold, Some(reason), "{facts:?}");
            assert_eq!(verdict.answer, held(reason, showed), "{facts:?}");
        }
    }

    #[test]
    fn an_earlier_rule_wins_over_a_later_one() {
        use HoldReason::*;
        let worst = ToastFacts {
            app_id: true,
            platform: Ok(()),
            user: Ok(UserState::QuietTime),
            mode: Some(Ok(Mode::PriorityOnly)),
            before: Ok(Setting::DisabledForApplication),
            build: None,
            show: None,
            after: None,
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(SwitchedOff));
        let worst = ToastFacts {
            before: Ok(Setting::Enabled),
            ..worst
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(DoNotDisturb));
        let worst = ToastFacts {
            mode: None,
            ..worst
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(QuietTime));
        let worst = ToastFacts {
            before: Err(1),
            ..worst
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(Unregistered));
        let worst = ToastFacts {
            platform: Err(PlatformStep::Factory),
            ..worst
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(Factory));
        let worst = ToastFacts {
            app_id: false,
            ..worst
        };
        assert_eq!(toast_verdict(&worst, 0).hold, Some(NoAppId));
    }

    #[test]
    fn a_failed_or_unknown_user_state_is_no_known_suppression_and_shows() {
        for user in [Err(-5), Ok(UserState::Other(0)), Ok(UserState::Other(99))] {
            let facts = ToastFacts { user, ..clear() };
            assert_eq!(pre_show(&facts, 0), PreShow::Show, "{facts:?}");
            assert_eq!(toast_verdict(&facts, 0).answer, Answer::Shown);
        }
    }

    #[test]
    fn a_build_with_no_mode_is_not_held() {
        let facts = ToastFacts {
            mode: None,
            ..clear()
        };
        assert_eq!(toast_verdict(&facts, 0).answer, Answer::Shown);
    }

    #[test]
    fn the_busy_hold_lasts_three_checks_then_shows_and_the_streak_resets() {
        let facts = ToastFacts {
            user: Ok(UserState::FullScreen),
            ..clear()
        };
        let mut streak = 0;
        for n in 1..=BUSY_HOLDS {
            let verdict = toast_verdict(&facts, streak);
            assert_eq!(verdict.hold, Some(HoldReason::Busy), "check {n}");
            assert_eq!(verdict.busy_streak, n);
            streak = verdict.busy_streak;
        }
        let verdict = toast_verdict(&facts, streak);
        assert_eq!(verdict.answer, Answer::Shown, "the fourth check shows");
        assert_eq!(verdict.busy_streak, 0);
        // A busy show that the system then fails is a show-failed, and also resets the streak.
        let failed = ToastFacts {
            show: Some(-1),
            after: None,
            ..facts
        };
        let verdict = toast_verdict(&failed, streak);
        assert_eq!(verdict.hold, Some(HoldReason::ShowFailed));
        assert_eq!(verdict.busy_streak, 0);
    }

    #[test]
    fn any_other_hold_resets_the_busy_streak() {
        let facts = ToastFacts {
            user: Ok(UserState::QuietTime),
            ..clear()
        };
        assert_eq!(toast_verdict(&facts, 2).busy_streak, 0);
    }

    #[test]
    fn the_raw_values_map_as_the_system_defines_them() {
        let settings = [
            Setting::Enabled,
            Setting::DisabledForApplication,
            Setting::DisabledForUser,
            Setting::DisabledByGroupPolicy,
            Setting::DisabledByManifest,
        ];
        for (raw, want) in (0..).zip(settings) {
            assert_eq!(Setting::from_raw(raw), want);
        }
        assert_eq!(Setting::from_raw(5), Setting::Other(5));
        assert_eq!(Setting::from_raw(-1), Setting::Other(-1));
        let users = [
            UserState::NotPresent,
            UserState::Busy,
            UserState::FullScreen,
            UserState::Presentation,
            UserState::Accepts,
            UserState::QuietTime,
            UserState::App,
        ];
        for (raw, want) in (1..).zip(users) {
            assert_eq!(UserState::from_raw(raw), want);
        }
        assert_eq!(UserState::from_raw(0), UserState::Other(0));
        assert_eq!(UserState::from_raw(8), UserState::Other(8));
        assert_eq!(Mode::from_raw(0), Mode::Unrestricted);
        assert_eq!(Mode::from_raw(1), Mode::PriorityOnly);
        assert_eq!(Mode::from_raw(2), Mode::AlarmsOnly);
        assert_eq!(Mode::from_raw(3), Mode::Other(3));
    }

    #[test]
    fn the_reason_codes_are_plain_log_words() {
        let all = [
            HoldReason::NoAppId,
            HoldReason::ComInit,
            HoldReason::WinrtMissing,
            HoldReason::Factory,
            HoldReason::Unregistered,
            HoldReason::SwitchedOff,
            HoldReason::SettingUnknown,
            HoldReason::DoNotDisturb,
            HoldReason::ModeUnknown,
            HoldReason::QuietTime,
            HoldReason::Away,
            HoldReason::Busy,
            HoldReason::BuildFailed,
            HoldReason::ShowFailed,
        ];
        let mut seen = std::collections::HashSet::new();
        for reason in all {
            let code = reason.code();
            assert!((1..=40).contains(&code.len()));
            assert!(code.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
            assert!(seen.insert(code), "{code} is used twice");
        }
    }

    /// Every combination of the facts that matter, small enough to run in full.
    fn every_facts() -> Vec<ToastFacts> {
        let platforms = [
            Ok(()),
            Err(PlatformStep::ComInit),
            Err(PlatformStep::WinrtMissing),
            Err(PlatformStep::Factory),
        ];
        let users = [
            Err(-1),
            Ok(UserState::NotPresent),
            Ok(UserState::Busy),
            Ok(UserState::FullScreen),
            Ok(UserState::Presentation),
            Ok(UserState::Accepts),
            Ok(UserState::QuietTime),
            Ok(UserState::App),
            Ok(UserState::Other(42)),
        ];
        let modes = [
            None,
            Some(Err(-1)),
            Some(Ok(Mode::Unrestricted)),
            Some(Ok(Mode::PriorityOnly)),
            Some(Ok(Mode::AlarmsOnly)),
            Some(Ok(Mode::Other(3))),
        ];
        let settings = [
            Err(-2_147_023_728),
            Ok(Setting::Enabled),
            Ok(Setting::DisabledForApplication),
            Ok(Setting::DisabledForUser),
            Ok(Setting::DisabledByGroupPolicy),
            Ok(Setting::DisabledByManifest),
            Ok(Setting::Other(8)),
        ];
        let shows = [None, Some(0), Some(1), Some(-2_147_467_259)];
        let mut all = Vec::new();
        for app_id in [false, true] {
            for platform in platforms {
                for user in users {
                    for mode in modes {
                        for before in settings {
                            for show in shows {
                                for after in std::iter::once(None).chain(settings.map(Some)) {
                                    all.push(ToastFacts {
                                        app_id,
                                        platform,
                                        user,
                                        mode,
                                        before,
                                        build: None,
                                        show,
                                        after,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        all
    }

    #[test]
    fn windows_never_refuses_and_a_show_is_asked_for_only_by_rule_ten() {
        for facts in every_facts() {
            for streak in 0..=BUSY_HOLDS.saturating_add(1) {
                let verdict = toast_verdict(&facts, streak);
                assert_ne!(verdict.answer, Answer::Refused, "{facts:?}");
                let may_show = pre_show(&facts, streak) == PreShow::Show;
                // The two functions agree: a hold before the show is never a show or a counted show.
                let together = matches!(
                    (verdict.answer, verdict.hold),
                    (Answer::Shown, None) | (Answer::Withheld { .. }, Some(_))
                );
                assert!(
                    together,
                    "an answer and a hold that do not go together: {facts:?}"
                );
                if verdict.answer == Answer::Shown {
                    assert!(may_show, "{facts:?}");
                    assert!(facts.show.is_some_and(|hr| hr >= 0), "{facts:?}");
                    assert_eq!(facts.after, Some(Ok(Setting::Enabled)), "{facts:?}");
                }
                if let (Answer::Withheld { showed }, Some(reason)) = (verdict.answer, verdict.hold)
                    && !may_show
                {
                    // A hold before the show is never a counted show.
                    assert!(!showed, "{facts:?}");
                    assert_eq!(pre_show(&facts, streak), PreShow::Hold(reason));
                }
                // Shown needs every condition of design 2.4 at once.
                if verdict.answer == Answer::Shown {
                    assert!(facts.app_id && facts.platform.is_ok());
                    assert_eq!(facts.before, Ok(Setting::Enabled));
                    assert!(!matches!(facts.mode, Some(Ok(m)) if m != Mode::Unrestricted));
                    assert!(facts.mode.is_none() || matches!(facts.mode, Some(Ok(_))));
                    assert!(!matches!(
                        facts.user,
                        Ok(UserState::QuietTime | UserState::NotPresent)
                    ));
                }
            }
        }
    }

    #[test]
    fn the_busy_streak_only_grows_on_a_busy_hold() {
        for facts in every_facts() {
            let verdict = toast_verdict(&facts, 2);
            match verdict.hold {
                Some(HoldReason::Busy) => assert_eq!(verdict.busy_streak, 3),
                _ => assert_eq!(verdict.busy_streak, 0),
            }
        }
    }
}
