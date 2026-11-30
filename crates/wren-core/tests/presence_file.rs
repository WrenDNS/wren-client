// SPDX-License-Identifier: AGPL-3.0-or-later
//! The presence file's content and the reading of another app's file (design 4.2, 4.3; contract 5).

mod common;

use common::{at, me, presence_bytes};
use wren_core::clock::UtcTime;
use wren_core::ifaces::{IconState, ProcessId};
use wren_core::parts::notice::presence::{Content, ContentError, MAX_BYTES, content, read_other};
use wren_core::time::{parse_utc, utc_text};

fn sample(icon: IconState, notified_at: Option<UtcTime>, app_version: &str) -> Vec<u8> {
    content(&Content {
        me: me(),
        written_at: common::now_plus(0),
        app_version,
        icon,
        notified_at,
    })
    .expect("a sample content")
}

#[test]
fn the_content_is_the_contracts_members_in_order_with_no_spaces() {
    let bytes = sample(IconState::Unknown, None, "0.1.0");
    assert_eq!(
        String::from_utf8(bytes).expect("utf-8"),
        "{\"schema\":1,\"written_at\":\"2026-11-30T09:00:00Z\",\"pid\":4312,\"pid_start\":\"134088516123456789\",\"app_version\":\"0.1.0\",\"icon\":\"unknown\"}"
    );
}

#[test]
fn notified_at_is_present_only_when_given_and_is_last() {
    let bytes = sample(
        IconState::Shown,
        Some(parse_utc("2026-11-30T08:01:44Z").expect("a time")),
        "0.1.0",
    );
    let text = String::from_utf8(bytes).expect("utf-8");
    assert!(text.ends_with(",\"icon\":\"shown\",\"notified_at\":\"2026-11-30T08:01:44Z\"}"));
    let without = String::from_utf8(sample(IconState::Shown, None, "0.1.0")).expect("utf-8");
    assert!(!without.contains("notified_at"));
}

#[test]
fn pid_start_is_decimal_digits_and_zero_is_written_as_zero() {
    let zero = content(&Content {
        me: ProcessId { pid: 1, start: 0 },
        written_at: common::now_plus(0),
        app_version: "0.1.0",
        icon: IconState::Hidden,
        notified_at: None,
    })
    .expect("content");
    let text = String::from_utf8(zero).expect("utf-8");
    assert!(text.contains("\"pid_start\":\"0\""), "{text}");
    let big = sample(IconState::Hidden, None, "0.1.0");
    assert!(
        String::from_utf8(big)
            .expect("utf-8")
            .contains("\"pid_start\":\"134088516123456789\"")
    );
}

#[test]
fn the_icon_words_are_shown_hidden_and_unknown() {
    for (icon, word) in [
        (IconState::Shown, "shown"),
        (IconState::Hidden, "hidden"),
        (IconState::Unknown, "unknown"),
    ] {
        let text = String::from_utf8(sample(icon, None, "0.1.0")).expect("utf-8");
        assert!(text.contains(&format!("\"icon\":\"{word}\"")), "{text}");
    }
}

#[test]
fn the_app_version_is_a_json_string_with_its_characters_escaped() {
    let text = String::from_utf8(sample(IconState::Shown, None, "a\"b\\c")).expect("utf-8");
    assert!(text.contains("\"app_version\":\"a\\\"b\\\\c\""), "{text}");
}

#[test]
fn content_over_the_size_cap_is_refused_and_one_at_the_cap_is_made() {
    let base = sample(IconState::Shown, None, "");
    let room = MAX_BYTES - base.len();
    let fits = "x".repeat(room);
    let exact = sample(IconState::Shown, None, &fits);
    assert_eq!(exact.len(), MAX_BYTES);
    let over = "x".repeat(room + 1);
    let refused = content(&Content {
        me: me(),
        written_at: common::now_plus(0),
        app_version: &over,
        icon: IconState::Shown,
        notified_at: None,
    });
    assert_eq!(refused, Err(ContentError::TooLarge));
}

#[test]
fn a_time_outside_years_0000_to_9999_is_refused() {
    let far = UtcTime::new(i64::MAX / 2, 0).expect("nanos");
    let refused = content(&Content {
        me: me(),
        written_at: far,
        app_version: "0.1.0",
        icon: IconState::Shown,
        notified_at: None,
    });
    assert_eq!(refused, Err(ContentError::Time));
}

