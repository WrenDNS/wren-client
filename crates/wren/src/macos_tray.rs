// SPDX-License-Identifier: AGPL-3.0-or-later
//! The macOS tray of the program (design sections 2, 3.2, 3.4, 4.4, 5.1 to 5.3): `wren --tray`.
//!
//! The threads (design 3.4): the main thread runs the application loop and everything AppKit (in
//! `wren-sys-macos`); the reader runs one status read at a time, with the 5-second deadline; the
//! driver owns the notice part and the presence file (`wren-core`'s decisions). The driver tells
//! the main thread what to show through a command channel, and the main thread reports back through
//! the same message channel the driver reads.
//!
//! There is no watcher on macOS: launchd starts this process at each sign-in and starts it again
//! after any end (design 5.1). A second instance changes no file, holds no icon, and offers the
//! notice once more (design 5.2).

// The test hooks (the `test-hooks` feature: the test folders from the environment, the recorded
// link, the test panic) are for debug builds only. A release build with the feature does not
// compile on macOS, as on Windows, so no released program can have them, whatever its build asked
// for.
#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!(
    "the test-hooks feature is for debug builds only: a release build must not have the test hooks"
);

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, set_hook};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use wren_core::clock::Clock;
use wren_core::driver::{Cmd, Driver, Msg};
use wren_core::ifaces::ProcessId;
use wren_core::instance::{LockResult, Start, start_for};
use wren_core::log::{Event, panic_site};
use wren_core::macos_tray::EXIT_PANIC;
use wren_core::parts::notice::notify::second_instance_offer;
use wren_core::parts::notice::part::{Env, READ_DEADLINE};
use wren_core::status::check;
use wren_sys_macos::tray::{Opener, RunArgs, UiCmd, UiSender, command_channel, sign_in_balloon};
use wren_sys_macos::{
    InstanceLock, MacosLocalTime, MacosLog, MacosNoticeFiles, MacosProcessInfo, SystemClock,
    effective_uid, home_dir, stop,
};

/// The exit code of a start that cannot run: no process identity, or a test folder the checks
/// refused.
const EXIT_FAILED: u8 = 1;
const EXIT_REFUSED: u8 = 2;
/// How long a second instance waits for the system's answer before it ends (design 5.2).
const SECOND_WAIT: Duration = Duration::from_secs(10);
/// The version of the program, as the log and the panel show it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the log goes: the user's log folder, or a folder of a test.
#[derive(Debug, Clone)]
pub enum LogSite {
    /// `~/Library/Logs/Wren/wren.log` (design 6).
    System,
    /// The home folder of a test; the log goes under it as it does for the user.
    #[cfg(feature = "test-hooks")]
    At(PathBuf),
}

impl LogSite {
    /// The open log, or `None` when none may be written (design 10.5).
    fn open(&self) -> Option<MacosLog> {
        match self {
            Self::System => MacosLog::system(),
            #[cfg(feature = "test-hooks")]
            Self::At(home) => MacosLog::open(home, effective_uid()).ok(),
        }
    }
}

/// Everything the tray needs to start.
#[derive(Debug)]
pub struct Config {
    /// The user's home folder, from the user database; `None` gives no lock and no presence file.
    home: Option<PathBuf>,
    /// The notice files: the status folder and the presence folder.
    files: MacosNoticeFiles,
    /// Where the log goes.
    log: LogSite,
    /// How a link is opened.
    opener: Opener,
}

impl Config {
    /// The product's configuration: the fixed status folder and the user's own folders (design 4.1,
    /// 6).
    fn product() -> Self {
        Self {
            home: home_dir(),
            files: MacosNoticeFiles::system(),
            log: LogSite::System,
            opener: Opener::Workspace,
        }
    }

    /// The configuration of this run. With the test hooks and `WREN_TEST_ROOT` set, it is a test
    /// configuration, which the checks must accept; otherwise the product's.
    fn for_run() -> Result<Self, &'static str> {
        #[cfg(feature = "test-hooks")]
        {
            if let Some(root) = std::env::var_os("WREN_TEST_ROOT") {
                return test_config(PathBuf::from(root));
            }
        }
        Ok(Self::product())
    }
}

