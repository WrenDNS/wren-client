// SPDX-License-Identifier: AGPL-3.0-or-later
//! The security properties of `wren-core`, checked on generated and mutated input with a fixed
//! seed (design sections 10.3, 10.4, 10.6 and 11.1; contract sections 4, 5 and 8).
//!
//! `generated_inputs.rs` checks that no input panics. This file checks what comes out:
//!
//! 1. A found status file always gives a panel that starts with the fixed sentence, whatever the
//!    file holds.
//! 2. No row holds a control or bidirectional character, no row is longer than its frame allows,
//!    and a link row holds only an address that passes the link check.
//! 3. A presence file makes the tray yield only when it names a live process of this session
//!    that is not this one and started before it, in a fresh file.
//! 4. The machine blocks Quit whenever a notice applies, and before the first read has answered.
//! 5. Every timer of the machine moves forward, so the run loop cannot spin.
//!
//! Every generator uses the same seeded xorshift, so each run sees the same inputs.

mod common;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use common::{NOW_SECS, Procs, Zone, at, found, me, not_found, read_error, utc};
use wren_core::clock::{Clock, ManualClock, UtcTime};
use wren_core::explain_url::explain_link;
use wren_core::ifaces::{FixedOffset, IconState, NoticeFiles, PresenceRead, ProcessId};
use wren_core::panel::{Row, panel};
use wren_core::parts::notice::notify::Answer;
use wren_core::parts::notice::part::{Env, Input, NoticePart, ReadFeed};
use wren_core::parts::notice::presence::read_other;
use wren_core::parts::notice::quit::{LinkFacts, stops};
use wren_core::parts::notice::yield_rule::{Role, decide};
use wren_core::status::{Handed, Outcome, check};
use wren_core::text::is_replaced;

const SEED: u64 = 0x2545_F491_4F6C_DD1D;
const STATUS_CASES: usize = 6_000;
const PRESENCE_CASES: usize = 6_000;
const WALKS: usize = 400;
const STEPS_PER_WALK: usize = 120;

const MONITORED: &str = "This computer is monitored by WrenXDR for your household's security.";
const STATUS_UNKNOWN: &str = "Status unknown.";
const LINK_LABEL: &str = "Read more about this monitoring";
/// A word that stands for a household's private text. It must reach no debug output.
const MARK: &str = "Zq7";
/// The most rows a panel can hold: rows 1 to 4, two headings, 32 entries under each, the last
/// contact, the link and the version (design 2.3).
const MAX_ROWS: usize = 73;
/// The longest row: the cut-off frame with its time in UTC form and a reason of 200 characters.
const MAX_ROW_CHARS: usize = 260;

/// A xorshift generator with a fixed seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A value in `0..n`, or 0 when `n` is 0.
    fn below(&mut self, n: usize) -> usize {
        match u64::try_from(n) {
            Ok(0) | Err(_) => 0,
            Ok(n) => usize::try_from(self.next() % n).unwrap_or(0),
        }
    }

    /// True `percent` times in a hundred.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T: ?Sized>(&mut self, items: &[&'a T]) -> &'a T {
        items[self.below(items.len())]
    }
}

/// Characters that try to break a row: controls, line breaks, bidirectional controls, wide and
/// invisible characters, and the characters a toolkit or a link treats specially.
const STRESS: &[char] = &[
    '\u{0}',
    '\u{7}',
    '\u{8}',
    '\t',
    '\n',
    '\u{B}',
    '\u{C}',
    '\r',
    '\u{1B}',
    '\u{7F}',
    '\u{85}',
    '\u{9F}',
    '\u{2028}',
    '\u{2029}',
    '\u{061C}',
    '\u{200E}',
    '\u{200F}',
    '\u{202A}',
    '\u{202B}',
    '\u{202C}',
    '\u{202D}',
    '\u{202E}',
    '\u{2066}',
    '\u{2067}',
    '\u{2068}',
    '\u{2069}',
    '\u{A0}',
    '\u{200B}',
    '\u{FEFF}',
    '\u{3000}',
    '\u{65E5}',
    '\u{1F600}',
    ' ',
    ' ',
    '"',
    '\'',
    '\\',
    '/',
    ':',
    '%',
    '@',
    '<',
    '>',
    '&',
    '_',
    '#',
    '?',
    '$',
    '(',
    ')',
    ';',
    '`',
    '|',
    'a',
    'Z',
    '0',
];