#[test]
fn utc_text_writes_the_contract_form_and_reads_back() {
    assert_eq!(utc_text(at(0)).as_deref(), Some("1970-01-01T00:00:00Z"));
    let now = common::now_plus(0);
    let text = utc_text(now).expect("a year in range");
    assert_eq!(text, "2026-11-30T09:00:00Z");
    assert_eq!(parse_utc(&text), Some(now));
}

#[test]
fn a_presence_file_of_another_app_is_read_with_its_pid_and_start() {
    let other = read_other(&presence_bytes("2026-11-30T09:00:00Z", "77", "99")).expect("valid");
    assert_eq!(other.written_at, common::now_plus(0));
    assert_eq!(other.process, ProcessId { pid: 77, start: 99 });
}

#[test]
fn start_values_are_read_as_integers_up_to_the_largest_64_bit_value() {
    let largest = presence_bytes("2026-11-30T09:00:00Z", "77", "18446744073709551615");
    assert_eq!(
        read_other(&largest).map(|o| o.process.start),
        Some(u64::MAX)
    );
    let zero = presence_bytes("2026-11-30T09:00:00Z", "77", "0");
    assert_eq!(read_other(&zero).map(|o| o.process.start), Some(0));
}

#[test]
fn a_start_that_is_not_canonical_decimal_or_is_too_big_is_refused() {
    for bad in [
        "",
        "01",
        "00",
        "+1",
        "-1",
        "1.5",
        "1e3",
        " 1",
        "12a",
        "18446744073709551616",
        "123456789012345678901",
    ] {
        let bytes = presence_bytes("2026-11-30T09:00:00Z", "77", bad);
        assert_eq!(read_other(&bytes), None, "pid_start {bad:?}");
    }
}

#[test]
fn a_pid_that_is_not_a_32_bit_integer_is_refused() {
    assert!(read_other(&presence_bytes("2026-11-30T09:00:00Z", "4294967295", "5")).is_some());
    assert_eq!(
        read_other(&presence_bytes("2026-11-30T09:00:00Z", "4294967296", "5")),
        None
    );
    assert_eq!(
        read_other(&presence_bytes("2026-11-30T09:00:00Z", "-1", "5")),
        None
    );
    assert_eq!(
        read_other(&presence_bytes("2026-11-30T09:00:00Z", "1.0", "5")),
        None
    );
}

#[test]
fn a_file_that_is_not_usable_is_refused() {
    let good = presence_bytes("2026-11-30T09:00:00Z", "77", "5");
    assert!(read_other(&good).is_some());
    assert_eq!(read_other(b""), None);
    assert_eq!(read_other(b"not json"), None);
    assert_eq!(read_other(b"[1,2]"), None);
    let bad_time = presence_bytes("2026-11-30 09:00:00", "77", "5");
    assert_eq!(read_other(&bad_time), None);
    let schema_two = String::from_utf8(good.clone())
        .expect("utf-8")
        .replace("\"schema\":1", "\"schema\":2");
    assert_eq!(read_other(schema_two.as_bytes()), None);
    let repeated = String::from_utf8(good.clone())
        .expect("utf-8")
        .replace("\"pid\":77", "\"pid\":77,\"pid\":78");
    assert_eq!(read_other(repeated.as_bytes()), None);
    let missing_pid = String::from_utf8(good)
        .expect("utf-8")
        .replace("\"pid\":77,", "");
    assert_eq!(read_other(missing_pid.as_bytes()), None);
}

#[test]
fn a_file_of_1024_bytes_is_read_and_one_of_1025_is_not() {
    let mut at_cap = presence_bytes("2026-11-30T09:00:00Z", "77", "5");
    let pad = MAX_BYTES - at_cap.len();
    // Pad inside the app_version string, which the reader does not look at.
    let text = String::from_utf8(at_cap.clone()).expect("utf-8");
    let padded = text.replace(
        "\"app_version\":\"0.1.0\"",
        &format!("\"app_version\":\"0.1.0{}\"", " ".repeat(pad)),
    );
    at_cap = padded.into_bytes();
    assert_eq!(at_cap.len(), MAX_BYTES);
    assert!(read_other(&at_cap).is_some());
    at_cap.push(b' ');
    assert_eq!(at_cap.len(), MAX_BYTES + 1);
    assert_eq!(read_other(&at_cap), None);
}
