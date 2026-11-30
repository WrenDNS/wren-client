// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status vectors of design section 11.1: the checks of section 4.1, the cut-off frames,
//! the freshness window and the panel model, as table tests. Every file is a byte vector built
//! here from one valid document, so each case changes one thing.

use wren_core::clock::UtcTime;
use wren_core::ifaces::FixedOffset;
use wren_core::panel::{Row, panel};
use wren_core::status::{
    CutOff, FileFacts, FolderFacts, Handed, Liveness, Open, Outcome, PanelMode, Read, Reason,
    State, Status, WhenHidden, check,
};

/// 2026-11-30T09:00:00Z, the wall clock of every test.
const NOW_SECS: i64 = 1_796_029_200;

/// The defaults of a valid, live, running file. A `None` in an override removes the member.
const DEFAULTS: &[(&str, &str)] = &[
    ("schema", "1"),
    ("product", "\"WrenXDR\""),
    ("written_at", "\"2026-11-30T09:00:00Z\""),
    ("agent", "\"running\""),
    (
        "notice",
        "{\"text_id\":\"monitored-1\",\"contact_line\":\"Questions? Ask the administrator.\",\"explain_url\":\"https://xdr.example.test/notice\"}",
    ),
    ("panel", "\"live\""),
    ("when_hidden", "\"notify_and_report\""),
    (
        "admin_can",
        "[{\"id\":\"file.get\",\"text\":\"Fetch a named file from this computer\"}]",
    ),
    (
        "recording",
        "[{\"id\":\"process\",\"text\":\"Programs that are started, with their command line\",\"state\":\"running\"},{\"id\":\"dns\",\"text\":\"Names of websites and services this computer looks up\",\"state\":\"degraded\"}]",
    ),
    ("last_contact", "\"2026-11-30T08:59:34Z\""),
    (
        "network",
        "{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"Checking a suspicious download\"}",
    ),
];

/// A document from the defaults, with each override set, or removed when its value is `None`.
fn doc_with(overrides: &[(&str, Option<&str>)]) -> String {
    let mut members: Vec<(String, String)> = DEFAULTS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    for (name, value) in overrides {
        members.retain(|(key, _)| key != name);
        if let Some(value) = value {
            members.push((name.to_string(), value.to_string()));
        }
    }
    let body: Vec<String> = members
        .iter()
        .map(|(name, value)| format!("\"{name}\":{value}"))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn base() -> String {
    doc_with(&[])
}

/// The base document with one text replaced, which must occur in it.
fn edit(from: &str, to: &str) -> String {
    let base = base();
    assert!(base.contains(from), "not in the base: {from}");
    base.replacen(from, to, 1)
}

fn now() -> UtcTime {
    UtcTime::new(NOW_SECS, 0).expect("valid nanos")
}

fn zone() -> FixedOffset {
    FixedOffset(Some(0))
}

/// Steps 1 to 7 all passed, with the given bytes as the file.
fn handed(bytes: Vec<u8>) -> Handed {
    Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Found(FileFacts {
            plain_file_one_link: true,
            owner_ok: true,
            read: Read::Bytes(bytes),
        }),
    }
}

fn check_bytes(bytes: &[u8]) -> Outcome {
    check(handed(bytes.to_vec()), now())
}

fn check_text(json: &str) -> Outcome {
    check_bytes(json.as_bytes())
}

fn good(json: &str) -> Status {
    match check_text(json) {
        Outcome::Good(status) => *status,
        other => panic!("expected a good read, got {other:?} for {json}"),
    }
}

fn untrusted(json: &str) -> Reason {
    match check_text(json) {
        Outcome::Untrusted(reason) => reason,
        other => panic!("expected untrusted, got {other:?} for {json}"),
    }
}

/// The panel of an outcome as its words, one string per row; a link is "LINK <label> <url>".
fn lines(outcome: &Outcome, last_good: Option<&Status>) -> Vec<String> {
    let rows = panel(outcome, &zone(), "0.0.0", last_good).expect("a panel");
    rows.into_iter()
        .map(|row| match row {
            Row::Text(words) => words,
            Row::Link { label, url } => format!("LINK {label} {url}"),
        })
        .collect()
}

const MONITORED: &str = "This computer is monitored by WrenXDR for your household's security.";
const VERSION: &str = "Wren 0.0.0";

fn full_panel_lines() -> Vec<String> {
    [
        MONITORED,
        "Questions? Ask the administrator.",
        "Network cut off at 2026-11-30 06:02: Checking a suspicious download",
        "What is recorded on this computer:",
        "Programs that are started, with their command line (working)",
        "Names of websites and services this computer looks up (partly working)",
        "What an administrator can do:",
        "Fetch a named file from this computer",
        "Last contact with the WrenXDR server: 2026-11-30 08:59",
        "LINK Read more about this monitoring https://xdr.example.test/notice",
        VERSION,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// The panel lines of a good read of `json`.
fn good_lines(json: &str) -> Vec<String> {
    lines(&check_text(json), None)
}

// ---- Steps 1 to 7: the opens, the ownership tests and the read, in their order ----

#[test]
fn the_base_document_is_good_and_gives_the_full_panel() {
    let status = good(&base());
    assert_eq!(status.liveness, Liveness::Fresh);
    assert_eq!(status.panel, PanelMode::Live);
    assert_eq!(good_lines(&base()), full_panel_lines());
}

#[test]
fn a_folder_not_found_is_a_not_found_answer() {
    let outcome = check(
        Handed {
            folder: Open::NotFound,
            file: Open::Found(FileFacts {
                plain_file_one_link: false,
                owner_ok: false,
                read: Read::Failed,
            }),
        },
        now(),
    );
    assert_eq!(outcome, Outcome::NotFound);
}

#[test]
fn a_file_not_found_is_a_not_found_answer() {
    let outcome = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::NotFound,
        },
        now(),
    );
    assert_eq!(outcome, Outcome::NotFound);
}

