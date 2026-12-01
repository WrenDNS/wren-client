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
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use wren_core::dbus::sasl::{self, ServerLine};
use wren_core::dbus::{Kind, Message, Value, frame_len};
use wren_sys_linux::effective_uid;
use wren_sys_linux::tray::{OPEN_EVERY, Options, run};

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

/// A client connection to the bus at `socket`: the authentication, the calls it makes, and the
/// messages the bus sends it. A call takes its own reply; calls and signals wait for the fake
/// services to take them.
struct Conn {
    stream: UnixStream,
    buf: Vec<u8>,
    serial: u32,
    calls: VecDeque<Message>,
    signals: VecDeque<Message>,
    replies: HashMap<u32, Message>,
}

impl Conn {
    fn connect(socket: &Path) -> Self {
        let mut stream = UnixStream::connect(socket).expect("connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("a deadline");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("a deadline");
        stream
            .write_all(&sasl::auth_external_line(effective_uid()))
            .expect("the authentication is sent");
        let line = read_sasl_line(&mut stream);
        assert!(
            matches!(sasl::parse_line(&line), Ok(ServerLine::Ok(_))),
            "the bus accepts the user"
        );
        stream.write_all(sasl::BEGIN_LINE).expect("BEGIN is sent");
        let mut conn = Self {
            stream,
            buf: Vec::new(),
            serial: 0,
            calls: VecDeque::new(),
            signals: VecDeque::new(),
            replies: HashMap::new(),
        };
        conn.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            &[],
        )
        .expect("the hello");
        conn
    }

    /// Sends a message, with the next serial.
    fn send(&mut self, msg: &mut Message) {
        self.serial += 1;
        msg.serial = self.serial;
        let bytes = msg.encode().expect("the message encodes");
        self.stream
            .write_all(&bytes)
            .expect("the message is written");
    }

    /// Makes a method call and waits for its reply, for at most five seconds.
    fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        params: &[Value],
    ) -> Result<Message, String> {
        let mut msg = Message::call(dest, path, iface, member, params.to_vec());
        self.send(&mut msg);
        let serial = msg.serial;
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(reply) = self.replies.remove(&serial) {
                return if reply.kind == Kind::Error {
                    Err(format!(
                        "{} to {member}",
                        reply.error_name.unwrap_or_default()
                    ))
                } else {
                    Ok(reply)
                };
            }
            if Instant::now() >= until {
                return Err(format!("no reply to {member}"));
            }
            self.try_refill_once(Duration::from_millis(20));
        }
    }

    /// Reads what the bus has for this connection, for at most `wait`. `true` when bytes came in.
    fn try_refill_once(&mut self, wait: Duration) -> bool {
        self.stream
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
            .expect("a deadline");
        let mut chunk = [0u8; 4096];
        let read = self.stream.read(&mut chunk).unwrap_or(0);
        self.buf.extend_from_slice(&chunk[..read]);
        while self.buf.len() >= 16 {
            let total = frame_len(&self.buf).expect("the bus sends valid frames");
            if self.buf.len() < total {
                break;
            }
            let frame: Vec<u8> = self.buf.drain(..total).collect();
            let msg = Message::decode(&frame).expect("the bus sends valid messages");
            match msg.kind {
                Kind::MethodReturn | Kind::Error => {
                    if let Some(serial) = msg.reply_serial {
                        self.replies.insert(serial, msg);
                    }
                }
                Kind::MethodCall => self.calls.push_back(msg),
                Kind::Signal => self.signals.push_back(msg),
            }
        }
        read > 0
    }

    fn try_get_call(&mut self) -> Option<Message> {
        self.calls.pop_front()
    }

    fn emit(
        &mut self,
        dest: Option<&str>,
        path: &str,
        iface: &str,
        member: &str,
        values: &[Value],
    ) {
        let mut msg = Message::signal(path, iface, member, values.to_vec());
        msg.destination = dest.map(str::to_owned);
        self.send(&mut msg);
    }
}

/// One line of the authentication conversation, read a byte at a time.
fn read_sasl_line(stream: &mut UnixStream) -> Vec<u8> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.last() != Some(&b'\n') && line.len() <= sasl::MAX_LINE {
        stream.read_exact(&mut byte).expect("a line of the bus");
        line.push(byte[0]);
    }
    line
}

/// A connection to the bus at `socket`.
fn connect(socket: &Path) -> Conn {
    Conn::connect(socket)
}

/// Makes a method call and waits for its reply.
fn call(
    conn: &mut Conn,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    params: &[Value],
) -> Result<Message, String> {
    conn.call(dest, path, iface, member, params)
}

