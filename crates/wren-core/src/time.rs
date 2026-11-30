// SPDX-License-Identifier: AGPL-3.0-or-later
//! Times of the status file and their display (design section 4.1 step 10 and section 16.2).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::clock::UtcTime;
use crate::ifaces::LocalTime;

const SECS_PER_DAY: i64 = 86_400;

/// Reads a time in the status file's form: `YYYY-MM-DDTHH:MM:SS`, then an optional fraction of
/// one to nine digits, then `Z` or `+00:00`. Any other text is not a time and gives `None`.
///
/// Leap seconds (second 60) are refused, because the agent writes times from a clock that never shows one.
pub fn parse_utc(text: &str) -> Option<UtcTime> {
    let b = text.as_bytes();
    let year = digits(b.get(0..4)?)?;
    let month = digits(b.get(5..7)?)?;
    let day = digits(b.get(8..10)?)?;
    let hour = digits(b.get(11..13)?)?;
    let minute = digits(b.get(14..16)?)?;
    let second = digits(b.get(17..19)?)?;
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators
        .iter()
        .any(|&(at, want)| b.get(at) != Some(&want))
    {
        return None;
    }
    let rest = b.get(19..)?;
    let (nanos, tail) = match rest.split_first() {
        Some((b'.', fraction)) => {
            let count = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
            if !(1..=9).contains(&count) {
                return None;
            }
            let (figures, tail) = fraction.split_at_checked(count)?;
            let scale = 10u32.checked_pow(9u32.checked_sub(u32::try_from(count).ok()?)?)?;
            (digits(figures)?.checked_mul(scale)?, tail)
        }
        _ => (0, rest),
    };
    if !matches!(tail, b"Z" | b"+00:00") {
        return None;
    }
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(i64::from(year), month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
    let secs = days
        .checked_mul(SECS_PER_DAY)?
        .checked_add(i64::from(hour).checked_mul(3600)?)?
        .checked_add(i64::from(minute).checked_mul(60)?)?
        .checked_add(i64::from(second))?;
    UtcTime::new(secs, nanos)
}

/// The first and last moments that show with a four-digit year: 0000-01-01 00:00:00 and
/// 9999-12-31 23:59:59, in seconds from the epoch.
const MIN_SHOWN_SECS: i64 = -62_167_219_200;
const MAX_SHOWN_SECS: i64 = 253_402_300_799;

/// Shows `time` in the local zone as `YYYY-MM-DD HH:MM`, 24-hour. When the local offset cannot
/// be worked out, or the local time would not fit in a four-digit year, shows it in UTC with
/// " UTC" after it. A time outside years 0000 to 9999 is shown as the nearest one inside.
pub fn show(time: UtcTime, local: &dyn LocalTime) -> String {
    let utc = time.unix_secs().clamp(MIN_SHOWN_SECS, MAX_SHOWN_SECS);
    let shifted = local
        .offset_secs(time.unix_secs())
        .map(|offset| time.unix_secs().saturating_add(i64::from(offset)))
        .filter(|secs| (MIN_SHOWN_SECS..=MAX_SHOWN_SECS).contains(secs));
    match shifted {
        Some(secs) => minute_text(secs),
        None => format!("{} UTC", minute_text(utc)),
    }
}

/// The time as the presence file writes it: `YYYY-MM-DDTHH:MM:SSZ`, in UTC, whole seconds (contract
/// section 5). `None` for a time outside years 0000 to 9999, which no time the tray makes can be.
pub fn utc_text(time: UtcTime) -> Option<String> {
    let secs = time.unix_secs();
    if !(MIN_SHOWN_SECS..=MAX_SHOWN_SECS).contains(&secs) {
        return None;
    }
    let days = secs.div_euclid(SECS_PER_DAY);
    let rest = secs.rem_euclid(SECS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    ))
}