#[test]
fn an_open_error_is_a_read_error_at_either_step() {
    let folder_error = check(
        Handed {
            folder: Open::Error,
            file: Open::NotFound,
        },
        now(),
    );
    assert_eq!(folder_error, Outcome::ReadError);
    let file_error = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::Error,
        },
        now(),
    );
    assert_eq!(file_error, Outcome::ReadError);
}

#[test]
fn a_folder_that_is_not_plain_or_not_owned_is_untrusted() {
    let not_plain = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: false,
                owner_ok: true,
            }),
            file: Open::Error,
        },
        now(),
    );
    assert_eq!(not_plain, Outcome::Untrusted(Reason::Folder));
    let not_owned = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: false,
            }),
            file: Open::NotFound,
        },
        now(),
    );
    assert_eq!(not_owned, Outcome::Untrusted(Reason::Owner));
}

#[test]
fn file_checks_run_before_the_read_so_a_failed_read_does_not_hide_them() {
    let file_not_plain = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::Found(FileFacts {
                plain_file_one_link: false,
                owner_ok: true,
                read: Read::Failed,
            }),
        },
        now(),
    );
    assert_eq!(file_not_plain, Outcome::Untrusted(Reason::File));
    let file_not_owned = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::Found(FileFacts {
                plain_file_one_link: true,
                owner_ok: false,
                read: Read::Failed,
            }),
        },
        now(),
    );
    assert_eq!(file_not_owned, Outcome::Untrusted(Reason::Owner));
}

#[test]
fn a_failed_read_after_the_checks_is_a_read_error() {
    let outcome = check(
        Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: true,
                owner_ok: true,
            }),
            file: Open::Found(FileFacts {
                plain_file_one_link: true,
                owner_ok: true,
                read: Read::Failed,
            }),
        },
        now(),
    );
    assert_eq!(outcome, Outcome::ReadError);
}

/// Adds a padding member after the opening brace, so the file has exactly `total` bytes.
fn padded(total: usize) -> Vec<u8> {
    let base = base();
    let rest = &base[1..];
    let without = format!("{{\"pad\":\"\",{rest}").len();
    let pad = "x".repeat(total - without);
    let file = format!("{{\"pad\":\"{pad}\",{rest}");
    assert_eq!(file.len(), total);
    file.into_bytes()
}

#[test]
fn a_file_of_8192_bytes_is_read_and_one_of_8193_is_not() {
    assert!(matches!(check_bytes(&padded(8_192)), Outcome::Good(_)));
    assert_eq!(
        check_bytes(&padded(8_193)),
        Outcome::Untrusted(Reason::Size)
    );
}

#[test]
fn a_read_of_far_more_than_the_limit_is_untrusted_by_size() {
    let big = vec![b' '; 100_000];
    assert_eq!(check_bytes(&big), Outcome::Untrusted(Reason::Size));
}

// ---- Step 8: UTF-8, JSON, a top-level object, no repeated name, nesting ----

#[test]
fn bad_utf8_is_untrusted() {
    let mut bytes = base().into_bytes();
    bytes.insert(10, 0xFF);
    assert_eq!(check_bytes(&bytes), Outcome::Untrusted(Reason::Utf8));
}

#[test]
fn bad_json_is_untrusted() {
    assert_eq!(untrusted(""), Reason::Json);
    assert_eq!(untrusted("{"), Reason::Json);
    assert_eq!(untrusted("{\"schema\":1,}"), Reason::Json);
    assert_eq!(untrusted(&format!("{} x", base())), Reason::Json);
}

#[test]
fn a_top_level_that_is_not_an_object_is_untrusted() {
    assert_eq!(untrusted("[]"), Reason::Object);
    assert_eq!(untrusted("\"WrenXDR\""), Reason::Object);
    assert_eq!(untrusted("1"), Reason::Object);
}

#[test]
fn a_repeated_member_name_is_untrusted_at_every_level() {
    let top = format!("{{\"agent\":\"running\",{}", &base()[1..]);
    assert_eq!(untrusted(&top), Reason::Duplicate);
    let nested = edit(
        "\"text_id\":\"monitored-1\"",
        "\"text_id\":\"monitored-1\",\"text_id\":\"monitored-1\"",
    );
    assert_eq!(untrusted(&nested), Reason::Duplicate);
    let in_entry = edit("\"id\":\"dns\"", "\"id\":\"dns\",\"id\":\"dns\"");
    assert_eq!(untrusted(&in_entry), Reason::Duplicate);
}

fn nested_document(levels: usize) -> String {
    let open = "[".repeat(levels);
    let close = "]".repeat(levels);
    format!("{{\"zz\":{open}0{close},{}", &base()[1..])
}

#[test]
fn nesting_of_eight_is_allowed_and_nine_is_not() {
    // The top-level object is level one, so seven arrays inside it make eight.
    assert!(matches!(check_text(&nested_document(7)), Outcome::Good(_)));
    assert_eq!(untrusted(&nested_document(8)), Reason::Depth);
}