/// Sends the answer to a method call.
fn reply(conn: &mut Conn, to: &Message, values: &[Value]) {
    let mut msg = Message::reply_to(to, values.to_vec());
    conn.send(&mut msg);
}

fn s(text: &str) -> Value {
    Value::string(text)
}

fn b(flag: bool) -> Value {
    Value::Bool(flag)
}

fn u(number: u32) -> Value {
    Value::Uint32(number)
}

fn i(number: i32) -> Value {
    Value::Int32(number)
}

fn object_path(path: &str) -> Value {
    Value::ObjectPath(path.to_owned())
}

fn variant(value: Value) -> Value {
    Value::Variant(Box::new(value))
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
    F: FnMut(&mut Conn, &Message) + Send + 'static,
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
            conn.try_refill_once(Duration::from_millis(20));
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
        match message.member.as_deref().unwrap_or_default() {
            "RegisterStatusNotifierItem" => {
                if let Some(name) = message.text_arg(0)
                    && let Ok(mut list) = log.lock()
                {
                    list.push(Seen::Registered(name.to_owned()));
                }
                reply(conn, message, &[]);
            }
            "Get" => {
                let name = message.text_arg(1).unwrap_or_default();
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
        if message.member.as_deref() != Some("Notify") {
            return;
        }
        let app = message.text_arg(0).unwrap_or_default().to_owned();
        let summary = message.text_arg(3).unwrap_or_default().to_owned();
        let body = message.text_arg(4).unwrap_or_default().to_owned();
        let actions = string_array(message.body.get(5));
        let desktop_entry = message
            .body
            .get(6)
            .and_then(|hints| hint_text(hints, "desktop-entry"));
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

/// The strings of an array value, in order (none when the value is not an array).
fn string_array(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array { items, .. }) => items
            .iter()
            .filter_map(|item| item.as_text().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// The text of a string-valued hint in a dictionary of variants (`a{sv}`).
fn hint_text(dict: &Value, key: &str) -> Option<String> {
    let Value::Array { items, .. } = dict else {
        return None;
    };
    items.iter().find_map(|entry| match entry {
        Value::DictEntry(name, value) if name.as_text() == Some(key) => text_of(value),
        _ => None,
    })
}

/// The text inside a variant (or a plain string).
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Variant(inner) => text_of(inner),
        other => other.as_text().map(str::to_owned),
    }
}

/// The fake desktop portal: it records each `OpenURI`.
fn portal(socket: PathBuf, log: Log) -> Service {
    service(socket, PORTAL, move |conn, message| {
        if message.member.as_deref() != Some("OpenURI") {
            return;
        }
        let uri = message.text_arg(1).unwrap_or_default().to_owned();
        if let Ok(mut list) = log.lock() {
            list.push(Seen::Opened(uri));
        }
        reply(conn, message, &[object_path("/request/1")]);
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
            // No test but the ones of the sleep signal has a system bus: a path with no socket.
            system_bus_path: Some(PathBuf::from("/nonexistent/wren-test/system-bus")),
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
fn menu_labels(client: &mut Conn) -> Vec<(i32, String)> {
    let Ok(reply) = call(
        client,
        &item_name(),
        "/MenuBar",
        "com.canonical.dbusmenu",
        "GetLayout",
        &[
            i(0),
            i(-1),
            Value::array("s", Vec::new()).expect("an array"),
        ],
    ) else {
        // Not registered yet: the name has no owner, so the menu has no rows to read.
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(Value::Struct(parts)) = reply.body.get(1)
        && let Some(Value::Array {
            items: children, ..
        }) = parts.get(2)
    {
        for child in children {
            if let Some(Value::Struct(item)) = child.unwrap_variant()
                && let Some(Value::Int32(id)) = item.first()
            {
                let label = item.get(1).and_then(|dict| hint_text(dict, "label"));
                rows.push((*id, label.unwrap_or_default()));
            }
        }
    }
    rows
}

/// The value of one item property, as text, read through `Properties.Get`.
fn item_text(client: &mut Conn, name: &str) -> Option<String> {
    let reply = call(
        client,
        &item_name(),
        "/StatusNotifierItem",
        "org.freedesktop.DBus.Properties",
        "Get",
        &[s("org.kde.StatusNotifierItem"), s(name)],
    )
    .ok()?;
    reply.body.first().and_then(text_of)
}

/// The object path held by a property, or `None` when the property is not of type `o`.
fn item_object_path(client: &mut Conn, name: &str) -> Option<String> {
    let reply = call(
        client,
        &item_name(),
        "/StatusNotifierItem",
        "org.freedesktop.DBus.Properties",
        "Get",
        &[s("org.kde.StatusNotifierItem"), s(name)],
    )
    .ok()?;
    match reply.body.first()?.unwrap_variant()? {
        Value::ObjectPath(path) => Some(path.clone()),
        _ => None,
    }
}

/// The two strings of the `ToolTip` struct `(sa(iiay)ss)`: its title and its description.
fn tooltip_texts(client: &mut Conn) -> Vec<String> {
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
    if let Some(Value::Struct(parts)) = reply.body.first().and_then(Value::unwrap_variant) {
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
        &[i(link_id), s("clicked"), variant(s("")), u(0)],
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
    conn: &mut Conn,
    dest: Option<&str>,
    path: &str,
    iface: &str,
    member: &str,
    values: &[Value],
) {
    conn.emit(dest, path, iface, member, values);
}

/// A fake notification service that answers `Notify` with id 7 and, when a test asks with a `Poke`
/// call, sends `ActionInvoked` for the id the test names, as the real service does when the person
/// chooses the action.
fn notifications_with_action(socket: PathBuf, log: Log) -> Service {
    service(socket, NOTIFICATIONS, move |conn, message| {
        match message.member.as_deref() {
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
                let id = message.u32_arg(0).unwrap_or(0);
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
fn poke(client: &mut Conn, id: u32) -> bool {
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

/// Reads one whole message from a stream, as the bus client does.
fn read_frame(conn: &mut UnixStream) -> Option<Message> {
    let mut prefix = [0u8; 16];
    conn.read_exact(&mut prefix).ok()?;
    let total = frame_len(&prefix).ok()?;
    let mut frame = prefix.to_vec();
    frame.resize(total, 0);
    conn.read_exact(&mut frame[16..]).ok()?;
    Message::decode(&frame).ok()
}

/// A bus for a tray under test that answers every method call with an empty reply. After `calls`
/// calls it sends `bad` bytes and keeps the connection open, so the tray sees a peer that breaks
/// the wire format (design 10.3).
fn misbehaving_bus(socket: PathBuf, calls: usize, bad: Vec<u8>) -> JoinHandle<()> {
    // Bound before the thread starts, so the tray never connects to a socket that is not there yet.
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a unix socket");
    thread::spawn(move || {
        let Ok((mut conn, _)) = listener.accept() else {
            return;
        };
        let _ = read_sasl_line(&mut conn);
        let _ = conn.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n");
        let _ = read_sasl_line(&mut conn);
        let mut answered = 0usize;
        while let Some(message) = read_frame(&mut conn) {
            if message.kind != Kind::MethodCall {
                continue;
            }
            let mut reply = Message::reply_to(&message, Vec::new());
            reply.serial = u32::try_from(100 + answered).unwrap_or(100);
            // A bus names itself as the sender of its replies; the tray takes no other.
            reply.sender = Some("org.freedesktop.DBus".to_owned());
            if let Ok(bytes) = reply.encode() {
                let _ = conn.write_all(&bytes);
            }
            answered += 1;
            if answered == calls {
                let _ = conn.write_all(&bad);
                thread::sleep(Duration::from_secs(10));
                return;
            }
        }
    })
}

#[test]
fn an_unknown_method_and_bad_arguments_get_real_error_replies_the_bus_delivers() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-errors");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut client, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    let unknown = call(
        &mut client,
        &item_name(),
        "/StatusNotifierItem",
        "org.kde.StatusNotifierItem",
        "NoSuchMethod",
        &[],
    )
    .expect_err("a call the item does not have is refused");
    assert!(
        unknown.contains("org.freedesktop.DBus.Error.UnknownMethod"),
        "{unknown}"
    );
    let bad_args = call(
        &mut client,
        &item_name(),
        "/MenuBar",
        "com.canonical.dbusmenu",
        "GetLayout",
        &[s("not an int")],
    )
    .expect_err("a call with the wrong arguments is refused");
    assert!(
        bad_args.contains("org.freedesktop.DBus.Error.InvalidArgs"),
        "{bad_args}"
    );
    // The same error, read by a program that is not the tray: the bus delivers it as an error
    // reply, the way `dbus-send` shows it.
    if let Ok(output) = Command::new("dbus-send")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", bus.socket.display()),
        )
        .args([
            "--print-reply",
            &format!("--dest={}", item_name()),
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem.NoSuchMethod",
        ])
        .output()
    {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("org.freedesktop.DBus.Error.UnknownMethod"),
            "dbus-send sees the error: {text}"
        );
    }
    assert_eq!(end(stop, tray), 0);
}

/// One refused call: what it is, its path, interface, member and arguments, and the error name.
struct Case(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Vec<Value>,
    &'static str,
);

/// The error name of a refused call, or the text of the reply when the call was not refused.
fn refusal(client: &mut Conn, path: &str, iface: &str, member: &str, args: &[Value]) -> String {
    match call(client, &item_name(), path, iface, member, args) {
        Ok(reply) => format!("accepted: {:?}", reply.body),
        Err(error) => error,
    }
}

#[test]
fn every_call_the_tray_cannot_serve_gets_the_error_the_protocol_names_for_it() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-error-names");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut client, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    let item = "org.kde.StatusNotifierItem";
    let menu = "com.canonical.dbusmenu";
    let props = "org.freedesktop.DBus.Properties";
    let cases: Vec<Case> = vec![
        Case(
            "an object path the tray does not have",
            "/Other",
            item,
            "Activate",
            vec![i(0), i(0)],
            "UnknownObject",
        ),
        Case(
            "an interface the object does not have",
            "/StatusNotifierItem",
            "com.example.Nope",
            "Do",
            vec![],
            "UnknownInterface",
        ),
        Case(
            "the menu's interface on the item's path",
            "/StatusNotifierItem",
            menu,
            "AboutToShow",
            vec![i(0)],
            "UnknownInterface",
        ),
        Case(
            "a method the interface does not have",
            "/MenuBar",
            menu,
            "NoSuchMethod",
            vec![],
            "UnknownMethod",
        ),
        Case(
            "Get of another interface",
            "/StatusNotifierItem",
            props,
            "Get",
            vec![s("com.example.Nope"), s("Title")],
            "UnknownInterface",
        ),
        Case(
            "Get of the menu's interface on the item's path",
            "/StatusNotifierItem",
            props,
            "Get",
            vec![s(menu), s("Version")],
            "UnknownInterface",
        ),
        Case(
            "GetAll of another interface",
            "/MenuBar",
            props,
            "GetAll",
            vec![s("com.example.Nope")],
            "UnknownInterface",
        ),
        Case(
            "Get of a property that does not exist",
            "/StatusNotifierItem",
            props,
            "Get",
            vec![s(item), s("NoSuchProperty")],
            "UnknownProperty",
        ),
        Case(
            "Set of a property of the item",
            "/StatusNotifierItem",
            props,
            "Set",
            vec![s(item), s("Title"), variant(s("x"))],
            "PropertyReadOnly",
        ),
        Case(
            "Set of a property that does not exist",
            "/StatusNotifierItem",
            props,
            "Set",
            vec![s(item), s("NoSuchProperty"), variant(s("x"))],
            "UnknownProperty",
        ),
        Case(
            "Set of another interface",
            "/StatusNotifierItem",
            props,
            "Set",
            vec![s("com.example.Nope"), s("Title"), variant(s("x"))],
            "UnknownInterface",
        ),
        Case(
            "arguments of the wrong type",
            "/StatusNotifierItem",
            item,
            "Scroll",
            vec![i(1), i(2)],
            "InvalidArgs",
        ),
    ];
    for Case(what, path, iface, member, args, name) in cases {
        let got = refusal(&mut client, path, iface, member, &args);
        assert!(
            got.contains(&format!("org.freedesktop.DBus.Error.{name}")),
            "{what}: {got}"
        );
    }
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn the_item_and_the_menu_introspect_and_the_listed_names_are_served() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-introspect");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut client, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    let introspectable = "org.freedesktop.DBus.Introspectable";
    for (path, expected) in [
        ("/StatusNotifierItem", "org.kde.StatusNotifierItem"),
        ("/MenuBar", "com.canonical.dbusmenu"),
    ] {
        let reply = call(
            &mut client,
            &item_name(),
            path,
            introspectable,
            "Introspect",
            &[],
        )
        .expect("the object introspects");
        let xml = reply.body.first().and_then(text_of).expect("a string");
        assert!(xml.contains("<node>"), "{path}");
        assert!(xml.contains(expected), "{path}: {xml}");
        assert!(xml.contains(introspectable), "{path}");
    }
    // Every property the introspection names is served by Get, and none is writable.
    let reply = call(
        &mut client,
        &item_name(),
        "/StatusNotifierItem",
        introspectable,
        "Introspect",
        &[],
    )
    .expect("introspects");
    let xml = reply.body.first().and_then(text_of).expect("a string");
    let names: Vec<&str> = xml
        .lines()
        .filter(|line| line.contains("<property "))
        .filter_map(|line| line.split("name=\"").nth(1)?.split('"').next())
        .collect();
    assert!(names.len() >= 10, "{names:?}");
    for name in names {
        assert!(
            item_text(&mut client, name).is_some()
                || call(
                    &mut client,
                    &item_name(),
                    "/StatusNotifierItem",
                    "org.freedesktop.DBus.Properties",
                    "Get",
                    &[s("org.kde.StatusNotifierItem"), s(name)],
                )
                .is_ok(),
            "{name} is named by the introspection and is served"
        );
    }
    assert!(!xml.contains("access=\"write\"") && !xml.contains("readwrite"));
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn a_peer_that_sends_an_oversized_frame_ends_the_tray_with_code_one() {
    let _guard = serial();
    let scratch = Scratch::new("tray-oversized");
    let socket = scratch.join("bus");
    // The header of a frame whose body alone is over the 128 MiB of the protocol, which no bus
    // sends: no body follows. (A frame over the cap of the tray and under that limit is one a bus
    // relays from any program; the tray passes it over, see the test of the limits below.)
    let mut bad = vec![b'l', 4, 0, 1];
    bad.extend_from_slice(&(wren_core::dbus::PROTOCOL_MAX_MESSAGE as u32 + 1).to_le_bytes());
    bad.extend_from_slice(&9u32.to_le_bytes());
    bad.extend_from_slice(&0u32.to_le_bytes());
    let fake = misbehaving_bus(socket.clone(), 2, bad);
    let (options, stop) = options(scratch.join("homexdr"), socket);
    let tray = thread::spawn(move || run(options));
    assert_eq!(
        ends_by_itself(tray, stop, Duration::from_secs(10)),
        Some(1),
        "an oversized frame is a lost bus: the tray ends with code 1 (design 5.3)"
    );
    drop(fake);
}

#[test]
fn a_peer_that_sends_a_malformed_frame_ends_the_tray_with_code_one() {
    let _guard = serial();
    let scratch = Scratch::new("tray-malformed");
    let socket = scratch.join("bus");
    // A byte order flag that is neither little-endian nor big-endian.
    let bad = b"X\x04\x00\x01\x00\x00\x00\x00\x09\x00\x00\x00\x00\x00\x00\x00".to_vec();
    let fake = misbehaving_bus(socket.clone(), 2, bad);
    let (options, stop) = options(scratch.join("homexdr"), socket);
    let tray = thread::spawn(move || run(options));
    assert_eq!(
        ends_by_itself(tray, stop, Duration::from_secs(10)),
        Some(1),
        "a malformed frame is a lost bus: the tray ends with code 1 (design 5.3)"
    );
    drop(fake);
}

/// The bytes of `message` with `signature` as its body signature and `body` as its body. The
/// message is encoded without a body, and the signature field and the body are put in by hand, so
/// that a test can send what the encoder of the tray refuses to write and a bus still relays.
fn with_raw_body(message: &Message, signature: &[u8], body: &[u8]) -> Vec<u8> {
    let mut bytes = message.encode().expect("the message without its body");
    let fields = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    bytes.truncate(16 + fields);
    while !bytes.len().is_multiple_of(8) {
        bytes.push(0);
    }
    bytes.extend_from_slice(&[8, 1, b'g', 0]);
    bytes.push(u8::try_from(signature.len()).expect("a short signature"));
    bytes.extend_from_slice(signature);
    bytes.push(0);
    let fields = u32::try_from(bytes.len() - 16).expect("a short header");
    bytes[12..16].copy_from_slice(&fields.to_le_bytes());
    while !bytes.len().is_multiple_of(8) {
        bytes.push(0);
    }
    bytes.extend_from_slice(body);
    let len = u32::try_from(body.len()).expect("a body length");
    bytes[4..8].copy_from_slice(&len.to_le_bytes());
    bytes
}

/// A byte array (`ay`) of `count` bytes, as it is on the wire at the start of a body.
fn byte_array(count: usize) -> Vec<u8> {
    let mut body = u32::try_from(count)
        .expect("a length")
        .to_le_bytes()
        .to_vec();
    body.extend(std::iter::repeat_n(1u8, count));
    body
}

/// A string (`s`) of `count` bytes, as it is on the wire at the start of a body.
fn long_string(count: usize) -> Vec<u8> {
    let mut body = byte_array(count);
    body.push(0);
    body
}

impl Conn {
    /// Sends a call to the item with a raw body, and gives the name of the error it is answered
    /// with (empty for a reply that is no error, `none` for no reply within five seconds).
    fn raw_call(&mut self, signature: &[u8], body: &[u8]) -> String {
        self.serial += 1;
        let mut call = Message::call(
            &item_name(),
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "Activate",
            Vec::new(),
        );
        call.serial = self.serial;
        let serial = call.serial;
        let bytes = with_raw_body(&call, signature, body);
        self.stream.write_all(&bytes).expect("the call is written");
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Some(reply) = self.replies.remove(&serial) {
                return reply.error_name.unwrap_or_default();
            }
            self.try_refill_once(Duration::from_millis(20));
        }
        "none".to_owned()
    }

    /// Sends a message that is no call, with a raw body.
    fn raw_send(&mut self, mut message: Message, signature: &[u8], body: &[u8]) {
        self.serial += 1;
        message.serial = self.serial;
        message.destination = Some(item_name());
        let bytes = with_raw_body(&message, signature, body);
        self.stream
            .write_all(&bytes)
            .expect("the message is written");
    }
}

#[test]
fn a_message_over_the_limits_of_the_tray_that_the_bus_relays_does_not_end_the_tray() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-limits");
    let bus = Bus::start(scratch.path());
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let (options, stop) = options(status_dir(&scratch, "icon_only"), bus.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut client, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    // Each of these is a message that the bus takes from any program of the session and hands to
    // the tray. A tray that ends on one of them can be ended by one message, again and again.
    let limits = "org.freedesktop.DBus.Error.LimitsExceeded";
    let unsupported = "org.freedesktop.DBus.Error.NotSupported";
    let mut variants = Vec::new();
    for _ in 0..20 {
        variants.extend_from_slice(&[1u8, b'v', 0]);
    }
    variants.extend_from_slice(&[1, b'y', 0, 7]);
    let megabyte = wren_core::dbus::MAX_MESSAGE;
    let calls: Vec<(&str, &[u8], Vec<u8>, &str)> = vec![
        (
            "a byte array over the array cap",
            b"ay",
            byte_array(65_537),
            limits,
        ),
        (
            "a string over the message cap",
            b"s",
            long_string(megabyte + 100_000),
            limits,
        ),
        ("a string of 8 MiB", b"s", long_string(8 * megabyte), limits),
        ("twenty variants in each other", b"v", variants, limits),
        (
            "twenty arrays in each other",
            b"aaaaaaaaaaaaaaaaaaaay",
            vec![0; 4],
            limits,
        ),
        (
            "a descriptor type and no descriptor",
            b"h",
            vec![0; 4],
            unsupported,
        ),
        (
            "a variant of a descriptor type",
            b"v",
            vec![1, b'h', 0, 0, 0, 0, 0, 0],
            unsupported,
        ),
        (
            "nine thousand values under every byte cap",
            b"ay",
            byte_array(9000),
            limits,
        ),
        (
            "a signature value that names a descriptor",
            b"g",
            vec![1, b'h', 0],
            "org.freedesktop.DBus.Error.InvalidArgs",
        ),
    ];
    for (what, signature, body, error) in calls {
        let mut sender = connect(&bus.socket);
        assert_eq!(sender.raw_call(signature, &body), error, "{what}");
        assert!(!tray.is_finished(), "the tray ended on {what}");
    }
    // The same for messages that get no answer: a signal, a reply and an error sent to the tray.
    let mut sender = connect(&bus.socket);
    let signal = Message::signal("/a", "org.a.B", "C", Vec::new());
    sender.raw_send(signal.clone(), b"ay", &byte_array(65_537));
    sender.raw_send(signal, b"s", &long_string(megabyte + 100_000));
    let mut reply = Message::new(Kind::MethodReturn);
    reply.reply_serial = Some(424_242);
    sender.raw_send(reply.clone(), b"ay", &byte_array(65_537));
    sender.raw_send(reply, b"s", &long_string(megabyte + 100_000));
    let mut error = Message::new(Kind::Error);
    error.reply_serial = Some(424_242);
    error.error_name = Some("org.a.Error".to_owned());
    sender.raw_send(error, b"s", &long_string(megabyte + 100_000));
    // The tray is still there and still answers, after all of them were read.
    assert_eq!(
        item_text(&mut client, "Id").as_deref(),
        Some("wren"),
        "the tray still serves its item"
    );
    assert_eq!(
        client.raw_call(b"ii", &[0; 8]),
        "",
        "and a call under the limits is served"
    );
    assert!(!tray.is_finished(), "the tray runs on");
    assert_eq!(end(stop, tray), 0);
}

/// A tray watcher that says no host is registered, and takes `delay` to say it, as a busy host
/// does.
fn slow_watcher(socket: PathBuf, delay: Duration) -> Service {
    service(socket, WATCHER, move |conn, message| {
        match message.member.as_deref().unwrap_or_default() {
            "RegisterStatusNotifierItem" => reply(conn, message, &[]),
            "Get" => {
                thread::sleep(delay);
                reply(conn, message, &[variant(b(false))]);
            }
            _ => {}
        }
    })
}

#[test]
fn a_forged_reply_cannot_say_that_a_tray_host_is_registered() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-forged-reply");
    let bus = Bus::start(scratch.path());
    // The real watcher is on the bus. It says that no host is registered, a little late.
    let _watch = slow_watcher(bus.socket.clone(), Duration::from_millis(300));
    let sent: Log = Arc::default();
    let _notes = notifications(bus.socket.clone(), sent.clone());
    let (options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    let tray = thread::spawn(move || run(options));
    let mut forger = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || item_text(&mut forger, "Id")
            .is_some()),
        "the tray is on the bus"
    );
    // Another program of the session, with no name on the bus. It reads the serial the tray is
    // at from any answer of the tray, makes the tray ask the watcher again, and sends "a host is
    // registered" to the serials the tray uses next, before the watcher answers. Three times,
    // well before the sign-in notice is due.
    for _ in 0..3 {
        let at = call(
            &mut forger,
            &item_name(),
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Peer",
            "Ping",
            &[],
        )
        .expect("the tray answers a ping")
        .serial;
        forger.emit(
            None,
            "/StatusNotifierWatcher",
            WATCHER,
            "StatusNotifierHostRegistered",
            &[],
        );
        let until = Instant::now() + Duration::from_millis(600);
        while Instant::now() < until {
            // The question to the bus is the next serial; the questions to the watcher follow.
            for serial in at + 2..at + 8 {
                let mut forged = Message::new(Kind::MethodReturn);
                forged.reply_serial = Some(serial);
                forged.destination = Some(item_name());
                forged.body = vec![variant(b(true))];
                forger.send(&mut forged);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    let notified = wait_for(Duration::from_secs(20), || {
        seen(&sent)
            .iter()
            .any(|seen| matches!(seen, Seen::Notified { .. }))
    });
    assert!(
        notified,
        "the watcher said that no host is registered, so the sign-in notice is sent: a forged \
         reply must not hold it back"
    );
    let Some(Seen::Notified { body, .. }) = seen(&sent)
        .into_iter()
        .find(|s| matches!(s, Seen::Notified { .. }))
    else {
        panic!("a notification");
    };
    assert!(
        body.contains(CONTACT),
        "the notice has the words of a session with no tray host: {body}"
    );
    assert_eq!(end(stop, tray), 0);
}

/// A private bus that stands for the system bus, in a folder of its own under the scratch folder.
fn system_bus(scratch: &Scratch) -> Bus {
    let dir = scratch.join("system");
    std::fs::create_dir_all(&dir).expect("a folder for the system bus");
    Bus::start(&dir)
}

/// The unique names of the other connections on the bus of `conn`.
fn other_connections(conn: &mut Conn) -> Vec<String> {
    let Ok(reply) = call(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        &[],
    ) else {
        return Vec::new();
    };
    string_array(reply.body.first())
        .into_iter()
        .filter(|name| name.starts_with(':'))
        .collect()
}

/// Sends "the computer has woken" from `conn`: once to everyone, and once to each connection
/// alone, which no rule of the receiver filters.
fn send_woken(conn: &mut Conn) {
    let args = [b(false)];
    let path = "/org/freedesktop/login1";
    let iface = "org.freedesktop.login1.Manager";
    conn.emit(None, path, iface, "PrepareForSleep", &args);
    for name in other_connections(conn) {
        conn.emit(Some(&name), path, iface, "PrepareForSleep", &args);
    }
}

#[test]
fn a_sleep_signal_of_another_user_does_not_hold_the_sign_in_notice_back() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-forged-wake");
    let bus = Bus::start(scratch.path());
    let system = system_bus(&scratch);
    // The login service is on the system bus and says nothing.
    let mut login = connect(&system.socket);
    call(
        &mut login,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        &[s("org.freedesktop.login1"), u(0)],
    )
    .expect("the login service has its name");
    let sent: Log = Arc::default();
    let _notes = notifications(bus.socket.clone(), sent.clone());
    let (mut options, stop) = options(
        status_dir(&scratch, "notify_and_report"),
        bus.socket.clone(),
    );
    options.system_bus_path = Some(system.socket.clone());
    // Another user of the computer is on the system bus too, and says "the computer has woken"
    // twice a second. Each wake starts the timer of the sign-in notice again (design 4.4), so a
    // tray that believes these never sends the notice.
    let halt = Arc::new(AtomicBool::new(false));
    let flag = halt.clone();
    let socket = system.socket.clone();
    let forger = thread::spawn(move || {
        let mut conn = connect(&socket);
        while !flag.load(Ordering::SeqCst) {
            send_woken(&mut conn);
            thread::sleep(Duration::from_millis(500));
        }
    });
    let tray = thread::spawn(move || run(options));
    let notified = wait_for(Duration::from_secs(20), || {
        seen(&sent)
            .iter()
            .any(|seen| matches!(seen, Seen::Notified { .. }))
    });
    halt.store(true, Ordering::SeqCst);
    let _ = forger.join();
    assert!(
        notified,
        "the sign-in notice is sent although another user keeps saying that the computer woke"
    );
    assert_eq!(end(stop, tray), 0);
}

/// The contact line the menu shows now (the row after the status row), if the menu has it.
fn menu_has(client: &mut Conn, words: &str) -> bool {
    menu_labels(client).iter().any(|(_, label)| label == words)
}

#[test]
fn the_sleep_signal_of_the_login_service_makes_the_tray_read_at_once_and_a_forged_one_does_not() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-wake");
    let bus = Bus::start(scratch.path());
    let system = system_bus(&scratch);
    let mut login = connect(&system.socket);
    call(
        &mut login,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        &[s("org.freedesktop.login1"), u(0)],
    )
    .expect("the login service has its name");
    let _watch = watcher(bus.socket.clone(), true, Arc::default());
    let status = status_dir(&scratch, "icon_only");
    let (mut options, stop) = options(status.clone(), bus.socket.clone());
    options.system_bus_path = Some(system.socket.clone());
    let tray = thread::spawn(move || run(options));
    let mut client = connect(&bus.socket);
    assert!(
        wait_for(Duration::from_secs(10), || menu_has(&mut client, CONTACT)),
        "the menu shows the contact line of the first read"
    );
    // The status file changes. The tray reads it again at its next poll, half a minute away.
    let changed = "Ask the other admin";
    let json = std::fs::read_to_string(status.join("notice.json"))
        .expect("the status file")
        .replace(CONTACT, changed);
    wren_testwriter::write_status(&status, json.as_bytes(), 0o755, 0o644, 0)
        .expect("the status file is written again");
    // Another user says "the computer has woken": nothing is read.
    let mut forger = connect(&system.socket);
    for _ in 0..4 {
        send_woken(&mut forger);
        thread::sleep(Duration::from_millis(500));
    }
    assert!(
        menu_has(&mut client, CONTACT) && !menu_has(&mut client, changed),
        "a sleep signal that is not the login service's makes the tray do nothing"
    );
    // The login service says it: the tray reads at once.
    send_woken(&mut login);
    assert!(
        wait_for(Duration::from_secs(8), || menu_has(&mut client, changed)),
        "the login service's own signal makes the tray read at once (design 4.4)"
    );
    assert_eq!(end(stop, tray), 0);
}

#[test]
fn a_burst_of_choices_of_the_link_row_opens_the_link_once() {
    let _guard = serial();
    if !is_root() {
        eprintln!("skipped: the status file must be owned by root (design 4.1)");
        return;
    }
    let scratch = Scratch::new("tray-open-burst");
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
    let choose = |client: &mut Conn| {
        call(
            client,
            &item_name(),
            "/MenuBar",
            "com.canonical.dbusmenu",
            "Event",
            &[i(link_id), s("clicked"), variant(s("")), u(0)],
        )
        .is_ok()
    };
    let opens = |log: &Log| {
        seen(log)
            .iter()
            .filter(|seen| matches!(seen, Seen::Opened(_)))
            .count()
    };
    // What any program of the session can send: the same choice, many times in a moment. Every
    // one is answered; the link opens once.
    let started = Instant::now();
    for _ in 0..40 {
        assert!(choose(&mut client), "each choice is answered");
    }
    assert!(
        started.elapsed() < OPEN_EVERY,
        "the burst is over before the wait is: {:?}",
        started.elapsed()
    );
    assert!(wait_for(Duration::from_secs(5), || opens(&opened) >= 1));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        opens(&opened),
        1,
        "forty choices in a moment open the link once"
    );
    // A choice after the wait opens it again: the limit holds nobody back for long.
    thread::sleep(OPEN_EVERY);
    assert!(choose(&mut client));
    assert!(
        wait_for(Duration::from_secs(5), || opens(&opened) == 2),
        "a later choice opens the link again: {}",
        opens(&opened)
    );
    assert_eq!(end(stop, tray), 0);
}
