// SPDX-License-Identifier: AGPL-3.0-or-later
//! A thin wrapper over the D-Bus client of `rustbus` (design sections 3.4, 3.5 and 10.1). It holds
//! one connection to the session bus, makes method calls with a deadline, answers the calls the
//! tray serves, and emits signals. It opens no network socket: the bus is a unix socket of this
//! user's session.
//!
//! The values that cross the bus are built here with the `Param` types: the helpers below make the
//! variants and dictionaries the standard interfaces use.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use nix::sys::socket::UnixAddr;
use rustbus::connection::Error as ConnError;
use rustbus::connection::Timeout;
use rustbus::connection::rpc_conn::RpcConn;
use rustbus::message_builder::{MarshalledMessage, MessageBuilder, MessageType};
use rustbus::params::{Base, Container, Param};
use wren_core::linux_tray::{BusAddress, bus_peer_ok, session_bus_address};

use crate::system::effective_uid;

/// A value that crosses the bus.
pub type Value = Param<'static, 'static>;

/// What went wrong with a bus operation. The text is for the code that reads it, never for a
/// person; it holds no content of a status file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusError(pub &'static str);

/// The answer of a method call: the reply message, or the error name the bus or the peer gave.
pub type CallResult = Result<MarshalledMessage, BusError>;

/// How long one blocking step may wait for the bus, in milliseconds.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the whole connection to a bus may take: the socket, the authentication and the hello.
/// The authentication of `rustbus` reads with no deadline of its own, so the connection is made on
/// a thread and this is the longest the caller waits for it.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection to one bus.
pub struct Bus {
    conn: RpcConn,
    /// Set when the connection can carry no more messages: the bus closed it, sent bytes that are
    /// no message, or took only a part of a message within the deadline.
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
                let addr = UnixAddr::new(path).map_err(|_| BusError("bus-address"))?;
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
    /// Only a unix socket is an address here (`wren_core::linux_tray::session_bus_address`): a
    /// value that names a network socket or a program to start is refused before anything is
    /// opened (design 10.1).
    pub fn connect_address(value: &str) -> Result<Self, BusError> {
        let addr = match session_bus_address(value) {
            Some(BusAddress::Path(bytes)) => UnixAddr::new(Path::new(OsStr::from_bytes(&bytes))),
            Some(BusAddress::Abstract(bytes)) => UnixAddr::new_abstract(&bytes),
            None => return Err(BusError("bus-address")),
        };
        Self::open(addr.map_err(|_| BusError("bus-address"))?, true)
    }

    /// Connects to the system bus, or fails when there is none.
    pub fn system() -> Result<Self, BusError> {
        let addr =
            rustbus::connection::get_system_bus_path().map_err(|_| BusError("system-bus"))?;
        // The system bus is not this user's: its socket has a fixed path that only root can make.
        Self::open(addr, false).map_err(|_| BusError("system-bus"))
    }