/// The test configuration: a folder named `wren-test-*` directly under `/private/tmp`, with a
/// status folder, a home folder and a file for the links that are opened. Anything else is refused.
#[cfg(feature = "test-hooks")]
fn test_config(root: PathBuf) -> Result<Config, &'static str> {
    if !wren_core::macos_tray::test_root_ok(&root) {
        return Err("test-root");
    }
    let _ = TEST_ROOT.set(root.clone());
    let home = root.join("home");
    Ok(Config {
        home: Some(home.clone()),
        files: MacosNoticeFiles::new(root.join("status"), Some(home.clone())),
        log: LogSite::At(home),
        opener: Opener::Record(root.join("opened.txt")),
    })
}

/// The test folder of this run (the test hooks only), for the test panic.
#[cfg(feature = "test-hooks")]
static TEST_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// The stop question the main thread asks from inside its timer and hand-over callbacks. With the
/// test hooks, a file named `panic-ui` in the test folder makes it panic there, so a live run sees
/// what a panic inside a system callback does: one log line, then the panic's exit code, with no
/// unwinding into the system's frames (design 3.2, 10.2).
#[cfg(feature = "test-hooks")]
fn stop_asked() -> bool {
    if TEST_ROOT
        .get()
        .is_some_and(|root| root.join("panic-ui").exists())
    {
        panic!("test panic on the main thread");
    }
    stop::stop_requested()
}

/// The stop question the main thread asks: whether a stop signal has arrived.
#[cfg(not(feature = "test-hooks"))]
fn stop_asked() -> bool {
    stop::stop_requested()
}

/// `wren --tray` on macOS: the tray of this session. Returns the exit code: 0 for a clean stop
/// (design 5.3), 3 for a panic outside a guarded step (design 3.2).
pub fn run() -> ExitCode {
    let config = match Config::for_run() {
        Ok(config) => config,
        Err(_) => return ExitCode::from(EXIT_REFUSED),
    };
    // Before the second-instance step: a panic in any step of this process logs one line and ends
    // it (design 10.2), not with the default hook's message.
    install_panic_hook(config.log.clone());
    let Some(me) = MacosProcessInfo.own_id() else {
        return ExitCode::from(EXIT_FAILED);
    };
    let (result, _lock) = take_lock(&config, me);
    if start_for(result) == Start::SecondInstance {
        second_instance(&config);
        return ExitCode::SUCCESS;
    }
    // Without the stop signals a stop is not clean, and the presence file goes stale (design 5.3).
    // The tray runs anyway: an error never ends it.
    let _ = stop::install();
    let (ui, commands) = command_channel();
    let (to_driver, inbox) = channel::<Msg>();
    let (acks_tx, acks) = channel::<()>();
    let _ = to_driver.send(Msg::Note(Event::Start {
        version: VERSION,
        system: "macos",
    }));
    let context = DriverContext {
        files: config.files.clone(),
        me,
        log: config.log.open(),
        inbox,
        to_driver: to_driver.clone(),
        ui,
        acks: acks_tx,
    };
    let args = RunArgs {
        to_driver,
        commands,
        acks,
        opener: config.opener.clone(),
        stop_requested: stop_asked,
        start: Box::new(move || start_threads(context)),
    };
    // On a quit the process ends inside `run`: AppKit exits with status 0 after its yes reply, and
    // a failure during a quit exits with its own code there. Nothing after this line is needed on
    // that path (see `tray::run`), so `run` returns only for a stop signal or a failure outside a
    // quit.
    let code = wren_sys_macos::tray::run(args);
    ExitCode::from(u8::try_from(code).unwrap_or(EXIT_FAILED))
}

/// Takes the instance lock of this user (design 5.2). Without a home folder there is no lock.
fn take_lock(config: &Config, me: ProcessId) -> (LockResult, Option<InstanceLock>) {
    match &config.home {
        Some(home) => {
            wren_sys_macos::take_instance_lock(home, effective_uid(), me, &MacosProcessInfo)
        }
        None => (LockResult::NoLock, None),
    }
}

/// The second instance (design 5.2): it changes no file, holds no icon, and offers the notice once
/// more when the running tray's rule says so. It reads the status file once and never writes.
fn second_instance(config: &Config) {
    let outcome = check(
        config.files.read_status_within(READ_DEADLINE),
        SystemClock::new().wall(),
    );
    if second_instance_offer(&outcome) {
        let (to_driver, answers) = channel::<Msg>();
        sign_in_balloon(to_driver);
        let _ = answers.recv_timeout(SECOND_WAIT);
    }
}

