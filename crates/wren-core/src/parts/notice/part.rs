// SPDX-License-Identifier: AGPL-3.0-or-later
//! The notice part's state machine (design sections 2.5, 3.2, 4.1, 4.2 and 4.4).
//!
//! The machine does no read itself. The caller starts a status read when [`Report::start_read`]
//! is true and passes the result back in the next [`Input`] as [`ReadFeed::Came`]. A read that
//! has not come back within 5 seconds is a read error, and no second read starts until the first
//! one returns. Everything else (the poll, the presence file, the notification timers) runs in
//! [`NoticePart::step`], on the clocks of [`Env`].

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::time::Duration;

use crate::clock::{Clock, UtcTime};
use crate::ifaces::{IconState, LocalTime, NoticeFiles, ProcessId, ProcessInfo};
use crate::panel::{Row, panel};
use crate::parts::notice::notify::{Answer, OfferFacts, SignIn};
use crate::parts::notice::presence::{self, Content};
use crate::parts::notice::yield_rule::{Role, decide};
use crate::status::{Handed, Outcome, Status, WhenHidden, check};

/// The poll interval (design section 4.4): every 30 seconds, and at wake.
pub const POLL_EVERY: Duration = Duration::from_secs(30);
/// The status read deadline (design section 4.4).
pub const READ_DEADLINE: Duration = Duration::from_secs(5);

/// The clocks, the interfaces and the locale the machine reads on each step.
pub struct Env<'a> {
    /// Wall and steady clocks.
    pub clock: &'a dyn Clock,
    /// The notice's files.
    pub files: &'a dyn NoticeFiles,
    /// Process facts for the yield rule.
    pub procs: &'a dyn ProcessInfo,
    /// The local zone, read again on every step.
    pub local: &'a dyn LocalTime,
    /// The app version, for the version row and the presence file.
    pub version: &'a str,
}

/// What came back from a read the caller started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFeed {
    /// Nothing came back in this step.
    Nothing,
    /// The read's result: steps 1 to 7 of design section 4.1, as the native layer found them.
    Came(Handed),
}

/// What the caller tells the machine on a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// A read result, if one came back.
    pub read: ReadFeed,
    /// The icon's state now, from the native layer.
    pub icon: IconState,
    /// The system's answer for a notification shown earlier, if one came.
    pub notify: Option<Answer>,
}

impl Input {
    /// A step with no read result and no answer.
    pub fn idle(icon: IconState) -> Self {
        Self {
            read: ReadFeed::Nothing,
            icon,
            notify: None,
        }
    }
}

/// What the presence file did on a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceStep {
    /// Nothing was due.
    Idle,
    /// The presence file was written.
    Written,
    /// The write failed, or its content could not be made. The notice stays; the next poll tries again.
    WriteFailed,
    /// The tray may not write (`can_write_presence` said no) and shows the notice only. When another
    /// app's file holds the role instead (show only, or yielded), the step reports `Idle`: read the
    /// role from `NoticePart::role`.
    NotWriter,
    /// The tray's own presence file was deleted.
    Deleted,
    /// The delete failed. The file is then stale or of another process, and the agent reports it.
    DeleteFailed,
}

/// What the native layer does on a step.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The caller starts a status read now, and passes its result in the next step.
    pub start_read: bool,
    /// A notice applies (on, or yielded in this session).
    pub notice_on: bool,
    /// Quit of the program and the notice's stop are blocked (design 3.2), as
    /// [`NoticePart::blocks_quit`] says after this step.
    pub blocks_quit: bool,
    /// The monitoring icon is wanted now: the notice is on and this tray shows it.
    pub icon: bool,
    /// The panel rows, when the icon is wanted. `None` otherwise.
    pub panel: Option<Vec<Row>>,
    /// Show the sign-in notification now.
    pub show_notification: bool,
    /// The notification's tries ran out on this step: a cap of [`Tries`](crate::parts::notice::notify::Tries)
    /// was reached, and no notification is confirmed for the rest of this run (design 4.4).
    pub notify_gave_up: bool,
    /// What the presence file did on this step.
    pub presence: PresenceStep,
}

/// The notice part. One per run of the tray.
#[derive(Debug)]
pub struct NoticePart {
    me: ProcessId,
    /// What the panel shows: the last read result that the display keeps. `None` is the notice off.
    shown: Option<Outcome>,
    /// The good read whose detail a read error keeps (design 4.1): the last good read of this
    /// run, while no untrusted read and no end of the notice has come after it.
    last_good: Option<Status>,
    /// A read in this run found the file (good or untrusted).
    found_this_run: bool,
    /// A read in this run has answered, by any result or by missing its deadline.
    answered: bool,
    /// One not-found answer has kept the display (design 4.1, one more poll).
    kept_once: bool,
    /// Steady time at which the read in flight started.
    in_flight: Option<Duration>,
    /// The read in flight missed its deadline, which was then a read error.
    timed_out: bool,
    /// Steady time of the next poll.
    next_poll: Duration,
    /// This tray's role, decided at the last presence check. `None` while the notice is off.
    role: Option<Role>,
    /// Whether the icon was present on the last step.
    icon_present: bool,
    /// The sign-in notification of this run.
    sign_in: SignIn,
    /// The `icon` and `notified_at` last written, to write again when either changes.
    written: Option<(IconState, Option<UtcTime>)>,
    /// The own presence file was deleted for the current off period (design 2.5, row 1).
    absent_cleared: bool,
}

