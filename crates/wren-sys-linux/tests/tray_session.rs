// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the Linux tray on a real D-Bus session (design sections 2.3, 2.4, 3.4, 5.3,
//! 10.1 and 11.2). Each test starts a private `dbus-daemon`, a fake tray watcher, a fake
//! notification service and a fake desktop portal on it, and runs the tray in this process. The
//! facts the tests check are the ones a host, a notification service and a browser would see: the
//! registration, the item's properties and menu, the notice's words, the link that is opened, and
//! the watcher's loss and return.
//!
//! The tests need `dbus-daemon` on the path and a root user, because the status file must be owned
//! by root for the tray to trust it (design 4.1). They skip with a message otherwise.

#![cfg(target_os = "linux")]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{Scratch, is_root};
use nix::sys::socket::UnixAddr;
use rustbus::connection::Timeout;
use rustbus::connection::rpc_conn::RpcConn;
use rustbus::message_builder::{MarshalledMessage, MessageBuilder};
use rustbus::params::Dict;
use rustbus::params::{Base, Container, Param};
use wren_sys_linux::tray::{Options, run};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const LINK: &str = "https://xdr.example.test/monitoring";
const CONTACT: &str = "Ask the house admin";
const LINK_LABEL: &str = "Read more about this monitoring";
const SIGN_IN: &str = "This computer is monitored by WrenXDR. Open Wren to see what is recorded.";
const FIXED: &str = "This computer is monitored by WrenXDR for your household's security.";

/// The tests share one process and one item name (the tray's name is made from the process id), so
/// they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The item name the tray in this process registers under (design 6).
fn item_name() -> String {
    format!("org.kde.StatusNotifierItem-{}-1", std::process::id())
}

/// A private session bus, closed when the test ends.
struct Bus {
    child: Child,
    socket: PathBuf,
}

