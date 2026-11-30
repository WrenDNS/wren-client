// SPDX-License-Identifier: AGPL-3.0-or-later
//! The notice part's state machine (design sections 2.5, 4.1, 4.2 and 4.4), driven by the manual
//! clock, the fake files and the fake process facts.

mod common;

use std::time::Duration;

use common::{Files, Procs, Zone, found, me, not_found, other_presence, read_error, status_bytes};
use wren_core::clock::ManualClock;
use wren_core::ifaces::{IconState, NoticeFiles, PresenceRead, ProcessId};
use wren_core::panel::Row;
use wren_core::parts::notice::notify::Answer;
use wren_core::parts::notice::part::{Env, Input, NoticePart, PresenceStep, ReadFeed, Report};
use wren_core::parts::notice::yield_rule::Role;

const MONITORED: &str = "This computer is monitored by WrenXDR for your household's security.";
const VERSION: &str = "Wren 0.1.0";
const STATUS_UNKNOWN: &str = "Status unknown.";

/// The clocks, files, process facts and zone of one test.
struct Rig {
    clock: ManualClock,
    files: Files,
    procs: Procs,
    zone: Zone,
}

impl Rig {
    fn new() -> Self {
        Self {
            clock: ManualClock::new(common::at(common::NOW_SECS)),
            files: Files::default(),
            procs: Procs::default(),
            zone: Zone::default(),
        }
    }

    fn env(&self) -> Env<'_> {
        Env {
            clock: &self.clock,
            files: &self.files,
            procs: &self.procs,
            local: &self.zone,
            version: "0.1.0",
        }
    }

    fn set_status(&self, handed: wren_core::status::Handed) {
        *self.files.status.borrow_mut() = handed;
    }

    fn later(&self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
    }
}

fn new_part() -> NoticePart {
    NoticePart::new(me())
}

/// One poll as the run loop does it: a step that starts a read, the read done at once, and the
/// step with its result.
fn poll(part: &mut NoticePart, rig: &Rig, icon: IconState) -> Report {
    let first = part.step(&rig.env(), Input::idle(icon));
    if !first.start_read {
        return first;
    }
    let handed = rig.files.read_status();
    let mut second = part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Came(handed),
            icon,
            notify: None,
        },
    );
    // The step that starts a read can also decide a notification; the caller acts on every report.
    second.show_notification |= first.show_notification;
    second
}