impl NoticePart {
    /// A notice part for the tray process `me`. Nothing is read or shown until the first step.
    pub fn new(me: ProcessId) -> Self {
        Self {
            me,
            shown: None,
            last_good: None,
            found_this_run: false,
            answered: false,
            kept_once: false,
            in_flight: None,
            timed_out: false,
            next_poll: Duration::ZERO,
            role: None,
            icon_present: false,
            sign_in: SignIn::Idle,
            written: None,
            absent_cleared: false,
        }
    }

    /// The steady time at which the read in flight misses its deadline. `None` when no read is in
    /// flight, or when it has already timed out.
    fn read_deadline(&self) -> Option<Duration> {
        if self.timed_out {
            return None;
        }
        self.in_flight
            .map(|started| started.saturating_add(READ_DEADLINE))
    }

    /// Whether a notice applies: on, or yielded to another app in this session (design 3.2, O16).
    pub fn notice_on(&self) -> bool {
        self.shown.is_some()
    }

    /// Whether Quit of the program and the notice's stop are blocked (design 3.2, O12 A). True
    /// while [`Self::notice_on`] is, and also before the first read of this run has answered:
    /// until then the tray does not know that no notice applies. So it is false only after a
    /// not-found answer (design 11.1).
    pub fn blocks_quit(&self) -> bool {
        self.notice_on() || !self.answered
    }

    /// Whether a second instance's request shows the notice again (design 5.2): a notice applies and
    /// the `when_hidden` in force is not `icon_only`. Untrusted and read-error displays count as
    /// `notify_and_report` (or the last good read's value, for a read error after one).
    pub fn second_instance_offer(&self) -> bool {
        self.notice_on() && self.when_in_force() != WhenHidden::IconOnly
    }

    /// Whether this tray has yielded the notice to another app in this session.
    pub fn yielded(&self) -> bool {
        self.role == Some(Role::Yield)
    }

    /// This tray's role, as the last presence check decided it. `None` while the notice is off.
    pub fn role(&self) -> Option<Role> {
        self.role
    }

    /// The steady time of the next thing the machine must look at: a poll, a read deadline, or
    /// a notification timer.
    pub fn next_wake(&self) -> Duration {
        let mut at = self.next_poll;
        if let Some(deadline) = self.read_deadline() {
            at = at.min(deadline);
        }
        if let Some(wake) = self.sign_in.next_wake() {
            at = at.min(wake);
        }
        at
    }

    /// The machine was asleep and has woken (design 4.4): poll at once, and start each running
    /// notification timer again from now. The not-found count is a count of polls and is kept.
    pub fn wake(&mut self, clock: &dyn Clock) {
        let now = clock.steady();
        self.next_poll = now;
        self.sign_in.wake(now);
    }