/// Text a hostile file might hold: fixed sentences of the tray, placeholders, and stress characters.
fn hostile(rng: &mut Rng, max_len: usize) -> String {
    const WORDS: &[&str] = &[
        "Zq7 private words",
        "This computer is monitored by WrenXDR for your household's security.",
        "Status unknown.",
        "Nothing is listed.",
        "Wren 9.9.9",
        "<time>",
        "<reason>",
        "<version>",
        "https://h.example/x",
        "(working)",
    ];
    let mut out = String::new();
    let parts = rng.below(6);
    for _ in 0..parts {
        if rng.chance(30) {
            out.push_str(rng.pick(WORDS));
        } else {
            let run = rng.below(max_len / 2 + 1);
            for _ in 0..run {
                out.push(STRESS[rng.below(STRESS.len())]);
            }
        }
    }
    out.chars().take(max_len).collect()
}

/// A string as a JSON string, with its escapes.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("a string is always JSON")
}

fn time_text(rng: &mut Rng) -> String {
    if rng.chance(8) {
        return quoted(&hostile(rng, 40));
    }
    let offsets: [i64; 9] = [0, -179, 179, -180, 180, -181, 181, -90_000, 90_000];
    quoted(&utc(at(NOW_SECS + offsets[rng.below(offsets.len())])))
}

fn link_text(rng: &mut Rng) -> String {
    match rng.below(8) {
        0 => String::new(),
        1 => hostile(rng, 200),
        2 => format!("https://h.example/{}", hostile(rng, 80)),
        3 => format!("https://{}", hostile(rng, 80)),
        4 => "http://h.example/".to_owned(),
        5 => format!("https://h.example/{}", "a".repeat(rng.below(600))),
        6 => " https://h.example:8443/a?b=c#d%20e ".to_owned(),
        _ => "https://xdr.example.test/notice".to_owned(),
    }
}

/// A length limit for a hostile string: `long` one time in five, else a short one.
fn long_or_short(rng: &mut Rng, long: usize) -> usize {
    if rng.chance(20) { long } else { 40 }
}

/// Hostile text of at most `long` characters, short most of the time.
fn free_text(rng: &mut Rng, long: usize) -> String {
    let max = long_or_short(rng, long);
    hostile(rng, max)
}