/// The rows of a panel as their words, the link as its label.
fn words(report: &Report) -> Vec<String> {
    report
        .panel
        .as_ref()
        .map(|rows| {
            rows.iter()
                .map(|row| match row {
                    Row::Text(text) => text.clone(),
                    Row::Link { label, .. } => label.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn good() -> wren_core::status::Handed {
    found(common::good_bytes())
}

fn untrusted() -> wren_core::status::Handed {
    found(b"not json".to_vec())
}

fn stopped() -> wren_core::status::Handed {
    found(status_bytes(
        "stopped",
        "2026-11-30T09:00:00Z",
        "notify_and_report",
        "live",
    ))
}

fn earlier() -> ProcessId {
    ProcessId {
        pid: 100,
        start: me().start - 1,
    }
}

#[test]
fn at_start_a_not_found_answer_leaves_the_notice_off_and_writes_nothing() {
    let rig = Rig::new();
    // A separate rig, so the probe's own first step does not count in this rig's deletes.
    let other = Rig::new();
    let mut probe = new_part();
    let first = probe.step(&other.env(), Input::idle(IconState::Unknown));
    assert!(first.start_read, "the first poll starts a read");
    assert!(!first.notice_on);
    let mut part = new_part();
    rig.set_status(not_found());
    let report = poll(&mut part, &rig, IconState::Unknown);
    assert!(!report.notice_on);
    assert!(!report.icon);
    assert_eq!(report.panel, None);
    assert_eq!(report.presence, PresenceStep::Idle);
    assert!(rig.files.writes.borrow().is_empty());
    // Design 2.5, row 1: the own file is deleted if one is there, once for this off period.
    assert_eq!(rig.files.deletes.get(), 1);
    assert_eq!(part.role(), None);
    assert!(!part.blocks_quit());
}

#[test]
fn a_found_file_shows_the_full_panel_and_writes_at_every_poll() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    let report = poll(&mut part, &rig, IconState::Shown);
    assert!(report.notice_on && report.icon);
    let rows = words(&report);
    assert_eq!(rows.first().map(String::as_str), Some(MONITORED));
    assert_eq!(rows.last().map(String::as_str), Some(VERSION));
    assert!(rows.len() > 2, "{rows:?}");
    assert_eq!(report.presence, PresenceStep::Written);
    assert_eq!(rig.files.writes.borrow().len(), 1);
    rig.later(30);
    let again = poll(&mut part, &rig, IconState::Shown);
    assert_eq!(again.presence, PresenceStep::Written);
    assert_eq!(rig.files.writes.borrow().len(), 2);
    let written = String::from_utf8(rig.files.writes.borrow()[1].clone()).expect("utf-8");
    assert!(
        written.starts_with("{\"schema\":1,\"written_at\":\"2026-11-30T09:00:30Z\""),
        "{written}"
    );
}

#[test]
fn one_not_found_after_a_found_read_keeps_the_display_and_the_second_turns_the_notice_off() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    let shown = poll(&mut part, &rig, IconState::Shown);
    rig.set_status(not_found());
    rig.later(30);
    let kept = poll(&mut part, &rig, IconState::Shown);
    assert!(kept.notice_on, "one more poll keeps the display");
    assert_eq!(words(&kept), words(&shown));
    // The first poll of the run found the notice off, and deleted the own file once (2.5, row 1).
    assert_eq!(rig.files.deletes.get(), 1);
    rig.later(30);
    let off = poll(&mut part, &rig, IconState::Shown);
    assert!(!off.notice_on);
    assert!(!off.icon);
    assert_eq!(off.panel, None);
    assert_eq!(
        rig.files.deletes.get(),
        2,
        "the notice turning off deletes the own file once more"
    );
    assert!(!part.blocks_quit());
}

#[test]
fn a_found_read_between_two_not_found_answers_starts_the_count_again() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    rig.set_status(not_found());
    rig.later(30);
    assert!(poll(&mut part, &rig, IconState::Shown).notice_on);
    rig.set_status(good());
    rig.later(30);
    assert!(poll(&mut part, &rig, IconState::Shown).notice_on);
    rig.set_status(not_found());
    rig.later(30);
    assert!(
        poll(&mut part, &rig, IconState::Shown).notice_on,
        "the count restarts at the found read"
    );
    rig.later(30);
    assert!(!poll(&mut part, &rig, IconState::Shown).notice_on);
}

#[test]
fn a_sleep_between_two_not_found_reads_still_counts_two_polls() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    rig.set_status(not_found());
    rig.later(30);
    assert!(poll(&mut part, &rig, IconState::Shown).notice_on);
    // The machine slept for an hour and woke: the next poll is at once, and it is a second poll.
    rig.later(3600);
    part.wake(&rig.clock);
    assert!(!poll(&mut part, &rig, IconState::Shown).notice_on);
}

#[test]
fn an_untrusted_read_after_a_good_one_shows_the_fixed_sentence_alone_at_once() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    rig.set_status(untrusted());
    rig.later(30);
    let report = poll(&mut part, &rig, IconState::Shown);
    assert_eq!(
        words(&report),
        vec![MONITORED.to_owned(), VERSION.to_owned()]
    );
    assert_eq!(
        report.presence,
        PresenceStep::Written,
        "the notice stays and is written"
    );
}