/// `YYYY-MM-DD HH:MM` of a count of seconds since the epoch, with no zone applied.
fn minute_text(secs: i64) -> String {
    let days = secs.div_euclid(SECS_PER_DAY);
    let rest = secs.rem_euclid(SECS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = rest / 3600;
    let minute = (rest % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// The value of a run of ASCII digits, or `None` if a byte is not a digit or the run is empty.
fn digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    bytes.iter().try_fold(0u32, |acc, &b| {
        let digit = char::from(b).to_digit(10)?;
        acc.checked_mul(10)?.checked_add(digit)
    })
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the given date (proleptic Gregorian calendar).
///
/// The year is at most 9999 (four digits, read by `parse_utc`), so no step comes near the ends of
/// `i64`.
#[allow(clippy::arithmetic_side_effects)]
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day count from 1970-01-01, as (year, month, day).
///
/// `show` clamps the seconds to years 0000 to 9999 before this runs, so the day count is within a
/// few million and no step comes near the ends of `i64`.
#[allow(clippy::arithmetic_side_effects)]
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, u32::try_from(month).unwrap_or(1), day)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::ifaces::FixedOffset;

    fn parsed(text: &str) -> Option<i64> {
        parse_utc(text).map(UtcTime::unix_secs)
    }

    #[test]
    fn a_status_time_reads_to_its_epoch_seconds() {
        assert_eq!(parsed("2026-11-30T09:00:00Z"), Some(1_796_029_200));
        assert_eq!(parsed("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parsed("1969-12-31T23:59:59Z"), Some(-1));
        assert_eq!(parsed("2028-02-29T23:59:59Z"), Some(1_835_481_599));
    }

    #[test]
    fn plus_zero_is_as_good_as_z() {
        assert_eq!(
            parsed("2026-11-30T09:00:00+00:00"),
            parsed("2026-11-30T09:00:00Z")
        );
    }

    #[test]
    fn a_fraction_gives_nanoseconds_padded_to_nine_places() {
        let half = parse_utc("2026-11-30T09:00:00.5Z").expect("valid");
        assert_eq!(half.subsec_nanos(), 500_000_000);
        let full = parse_utc("2026-11-30T09:00:00.123456789Z").expect("valid");
        assert_eq!(full.subsec_nanos(), 123_456_789);
        let one = parse_utc("2026-11-30T09:00:00.000000001+00:00").expect("valid");
        assert_eq!(one.subsec_nanos(), 1);
    }

    #[test]
    fn bad_shapes_are_refused() {
        for text in [
            "",
            "2026-11-30T09:00:00",
            "2026-11-30T09:00:00+01:00",
            "2026-11-30T09:00:00-00:00",
            "2026-11-30T09:00:00z",
            "2026-11-30t09:00:00Z",
            "2026-11-30 09:00:00Z",
            "2026-11-30T09:00:00.Z",
            "2026-11-30T09:00:00.1234567890Z",
            "2026-11-30T09:00:00.1+00:00Z",
            "2026-11-30T09:00:00 Z",
            "2026-11-30T09:00:00Zx",
            "2026/11/30T09:00:00Z",
            "26-11-30T09:00:00Z",
            " 2026-11-30T09:00:00Z",
        ] {
            assert_eq!(parse_utc(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_ascii_digits_count() {
        assert_eq!(parse_utc("\u{FF12}026-11-30T09:00:00Z"), None);
        assert_eq!(parse_utc("2026-11-30T09:00:0\u{0661}Z"), None);
    }

    #[test]
    fn impossible_dates_and_times_are_refused() {
        for text in [
            "2025-02-29T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-00-10T00:00:00Z",
            "2026-11-31T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-11-00T00:00:00Z",
            "2026-11-30T24:00:00Z",
            "2026-11-30T09:60:00Z",
            "2026-11-30T09:00:60Z",
        ] {
            assert_eq!(parse_utc(text), None, "{text:?}");
        }
    }

    #[test]
    fn leap_days_are_accepted_when_the_year_has_one() {
        assert!(parse_utc("2028-02-29T12:00:00Z").is_some());
        assert!(parse_utc("2000-02-29T12:00:00Z").is_some());
        assert!(parse_utc("1900-02-29T12:00:00Z").is_none());
    }

    #[test]
    fn show_uses_the_local_offset() {
        let t = parse_utc("2026-11-30T09:00:00Z").expect("valid");
        assert_eq!(show(t, &FixedOffset(Some(3600))), "2026-11-30 10:00");
        assert_eq!(show(t, &FixedOffset(Some(-18_000))), "2026-11-30 04:00");
        assert_eq!(show(t, &FixedOffset(Some(0))), "2026-11-30 09:00");
    }

    #[test]
    fn show_carries_across_midnight_and_years() {
        let late = parse_utc("2026-11-30T23:30:00Z").expect("valid");
        assert_eq!(show(late, &FixedOffset(Some(3600))), "2026-12-01 00:30");
        let new_year = parse_utc("2026-12-31T23:30:00Z").expect("valid");
        assert_eq!(show(new_year, &FixedOffset(Some(3600))), "2027-01-01 00:30");
    }

    #[test]
    fn show_falls_back_to_utc_when_the_offset_is_unknown() {
        let t = parse_utc("2026-11-30T09:00:00Z").expect("valid");
        assert_eq!(show(t, &FixedOffset(None)), "2026-11-30 09:00 UTC");
    }

    #[test]
    fn show_of_a_time_before_the_epoch() {
        let t = parse_utc("1969-12-31T23:59:59Z").expect("valid");
        assert_eq!(show(t, &FixedOffset(Some(0))), "1969-12-31 23:59");
    }

    #[test]
    fn show_never_panics_on_extreme_times_or_offsets() {
        for secs in [i64::MAX, i64::MIN, i64::MAX - 1, i64::MIN + 1] {
            let t = UtcTime::new(secs, 0).expect("valid nanos");
            for offset in [Some(i32::MAX), Some(i32::MIN), Some(0), None] {
                let shown = show(t, &FixedOffset(offset));
                assert!(shown.len() >= 16, "{shown:?}");
            }
        }
    }

    #[test]
    fn show_keeps_the_year_in_four_digits() {
        // A local time that would fall outside years 0000 to 9999 is shown in UTC instead.
        let first = parse_utc("0000-01-01T00:00:00Z").expect("valid");
        assert_eq!(
            show(first, &FixedOffset(Some(-3600))),
            "0000-01-01 00:00 UTC"
        );
        let last = parse_utc("9999-12-31T23:30:00Z").expect("valid");
        assert_eq!(show(last, &FixedOffset(Some(3600))), "9999-12-31 23:30 UTC");
        assert_eq!(show(last, &FixedOffset(Some(-3600))), "9999-12-31 22:30");
        assert_eq!(show(first, &FixedOffset(Some(3600))), "0000-01-01 01:00");
    }

    #[test]
    fn show_clamps_a_time_that_has_no_four_digit_year() {
        let far = UtcTime::new(i64::MAX, 0).expect("valid nanos");
        assert_eq!(show(far, &FixedOffset(None)), "9999-12-31 23:59 UTC");
        let early = UtcTime::new(i64::MIN, 0).expect("valid nanos");
        assert_eq!(show(early, &FixedOffset(Some(0))), "0000-01-01 00:00 UTC");
    }

    #[test]
    fn no_shape_of_input_panics_the_reader() {
        let valid = "2026-11-30T09:00:00.123456789+00:00";
        for end in 0..=valid.len() {
            let _ = parse_utc(&valid[..end]);
        }
        for pos in 0..valid.len() {
            for glyph in ["\u{E9}", "\u{65E5}", "\u{1F600}", "\u{0}"] {
                let mut mutated = String::new();
                mutated.push_str(&valid[..pos]);
                mutated.push_str(glyph);
                mutated.push_str(&valid[pos + 1..]);
                assert_eq!(parse_utc(&mutated), None, "{mutated:?}");
            }
        }
        assert_eq!(parse_utc(&"9".repeat(10_000)), None);
        assert_eq!(parse_utc("9999-99-99T99:99:99Z"), None);
    }

    #[test]
    fn calendar_conversions_round_trip_over_a_long_range() {
        for days in -800_000..800_000 {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
            assert!(d >= 1 && d <= days_in_month(y, m));
        }
    }
}