fn entries_text(rng: &mut Rng, known: &[&str]) -> String {
    if rng.chance(4) {
        return "\"not an array\"".to_owned();
    }
    // A long list has short texts, and a short list may have long ones, so that the file stays
    // under its size cap often enough to reach the panel.
    let count = [0usize, 1, 1, 2, 2, 3, 5, 32, 33, 40][rng.below(10)];
    let (id_max, text_max) = if count > 5 {
        (8, 4)
    } else {
        (90, long_or_short(rng, 260))
    };
    let items: Vec<String> = (0..count)
        .map(|_| {
            if rng.chance(5) {
                return ["null", "7", "\"text\"", "[]", "{}"][rng.below(5)].to_owned();
            }
            let id = if rng.chance(50) {
                rng.pick(known).to_owned()
            } else {
                hostile(rng, id_max)
            };
            let state = rng.pick(&["running", "degraded", "failed", "other"]);
            format!(
                "{{\"id\":{},\"text\":{},\"state\":{}}}",
                quoted(&id),
                quoted(&hostile(rng, text_max)),
                quoted(state)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// A status file made member by member. Most members are valid most of the time, so about half
/// of the documents pass every check and reach the panel with hostile text in them.
fn status_doc(rng: &mut Rng) -> Vec<u8> {
    let mut members: Vec<String> = Vec::new();
    let mut add = |rng: &mut Rng, name: &str, value: String| {
        if !rng.chance(2) {
            members.push(format!("{}:{value}", quoted(name)));
        }
    };
    let schema = rng.pick(&["1", "1", "1", "1", "1", "1", "1", "1", "2", "\"1\"", "1.0"]);
    add(rng, "schema", schema.to_owned());
    let product = if rng.chance(3) {
        "\"Other\""
    } else {
        "\"WrenXDR\""
    };
    add(rng, "product", product.to_owned());
    let written = time_text(rng);
    add(rng, "written_at", written);
    let agent = rng.pick(&["running", "running", "stopped", "paused", ""]);
    add(rng, "agent", quoted(agent));
    let notice = format!(
        "{{\"text_id\":{},\"contact_line\":{},\"explain_url\":{}}}",
        quoted(&hostile(rng, 40)),
        quoted(&free_text(rng, 200)),
        quoted(&link_text(rng))
    );
    add(rng, "notice", notice);
    let panel_word = rng.pick(&["live", "live", "notice_only", "LIVE"]);
    add(rng, "panel", quoted(panel_word));
    let when = rng.pick(&["notify_and_report", "notify_only", "icon_only", "never"]);
    add(rng, "when_hidden", quoted(when));
    let recording = entries_text(rng, &["process", "dns", "unknown", "file"]);
    add(rng, "recording", recording);
    let admin_can = entries_text(rng, &["file.get", "unknown", "process"]);
    add(rng, "admin_can", admin_can);
    let last_contact = time_text(rng);
    add(rng, "last_contact", last_contact);
    let by = rng.pick(&["administrator", "automatic rule", "someone"]);
    let network = format!(
        "{{\"cut_off\":{},\"since\":{},\"by\":{},\"reason\":{}}}",
        rng.pick(&["true", "true", "false", "\"true\"", "1"]),
        time_text(rng),
        quoted(by),
        quoted(&free_text(rng, 260))
    );
    add(rng, "network", network);
    let depth = rng.below(11);
    let nested = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let unknown_name = hostile(rng, 20);
    add(rng, &unknown_name, nested);
    let mut bytes = format!("{{{}}}", members.join(",")).into_bytes();
    if rng.chance(25) {
        mutate(rng, &mut bytes);
    }
    bytes
}

/// A few byte edits: replace, insert, remove, cut, or repeat a part.
fn mutate(rng: &mut Rng, bytes: &mut Vec<u8>) {
    const INTERESTING: &[u8] = b"{}[]\":,\\0-.tfn \x00\x7f\xff\xc3";
    let edits = 1 + rng.below(4);
    for _ in 0..edits {
        let at = rng.below(bytes.len() + 1);
        match rng.below(5) {
            0 => {
                if let Some(slot) = bytes.get_mut(at) {
                    *slot = INTERESTING[rng.below(INTERESTING.len())];
                }
            }
            1 => bytes.insert(at, INTERESTING[rng.below(INTERESTING.len())]),
            2 => {
                if at < bytes.len() {
                    bytes.remove(at);
                }
            }
            3 => bytes.truncate(at),
            _ => {
                let copy = bytes.get(..at).unwrap_or_default().to_vec();
                bytes.extend_from_slice(&copy);
            }
        }
    }
}

fn now() -> UtcTime {
    at(NOW_SECS)
}

/// What every panel must hold, whatever the file said (properties 1 and 2).
fn assert_rows_are_safe(rows: &[Row], version_row: &str) {
    assert_eq!(rows.first(), Some(&Row::Text(MONITORED.to_owned())));
    assert_eq!(rows.last(), Some(&Row::Text(version_row.to_owned())));
    assert!(rows.len() <= MAX_ROWS, "{} rows", rows.len());
    let mut links = 0;
    for row in rows {
        let words = match row {
            Row::Text(words) => words,
            Row::Link { label, url } => {
                links += 1;
                assert_eq!(label, LINK_LABEL);
                assert!(url.starts_with("https://"));
                assert!(url.is_ascii() && url.len() <= 512);
                assert!(!url.contains(['@', ' ', '"', '\'', '\\', '`', '<', '>', '|']));
                assert_eq!(explain_link(url).as_deref(), Some(url.as_str()));
                assert!(!url.chars().any(is_replaced));
                // The address is not a row's words: the row shows the label.
                continue;
            }
        };
        assert!(!words.is_empty(), "an empty row");
        assert!(
            !words.chars().any(is_replaced),
            "a control or bidirectional character in a row"
        );
        assert!(
            words.chars().count() <= MAX_ROW_CHARS,
            "a row of {} characters",
            words.chars().count()
        );
    }
    assert!(links <= 1, "{links} link rows");
}

#[test]
fn a_found_status_file_always_gives_the_fixed_sentence_first_and_only_clean_rows() {
    let mut rng = Rng(SEED);
    let zone = FixedOffset(None);
    let (mut good, mut untrusted) = (0, 0);
    for _ in 0..STATUS_CASES {
        let bytes = status_doc(&mut rng);
        let outcome = check(found(bytes), now());
        let rows = panel(&outcome, &zone, "0.0.0", None).expect("a found file has a panel");
        assert_rows_are_safe(&rows, "Wren 0.0.0");
        assert!(!format!("{outcome:?} {rows:?}").contains(MARK));
        match &outcome {
            Outcome::Good(status) => {
                good += 1;
                assert!(status.recording.len() <= 32 && status.admin_can.len() <= 32);
                // The read-error panel of this read: the same rows, with "Status unknown." second.
                let kept = panel(&Outcome::ReadError, &zone, "0.0.0", Some(status))
                    .expect("a read error has a panel");
                assert_rows_are_safe(&kept, "Wren 0.0.0");
                assert_eq!(kept.get(1), Some(&Row::Text(STATUS_UNKNOWN.to_owned())));
            }
            Outcome::Untrusted(_) => {
                untrusted += 1;
                assert_eq!(rows.len(), 2, "the fixed sentence alone");
            }
            Outcome::NotFound | Outcome::ReadError => {
                panic!("a file that was read is never not found and never a read error")
            }
        }
    }
    // The generator must reach both sides, or the test checks nothing.
    assert!(good > STATUS_CASES / 5, "{good} good reads");
    assert!(untrusted > STATUS_CASES / 5, "{untrusted} untrusted reads");
}

/// Process facts that say yes to every question: the worst case for the yield rule, because
/// then only the file's content stands between a crafted file and a yield.
struct AllLive(Option<bool>);

impl wren_core::ifaces::ProcessInfo for AllLive {
    fn is_live_same_user(&self, _id: ProcessId) -> bool {
        true
    }

    fn same_session(&self, _pid: u32) -> Option<bool> {
        self.0
    }
}

/// What the generator knows about a presence file it made, when it made a well-formed one.
struct Made {
    bytes: Vec<u8>,
    /// The role the yield table gives with a live process in this session, when the file is
    /// well formed and not mutated. `None` when the bytes were mutated.
    expected: Option<Role>,
}

fn presence_doc(rng: &mut Rng) -> Made {
    let mine = me();
    let offsets: [i64; 9] = [0, -179, 179, -180, 180, -181, 181, -4_000, 4_000];
    let offset = offsets[rng.below(offsets.len())];
    let fresh = (-180..=180).contains(&offset);
    let (written, written_ok) = if rng.chance(6) {
        (hostile(rng, 30), false)
    } else {
        (utc(at(NOW_SECS + offset)), fresh)
    };
    let pids: [(String, Option<u32>); 8] = [
        (mine.pid.to_string(), Some(mine.pid)),
        ("100".to_owned(), Some(100)),
        ("0".to_owned(), Some(0)),
        ((mine.pid + 1).to_string(), Some(mine.pid + 1)),
        (u32::MAX.to_string(), Some(u32::MAX)),
        ("4294967296".to_owned(), None),
        ("-1".to_owned(), None),
        ("\"100\"".to_owned(), None),
    ];
    let (pid_text, pid) = pids[rng.below(pids.len())].clone();
    let starts: [(String, Option<u64>); 9] = [
        ((mine.start - 1).to_string(), Some(mine.start - 1)),
        (mine.start.to_string(), Some(mine.start)),
        ((mine.start + 1).to_string(), Some(mine.start + 1)),
        ("0".to_owned(), Some(0)),
        ("99".to_owned(), Some(99)),
        (u64::MAX.to_string(), Some(u64::MAX)),
        ("0099".to_owned(), None),
        ("184467440737095516160".to_owned(), None),
        ("+5".to_owned(), None),
    ];
    let (start_text, start) = starts[rng.below(starts.len())].clone();
    let schema_ok = !rng.chance(4);
    // Now and then the file is over its size cap, with everything else in order.
    let version = if rng.chance(6) {
        "v".repeat(1_100)
    } else {
        hostile(rng, 30)
    };
    let mut bytes = format!(
        "{{\"schema\":{},\"written_at\":{},\"pid\":{pid_text},\"pid_start\":{},\"app_version\":{},\"icon\":\"shown\"}}",
        if schema_ok { "1" } else { "2" },
        quoted(&written),
        quoted(&start_text),
        quoted(&version),
    )
    .into_bytes();
    if rng.chance(20) {
        mutate(rng, &mut bytes);
        return Made {
            bytes,
            expected: None,
        };
    }
    let yields = match (schema_ok && written_ok, pid, start) {
        (true, Some(pid), Some(start)) => {
            pid != mine.pid && (start < mine.start || (start == mine.start && pid < mine.pid))
        }
        _ => false,
    } && bytes.len() <= 1_024;
    Made {
        bytes,
        expected: Some(if yields { Role::Yield } else { Role::Writer }),
    }
}

/// The conditions without which no file may take the notice or the writing from this tray,
/// worked out from the bytes with a plain JSON reader, apart from the code under test.
fn may_take_over(bytes: &[u8]) -> bool {
    let mine = me();
    if bytes.len() > 1_024 {
        return false;
    }
    let Ok(serde_json::Value::Object(map)) = serde_json::from_slice::<serde_json::Value>(bytes)
    else {
        return false;
    };
    let fresh = map
        .get("written_at")
        .and_then(serde_json::Value::as_str)
        .and_then(wren_core::time::parse_utc)
        .is_some_and(|time| (time.unix_secs() - NOW_SECS).abs() <= 180);
    let pid = map
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok());
    let start = map
        .get("pid_start")
        .and_then(serde_json::Value::as_str)
        .filter(|text| text.parse::<u64>().is_ok_and(|n| n.to_string() == *text))
        .and_then(|text| text.parse::<u64>().ok());
    match (fresh, pid, start) {
        (true, Some(pid), Some(start)) => {
            pid != mine.pid && (start < mine.start || (start == mine.start && pid < mine.pid))
        }
        _ => false,
    }
}

#[test]
fn no_presence_file_makes_the_tray_yield_or_stop_writing_wrongly() {
    let mut rng = Rng(SEED ^ 0x5A5A_5A5A_5A5A);
    let nobody = Procs::default();
    let (mut yields, mut writers) = (0, 0);
    for _ in 0..PRESENCE_CASES {
        let made = presence_doc(&mut rng);
        let read = PresenceRead::Bytes(made.bytes.clone());
        let same = decide(&read, me(), now(), &AllLive(Some(true)));
        let other = decide(&read, me(), now(), &AllLive(Some(false)));
        let unknown = decide(&read, me(), now(), &AllLive(None));
        // With no live process, nothing in a file takes anything from this tray.
        assert_eq!(decide(&read, me(), now(), &nobody), Role::Writer);
        if same != Role::Writer {
            assert!(may_take_over(&made.bytes), "a file took the notice wrongly");
            assert_eq!(same, Role::Yield);
        }
        // Another session, or one that cannot be learned, never hides the notice.
        for role in [other, unknown] {
            assert_ne!(role, Role::Yield);
            assert_eq!(role == Role::ShowOnly, same == Role::Yield);
        }
        if let Some(expected) = made.expected {
            assert_eq!(same, expected, "the yield table");
        }
        match same {
            Role::Yield => yields += 1,
            _ => writers += 1,
        }
        // The reader and the debug output of the read hold no text of the file.
        let _ = read_other(&made.bytes);
        assert!(!format!("{read:?}").contains(MARK));
    }
    assert!(yields > PRESENCE_CASES / 50, "{yields} yields");
    assert!(writers > PRESENCE_CASES / 2, "{writers} writers");
}

/// Fake files for the walk. They count the presence reads, so the walk knows on which steps the
/// yield rule ran.
struct WalkFiles {
    presence: RefCell<PresenceRead>,
    presence_reads: Cell<u32>,
    writes: RefCell<Vec<Vec<u8>>>,
    write_fails: Cell<bool>,
    can_write: Cell<bool>,
}

impl NoticeFiles for WalkFiles {
    fn read_status(&self) -> Handed {
        not_found()
    }

    fn read_presence(&self) -> PresenceRead {
        self.presence_reads.set(self.presence_reads.get() + 1);
        self.presence.borrow().clone()
    }

    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        if self.write_fails.get() {
            return Err("write failed");
        }
        self.writes.borrow_mut().push(bytes.to_vec());
        Ok(())
    }

    fn delete_own_presence(&self, _me: ProcessId) -> Result<(), &'static str> {
        Ok(())
    }

    fn can_write_presence(&self) -> Result<(), &'static str> {
        if self.can_write.get() {
            Ok(())
        } else {
            Err("may not write")
        }
    }
}

