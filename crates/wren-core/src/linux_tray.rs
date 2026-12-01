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

/// Where a session bus listens: the one kind of address the tray connects to (design 10.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusAddress {
    /// A unix socket at an absolute path of the file system (`unix:path=`), as its bytes.
    Path(Vec<u8>),
    /// A unix socket with an abstract name (`unix:abstract=`), as its bytes.
    Abstract(Vec<u8>),
}

/// The socket of the session bus that the text of `DBUS_SESSION_BUS_ADDRESS` names, or `None`
/// (design 10.1). The variable is the user's to set, and D-Bus knows transports that open a network
/// socket (`tcp:`, `nonce-tcp:`) or start a program (`unixexec:`, `autolaunch:`, `launchd:`,
/// `systemd:`). The tray takes none of them: of the entries, separated by `;`, the first that is a
/// `unix:` entry with a `path` or an `abstract` key is the answer, and every other entry is passed
/// over. Nothing is looked up, opened or started here.
///
/// Owner decision of 2026-12-01: when `DBUS_SESSION_BUS_ADDRESS` is not set at all, the tray does
/// not give up. It looks for the socket `bus` in the folder `XDG_RUNTIME_DIR` names, and uses it
/// only when the checks of [`runtime_bus_allowed`] hold (the rule is [`runtime_fallback_applies`]).
/// A value that is set, even an empty one, is the only one used, so an unusable set value still
/// gives no bus, as it always has.
pub fn session_bus_address(value: &str) -> Option<BusAddress> {
    value.split(';').find_map(unix_entry)
}

/// Whether the tray looks for the session bus in the runtime folder (owner decision of 2026-12-01):
/// the variable `DBUS_SESSION_BUS_ADDRESS` is unset (`None`). Any set value, empty or not, usable
/// or not, is the one address the tray tries.
pub fn runtime_fallback_applies(address: Option<&[u8]>) -> bool {
    address.is_none()
}

/// Whether `XDG_RUNTIME_DIR` is an absolute path, which is the only form the fallback takes.
pub fn runtime_dir_is_absolute(runtime_dir: &[u8]) -> bool {
    runtime_dir.first() == Some(&b'/')
}

/// The kind of a file-system entry, from the type bits of its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A plain directory.
    Directory,
    /// A unix socket.
    Socket,
    /// A symbolic link (only seen when the entry is read without following it).
    Link,
    /// A regular file.
    File,
    /// Any other kind: a device, a pipe, and so on.
    Other,
}

/// The kind that a mode word's type bits (`S_IFMT`) name.
pub fn kind_of_mode(mode: u32) -> EntryKind {
    match mode & 0o170_000 {
        0o040_000 => EntryKind::Directory,
        0o140_000 => EntryKind::Socket,
        0o120_000 => EntryKind::Link,
        0o100_000 => EntryKind::File,
        _ => EntryKind::Other,
    }
}

/// What the file system says of one entry: its kind, the user id of its owner and its mode word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathFacts {
    /// The kind of the entry.
    pub kind: EntryKind,
    /// The user id of the owner.
    pub owner: u32,
    /// The mode word, with the type bits and the permission bits.
    pub mode: u32,
}

impl PathFacts {
    /// The entry with the given mode word and owner. The kind comes from the mode's type bits.
    pub fn new(mode: u32, owner: u32) -> Self {
        Self {
            kind: kind_of_mode(mode),
            owner,
            mode,
        }
    }
}

/// Whether the session bus may be the socket `bus` in the runtime folder (owner decision of
/// 2026-12-01). `folder` is what the file system says of the folder, read on an open handle to it,
/// and `socket` is what it says of the entry `bus` in it, read without following a link; `None`
/// stands for an entry that could not be read. The runtime folder must be an absolute path, a
/// real directory of `own_uid` with no group or other write bit, and the socket must be a socket
/// of `own_uid`. Any other result is the same as no bus at all.
pub fn runtime_bus_allowed(
    runtime_dir: &[u8],
    folder: Option<PathFacts>,
    socket: Option<PathFacts>,
    own_uid: u32,
) -> bool {
    runtime_dir_is_absolute(runtime_dir)
        && folder.is_some_and(|folder| {
            folder.kind == EntryKind::Directory
                && folder.owner == own_uid
                && folder.mode & 0o022 == 0
        })
        && socket.is_some_and(|socket| socket.kind == EntryKind::Socket && socket.owner == own_uid)
}

