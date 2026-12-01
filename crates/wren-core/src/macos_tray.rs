// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pure decisions of the macOS tray (design sections 2.3, 2.4, 2.6, 3.4 and 5.4): the menu's
//! item list, the icon's picture size and tooltip, the icon state from the system's placement
//! facts, the notification path, the answer of macOS's authorisation, the workspace notes, the
//! hand-over of commands to the main thread, and the test folder's name rule.
//!
//! Nothing here calls AppKit or a system function, so every test runs on every system. The macOS
//! layer (`wren-sys-macos`) and the program's glue (`crates/wren`, `macos_tray`) only carry these
//! answers out.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use crate::driver::Msg;
use crate::ifaces::IconState;
use crate::panel::Row;
use crate::parts::notice::notify::{Answer, MacAuthorization};
use crate::tray::tooltip;

/// The side of the status item picture in pixels: the menu bar's 18 points at two times (a retina
/// picture). The picture is a template image, so the system colours it.
pub const ICON_SIDE: u32 = 36;

/// What choosing a menu item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    /// Nothing: the item is a row of text (design 2.3, 2.6). The item stays readable, not greyed.
    None,
    /// The row at this index of the panel is chosen; `wren-core` decides what it does.
    Choose(usize),
}

/// One item of the status item's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// The words of the item, plain: macOS menu titles take no escaping (design 10.4).
    pub title: String,
    /// What choosing it does.
    pub action: MenuAction,
}

/// The menu for the panel rows, top to bottom: one item per row, one sentence each (design 2.3). A
/// text row has no action; the link row chooses its own index.
pub fn menu_items(rows: &[Row]) -> Vec<MenuItem> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| match row {
            Row::Text(words) => MenuItem {
                title: words.clone(),
                action: MenuAction::None,
            },
            Row::Link { label, .. } => MenuItem {
                title: label.clone(),
                action: MenuAction::Choose(index),
            },
        })
        .collect()
}

/// What the status item shows for the icon's wanted state (design 2.2, 2.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconPlan {
    /// No icon is wanted: the status item is removed.
    Remove,
    /// The icon is wanted: its tooltip and accessible name are the fixed sentence (design 2.6).
    Show {
        /// The tooltip, from `wren-core`.
        tooltip: String,
        /// The accessible label of the button: the same sentence.
        accessible: String,
    },
}

/// The plan for the icon. `wanted` is the panel rows the driver sends with the icon, or `None` when
/// the icon is not wanted. The words come from `wren-core` only.
pub fn icon_plan(wanted: Option<&[Row]>) -> IconPlan {
    match wanted {
        None => IconPlan::Remove,
        Some(_) => {
            let words = tooltip();
            IconPlan::Show {
                accessible: words.clone(),
                tooltip: words,
            }
        }
    }
}

/// The facts the system gives about the status item's button, once it has been asked (design 4.2,
/// V13): whether its window exists, whether that window is on a screen, and whether its occlusion
/// state says visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The button has a window.
    pub has_window: bool,
    /// The window is on a screen.
    pub on_screen: bool,
    /// The window's occlusion state says visible.
    pub occlusion_visible: bool,
}

/// The icon state for the presence file (design 4.2, macOS): `shown` when the item is visible on a
/// screen and not occluded; `hidden` when any of those is false; `unknown` until the system has
/// said anything (no facts yet).
pub fn icon_state(placement: Option<Placement>) -> IconState {
    match placement {
        None => IconState::Unknown,
        Some(p) if p.has_window && p.on_screen && p.occlusion_visible => IconState::Shown,
        Some(_) => IconState::Hidden,
    }
}

/// Tells the driver the add result once per change (design 3.4, as the Windows tray does): `Some`
/// with `IconAdded` when the result differs from the last one told, `None` otherwise. A removal is
/// `note(false)`, so the driver knows the icon is gone; a failed add is retried by the next icon
/// command and told again only when it works.
#[derive(Debug, Default)]
pub struct IconReport {
    last: Option<bool>,
}

impl IconReport {
    /// A report that has told nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The message to send for `added`, or `None` when the driver already has it.
    pub fn note(&mut self, added: bool) -> Option<Msg> {
        if self.last == Some(added) {
            return None;
        }
        self.last = Some(added);
        Some(Msg::IconAdded(added))
    }
}