#[test]
fn nesting_far_past_the_parser_limit_is_untrusted() {
    let outcome = check_text(&nested_document(300));
    assert!(matches!(outcome, Outcome::Untrusted(_)), "{outcome:?}");
}

// ---- Step 9: the members and their types ----

#[test]
fn a_wrong_schema_is_untrusted() {
    assert_eq!(
        untrusted(&doc_with(&[("schema", Some("2"))])),
        Reason::Schema
    );
    assert_eq!(
        untrusted(&doc_with(&[("schema", Some("\"1\""))])),
        Reason::Schema
    );
    assert_eq!(
        untrusted(&doc_with(&[("schema", Some("1.0"))])),
        Reason::Schema
    );
    assert_eq!(untrusted(&doc_with(&[("schema", None)])), Reason::Schema);
}

#[test]
fn a_wrong_product_is_untrusted() {
    assert_eq!(
        untrusted(&doc_with(&[("product", Some("\"WrenDNS\""))])),
        Reason::Product
    );
}

#[test]
fn written_at_must_be_a_valid_time() {
    assert_eq!(
        untrusted(&doc_with(&[(
            "written_at",
            Some("\"2026-11-30T09:00:00+01:00\"")
        )])),
        Reason::WrittenAt
    );
    assert_eq!(
        untrusted(&doc_with(&[(
            "written_at",
            Some("\"2026-11-30 09:00:00Z\"")
        )])),
        Reason::WrittenAt
    );
    assert_eq!(
        untrusted(&doc_with(&[("written_at", Some("5"))])),
        Reason::WrittenAt
    );
    assert_eq!(
        untrusted(&doc_with(&[("written_at", None)])),
        Reason::WrittenAt
    );
    assert!(matches!(
        check_text(&doc_with(&[(
            "written_at",
            Some("\"2026-11-30T09:00:00+00:00\"")
        )])),
        Outcome::Good(_)
    ));
}

#[test]
fn each_required_member_must_be_present_with_its_type() {
    let cases: &[(&str, Option<&str>)] = &[
        ("agent", None),
        ("agent", Some("true")),
        ("notice", None),
        ("notice", Some("\"monitored-1\"")),
        ("panel", None),
        ("panel", Some("true")),
        ("when_hidden", None),
        ("when_hidden", Some("[]")),
        ("recording", None),
        ("recording", Some("{\"id\":\"process\"}")),
        ("recording", Some("\"process\"")),
        ("admin_can", None),
        ("admin_can", Some("{}")),
    ];
    for (name, value) in cases {
        let json = doc_with(&[(name, *value)]);
        assert_eq!(untrusted(&json), Reason::Member, "{name} {value:?}");
    }
}

#[test]
fn each_member_of_the_notice_object_must_be_a_string() {
    for name in ["text_id", "contact_line", "explain_url"] {
        let json = edit(&format!("\"{name}\":\""), &format!("\"{name}\":1,\"x\":\""));
        assert_eq!(untrusted(&json), Reason::Member, "{name} as a number");
        let missing = edit(&format!("\"{name}\":"), "\"gone\":");
        assert_eq!(untrusted(&missing), Reason::Member, "{name} missing");
    }
}

// The document is written out in full, with its escapes, so it is one format! call.
#[test]
#[allow(clippy::useless_format)]
fn unknown_members_at_every_level_are_ignored() {
    let json = format!(
        "{{\"future\":{{\"a\":[1,true,null,{{\"b\":\"c\"}}]}},\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"2026-11-30T09:00:00Z\",\"agent\":\"running\",\"notice\":{{\"text_id\":\"monitored-1\",\"contact_line\":\"Questions? Ask the administrator.\",\"explain_url\":\"https://xdr.example.test/notice\",\"extra\":[]}},\"panel\":\"live\",\"when_hidden\":\"notify_and_report\",\"admin_can\":[{{\"id\":\"file.get\",\"text\":\"Fetch a named file from this computer\",\"x\":1}}],\"recording\":[{{\"id\":\"process\",\"text\":\"Programs that are started, with their command line\",\"state\":\"running\",\"more\":{{}}}},{{\"id\":\"dns\",\"text\":\"Names of websites and services this computer looks up\",\"state\":\"degraded\"}}],\"last_contact\":\"2026-11-30T08:59:34Z\",\"network\":{{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"Checking a suspicious download\",\"extra\":null}}}}"
    );
    assert_eq!(good_lines(&json), full_panel_lines());
}

#[test]
fn a_string_with_an_escape_is_read_as_its_character() {
    let json = doc_with(&[(
        "notice",
        Some(
            "{\"text_id\":\"monitored-1\",\"contact_line\":\"Ask \\u0041dmin\",\"explain_url\":\"\"}",
        ),
    )]);
    let status = good(&json);
    assert_eq!(status.contact_line.as_deref(), Some("Ask Admin"));
}

// ---- Step 10: freshness, and stopped at any age ----

fn with_written_at(value: &str) -> String {
    doc_with(&[("written_at", Some(&format!("\"{value}\"")))])
}

#[test]
fn written_at_at_the_edge_of_the_window_is_fresh_and_one_step_past_is_not() {
    let fresh = [
        "2026-11-30T08:57:00Z",
        "2026-11-30T09:03:00Z",
        "2026-11-30T08:57:00.000000001Z",
    ];
    for value in fresh {
        assert_eq!(
            good(&with_written_at(value)).liveness,
            Liveness::Fresh,
            "{value}"
        );
    }
    let stale = [
        "2026-11-30T08:56:59Z",
        "2026-11-30T09:03:01Z",
        "2026-11-30T08:56:59.999999999Z",
    ];
    for value in stale {
        assert_eq!(
            good(&with_written_at(value)).liveness,
            Liveness::Unknown,
            "{value}"
        );
    }
}

