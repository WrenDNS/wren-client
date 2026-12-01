// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's D-Bus client (design sections 3.4, 3.5 and 10.1): one connection to the session bus,
//! method calls with a deadline and replies matched by serial, the answers the tray gives to the
//! calls it serves (real error replies included), signals, and the bus rules. The wire format and
//! the authentication lines are in `wren_core::dbus`; this module moves the bytes.
//!
//! The transport is a `std` unix stream, nothing else: no socket crate and no network socket.
//! Abstract addresses use std's Linux extension. The connection is made on a thread with a
//! deadline of [`CONNECT_TIMEOUT`]; every later read and write has a deadline of its own, and a
//! connection that cannot finish a message is lost. A lost connection ends the tray (design 5.3).

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub use wren_core::dbus::Value;
use wren_core::dbus::sasl::{self, ServerLine};
use wren_core::dbus::{Kind, Message, frame_len};
use wren_core::linux_tray::{BusAddress, bus_peer_ok, session_bus_address};

use crate::system::effective_uid;

/// What went wrong with a bus operation. The text is for the code that reads it, never for a
/// person; it holds no content of a status file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusError(pub &'static str);

/// The answer of a method call: the reply message, or the error the bus or the peer gave.
pub type CallResult = Result<Message, BusError>;

/// How long one call may wait for its reply, and how long one send may take, in total.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the whole connection to a bus may take: the socket, the authentication and the hello.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The most signals and method calls held for the tray's loop. A message past this is dropped, or,
/// for a call, answered with an error at once, so memory does not grow with what a peer sends.
pub const MAX_QUEUE: usize = 64;

/// The largest message (header included) that is kept for the tray's loop, as a call or a signal.
/// The calls the tray serves and the signals it asks for are far smaller; a larger one is answered
/// with an error (a call) or dropped (a signal), so the queues hold at most [`MAX_QUEUE`] times
/// this much, not [`wren_core::dbus::MAX_MESSAGE`] times.
pub const MAX_KEPT: usize = 64 * 1024;

/// The flag of a method call whose sender wants no reply (`NO_REPLY_EXPECTED`). No reply or error
/// reply is sent for such a call.
const NO_REPLY_EXPECTED: u8 = 0x1;

/// How long a message may stay partial while the bus sends nothing more. A bus that stops in the
/// middle of a message is as lost as one that closes.
pub const STALL_LIMIT: Duration = Duration::from_secs(2);

const BUS_NAME: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const BUS_IFACE: &str = "org.freedesktop.DBus";
/// The default system bus socket when the environment names none.
const SYSTEM_SOCKET: &str = "/var/run/dbus/system_bus_socket";

/// One connection to a bus.
pub struct Bus {
    stream: UnixStream,
    /// Bytes read from the bus that do not yet make a whole message.
    inbuf: Vec<u8>,
    /// The serial of the last message sent.
    serial: u32,
    /// The serial of the call waiting for its reply, if one is waiting.
    awaited: Option<u32>,
    /// The reply to the call waiting, once it has arrived.
    answer: Option<Message>,
    /// Method calls addressed to this connection, not yet taken.
    calls: VecDeque<Message>,
    /// Signals this connection is subscribed to, not yet taken.
    signals: VecDeque<Message>,
    /// When bytes last came in from the bus. A message that stays partial for [`STALL_LIMIT`] after
    /// this loses the connection.
    progress: Instant,
    /// Set when the connection can carry no more messages: the bus closed it, sent bytes that are
    /// no message, or took only part of a message within the deadline.
    lost: bool,
}

impl std::fmt::Debug for Bus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bus")
    }
}

impl Bus {
    /// Connects to the bus at `path`, or to the session bus named by `DBUS_SESSION_BUS_ADDRESS`
    /// when `path` is `None`.
    pub fn connect(path: Option<&Path>) -> Result<Self, BusError> {
        match path {
            Some(path) => {
                let addr = SocketAddr::from_pathname(path).map_err(|_| BusError("bus-address"))?;
                Self::open(addr, true)
            }
            None => {
                let value = std::env::var("DBUS_SESSION_BUS_ADDRESS")
                    .map_err(|_| BusError("bus-address"))?;
                Self::connect_address(&value)
            }
        }
    }

    /// Connects to the session bus that `value` names, in the form of `DBUS_SESSION_BUS_ADDRESS`.
    /// Only a unix socket is an address here (`wren_core::linux_tray::session_bus_address`): a value
    /// that names a network socket or a program to start is refused before anything is opened.
    pub fn connect_address(value: &str) -> Result<Self, BusError> {
        let addr = match session_bus_address(value) {
            Some(BusAddress::Path(bytes)) => {
                SocketAddr::from_pathname(Path::new(OsStr::from_bytes(&bytes)))
            }
            Some(BusAddress::Abstract(bytes)) => SocketAddr::from_abstract_name(&bytes),
            None => return Err(BusError("bus-address")),
        };
        Self::open(addr.map_err(|_| BusError("bus-address"))?, true)
    }