#[test]
fn a_read_error_after_a_good_read_keeps_the_last_panel_with_status_unknown() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    let full = words(&poll(&mut part, &rig, IconState::Shown));
    rig.set_status(read_error());
    rig.later(30);
    let kept = words(&poll(&mut part, &rig, IconState::Shown));
    assert_eq!(
        kept.len(),
        full.len() + 1,
        "row 2 is added: Status unknown."
    );
    assert_eq!(kept.get(1).map(String::as_str), Some(STATUS_UNKNOWN));
    assert_eq!(kept.last().map(String::as_str), Some(VERSION));
}

#[test]
fn a_read_error_after_a_stopped_read_shows_status_unknown_not_the_stopped_line() {
    let rig = Rig::new();
    rig.set_status(stopped());
    let mut part = new_part();
    let before = words(&poll(&mut part, &rig, IconState::Shown));
    assert!(
        before[1].starts_with("The WrenXDR agent on this computer has been stopped since"),
        "{before:?}"
    );
    rig.set_status(read_error());
    rig.later(30);
    let after = words(&poll(&mut part, &rig, IconState::Shown));
    assert_eq!(after.get(1).map(String::as_str), Some(STATUS_UNKNOWN));
}

#[test]
fn a_read_error_with_no_good_read_in_the_run_shows_the_fixed_sentence_alone() {
    let rig = Rig::new();
    rig.set_status(read_error());
    let mut part = new_part();
    let report = poll(&mut part, &rig, IconState::Unknown);
    assert!(report.notice_on);
    assert_eq!(
        words(&report),
        vec![MONITORED.to_owned(), VERSION.to_owned()]
    );
}

#[test]
fn a_good_read_after_each_other_state_gives_the_full_panel_at_once() {
    let rig = Rig::new();
    let mut part = new_part();
    rig.set_status(read_error());
    let fixed = words(&poll(&mut part, &rig, IconState::Shown));
    rig.set_status(good());
    rig.later(30);
    let full = words(&poll(&mut part, &rig, IconState::Shown));
    assert!(full.len() > fixed.len());
    rig.set_status(untrusted());
    rig.later(30);
    assert_eq!(words(&poll(&mut part, &rig, IconState::Shown)).len(), 2);
    rig.set_status(good());
    rig.later(30);
    assert_eq!(words(&poll(&mut part, &rig, IconState::Shown)), full);
}

#[test]
fn a_read_that_misses_its_deadline_is_a_read_error_and_no_second_read_starts_until_it_returns() {
    let rig = Rig::new();
    let mut part = new_part();
    let started = part.step(&rig.env(), Input::idle(IconState::Shown));
    assert!(started.start_read);
    // The read does not come back. Five seconds later the read is a read error.
    rig.later(5);
    let timed_out = part.step(&rig.env(), Input::idle(IconState::Shown));
    assert!(!timed_out.start_read);
    assert!(timed_out.notice_on);
    assert_eq!(
        words(&timed_out),
        vec![MONITORED.to_owned(), VERSION.to_owned()]
    );
    // The next poll does not start a second read while the first is still out.
    rig.later(25);
    let poll_while_stuck = part.step(&rig.env(), Input::idle(IconState::Shown));
    assert!(!poll_while_stuck.start_read);
    // The late answer comes back and is shown.
    rig.set_status(good());
    let late = part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Came(rig.files.read_status()),
            icon: IconState::Shown,
            notify: None,
        },
    );
    assert!(late.notice_on);
    assert!(words(&late).len() > 2, "{:?}", words(&late));
    // With the read returned, the next poll starts one again.
    rig.later(30);
    assert!(
        part.step(&rig.env(), Input::idle(IconState::Shown))
            .start_read
    );
}

#[test]
fn the_next_wake_is_the_read_deadline_while_a_read_is_out_and_the_poll_otherwise() {
    let rig = Rig::new();
    let mut part = new_part();
    let started = part.step(&rig.env(), Input::idle(IconState::Shown));
    assert!(started.start_read);
    assert_eq!(part.next_wake(), Duration::from_secs(5));
    rig.later(5);
    part.step(&rig.env(), Input::idle(IconState::Shown));
    // The read timed out and the icon was added: the five-second decision (at 10 s) is next.
    assert_eq!(part.next_wake(), Duration::from_secs(10));
    rig.later(5);
    part.step(&rig.env(), Input::idle(IconState::Shown));
    assert_eq!(part.next_wake(), Duration::from_secs(30));
}