/// Whether a made status item counts as an added icon: it needs a button to hold the picture and a
/// picture to show. Without either the person would see nothing, so the icon is reported as not
/// added (design 4.2: `hidden`), and the sign-in notification then shows.
pub fn status_item_ready(has_button: bool, has_picture: bool) -> bool {
    has_button && has_picture
}

/// Whether the menu must be made again: there is none yet, or its rows are not the wanted ones. The
/// driver sends the rows at every step, and a menu replaced for nothing would close one the person
/// has open.
pub fn menu_changed(shown: Option<&[Row]>, wanted: &[Row]) -> bool {
    shown != Some(wanted)
}

/// Where the sign-in notification goes (design 2.4, V5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyPath {
    /// The program runs outside an app bundle. The notification centre must not be touched: the
    /// call aborts the process there. Nothing is shown and `notified_at` stays out.
    NotInBundle,
    /// The program runs from its bundle: the notification centre is asked.
    InBundle,
}

/// The notification path from the running bundle's identifier (`NSBundle` main bundle). No
/// identifier, or an empty one, is outside a bundle. The code never names the identifier itself.
pub fn notify_path(bundle_identifier: Option<&str>) -> NotifyPath {
    match bundle_identifier {
        Some(id) if !id.is_empty() => NotifyPath::InBundle,
        _ => NotifyPath::NotInBundle,
    }
}

/// The answer for a notification that was never asked for: not shown (design 2.4). Nothing is
/// retried and `notified_at` stays out.
pub fn answer_outside_bundle() -> Answer {
    Answer::Refused
}

/// The authorisation status the notification centre reports, as the number it uses (0 not
/// determined, 1 denied, 2 authorized, 3 provisional, anything else other).
pub fn map_authorization(status: i64) -> MacAuthorization {
    match status {
        0 => MacAuthorization::NotDetermined,
        1 => MacAuthorization::Denied,
        2 => MacAuthorization::Authorized,
        3 => MacAuthorization::Provisional,
        _ => MacAuthorization::Other,
    }
}

/// The notifications the workspace gives the tray (design 3.4, 5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceNote {
    /// The machine woke from sleep (`NSWorkspaceDidWakeNotification`).
    Wake,
    /// A user session became the active one (fast user switching).
    SessionActive,
    /// A user session stopped being the active one.
    SessionResigned,
}

/// What the tray does for a workspace note (design 3.4 and 5.4). A wake polls at once. A session
/// change changes nothing: each session keeps its own tray and keeps writing (design 5.4), and the
/// macOS console session is the only one the lead reads as graphical (V43).
pub fn workspace_reaction(note: WorkspaceNote) -> Option<Msg> {
    match note {
        WorkspaceNote::Wake => Some(Msg::Wake),
        WorkspaceNote::SessionActive | WorkspaceNote::SessionResigned => None,
    }
}

/// Why the system asks the tray to quit (design 5.3 and 10.6). Both kinds delete the tray's own
/// presence file and stop it; they differ only in the log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitKind {
    /// The user's session ends: logout, restart or shut down.
    SessionEnd,
    /// A quit request that carries no logout reason.
    QuitRequest,
}

/// The `kAEQuitReason` values that mean the user's session ends (AppleEvents headers): log out
/// (`kAELogOut`), really log out (`kAEReallyLogOut`), show the restart dialog
/// (`kAEShowRestartDialog`), show the shut down dialog (`kAEShowShutdownDialog`), restart
/// (`kAERestart`) and shut down (`kAEShutDown`). Each is a four-character code read as a big-endian
/// 32-bit number.
const SESSION_END_REASONS: [u32; 6] = [
    u32::from_be_bytes(*b"logo"),
    u32::from_be_bytes(*b"rlgo"),
    u32::from_be_bytes(*b"rest"),
    u32::from_be_bytes(*b"shut"),
    u32::from_be_bytes(*b"rrst"),
    u32::from_be_bytes(*b"rsdn"),
];

/// The kind of a quit request, from the four-character code of its quit reason. `None` is a request
/// with no current event or no reason, and any other code is not a session end: both are a plain
/// quit request.
pub fn quit_kind(reason: Option<u32>) -> QuitKind {
    match reason {
        Some(code) if SESSION_END_REASONS.contains(&code) => QuitKind::SessionEnd,
        _ => QuitKind::QuitRequest,
    }
}

/// The driver's message for a quit request: the stop of design 5.3, logged by its kind.
pub fn quit_reaction(kind: QuitKind) -> Msg {
    match kind {
        QuitKind::SessionEnd => Msg::SessionEnd,
        QuitKind::QuitRequest => Msg::QuitRequest,
    }
}

