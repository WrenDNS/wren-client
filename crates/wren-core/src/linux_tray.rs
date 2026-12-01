// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Linux tray's decisions and words (design sections 2.2, 2.3, 2.4, 3.4 and 10.4): the icon's
//! state from the tray host, the menu's items from the panel rows, the escaping for the two D-Bus
//! consumers (the menu labels and the notification body), the icon pixmap in the byte order the
//! host reads, and the sign-in notification's text.
//!
//! Nothing here touches the bus. The native layer in `wren-sys-linux` maps these values to its
//! messages.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use crate::art::{self, Style};
use crate::ifaces::IconState;
use crate::panel::{Row, entry_line, fixed};
use crate::status::Status;
use crate::texts::text;
use crate::tray::open_argument;

/// The icon sizes the item offers as pixmaps, in pixels. A host picks the size it wants.
pub const PIXMAP_SIDES: [u32; 2] = [22, 32];

/// The icon's state for the item (design 4.2, `shown` and `hidden` on Linux). `shown` needs the
/// watcher to be on the bus and a tray host to be registered with it; anything else is `hidden`.
pub fn icon_state_for_host(watcher_has_owner: bool, host_registered: bool) -> IconState {
    if watcher_has_owner && host_registered {
        IconState::Shown
    } else {
        IconState::Hidden
    }
}

/// A DBusMenu label: each `_` is doubled, because a single `_` marks the next letter as an access
/// key (design 10.4). Other characters are unchanged.
pub fn dbusmenu_label(words: &str) -> String {
    words.replace('_', "__")
}

/// Text for a notification body, which a notification service may read as markup: `&`, `<` and `>`
/// are written as entities, with `&` first so that no entity is escaped twice (design 10.4).
pub fn markup(words: &str) -> String {
    words
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One item of the menu (design 2.3). The ids are the row's place plus one: DBusMenu's root is 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// The DBusMenu id of the row.
    pub id: i32,
    /// The label, escaped for DBusMenu.
    pub label: String,
    /// Whether the row is the explain link. Choosing it opens its address (`tray::choose`).
    pub link: bool,
}

/// The menu items for the rows of the panel, in order.
pub fn menu_items(rows: &[Row]) -> Vec<MenuItem> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let id = i32::try_from(index.saturating_add(1)).unwrap_or(i32::MAX);
            let (words, link) = match row {
                Row::Text(words) => (words.as_str(), false),
                Row::Link { label, .. } => (label.as_str(), true),
            };
            MenuItem {
                id,
                label: dbusmenu_label(words),
                link,
            }
        })
        .collect()
}

/// The index of the row for a DBusMenu id, or `None` for the root and for an id past the rows.
pub fn row_index(id: i32) -> Option<usize> {
    usize::try_from(id.checked_sub(1)?).ok()
}

/// An icon picture in the form the item's `IconPixmap` property takes: width, height, and the
/// pixels as ARGB32 in network byte order, row by row (the StatusNotifierItem specification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixmap {
    /// The width in pixels.
    pub width: i32,
    /// The height in pixels.
    pub height: i32,
    /// `width * height * 4` bytes, each pixel as alpha, red, green, blue.
    pub argb: Vec<u8>,
}

/// The placeholder picture at `side` pixels in ARGB network order, or `None` for a size the art
/// does not draw.
pub fn pixmap(side: u32) -> Option<Pixmap> {
    let rgba = art::mark(side, Style::Colour)?;
    let argb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[red, green, blue, alpha]| [alpha, red, green, blue])
        .collect();
    let size = i32::try_from(side).ok()?;
    Some(Pixmap {
        width: size,
        height: size,
        argb,
    })
}

/// The pixmaps the item offers, one per size in [`PIXMAP_SIDES`].
pub fn pixmaps() -> Vec<Pixmap> {
    PIXMAP_SIDES
        .iter()
        .filter_map(|side| pixmap(*side))
        .collect()
}

