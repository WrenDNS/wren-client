// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's own decisions and words (design sections 2.2, 2.3, 2.4, 2.6, 10.1 and 10.4): the
//! tooltip and the balloon, the menu's choice for a row, the one check before a link is handed to
//! the system, the escaping of a menu label, and the icon state the system reports after an add.
//!
//! Nothing here touches the system. The Windows layer maps these values to its calls.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::time::Duration;

use crate::explain_url::explain_link;
use crate::ifaces::IconState;
use crate::panel::Row;
use crate::texts::text;

/// Windows: the tooltip holds at most this many characters (design 10.4).
pub const TOOLTIP_MAX_CHARS: usize = 127;
/// Windows: the balloon title holds at most this many characters (design 10.4).
pub const BALLOON_TITLE_MAX_CHARS: usize = 63;
/// Windows: the balloon text holds at most this many characters (design 10.4).
pub const BALLOON_TEXT_MAX_CHARS: usize = 255;

/// The tooltip and the accessible name of the icon: the fixed sentence (design 2.2, 2.6).
pub fn tooltip() -> String {
    text("notice.monitored-1").unwrap_or_default().to_owned()
}

/// The sign-in notification's title and body (design 2.4), as the tray shows them.
pub fn balloon() -> (String, String) {
    (
        text("notice.signin-title").unwrap_or_default().to_owned(),
        text("notice.signin-body").unwrap_or_default().to_owned(),
    )
}

/// What choosing a menu row does (design 2.3). Rows that are text do nothing. The explain link
/// opens its address, and only when [`open_argument`] accepts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Nothing happens.
    Nothing,
    /// The checked address is handed to the system's URL handler (design 10.1).
    Open(String),
}

/// The choice for row `index` of the panel. An index past the rows is nothing.
pub fn choose(rows: &[Row], index: usize) -> Choice {
    match rows.get(index) {
        Some(Row::Link { url, .. }) => open_argument(url).map_or(Choice::Nothing, Choice::Open),
        _ => Choice::Nothing,
    }
}

/// The address that may be handed to the system's URL handler, or `None` (design 4.1 step 12,
/// 10.4). It must be an `https` address that passes the whole-string check, and the check must
/// change nothing: a string that needed cleaning is refused, never repaired. So no space, quote or
/// shell-significant character can reach a browser's command line.
pub fn open_argument(url: &str) -> Option<String> {
    let checked = explain_link(url)?;
    (checked == url && url.starts_with("https://")).then(|| url.to_owned())
}

/// A menu label for the Windows menu: each `&` is doubled, because a single `&` marks the next
/// letter as an access key (design 10.4). Other characters are unchanged.
pub fn windows_menu_text(label: &str) -> String {
    label.replace('&', "&&")
}

/// The icon state after the system's answer to an add (design 4.2): an icon that could not be
/// added is `hidden`, and one that was added is `unknown`, because Windows does not say whether
/// it is in the overflow area (contract section 8 rule 3).
pub fn icon_state_after_add(added: bool) -> IconState {
    if added {
        IconState::Unknown
    } else {
        IconState::Hidden
    }
}

/// What the tray does with its icon when the taskbar says it was made again (design 3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarStep {
    /// No icon is wanted: nothing is done.
    Nothing,
    /// The taskbar still has the icon: it is left as it is.
    Keep,
    /// The taskbar has lost the icon: it is added again.
    Add,
}

/// The step for the taskbar's re-creation message. `wanted` says an icon is wanted, and
/// `still_there` that the taskbar still accepted a change of the icon. After a real restart of the
/// taskbar the icon is gone and is added again. The message can also come with no restart (any
/// program of the same user can send it); the icon is then kept, not taken down and added again,
/// so such a sender cannot make the notice blink.
pub fn after_taskbar_created(wanted: bool, still_there: bool) -> TaskbarStep {
    match (wanted, still_there) {
        (false, _) => TaskbarStep::Nothing,
        (true, true) => TaskbarStep::Keep,
        (true, false) => TaskbarStep::Add,
    }
}

/// How often the tray asks the taskbar whether it still has the icon.
pub const ICON_CHECK_EVERY: Duration = Duration::from_secs(10);

/// Whether it is time to ask the taskbar again whether it still has the icon. `since_last` is the
/// time since the last check or add, `None` when there was none. The driver says at every step
/// that the icon is wanted; with this the taskbar is asked at most once per [`ICON_CHECK_EVERY`].
/// An icon that another program of the same user took down, or that a restart of the taskbar lost
/// without its message reaching the tray, is so added again within one poll.
pub fn icon_check_due(since_last: Option<Duration>) -> bool {
    since_last.is_none_or(|passed| passed >= ICON_CHECK_EVERY)
}

/// Whether the tray shuts senders of a lower integrity level out of the two window messages that
/// the notification area opens to them: the icon's callback message and the taskbar's re-creation
/// message (design 10.6). Through the first, a sandboxed program of the same user could say a
/// balloon was shown that was not, and so put `notified_at` into the presence file; through the
/// second, it could make the icon blink. The taskbar is never below a tray that is not elevated,
/// so nothing it sends is lost. An elevated tray (design 2.5) leaves both open, because the taskbar
/// may then be the lower one, and its messages are the icon's clicks and the balloon's answer.
pub fn shuts_out_lower_senders(elevated: bool) -> bool {
    !elevated
}

/// Whether a callback of the notification area is for this tray's icon: under version 4 the icon's
/// id is the high word of the second parameter (design 3.4). A callback for another id is dropped.
pub fn callback_is_for(icon_id: u32, high_word: u32) -> bool {
    icon_id == high_word
}