#[test]
fn a_stale_or_future_running_file_shows_status_unknown_on_row_two() {
    let stale = good(&with_written_at("2026-11-30T08:50:00Z"));
    let outcome = Outcome::Good(Box::new(stale));
    let rows = lines(&outcome, None);
    assert_eq!(rows[1], "Status unknown.");
    assert_eq!(rows[0], MONITORED);
    assert_eq!(rows.len(), full_panel_lines().len() + 1);
}

#[test]
fn a_fresh_running_file_has_no_row_two() {
    assert_eq!(good_lines(&base())[1], "Questions? Ask the administrator.");
}

#[test]
fn a_stopped_file_shows_its_time_at_any_age_in_the_past() {
    let old = doc_with(&[
        ("agent", Some("\"stopped\"")),
        ("written_at", Some("\"2020-01-01T00:00:00Z\"")),
    ]);
    let status = good(&old);
    assert_eq!(
        status.liveness,
        Liveness::Stopped(UtcTime::new(1_577_836_800, 0).expect("valid"))
    );
    assert_eq!(
        good_lines(&old)[1],
        "The WrenXDR agent on this computer has been stopped since 2020-01-01 00:00."
    );
}

#[test]
fn an_unknown_agent_value_shows_status_unknown() {
    let status = good(&doc_with(&[("agent", Some("\"maybe\""))]));
    assert_eq!(status.liveness, Liveness::Unknown);
    assert_eq!(
        good_lines(&doc_with(&[("agent", Some("\"maybe\""))]))[1],
        "Status unknown."
    );
}

// ---- Step 11: values, entries and their limits ----

#[test]
fn an_unknown_text_id_is_the_fixed_sentence() {
    let json = doc_with(&[(
        "notice",
        Some("{\"text_id\":\"something-else\",\"contact_line\":\"\",\"explain_url\":\"\"}"),
    )]);
    assert_eq!(good_lines(&json)[0], MONITORED);
}

#[test]
fn an_empty_contact_line_is_no_row() {
    let json = doc_with(&[(
        "notice",
        Some("{\"text_id\":\"monitored-1\",\"contact_line\":\"  \\n \",\"explain_url\":\"\"}"),
    )]);
    let lines = good_lines(&json);
    assert_eq!(
        lines[1],
        "Network cut off at 2026-11-30 06:02: Checking a suspicious download"
    );
    assert!(!lines.iter().any(|l| l.starts_with("LINK")));
}

#[test]
fn panel_other_than_live_is_notice_only() {
    for value in ["\"notice_only\"", "\"something\""] {
        let json = doc_with(&[("panel", Some(value))]);
        let status = good(&json);
        assert_eq!(status.panel, PanelMode::NoticeOnly, "{value}");
        let rows = good_lines(&json);
        assert!(
            !rows.iter().any(|l| l.contains("Network cut off")),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|l| l.starts_with("Last contact")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|l| l.contains("(working)")), "{rows:?}");
        assert!(rows.iter().any(|l| l.starts_with("LINK")), "{rows:?}");
    }
}

#[test]
fn when_hidden_values_map_and_unknown_is_the_most_notifying() {
    let cases = [
        ("\"notify_and_report\"", WhenHidden::NotifyAndReport),
        ("\"notify_only\"", WhenHidden::NotifyOnly),
        ("\"icon_only\"", WhenHidden::IconOnly),
        ("\"something\"", WhenHidden::NotifyAndReport),
    ];
    for (value, expected) in cases {
        assert_eq!(
            good(&doc_with(&[("when_hidden", Some(value))])).when_hidden,
            expected
        );
    }
}

#[test]
fn an_unknown_or_missing_state_shows_no_word() {
    let json = doc_with(&[(
        "recording",
        Some(
            "[{\"id\":\"process\",\"text\":\"Programs that are started, with their command line\",\"state\":\"weird\"},{\"id\":\"dns\",\"text\":\"Names of websites and services this computer looks up\"}]",
        ),
    )]);
    let lines = good_lines(&json);
    assert_eq!(
        lines[4],
        "Programs that are started, with their command line"
    );
    assert_eq!(
        lines[5],
        "Names of websites and services this computer looks up"
    );
}

#[test]
fn the_state_words_are_the_three_of_the_table() {
    let json = doc_with(&[(
        "recording",
        Some(
            "[{\"id\":\"process\",\"text\":\"a\",\"state\":\"running\"},{\"id\":\"dns\",\"text\":\"b\",\"state\":\"degraded\"},{\"id\":\"auth\",\"text\":\"c\",\"state\":\"failed\"}]",
        ),
    )]);
    let status = good(&json);
    let states: Vec<Option<State>> = status.recording.iter().map(|e| e.state).collect();
    assert_eq!(
        states,
        vec![
            Some(State::Running),
            Some(State::Degraded),
            Some(State::Failed)
        ]
    );
    let lines = good_lines(&json);
    assert!(lines[4].ends_with(" (working)"));
    assert!(lines[5].ends_with(" (partly working)"));
    assert!(lines[6].ends_with(" (not working)"));
}