    /// Connects to the system bus, or fails when there is none.
    pub fn system() -> Result<Self, BusError> {
        let path = match std::env::var("DBUS_SYSTEM_BUS_ADDRESS") {
            Ok(value) => match session_bus_address(&value) {
                Some(BusAddress::Path(bytes)) => Path::new(OsStr::from_bytes(&bytes)).to_path_buf(),
                _ => return Err(BusError("system-bus")),
            },
            Err(_) => Path::new(SYSTEM_SOCKET).to_path_buf(),
        };
        // The system bus is not this user's: its socket has a fixed path that only root can make.
        let addr = SocketAddr::from_pathname(path).map_err(|_| BusError("system-bus"))?;
        Self::open(addr, false).map_err(|_| BusError("system-bus"))
    }

    /// Connects to the bus at `addr` within [`CONNECT_TIMEOUT`]. A peer that takes the connection
    /// and never answers leaves its thread in a read with a deadline; this caller goes on without
    /// it, and the thread ends when its deadline does.
    fn open(addr: SocketAddr, own_user: bool) -> Result<Self, BusError> {
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(handshake(&addr, own_user, CONNECT_TIMEOUT));
        });
        wait.recv_timeout(CONNECT_TIMEOUT)
            .map_err(|_| BusError("bus-connect"))?
    }

    /// Whether the connection is of no more use (see the field). The tray then ends: without its
    /// bus it has no icon and can send no notification (design 5.3).
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Subscribes to the signals that match `rule` (`org.freedesktop.DBus.AddMatch`).
    pub fn add_match(&mut self, rule: &str) -> Result<(), BusError> {
        self.call(BUS_NAME, BUS_PATH, BUS_IFACE, "AddMatch", &[s(rule)])
            .map(|_| ())
    }

    /// Asks the bus for a well-known name without queueing (`DBUS_NAME_FLAG_DO_NOT_QUEUE`). `true`
    /// when the name is ours.
    pub fn request_name(&mut self, name: &str) -> Result<bool, BusError> {
        const DO_NOT_QUEUE: u32 = 0x4;
        const PRIMARY_OWNER: u32 = 1;
        const ALREADY_OWNER: u32 = 4;
        let reply = self.call(
            BUS_NAME,
            BUS_PATH,
            BUS_IFACE,
            "RequestName",
            &[s(name), u(DO_NOT_QUEUE)],
        )?;
        let code = reply.u32_arg(0).ok_or(BusError("reply"))?;
        Ok(code == PRIMARY_OWNER || code == ALREADY_OWNER)
    }

    /// Makes a method call to `dest` and returns the reply, or the error. The call waits at most
    /// [`CALL_TIMEOUT`] for its reply; a reply to another serial is dropped.
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Value],
    ) -> CallResult {
        let deadline = Instant::now() + CALL_TIMEOUT;
        let mut msg = Message::call(dest, path, iface, member, args.to_vec());
        msg.serial = self.next_serial();
        let serial = msg.serial;
        self.send_until(&msg, deadline)?;
        self.awaited = Some(serial);
        self.answer = None;
        let outcome = loop {
            if let Some(reply) = self.answer.take() {
                break Ok(reply);
            }
            if self.lost || Instant::now() >= deadline {
                break Err(BusError("no-reply"));
            }
            self.read_until(deadline);
        };
        self.awaited = None;
        match outcome {
            Ok(reply) if reply.kind == Kind::Error => Err(BusError("error-reply")),
            other => other,
        }
    }

    /// Reads a boolean property through `org.freedesktop.DBus.Properties.Get`. `None` when the
    /// call fails or the value is not a boolean.
    pub fn get_bool_property(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        name: &str,
    ) -> Option<bool> {
        let reply = self
            .call(
                dest,
                path,
                "org.freedesktop.DBus.Properties",
                "Get",
                &[s(iface), s(name)],
            )
            .ok()?;
        reply.body.first()?.unwrap_variant()?.as_bool()
    }

    /// Sends the answer with the given values to a method call. A reply that cannot be built or
    /// written is dropped: the caller of the call then times out, and nothing else depends on it.
    pub fn reply(&mut self, call: &Message, values: &[Value]) {
        if call.flags & NO_REPLY_EXPECTED != 0 {
            return;
        }
        let reply = Message::reply_to(call, values.to_vec());
        self.send_best_effort(reply);
    }

    /// Answers a method call the tray does not serve with a real D-Bus error reply, named `name`
    /// (for example `org.freedesktop.DBus.Error.UnknownMethod`). The caller of the call gets the
    /// error at once; nothing waits for it.
    pub fn reply_error(&mut self, call: &Message, name: &str) {
        if call.flags & NO_REPLY_EXPECTED != 0 {
            return;
        }
        let reply = Message::error_to(call, name, "the tray does not serve this call");
        self.send_best_effort(reply);
    }

    /// Emits a signal from `path` of `iface` with the given values.
    pub fn signal(&mut self, path: &str, iface: &str, member: &str, values: &[Value]) {
        let msg = Message::signal(path, iface, member, values.to_vec());
        self.send_best_effort(msg);
    }

    /// Reads whatever the bus has for this connection, for at most `wait`. Messages are then taken
    /// with [`Bus::next_call`] and [`Bus::next_signal`]. Complete messages already read are
    /// handled first.
    pub fn pump(&mut self, wait: Duration) {
        self.parse();
        if !self.lost {
            self.read_until(Instant::now() + wait);
        }
    }

    /// The next method call addressed to this connection, if one has arrived.
    pub fn next_call(&mut self) -> Option<Message> {
        self.calls.pop_front()
    }

    /// The next signal this connection is subscribed to, if one has arrived.
    pub fn next_signal(&mut self) -> Option<Message> {
        self.signals.pop_front()
    }

    /// The next serial for a message this connection sends. Serial zero is never used.
    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        self.serial
    }

    /// The socket of the connection, for the close-on-exec check of the tests.
    #[cfg(test)]
    fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    /// Encodes and writes a message within `deadline`. A write that stops part way leaves the
    /// bus unusable, so the connection is lost.
    fn send_until(&mut self, msg: &Message, deadline: Instant) -> Result<(), BusError> {
        let bytes = msg.encode().map_err(|_| BusError("marshal"))?;
        let mut rest: &[u8] = &bytes;
        while !rest.is_empty() {
            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or(BusError("send"))?;
            self.stream
                .set_write_timeout(Some(left))
                .map_err(|_| BusError("send"))?;
            match self.stream.write(rest) {
                Ok(0) => break,
                Ok(sent) => rest = rest.get(sent..).unwrap_or_default(),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if rest.is_empty() {
            Ok(())
        } else {
            if rest.len() < bytes.len() {
                self.lost = true;
            }
            Err(BusError("send"))
        }
    }

    /// Sends one message with its own deadline, best effort.
    fn send_best_effort(&mut self, mut msg: Message) {
        msg.serial = self.next_serial();
        let deadline = Instant::now() + CALL_TIMEOUT;
        let _ = self.send_until(&msg, deadline);
    }

    /// Reads from the bus once, within `deadline`, and handles the complete messages read.
    fn read_until(&mut self, deadline: Instant) {
        if self.lost {
            return;
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        if self.stream.set_read_timeout(Some(wait)).is_err() {
            self.lost = true;
            return;
        }
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => self.lost = true,
            Ok(count) => {
                if let Some(bytes) = chunk.get(..count) {
                    self.inbuf.extend_from_slice(bytes);
                }
                self.progress = Instant::now();
                self.parse();
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                if !self.inbuf.is_empty() && self.progress.elapsed() > STALL_LIMIT {
                    self.lost_now();
                }
            }
            Err(_) => self.lost = true,
        }
    }

    /// Takes each complete message out of the read buffer and routes it. A frame that is no
    /// message, or is over the size cap, loses the connection before its body is read.
    fn parse(&mut self) {
        while !self.lost && self.inbuf.len() >= 16 {
            let Ok(total) = frame_len(&self.inbuf) else {
                self.lost_now();
                return;
            };
            if self.inbuf.len() < total {
                return;
            }
            let frame: Vec<u8> = self.inbuf.drain(..total).collect();
            match Message::decode(&frame) {
                Ok(msg) => self.route(msg, total),
                Err(_) => self.lost_now(),
            }
        }
    }

    fn lost_now(&mut self) {
        self.lost = true;
        self.inbuf.clear();
    }

    /// Routes one message. A reply is kept only for the call that waits for it; any other reply is
    /// dropped. Calls and signals of at most [`MAX_KEPT`] bytes are queued up to [`MAX_QUEUE`].
    fn route(&mut self, msg: Message, size: usize) {
        match msg.kind {
            Kind::MethodReturn | Kind::Error => {
                if self.awaited.is_some()
                    && msg.reply_serial == self.awaited
                    && self.answer.is_none()
                {
                    self.answer = Some(msg);
                }
            }
            Kind::MethodCall => {
                if self.calls.len() < MAX_QUEUE && size <= MAX_KEPT {
                    self.calls.push_back(msg);
                } else {
                    if msg.flags & NO_REPLY_EXPECTED != 0 {
                        return;
                    }
                    let refused = Message::error_to(
                        &msg,
                        "org.freedesktop.DBus.Error.LimitsExceeded",
                        "the tray is busy",
                    );
                    self.send_best_effort(refused);
                }
            }
            Kind::Signal => {
                if self.signals.len() < MAX_QUEUE && size <= MAX_KEPT {
                    self.signals.push_back(msg);
                }
            }
        }
    }
}

/// Connects to `addr`, authenticates with the user's own id (the bus must be this user's when
/// `own_user`), and sends the hello. The conversation of the authentication has `limit` in all, not
/// per read, so a peer that sends one byte at a time cannot keep the thread; the hello has the
/// deadline of a call.
fn handshake(addr: &SocketAddr, own_user: bool, limit: Duration) -> Result<Bus, BusError> {
    let deadline = Instant::now() + limit;
    let mut stream = UnixStream::connect_addr(addr).map_err(|_| BusError("bus-connect"))?;
    if own_user && !bus_peer_ok(peer_uid(stream.as_raw_fd()), effective_uid()) {
        return Err(BusError("bus-owner"));
    }
    authenticate(&mut stream, effective_uid(), deadline)?;
    let mut bus = Bus {
        stream,
        inbuf: Vec::new(),
        serial: 0,
        awaited: None,
        answer: None,
        calls: VecDeque::new(),
        signals: VecDeque::new(),
        progress: Instant::now(),
        lost: false,
    };
    bus.call(BUS_NAME, BUS_PATH, BUS_IFACE, "Hello", &[])?;
    Ok(bus)
}

/// The authentication conversation: the EXTERNAL mechanism with the user id, one line at a time
/// (every line is bounded), then BEGIN, all within `deadline`. Nothing after `OK` is read, so no
/// message is consumed.
fn authenticate(stream: &mut UnixStream, uid: u32, deadline: Instant) -> Result<(), BusError> {
    set_timeouts(stream, deadline)?;
    stream
        .write_all(&sasl::auth_external_line(uid))
        .map_err(|_| BusError("bus-auth"))?;
    let line = read_line(stream, deadline)?;
    match sasl::parse_line(&line) {
        Ok(ServerLine::Ok(_)) => {}
        _ => return Err(BusError("bus-auth")),
    }
    stream
        .write_all(sasl::BEGIN_LINE)
        .map_err(|_| BusError("bus-auth"))
}

/// Sets the read and write deadlines of a socket to what is left until `deadline`. Fails when
/// nothing is left.
fn set_timeouts(stream: &UnixStream, deadline: Instant) -> Result<(), BusError> {
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(BusError("bus-auth"))?;
    stream
        .set_read_timeout(Some(left))
        .and_then(|()| stream.set_write_timeout(Some(left)))
        .map_err(|_| BusError("bus-socket"))
}

/// Reads one line, one byte at a time so that nothing past it is taken, up to the line limit and
/// up to `deadline` for the whole line.
fn read_line(stream: &mut UnixStream, deadline: Instant) -> Result<Vec<u8>, BusError> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if line.len() > sasl::MAX_LINE {
            return Err(BusError("bus-auth"));
        }
        set_timeouts(stream, deadline)?;
        stream
            .read_exact(&mut byte)
            .map_err(|_| BusError("bus-auth"))?;
        line.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(line);
        }
    }
}