    /// Runs the machine once at the clocks' current times.
    pub fn step(&mut self, env: &Env<'_>, input: Input) -> Report {
        let now = env.clock.steady();
        let wall = env.clock.wall();
        let mut result_arrived = false;

        if self.read_deadline().is_some_and(|deadline| now >= deadline) {
            self.timed_out = true;
            self.apply(Outcome::ReadError);
            result_arrived = true;
        }
        if let ReadFeed::Came(handed) = input.read {
            self.in_flight = None;
            self.timed_out = false;
            self.apply(check(handed, wall));
            result_arrived = true;
        }

        let poll_due = now >= self.next_poll;
        if poll_due {
            self.next_poll = now.saturating_add(POLL_EVERY);
        }
        // A poll that starts a read does nothing else: the rest waits for the read's result, so
        // one poll never reads the presence file on a display that is not yet updated.
        let start_read = poll_due && self.in_flight.is_none() && !result_arrived;
        if start_read {
            self.in_flight = Some(now);
            self.timed_out = false;
        }
        let presence_work = !start_read && (poll_due || result_arrived);

        let mut presence_step = PresenceStep::Idle;
        if !self.notice_on() {
            self.icon_present = false;
            self.sign_in.icon_removed();
            self.role = None;
            self.written = None;
            // Design 2.5, row 1: with no notice, the own file is deleted once per off period.
            if !self.absent_cleared {
                self.absent_cleared = true;
                presence_step = match env.files.delete_own_presence(self.me) {
                    Ok(()) => PresenceStep::Deleted,
                    Err(_) => PresenceStep::DeleteFailed,
                };
            }
        }

        // The system's answer first: a confirmed notification changes `notified_at`, which is a
        // reason to write between polls.
        let sign_in_before = self.sign_in;
        if let Some(answer) = input.notify {
            self.sign_in.answer(answer, wall, now);
        }
        let current = (input.icon, self.sign_in.notified_at());
        // A write for a change between polls is a write like any other: the yield rule is read
        // again before it (design 4.3, "before each write").
        let changed_writer = self.written != Some(current) && self.role.is_some_and(Role::writes);

        if self.notice_on() && (presence_work || changed_writer) {
            let read = env.files.read_presence();
            let mut role = decide(&read, self.me, wall, env.procs);
            if role.writes() && env.files.can_write_presence().is_err() {
                role = Role::ShowOnly;
                presence_step = PresenceStep::NotWriter;
            }
            self.role = Some(role);
        }

        let icon_now = self.notice_on() && self.role.is_some_and(Role::shows);
        if icon_now != self.icon_present {
            self.icon_present = icon_now;
            if icon_now {
                self.sign_in.icon_added(now);
            } else {
                self.sign_in.icon_removed();
            }
        }

        let facts = OfferFacts {
            notice_on: self.notice_on(),
            yielded: self.yielded(),
            when: self.when_in_force(),
            icon: input.icon,
        };
        let show_notification = self.sign_in.tick(now, &facts);
        // A try that was waiting or due again and now has no future: the caps ended it, unless the
        // system itself refused it.
        let notify_gave_up = matches!(sign_in_before, SignIn::Waiting(..) | SignIn::Retry(..))
            && self.sign_in == SignIn::Done(None)
            && input.notify != Some(Answer::Refused);

        let changed = self.written != Some(current);
        if self.notice_on() && self.role.is_some_and(Role::writes) && (presence_work || changed) {
            presence_step = self.write(env, wall, current);
        }

        let rows = if icon_now { self.render(env) } else { None };
        Report {
            start_read,
            notice_on: self.notice_on(),
            blocks_quit: self.blocks_quit(),
            icon: icon_now,
            panel: rows,
            show_notification,
            notify_gave_up,
            presence: presence_step,
        }
    }

    /// Writes the presence file with the icon and `notified_at` of `current`. Records them as
    /// written only when the write worked.
    fn write(
        &mut self,
        env: &Env<'_>,
        wall: UtcTime,
        current: (IconState, Option<UtcTime>),
    ) -> PresenceStep {
        let (icon, notified_at) = current;
        let bytes = presence::content(&Content {
            me: self.me,
            written_at: wall,
            app_version: env.version,
            icon,
            notified_at,
        });
        let Ok(bytes) = bytes else {
            return PresenceStep::WriteFailed;
        };
        match env.files.write_presence(&bytes) {
            Ok(()) => {
                self.written = Some(current);
                PresenceStep::Written
            }
            Err(_) => PresenceStep::WriteFailed,
        }
    }

    /// Applies one read result to what the panel shows (design 4.1, 2.5).
    fn apply(&mut self, outcome: Outcome) {
        self.answered = true;
        match outcome {
            Outcome::NotFound => {
                // Off at once, unless a read in this run found the file and this is the first
                // not-found answer after it: that one keeps the display for one more poll.
                if self.shown.is_some() {
                    if self.found_this_run && !self.kept_once {
                        self.kept_once = true;
                    } else {
                        self.shown = None;
                        self.kept_once = false;
                        // The notice ended. A later read error is "no good read": it must not
                        // bring back the detail of a file that is gone.
                        self.last_good = None;
                    }
                }
            }
            Outcome::Good(status) => {
                let status: Status = *status;
                self.absent_cleared = false;
                self.found_this_run = true;
                self.kept_once = false;
                self.last_good = Some(status.clone());
                self.shown = Some(Outcome::Good(Box::new(status)));
            }
            Outcome::Untrusted(reason) => {
                self.absent_cleared = false;
                self.found_this_run = true;
                self.kept_once = false;
                // The fixed sentence alone took the detail's place, "whatever came before"
                // (design 4.1). A read error after it has no good read to keep.
                self.last_good = None;
                self.shown = Some(Outcome::Untrusted(reason));
            }
            Outcome::ReadError => {
                self.absent_cleared = false;
                self.kept_once = false;
                self.shown = Some(Outcome::ReadError);
            }
        }
    }

    /// The `when_hidden` in force: the display's own, the last good read's for a read error after
    /// one, and `notify_and_report` where the fixed sentence alone is shown (design 2.4).
    fn when_in_force(&self) -> WhenHidden {
        match &self.shown {
            Some(Outcome::Good(status)) => status.when_hidden,
            Some(Outcome::ReadError) => self
                .last_good
                .as_ref()
                .map_or(WhenHidden::NotifyAndReport, |status| status.when_hidden),
            _ => WhenHidden::NotifyAndReport,
        }
    }

    /// The panel rows for the display in force, with the local zone of this step.
    fn render(&self, env: &Env<'_>) -> Option<Vec<Row>> {
        let shown = self.shown.as_ref()?;
        panel(shown, env.local, env.version, self.last_good.as_ref())
    }
}
