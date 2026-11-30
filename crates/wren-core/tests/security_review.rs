// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests from the security review of `wren-core` (design sections 3.2, 4.1, 10.5 and 10.6;
//! contract sections 4 and 8). Each one failed before its fix.

mod common;

use std::time::Duration;

use common::{Files, Procs, Zone, found, me, not_found, read_error};
use wren_core::clock::{ManualClock, UtcTime};
use wren_core::ifaces::{FixedOffset, IconState, NoticeFiles, PresenceRead};
use wren_core::panel::{Row, panel};
use wren_core::parts::notice::part::{Env, Input, NoticePart, ReadFeed, Report};
use wren_core::parts::notice::quit::stops;
use wren_core::status::{Handed, Outcome, check};
use wren_core::time::parse_utc;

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

/// The texts that must be in no debug output: the mark, and each time of the file as the seconds
/// a derived `Debug` would print.
fn private_texts() -> Vec<String> {
    let mut texts = vec![MARK.to_owned()];
    for time in [WRITTEN_AT, LAST_CONTACT, SINCE] {
        let secs = parse_utc(time).expect("a valid time").unix_secs();
        texts.push(secs.to_string());
    }
    texts
}

fn assert_holds_nothing_private(what: &str, debug: &str) {
    for private in private_texts() {
        assert!(
            !debug.contains(&private),
            "the debug output of {what} holds text from the file"
        );
    }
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

fn now() -> UtcTime {
    common::at(common::NOW_SECS)
}

// Design 10.5: a log never holds anything from the status file. A `{:?}` of a value of this
// crate is the easiest way for file text to reach a log or a panic message, so no `Debug` of a
// type that carries file content prints that content.

#[test]
fn the_debug_output_of_a_read_and_its_result_holds_nothing_from_the_file() {
    for agent in ["running", "stopped"] {
        let handed = found(marked_bytes(agent));
        assert_holds_nothing_private("the handed read", &format!("{handed:?} {handed:#?}"));
        let outcome = check(handed, now());
        let Outcome::Good(status) = &outcome else {
            panic!("the marked file is a good read");
        };
        assert_holds_nothing_private("the outcome", &format!("{outcome:?} {outcome:#?}"));
        assert_holds_nothing_private("the status", &format!("{status:?}"));
        assert_holds_nothing_private("the liveness", &format!("{:?}", status.liveness));
        assert_holds_nothing_private("an entry", &format!("{:?}", status.recording));
        assert_holds_nothing_private("the cut-off", &format!("{:?}", status.cut_off));
    }
}

#[test]
fn the_debug_output_of_the_panel_rows_holds_nothing_from_the_file() {
    let outcome = check(found(marked_bytes("stopped")), now());
    let rows = panel(&outcome, &FixedOffset(Some(0)), "0.1.0", None).expect("a panel");
    // The rows themselves do hold the file's text: that is what the panel shows.
    assert!(rows.iter().any(|row| match row {
        Row::Text(text) => text.contains(MARK),
        Row::Link { url, .. } => url.contains(MARK),
    }));
    assert_holds_nothing_private("the rows", &format!("{rows:?} {rows:#?}"));
    // The times are shown in the rows as local time, so search for the shown forms too.
    let debug = format!("{rows:?}");
    for shown in ["08:59", "08:58", "06:02"] {
        assert!(
            !debug.contains(shown),
            "a time of the file is in the rows' debug output"
        );
    }
}

#[test]
fn the_debug_output_of_the_machine_and_its_report_holds_nothing_from_the_file() {
    let rig = Rig::new();
    let mut part = NoticePart::new(me());
    let report = rig.poll(&mut part, found(marked_bytes("running")));
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    assert_holds_nothing_private("the report", &format!("{report:?}"));
    assert_holds_nothing_private("the machine", &format!("{part:?}"));
    let input = Input {
        read: ReadFeed::Came(found(marked_bytes("running"))),
        icon: IconState::Shown,
        notify: None,
    };
    assert_holds_nothing_private("the input", &format!("{input:?}"));
    // A read error keeps the detail of the good read; its debug output is as silent.
    let report = rig.poll(&mut part, read_error());
    assert!(words(&report).iter().any(|line| line.contains(MARK)));
    assert_holds_nothing_private("the report after a read error", &format!("{report:?}"));
    assert_holds_nothing_private("the machine after a read error", &format!("{part:?}"));
}

#[test]
fn the_debug_output_of_a_presence_read_holds_none_of_its_bytes() {
    let read = PresenceRead::Bytes(format!("{{\"app_version\":\"{MARK}\"}}").into_bytes());
    let debug = format!("{read:?}");
    assert!(!debug.contains(MARK), "the bytes are in the debug output");
    // The bytes as numbers are as readable as the text: 90, 113, 55 are "Zq7".
    assert!(
        !debug.contains("90, 113, 55"),
        "the bytes are in the debug output"
    );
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