#[test]
fn a_state_is_kept_only_in_a_live_panel() {
    let json = doc_with(&[("panel", Some("\"notice_only\""))]);
    let status = good(&json);
    assert!(status.recording.iter().all(|e| e.state.is_none()));
}

#[test]
fn only_the_first_32_entries_are_used() {
    let entries: Vec<String> = (0..33)
        .map(|i| format!("{{\"id\":\"zzz\",\"text\":\"entry {i}\"}}"))
        .collect();
    let json = doc_with(&[("recording", Some(&format!("[{}]", entries.join(","))))]);
    let status = good(&json);
    assert_eq!(status.recording.len(), 32);
    assert_eq!(
        status.recording.last().map(|e| e.text.as_str()),
        Some("entry 31")
    );
}

#[test]
fn entries_that_are_not_valid_are_left_out_and_the_rest_shown() {
    let json = doc_with(&[(
        "admin_can",
        Some(
            "[5,{\"id\":\"file.get\"},{\"text\":\"no id\"},{\"id\":3,\"text\":\"bad id\"},{\"id\":\"file.hash\",\"text\":\"Read the fingerprint of a named file\"}]",
        ),
    )]);
    let status = good(&json);
    assert_eq!(status.admin_can.len(), 1);
    assert_eq!(status.admin_can[0].id, "file.hash");
}

#[test]
fn an_empty_list_shows_the_empty_sentence_under_its_heading() {
    let json = doc_with(&[("recording", Some("[]")), ("admin_can", Some("[]"))]);
    let lines = good_lines(&json);
    let heading = lines
        .iter()
        .position(|l| l == "What is recorded on this computer:")
        .expect("heading");
    assert_eq!(lines[heading + 1], "Nothing is listed.");
    let admin = lines
        .iter()
        .position(|l| l == "What an administrator can do:")
        .expect("heading");
    assert_eq!(lines[admin + 1], "Nothing is listed.");
}

#[test]
fn a_known_id_shows_the_tray_sentence_and_an_unknown_id_shows_the_file_text() {
    let json = doc_with(&[(
        "recording",
        Some(
            "[{\"id\":\"process\",\"text\":\"Something the file says\"},{\"id\":\"newsensor\",\"text\":\"A new sensor\"}]",
        ),
    )]);
    let lines = good_lines(&json);
    assert_eq!(
        lines[4],
        "Programs that are started, with their command line"
    );
    assert_eq!(lines[5], "A new sensor");
}

#[test]
fn an_unknown_id_with_empty_text_shows_the_unknown_sentence() {
    let json = doc_with(&[
        (
            "recording",
            Some("[{\"id\":\"zzz\",\"text\":\"\"},{\"id\":\"unknown\",\"text\":\"Foo\"}]"),
        ),
        ("admin_can", Some("[{\"id\":\"zzz\",\"text\":\"   \"}]")),
    ]);
    let lines = good_lines(&json);
    assert_eq!(lines[4], "Other security information");
    // The id "unknown" is not a known id, so its own text is shown.
    assert_eq!(lines[5], "Foo");
    let admin = lines
        .iter()
        .position(|l| l == "What an administrator can do:")
        .expect("heading");
    assert_eq!(lines[admin + 1], "Another administrator action");
}

#[test]
fn an_entry_text_is_cut_at_200_and_an_id_at_64() {
    let long_text = "a".repeat(300);
    let long_id = "b".repeat(100);
    let json = doc_with(&[(
        "recording",
        Some(&format!(
            "[{{\"id\":\"{long_id}\",\"text\":\"{long_text}\"}}]"
        )),
    )]);
    let status = good(&json);
    assert_eq!(status.recording[0].text.chars().count(), 200);
    assert_eq!(status.recording[0].id.chars().count(), 64);
}

// ---- Step 12: the explain link ----

#[test]
fn an_explain_link_that_fails_the_check_is_no_row() {
    for link in ["http://xdr.example.test/notice", "", "https://a b.test/"] {
        let json = doc_with(&[(
            "notice",
            Some(&format!(
                "{{\"text_id\":\"monitored-1\",\"contact_line\":\"\",\"explain_url\":\"{link}\"}}"
            )),
        )]);
        assert!(good(&json).explain_url.is_none(), "{link}");
        assert!(
            !good_lines(&json).iter().any(|l| l.starts_with("LINK")),
            "{link}"
        );
    }
}

// ---- Step 13: the live members and the cut-off frames ----

fn cut_off_of(network: &str) -> Option<CutOff> {
    good(&doc_with(&[("network", Some(network))])).cut_off
}

fn cut_off_row(network: &str) -> Option<String> {
    good_lines(&doc_with(&[("network", Some(network))]))
        .into_iter()
        .find(|l| l.starts_with("Network cut off"))
}

#[test]
fn the_four_cut_off_frames() {
    // Valid since and a reason.
    assert_eq!(
        cut_off_row("{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"Checking\"}").as_deref(),
        Some("Network cut off at 2026-11-30 06:02: Checking")
    );
    // No valid since, a reason.
    assert_eq!(
        cut_off_row("{\"cut_off\":true,\"since\":\"yesterday\",\"by\":\"administrator\",\"reason\":\"Checking\"}").as_deref(),
        Some("Network cut off: Checking")
    );
    // Valid since, no usable reason.
    assert_eq!(
        cut_off_row("{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"   \"}").as_deref(),
        Some("Network cut off at 2026-11-30 06:02.")
    );
    // Neither.
    assert_eq!(
        cut_off_row("{\"cut_off\":true,\"reason\":5}").as_deref(),
        Some("Network cut off.")
    );
}