#[test]
fn flapping_between_good_and_untrusted_follows_every_poll() {
    let rig = Rig::new();
    let mut part = new_part();
    for round in 0..6 {
        rig.set_status(if round % 2 == 0 { good() } else { untrusted() });
        if round > 0 {
            rig.later(30);
        }
        let len = words(&poll(&mut part, &rig, IconState::Shown)).len();
        assert_eq!(len == 2, round % 2 == 1, "round {round}");
    }
}

#[test]
fn a_wall_clock_jump_forward_and_back_changes_the_freshness_of_another_apps_file() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    let fresh = poll(&mut part, &rig, IconState::Shown);
    assert_eq!(
        part.role(),
        Some(Role::Yield),
        "fresh and earlier in this session"
    );
    assert!(!fresh.icon);
    // The wall clock jumps forward: the other file is stale, so this tray writes.
    rig.clock.set_wall(common::now_plus(500));
    rig.later(30);
    let jumped = poll(&mut part, &rig, IconState::Shown);
    assert_eq!(part.role(), Some(Role::Writer));
    assert_eq!(jumped.presence, PresenceStep::Written);
    // And back: the file is fresh again, so this tray yields.
    rig.clock.set_wall(common::now_plus(0));
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert_eq!(part.role(), Some(Role::Yield));
}

#[test]
fn an_earlier_app_of_this_session_makes_the_notice_yield_and_it_writes_nothing() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    let report = poll(&mut part, &rig, IconState::Shown);
    assert!(
        report.notice_on,
        "the notice applies, so it blocks quit (O16)"
    );
    assert!(!report.icon);
    assert_eq!(report.panel, None);
    assert_eq!(report.presence, PresenceStep::Idle);
    assert!(rig.files.writes.borrow().is_empty());
    assert!(part.yielded());
    assert!(part.blocks_quit());
    // The other app's file goes away; this tray becomes the writer within one poll.
    *rig.files.presence.borrow_mut() = PresenceRead::NoFile;
    rig.later(30);
    let took_over = poll(&mut part, &rig, IconState::Shown);
    assert!(took_over.icon);
    assert_eq!(took_over.presence, PresenceStep::Written);
    assert_eq!(rig.files.writes.borrow().len(), 1);
}

#[test]
fn an_earlier_app_in_another_session_shows_the_notice_and_does_not_write() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(false))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    let report = poll(&mut part, &rig, IconState::Shown);
    assert_eq!(part.role(), Some(Role::ShowOnly));
    assert!(report.icon);
    assert!(rig.files.writes.borrow().is_empty());
}

#[test]
fn a_tray_that_may_not_write_shows_the_notice_and_writes_nothing() {
    let rig = Rig::new();
    rig.set_status(good());
    rig.files.can_write.set(false);
    let mut part = new_part();
    let report = poll(&mut part, &rig, IconState::Shown);
    assert!(report.icon);
    assert_eq!(report.presence, PresenceStep::NotWriter);
    assert_eq!(part.role(), Some(Role::ShowOnly));
    assert!(rig.files.writes.borrow().is_empty());
}

#[test]
fn a_failed_write_is_tried_again_at_the_next_poll() {
    let rig = Rig::new();
    rig.set_status(good());
    rig.files.write_fails.set(true);
    let mut part = new_part();
    assert_eq!(
        poll(&mut part, &rig, IconState::Shown).presence,
        PresenceStep::WriteFailed
    );
    assert!(rig.files.writes.borrow().is_empty());
    rig.files.write_fails.set(false);
    rig.later(30);
    assert_eq!(
        poll(&mut part, &rig, IconState::Shown).presence,
        PresenceStep::Written
    );
}

