// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests from the security review of `wren-core` (design sections 3.2, 4.1, 10.5 and 10.6;
//! contract sections 4 and 8). Each one failed before its fix.

mod common;

use std::time::Duration;

use common::{Files, Procs, Zone, found, me, not_found, read_error};
use wren_core::clock::ManualClock;
use wren_core::ifaces::{IconState, NoticeFiles};
use wren_core::panel::Row;
use wren_core::parts::notice::part::{Env, Input, NoticePart, ReadFeed, Report};
use wren_core::parts::notice::quit::stops;
use wren_core::status::Handed;

const MONITORED: &str = "This computer is monitored by WrenXDR for your household's security.";
const VERSION: &str = "Wren 0.1.0";

/// A word that stands for private text of a household. It sits in every member of the file that
/// holds free text.
const MARK: &str = "Zq7private";
/// Times that no other value of the tests holds, so their digits can be searched for.
const WRITTEN_AT: &str = "2026-11-30T08:59:13Z";
const LAST_CONTACT: &str = "2026-11-30T08:58:47Z";
const SINCE: &str = "2026-11-30T06:02:11Z";

/// A good status file with the mark in every free-text member, and a member the reader does not know.
fn marked_bytes(agent: &str) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"{WRITTEN_AT}\",\"agent\":\"{agent}\",\"notice\":{{\"text_id\":\"{MARK}-text-id\",\"contact_line\":\"{MARK} contact\",\"explain_url\":\"https://xdr.example.test/{MARK}\"}},\"panel\":\"live\",\"when_hidden\":\"notify_only\",\"recording\":[{{\"id\":\"{MARK}-id\",\"text\":\"{MARK} text\",\"state\":\"running\"}}],\"admin_can\":[{{\"id\":\"{MARK}-id2\",\"text\":\"{MARK} text2\"}}],\"last_contact\":\"{LAST_CONTACT}\",\"network\":{{\"cut_off\":true,\"since\":\"{SINCE}\",\"by\":\"administrator\",\"reason\":\"{MARK} reason\"}},\"{MARK}-member\":\"{MARK} value\"}}"
    )
    .into_bytes()
}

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

    fn later(&self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
    }

    /// One poll: 30 seconds pass, a read starts, and its result is `handed`.
    fn poll(&self, part: &mut NoticePart, handed: Handed) -> Report {
        self.later(30);
        *self.files.status.borrow_mut() = handed;
        let first = part.step(&self.env(), Input::idle(IconState::Shown));
        assert!(first.start_read, "a poll starts a read");
        part.step(
            &self.env(),
            Input {
                read: ReadFeed::Came(self.files.read_status()),
                icon: IconState::Shown,
                notify: None,
            },
        )
    }
}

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

// Design 3.2 and 11.1: `blocks_quit` is false only after a not-found answer turned the notice
// part off. Before the first read has answered, the tray does not know that no notice applies.

#[test]
fn quit_is_blocked_until_the_first_read_has_answered() {
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    assert!(part.blocks_quit(), "before the first step");
    assert!(!stops(part.blocks_quit(), None).quit_program);

    let first = part.step(&rig.env(), Input::idle(IconState::Unknown));
    assert!(first.start_read);
    assert!(first.blocks_quit, "while the first read is out");
    assert!(part.blocks_quit(), "while the first read is out");
    assert!(!first.notice_on, "no notice is shown before a read says so");
    assert!(!first.icon);

    rig.later(4);
    let waiting = part.step(&rig.env(), Input::idle(IconState::Unknown));
    assert!(waiting.blocks_quit, "the read has not answered yet");

    let answered = part.step(
        &rig.env(),
        Input {
            read: ReadFeed::Came(not_found()),
            icon: IconState::Unknown,
            notify: None,
        },
    );
    assert!(
        !answered.blocks_quit,
        "a not-found answer says no notice applies"
    );
    assert!(!part.blocks_quit());
    assert!(stops(part.blocks_quit(), None).quit_program);
}

#[test]
fn a_first_read_that_never_answers_blocks_quit_before_and_after_its_deadline() {
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    let first = part.step(&rig.env(), Input::idle(IconState::Unknown));
    assert!(first.start_read);
    for _ in 0..4 {
        rig.later(1);
        let report = part.step(&rig.env(), Input::idle(IconState::Unknown));
        assert!(report.blocks_quit && part.blocks_quit());
    }
    rig.later(1);
    let report = part.step(&rig.env(), Input::idle(IconState::Unknown));
    assert!(
        report.notice_on,
        "the deadline passed: a read error, so the notice is on"
    );
    assert!(report.blocks_quit && part.blocks_quit());
    assert_eq!(words(&report), [MONITORED, VERSION]);
}

// Design 4.1 and 10.6: a read error keeps the detail of a good read while that read is what
// the panel shows. Once an untrusted read or the end of the notice has taken the detail off the
// panel, a later read error does not bring it back: a planted folder shows the fixed sentence
// alone (O13 A), and a user who can cause a read error cannot choose to show old detail.

#[test]
fn a_read_error_after_the_notice_ended_does_not_bring_back_the_old_detail() {
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    let report = rig.poll(&mut part, found(marked_bytes("running")));
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    // The agent is removed: two not-found answers turn the notice off.
    assert!(rig.poll(&mut part, not_found()).notice_on);
    assert!(!rig.poll(&mut part, not_found()).notice_on);
    // Later a folder is planted that cannot be opened.
    let report = rig.poll(&mut part, read_error());
    assert!(report.notice_on);
    assert_eq!(words(&report), [MONITORED, VERSION]);
}

#[test]
fn a_read_error_after_an_untrusted_read_does_not_bring_back_the_old_detail() {
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    let report = rig.poll(&mut part, found(marked_bytes("running")));
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    let report = rig.poll(&mut part, found(b"not json".to_vec()));
    assert_eq!(words(&report), [MONITORED, VERSION]);
    let report = rig.poll(&mut part, read_error());
    assert_eq!(words(&report), [MONITORED, VERSION]);
    // A good read restores the full panel at once, and a read error after it keeps its detail.
    let report = rig.poll(&mut part, found(marked_bytes("running")));
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    let report = rig.poll(&mut part, read_error());
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    assert_eq!(
        words(&report).get(1).map(String::as_str),
        Some("Status unknown.")
    );
}

#[test]
fn a_read_error_after_an_untrusted_read_notifies_as_notify_and_report() {
    // The good read said `icon_only`. After an untrusted read took its place, a read error is
    // "no good read": the fixed sentence alone, which counts as `notify_and_report` (design 2.4).
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    let quiet = String::from_utf8(marked_bytes("running"))
        .expect("text")
        .replace("notify_only", "icon_only")
        .into_bytes();
    // A good `icon_only` read adds the icon. Inside the 5-second delay an untrusted read and then
    // a read error follow. The decision at 5 seconds sees the read error.
    let step = |part: &mut NoticePart, handed: Handed| {
        part.step(
            &rig.env(),
            Input {
                read: ReadFeed::Came(handed),
                icon: IconState::Hidden,
                notify: None,
            },
        )
    };
    part.step(&rig.env(), Input::idle(IconState::Hidden));
    step(&mut part, found(quiet));
    rig.later(1);
    step(&mut part, found(b"not json".to_vec()));
    rig.later(1);
    step(&mut part, read_error());
    rig.later(3);
    let report = part.step(&rig.env(), Input::idle(IconState::Hidden));
    assert!(
        report.show_notification,
        "the fixed sentence alone notifies"
    );
}