/// The sign-in notification of Linux (design 2.4): its summary, its body and the one action it
/// offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Balloon {
    /// The title, "Wren".
    pub summary: String,
    /// The body, escaped for markup.
    pub body: String,
    /// The checked address of the action "Read more about this monitoring", when one applies.
    pub link: Option<String>,
}

/// The sign-in notification's words (design 2.4). With a tray host the body is the sign-in text
/// alone. With no tray host the body also holds the contact line and the "What is recorded" rows
/// of the last good read, and the link action is offered when its address is valid.
pub fn balloon(last_good: Option<&Status>, has_tray_host: bool) -> Balloon {
    let summary = text("notice.signin-title").unwrap_or_default().to_owned();
    let mut lines = vec![text("notice.signin-body").unwrap_or_default().to_owned()];
    let mut link = None;
    if let Some(status) = last_good.filter(|_| !has_tray_host) {
        lines.extend(status.contact_line.clone());
        lines.push(fixed("notice.recorded-heading"));
        if status.recording.is_empty() {
            lines.push(fixed("notice.list-empty"));
        } else {
            lines.extend(status.recording.iter().map(|e| entry_line(e, "recording.")));
        }
        link = status.explain_url.as_deref().and_then(open_argument);
    }
    Balloon {
        summary,
        body: markup(&lines.join("\n")),
        link,
    }
}