/// The exit code of the tray's clean stop (design 5.3).
pub const EXIT_CLEAN: i32 = 0;
/// The exit code of a panic outside a guarded step (design 3.2): the process ends and launchd
/// starts it again.
pub const EXIT_PANIC: i32 = 3;

/// A queue for work that other threads hand to the main thread. `post` says whether the main thread
/// must be woken: only when the queue was empty, so a burst of posts wakes it once. `take_all`
/// returns everything in the order posted and is called only on the main thread.
#[derive(Debug)]
pub struct Mailbox<T> {
    items: Mutex<VecDeque<T>>,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
        }
    }
}

impl<T> Mailbox<T> {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `item`. `true` when the queue was empty before, so the caller wakes the main thread.
    pub fn post(&self, item: T) -> bool {
        let mut items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        let was_empty = items.is_empty();
        items.push_back(item);
        was_empty
    }

    /// Takes everything queued, oldest first.
    pub fn take_all(&self) -> Vec<T> {
        let mut items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        items.drain(..).collect()
    }
}

/// The name a test folder must have (the test hooks only): it begins with `wren-test-`, and holds
/// only lower-case letters, digits, dashes and underscores after it, at most 48 of them. A test
/// never runs under another name (design 1 and the test rules of the build).
pub fn test_root_name_ok(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("wren-test-") else {
        return false;
    };
    (1..=48).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The folder a test run may use (the test hooks only): a folder directly under `/private/tmp` with
/// a test folder's name. The path is taken as written: a path that reaches such a name through `..`
/// or through any other folder is refused, so a test run never leaves the test folders.
pub fn test_root_ok(root: &Path) -> bool {
    root.parent() == Some(Path::new("/private/tmp"))
        && root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(test_root_name_ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::{Choice, choose};

    fn text(words: &str) -> Row {
        Row::Text(words.to_owned())
    }

    fn link(url: &str) -> Row {
        Row::Link {
            label: "Read more about this monitoring".to_owned(),
            url: url.to_owned(),
        }
    }

    #[test]
    fn each_row_is_one_menu_item_in_order_and_only_the_link_row_has_an_action() {
        let rows = vec![
            text("This computer is monitored by WrenXDR for your household's security."),
            text("Status unknown."),
            link("https://xdr.example.test/monitoring"),
            text("Wren 0.1.0"),
        ];
        let items = menu_items(&rows);
        assert_eq!(items.len(), rows.len(), "one item per row");
        assert_eq!(
            items[0].title,
            "This computer is monitored by WrenXDR for your household's security."
        );
        assert_eq!(
            items[0].action,
            MenuAction::None,
            "text does nothing when chosen"
        );
        assert_eq!(items[2].title, "Read more about this monitoring");
        assert_eq!(items[2].action, MenuAction::Choose(2));
        assert_eq!(items[3].action, MenuAction::None);
    }

    #[test]
    fn a_chosen_link_index_leads_to_the_checked_address_only() {
        let rows = vec![text("x"), link("https://xdr.example.test/a b")];
        let items = menu_items(&rows);
        let MenuAction::Choose(index) = items[1].action else {
            panic!("the link row has an action");
        };
        // A link that does not pass the check is nothing, as wren-core decides.
        assert_eq!(choose(&rows, index), Choice::Nothing);
    }

    #[test]
    fn no_icon_wanted_removes_the_item_and_a_wanted_icon_has_the_fixed_sentence_as_its_words() {
        assert_eq!(icon_plan(None), IconPlan::Remove);
        let rows = vec![text("anything")];
        let expected = "This computer is monitored by WrenXDR for your household's security.";
        assert_eq!(
            icon_plan(Some(&rows)),
            IconPlan::Show {
                tooltip: expected.to_owned(),
                accessible: expected.to_owned(),
            }
        );
    }

    #[test]
    fn the_picture_is_the_menu_bar_size_at_two_times() {
        assert_eq!(ICON_SIDE, 36);
        assert!(crate::art::mark(ICON_SIDE, crate::art::Style::Colour).is_some());
    }

    #[test]
    fn the_icon_state_is_unknown_until_asked_then_shown_only_when_all_three_facts_hold() {
        assert_eq!(icon_state(None), IconState::Unknown);
        let all = Placement {
            has_window: true,
            on_screen: true,
            occlusion_visible: true,
        };
        assert_eq!(icon_state(Some(all)), IconState::Shown);
        for missing in 0..3 {
            let mut p = all;
            match missing {
                0 => p.has_window = false,
                1 => p.on_screen = false,
                _ => p.occlusion_visible = false,
            }
            assert_eq!(
                icon_state(Some(p)),
                IconState::Hidden,
                "missing fact {missing}"
            );
        }
    }

    #[test]
    fn outside_a_bundle_the_notification_centre_is_never_asked_and_nothing_is_shown() {
        assert_eq!(notify_path(None), NotifyPath::NotInBundle);
        assert_eq!(notify_path(Some("")), NotifyPath::NotInBundle);
        assert_eq!(notify_path(Some("x")), NotifyPath::InBundle);
        assert_eq!(
            answer_outside_bundle(),
            Answer::Refused,
            "not shown, so notified_at stays out"
        );
    }

    #[test]
    fn only_authorized_counts_as_a_working_notification_from_the_settings() {
        assert_eq!(map_authorization(0), MacAuthorization::NotDetermined);
        assert_eq!(map_authorization(1), MacAuthorization::Denied);
        assert_eq!(map_authorization(2), MacAuthorization::Authorized);
        assert_eq!(map_authorization(3), MacAuthorization::Provisional);
        assert_eq!(map_authorization(4), MacAuthorization::Other);
        assert_eq!(map_authorization(-1), MacAuthorization::Other);
        assert_eq!(
            crate::parts::notice::notify::answer_macos(true, map_authorization(2)),
            Answer::Shown
        );
        assert_eq!(
            crate::parts::notice::notify::answer_macos(true, map_authorization(3)),
            Answer::Refused
        );
    }

    #[test]
    fn each_session_end_reason_code_is_a_session_end() {
        for (word, code) in [
            ("logo", u32::from_be_bytes(*b"logo")),
            ("rlgo", u32::from_be_bytes(*b"rlgo")),
            ("rest", u32::from_be_bytes(*b"rest")),
            ("shut", u32::from_be_bytes(*b"shut")),
            ("rrst", u32::from_be_bytes(*b"rrst")),
            ("rsdn", u32::from_be_bytes(*b"rsdn")),
        ] {
            assert_eq!(quit_kind(Some(code)), QuitKind::SessionEnd, "{word}");
        }
    }

    #[test]
    fn an_unknown_reason_code_and_no_reason_are_a_quit_request() {
        assert_eq!(
            quit_kind(Some(u32::from_be_bytes(*b"quit"))),
            QuitKind::QuitRequest,
            "a code that is not a session end"
        );
        assert_eq!(
            quit_kind(Some(u32::from_be_bytes(*b"why?"))),
            QuitKind::QuitRequest,
            "the attribute's own keyword is not a reason"
        );
        assert_eq!(
            quit_kind(Some(0)),
            QuitKind::QuitRequest,
            "an enumerated code of zero"
        );
        assert_eq!(
            quit_kind(None),
            QuitKind::QuitRequest,
            "no current event, or no reason"
        );
    }

    #[test]
    fn a_quit_kind_reaches_the_driver_as_its_own_message() {
        assert_eq!(
            quit_reaction(QuitKind::SessionEnd),
            Msg::SessionEnd,
            "a session end is the stop of design 5.3"
        );
        assert_eq!(quit_reaction(QuitKind::QuitRequest), Msg::QuitRequest);
    }

    #[test]
    fn a_wake_polls_at_once_and_the_session_changes_change_nothing() {
        assert_eq!(workspace_reaction(WorkspaceNote::Wake), Some(Msg::Wake));
        assert_eq!(workspace_reaction(WorkspaceNote::SessionActive), None);
        assert_eq!(workspace_reaction(WorkspaceNote::SessionResigned), None);
    }

    #[test]
    fn the_exit_codes_are_the_design_codes() {
        assert_eq!(EXIT_CLEAN, 0);
        assert_eq!(EXIT_PANIC, 3);
    }

    #[test]
    fn a_post_wakes_the_main_thread_only_when_the_queue_was_empty() {
        let mailbox = Mailbox::new();
        assert!(mailbox.post(1), "the first post wakes");
        assert!(!mailbox.post(2), "a second one does not wake again");
        assert_eq!(mailbox.take_all(), vec![1, 2], "oldest first");
        assert!(mailbox.take_all().is_empty());
        assert!(mailbox.post(3), "after a drain the next post wakes");
    }

    #[test]
    fn posts_from_other_threads_all_arrive_once_in_their_order_per_thread() {
        let mailbox = std::sync::Arc::new(Mailbox::new());
        let mut handles = Vec::new();
        for worker in 0..4_u32 {
            let mailbox = std::sync::Arc::clone(&mailbox);
            handles.push(std::thread::spawn(move || {
                for n in 0..200_u32 {
                    mailbox.post((worker, n));
                }
            }));
        }
        let mut got = Vec::new();
        for handle in handles {
            handle.join().expect("the poster ends");
        }
        got.extend(mailbox.take_all());
        assert_eq!(got.len(), 800, "no post is lost");
        for worker in 0..4_u32 {
            let mine: Vec<u32> = got
                .iter()
                .filter(|(w, _)| *w == worker)
                .map(|(_, n)| *n)
                .collect();
            assert_eq!(
                mine,
                (0..200).collect::<Vec<u32>>(),
                "worker {worker} keeps its order"
            );
        }
    }

    #[test]
    fn only_a_wren_test_folder_name_is_a_test_root() {
        assert!(test_root_name_ok("wren-test-menu_1"));
        assert!(
            !test_root_name_ok("wren-test-"),
            "needs a name after the prefix"
        );
        assert!(!test_root_name_ok("wren-tray"), "the prefix is required");
        assert!(!test_root_name_ok("Wren-test-x"), "lower case only");
        assert!(!test_root_name_ok("wren-test-a/b"), "no separator");
        assert!(!test_root_name_ok("wren-test-x y"), "no space");
        assert!(!test_root_name_ok(&format!("wren-test-{}", "a".repeat(49))));
    }

    #[test]
    fn a_test_root_is_a_test_folder_directly_under_the_temporary_folder() {
        assert!(test_root_ok(Path::new("/private/tmp/wren-test-menu_1")));
        assert!(test_root_ok(Path::new("/private/tmp/wren-test-menu_1/")));
        for refused in [
            "/private/tmp/../../Users/Shared/wren-test-a",
            "/private/tmp/other/wren-test-a",
            "/private/tmp/wren-test-a/../wren-test-b",
            "/private/tmp/wren-test-a/..",
            "/tmp/wren-test-a",
            "/private/tmp",
            "/private/tmp/wren-tray",
            "wren-test-a",
            "private/tmp/wren-test-a",
            "",
        ] {
            assert!(!test_root_ok(Path::new(refused)), "{refused}");
        }
    }

    #[test]
    fn the_add_result_is_reported_once_per_change_and_a_removal_reports_not_added() {
        let mut report = IconReport::new();
        assert_eq!(report.note(true), Some(Msg::IconAdded(true)), "first add");
        assert_eq!(report.note(true), None, "the same result is not repeated");
        assert_eq!(
            report.note(false),
            Some(Msg::IconAdded(false)),
            "a removal is told, as the Windows tray tells it"
        );
        assert_eq!(report.note(false), None);
        assert_eq!(report.note(true), Some(Msg::IconAdded(true)), "added again");
    }

    #[test]
    fn a_failed_first_add_is_reported_as_not_added_and_retried_by_the_next_command() {
        let mut report = IconReport::new();
        assert_eq!(report.note(false), Some(Msg::IconAdded(false)));
        assert_eq!(report.note(false), None, "no repeat at each poll");
        assert_eq!(
            report.note(true),
            Some(Msg::IconAdded(true)),
            "the retry worked"
        );
    }

    #[test]
    fn a_status_item_without_a_button_or_without_a_picture_is_not_an_added_icon() {
        assert!(status_item_ready(true, true));
        assert!(
            !status_item_ready(false, true),
            "no button to show anything in"
        );
        assert!(
            !status_item_ready(true, false),
            "an empty item would be a blank the person cannot see"
        );
        assert!(!status_item_ready(false, false));
    }

    #[test]
    fn the_menu_is_rebuilt_only_when_the_rows_changed() {
        let rows = vec![text("a"), text("b")];
        assert!(menu_changed(None, &rows), "no menu yet");
        assert!(!menu_changed(Some(&rows), &rows), "the same rows");
        assert!(menu_changed(Some(&rows), &[text("a"), text("c")]));
        assert!(menu_changed(Some(&rows), &[text("a")]));
        assert!(!menu_changed(Some(&[]), &[]), "an empty panel stays empty");
    }
}