#[test]
fn the_rule_sentence_takes_the_place_of_an_automatic_reason() {
    let row = cut_off_row(
        "{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"automatic rule\",\"reason\":\"Alert: Malware X\"}",
    );
    assert_eq!(
        row.as_deref(),
        Some(
            "Network cut off at 2026-11-30 06:02: A security rule cut off the network. Ask your administrator."
        )
    );
    let no_time =
        cut_off_row("{\"cut_off\":true,\"by\":\"automatic rule\",\"reason\":\"Alert: Malware X\"}");
    assert_eq!(
        no_time.as_deref(),
        Some("Network cut off: A security rule cut off the network. Ask your administrator.")
    );
}

#[test]
fn an_unknown_by_shows_the_file_reason() {
    let row = cut_off_row("{\"cut_off\":true,\"by\":\"someone\",\"reason\":\"Checking\"}");
    assert_eq!(row.as_deref(), Some("Network cut off: Checking"));
}

#[test]
fn a_reason_is_not_searched_for_placeholders() {
    let row = cut_off_row(
        "{\"cut_off\":true,\"since\":\"2026-11-30T06:02:11Z\",\"by\":\"administrator\",\"reason\":\"<reason> and <time>\"}",
    );
    assert_eq!(
        row.as_deref(),
        Some("Network cut off at 2026-11-30 06:02: <reason> and <time>")
    );
}

#[test]
fn a_cut_off_that_is_not_true_or_not_an_object_gives_no_line() {
    for network in [
        "{\"cut_off\":false,\"reason\":\"x\"}",
        "{\"cut_off\":\"true\",\"reason\":\"x\"}",
        "{\"reason\":\"x\"}",
        "\"cut off\"",
        "null",
    ] {
        assert!(cut_off_of(network).is_none(), "{network}");
        assert!(cut_off_row(network).is_none(), "{network}");
    }
}

#[test]
fn a_cut_off_line_never_shows_with_notice_only() {
    let json = doc_with(&[("panel", Some("\"notice_only\""))]);
    assert!(good(&json).cut_off.is_none());
    assert!(
        !good_lines(&json)
            .iter()
            .any(|l| l.starts_with("Network cut off"))
    );
}

#[test]
fn a_last_contact_that_is_not_a_time_gives_no_row() {
    let json = doc_with(&[("last_contact", Some("\"soon\""))]);
    assert!(good(&json).last_contact.is_none());
    assert!(
        !good_lines(&json)
            .iter()
            .any(|l| l.starts_with("Last contact"))
    );
}

// ---- The panel model: row order, the untrusted and read-error panels ----

#[test]
fn an_untrusted_file_gives_the_fixed_sentence_and_the_version_only() {
    let outcome = check_text("{");
    assert_eq!(
        lines(&outcome, None),
        vec![MONITORED.to_string(), VERSION.to_string()]
    );
}

#[test]
fn a_read_error_with_no_good_read_in_the_run_gives_the_fixed_sentence_only() {
    let outcome = Outcome::ReadError;
    assert_eq!(
        lines(&outcome, None),
        vec![MONITORED.to_string(), VERSION.to_string()]
    );
}

#[test]
fn a_read_error_after_a_good_read_keeps_its_panel_with_status_unknown() {
    let good_status = good(&base());
    let expected: Vec<String> = {
        let mut rows = full_panel_lines();
        rows.insert(1, "Status unknown.".to_string());
        rows
    };
    assert_eq!(lines(&Outcome::ReadError, Some(&good_status)), expected);
}

#[test]
fn a_read_error_after_a_stopped_read_shows_status_unknown_not_the_stopped_line() {
    let stopped = good(&doc_with(&[("agent", Some("\"stopped\""))]));
    let rows = lines(&Outcome::ReadError, Some(&stopped));
    assert_eq!(rows[1], "Status unknown.");
    assert!(!rows.iter().any(|l| l.contains("has been stopped")));
}

#[test]
fn a_not_found_answer_has_no_panel() {
    assert!(panel(&Outcome::NotFound, &zone(), VERSION, None).is_none());
}

#[test]
fn the_notice_only_panel_has_no_states_no_last_contact_and_no_cut_off() {
    let json = doc_with(&[("panel", Some("\"notice_only\""))]);
    assert_eq!(
        good_lines(&json),
        vec![
            MONITORED.to_string(),
            "Questions? Ask the administrator.".to_string(),
            "What is recorded on this computer:".to_string(),
            "Programs that are started, with their command line".to_string(),
            "Names of websites and services this computer looks up".to_string(),
            "What an administrator can do:".to_string(),
            "Fetch a named file from this computer".to_string(),
            "LINK Read more about this monitoring https://xdr.example.test/notice".to_string(),
            VERSION.to_string(),
        ]
    );
}

#[test]
fn the_panel_text_follows_the_zone_it_is_given() {
    let status = good(&base());
    let outcome = Outcome::Good(Box::new(status));
    let east = panel(&outcome, &FixedOffset(Some(3600)), VERSION, None).expect("panel");
    let texts: Vec<String> = east
        .into_iter()
        .filter_map(|row| match row {
            Row::Text(t) => Some(t),
            Row::Link { .. } => None,
        })
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "Network cut off at 2026-11-30 07:02: Checking a suspicious download")
    );
}