#[test]
fn the_icon_change_is_written_at_once_and_a_confirmed_notification_is_written_at_once() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    assert_eq!(rig.files.writes.borrow().len(), 1);
    // The icon becomes hidden between polls: written at once, before the next poll.
    let hidden = part.step(&rig.env(), Input::idle(IconState::Hidden));
    assert_eq!(hidden.presence, PresenceStep::Written);
    assert_eq!(rig.files.writes.borrow().len(), 2);
    // The notification is due five seconds after the icon was added (here: at the first show).
    rig.later(5);
    let due = poll(&mut part, &rig, IconState::Hidden);
    assert!(due.show_notification);
    // The system confirms it: the time is written at once.
    rig.later(1);
    let confirmed = part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Nothing,
            icon: IconState::Hidden,
            notify: Some(Answer::Shown),
        },
    );
    assert_eq!(confirmed.presence, PresenceStep::Written);
    let last = String::from_utf8(
        rig.files
            .writes
            .borrow()
            .last()
            .cloned()
            .unwrap_or_default(),
    )
    .expect("utf-8");
    assert!(
        last.contains("\"notified_at\":\"2026-11-30T09:00:06Z\""),
        "{last}"
    );
}

#[test]
fn a_notification_is_shown_once_per_run_and_a_later_untrusted_read_starts_none() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
    part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Nothing,
            icon: IconState::Hidden,
            notify: Some(Answer::Shown),
        },
    );
    rig.set_status(untrusted());
    rig.later(30);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
    rig.later(400);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn an_unconfirmed_notification_is_tried_again_after_five_minutes_and_a_sleep_restarts_the_wait() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
    // The balloon is not confirmed. The machine sleeps for three seconds of the wait, then wakes.
    rig.later(3);
    part.wake(&rig.clock);
    rig.later(9);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
    // The wait started again at the wake: it ends at 10 s after the wake, not before.
    rig.later(1);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
    // Five minutes after the wait ended, the notification is tried again.
    rig.later(299);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
    rig.later(1);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn a_sleep_restarts_the_five_second_notification_delay() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    // The icon was added at the first poll. The machine sleeps at +3 s, and wakes.
    rig.later(3);
    part.wake(&rig.clock);
    rig.later(2);
    assert!(
        !poll(&mut part, &rig, IconState::Hidden).show_notification,
        "5 s from the first poll is too early"
    );
    rig.later(3);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn a_notification_is_not_shown_when_the_icon_is_shown_or_when_the_setting_is_icon_only() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    rig.later(5);
    assert!(!poll(&mut part, &rig, IconState::Shown).show_notification);

    let icon_only = common::status_bytes("running", "2026-11-30T09:00:00Z", "icon_only", "live");
    rig.set_status(found(icon_only));
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(!poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn a_notice_that_turns_on_mid_session_notifies_once() {
    let rig = Rig::new();
    let mut part = new_part();
    rig.set_status(not_found());
    poll(&mut part, &rig, IconState::Unknown);
    rig.later(100);
    rig.set_status(good());
    let on = poll(&mut part, &rig, IconState::Hidden);
    assert!(on.notice_on && !on.show_notification);
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn with_no_good_read_the_fixed_sentence_alone_counts_as_notify_and_report() {
    let rig = Rig::new();
    rig.set_status(untrusted());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
}

#[test]
fn blocks_quit_is_true_while_a_notice_applies_and_false_only_after_not_found_turns_it_off() {
    let mut rig = Rig::new();
    let mut part = new_part();
    rig.set_status(not_found());
    poll(&mut part, &rig, IconState::Unknown);
    assert!(!part.blocks_quit());
    rig.later(30);
    rig.set_status(good());
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.blocks_quit(), "shown");
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.blocks_quit(), "yielded in this session counts (O16)");
    *rig.files.presence.borrow_mut() = PresenceRead::NoFile;
    rig.set_status(untrusted());
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.blocks_quit(), "after an untrusted read");
    rig.set_status(read_error());
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.blocks_quit(), "after a read error");
    rig.set_status(not_found());
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.blocks_quit(), "one not-found answer keeps the display");
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert!(!part.blocks_quit(), "the second turns the notice part off");
}

