// SPDX-License-Identifier: AGPL-3.0-or-later
//! The explain link of the status file, checked before any system URL handler sees it
//! (design section 4.1 step 12 and section 10.4).

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::text::{EXPLAIN_URL_MAX, clean};

const SCHEME: &str = "https://";
/// The printable ASCII characters a link may hold besides letters and digits.
const EXTRA_CHARS: &str = "-._~:/?#!$&()*+,;=%";
const MAX_PORT_DIGITS: usize = 5;

/// Returns the link as cleaned text, or `None` when it fails the rule of design step 12.
///
/// The string is cleaned first (section 4.1), then checked as a whole. It must be at most
/// `EXPLAIN_URL_MAX` characters after cleaning; a longer one is refused, not cut, because a cut
/// link could still look valid. It may hold only ASCII letters, digits and the characters of
/// `EXTRA_CHARS`. A `%` must be followed by two hex digits. It starts with `https://`. The host
/// is letters, digits, dots and hyphens, in non-empty labels. An optional port is one to five
/// digits. After the host and port comes nothing, or `/`, `?` or `#`.
pub fn explain_link(raw: &str) -> Option<String> {
    let cleaned = clean(raw, usize::MAX);
    if cleaned.chars().count() > EXPLAIN_URL_MAX {
        return None;
    }
    if !cleaned.chars().all(allowed) || !percent_escapes_ok(&cleaned) {
        return None;
    }
    let rest = cleaned.strip_prefix(SCHEME)?;
    let host_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
        .unwrap_or(rest.len());
    let (host, after_host) = rest.split_at(host_end);
    if host.is_empty() || host.split('.').any(str::is_empty) {
        return None;
    }
    let after_port = match after_host.strip_prefix(':') {
        Some(port_and_rest) => {
            let port_end = port_and_rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(port_and_rest.len());
            if !(1..=MAX_PORT_DIGITS).contains(&port_end) {
                return None;
            }
            port_and_rest.get(port_end..)?
        }
        None => after_host,
    };
    if after_port.is_empty() || after_port.starts_with(['/', '?', '#']) {
        Some(cleaned)
    } else {
        None
    }
}

fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || EXTRA_CHARS.contains(c)
}

/// Every `%` is followed by two ASCII hex digits.
fn percent_escapes_ok(text: &str) -> bool {
    text.split('%').skip(1).all(|after| {
        let bytes = after.as_bytes();
        bytes.first().is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(1).is_some_and(u8::is_ascii_hexdigit)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> bool {
        explain_link(text).is_some()
    }

    #[test]
    fn a_plain_https_link_passes() {
        assert_eq!(
            explain_link("https://example.org/help"),
            Some("https://example.org/help".into())
        );
        assert!(ok("https://example.org"));
        assert!(ok("https://example.org/"));
        assert!(ok("https://example.org?x=1&y=2"));
        assert!(ok("https://example.org#part"));
        assert!(ok("https://example.org:8443/a/b?c=d#e"));
        assert!(ok("https://example.org:12345"));
        assert!(ok("https://a.b-c.example/%2F%41"));
    }

    #[test]
    fn a_punycode_label_passes() {
        assert!(ok("https://xn--bcher-kva.example/"));
    }

    #[test]
    fn surrounding_spaces_are_cleaned_away_before_the_check() {
        assert_eq!(
            explain_link("  https://example.org/x  "),
            Some("https://example.org/x".into())
        );
        assert_eq!(
            explain_link("\u{202E}https://example.org/x\u{202C}"),
            Some("https://example.org/x".into())
        );
    }

    #[test]
    fn a_space_inside_the_link_fails() {
        assert!(!ok("https://example.org/a b"));
        assert!(!ok("https://exa mple.org"));
        assert!(!ok("https://example.org/a\u{202E}b"));
    }

    #[test]
    fn the_scheme_must_be_https() {
        assert!(!ok("http://example.org"));
        assert!(!ok("HTTPS://example.org"));
        assert!(!ok("ftp://example.org"));
        assert!(!ok("example.org"));
        assert!(!ok(""));
    }

    #[test]
    fn a_user_part_fails() {
        assert!(!ok("https://user@example.org"));
        assert!(!ok("https://user:pass@example.org"));
    }

    #[test]
    fn a_host_must_be_present_and_well_formed() {
        assert!(!ok("https://"));
        assert!(!ok("https:///path"));
        assert!(!ok("https://.example.org"));
        assert!(!ok("https://example..org"));
        assert!(!ok("https://example.org."));
        assert!(!ok("https://bücher.example"));
        assert!(!ok("https://example_org.example"));
    }

    #[test]
    fn the_port_is_one_to_five_digits() {
        assert!(ok("https://example.org:1"));
        assert!(ok("https://example.org:65535"));
        assert!(!ok("https://example.org:123456"));
        assert!(!ok("https://example.org:"));
        assert!(!ok("https://example.org:abc"));
        assert!(!ok("https://example.org:80a"));
    }

    #[test]
    fn after_the_host_only_slash_query_or_fragment_may_follow() {
        assert!(!ok("https://example.org~"));
        assert!(!ok("https://example.org,x"));
        assert!(!ok("https://example.org:80~"));
    }

    #[test]
    fn a_link_of_512_characters_passes_and_513_fails() {
        let base = "https://h.example/";
        let at_limit = format!("{base}{}", "a".repeat(512 - base.len()));
        assert_eq!(at_limit.chars().count(), 512);
        assert!(ok(&at_limit));
        let over = format!("{at_limit}a");
        assert!(!ok(&over));
    }

    #[test]
    fn a_link_longer_than_the_limit_is_refused_not_cut() {
        let long = format!("https://h.example/{}", "a".repeat(600));
        assert_eq!(explain_link(&long), None);
    }

    #[test]
    fn each_forbidden_character_fails_in_the_host_and_in_the_path() {
        // A character at the very end would be trimmed as spaces, so each one sits in the middle.
        for c in [
            '\'', '"', '\\', '`', '<', '>', '^', '|', '{', '}', '[', ']', '@', ' ', '\t', '\u{7F}',
            '\u{00E9}',
        ] {
            assert!(!ok(&format!("https://h{c}example.org")), "host {c:?}");
            assert!(!ok(&format!("https://h.example/p{c}q")), "path {c:?}");
        }
    }

    #[test]
    fn every_allowed_punctuation_character_passes_in_the_path() {
        for c in "-._~:/?#!$&()*+,;=".chars() {
            assert!(ok(&format!("https://h.example/p{c}q")), "{c:?}");
        }
    }

    #[test]
    fn a_percent_needs_two_hex_digits_after_it() {
        assert!(ok("https://h.example/%2F"));
        assert!(ok("https://h.example/%2f%aB"));
        assert!(!ok("https://h.example/%"));
        assert!(!ok("https://h.example/%2"));
        assert!(!ok("https://h.example/%2G"));
        assert!(!ok("https://h.example/%G2"));
    }
}