#[test]
fn a_fixed_offset_that_cannot_be_worked_out_shows_utc() {
    let outcome = Outcome::Good(Box::new(good(&base())));
    let rows = panel(&outcome, &FixedOffset(None), VERSION, None).expect("panel");
    assert!(rows.iter().any(|row| matches!(row, Row::Text(t) if t == "Network cut off at 2026-11-30 06:02 UTC: Checking a suspicious download")));
}

#[test]
fn the_panel_mode_and_the_status_fields_are_set_for_a_live_file() {
    let status = good(&base());
    assert_eq!(status.panel, PanelMode::Live);
    assert_eq!(status.when_hidden, WhenHidden::NotifyAndReport);
    assert_eq!(
        status.cut_off,
        Some(CutOff {
            since: Some(UtcTime::new(1_796_018_531, 0).expect("valid")),
            reason: Some("Checking a suspicious download".to_string()),
        })
    );
}

// ---- Review of step 3: the order of the steps, rule by rule ----

fn folder_ok() -> Open<FolderFacts> {
    Open::Found(FolderFacts {
        plain_dir: true,
        owner_ok: true,
    })
}

fn file_with(plain: bool, owner_ok: bool, bytes: Vec<u8>) -> Open<FileFacts> {
    Open::Found(FileFacts {
        plain_file_one_link: plain,
        owner_ok,
        read: Read::Bytes(bytes),
    })
}

#[test]
fn step_2_runs_before_step_3_and_both_before_the_file_is_looked_at() {
    let both_fail = Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: false,
            owner_ok: false,
        }),
        file: file_with(true, true, base().into_bytes()),
    };
    assert_eq!(check(both_fail, now()), Outcome::Untrusted(Reason::Folder));
    // A good file in a folder that fails is never read as good.
    let bad_owner = Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: false,
        }),
        file: file_with(true, true, base().into_bytes()),
    };
    assert_eq!(check(bad_owner, now()), Outcome::Untrusted(Reason::Owner));
}

#[test]
fn step_5_runs_before_step_6_and_both_before_the_size_and_the_content() {
    let both_fail = Handed {
        folder: folder_ok(),
        file: file_with(false, false, base().into_bytes()),
    };
    assert_eq!(check(both_fail, now()), Outcome::Untrusted(Reason::File));
    let big = padded(8_193);
    let link_and_big = Handed {
        folder: folder_ok(),
        file: file_with(false, true, big.clone()),
    };
    assert_eq!(check(link_and_big, now()), Outcome::Untrusted(Reason::File));
    let owner_and_big = Handed {
        folder: folder_ok(),
        file: file_with(true, false, big),
    };
    assert_eq!(
        check(owner_and_big, now()),
        Outcome::Untrusted(Reason::Owner)
    );
    // A perfect document in a file that fails step 6 is never read as good.
    let owner_and_good = Handed {
        folder: folder_ok(),
        file: file_with(true, false, base().into_bytes()),
    };
    assert_eq!(
        check(owner_and_good, now()),
        Outcome::Untrusted(Reason::Owner)
    );
}

#[test]
fn step_7_runs_before_step_8_and_step_8_before_step_9() {
    let mut bad_utf8 = padded(8_193);
    bad_utf8.insert(3, 0xFF);
    assert_eq!(check_bytes(&bad_utf8), Outcome::Untrusted(Reason::Size));
    // Not UTF-8 beats a wrong schema, a duplicate and a wrong product.
    let mut bytes = doc_with(&[("schema", Some("2"))]).into_bytes();
    bytes.insert(10, 0xFF);
    assert_eq!(check_bytes(&bytes), Outcome::Untrusted(Reason::Utf8));
    // A duplicate beats a wrong schema.
    let dup_and_schema = format!(
        "{{\"schema\":2,\"schema\":2,{}",
        &doc_with(&[("schema", None)])[1..]
    );
    assert_eq!(untrusted(&dup_and_schema), Reason::Duplicate);
    // A document that fails step 9 shows nothing, whatever `agent` says (step 10 never runs).
    let stopped_bad_time = doc_with(&[
        ("agent", Some("\"stopped\"")),
        ("written_at", Some("\"yesterday\"")),
    ]);
    assert_eq!(untrusted(&stopped_bad_time), Reason::WrittenAt);
    let stopped_bad_schema = doc_with(&[("agent", Some("\"stopped\"")), ("schema", Some("2"))]);
    assert_eq!(untrusted(&stopped_bad_schema), Reason::Schema);
}

#[test]
fn a_byte_order_mark_or_a_second_document_is_untrusted() {
    let mut with_mark = vec![0xEF, 0xBB, 0xBF];
    with_mark.extend(base().into_bytes());
    assert_eq!(check_bytes(&with_mark), Outcome::Untrusted(Reason::Json));
    assert_eq!(untrusted(&format!("{}{}", base(), base())), Reason::Json);
}

#[test]
fn a_repeated_name_written_with_an_escape_is_still_a_repeat() {
    let backslash = char::from(92u8);
    let json = edit(
        "\"agent\":\"running\"",
        &format!("\"agent\":\"running\",\"ag{backslash}u0065nt\":\"stopped\""),
    );
    assert_eq!(untrusted(&json), Reason::Duplicate);
}

// ---- Review of step 3: nothing from a file reaches a row uncleaned ----

fn escaped(codes: &[u32]) -> String {
    let backslash = char::from(92u8);
    codes
        .iter()
        .map(|code| format!("{backslash}u{code:04x}"))
        .collect()
}

fn is_cleaned(row: &str) -> bool {
    !row.chars().any(wren_core::text::is_replaced)
}