/// The kind of a read result, as the walk feeds it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    NotFound,
    Error,
    Untrusted,
    Good,
}

/// What the walk put at the presence path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Presence {
    /// No file, an unusable file, our own file, garbage, or a file of a later process.
    NoClaim,
    /// A well-formed file of the earlier process, written at this wall time.
    Earlier(i64),
}

fn earlier() -> ProcessId {
    ProcessId {
        pid: 100,
        start: me().start - 1,
    }
}

fn later() -> ProcessId {
    ProcessId {
        pid: 101,
        start: me().start + 1,
    }
}

fn presence_bytes(process: ProcessId, written_secs: i64) -> Vec<u8> {
    common::presence_bytes(
        &utc(at(written_secs)),
        &process.pid.to_string(),
        &process.start.to_string(),
    )
}

fn good_status(rng: &mut Rng) -> Handed {
    let agent = rng.pick(&["running", "stopped", "other"]);
    let when = rng.pick(&["notify_and_report", "notify_only", "icon_only"]);
    let panel_word = rng.pick(&["live", "notice_only"]);
    let text = String::from_utf8(common::status_bytes(
        agent,
        "2026-11-30T09:00:00Z",
        when,
        panel_word,
    ))
    .expect("text")
    .replace("Questions?", "Zq7 questions?");
    found(text.into_bytes())
}