/// The words of the action that opens the explain link (design 2.4).
pub fn action_label() -> String {
    fixed("notice.explain-link")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::UtcTime;
    use crate::ifaces::FixedOffset;
    use crate::panel::panel;
    use crate::status::{Entry, Liveness, PanelMode, State, WhenHidden};

    fn status(contact: Option<&str>, recording: Vec<Entry>, url: Option<&str>) -> Status {
        Status {
            liveness: Liveness::Fresh,
            panel: PanelMode::Live,
            when_hidden: WhenHidden::NotifyAndReport,
            contact_line: contact.map(str::to_owned),
            explain_url: url.map(str::to_owned),
            recording,
            admin_can: Vec::new(),
            last_contact: None::<UtcTime>,
            cut_off: None,
        }
    }

    fn entry(id: &str, words: &str, state: Option<State>) -> Entry {
        Entry {
            id: id.to_owned(),
            text: words.to_owned(),
            state,
        }
    }

    #[test]
    fn the_icon_is_shown_only_with_a_watcher_and_a_host() {
        assert_eq!(icon_state_for_host(true, true), IconState::Shown);
        assert_eq!(icon_state_for_host(true, false), IconState::Hidden);
        assert_eq!(icon_state_for_host(false, true), IconState::Hidden);
        assert_eq!(icon_state_for_host(false, false), IconState::Hidden);
    }

    #[test]
    fn an_underscore_in_a_menu_label_is_doubled_and_nothing_else_changes() {
        assert_eq!(dbusmenu_label("a_b__c & d"), "a__b____c & d");
        assert_eq!(dbusmenu_label("plain"), "plain");
    }

    #[test]
    fn markup_escapes_the_three_characters_once_each() {
        assert_eq!(markup("a & <b> &amp;"), "a &amp; &lt;b&gt; &amp;amp;");
        assert_eq!(markup("\"quotes\" 'stay'"), "\"quotes\" 'stay'");
    }

    #[test]
    fn menu_items_follow_the_rows_with_ids_from_one_and_mark_the_link() {
        let rows = vec![
            Row::Text("First_row".to_owned()),
            Row::Link {
                label: "Read more about this monitoring".to_owned(),
                url: "https://xdr.example.test/".to_owned(),
            },
        ];
        let items = menu_items(&rows);
        assert_eq!(items.len(), 2);
        assert_eq!(items.first().map(|i| i.id), Some(1));
        assert_eq!(items.get(1).map(|i| i.id), Some(2));
        assert_eq!(items.first().map(|i| i.label.as_str()), Some("First__row"));
        assert_eq!(items.first().map(|i| i.link), Some(false));
        assert_eq!(items.get(1).map(|i| i.link), Some(true));
    }

    #[test]
    fn a_menu_id_maps_back_to_its_row_and_the_root_is_no_row() {
        assert_eq!(row_index(1), Some(0));
        assert_eq!(row_index(3), Some(2));
        assert_eq!(row_index(0), None, "the root");
        assert_eq!(row_index(-4), None);
    }

    #[test]
    fn the_pixmap_is_argb_in_network_order_with_the_art_shape() {
        let picture = pixmap(32).unwrap_or(Pixmap {
            width: 0,
            height: 0,
            argb: Vec::new(),
        });
        assert_eq!((picture.width, picture.height), (32, 32));
        assert_eq!(picture.argb.len(), 32 * 32 * 4);
        // The top left corner is clear: alpha first, so byte 0 of the first pixel is 0.
        assert_eq!(picture.argb.first(), Some(&0));
        // The body is solid teal at (14, 16): alpha 255, then red, green, blue of the colour.
        let index = (16 * 32 + 14) * 4;
        assert_eq!(
            picture.argb.get(index..index + 4),
            Some(&[255, 0x1b, 0x5e, 0x7a][..])
        );
        assert!(pixmap(0).is_none());
        assert_eq!(pixmaps().len(), PIXMAP_SIDES.len());
    }

    #[test]
    fn the_sign_in_text_alone_when_a_tray_host_shows_the_icon() {
        let good = status(
            Some("Ask the house admin"),
            Vec::new(),
            Some("https://xdr.example.test/"),
        );
        let words = balloon(Some(&good), true);
        assert_eq!(words.summary, "Wren");
        assert_eq!(
            words.body,
            "This computer is monitored by WrenXDR. Open Wren to see what is recorded."
        );
        assert_eq!(words.link, None, "no action with a host");
        assert!(!action_label().is_empty());
    }

    #[test]
    fn with_no_host_the_body_holds_the_contact_line_and_the_recorded_rows_escaped() {
        let good = status(
            Some("Call <Dad> & ask"),
            vec![entry("process", "Programs run", Some(State::Running))],
            Some("https://xdr.example.test/monitoring"),
        );
        let words = balloon(Some(&good), false);
        assert!(
            words.body.contains("\nCall &lt;Dad&gt; &amp; ask\n"),
            "{}",
            words.body
        );
        assert!(words.body.contains("What is recorded on this computer:"));
        // A known id takes the tray's own sentence, with the state word in brackets (design 4.1 rule).
        assert!(
            words
                .body
                .ends_with("Programs that are started, with their command line (working)"),
            "{}",
            words.body
        );
        assert_eq!(
            words.link.as_deref(),
            Some("https://xdr.example.test/monitoring")
        );
    }

    #[test]
    fn with_no_host_and_no_good_read_the_sign_in_text_alone_and_no_action() {
        let words = balloon(None, false);
        assert_eq!(
            words.body,
            "This computer is monitored by WrenXDR. Open Wren to see what is recorded."
        );
        assert_eq!(words.link, None);
    }

    #[test]
    fn a_link_that_fails_the_open_check_is_not_offered_with_no_host() {
        let good = status(None, Vec::new(), None);
        assert_eq!(balloon(Some(&good), false).link, None);
        let empty_list = balloon(Some(&good), false).body;
        assert!(empty_list.ends_with("Nothing is listed."), "{empty_list}");
    }

    #[test]
    fn the_fixed_sentence_row_is_the_same_as_the_panel_gives_for_a_status() {
        let good = status(None, Vec::new(), None);
        let rows = panel(
            &crate::status::Outcome::Good(Box::new(good)),
            &FixedOffset(Some(0)),
            "0.0.0",
            None,
        )
        .unwrap_or_default();
        assert_eq!(
            rows.first(),
            Some(&Row::Text(
                "This computer is monitored by WrenXDR for your household's security.".to_owned()
            ))
        );
    }
}
