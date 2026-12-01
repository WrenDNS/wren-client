// SPDX-License-Identifier: AGPL-3.0-or-later
//! A thin wrapper over the D-Bus client of `rustbus` (design sections 3.4, 3.5 and 10.1). It holds
//! one connection to the session bus, makes method calls with a deadline, answers the calls the
//! tray serves, and emits signals. It opens no network socket: the bus is a unix socket of this
//! user's session.
//!
//! The values that cross the bus are built here with the `Param` types: the helpers below make the
//! variants and dictionaries the standard interfaces use.

use std::path::Path;
use std::time::Duration;

use nix::sys::socket::UnixAddr;
use rustbus::connection::Timeout;
use rustbus::connection::rpc_conn::RpcConn;
use rustbus::message_builder::{MarshalledMessage, MessageBuilder, MessageType};
use rustbus::params::{Base, Container, Param};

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

/// A connection to one bus.
pub struct Bus {
    conn: RpcConn,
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
        let addr = match path {
            Some(path) => UnixAddr::new(path).map_err(|_| BusError("bus-address"))?,
            None => {
                rustbus::connection::get_session_bus_path().map_err(|_| BusError("bus-address"))?
            }
        };
        let conn = RpcConn::connect_to_path(addr, Timeout::Duration(CALL_TIMEOUT))
            .map_err(|_| BusError("bus-connect"))?;
        Ok(Self { conn })
    }

    /// Connects to the system bus, or fails when there is none.
    pub fn system() -> Result<Self, BusError> {
        let conn = RpcConn::system_conn(Timeout::Duration(CALL_TIMEOUT))
            .map_err(|_| BusError("system-bus"))?;
        Ok(Self { conn })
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

    /// Sends an error reply to a method call.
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
    pub fn pump(&mut self, wait: Duration) {
        let _ = self.conn.try_refill_once(Timeout::Duration(wait));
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
        let serial = {
            let context = self.conn.send_message(call).map_err(|_| BusError("send"))?;
            // A bounded write: a peer that stops reading must not hold the bus thread (design 3.4).
            context
                .write(Timeout::Duration(CALL_TIMEOUT))
                .map_err(|(context, _)| {
                    context.force_finish();
                    BusError("send")
                })?
        };
        let reply = self
            .conn
            .wait_response(serial, Timeout::Duration(CALL_TIMEOUT))
            .map_err(|_| BusError("no-reply"))?;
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
        }
    }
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
            let dir = std::env::temp_dir().join(format!("wren-bus-{}", std::process::id()));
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