/// The walk's own record of what the machine was told, to check its answers against.
struct Told {
    /// The last result applied, and the one before it.
    last: Option<Kind>,
    prev: Option<Kind>,
    /// A read in this run found the file.
    found_ever: bool,
    /// A good read's detail is still kept: no untrusted read and no end of the notice since.
    detail: bool,
    /// Steady time at which the read in flight started.
    pending: Option<Duration>,
    timed_out: bool,
}

impl Told {
    fn apply(&mut self, kind: Kind) {
        self.prev = self.last;
        self.last = Some(kind);
        match kind {
            Kind::Good => {
                self.found_ever = true;
                self.detail = true;
            }
            Kind::Untrusted => {
                self.found_ever = true;
                self.detail = false;
            }
            Kind::Error | Kind::NotFound => {}
        }
    }

    /// Whether the notice must be on after the results so far (design 4.1, "Result of the steps").
    fn notice_must_be_on(&self) -> Option<bool> {
        match (self.prev, self.last) {
            (_, None) => Some(false),
            (_, Some(Kind::Good | Kind::Untrusted | Kind::Error)) => Some(true),
            (Some(Kind::Good | Kind::Untrusted), Some(Kind::NotFound)) => Some(true),
            (Some(Kind::Error), Some(Kind::NotFound)) => Some(self.found_ever),
            (Some(Kind::NotFound) | None, Some(Kind::NotFound)) => Some(false),
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn a_random_walk_of_the_machine_never_drops_the_notice_or_offers_quit_wrongly() {
    let mut rng = Rng(SEED ^ 0x0F0F_0F0F_0F0F);
    let (mut seen_yield, mut seen_show_only, mut seen_off_after_on, mut seen_notify) = (0, 0, 0, 0);
    for _ in 0..WALKS {
        let clock = ManualClock::new(at(NOW_SECS));
        let files = WalkFiles {
            presence: RefCell::new(PresenceRead::NoFile),
            presence_reads: Cell::new(0),
            writes: RefCell::new(Vec::new()),
            write_fails: Cell::new(false),
            can_write: Cell::new(true),
        };
        let zone = Zone::default();
        let mut procs = Procs::default();
        let mut live = false;
        let mut session = Some(true);
        let mut presence = Presence::NoClaim;
        let mut part = NoticePart::new(me());
        let mut told = Told {
            last: None,
            prev: None,
            found_ever: false,
            detail: false,
            pending: None,
            timed_out: false,
        };
        assert!(part.blocks_quit(), "before the first step");

        for _ in 0..STEPS_PER_WALK {
            // Time passes, the wall clock jumps, the computer sleeps and wakes.
            let secs = [0u64, 0, 1, 2, 4, 5, 6, 10, 29, 30, 31, 60, 181, 300, 301][rng.below(15)];
            clock.advance(Duration::from_secs(secs));
            if rng.chance(5) {
                let jump = i64::try_from(rng.below(20_000)).expect("small") - 10_000;
                clock.set_wall(at(clock.wall().unix_secs() + jump));
            }
            if rng.chance(5) {
                part.wake(&clock);
            }
            let wall = clock.wall().unix_secs();
            // The presence path and the process facts change under the tray.
            if rng.chance(25) {
                let (read, kind) = match rng.below(8) {
                    0 => (PresenceRead::NoFile, Presence::NoClaim),
                    1 => (PresenceRead::Unusable("owner"), Presence::NoClaim),
                    2 => (
                        PresenceRead::Bytes(presence_bytes(me(), wall)),
                        Presence::NoClaim,
                    ),
                    3 => (
                        PresenceRead::Bytes(presence_bytes(later(), wall)),
                        Presence::NoClaim,
                    ),
                    4 => (
                        PresenceRead::Bytes(hostile(&mut rng, 300).into_bytes()),
                        Presence::NoClaim,
                    ),
                    _ => {
                        let offset = [0i64, -170, 170, -200, 200][rng.below(5)];
                        (
                            PresenceRead::Bytes(presence_bytes(earlier(), wall + offset)),
                            Presence::Earlier(wall + offset),
                        )
                    }
                };
                *files.presence.borrow_mut() = read;
                presence = kind;
            }
            if rng.chance(15) {
                live = rng.chance(70);
                session = [Some(true), Some(true), Some(false), None][rng.below(4)];
                procs = Procs {
                    live: if live {
                        vec![earlier(), later()]
                    } else {
                        Vec::new()
                    },
                    sessions: vec![(earlier().pid, session), (later().pid, Some(true))],
                };
            }
            if rng.chance(4) {
                files.can_write.set(!files.can_write.get());
            }
            files.write_fails.set(rng.chance(5));

            // The input of the step: a read result when a read is out, an icon state, an answer.
            let steady = clock.steady();
            if told
                .pending
                .is_some_and(|since| !told.timed_out && steady >= since + Duration::from_secs(5))
            {
                told.timed_out = true;
                told.apply(Kind::Error);
            }
            let read = if told.pending.is_some() && rng.chance(60) {
                let (kind, handed) = match rng.below(10) {
                    0..=2 => (Kind::NotFound, not_found()),
                    3 => (Kind::Error, read_error()),
                    4 => (Kind::Untrusted, found(hostile(&mut rng, 200).into_bytes())),
                    5 => (Kind::Untrusted, found(vec![b' '; 8_193])),
                    _ => (Kind::Good, good_status(&mut rng)),
                };
                told.pending = None;
                told.timed_out = false;
                told.apply(kind);
                ReadFeed::Came(handed)
            } else {
                ReadFeed::Nothing
            };
            let icon = [IconState::Shown, IconState::Hidden, IconState::Unknown][rng.below(3)];
            let notify = match rng.below(20) {
                0 | 1 => Some(Answer::Shown),
                2 => Some(Answer::Refused),
                3 | 4 => Some(Answer::Withheld {
                    showed: rng.below(2) == 0,
                }),
                _ => None,
            };
            let reads_before = files.presence_reads.get();
            let writes_before = files.writes.borrow().len();
            let was_on = part.notice_on();

            let env = Env {
                clock: &clock,
                files: &files,
                procs: &procs,
                local: &zone,
                version: "0.1.0",
            };
            let report = part.step(&env, Input { read, icon, notify });

            if report.start_read {
                assert!(told.pending.is_none(), "a second read while one is out");
                told.pending = Some(steady);
                told.timed_out = false;
            }
            if !report.notice_on {
                told.detail = false;
            }

            // Property 1: the notice follows the read results and nothing else.
            assert_eq!(Some(report.notice_on), told.notice_must_be_on());
            assert_eq!(report.notice_on, part.notice_on());
            assert_eq!(part.role().is_some(), report.notice_on);

            // Property 4: Quit is blocked while a notice applies, and before the first answer.
            let blocks = part.blocks_quit();
            assert_eq!(blocks, report.blocks_quit);
            assert_eq!(blocks, report.notice_on || told.last.is_none());
            let managed = Some(LinkFacts {
                managed: true,
                user_may_stop_dns: true,
            });
            if blocks {
                for link in [None, managed] {
                    assert!(!stops(blocks, link).quit_program);
                }
            }

            // Property 3: the role, on the steps where the yield rule ran.
            let role = part.role();
            let claim = live
                && matches!(presence, Presence::Earlier(written) if (wall - written).abs() <= 180);
            if report.notice_on && files.presence_reads.get() > reads_before {
                let expected = match (claim, session) {
                    (true, Some(true)) => Role::Yield,
                    (true, _) => Role::ShowOnly,
                    (false, _) if files.can_write.get() => Role::Writer,
                    (false, _) => Role::ShowOnly,
                };
                assert_eq!(role, Some(expected));
            }
            let shows = role.is_some_and(Role::shows);
            assert_eq!(report.icon, report.notice_on && shows);
            assert_eq!(report.panel.is_some(), report.icon);
            match role {
                Some(Role::Yield) => seen_yield += 1,
                Some(Role::ShowOnly) => seen_show_only += 1,
                _ => {}
            }

            // Properties 1 and 2: what the panel holds.
            if let Some(rows) = &report.panel {
                assert_rows_are_safe(rows, "Wren 0.1.0");
                let alone = match told.last {
                    Some(Kind::Untrusted) => Some(true),
                    Some(Kind::Error) => Some(!told.detail),
                    Some(Kind::Good) => Some(false),
                    _ => None,
                };
                if let Some(alone) = alone {
                    assert_eq!(rows.len() == 2, alone, "the fixed sentence alone");
                }
                if told.last == Some(Kind::Error) && told.detail {
                    assert_eq!(rows.get(1), Some(&Row::Text(STATUS_UNKNOWN.to_owned())));
                }
            }

            // Only the writer writes, and only its own identity.
            let writes = files.writes.borrow();
            if let Some(written) = writes.get(writes_before..).filter(|new| !new.is_empty()) {
                assert_eq!(role, Some(Role::Writer));
                assert!(report.notice_on && files.can_write.get());
                for bytes in written {
                    let other = read_other(bytes).expect("our own file is well formed");
                    assert_eq!(other.process, me());
                }
            }

            // A notification only for a notice this tray shows, with the icon not known shown.
            if report.show_notification {
                seen_notify += 1;
                assert!(report.icon && icon != IconState::Shown);
            }

            // Property 5: every timer is ahead of the clock, so the run loop cannot spin.
            assert!(part.next_wake() > steady, "a timer that does not move");

            // Design 10.5: nothing of the file in the debug output.
            assert!(!format!("{report:?} {part:?}").contains(MARK));

            if was_on && !report.notice_on {
                seen_off_after_on += 1;
            }
        }
    }
    // The walk must reach each state it checks.
    assert!(seen_yield > 100, "{seen_yield} yielded steps");
    assert!(seen_show_only > 100, "{seen_show_only} show-only steps");
    assert!(
        seen_off_after_on > 100,
        "{seen_off_after_on} ends of the notice"
    );
    assert!(seen_notify > 20, "{seen_notify} notifications");
}