/// The socket of one `unix:` entry, or `None` for any other entry.
fn unix_entry(entry: &str) -> Option<BusAddress> {
    let pairs = entry.strip_prefix("unix:")?;
    pairs.split(',').find_map(|pair| {
        let (key, escaped) = pair.split_once('=')?;
        match key {
            "path" => unescape(escaped)
                .filter(|path| path.first() == Some(&b'/'))
                .map(BusAddress::Path),
            "abstract" => unescape(escaped).map(BusAddress::Abstract),
            _ => None,
        }
    })
}

/// The bytes of an address value: `%` and two hexadecimal digits stand for one byte, as the D-Bus
/// address form says. `None` for a broken escape, an empty value, or a value with a zero byte.
fn unescape(escaped: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut bytes = escaped.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = hex_digit(bytes.next()?)?;
            let low = hex_digit(bytes.next()?)?;
            out.push(high.checked_mul(16)?.checked_add(low)?);
        } else {
            out.push(byte);
        }
    }
    (!out.is_empty() && !out.contains(&0)).then_some(out)
}

/// The value of one hexadecimal digit.
fn hex_digit(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// Whether the process at the other end of the session bus's socket may be this user's bus (design
/// 10.6, another user). `peer_uid` is the user the system reports for that process, `None` when it
/// reports none. Only a bus of the tray's own user is taken: a bus of another user could own the
/// tray watcher's name, say that a host is registered, and so hold the sign-in notice back.
pub fn bus_peer_ok(peer_uid: Option<u32>, own_uid: u32) -> bool {
    peer_uid == Some(own_uid)
}

/// Whether an `ActionInvoked` signal is the person's choice of the action of the tray's own notice
/// (design 2.4). `shown` is the id the service gave and the bus name of the connection that gave
/// it; `invoked` is the signal's id and key. The id and the key must match, and the signal must
/// come from that same connection: ids are small numbers that any program of the session can name.
pub fn action_is_ours(
    shown: (u32, &str),
    invoked: (u32, &str),
    action_key: &str,
    sender: Option<&str>,
) -> bool {
    let (shown_id, shown_by) = shown;
    let (id, key) = invoked;
    id == shown_id && key == action_key && !shown_by.is_empty() && sender == Some(shown_by)
}

/// Whether a `NameOwnerChanged` signal comes from the bus itself, which alone says who owns a name
/// (design 4.2). Another program can send the same words to the tray's connection.
pub fn from_the_bus(sender: Option<&str>) -> bool {
    sender == Some("org.freedesktop.DBus")
}

/// Whether a reply to a call counts as its answer, by the sender of the reply (design 10.6,
/// another program of the same user). `answerer` is the bus name of the connection that was
/// called: the bus itself, or the connection that owned the called name when the call was made.
/// The bus sets the sender of every message, so no program can name another one there. A reply
/// counts from the answerer, and from the bus, which answers in the place of a name that nobody
/// owns. Any other program can send a reply with the next serial; without this rule it could say
/// that a tray host is registered, or that the notification was shown.
pub fn reply_counts(sender: Option<&str>, answerer: &str) -> bool {
    sender == Some(answerer) || from_the_bus(sender)
}

/// Whether a signal comes from the connection that owns a service's name (design 10.6). `owner`
/// is the connection the bus names as the owner, `None` when the name has none. The system bus
/// lets every user of the computer send a signal, to everyone or to one connection, so a signal
/// that says "the computer has woken" counts only from the login service itself: every such
/// signal starts the timer of the sign-in notice again, and another user who sends one every few
/// seconds would hold the notice back for good.
pub fn from_the_owner(sender: Option<&str>, owner: Option<&str>) -> bool {
    matches!((sender, owner), (Some(sender), Some(owner)) if sender == owner && owner.starts_with(':'))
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
    fn only_a_unix_socket_is_a_session_bus_address() {
        let path = |text: &str| Some(BusAddress::Path(text.as_bytes().to_vec()));
        assert_eq!(
            session_bus_address("unix:path=/run/user/1000/bus"),
            path("/run/user/1000/bus")
        );
        assert_eq!(
            session_bus_address("unix:path=/tmp/dbus-AbC,guid=0123abcd"),
            path("/tmp/dbus-AbC")
        );
        assert_eq!(
            session_bus_address("unix:guid=0123abcd,path=/tmp/dbus-AbC"),
            path("/tmp/dbus-AbC")
        );
        assert_eq!(
            session_bus_address("unix:path=/tmp/a%20b%2Cc"),
            path("/tmp/a b,c")
        );
        assert_eq!(
            session_bus_address("unix:abstract=/tmp/dbus-x,guid=1"),
            Some(BusAddress::Abstract(b"/tmp/dbus-x".to_vec()))
        );
    }

    #[test]
    fn an_address_that_opens_a_network_socket_or_starts_a_program_is_no_address() {
        for refused in [
            "",
            "tcp:host=127.0.0.1,port=5555",
            "tcp:host=localhost,port=5555,family=ipv4",
            "nonce-tcp:host=127.0.0.1,port=5555,noncefile=/tmp/nonce",
            "unixexec:path=/bin/sh,argv1=-c,argv2=id",
            "autolaunch:",
            "autolaunch:scope=*user",
            "launchd:env=DBUS_LAUNCHD_SESSION_BUS_SOCKET",
            "systemd:",
            "unix:",
            "unix:path=",
            "unix:path=relative/bus",
            "unix:path=/tmp/a%zzb",
            "unix:path=/tmp/a%2",
            "unix:path=/tmp/a%00b",
            "unix:dir=/tmp",
            "unix:tmpdir=/tmp",
            "unix:runtime=yes",
            "UNIX:path=/tmp/bus",
            " unix:path=/tmp/bus",
            "path=/tmp/bus",
            "/tmp/bus",
            "::::=,,;;%00",
        ] {
            assert_eq!(session_bus_address(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn in_a_list_the_first_unix_entry_is_taken_and_the_others_are_passed_over() {
        assert_eq!(
            session_bus_address("tcp:host=127.0.0.1,port=5555;unix:path=/run/user/1000/bus"),
            Some(BusAddress::Path(b"/run/user/1000/bus".to_vec()))
        );
        assert_eq!(
            session_bus_address("unix:path=/a;unixexec:path=/bin/sh;unix:path=/b"),
            Some(BusAddress::Path(b"/a".to_vec()))
        );
        assert_eq!(
            session_bus_address("unixexec:path=/bin/sh;autolaunch:"),
            None
        );
    }

    /// A folder entry of the given owner and permission bits (a real directory).
    fn folder(owner: u32, perms: u32) -> Option<PathFacts> {
        Some(PathFacts::new(0o040_000 | perms, owner))
    }

    /// A socket entry of the given owner.
    fn socket(owner: u32) -> Option<PathFacts> {
        Some(PathFacts::new(0o140_000 | 0o600, owner))
    }

    #[test]
    fn the_fallback_applies_only_when_the_variable_is_unset() {
        assert!(runtime_fallback_applies(None), "unset");
        assert!(
            !runtime_fallback_applies(Some(b"")),
            "empty is set, so no fallback"
        );
        assert!(!runtime_fallback_applies(Some(
            b"unix:path=/run/user/1000/bus"
        )));
        assert!(
            !runtime_fallback_applies(Some(b"unix:path=relative")),
            "a set value that is unusable is not replaced by the fallback"
        );
        assert!(
            !runtime_fallback_applies(Some(b" ")),
            "a blank is not empty"
        );
    }

    #[test]
    fn kinds_come_from_the_type_bits_of_the_mode() {
        assert_eq!(kind_of_mode(0o040_755), EntryKind::Directory);
        assert_eq!(kind_of_mode(0o140_600), EntryKind::Socket);
        assert_eq!(kind_of_mode(0o120_777), EntryKind::Link);
        assert_eq!(kind_of_mode(0o100_600), EntryKind::File);
        assert_eq!(
            kind_of_mode(0o020_620),
            EntryKind::Other,
            "a character device"
        );
    }

    #[test]
    fn the_runtime_bus_is_used_only_for_an_absolute_folder_owned_by_the_user_with_a_socket() {
        let own = 1000;
        assert!(runtime_bus_allowed(
            b"/run/user/1000",
            folder(own, 0o700),
            socket(own),
            own
        ));
        assert!(runtime_bus_allowed(
            b"/run/user/1000",
            folder(own, 0o755),
            socket(own),
            own
        ));
        assert!(
            !runtime_bus_allowed(b"run/user/1000", folder(own, 0o700), socket(own), own),
            "a relative folder"
        );
        assert!(
            !runtime_bus_allowed(b"", folder(own, 0o700), socket(own), own),
            "an empty folder"
        );
        assert!(
            !runtime_bus_allowed(b"/run/user/1000", None, socket(own), own),
            "a folder that could not be read"
        );
        assert!(
            !runtime_bus_allowed(b"/run/user/1000", folder(own, 0o700), None, own),
            "no bus socket in the folder"
        );
    }

    #[test]
    fn a_folder_writable_by_group_or_others_or_owned_by_another_user_is_refused() {
        let own = 1000;
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o770), socket(own), own),
            "group"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o707), socket(own), own),
            "others"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o733), socket(own), own),
            "others write"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(0, 0o700), socket(own), own),
            "owned by root"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(1001, 0o700), socket(own), own),
            "owned by another user"
        );
        assert!(
            !runtime_bus_allowed(
                b"/r",
                Some(PathFacts::new(0o100_700, own)),
                socket(own),
                own
            ),
            "a regular file in place of the folder"
        );
    }

    #[test]
    fn a_bus_entry_that_is_not_a_socket_of_the_user_is_refused() {
        let own = 1000;
        let file = Some(PathFacts::new(0o100_600, own));
        let link = Some(PathFacts::new(0o120_777, own));
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o700), file, own),
            "a regular file"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o700), link, own),
            "a symbolic link"
        );
        assert!(
            !runtime_bus_allowed(b"/r", folder(own, 0o700), socket(0), own),
            "a socket of another user"
        );
    }

    #[test]
    fn only_a_bus_of_the_same_user_is_taken() {
        assert!(bus_peer_ok(Some(1000), 1000));
        assert!(!bus_peer_ok(Some(1001), 1000));
        assert!(!bus_peer_ok(Some(0), 1000), "not the bus of root either");
        assert!(!bus_peer_ok(None, 1000), "an unknown peer is not taken");
    }

    #[test]
    fn a_signal_counts_only_from_the_owner_of_the_name() {
        assert!(from_the_owner(Some(":1.4"), Some(":1.4")));
        assert!(
            !from_the_owner(Some(":1.77"), Some(":1.4")),
            "another user on the system bus"
        );
        assert!(
            !from_the_owner(Some(":1.77"), None),
            "the name has no owner"
        );
        assert!(!from_the_owner(None, Some(":1.4")), "no sender");
        assert!(!from_the_owner(None, None));
        assert!(
            !from_the_owner(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.login1")
            ),
            "an owner is a connection, not a name"
        );
    }

    #[test]
    fn a_reply_counts_only_from_the_connection_that_was_called_or_from_the_bus() {
        // A call to the notification service, owned by `:1.5`.
        assert!(reply_counts(Some(":1.5"), ":1.5"));
        assert!(
            reply_counts(Some("org.freedesktop.DBus"), ":1.5"),
            "the bus answers when the name has no owner"
        );
        assert!(
            !reply_counts(Some(":1.66"), ":1.5"),
            "another program of the session"
        );
        assert!(!reply_counts(None, ":1.5"), "no sender at all");
        // A call to the bus itself.
        assert!(reply_counts(
            Some("org.freedesktop.DBus"),
            "org.freedesktop.DBus"
        ));
        assert!(!reply_counts(Some(":1.66"), "org.freedesktop.DBus"));
        assert!(!reply_counts(None, "org.freedesktop.DBus"));
    }

    #[test]
    fn an_action_counts_only_with_the_id_the_key_and_the_sender_of_the_notice() {
        let shown = (7, ":1.4");
        assert!(action_is_ours(shown, (7, "open"), "open", Some(":1.4")));
        assert!(!action_is_ours(shown, (8, "open"), "open", Some(":1.4")));
        assert!(!action_is_ours(shown, (7, "default"), "open", Some(":1.4")));
        assert!(!action_is_ours(shown, (7, "open"), "open", Some(":1.9")));
        assert!(!action_is_ours(shown, (7, "open"), "open", None));
        assert!(
            !action_is_ours((7, ""), (7, "open"), "open", Some("")),
            "a notice with no known sender has no action"
        );
    }

    #[test]
    fn only_the_bus_says_who_owns_a_name() {
        assert!(from_the_bus(Some("org.freedesktop.DBus")));
        assert!(!from_the_bus(Some(":1.7")));
        assert!(!from_the_bus(None));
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