#[test]
fn no_row_of_any_panel_holds_a_control_or_bidirectional_character() {
    let mut codes: Vec<u32> = (0..=0x1F).chain(0x7F..=0x9F).collect();
    codes.extend([
        0x2028, 0x2029, 0x061C, 0x200E, 0x200F, 0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2066,
        0x2067, 0x2068, 0x2069,
    ]);
    // JSON does not allow a bare control character, so each goes in as an escape. Each member
    // that can reach a row gets the same hostile text between two words.
    let hostile = format!("a{}b<c>&d", escaped(&codes));
    let json = format!(
        "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"2026-11-30T09:00:00Z\",\"agent\":\"running\",\"notice\":{{\"text_id\":\"{h}\",\"contact_line\":\"{h}\",\"explain_url\":\"https://x.test/{h}\"}},\"panel\":\"live\",\"when_hidden\":\"notify_and_report\",\"admin_can\":[{{\"id\":\"{h}\",\"text\":\"{h}\"}}],\"recording\":[{{\"id\":\"{h}\",\"text\":\"{h}\",\"state\":\"running\"}}],\"last_contact\":\"2026-11-30T08:59:34Z\",\"network\":{{\"cut_off\":true,\"by\":\"{h}\",\"reason\":\"{h}\",\"since\":\"2026-11-30T06:02:11Z\"}}}}",
        h = hostile
    );
    let status = good(&json);
    let outcome = Outcome::Good(Box::new(status.clone()));
    for last_good in [None, Some(&status)] {
        for outcome in [&outcome, &Outcome::ReadError] {
            let rows = lines(outcome, last_good);
            assert!(rows.iter().all(|row| is_cleaned(row)), "{rows:?}");
            if last_good.is_some() || matches!(outcome, Outcome::Good(_)) {
                assert!(rows.iter().any(|row| row.contains("a b<c>&d")), "{rows:?}");
            }
        }
    }
    // The link had a control character inside it, so it is refused, not shown.
    assert!(status.explain_url.is_none());
}

#[test]
fn a_link_with_a_control_character_only_at_an_end_is_shown_cleaned() {
    let json = edit(
        "https://xdr.example.test/notice",
        &format!(
            "{0}u000ahttps://xdr.example.test/notice{0}u0009",
            char::from(92u8)
        ),
    );
    let status = good(&json);
    assert_eq!(
        status.explain_url.as_deref(),
        Some("https://xdr.example.test/notice")
    );
}

// ---- Review of step 3: the earlier good read is used only after a read error ----

#[test]
fn an_earlier_good_read_is_never_used_for_an_untrusted_or_not_found_answer() {
    let earlier = good(&base());
    let untrusted = check_text("{");
    assert_eq!(
        lines(&untrusted, Some(&earlier)),
        vec![MONITORED.to_string(), VERSION.to_string()]
    );
    assert!(panel(&Outcome::NotFound, &zone(), VERSION, Some(&earlier)).is_none());
    // A good read ignores the earlier one.
    let now_good = Outcome::Good(Box::new(good(&doc_with(&[(
        "panel",
        Some("\"notice_only\""),
    )]))));
    let rows = lines(&now_good, Some(&earlier));
    assert!(!rows.iter().any(|row| row.starts_with("Network cut off")));
}

#[test]
fn a_read_error_after_a_notice_only_read_keeps_its_smaller_panel() {
    let earlier = good(&doc_with(&[("panel", Some("\"notice_only\""))]));
    let rows = lines(&Outcome::ReadError, Some(&earlier));
    assert_eq!(rows[1], "Status unknown.");
    assert!(!rows.iter().any(|row| row.starts_with("Network cut off")));
    assert!(!rows.iter().any(|row| row.contains("(working)")));
    assert!(!rows.iter().any(|row| row.starts_with("Last contact")));
}

// ---- Review of step 3: the future side of "stopped" (contract section 4) ----

fn stopped_at(value: &str) -> String {
    doc_with(&[
        ("agent", Some("\"stopped\"")),
        ("written_at", Some(&format!("\"{value}\""))),
    ])
}

#[test]
fn a_stopped_file_more_than_the_window_ahead_of_the_clock_shows_status_unknown() {
    // The contract's exception is for a file that is old. A time more than 3 minutes ahead of
    // the reader's clock is "status unknown", whatever `agent` says.
    for value in [
        "2026-11-30T09:03:01Z",
        "2026-11-30T09:03:00.000000001Z",
        "2030-06-01T12:34:56Z",
        "9999-12-31T23:59:59Z",
    ] {
        let json = stopped_at(value);
        assert_eq!(good(&json).liveness, Liveness::Unknown, "{value}");
        assert_eq!(good_lines(&json)[1], "Status unknown.", "{value}");
    }
}

#[test]
fn a_stopped_file_at_or_inside_the_future_edge_still_shows_stopped() {
    for (value, shown) in [
        ("2026-11-30T09:03:00Z", "2026-11-30 09:03"),
        ("2026-11-30T09:00:00Z", "2026-11-30 09:00"),
        ("2026-11-30T08:00:00Z", "2026-11-30 08:00"),
        ("1999-01-01T00:00:00Z", "1999-01-01 00:00"),
    ] {
        let json = stopped_at(value);
        assert!(
            matches!(good(&json).liveness, Liveness::Stopped(_)),
            "{value}"
        );
        assert_eq!(
            good_lines(&json)[1],
            format!("The WrenXDR agent on this computer has been stopped since {shown}."),
            "{value}"
        );
    }
}
