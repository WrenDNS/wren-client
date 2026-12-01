// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray's two worker threads (design 3.4): the reader, which runs one status read at a time, and
//! the driver, which owns the notice part and the presence file. Neither touches a window; the user
//! interface thread is only told what to show.
//!
//! The driver's loop is the only place a message from wren-core's driver is acted on: it waits for
//! a message or for the driver's next wake, asks the driver what to do, and does it. The reader's
//! result comes back to it as a message, so a status read that takes long delays nothing but itself.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;

use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
use wren_core::clock::Clock;
use wren_core::driver::{Cmd, Driver, Msg};
use wren_core::ifaces::{NoticeFiles, ProcessId};
use wren_core::parts::notice::part::Env;

use super::files::Files;
use super::panic;
use super::ui::{UiCmd, WM_APP_CMD, WM_APP_PING};
use crate::log::WindowsLog;
use crate::procs::WindowsProcessInfo;
use crate::system::{SystemClock, WindowsLocalTime};

/// Set by the user interface thread when a stop begins (design 5.3). The driver looks at it before
/// each message, so a stop is not kept waiting behind a long queue: another program of the same user
/// can fill the queue (wake messages, pings), and the stop waits only a few seconds for the driver
/// before the process ends. Without this the presence file stayed behind after such a stop.
pub static STOP_ASKED: AtomicBool = AtomicBool::new(false);

/// What reaches the driver's thread: a message for wren-core's driver, or a test's probe line.
#[derive(Debug)]
pub enum Inbound {
    /// A message for the driver.
    Msg(Msg),
    /// A line for the test's probe file (test hooks only).
    #[cfg(feature = "test-hooks")]
    Probe(String),
}

/// Starts the reader thread. It runs each request as one status read and sends the result to the
/// driver. `None` when no thread can be made: the driver then reads on its own thread.
pub fn start_reader(files: Files, to_driver: Sender<Inbound>) -> Option<Sender<()>> {
    let (requests, asked) = channel::<()>();
    let spawned = thread::Builder::new().spawn(move || {
        while asked.recv().is_ok() {
            let handed = files.read_status();
            if to_driver.send(Inbound::Msg(Msg::Read(handed))).is_err() {
                return;
            }
        }
    });
    spawned.ok().map(|_| requests)
}

/// Everything the driver's thread owns or is given.
pub struct DriverContext {
    /// The notice files.
    pub files: Files,
    /// This process, for the presence file and the yield rule.
    pub me: ProcessId,
    /// The clocks.
    pub clock: SystemClock,
    /// The local zone.
    pub local: WindowsLocalTime,
    /// Process facts for the yield rule.
    pub procs: WindowsProcessInfo,
    /// The log, when this process may write one.
    pub log: Option<WindowsLog>,
    /// The driver's inbox.
    pub inbox: Receiver<Inbound>,
    /// The driver's own inbox sender, for a read taken on this thread when no reader thread exists.
    pub to_self: Sender<Inbound>,
    /// The reader's request sender, when there is a reader thread.
    pub reader: Option<Sender<()>>,
    /// The user interface's command queue.
    pub to_ui: Sender<UiCmd>,
    /// The hidden window, as a number so the context can move between threads.
    pub window: usize,
    /// Signalled once the driver has stopped (the user interface waits for it).
    pub acks: Sender<()>,
    /// The app version, for the panel's version row.
    pub version: &'static str,
    /// The test probe file, when a test runs.
    #[cfg(feature = "test-hooks")]
    pub probe: Option<std::path::PathBuf>,
}

/// Runs the driver until it is told to stop. Each message is handled in order; each command is then
/// carried out here. A command the user interface needs goes through its queue and a wake-up message.
pub fn run_driver(mut ctx: DriverContext) {
    let mut driver = Driver::new(ctx.me);
    loop {
        let wait = driver.wait_for(ctx.clock.steady());
        let inbound = match ctx.inbox.recv_timeout(wait) {
            Ok(inbound) => inbound,
            Err(RecvTimeoutError::Timeout) => Inbound::Msg(Msg::Tick),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // A stop goes before whatever is queued.
        let inbound = if STOP_ASKED.load(Ordering::SeqCst) {
            Inbound::Msg(Msg::Stop)
        } else {
            inbound
        };
        #[cfg(not(feature = "test-hooks"))]
        let msg = {
            let Inbound::Msg(msg) = inbound;
            msg
        };
        #[cfg(feature = "test-hooks")]
        let msg = match inbound {
            Inbound::Msg(msg) => msg,
            Inbound::Probe(line) => {
                if let Some(path) = &ctx.probe {
                    write_probe(path, &line);
                }
                continue;
            }
        };
        let cmds = {
            let env = Env {
                clock: &ctx.clock,
                files: &ctx.files,
                procs: &ctx.procs,
                local: &ctx.local,
                version: ctx.version,
            };
            // A panic in the step gives the safe answer, never a silent notice (design 3.2).
            panic::guarded(|| driver.handle(msg, &env))
                .unwrap_or_else(|| driver.after_panic(ctx.version))
        };
        for cmd in cmds {
            match cmd {
                Cmd::StartRead => start_read(&ctx),
                Cmd::Balloon => to_ui(&ctx, UiCmd::Balloon),
                Cmd::Icon(rows) => to_ui(&ctx, UiCmd::Icon(rows)),
                Cmd::PingUi => post_to_window(ctx.window, WM_APP_PING, 0, 0),
                Cmd::Log(event) => {
                    if let Some(log) = ctx.log.as_mut() {
                        let _ = log.write(ctx.clock.wall(), event);
                    }
                }
                Cmd::Stopped => {
                    let _ = ctx.acks.send(());
                    return;
                }
            }
        }
    }
}

/// Asks the reader for one status read, or reads on this thread when there is no reader thread.
fn start_read(ctx: &DriverContext) {
    match &ctx.reader {
        Some(reader) => {
            let _ = reader.send(());
        }
        None => {
            let handed = ctx.files.read_status();
            let _ = ctx.to_self.send(Inbound::Msg(Msg::Read(handed)));
        }
    }
}

/// Queues a command for the user interface and wakes its thread.
fn to_ui(ctx: &DriverContext, cmd: UiCmd) {
    if ctx.to_ui.send(cmd).is_ok() {
        post_to_window(ctx.window, WM_APP_CMD, 0, 0);
    }
}

/// Posts a message to the window given as a number. A failed post is ignored: the command stays
/// queued and the next command wakes the window.
pub fn post_to_window(window: usize, msg: u32, wparam: usize, lparam: isize) {
    // SAFETY: the window handle was made by this process on the user interface thread. A message
    // to a window that has been destroyed fails, and the call's answer is not needed.
    unsafe { PostMessageW(window as HWND, msg, wparam as WPARAM, lparam as LPARAM) };
}

/// Appends one line to the test's probe file (test hooks only). A failure is ignored: a test that
/// cannot write its probe fails on what it expects, not here.
#[cfg(feature = "test-hooks")]
fn write_probe(path: &std::path::Path, line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}
