// SPDX-License-Identifier: AGPL-3.0-or-later
//! The log file's rules and line format (design sections 6 and 10.5). The file is written by the
//! native layer; what it may hold is decided here. A line is built only from the closed set of
//! [`Event`]s, so nothing from the status file, a name, a SID or a path can reach it.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::clock::UtcTime;
use crate::time::utc_text;

/// The most bytes the log file holds before it is rotated (design section 6: 256 KiB).
pub const LOG_MAX_BYTES: u64 = 256 * 1024;

/// The most bytes one line may hold. A line is built from fixed words and short codes, so this is a
/// check, not a limit a caller has to think about.
pub const LINE_MAX_BYTES: usize = 160;

/// The events the log holds (design section 10.5). Each carries a fixed word or a reason code that
/// the program defines; none carries text from a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The program started: its version and the system it runs on.
    Start {
        /// The program's version, as the build gives it (a short string of letters, digits, dots,
        /// dashes).
        version: &'static str,
        /// The system word: `windows`, `macos` or `linux`.
        system: &'static str,
    },
    /// The program stopped cleanly (a stop signal).
    Stop,
    /// The program stopped cleanly because the user's session ended (logout, restart or shut down).
    SessionEnd,
    /// The program stopped cleanly because of a quit request that carries no logout reason.
    QuitRequest,
    /// The notice part turned on for this session.
    NoticeOn,
    /// The notice part turned off (the status file said not found).
    NoticeOff,
    /// A status file read was untrusted; the reason code of design section 10.5, for example
    /// `status.owner`.
    Untrusted(&'static str),
    /// A presence write failed; its error code.
    PresenceFailed(&'static str),
    /// This tray yielded the notice to another app's fresh presence file in this session.
    Yielded,
    /// This tray took the writing over from another app's presence file.
    TookOver,
    /// This tray became the writer of the presence file.
    BecameWriter,
    /// This tray ceased to be the writer of the presence file.
    CeasedWriter,
    /// Another program holds the stop event's name; this program does not use it. The installer
    /// falls back to ending the process.
    StopNameNotOurs,
    /// The Windows sign-in toast was held, or its reason changed; the fixed reason code of
    /// `HoldReason` (design 2.4, 10.5).
    NotifyHeld(&'static str),
    /// The show call of the Windows sign-in toast failed; the `HRESULT` of the call. The log
    /// writes it as eight hexadecimal digits (design 10.5).
    NotifyShowFailed(u32),
    /// The sign-in notification's tries ran out for this run: a cap was reached and no
    /// notification is confirmed until the next run (design 4.4).
    NotifyGaveUp,
    /// A panic: the source file's name and the line, never the panic's message (design 10.2, 10.5).
    Panic {
        /// The source file's own name, without its folders (see [`panic_site`]).
        file: &'static str,
        /// The line in that file.
        line: u32,
    },
}

/// The most bytes a code or a word of an event may hold.
const WORD_MAX_BYTES: usize = 40;

/// Whether `word` is a plain code: 1 to `WORD_MAX_BYTES` of ASCII letters, digits, dots, dashes and
/// underscores. No space, control character, separator or non-ASCII byte, so a word can never end
/// the line, forge another, or carry a path.
fn plain_word(word: &str) -> bool {
    (1..=WORD_MAX_BYTES).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Event {
    /// Whether every code or word the event carries is a plain code. The set of events is closed,
    /// but a code is a `&'static str` that a caller names, so the rule is checked and not assumed.
    fn words_are_plain(self) -> bool {
        match self {
            Self::Start { version, system } => plain_word(version) && plain_word(system),
            Self::Untrusted(code) | Self::PresenceFailed(code) | Self::NotifyHeld(code) => {
                plain_word(code)
            }
            Self::Panic { file, .. } => plain_word(file),
            _ => true,
        }
    }

    /// The words of the event after the time, one line's worth, with no line feed.
    fn words(self) -> String {
        match self {
            Self::Start { version, system } => format!("start version={version} system={system}"),
            Self::Stop => "stop".to_owned(),
            Self::SessionEnd => "session end".to_owned(),
            Self::QuitRequest => "quit request".to_owned(),
            Self::NoticeOn => "notice on".to_owned(),
            Self::NoticeOff => "notice off".to_owned(),
            Self::Untrusted(code) => format!("status untrusted reason={code}"),
            Self::PresenceFailed(code) => format!("presence write failed reason={code}"),
            Self::Yielded => "yield".to_owned(),
            Self::TookOver => "take over".to_owned(),
            Self::BecameWriter => "writer on".to_owned(),
            Self::CeasedWriter => "writer off".to_owned(),
            Self::StopNameNotOurs => "stop name not ours".to_owned(),
            Self::NotifyHeld(code) => format!("notify held reason={code}"),
            Self::NotifyShowFailed(hr) => format!("notify show failed hr={hr:08x}"),
            Self::NotifyGaveUp => "notify gave up".to_owned(),
            Self::Panic { file, line } => format!("panic file={file} line={line}"),
        }
    }
}

/// The event for a panic at `path` and `line`, as the panic's location gives them (design 10.2).
/// Only the last part of the path is kept, cut from the front to fit a word, so no folder of the
/// build computer reaches the log. A name that is still not a plain word gives no line.
pub fn panic_site(path: &'static str, line: u32) -> Event {
    let name = path.rsplit(['/', '\\']).next().unwrap_or("");
    let name = name
        .get(name.len().saturating_sub(WORD_MAX_BYTES)..)
        .unwrap_or("");
    Event::Panic { file: name, line }
}

/// Whether a log may be written at all (design section 6 and 10.5): never by uid 0, and never by an
/// elevated Windows process. `elevated` is false on the systems where the question does not arise.
pub fn may_log(euid: u32, elevated: bool) -> bool {
    euid != 0 && !elevated
}

/// One log line for `event` at `time`: the UTC time as the presence file writes it, one space, the
/// event words, one line feed. `None` when the time cannot be written, or the line would be longer
/// than `LINE_MAX_BYTES` (which never happens for the closed set of events, and is checked anyway).
pub fn line(time: UtcTime, event: Event) -> Option<String> {
    if !event.words_are_plain() {
        return None;
    }
    let stamp = utc_text(time)?;
    let text = format!("{stamp} {}\n", event.words());
    (text.len() <= LINE_MAX_BYTES).then_some(text)
}

/// Whether appending `next` bytes to a log of `len` bytes needs a rotation first: the file would
/// pass `LOG_MAX_BYTES`. A rotation renames the file to the one older copy, then starts a new file.
pub fn rotate_before(len: u64, next: u64) -> bool {
    len.saturating_add(next) > LOG_MAX_BYTES
}

/// The name of the one older copy of the log (design section 6).
pub const OLD_COPY_NAME: &str = "wren.log.1";

/// The log's name in its folder (design section 6).
pub const LOG_NAME: &str = "wren.log";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_the_utc_stamp_then_the_fixed_words() {
        let time = UtcTime::new(1_800_000_000, 0).unwrap_or(UtcTime::EPOCH);
        let text = line(
            time,
            Event::Start {
                version: "0.0.0",
                system: "linux",
            },
        );
        assert_eq!(
            text.as_deref(),
            Some("2027-01-15T08:00:00Z start version=0.0.0 system=linux\n")
        );
    }

    #[test]
    fn a_session_end_and_a_quit_request_are_logged_with_their_own_words() {
        let time = UtcTime::new(1_800_000_000, 0).unwrap_or(UtcTime::EPOCH);
        assert_eq!(
            line(time, Event::SessionEnd).as_deref(),
            Some("2027-01-15T08:00:00Z session end\n")
        );
        assert_eq!(
            line(time, Event::QuitRequest).as_deref(),
            Some("2027-01-15T08:00:00Z quit request\n")
        );
    }

    #[test]
    fn every_event_has_one_line_within_the_line_cap() {
        let time = UtcTime::EPOCH;
        let events = [
            Event::Start {
                version: "0.0.0-dev.1",
                system: "windows",
            },
            Event::Stop,
            Event::SessionEnd,
            Event::QuitRequest,
            Event::NoticeOn,
            Event::NoticeOff,
            Event::Untrusted("status.owner"),
            Event::PresenceFailed("presence-rename"),
            Event::Yielded,
            Event::TookOver,
            Event::BecameWriter,
            Event::CeasedWriter,
            Event::StopNameNotOurs,
            Event::NotifyHeld("setting-unknown"),
            Event::NotifyShowFailed(u32::MAX),
            Event::NotifyGaveUp,
            Event::Panic {
                file: "driver.rs",
                line: u32::MAX,
            },
        ];
        for event in events {
            let text = line(time, event).unwrap_or_default();
            assert!(text.ends_with('\n'), "{event:?}");
            assert_eq!(text.matches('\n').count(), 1, "{event:?}");
            assert!(text.len() <= LINE_MAX_BYTES, "{event:?}");
        }
    }

    #[test]
    fn the_toast_events_have_fixed_words_and_a_show_failure_is_eight_hex_digits() {
        let time = UtcTime::new(1_800_000_000, 0).unwrap_or(UtcTime::EPOCH);
        assert_eq!(
            line(time, Event::NotifyHeld("switched-off")).as_deref(),
            Some("2027-01-15T08:00:00Z notify held reason=switched-off\n")
        );
        assert_eq!(
            line(time, Event::NotifyShowFailed(0x8000_4005)).as_deref(),
            Some("2027-01-15T08:00:00Z notify show failed hr=80004005\n")
        );
        assert_eq!(
            line(time, Event::NotifyShowFailed(0x5)).as_deref(),
            Some("2027-01-15T08:00:00Z notify show failed hr=00000005\n")
        );
        assert_eq!(
            line(time, Event::NotifyGaveUp).as_deref(),
            Some("2027-01-15T08:00:00Z notify gave up\n")
        );
        assert_eq!(line(time, Event::NotifyHeld("a b")), None);
    }

    #[test]
    fn a_word_that_is_not_a_plain_code_gives_no_line() {
        let time = UtcTime::EPOCH;
        let bad = [
            "status.owner\nforged line",
            "a b",
            "x\u{1b}[31m",
            "tab\there",
            "nul\0",
            "caf\u{e9}",
            "",
            "C:\\Users\\name",
            "/home/name",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ];
        for code in bad {
            assert_eq!(line(time, Event::Untrusted(code)), None, "{code:?}");
            assert_eq!(line(time, Event::PresenceFailed(code)), None, "{code:?}");
            let start = Event::Start {
                version: code,
                system: "linux",
            };
            assert_eq!(line(time, start), None, "{code:?}");
            let start = Event::Start {
                version: "0.0.0",
                system: code,
            };
            assert_eq!(line(time, start), None, "{code:?}");
        }
        for code in ["status.owner", "presence-rename", "0.0.0-dev.1", "a_b"] {
            assert!(line(time, Event::Untrusted(code)).is_some(), "{code:?}");
        }
    }

    #[test]
    fn a_panic_is_logged_by_the_file_name_and_line_only() {
        let time = UtcTime::EPOCH;
        let event = panic_site("crates/wren-core/src/status.rs", 412);
        assert_eq!(
            line(time, event).as_deref(),
            Some("1970-01-01T00:00:00Z panic file=status.rs line=412\n")
        );
        // A path of the build computer, with either separator, never reaches the line.
        for path in [
            "C:\\Users\\name\\work\\src\\a.rs",
            "/home/name/work/src/a.rs",
        ] {
            let text = line(time, panic_site(path, 7)).unwrap_or_default();
            assert!(text.contains("file=a.rs line=7"), "{text}");
            assert!(!text.contains("name"), "{text}");
        }
        // A name too long for a word is cut from the front; a name that is not plain gives no line.
        let long = "x".repeat(60) + ".rs";
        let text = line(time, panic_site(Box::leak(long.into_boxed_str()), 1)).unwrap_or_default();
        assert!(
            text.ends_with(".rs line=1\n") && text.len() <= LINE_MAX_BYTES,
            "{text}"
        );
        assert_eq!(line(time, panic_site("sp ace.rs", 1)), None);
        assert_eq!(line(time, panic_site("", 1)), None);
    }

    #[test]
    fn a_time_outside_the_writable_years_gives_no_line() {
        let far = UtcTime::new(i64::MAX / 2, 0).unwrap_or(UtcTime::EPOCH);
        assert_eq!(line(far, Event::Stop), None);
    }

    #[test]
    fn the_log_is_never_written_by_root_or_an_elevated_process() {
        assert!(may_log(1000, false));
        assert!(!may_log(0, false));
        assert!(!may_log(1000, true));
        assert!(!may_log(0, true));
    }

    #[test]
    fn a_rotation_comes_before_the_write_that_would_pass_the_cap() {
        assert!(!rotate_before(0, 100));
        assert!(!rotate_before(LOG_MAX_BYTES - 100, 100));
        assert!(rotate_before(LOG_MAX_BYTES - 99, 100));
        assert!(rotate_before(u64::MAX, 1));
    }

    #[test]
    fn the_names_are_the_design_names() {
        assert_eq!(LOG_NAME, "wren.log");
        assert_eq!(OLD_COPY_NAME, "wren.log.1");
        assert_eq!(LOG_MAX_BYTES, 262_144);
    }
}
