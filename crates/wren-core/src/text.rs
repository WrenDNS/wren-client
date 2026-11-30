// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cleaning of text taken from files for display (design sections 4.1 step 3, 10.3 and 10.4).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

/// The longest contact line, in scalar values (contract s4).
pub const CONTACT_LINE_MAX: usize = 120;
/// The longest cut-off reason, in scalar values (contract s4).
pub const REASON_MAX: usize = 200;
/// The longest entry text in a recording or admin list, in scalar values (contract s4).
pub const TEXT_MAX: usize = 200;
/// The longest list id, in scalar values (contract s4).
pub const ID_MAX: usize = 64;
/// The longest explain link, in scalar values (contract s4). Checked, not cut: see `explain_url`.
pub const EXPLAIN_URL_MAX: usize = 512;

/// True for a character that cleaning turns into a space: a control character, U+2028, U+2029
/// and a bidirectional control.
pub fn is_replaced(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00..=0x1F
            | 0x7F..=0x9F
            | 0x2028
            | 0x2029
            | 0x061C
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
    )
}

/// Cleans a string from a file: each character `is_replaced` becomes a space, each run of
/// spaces becomes one space, both ends are trimmed, and the result is cut to `max` scalar
/// values. No mark is added where a string was cut. The cut counts scalar values, so it never
/// splits a character.
///
/// The cut is made after the trim, as the design orders the steps, so a cut that lands on a
/// space keeps that space at the end.
pub fn clean(raw: &str, max: usize) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for c in raw.chars() {
        let c = if is_replaced(c) { ' ' } else { c };
        if c == ' ' {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out.chars().take(max).collect()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn every_control_character_becomes_a_space() {
        for code in (0x00..=0x1F).chain(0x7F..=0x9F) {
            let c = char::from_u32(code).expect("valid scalar");
            let raw = format!("a{c}b");
            assert_eq!(clean(&raw, 100), "a b", "U+{code:04X}");
        }
    }

    #[test]
    fn line_and_paragraph_separators_become_spaces() {
        assert_eq!(clean("a\u{2028}b", 100), "a b");
        assert_eq!(clean("a\u{2029}b", 100), "a b");
    }

    #[test]
    fn every_bidirectional_control_becomes_a_space() {
        let controls = [
            0x061C, 0x200E, 0x200F, 0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2066, 0x2067, 0x2068,
            0x2069,
        ];
        for code in controls {
            let c = char::from_u32(code).expect("valid scalar");
            assert_eq!(clean(&format!("a{c}b"), 100), "a b", "U+{code:04X}");
        }
    }

    #[test]
    fn right_to_left_text_keeps_its_letters_in_order() {
        // The override is removed, so the letters stay in the order they were written.
        assert_eq!(clean("\u{202E}abc\u{202C}", 100), "abc");
        assert_eq!(
            clean("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", 100),
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD}"
        );
    }

    #[test]
    fn other_characters_are_kept() {
        for c in [
            '\u{00A0}', '\u{200B}', '\u{FEFF}', '\u{200D}', '\u{00E9}', '\u{65E5}', '$', '<', '&',
        ] {
            assert_eq!(
                clean(&format!("a{c}b"), 100),
                format!("a{c}b"),
                "U+{:04X}",
                u32::from(c)
            );
        }
    }

    #[test]
    fn runs_of_spaces_become_one_and_the_ends_are_trimmed() {
        assert_eq!(clean("a \t\n  b", 100), "a b");
        assert_eq!(clean("   x   y   ", 100), "x y");
        assert_eq!(clean("\u{0001}\u{0002}x", 100), "x");
        assert_eq!(clean("   ", 100), "");
        assert_eq!(clean("", 100), "");
    }

    #[test]
    fn a_string_shorter_than_the_limit_is_unchanged() {
        assert_eq!(clean("Network cut off", REASON_MAX), "Network cut off");
    }

    #[test]
    fn the_cut_counts_scalar_values_not_bytes() {
        assert_eq!(clean("abcdef", 3), "abc");
        assert_eq!(
            clean(
                "\u{65E5}\u{672C}\u{8A9E}\u{30C6}\u{30AD}\u{30B9}\u{30C8}",
                4
            ),
            "\u{65E5}\u{672C}\u{8A9E}\u{30C6}"
        );
        assert_eq!(
            clean("\u{1F600}\u{1F600}\u{1F600}", 2),
            "\u{1F600}\u{1F600}"
        );
    }

    #[test]
    fn a_cut_adds_no_mark() {
        assert_eq!(clean("abcdef", 3), "abc");
        assert!(!clean(&"x".repeat(500), REASON_MAX).contains('\u{2026}'));
    }

    #[test]
    fn a_cut_can_leave_a_space_at_the_end() {
        // The cut follows the trim, so the space that the cut reaches stays.
        assert_eq!(clean("ab cd", 3), "ab ");
    }

    #[test]
    fn each_limit_is_the_one_the_contract_gives() {
        assert_eq!(CONTACT_LINE_MAX, 120);
        assert_eq!(REASON_MAX, 200);
        assert_eq!(TEXT_MAX, 200);
        assert_eq!(ID_MAX, 64);
        assert_eq!(EXPLAIN_URL_MAX, 512);
    }

    #[test]
    fn a_long_string_is_cut_at_each_limit_with_multibyte_characters_at_the_edge() {
        let wide = "\u{65E5}".repeat(600);
        for max in [CONTACT_LINE_MAX, REASON_MAX, ID_MAX, EXPLAIN_URL_MAX] {
            let cut = clean(&wide, max);
            assert_eq!(cut.chars().count(), max);
            assert!(cut.chars().all(|c| c == '\u{65E5}'));
        }
    }
}