/// Whether a socket is marked to be closed in a program this process starts. std opens its
/// sockets with the mark already set; the test checks it on the bus socket.
#[cfg(test)]
fn close_on_exec_is_set(fd: RawFd) -> bool {
    // SAFETY: `fcntl` with `F_GETFD` takes a descriptor number and touches no memory.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    flags >= 0 && flags & libc::FD_CLOEXEC != 0
}

/// The user of the process at the other end of a unix socket (`SO_PEERCRED`: the one that made the
/// listening socket). `None` when the system gives no answer.
fn peer_uid(fd: RawFd) -> Option<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    let mut len = libc::socklen_t::try_from(size_of::<libc::ucred>()).ok()?;
    // SAFETY: `cred` is valid for a write of `len` bytes, which is its size, and `len` is valid for
    // a read and a write. Both live for the call.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    (rc == 0 && usize::try_from(len).ok() == Some(size_of::<libc::ucred>())).then_some(cred.uid)
}

/// A string value.
pub fn s(text: &str) -> Value {
    Value::string(text)
}

/// An object path value (`o`).
pub fn object_path(path: &str) -> Value {
    Value::ObjectPath(path.to_owned())
}

/// A boolean value.
pub fn b(flag: bool) -> Value {
    Value::Bool(flag)
}