impl Bus {
    fn start(dir: &Path) -> Self {
        let socket = dir.join("bus");
        let child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile"])
            .arg(format!("--address=unix:path={}", socket.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon is installed in the test image");
        let bus = Self { child, socket };
        assert!(
            wait_for(Duration::from_secs(10), || bus.socket.exists()),
            "the private bus did not start"
        );
        bus
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A connection to the bus at `socket`.
fn connect(socket: &Path) -> RpcConn {
    let addr = UnixAddr::new(socket).expect("a socket path");
    RpcConn::connect_to_path(addr, Timeout::Duration(Duration::from_secs(5))).expect("connects")
}

/// Makes a method call and waits for its reply.
fn call(
    conn: &mut RpcConn,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    params: &[Param<'static, 'static>],
) -> Result<MarshalledMessage, String> {
    let mut msg = MessageBuilder::new()
        .call(member)
        .at(dest)
        .on(path)
        .with_interface(iface)
        .build();
    msg.body
        .push_old_params(params)
        .map_err(|e| format!("{e:?}"))?;
    let serial = {
        let context = conn.send_message(&mut msg).map_err(|e| format!("{e:?}"))?;
        context.write_all().map_err(|e| format!("{e:?}"))?
    };
    let reply = conn
        .wait_response(serial, Timeout::Duration(Duration::from_secs(5)))
        .map_err(|e| format!("{e:?}"))?;
    if reply.typ == rustbus::message_builder::MessageType::Error {
        return Err(format!("error reply to {member}"));
    }
    Ok(reply)
}

/// Sends the answer to a method call.
fn reply(conn: &mut RpcConn, to: &MarshalledMessage, values: &[Param<'static, 'static>]) {
    let mut msg = to.dynheader.make_response();
    if msg.body.push_old_params(values).is_ok()
        && let Ok(context) = conn.send_message(&mut msg)
    {
        let _ = context.write_all();
    }
}

fn s(text: &str) -> Param<'static, 'static> {
    Param::Base(Base::String(text.to_owned()))
}

fn b(flag: bool) -> Param<'static, 'static> {
    Param::Base(Base::Boolean(flag))
}

fn u(number: u32) -> Param<'static, 'static> {
    Param::Base(Base::Uint32(number))
}

fn variant(value: Param<'static, 'static>) -> Param<'static, 'static> {
    Param::Container(Container::make_variant(value))
}

/// Something a fake service saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Registered(String),
    Notified {
        app: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        desktop_entry: Option<String>,
    },
    Opened(String),
}

type Log = Arc<Mutex<Vec<Seen>>>;

fn seen(log: &Log) -> Vec<Seen> {
    log.lock().map(|list| list.clone()).unwrap_or_default()
}

/// A fake service on the bus: its name is owned until it is dropped (design 2.4, 4.2).
struct Service {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Starts a fake service: it owns `name` and hands each method call to `handler`.
fn service<F>(socket: PathBuf, name: &'static str, mut handler: F) -> Service
where
    F: FnMut(&mut RpcConn, &MarshalledMessage) + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let join = thread::spawn(move || {
        let mut conn = connect(&socket);
        let _ = call(
            &mut conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            &[s(name), u(0)],
        );
        while !flag.load(Ordering::SeqCst) {
            let _ = conn.try_refill_once(Timeout::Duration(Duration::from_millis(20)));
            while let Some(message) = conn.try_get_call() {
                handler(&mut conn, &message);
            }
        }
    });
    Service {
        stop,
        join: Some(join),
    }
}

/// The fake tray watcher: it records each registration, and answers whether a host is registered.
fn watcher(socket: PathBuf, host: bool, log: Log) -> Service {
    service(socket, WATCHER, move |conn, message| {
        let member = message.dynheader.member.clone().unwrap_or_default();
        match member.as_str() {
            "RegisterStatusNotifierItem" => {
                if let Ok(name) = message.body.parser().get::<String>()
                    && let Ok(mut list) = log.lock()
                {
                    list.push(Seen::Registered(name));
                }
                reply(conn, message, &[]);
            }
            "Get" => {
                let mut parser = message.body.parser();
                let _iface = parser.get::<String>();
                let name = parser.get::<String>().unwrap_or_default();
                if name == "IsStatusNotifierHostRegistered" {
                    reply(conn, message, &[variant(b(host))]);
                } else {
                    reply(conn, message, &[]);
                }
            }
            _ => {}
        }
    })
}

/// The fake notification service: it records each `Notify` and answers with id 7.
fn notifications(socket: PathBuf, log: Log) -> Service {
    service(socket, NOTIFICATIONS, move |conn, message| {
        if message.dynheader.member.as_deref() != Some("Notify") {
            return;
        }
        let mut parser = message.body.parser();
        let app = parser.get::<String>().unwrap_or_default();
        let _replaces = parser.get::<u32>();
        let _icon = parser.get::<String>();
        let summary = parser.get::<String>().unwrap_or_default();
        let body = parser.get::<String>().unwrap_or_default();
        let actions = parser.get::<Vec<String>>().unwrap_or_default();
        let desktop_entry = match parser.get_param() {
            Ok(Param::Container(Container::Dict(dict))) => hint_text(&dict, "desktop-entry"),
            _ => None,
        };
        if let Ok(mut list) = log.lock() {
            list.push(Seen::Notified {
                app,
                summary,
                body,
                actions,
                desktop_entry,
            });
        }
        reply(conn, message, &[u(7)]);
    })
}

/// The text of a string-valued hint in a dictionary of variants.
fn hint_text(dict: &Dict<'_, '_>, key: &str) -> Option<String> {
    dict.map.iter().find_map(|(name, value)| {
        let name_text = match name {
            Base::String(text) => text.as_str(),
            Base::StringRef(text) => text,
            _ => return None,
        };
        if name_text != key {
            return None;
        }
        text_of(value)
    })
}

/// The text inside a variant (or a plain string).
fn text_of(value: &Param<'_, '_>) -> Option<String> {
    match value {
        Param::Base(Base::String(text)) => Some(text.clone()),
        Param::Base(Base::StringRef(text)) => Some((*text).to_owned()),
        Param::Container(Container::Variant(inner)) => text_of(&inner.value),
        _ => None,
    }
}

/// The fake desktop portal: it records each `OpenURI`.
fn portal(socket: PathBuf, log: Log) -> Service {
    service(socket, PORTAL, move |conn, message| {
        if message.dynheader.member.as_deref() != Some("OpenURI") {
            return;
        }
        let mut parser = message.body.parser();
        let _parent = parser.get::<String>();
        let uri = parser.get::<String>().unwrap_or_default();
        if let Ok(mut list) = log.lock() {
            list.push(Seen::Opened(uri));
        }
        reply(
            conn,
            message,
            &[Param::Base(Base::ObjectPath("/request/1".to_owned()))],
        );
    })
}

/// Waits until `done` is true, polling, for at most `limit`.
fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    done()
}

/// The UTC time text of a moment, in the contract's form (design 4.1).
fn utc_text(moment: SystemTime) -> String {
    let secs = moment.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rest = secs % 86_400;
    let (y, m, d) = civil(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// The civil date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// A status file of the contract with a contact line, one recorded row and an explain link. The
/// file is owned by root in a folder of the test (design 4.1).
fn status_dir(scratch: &Scratch, when_hidden: &str) -> PathBuf {
    let dir = scratch.join("homexdr");
    let now = utc_text(SystemTime::now());
    let json = format!(
        "{{\"schema\":1,\"product\":\"WrenXDR\",\"written_at\":\"{now}\",\"agent\":\"running\",\
         \"notice\":{{\"text_id\":\"monitored-1\",\"contact_line\":\"{CONTACT}\",\
         \"explain_url\":\"{LINK}\"}},\"panel\":\"live\",\"when_hidden\":\"{when_hidden}\",\
         \"recording\":[{{\"id\":\"unknown\",\"text\":\"Programs run\",\"state\":\"running\"}}],\
         \"admin_can\":[]}}"
    );
    wren_testwriter::write_status(&dir, json.as_bytes(), 0o755, 0o644, 0).expect("the status file");
    dir
}

/// Options for one tray: the status folder, the bus and the stop flag of the test.
fn options(status: PathBuf, socket: PathBuf) -> (Options, &'static AtomicBool) {
    let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
    (
        Options {
            status_dir: status,
            runtime_dir: None,
            state_dir: None,
            bus_path: Some(socket),
            stop,
        },
        stop,
    )
}

/// Ends a tray started by a test and waits for its exit code.
fn end(stop: &AtomicBool, tray: JoinHandle<u8>) -> u8 {
    stop.store(true, Ordering::SeqCst);
    tray.join().unwrap_or(255)
}

/// The labels of the menu's rows, in order, read from `GetLayout`.
fn menu_labels(client: &mut RpcConn) -> Vec<(i32, String)> {
    let Ok(reply) = call(
        client,
        &item_name(),
        "/MenuBar",
        "com.canonical.dbusmenu",
        "GetLayout",
        &[
            Param::Base(Base::Int32(0)),
            Param::Base(Base::Int32(-1)),
            Param::Container(
                Container::make_array("s", Vec::<Param>::new().into_iter()).expect("an array"),
            ),
        ],
    ) else {
        // Not registered yet: the name has no owner, so the menu has no rows to read.
        return Vec::new();
    };
    let mut parser = reply.body.parser();
    let _revision = parser.get::<u32>();
    let root = parser.get_param().expect("the root");
    let mut rows = Vec::new();
    if let Param::Container(Container::Struct(parts)) = root
        && let Some(Param::Container(Container::Array(children))) = parts.get(2)
    {
        for child in &children.values {
            if let Param::Container(Container::Variant(inner)) = child
                && let Param::Container(Container::Struct(item)) = &inner.value
            {
                let id = match item.first() {
                    Some(Param::Base(Base::Int32(id))) => *id,
                    _ => continue,
                };
                let label = match item.get(1) {
                    Some(Param::Container(Container::Dict(dict))) => hint_text(dict, "label"),
                    _ => None,
                };
                rows.push((id, label.unwrap_or_default()));
            }
        }
    }
    rows
}

/// The value of one item property, as text, read through `Properties.Get`.
fn item_text(client: &mut RpcConn, name: &str) -> Option<String> {
    let reply = call(
        client,
        &item_name(),
        "/StatusNotifierItem",
        "org.freedesktop.DBus.Properties",
        "Get",
        &[s("org.kde.StatusNotifierItem"), s(name)],
    )
    .ok()?;
    let mut parser = reply.body.parser();
    parser.get_param().ok().and_then(|value| text_of(&value))
}

/// The object path held by a property, or `None` when the property is not of type `o`.
fn item_object_path(client: &mut RpcConn, name: &str) -> Option<String> {
    let reply = call(
        client,
        &item_name(),
        "/StatusNotifierItem",
        "org.freedesktop.DBus.Properties",
        "Get",
        &[s("org.kde.StatusNotifierItem"), s(name)],
    )
    .ok()?;
    match reply.body.parser().get_param().ok()? {
        Param::Container(Container::Variant(inner)) => match &inner.value {
            Param::Base(Base::ObjectPath(path)) => Some(path.clone()),
            Param::Base(Base::ObjectPathRef(path)) => Some((*path).to_owned()),
            _ => None,
        },
        _ => None,
    }
}

/// The two strings of the `ToolTip` struct `(sa(iiay)ss)`: its title and its description.
fn tooltip_texts(client: &mut RpcConn) -> Vec<String> {
    let reply = call(
        client,
        &item_name(),
        "/StatusNotifierItem",
        "org.freedesktop.DBus.Properties",
        "Get",
        &[s("org.kde.StatusNotifierItem"), s("ToolTip")],
    )
    .expect("the tooltip");
    let mut found = Vec::new();
    if let Ok(Param::Container(Container::Variant(inner))) = reply.body.parser().get_param()
        && let Param::Container(Container::Struct(parts)) = &inner.value
    {
        found.extend(parts.iter().skip(2).filter_map(text_of));
    }
    found
}

#[test]
fn the_item_registers_and_serves_its_properties_and_its_menu() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-register");
    let bus = Bus::start(scratch.path());
    let registered: Log = Arc::default();
    let _watch = watcher(bus.socket.clone(), true, registered.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));

    assert!(
        wait_for(Duration::from_secs(10), || seen(&registered)
            .contains(&Seen::Registered(item_name()))),
        "the item registers with the watcher under its own name: {:?}",
        seen(&registered)
    );
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(5), || item_text(&mut client, "Status")
            .as_deref()
            == Some("Active")),
        "the icon is wanted after the first good read"
    );
    assert_eq!(item_text(&mut client, "Id").as_deref(), Some("wren"));
    assert_eq!(
        item_text(&mut client, "Title").as_deref(),
        Some(FIXED),
        "the accessible name is the fixed sentence (design 2.6)"
    );
    assert_eq!(
        item_text(&mut client, "IconName").as_deref(),
        Some("wren-monitoring")
    );
    assert_eq!(
        item_object_path(&mut client, "Menu").as_deref(),
        Some("/MenuBar"),
        "the Menu property is an object path (signature o), as hosts read it"
    );
    assert_eq!(
        item_text(&mut client, "ToolTip").as_deref(),
        None,
        "a struct, not text"
    );
    assert_eq!(
        tooltip_texts(&mut client),
        vec!["Wren".to_owned(), FIXED.to_owned()],
        "the tooltip holds the product name and the fixed sentence"
    );

    let labels = menu_labels(&mut client);
    let texts: Vec<&str> = labels.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(
        texts.first().copied(),
        Some(FIXED),
        "row 1 is the fixed sentence: {texts:?}"
    );
    assert!(
        texts.contains(&CONTACT),
        "the contact line is a row: {texts:?}"
    );
    assert!(
        texts.contains(&"What is recorded on this computer:"),
        "{texts:?}"
    );
    assert!(
        texts.contains(&LINK_LABEL),
        "the link row is in the menu: {texts:?}"
    );
    let version = format!("Wren {}", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        texts.last().copied(),
        Some(version.as_str()),
        "the version row is last"
    );
    assert_eq!(end(stop, tray), 0, "a stop ends the tray with code 0");
}

#[test]
fn with_no_tray_host_the_sign_in_notice_is_sent_with_its_words_and_its_link_action() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-notify");
    let bus = Bus::start(scratch.path());
    let registered: Log = Arc::default();
    let _watch = watcher(bus.socket.clone(), false, registered.clone());
    let sent: Log = Arc::default();
    let _notes = notifications(bus.socket.clone(), sent.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));

    let sent_one = wait_for(Duration::from_secs(20), || {
        seen(&sent)
            .iter()
            .any(|seen| matches!(seen, Seen::Notified { .. }))
    });
    assert!(
        sent_one,
        "with no tray host the notice is sent: {:?}",
        seen(&sent)
    );
    let Some(Seen::Notified {
        app,
        summary,
        body,
        actions,
        desktop_entry,
    }) = seen(&sent)
        .into_iter()
        .find(|s| matches!(s, Seen::Notified { .. }))
    else {
        panic!("a notification");
    };
    assert_eq!(app, "Wren");
    assert_eq!(summary, "Wren");
    assert_eq!(desktop_entry.as_deref(), Some("wren"));
    assert!(
        body.starts_with(SIGN_IN),
        "the sign-in words lead the body: {body}"
    );
    assert!(
        body.contains(CONTACT),
        "the contact line is in the body: {body}"
    );
    assert!(
        body.contains("Programs run"),
        "the recorded row is in the body: {body}"
    );
    assert_eq!(actions, vec!["open".to_owned(), LINK_LABEL.to_owned()]);
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn with_a_tray_host_the_icon_is_shown_and_no_notification_is_sent() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-shown");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let sent: Log = Arc::default();
    let _notes = notifications(bus.socket.clone(), sent.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));
    // Longer than the sign-in delay of five seconds (design 2.4).
    thread::sleep(Duration::from_secs(8));
    let notified = seen(&sent)
        .into_iter()
        .any(|s| matches!(s, Seen::Notified { .. }));
    assert!(!notified, "a shown icon gets no sign-in notification");
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn no_watcher_at_start_registers_when_the_watcher_comes_and_again_after_it_returns() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-watcher");
    let bus = Bus::start(scratch.path());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    thread::sleep(Duration::from_secs(1));

    let first: Log = Arc::default();
    let first_watch = watcher(bus.socket.clone(), true, first.clone());
    assert!(
        wait_for(Duration::from_secs(10), || seen(&first)
            .contains(&Seen::Registered(item_name()))),
        "the item registers when the watcher appears"
    );
    drop(first_watch);
    thread::sleep(Duration::from_millis(500));

    let second: Log = Arc::default();
    let _second_watch = watcher(bus.socket.clone(), true, second.clone());
    assert!(
        wait_for(Duration::from_secs(10), || seen(&second)
            .contains(&Seen::Registered(item_name()))),
        "the item registers again when the watcher returns"
    );
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn choosing_the_link_row_opens_its_address_through_the_portal() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-open");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let opened: Log = Arc::default();
    let _portal = portal(bus.socket.clone(), opened.clone());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));

    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || menu_labels(&mut client)
            .iter()
            .any(|(_, label)| label == LINK_LABEL)),
        "the link row is in the menu"
    );
    let link_id = menu_labels(&mut client)
        .iter()
        .find(|(_, label)| label == LINK_LABEL)
        .map(|(id, _)| *id)
        .expect("the link row has an id");
    let event = call(
        &mut client,
        &item_name(),
        "/MenuBar",
        "com.canonical.dbusmenu",
        "Event",
        &[
            Param::Base(Base::Int32(link_id)),
            s("clicked"),
            variant(s("")),
            u(0),
        ],
    );
    assert!(event.is_ok(), "the event is answered");
    assert!(
        wait_for(Duration::from_secs(5), || seen(&opened)
            .contains(&Seen::Opened(LINK.to_owned()))),
        "the link opens through the portal: {:?}",
        seen(&opened)
    );
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn a_stop_ends_the_tray_with_code_zero() {
    let _guard = serial();
    let scratch = Scratch::new("tray-stop");
    let bus = Bus::start(scratch.path());
    let (options, stop) = options(scratch.join("homexdr"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn no_session_bus_ends_the_tray_with_code_one_at_once() {
    let _guard = serial();
    let scratch = Scratch::new("tray-no-bus");
    let (options, _stop) = options(scratch.join("homexdr"), scratch.join("no-such-bus"));
    let started = Instant::now();
    assert_eq!(
        run(options),
        1,
        "no bus: the exit code a watcher restarts on"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_watcher_that_never_answers_holds_neither_the_notice_nor_the_stop() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-silent-watcher");
    let bus = Bus::start(scratch.path());
    // The watcher owns its name and answers nothing, as a hung tray host would.
    let _silent = service(bus.socket.clone(), WATCHER, |_conn, _message| {});
    let notified: Log = Arc::default();
    let _notifier = notifications(bus.socket.clone(), notified.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));
    assert!(
        wait_for(Duration::from_secs(20), || seen(&notified)
            .iter()
            .any(|item| matches!(item, Seen::Notified { .. }))),
        "with no answer from the watcher the icon is not shown, so the sign-in notice is sent: {:?}",
        seen(&notified)
    );
    let started = Instant::now();
    assert_eq!(end(stop, tray), 0);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the stop took {:?}",
        started.elapsed()
    );
}

/// Waits for a tray's thread to end by itself and gives its exit code. A tray that still runs after
/// `limit` is stopped by the test's flag, and `None` is the answer.
fn ends_by_itself(tray: JoinHandle<u8>, stop: &AtomicBool, limit: Duration) -> Option<u8> {
    if wait_for(limit, || tray.is_finished()) {
        return tray.join().ok();
    }
    stop.store(true, Ordering::SeqCst);
    // A tray that hangs in its connection cannot see the flag: its thread is left behind.
    if wait_for(Duration::from_secs(5), || tray.is_finished()) {
        let _ = tray.join();
    }
    None
}

#[test]
fn a_session_bus_that_closes_ends_the_tray_with_the_code_a_watcher_restarts_on() {
    let _guard = serial();
    let scratch = Scratch::new("tray-bus-closes");
    let bus = Bus::start(scratch.path());
    let (options, stop) = options(scratch.join("homexdr"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut client, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    drop(client);
    drop(bus);
    assert_eq!(
        ends_by_itself(tray, stop, Duration::from_secs(10)),
        Some(1),
        "a tray with no bus has no icon and no notification: it must end, not run on (design 5.3)"
    );
}

#[test]
fn a_socket_that_is_no_bus_and_never_answers_ends_the_tray_with_code_one() {
    let _guard = serial();
    let scratch = Scratch::new("tray-mute-socket");
    let socket = scratch.join("mute");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a unix socket");
    let held = thread::spawn(move || {
        // Accepts and holds each connection open without a byte.
        let mut open = Vec::new();
        for stream in listener.incoming().take(1).flatten() {
            open.push(stream);
        }
        thread::sleep(Duration::from_secs(25));
        drop(open);
    });
    let (options, stop) = options(scratch.join("homexdr"), socket);
    let tray = thread::spawn(move || run(options));
    assert_eq!(
        ends_by_itself(tray, stop, Duration::from_secs(15)),
        Some(1),
        "a peer that never answers the authentication must not hold the tray"
    );
    drop(held);
}

/// A bus that lets every user connect, as a bus of another user would have to be set up to take
/// this user's tray at all. It runs as `uid` and listens in `dir`.
fn bus_of_user(dir: &Path, uid: u32) -> Bus {
    use std::os::unix::process::CommandExt;
    let socket = dir.join("bus");
    let config = dir.join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\
             <busconfig><type>session</type><listen>unix:path={}</listen><auth>EXTERNAL</auth>\
             <policy context=\"default\"><allow user=\"*\"/><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            socket.display()
        ),
    )
    .expect("the bus configuration");
    std::os::unix::fs::chown(dir, Some(uid), Some(uid)).expect("the folder goes to the user");
    let child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--nopidfile"])
        .uid(uid)
        .gid(uid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon is installed in the test image");
    let bus = Bus { child, socket };
    assert!(
        wait_for(Duration::from_secs(10), || bus.socket.exists()),
        "the other user's bus did not start"
    );
    bus
}

#[test]
fn a_bus_that_another_user_runs_is_refused_and_cannot_claim_the_icon_is_shown() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: a bus of another user needs root to start it");
        return;
    }
    let scratch = Scratch::new("tray-other-user-bus");
    let bus = bus_of_user(scratch.path(), common::USER_UID);
    // The other user's watcher says a host is registered, which would make the icon `shown` and
    // hold the sign-in notice back (design 2.4, 4.2).
    let registered: Log = Arc::default();
    let _watch = watcher(bus.socket.clone(), true, registered.clone());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    assert_eq!(
        ends_by_itself(tray, stop, Duration::from_secs(8)),
        Some(1),
        "the tray takes a session bus of its own user only"
    );
    assert!(
        seen(&registered).is_empty(),
        "nothing was registered with the other user's watcher: {:?}",
        seen(&registered)
    );
}

/// Sends a signal from `conn`, to every subscriber or to `dest` alone.
fn emit(
    conn: &mut RpcConn,
    dest: Option<&str>,
    path: &str,
    iface: &str,
    member: &str,
    values: &[Param<'static, 'static>],
) {
    let mut msg = MessageBuilder::new().signal(iface, member, path).build();
    msg.dynheader.destination = dest.map(str::to_owned);
    if msg.body.push_old_params(values).is_ok()
        && let Ok(context) = conn.send_message(&mut msg)
    {
        let _ = context.write_all();
    }
}

/// A fake notification service that answers `Notify` with id 7 and, when a test asks with a `Poke`
/// call, sends `ActionInvoked` for the id the test names, as the real service does when the person
/// chooses the action.
fn notifications_with_action(socket: PathBuf, log: Log) -> Service {
    service(socket, NOTIFICATIONS, move |conn, message| {
        match message.dynheader.member.as_deref() {
            Some("Notify") => {
                if let Ok(mut list) = log.lock() {
                    list.push(Seen::Notified {
                        app: String::new(),
                        summary: String::new(),
                        body: String::new(),
                        actions: Vec::new(),
                        desktop_entry: None,
                    });
                }
                reply(conn, message, &[u(7)]);
            }
            Some("Poke") => {
                let id = message.body.parser().get::<u32>().unwrap_or(0);
                emit(
                    conn,
                    None,
                    "/org/freedesktop/Notifications",
                    NOTIFICATIONS,
                    "ActionInvoked",
                    &[u(id), s("open")],
                );
                reply(conn, message, &[]);
            }
            _ => {}
        }
    })
}

/// Asks the fake notification service to send the action of notification `id`.
fn poke(client: &mut RpcConn, id: u32) -> bool {
    call(
        client,
        NOTIFICATIONS,
        "/org/freedesktop/Notifications",
        NOTIFICATIONS,
        "Poke",
        &[u(id)],
    )
    .is_ok()
}

#[test]
fn the_notice_action_opens_the_link_only_when_the_service_that_showed_it_sends_it() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-action");
    let bus = Bus::start(scratch.path());
    let notified: Log = Arc::default();
    let _notifier = notifications_with_action(bus.socket.clone(), notified.clone());
    let opened: Log = Arc::default();
    let _portal = portal(bus.socket.clone(), opened.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));
    assert!(
        wait_for(Duration::from_secs(20), || !seen(&notified).is_empty()),
        "the sign-in notice is sent"
    );
    let mut other = connect(&bus.socket);
    // Another program of the session names the id the service gave (ids are small numbers), to
    // every subscriber and to the tray alone.
    for dest in [None, Some(item_name())] {
        emit(
            &mut other,
            dest.as_deref(),
            "/org/freedesktop/Notifications",
            NOTIFICATIONS,
            "ActionInvoked",
            &[u(7), s("open")],
        );
    }
    // The service itself, for a notification that is not the tray's.
    assert!(poke(&mut other, 8));
    thread::sleep(Duration::from_secs(2));
    assert!(
        seen(&opened).is_empty(),
        "a forged action or another notification's action opens nothing: {:?}",
        seen(&opened)
    );
    assert!(poke(&mut other, 7));
    assert!(
        wait_for(Duration::from_secs(5), || seen(&opened)
            .contains(&Seen::Opened(LINK.to_owned()))),
        "the action of the tray's own notice opens the link: {:?}",
        seen(&opened)
    );
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn a_forged_loss_of_the_watcher_changes_nothing() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-forged-loss");
    let bus = Bus::start(scratch.path());
    let registered: Log = Arc::default();
    let _watch = watcher(bus.socket.clone(), true, registered.clone());
    let notified: Log = Arc::default();
    let _notifier = notifications(bus.socket.clone(), notified.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));
    assert!(
        wait_for(Duration::from_secs(10), || !seen(&registered).is_empty()),
        "the item registers with the watcher"
    );
    thread::sleep(Duration::from_secs(1));
    // Only the bus itself says who owns a name. Another program sends the same words to the tray.
    let mut other = connect(&bus.socket);
    emit(
        &mut other,
        Some(&item_name()),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
        &[s(WATCHER), s(":1.1"), s("")],
    );
    thread::sleep(Duration::from_secs(4));
    assert!(
        seen(&notified).is_empty(),
        "the icon is still shown, so no notice is sent: {:?}",
        seen(&notified)
    );
    assert_eq!(end(stop, tray), 0);
}