/// The first `max` characters of `text`, by Unicode scalar values, never cut inside one. A value
/// of `max` or more characters is cut; nothing is added where it was cut.
pub fn first_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Row;

    fn link(url: &str) -> Row {
        Row::Link {
            label: "Read more about this monitoring".to_owned(),
            url: url.to_owned(),
        }
    }

    #[test]
    fn the_tooltip_and_balloon_texts_fit_the_windows_limits() {
        assert_eq!(
            tooltip(),
            "This computer is monitored by WrenXDR for your household's security."
        );
        assert!(tooltip().chars().count() <= TOOLTIP_MAX_CHARS);
        let (title, body) = balloon();
        assert_eq!(title, "Wren");
        assert!(title.chars().count() <= BALLOON_TITLE_MAX_CHARS);
        assert!(body.chars().count() <= BALLOON_TEXT_MAX_CHARS);
        assert!(body.contains("Open Wren to see what is recorded."));
    }

    #[test]
    fn an_https_link_that_passes_the_check_as_it_is_is_the_argument() {
        assert_eq!(
            open_argument("https://xdr.example.test/monitoring?x=1#top").as_deref(),
            Some("https://xdr.example.test/monitoring?x=1#top")
        );
        assert_eq!(
            open_argument("https://xdr.example.test:8443/").as_deref(),
            Some("https://xdr.example.test:8443/")
        );
    }

    #[test]
    fn a_link_that_is_not_https_or_needs_cleaning_or_has_a_forbidden_character_is_refused() {
        for bad in [
            "http://xdr.example.test/",
            "HTTPS://xdr.example.test/",
            "https://user@xdr.example.test/",
            "https://xdr.example.test/a b",
            "https://xdr.example.test/\"x\"",
            "https://xdr.example.test/a'b",
            "https://xdr.example.test/a<b",
            "https://xdr.example.test/a^b",
            "https://xdr.example.test/a{b}",
            "https://xdr.example.test/a[b]",
            "https://xdr.example.test/a|b",
            "https://xdr.example.test/a\\b",
            "https://xdr.example.test/a`b",
            "https://xdr.example.test/a%zz",
            "https://xdr.example.test:123456/",
            "https:///nohost",
            "",
            " https://xdr.example.test/",
            "https://xdr.example.test/\u{202e}",
        ] {
            assert_eq!(
                open_argument(bad),
                None,
                "{bad:?} must not reach the system"
            );
        }
    }

    #[test]
    fn choosing_the_link_row_gives_the_open_and_the_text_rows_give_nothing() {
        let rows = vec![
            Row::Text("This computer is monitored by WrenXDR.".to_owned()),
            link("https://xdr.example.test/x"),
            Row::Text("Wren 0.0.0".to_owned()),
        ];
        assert_eq!(choose(&rows, 0), Choice::Nothing);
        assert_eq!(
            choose(&rows, 1),
            Choice::Open("https://xdr.example.test/x".to_owned())
        );
        assert_eq!(choose(&rows, 2), Choice::Nothing);
        assert_eq!(choose(&rows, 3), Choice::Nothing, "past the rows: nothing");
    }

    #[test]
    fn a_link_row_whose_address_fails_the_open_check_gives_nothing() {
        let rows = vec![link("http://xdr.example.test/")];
        assert_eq!(choose(&rows, 0), Choice::Nothing);
    }

    #[test]
    fn an_ampersand_in_a_menu_label_is_doubled_and_nothing_else_changes() {
        assert_eq!(windows_menu_text("A & B && C"), "A && B &&&& C");
        assert_eq!(windows_menu_text("plain"), "plain");
    }

    #[test]
    fn the_icon_is_unknown_when_added_and_hidden_when_not() {
        assert_eq!(icon_state_after_add(true), IconState::Unknown);
        assert_eq!(icon_state_after_add(false), IconState::Hidden);
    }

    #[test]
    fn a_taskbar_message_adds_the_icon_again_only_when_the_taskbar_lost_it() {
        assert_eq!(after_taskbar_created(true, false), TaskbarStep::Add);
        assert_eq!(
            after_taskbar_created(true, true),
            TaskbarStep::Keep,
            "a message with no restart does not take the icon down"
        );
        assert_eq!(after_taskbar_created(false, false), TaskbarStep::Nothing);
        assert_eq!(after_taskbar_created(false, true), TaskbarStep::Nothing);
    }

    #[test]
    fn the_taskbar_is_asked_about_the_icon_at_most_once_in_ten_seconds() {
        assert!(icon_check_due(None), "never asked: ask now");
        assert!(!icon_check_due(Some(Duration::ZERO)));
        assert!(!icon_check_due(Some(Duration::from_millis(9_999))));
        assert!(icon_check_due(Some(Duration::from_secs(10))));
        assert!(icon_check_due(Some(Duration::from_secs(3_600))));
    }

    #[test]
    fn only_a_tray_that_is_not_elevated_shuts_out_lower_senders() {
        assert!(shuts_out_lower_senders(false));
        assert!(
            !shuts_out_lower_senders(true),
            "the taskbar may be below an elevated tray, and must still reach it"
        );
    }

    #[test]
    fn a_callback_counts_only_with_the_icons_own_id() {
        assert!(callback_is_for(1, 1));
        assert!(!callback_is_for(1, 0));
        assert!(!callback_is_for(1, 2));
        assert!(!callback_is_for(1, 0xffff));
    }

    #[test]
    fn first_chars_cuts_by_scalar_values_and_never_inside_one() {
        assert_eq!(first_chars("héllo", 2), "hé");
        assert_eq!(first_chars("abc", 10), "abc");
        assert_eq!(first_chars("", 3), "");
        let wide = "漢".repeat(5);
        assert_eq!(first_chars(&wide, 3).chars().count(), 3);
    }
}