#[test]
fn the_zone_is_read_again_at_every_poll_so_a_zone_change_shows_at_the_next_poll() {
    let rig = Rig::new();
    rig.set_status(stopped());
    rig.zone.offset.set(Some(0));
    let mut part = new_part();
    let before = words(&poll(&mut part, &rig, IconState::Shown));
    assert!(before[1].contains("since 2026-11-30 09:00."), "{before:?}");
    rig.zone.offset.set(Some(3600));
    rig.later(30);
    let after = words(&poll(&mut part, &rig, IconState::Shown));
    assert!(after[1].contains("since 2026-11-30 10:00."), "{after:?}");
}

#[test]
fn an_unknown_zone_shows_the_time_in_utc() {
    let rig = Rig::new();
    rig.set_status(stopped());
    rig.zone.offset.set(None);
    let mut part = new_part();
    let rows = words(&poll(&mut part, &rig, IconState::Shown));
    assert!(rows[1].contains("since 2026-11-30 09:00 UTC."), "{rows:?}");
}

#[test]
fn next_wake_before_any_read_is_the_first_poll_and_a_wake_polls_at_once() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    // The icon is shown from this poll, so the five-second decision is the next thing due.
    assert_eq!(part.next_wake(), Duration::from_secs(5));
    rig.later(10);
    part.wake(&rig.clock);
    assert_eq!(part.next_wake(), Duration::from_secs(10));
    assert!(
        part.step(&rig.env(), Input::idle(IconState::Shown))
            .start_read
    );
}

#[test]
fn a_tray_that_does_not_write_shows_the_notification_and_writes_no_notified_at() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(false))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    assert_eq!(part.role(), Some(Role::ShowOnly));
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
    rig.later(1);
    let confirmed = part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Nothing,
            icon: IconState::Hidden,
            notify: Some(Answer::Shown),
        },
    );
    assert_eq!(confirmed.presence, PresenceStep::Idle);
    assert!(
        rig.files.writes.borrow().is_empty(),
        "the writer's file is the other's"
    );
}

#[test]
fn the_own_file_is_deleted_once_per_off_period_and_again_in_the_next_one() {
    let rig = Rig::new();
    let mut part = new_part();
    rig.set_status(not_found());
    poll(&mut part, &rig, IconState::Unknown);
    rig.later(30);
    poll(&mut part, &rig, IconState::Unknown);
    rig.later(30);
    poll(&mut part, &rig, IconState::Unknown);
    assert_eq!(
        rig.files.deletes.get(),
        1,
        "no delete at every poll while absent"
    );
    rig.set_status(good());
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    rig.set_status(not_found());
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    rig.later(30);
    poll(&mut part, &rig, IconState::Shown);
    assert_eq!(
        rig.files.deletes.get(),
        2,
        "the next off period deletes once"
    );
}

#[test]
fn a_write_for_a_changed_icon_checks_the_yield_rule_again() {
    // Design 4.3: before each write the tray reads the presence file. A write made between polls
    // for a changed icon is a write like any other.
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    assert_eq!(part.role(), Some(Role::Writer));
    assert_eq!(rig.files.writes.borrow().len(), 1);
    // An earlier app of this session starts writing; the icon changes before the next poll.
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    rig.later(1);
    let changed = part.step(&rig.env(), Input::idle(IconState::Hidden));
    assert_eq!(
        rig.files.writes.borrow().len(),
        1,
        "no second write over the other app's file"
    );
    assert!(part.yielded());
    assert!(!changed.icon, "a yielded tray shows no icon");
    assert_eq!(changed.panel, None);
    assert!(changed.notice_on);
}