    /// Connects to the bus at `addr` within [`CONNECT_TIMEOUT`]. The sockets are then closed in any
    /// program the tray starts, and with `own_user` the bus must be a process of this user.
    fn open(addr: UnixAddr, own_user: bool) -> Result<Self, BusError> {
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(RpcConn::connect_to_path(
                addr,
                Timeout::Duration(CALL_TIMEOUT),
            ));
        });
        // A peer that takes the connection and never answers leaves that thread in its read. This
        // caller goes on without it; a connection that comes later is dropped with the channel.
        let conn = wait
            .recv_timeout(CONNECT_TIMEOUT)
            .map_err(|_| BusError("bus-connect"))?
            .map_err(|_| BusError("bus-connect"))?;
        let bus = Self { conn, lost: false };
        for fd in bus.fds() {
            close_on_exec(fd).map_err(|_| BusError("bus-socket"))?;
        }
        if own_user
            && !bus_peer_ok(
                bus.fds().first().and_then(|fd| peer_uid(*fd)),
                effective_uid(),
            )
        {
            return Err(BusError("bus-owner"));
        }
        Ok(bus)
    }

    /// The sockets of the connection: the one it reads and the copy it writes.
    fn fds(&self) -> [RawFd; 2] {
        let conn = self.conn.conn();
        [conn.recv.as_raw_fd(), conn.send.as_raw_fd()]
    }

    /// Whether the connection is of no more use (see the field). The tray then ends: without its
    /// bus it has no icon and can send no notification (design 5.3).
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Subscribes to the signals that match `rule` (`org.freedesktop.DBus.AddMatch`).
    pub fn add_match(&mut self, rule: &str) -> Result<(), BusError> {
        let mut call = MessageBuilder::new()
            .call("AddMatch")
            .at("org.freedesktop.DBus")
            .on("/org/freedesktop/DBus")
            .with_interface("org.freedesktop.DBus")
            .build();
        call.body
            .push_param(rule)
            .map_err(|_| BusError("marshal"))?;
        self.call_message(&mut call).map(|_| ())
    }

    /// Asks the bus for a well-known name without queueing (`DBUS_NAME_FLAG_DO_NOT_QUEUE`). `true`
    /// when the name is ours.
    pub fn request_name(&mut self, name: &str) -> Result<bool, BusError> {
        const DO_NOT_QUEUE: u32 = 0x4;
        const PRIMARY_OWNER: u32 = 1;
        const ALREADY_OWNER: u32 = 4;
        let mut call = MessageBuilder::new()
            .call("RequestName")
            .at("org.freedesktop.DBus")
            .on("/org/freedesktop/DBus")
            .with_interface("org.freedesktop.DBus")
            .build();
        call.body
            .push_old_params(&[s(name), u(DO_NOT_QUEUE)])
            .map_err(|_| BusError("marshal"))?;
        let reply = self.call_message(&mut call)?;
        let code = reply
            .body
            .parser()
            .get::<u32>()
            .map_err(|_| BusError("reply"))?;
        Ok(code == PRIMARY_OWNER || code == ALREADY_OWNER)
    }

    /// Makes a method call to `dest` and returns the reply's body, or the error.
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[Value],
    ) -> CallResult {
        let mut call = MessageBuilder::new()
            .call(member)
            .at(dest)
            .on(path)
            .with_interface(iface)
            .build();
        call.body
            .push_old_params(args)
            .map_err(|_| BusError("marshal"))?;
        self.call_message(&mut call)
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
        let mut parser = reply.body.parser();
        match parser.get_param().ok()? {
            Param::Container(Container::Variant(variant)) => match &variant.value {
                Param::Base(Base::Boolean(flag)) => Some(*flag),
                Param::Base(Base::BooleanRef(flag)) => Some(**flag),
                _ => None,
            },
            _ => None,
        }
    }

    /// Sends a reply with the given values to a method call. A reply that cannot be built or
    /// written is dropped: the caller of the call then times out, and nothing else depends on it.
    pub fn reply(&mut self, call: &MarshalledMessage, values: &[Value]) {
        let mut reply = call.dynheader.make_response();
        if reply.body.push_old_params(values).is_ok() {
            self.send(&mut reply);
        }
    }

    /// Answers a method call the tray does not serve.
    ///
    /// The caller gets an empty normal reply, not a D-Bus error: `rustbus` 0.19.3 gives this
    /// message the type of a normal reply and never writes the error's name into the header, and a
    /// message of the error type without that name makes the bus close the connection. `name` is
    /// kept for a client that can send it.
    pub fn reply_error(&mut self, call: &MarshalledMessage, name: &str) {
        let mut reply = call.dynheader.make_error_response(name, None);
        self.send(&mut reply);
    }

    /// Emits a signal from `path` of `iface` with the given values.
    pub fn signal(&mut self, path: &str, iface: &str, member: &str, values: &[Value]) {
        let mut msg = MessageBuilder::new().signal(iface, member, path).build();
        if msg.body.push_old_params(values).is_ok() {
            self.send(&mut msg);
        }
    }

    /// Reads whatever the bus has for this connection, for at most `wait`. Messages are then taken
    /// with [`Bus::next_call`] and [`Bus::next_signal`].
    ///
    /// A wait of zero reads only what is already there. Any failure but "nothing came in time"
    /// means the connection is lost ([`Bus::is_lost`]).
    pub fn pump(&mut self, wait: Duration) {
        // A deadline of zero would end the read before it starts, so that case does not block.
        let timeout = if wait.is_zero() {
            Timeout::Nonblock
        } else {
            Timeout::Duration(wait)
        };
        match self.conn.try_refill_once(timeout) {
            Ok(_) | Err(ConnError::TimedOut) => {}
            Err(_) => self.lost = true,
        }
    }

    /// The next method call addressed to this connection, if one has arrived.
    pub fn next_call(&mut self) -> Option<MarshalledMessage> {
        self.conn.try_get_call()
    }

    /// The next signal this connection is subscribed to, if one has arrived.
    pub fn next_signal(&mut self) -> Option<MarshalledMessage> {
        self.conn.try_get_signal()
    }

    /// Sends a message and waits for its reply (a method call), within [`CALL_TIMEOUT`].
    fn call_message(&mut self, call: &mut MarshalledMessage) -> CallResult {
        let context = self.conn.send_message(call).map_err(|_| BusError("send"))?;
        // A bounded write: a peer that stops reading must not hold the bus thread (design 3.4).
        let serial = match context.write(Timeout::Duration(CALL_TIMEOUT)) {
            Ok(serial) => serial,
            Err((context, _)) => {
                // A part of the message may be on the wire, so nothing more can follow it.
                context.force_finish();
                self.lost = true;
                return Err(BusError("send"));
            }
        };
        let reply = match self
            .conn
            .wait_response(serial, Timeout::Duration(CALL_TIMEOUT))
        {
            Ok(reply) => reply,
            Err(ConnError::TimedOut) => return Err(BusError("no-reply")),
            Err(_) => {
                self.lost = true;
                return Err(BusError("no-reply"));
            }
        };
        match reply.typ {
            MessageType::Error => Err(BusError("error-reply")),
            _ => Ok(reply),
        }
    }

    /// Sends one message, best effort: a failed send is the same as a lost message.
    fn send(&mut self, msg: &mut MarshalledMessage) {
        if let Ok(context) = self.conn.send_message(msg)
            && let Err((context, _)) = context.write(Timeout::Duration(CALL_TIMEOUT))
        {
            context.force_finish();
            self.lost = true;
        }
    }
}