/// What the driver thread owns.
struct DriverContext {
    files: MacosNoticeFiles,
    me: ProcessId,
    log: Option<MacosLog>,
    inbox: Receiver<Msg>,
    /// The driver's own inbox sender, which the reader's results go through.
    to_driver: Sender<Msg>,
    ui: UiSender,
    acks: Sender<()>,
}

/// Starts the reader and the driver (called once, on the main thread, before the application loop).
fn start_threads(context: DriverContext) {
    let reader = start_reader(context.files.clone(), context.to_driver.clone());
    thread::spawn(move || run_driver(context, reader));
}

/// Runs the reader: one status read at a time, each sent to the driver as a message.
fn start_reader(files: MacosNoticeFiles, to_driver: Sender<Msg>) -> Sender<()> {
    let (requests, asked) = channel::<()>();
    thread::spawn(move || {
        while asked.recv().is_ok() {
            let handed = files.read_status_within(READ_DEADLINE);
            if to_driver.send(Msg::Read(handed)).is_err() {
                return;
            }
        }
    });
    requests
}

/// Runs the driver until it is told to stop: each message is handled in order, and each command is
/// carried out here. A stop signal goes before whatever is queued (design 5.3).
fn run_driver(context: DriverContext, reader: Sender<()>) {
    let DriverContext {
        files,
        me,
        mut log,
        inbox,
        ui,
        acks,
        ..
    } = context;
    let clock = SystemClock::new();
    let local = MacosLocalTime;
    let procs = MacosProcessInfo;
    let mut driver = Driver::with_balloon_needs_icon(me, false);
    loop {
        let wait = driver.wait_for(clock.steady());
        let received = match inbox.recv_timeout(wait) {
            Ok(msg) => msg,
            Err(RecvTimeoutError::Timeout) => Msg::Tick,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let msg = if stop::stop_requested() {
            Msg::Stop
        } else {
            received
        };
        let cmds = {
            let env = Env {
                clock: &clock,
                files: &files,
                procs: &procs,
                local: &local,
                version: VERSION,
            };
            // A panic in the step gives the safe answer, never a silent notice (design 3.2).
            guarded(|| driver.handle(msg, &env)).unwrap_or_else(|| driver.after_panic(VERSION))
        };
        for cmd in cmds {
            match cmd {
                Cmd::StartRead => {
                    let _ = reader.send(());
                }
                Cmd::Balloon => {
                    let _ = ui.send(UiCmd::Balloon);
                }
                Cmd::Icon(rows) => {
                    let _ = ui.send(UiCmd::Icon(rows));
                }
                Cmd::PingUi => {
                    let _ = ui.send(UiCmd::Ping);
                }
                Cmd::Log(event) => {
                    if let Some(log) = log.as_mut() {
                        let _ = log.write(clock.wall(), event);
                    }
                }
                Cmd::Stopped => {
                    let _ = acks.send(());
                    ui.wake();
                    return;
                }
            }
        }
    }
}

thread_local! {
    /// True while this thread runs a guarded step, where a panic is caught and the process goes on.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// The log site the panic hook writes to, set once at start.
static PANIC_LOG: OnceLock<LogSite> = OnceLock::new();

/// Runs `step`, catching a panic. `None` when it panicked (the hook has logged it).
fn guarded<R>(step: impl FnOnce() -> R) -> Option<R> {
    GUARDED.with(|flag| flag.set(true));
    let result = catch_unwind(AssertUnwindSafe(step)).ok();
    GUARDED.with(|flag| flag.set(false));
    result
}

/// Installs the panic hook (design 3.2, 10.2). It logs the source file and the line only, and a
/// panic outside a guarded step ends the process with the panic's code (design 3.2).
fn install_panic_hook(log: LogSite) {
    let _ = PANIC_LOG.set(log);
    set_hook(Box::new(|info| {
        let (file, line) = info
            .location()
            .map_or(("", 0), |place| (place.file(), place.line()));
        // The name is kept for the log line only: a few bytes, once per panic.
        let file: &'static str = Box::leak(file.to_owned().into_boxed_str());
        if let Some(mut open) = PANIC_LOG.get().and_then(LogSite::open) {
            let _ = open.write(SystemClock::new().wall(), panic_site(file, line));
        }
        if !GUARDED.with(Cell::get) {
            std::process::exit(EXIT_PANIC);
        }
    }));
}