#[test]
fn a_presence_file_that_cannot_be_used_still_shows_and_writes() {
    for read in [
        PresenceRead::Unusable("not owned by the user"),
        PresenceRead::Bytes(b"{".to_vec()),
        PresenceRead::Bytes(Vec::new()),
        PresenceRead::Bytes(vec![0xff, 0xfe]),
    ] {
        let mut rig = Rig::new();
        rig.set_status(good());
        rig.procs = Procs {
            live: vec![earlier()],
            sessions: vec![(earlier().pid, Some(true))],
        };
        *rig.files.presence.borrow_mut() = read.clone();
        let mut part = new_part();
        let report = poll(&mut part, &rig, IconState::Shown);
        assert!(report.icon, "{read:?}");
        assert_eq!(report.presence, PresenceStep::Written, "{read:?}");
        assert_eq!(part.role(), Some(Role::Writer), "{read:?}");
    }
}

#[test]
fn a_yielded_tray_that_sees_the_notice_end_turns_off_deletes_its_own_file_and_never_writes() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Shown);
    assert!(part.yielded());
    rig.set_status(not_found());
    rig.later(30);
    let kept = poll(&mut part, &rig, IconState::Shown);
    assert!(kept.notice_on, "one not-found answer keeps the notice");
    assert!(part.yielded());
    rig.later(30);
    let off = poll(&mut part, &rig, IconState::Shown);
    assert!(!off.notice_on);
    assert!(!part.blocks_quit());
    assert_eq!(part.role(), None);
    assert!(
        rig.files.writes.borrow().is_empty(),
        "a yielded tray never wrote"
    );
}

#[test]
fn a_tray_that_takes_over_from_a_yield_notifies_five_seconds_after_its_icon_appears() {
    let mut rig = Rig::new();
    rig.set_status(good());
    rig.procs = Procs {
        live: vec![earlier()],
        sessions: vec![(earlier().pid, Some(true))],
    };
    *rig.files.presence.borrow_mut() = PresenceRead::Bytes(other_presence(earlier()));
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(
        !poll(&mut part, &rig, IconState::Hidden).show_notification,
        "a yielded tray shows nothing"
    );
    *rig.files.presence.borrow_mut() = PresenceRead::NoFile;
    rig.later(25);
    let took_over = poll(&mut part, &rig, IconState::Hidden);
    assert!(took_over.icon);
    assert!(!took_over.show_notification);
    rig.later(4);
    assert!(
        !part
            .step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
    rig.later(1);
    assert!(
        part.step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
}

#[test]
fn a_wall_clock_jump_does_not_move_the_notification_timers() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    // A jump back a day, then forward a year: the five-second delay is on the steady clock.
    rig.clock.set_wall(common::at(common::NOW_SECS - 86_400));
    rig.later(4);
    rig.clock
        .set_wall(common::at(common::NOW_SECS + 31_536_000));
    assert!(
        !part
            .step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
    rig.later(1);
    assert!(
        part.step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
    // The balloon wait (10 s) and the retry (5 min) are steady too.
    rig.clock.set_wall(common::at(common::NOW_SECS - 5));
    rig.later(10);
    assert!(
        !part
            .step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
    rig.clock.set_wall(common::at(common::NOW_SECS + 99_999));
    rig.later(299);
    assert!(
        !part
            .step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
    rig.later(1);
    assert!(
        part.step(&rig.env(), Input::idle(IconState::Hidden))
            .show_notification
    );
}

#[test]
fn notified_at_is_in_no_write_before_a_confirmation_and_in_no_write_after_a_refusal() {
    let rig = Rig::new();
    rig.set_status(good());
    let mut part = new_part();
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(5);
    assert!(poll(&mut part, &rig, IconState::Hidden).show_notification);
    rig.later(10);
    poll(&mut part, &rig, IconState::Hidden);
    rig.later(1);
    part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Nothing,
            icon: IconState::Hidden,
            notify: Some(Answer::Refused),
        },
    );
    rig.later(30);
    poll(&mut part, &rig, IconState::Hidden);
    let writes = rig.files.writes.borrow();
    assert!(!writes.is_empty());
    for write in writes.iter() {
        let text = String::from_utf8(write.clone()).expect("utf-8");
        assert!(!text.contains("notified_at"), "{text}");
    }
}