/// Marks a socket to be closed in a program this process starts. `rustbus` opens the bus socket
/// without that mark, so the program that opens the explain link, and the browser it starts, would
/// hold the tray's connection to the session bus.
fn close_on_exec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` with `F_GETFD` takes a descriptor number and touches no memory.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fcntl` with `F_SETFD` takes a descriptor number and an integer of flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
    Param::Base(Base::String(text.to_owned()))
}

/// An object path value (`o`), which is not the same type as a string on the bus.
pub fn object_path(path: &str) -> Value {
    Param::Base(Base::ObjectPath(path.to_owned()))
}

/// A boolean value.
pub fn b(flag: bool) -> Value {
    Param::Base(Base::Boolean(flag))
}

/// An unsigned 32-bit value.
pub fn u(number: u32) -> Value {
    Param::Base(Base::Uint32(number))
}

/// A byte.
pub fn byte(value: u8) -> Value {
    Param::Base(Base::Byte(value))
}

/// A signed 32-bit value.
pub fn i(number: i32) -> Value {
    Param::Base(Base::Int32(number))
}

/// A value inside a variant (`v`).
pub fn variant(value: Value) -> Value {
    Param::Container(Container::make_variant(value))
}

/// A struct of values (`(...)`).
pub fn structure(values: Vec<Value>) -> Value {
    Param::Container(Container::make_struct(values))
}

/// A dictionary of string keys to values of the given value signature (`a{s?}`).
pub fn dict(value_sig: &str, entries: Vec<(String, Value)>) -> Result<Value, BusError> {
    Container::make_dict("s", value_sig, entries.into_iter())
        .map(Param::Container)
        .map_err(|_| BusError("marshal"))
}

/// An array of values of the given element signature (`a?`).
pub fn array(element_sig: &str, values: Vec<Value>) -> Result<Value, BusError> {
    Container::make_array(element_sig, values.into_iter())
        .map(Param::Container)
        .map_err(|_| BusError("marshal"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    /// A private session bus, ended when the test ends. `None` when `dbus-daemon` is not installed.
    struct Daemon {
        child: Child,
        socket: std::path::PathBuf,
    }

    impl Daemon {
        fn start() -> Option<Self> {
            // The tests of this module run at the same time: each bus has a folder of its own.
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
                std::thread::sleep(Duration::from_millis(20));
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
        std::thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "no program was started for an address");
        assert!(started.elapsed() < Duration::from_secs(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_address_of_the_usual_form_reaches_the_bus_and_its_sockets_close_on_exec() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let address = format!("unix:path={},guid=00", daemon.socket.display());
        let bus = Bus::connect_address(&address).expect("connects by the address text");
        for fd in bus.fds() {
            // SAFETY: `fcntl` with `F_GETFD` takes a descriptor number and touches no memory.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(
                flags >= 0 && flags & libc::FD_CLOEXEC != 0,
                "the bus socket {fd} would stay open in a program the tray starts"
            );
        }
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
                heard |= signal.dynheader.member.as_deref() == Some("Hello");
            }
            std::thread::sleep(Duration::from_millis(10));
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
        let big = "x".repeat(8 * 1024 * 1024);
        let worker = std::thread::spawn(move || {
            let started = Instant::now();
            let result = bus.call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                &[s(&big)],
            );
            (result.is_err(), started.elapsed())
        });
        let limit = Instant::now() + Duration::from_secs(20);
        while !worker.is_finished() && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            worker.is_finished(),
            "the call is still blocked in its write after 20 s"
        );
        let (failed, took) = worker.join().expect("the worker ends");
        assert!(failed, "a call to a bus that does not read fails");
        assert!(took < Duration::from_secs(10), "it failed in {took:?}");
    }
}