/// An unsigned 32-bit value.
pub fn u(number: u32) -> Value {
    Value::Uint32(number)
}

/// A byte.
pub fn byte(value: u8) -> Value {
    Value::Byte(value)
}

/// A signed 32-bit value.
pub fn i(number: i32) -> Value {
    Value::Int32(number)
}

/// A value inside a variant (`v`).
pub fn variant(value: Value) -> Value {
    Value::Variant(Box::new(value))
}

/// A struct of values (`(...)`).
pub fn structure(values: Vec<Value>) -> Value {
    Value::Struct(values)
}

/// A dictionary of string keys to values of the given value signature (`a{s?}`).
pub fn dict(value_sig: &str, entries: Vec<(String, Value)>) -> Result<Value, BusError> {
    let items = entries
        .into_iter()
        .map(|(key, value)| Value::DictEntry(Box::new(Value::string(&key)), Box::new(value)))
        .collect();
    array(&format!("{{s{value_sig}}}"), items)
}

/// An array of values of the given element signature (`a?`).
pub fn array(element_sig: &str, values: Vec<Value>) -> Result<Value, BusError> {
    Value::array(element_sig, values).map_err(|_| BusError("marshal"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A private session bus, ended when the test ends. `None` when `dbus-daemon` is not installed.
    struct Daemon {
        child: Child,
        socket: std::path::PathBuf,
    }

    impl Daemon {
        fn start() -> Option<Self> {
            // The tests of this module run at the same time: each bus has a folder of its own.
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let n = COUNT.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("wren-bus-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).ok()?;
            let socket = dir.join("bus");
            let child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile"])
                .arg(format!("--address=unix:path={}", socket.display()))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let daemon = Self { child, socket };
            let limit = Instant::now() + Duration::from_secs(10);
            while !daemon.socket.exists() && Instant::now() < limit {
                thread::sleep(Duration::from_millis(20));
            }
            Some(daemon)
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            if let Ok(pid) = i32::try_from(self.child.id()) {
                // A stopped process cannot take SIGKILL's work until it is continued.
                // SAFETY: `kill` takes two integers and touches no memory of this process.
                unsafe { libc::kill(pid, libc::SIGCONT) };
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(dir) = self.socket.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// A fake bus on a socket of its own: it accepts one client, authenticates it, answers its
    /// hello, and then hands the connection to `script`. The folder is removed by the caller.
    fn fake_bus(
        name: &str,
        script: impl FnOnce(UnixStream) + Send + 'static,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("wren-fake-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder for the fake bus");
        let socket = dir.join("bus");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a unix socket");
        thread::spawn(move || {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let _ = read_line(&mut conn, Instant::now() + Duration::from_secs(5));
            let _ = conn.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n");
            let _ = read_line(&mut conn, Instant::now() + Duration::from_secs(5));
            let Ok(hello) = read_message(&mut conn) else {
                return;
            };
            let mut answer = Message::reply_to(&hello, vec![s(":1.1")]);
            answer.serial = 1;
            if let Ok(bytes) = answer.encode() {
                let _ = conn.write_all(&bytes);
            }
            script(conn);
        });
        (dir, socket)
    }

    /// Reads one whole message from a stream, as the client does.
    fn read_message(conn: &mut UnixStream) -> Result<Message, BusError> {
        let mut prefix = [0u8; 16];
        conn.read_exact(&mut prefix).map_err(|_| BusError("read"))?;
        let total = frame_len(&prefix).map_err(|_| BusError("frame"))?;
        let mut frame = prefix.to_vec();
        frame.resize(total, 0);
        conn.read_exact(&mut frame[16..])
            .map_err(|_| BusError("read"))?;
        Message::decode(&frame).map_err(|_| BusError("decode"))
    }

    #[test]
    fn an_address_that_is_no_unix_socket_is_refused_and_nothing_is_started() {
        let dir = std::env::temp_dir().join(format!("wren-bus-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder for the test");
        let marker = dir.join("started");
        let script = dir.join("run.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display()))
            .expect("the script");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("the script can be run");
        }
        let started = Instant::now();
        for address in [
            format!("unixexec:path={}", script.display()),
            format!(
                "unixexec:path=/bin/sh,argv1=-c,argv2=touch {}",
                marker.display()
            ),
            "autolaunch:".to_owned(),
            "launchd:env=DBUS_LAUNCHD_SESSION_BUS_SOCKET".to_owned(),
            "systemd:".to_owned(),
            "tcp:host=127.0.0.1,port=1".to_owned(),
            "nonce-tcp:host=127.0.0.1,port=1,noncefile=/nonexistent".to_owned(),
            String::new(),
        ] {
            assert_eq!(
                Bus::connect_address(&address).err(),
                Some(BusError("bus-address")),
                "{address:?}"
            );
        }
        thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "no program was started for an address");
        assert!(started.elapsed() < Duration::from_secs(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_address_of_the_usual_form_reaches_the_bus_and_its_socket_closes_on_exec() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let address = format!("unix:path={},guid=00", daemon.socket.display());
        let bus = Bus::connect_address(&address).expect("connects by the address text");
        assert!(
            close_on_exec_is_set(bus.fd()),
            "the bus socket would stay open in a program the tray starts"
        );
        assert!(!bus.is_lost());
    }

    #[test]
    fn a_wait_of_zero_still_reads_what_has_arrived() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let mut reader = Bus::connect(Some(&daemon.socket)).expect("connects to the private bus");
        reader
            .add_match("type='signal',interface='test.Wren'")
            .expect("the rule is taken");
        let mut sender = Bus::connect(Some(&daemon.socket)).expect("connects to the private bus");
        sender.signal("/test", "test.Wren", "Hello", &[]);
        let limit = Instant::now() + Duration::from_secs(5);
        let mut heard = false;
        while !heard && Instant::now() < limit {
            reader.pump(Duration::ZERO);
            while let Some(signal) = reader.next_signal() {
                heard |= signal.member.as_deref() == Some("Hello");
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(heard, "a signal is read with a wait of zero");
        assert!(
            !reader.is_lost(),
            "nothing to read is not a lost connection"
        );
    }

    #[test]
    fn a_bus_that_goes_away_is_a_lost_connection() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let mut bus = Bus::connect(Some(&daemon.socket)).expect("connects to the private bus");
        bus.pump(Duration::from_millis(50));
        assert!(!bus.is_lost());
        drop(daemon);
        let limit = Instant::now() + Duration::from_secs(5);
        while !bus.is_lost() && Instant::now() < limit {
            bus.pump(Duration::from_millis(20));
        }
        assert!(bus.is_lost(), "a closed bus is seen as lost");
    }

    #[test]
    fn a_bus_that_stops_reading_cannot_hold_a_call_past_its_deadline() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let mut bus = Bus::connect(Some(&daemon.socket)).expect("connects to the private bus");
        let Ok(pid) = i32::try_from(daemon.child.id()) else {
            return;
        };
        // SAFETY: `kill` takes two integers and touches no memory of this process.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        // More bytes than a unix socket buffers, so the write cannot finish while nobody reads.
        let big = "x".repeat(900 * 1024);
        let worker = thread::spawn(move || {
            let started = Instant::now();
            let result = bus.call(BUS_NAME, BUS_PATH, BUS_IFACE, "NameHasOwner", &[s(&big)]);
            (result.is_err(), started.elapsed())
        });
        let limit = Instant::now() + Duration::from_secs(20);
        while !worker.is_finished() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            worker.is_finished(),
            "the call is still blocked in its write after 20 s"
        );
        let (failed, took) = worker.join().expect("the worker ends");
        assert!(failed, "a call to a bus that does not read fails");
        assert!(took < Duration::from_secs(10), "it failed in {took:?}");
    }

    #[test]
    fn a_peer_that_sends_an_oversized_frame_loses_the_connection() {
        let (dir, socket) = fake_bus("oversized", |mut conn| {
            // The header of a frame whose body alone is over the cap; no body follows.
            let mut prefix = vec![b'l', 4, 0, 1];
            prefix.extend_from_slice(&(wren_core::dbus::MAX_MESSAGE as u32).to_le_bytes());
            prefix.extend_from_slice(&7u32.to_le_bytes());
            prefix.extend_from_slice(&0u32.to_le_bytes());
            let _ = conn.write_all(&prefix);
            thread::sleep(Duration::from_secs(5));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let limit = Instant::now() + Duration::from_secs(5);
        while !bus.is_lost() && Instant::now() < limit {
            bus.pump(Duration::from_millis(20));
        }
        assert!(
            bus.is_lost(),
            "an oversized frame loses the connection at once"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_peer_that_sends_a_malformed_frame_loses_the_connection() {
        let (dir, socket) = fake_bus("malformed", |mut conn| {
            // A byte order flag that is neither `l` nor `B`.
            let _ =
                conn.write_all(b"X\x04\x00\x01\x00\x00\x00\x00\x07\x00\x00\x00\x00\x00\x00\x00");
            thread::sleep(Duration::from_secs(5));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let limit = Instant::now() + Duration::from_secs(5);
        while !bus.is_lost() && Instant::now() < limit {
            bus.pump(Duration::from_millis(20));
        }
        assert!(bus.is_lost(), "a malformed frame loses the connection");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flood_of_replies_nobody_waits_for_does_not_grow_the_queues() {
        let (dir, socket) = fake_bus("flood", |mut conn| {
            // Replies to serials no call waits for, then signals, more than the queue holds.
            for serial in 0..5000u32 {
                let mut reply = Message::new(Kind::MethodReturn);
                reply.serial = 100 + serial;
                reply.reply_serial = Some(9_000_000);
                reply.body = vec![Value::Uint32(serial)];
                if let Ok(bytes) = reply.encode() {
                    let _ = conn.write_all(&bytes);
                }
            }
            for serial in 0..5000u32 {
                let mut signal = Message::signal("/a", "org.a.B", "C", vec![Value::Uint32(serial)]);
                signal.serial = 6000 + serial;
                if let Ok(bytes) = signal.encode() {
                    let _ = conn.write_all(&bytes);
                }
            }
            thread::sleep(Duration::from_secs(5));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let limit = Instant::now() + Duration::from_secs(4);
        while Instant::now() < limit && !bus.is_lost() {
            bus.pump(Duration::from_millis(5));
            assert!(bus.signals.len() <= MAX_QUEUE, "the signal queue is capped");
            assert!(bus.calls.len() <= MAX_QUEUE, "the call queue is capped");
            assert!(
                bus.inbuf.len() <= wren_core::dbus::MAX_MESSAGE + 4096,
                "the read buffer is capped"
            );
        }
        assert!(
            !bus.is_lost(),
            "a flood of valid messages is not a malformed peer"
        );
        assert!(
            bus.answer.is_none(),
            "no reply is kept for a call nobody made"
        );
        assert_eq!(
            bus.signals.len(),
            MAX_QUEUE,
            "the queue holds what it may and no more"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_peer_that_trickles_the_authentication_is_cut_at_the_deadline() {
        let dir = std::env::temp_dir().join(format!("wren-trickle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder for the test");
        let socket = dir.join("bus");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a unix socket");
        thread::spawn(move || {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            // One byte every 100 ms and never a line end: each read alone would not time out.
            for _ in 0..40 {
                if conn.write_all(b"x").is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        let addr = SocketAddr::from_pathname(&socket).expect("an address");
        let (done, wait) = mpsc::channel();
        let started = Instant::now();
        thread::spawn(move || {
            let _ = done.send(handshake(&addr, false, Duration::from_millis(800)).err());
        });
        let outcome = wait.recv_timeout(Duration::from_secs(10));
        assert_eq!(
            outcome,
            Ok(Some(BusError("bus-auth"))),
            "the conversation is refused at its deadline"
        );
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "the whole conversation has the deadline, not each read: {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_message_that_stays_partial_loses_the_connection() {
        let (dir, socket) = fake_bus("partial", |mut conn| {
            // The header of a signal with a 100 byte body, and 10 bytes of the body. Then nothing.
            let mut part = vec![b'l', 4, 0, 1];
            part.extend_from_slice(&100u32.to_le_bytes());
            part.extend_from_slice(&5u32.to_le_bytes());
            part.extend_from_slice(&0u32.to_le_bytes());
            part.extend_from_slice(&[0u8; 10]);
            let _ = conn.write_all(&part);
            thread::sleep(Duration::from_secs(8));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let started = Instant::now();
        while !bus.is_lost() && started.elapsed() < Duration::from_secs(6) {
            bus.pump(Duration::from_millis(20));
        }
        assert!(
            bus.is_lost(),
            "a bus that stops in the middle of a message is lost"
        );
        assert!(
            started.elapsed() >= STALL_LIMIT,
            "a slow message is given its time"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_message_that_arrives_in_slow_pieces_is_not_a_stall() {
        let (dir, socket) = fake_bus("slow", |mut conn| {
            let mut signal = Message::signal("/a", "org.a.B", "C", vec![Value::Uint32(7)]);
            signal.serial = 9;
            let bytes = signal.encode().expect("a signal");
            // A byte every 40 ms: longer in all than the stall limit, never idle for it.
            for byte in bytes {
                if conn.write_all(&[byte]).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(40));
            }
            thread::sleep(Duration::from_secs(2));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let started = Instant::now();
        let mut heard = false;
        while !heard && started.elapsed() < Duration::from_secs(20) && !bus.is_lost() {
            bus.pump(Duration::from_millis(20));
            heard = bus.next_signal().is_some();
        }
        assert!(heard, "a message in slow pieces arrives whole");
        assert!(!bus.is_lost());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_that_wants_no_reply_gets_none_and_the_next_call_gets_its_answer() {
        let (tx, rx) = mpsc::channel();
        let (dir, socket) = fake_bus("noreply", move |mut conn| {
            let mut quiet = Message::call("org.a.B", "/x", "org.a.B", "Quiet", Vec::new());
            quiet.flags = NO_REPLY_EXPECTED;
            quiet.serial = 7;
            let mut loud = Message::call("org.a.B", "/x", "org.a.B", "Loud", Vec::new());
            loud.serial = 8;
            for call in [&quiet, &loud] {
                if let Ok(bytes) = call.encode() {
                    let _ = conn.write_all(&bytes);
                }
            }
            // The first message the client sends after the hello is the answer to serial 8: none
            // was sent for serial 7.
            let first = read_message(&mut conn).ok();
            let _ = tx.send(first.and_then(|message| message.reply_serial));
            thread::sleep(Duration::from_millis(500));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let started = Instant::now();
        let mut calls = Vec::new();
        while calls.len() < 2 && started.elapsed() < Duration::from_secs(5) {
            bus.pump(Duration::from_millis(20));
            while let Some(call) = bus.next_call() {
                calls.push(call);
            }
        }
        assert_eq!(calls.len(), 2, "both calls arrive");
        for call in &calls {
            bus.reply(call, &[]);
            bus.reply_error(call, "org.freedesktop.DBus.Error.UnknownMethod");
        }
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Some(8)),
            "an answer is sent for the call that wants one only"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn calls_past_the_queue_or_the_size_kept_get_an_error_reply_and_are_not_queued() {
        let (tx, rx) = mpsc::channel();
        let (dir, socket) = fake_bus("limits", move |mut conn| {
            // One call of 100 KiB, then MAX_QUEUE + 5 small ones: the big one and the last five
            // are refused.
            let mut big = Message::call(
                "org.a.B",
                "/x",
                "org.a.B",
                "Big",
                vec![Value::string(&"x".repeat(100 * 1024))],
            );
            big.serial = 100;
            let mut all = vec![big];
            for serial in 0..(MAX_QUEUE + 5) {
                let mut small = Message::call("org.a.B", "/x", "org.a.B", "Small", Vec::new());
                small.serial = 200 + u32::try_from(serial).unwrap_or(0);
                all.push(small);
            }
            for call in &all {
                if let Ok(bytes) = call.encode() {
                    let _ = conn.write_all(&bytes);
                }
            }
            // The refusals are the only messages the client sends: six of them.
            let mut refused = Vec::new();
            for _ in 0..6 {
                match read_message(&mut conn) {
                    Ok(message) => refused.push((message.reply_serial, message.error_name)),
                    Err(_) => break,
                }
            }
            let _ = tx.send(refused);
            thread::sleep(Duration::from_millis(500));
        });
        let mut bus = Bus::connect(Some(&socket)).expect("connects to the fake bus");
        let started = Instant::now();
        while bus.calls.len() < MAX_QUEUE && started.elapsed() < Duration::from_secs(5) {
            bus.pump(Duration::from_millis(20));
        }
        // Nothing is taken: the queue is full when the last five arrive.
        let limit = Instant::now() + Duration::from_millis(500);
        while Instant::now() < limit {
            bus.pump(Duration::from_millis(20));
        }
        assert_eq!(bus.calls.len(), MAX_QUEUE, "the queue holds what it may");
        assert!(
            bus.calls
                .iter()
                .all(|call| call.member.as_deref() == Some("Small")),
            "the call over the size kept is not queued"
        );
        let refused = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the refusals");
        let name = Some("org.freedesktop.DBus.Error.LimitsExceeded".to_owned());
        let mut serials: Vec<Option<u32>> = refused.iter().map(|(serial, _)| *serial).collect();
        serials.sort();
        let expected: Vec<Option<u32>> = std::iter::once(100u32)
            .chain((MAX_QUEUE as u32 + 200)..(MAX_QUEUE as u32 + 205))
            .map(Some)
            .collect();
        assert_eq!(
            serials, expected,
            "the big call and the five past the queue"
        );
        assert!(refused.iter().all(|(_, error)| *error == name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_abstract_address_is_reached_through_the_linux_namespace() {
        use std::os::linux::net::SocketAddrExt;
        let name = format!("wren-abstract-{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).expect("an abstract name");
        let listener = std::os::unix::net::UnixListener::bind_addr(&addr).expect("bound");
        let server = thread::spawn(move || {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let _ = read_line(&mut conn, Instant::now() + Duration::from_secs(5));
            let _ = conn.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n");
            let _ = read_line(&mut conn, Instant::now() + Duration::from_secs(5));
            if let Ok(hello) = read_message(&mut conn) {
                let mut answer = Message::reply_to(&hello, Vec::new());
                answer.serial = 1;
                if let Ok(bytes) = answer.encode() {
                    let _ = conn.write_all(&bytes);
                }
            }
        });
        let bus = Bus::connect_address(&format!("unix:abstract={name}"))
            .expect("connects to the abstract name");
        assert!(!bus.is_lost());
        drop(bus);
        let _ = server.join();
    }
}
