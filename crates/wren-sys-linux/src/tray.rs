// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Linux tray (design sections 3.2, 3.4, 4.4, 5.2 and 5.3): the program's tray process for one
//! graphical session. The bus thread (this function's caller) owns the connection, the item and the
//! answers to the host; the reader makes one status read at a time; the driver owns the notice part
//! and the presence file. Their messages are wren-core's `Msg` and `ToUi`, and every decision is in
//! wren-core.
//!
//! The item is a StatusNotifierItem on the session bus (design 3.4). It is registered with the
//! watcher when the watcher is on the bus, and again when the watcher comes back. Without a watcher
//! the icon is `hidden` and the sign-in notification carries the notice (design 2.4).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use wren_core::clock::Clock;
use wren_core::driver::{Cmd, Driver, Msg};
use wren_core::ifaces::{IconState, NoticeFiles, ProcessId};
use wren_core::instance::{Start, start_for};
use wren_core::linux_tray::{
    action_is_ours, balloon, from_the_bus, from_the_owner, icon_state_for_host,
};
use wren_core::log::Event;
use wren_core::panel::Row;
#[cfg(test)]
use wren_core::parts::notice::notify::Answer;
use wren_core::parts::notice::notify::{answer_linux, second_instance_offer};
use wren_core::parts::notice::part::Env;
use wren_core::status::{Outcome, Status, check};

use wren_core::dbus::Message;

use crate::bus::Bus;
use crate::item::{Item, Served};
use crate::log::LinuxLog;
use crate::notification::{OPEN_ACTION, Shown, notify};
use crate::open::open;
use crate::panic::guarded;
use crate::procs::LinuxProcessInfo;
use crate::system::{LinuxLocalTime, SystemClock, effective_uid};
use crate::watcher::{
    LOGIN_NAME, SESSION_RULES, SYSTEM_RULE, has_owner, host_registered, name_owner_changed,
    register,
};
use crate::{LinuxNoticeFiles, take_instance_lock};

/// The exit code of a clean stop, and of a second instance that did its work (design 5.3).
pub const EXIT_OK: u8 = 0;
/// The exit code of a tray that cannot run: no bus, or no identity of its own.
pub const EXIT_FAILED: u8 = 1;
/// The version of the program, as the log and the panel show it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long the bus thread waits for the driver's answer to a stop (design 5.3).
const STOP_WAIT: Duration = Duration::from_secs(2);
/// How long each step of the bus thread waits for the bus before it looks at its other inputs.
const BUS_STEP: Duration = Duration::from_millis(20);
/// How long after one opening of the explain link the next one may start. A person chooses the
/// link once; any program of the session can send the same choice thousands of times a second,
/// and each opening starts a program (or asks the portal) and keeps a thread until it ends.
pub const OPEN_EVERY: Duration = Duration::from_secs(2);
/// How often, at most, the tray asks the system bus again who the login service is, when a sleep
/// signal comes from a connection it does not know as that service.
const LOGIN_ASK_EVERY: Duration = Duration::from_secs(5);

/// What the system and this program need to run one tray: the folders, the bus, and the stop flag.
#[derive(Debug)]
pub struct Options {
    /// The folder of the status file: the fixed system folder, or a test's folder.
    pub status_dir: PathBuf,
    /// `XDG_RUNTIME_DIR`, or `None` when unset (design 4.2: then nothing is written).
    pub runtime_dir: Option<PathBuf>,
    /// The folder the log and its state live under (`XDG_STATE_HOME` rules), or `None` for no log.
    pub state_dir: Option<PathBuf>,
    /// The session bus's socket path, or `None` for the session bus named by the environment.
    pub bus_path: Option<PathBuf>,
    /// The system bus's socket path for a test, or `None` for the system bus of the computer.
    pub system_bus_path: Option<PathBuf>,
    /// Set when a stop is asked for (a signal, or a test).
    pub stop: &'static AtomicBool,
}

/// What the driver asks of the bus thread: the icon, the balloon, and a ping (design 3.4).
#[derive(Debug)]
enum ToUi {
    /// The rows the icon shows, or `None` for no icon.
    Icon(Option<Vec<Row>>),
    /// Show the sign-in notification, with the last good read for its body.
    Balloon(Option<Box<Status>>),
    /// Answer with `Msg::UiAlive`: the bus thread is running.
    Ping,
}

/// Runs the tray until a stop, and returns its exit code (design 5.3). A second instance of the same
/// session asks for the notice once and exits (design 5.2).
pub fn run(options: Options) -> u8 {
    let Some(me) = LinuxProcessInfo.own_id() else {
        return EXIT_FAILED;
    };
    let procs = LinuxProcessInfo;
    let euid = effective_uid();
    let session = procs.own_session();
    let runtime = options.runtime_dir.as_deref();
    let (result, lock) = match runtime {
        Some(dir) => take_instance_lock(dir, euid, session.as_deref(), me, &procs),
        None => (wren_core::instance::LockResult::NoLock, None),
    };
    let _lock = lock;
    let Ok(bus) = Bus::connect(options.bus_path.as_deref()) else {
        return EXIT_FAILED;
    };
    if start_for(result) == Start::SecondInstance {
        return second_instance(bus, &options);
    }
    serve_session(bus, me, &options)
}

/// The second instance of a session (design 5.2): it reads the status file, sends the notice itself
/// when the rule says so, and exits. It changes no file and holds no icon.
fn second_instance(mut bus: Bus, options: &Options) -> u8 {
    let files = LinuxNoticeFiles::new(options.status_dir.clone(), options.runtime_dir.clone());
    let outcome = files.read_status_within(wren_core::parts::notice::part::READ_DEADLINE);
    let outcome = check(outcome, SystemClock::new().wall());
    if second_instance_offer(&outcome) {
        let host = crate::watcher::has_owner(&mut bus, crate::watcher::WATCHER_NAME)
            && host_registered(&mut bus);
        let last_good = match &outcome {
            Outcome::Good(status) => Some(status.as_ref()),
            _ => None,
        };
        let words = balloon(last_good, host);
        let _ = notify(&mut bus, &words, &wren_core::linux_tray::action_label());
    }
    EXIT_OK
}

/// The tray of this session: the bus thread, the reader and the driver (design 3.4).
fn serve_session(mut bus: Bus, me: ProcessId, options: &Options) -> u8 {
    let clock = SystemClock::new();
    let (to_driver, inbox) = channel::<Msg>();
    let (to_ui, commands) = channel::<ToUi>();
    let (to_reader, reader_requests) = channel::<()>();
    let (done_tx, done) = channel::<()>();
    let files = LinuxNoticeFiles::new(options.status_dir.clone(), options.runtime_dir.clone());

    let reader_files = files.clone();
    let reader_out = to_driver.clone();
    thread::spawn(move || {
        while reader_requests.recv().is_ok() {
            let handed =
                reader_files.read_status_within(wren_core::parts::notice::part::READ_DEADLINE);
            if reader_out.send(Msg::Read(handed)).is_err() {
                return;
            }
        }
    });

    let log = options
        .state_dir
        .as_deref()
        .filter(|_| wren_core::log::may_log(euid_now(), false))
        .and_then(|dir| LinuxLog::open(dir, euid_now()).ok());
    let driver_context = DriverContext {
        files,
        me,
        log,
        to_reader,
        to_ui: to_ui.clone(),
        done: done_tx,
    };
    let _ = to_driver.send(Msg::Note(Event::Start {
        version: VERSION,
        system: "linux",
    }));
    thread::spawn(move || run_driver(driver_context, inbox, clock));

    let mut ui = Ui::new(to_driver.clone());
    ui.start(&mut bus, options.system_bus_path.as_deref());
    loop {
        let stopped = options.stop.load(Ordering::SeqCst);
        // A tray whose session bus is gone has no icon and can send no notification, so it must not
        // run on and keep its presence file fresh. It ends as for a stop, with the code a watcher
        // restarts on: a bus that comes back gets a new tray (design 5.1, 5.3).
        if stopped || bus.is_lost() {
            let _ = to_driver.send(Msg::Stop);
            let _ = done.recv_timeout(STOP_WAIT);
            return if stopped { EXIT_OK } else { EXIT_FAILED };
        }
        while let Ok(command) = commands.try_recv() {
            ui.command(&mut bus, command);
        }
        bus.pump(BUS_STEP);
        while let Some(call) = bus.next_call() {
            if let Served::Open(url) = ui.item.serve(&mut bus, call) {
                ui.open_link(&mut bus, &url);
            }
        }
        while let Some(signal) = bus.next_signal() {
            ui.signal(&mut bus, &signal);
        }
        if ui.system.as_ref().is_some_and(Bus::is_lost) {
            // The sleep signal is an extra: the tray goes on without the system bus.
            ui.system = None;
        }
        if let Some(mut system) = ui.system.take() {
            system.pump(Duration::ZERO);
            while let Some(signal) = system.next_signal() {
                if signal.member.as_deref() == Some("PrepareForSleep")
                    && signal.bool_arg(0) == Some(false)
                    && ui.sleep_signal_counts(&mut system, &signal)
                {
                    let _ = ui.to_driver.send(Msg::Wake);
                }
            }
            ui.system = Some(system);
        }
    }
}

/// The effective user id, read once per call (it cannot change within a process).
fn euid_now() -> u32 {
    effective_uid()
}

/// The bus thread's state: the item, what the watcher said last, and the last notification.
struct Ui {
    item: Item,
    to_driver: Sender<Msg>,
    /// The name the item is registered under.
    name: String,
    /// Whether a host is registered and the icon is shown (design 2.4: the balloon when not).
    shown: bool,
    /// The last notification the service took, and the address its action opens.
    last_notice: Option<(Shown, String)>,
    /// The system bus, when it can be reached, for the sleep signal (design 4.4).
    system: Option<Bus>,
    /// The connection that owns the login service's name on the system bus, as the bus said last,
    /// and when it was asked. A sleep signal counts from that connection only.
    login: Option<String>,
    login_asked: Option<Instant>,
    /// When the last opening of the explain link ended. The next one waits [`OPEN_EVERY`].
    opened: Option<Instant>,
    /// The item state the driver was told last. The driver is told a state once, not once for
    /// each signal that makes the tray look: any program of the session can send those signals,
    /// and each message to the driver stays in memory until the driver has taken it.
    told: Option<IconState>,
}

impl Ui {
    fn new(to_driver: Sender<Msg>) -> Self {
        Self {
            item: Item::new(),
            to_driver,
            name: format!("org.kde.StatusNotifierItem-{}-1", std::process::id()),
            shown: false,
            last_notice: None,
            system: None,
            login: None,
            login_asked: None,
            opened: None,
            told: None,
        }
    }

    /// Hands the explain link to the system, unless the last opening ended less than
    /// [`OPEN_EVERY`] ago: then the choice is dropped.
    fn open_link(&mut self, bus: &mut Bus, url: &str) {
        if !self.may_open(Instant::now()) {
            return;
        }
        let _ = open(bus, url);
        self.opened = Some(Instant::now());
    }

    /// Whether an opening of the explain link may start at `now`.
    fn may_open(&self, now: Instant) -> bool {
        self.opened
            .is_none_or(|ended| now.saturating_duration_since(ended) >= OPEN_EVERY)
    }

    /// Tells the driver the item's state, when it is not the state the driver was told last.
    fn tell(&mut self, state: IconState) {
        self.shown = state == IconState::Shown;
        if self.told != Some(state) {
            self.told = Some(state);
            let _ = self.to_driver.send(Msg::ItemState(state));
        }
    }

    /// Whether a sleep signal on the system bus is the login service's own (design 10.6): its
    /// sender must be the connection that owns the service's name. The system bus lets every user
    /// send such a signal. When the sender is not the owner the tray knows, the bus is asked again
    /// (the service may have started anew), at most once in [`LOGIN_ASK_EVERY`].
    fn sleep_signal_counts(&mut self, system: &mut Bus, signal: &Message) -> bool {
        let sender = signal.sender.as_deref();
        if from_the_owner(sender, self.login.as_deref()) {
            return true;
        }
        let now = Instant::now();
        let may_ask = self
            .login_asked
            .is_none_or(|asked| now.saturating_duration_since(asked) >= LOGIN_ASK_EVERY);
        if !may_ask {
            return false;
        }
        self.login_asked = Some(now);
        self.login = system.name_owner(LOGIN_NAME);
        from_the_owner(sender, self.login.as_deref())
    }

    /// The bus setup: the item's name, the rules, the system bus, and the first registration.
    fn start(&mut self, bus: &mut Bus, system_bus: Option<&Path>) {
        let _ = bus.request_name(&self.name);
        for rule in SESSION_RULES {
            let _ = bus.add_match(rule);
        }
        self.system = Bus::system(system_bus).ok().map(|mut system| {
            let _ = system.add_match(SYSTEM_RULE);
            self.login = system.name_owner(LOGIN_NAME);
            self.login_asked = Some(Instant::now());
            system
        });
        self.refresh(bus, true);
    }

    /// Reads the watcher and sends the item's state to the driver. With `register`, the item is
    /// also registered with a watcher that is on the bus (design 3.4).
    fn refresh(&mut self, bus: &mut Bus, register_now: bool) {
        let owner = has_owner(bus, crate::watcher::WATCHER_NAME);
        let mut host = false;
        if owner {
            if register_now {
                let _ = register(bus, &self.name);
            }
            host = host_registered(bus);
        }
        self.tell(icon_state_for_host(owner, host));
    }

    /// Carries out one command of the driver.
    fn command(&mut self, bus: &mut Bus, command: ToUi) {
        match command {
            ToUi::Icon(rows) => {
                if self.item.set_rows(rows) {
                    self.item.announce(bus);
                }
            }
            ToUi::Balloon(status) => {
                let words = balloon(status.as_deref(), self.shown);
                let link = words.link.clone();
                let shown = notify(bus, &words, &wren_core::linux_tray::action_label());
                let id = shown.as_ref().map(|shown| shown.id);
                self.last_notice = shown.zip(link);
                let _ = self.to_driver.send(Msg::Answer(answer_linux(id)));
            }
            ToUi::Ping => {
                let _ = self.to_driver.send(Msg::UiAlive);
            }
        }
    }

    /// A signal from the bus: the watcher's name, the host's registration, or an action of a
    /// notification (design 4.2, 2.4).
    fn signal(&mut self, bus: &mut Bus, signal: &Message) {
        let member = signal.member.clone().unwrap_or_default();
        match member.as_str() {
            "NameOwnerChanged" => {
                if from_the_bus(signal.sender.as_deref())
                    && let Some((name, new_owner)) = name_owner_changed(signal)
                    && name == crate::watcher::WATCHER_NAME
                {
                    if new_owner.is_empty() {
                        self.tell(IconState::Hidden);
                    } else {
                        self.refresh(bus, true);
                    }
                }
            }
            "StatusNotifierHostRegistered" => self.refresh(bus, false),
            "ActionInvoked" => {
                let id = signal.u32_arg(0);
                let key = signal.text_arg(1).map(str::to_owned);
                if let (Some(id), Some(key)) = (id, key)
                    && let Some((shown, url)) = self.last_notice.clone()
                    && action_is_ours(
                        (shown.id, &shown.by),
                        (id, &key),
                        OPEN_ACTION,
                        signal.sender.as_deref(),
                    )
                {
                    self.open_link(bus, &url);
                }
            }
            _ => {}
        }
    }
}

/// What the driver's thread holds: the notice files, the log, its id and its channels.
struct DriverContext {
    files: LinuxNoticeFiles,
    me: ProcessId,
    log: Option<LinuxLog>,
    to_reader: Sender<()>,
    to_ui: Sender<ToUi>,
    done: Sender<()>,
}

/// The driver's loop (design 3.4): it waits for the next message or its next wake, takes the step,
/// and carries out what the step asks for. A panic in the step gives the safe answer (design 3.2).
fn run_driver(mut ctx: DriverContext, inbox: Receiver<Msg>, clock: SystemClock) {
    let mut driver = Driver::with_balloon_needs_icon(ctx.me, false);
    let local = LinuxLocalTime;
    let procs = LinuxProcessInfo;
    let mut last_good: Option<Status> = None;
    loop {
        let wait = driver.wait_for(clock.steady());
        let msg = match inbox.recv_timeout(wait) {
            Ok(msg) => msg,
            Err(RecvTimeoutError::Timeout) => Msg::Tick,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if let Msg::Read(handed) = &msg
            && let Outcome::Good(status) = check(handed.clone(), clock.wall())
        {
            last_good = Some(*status);
        }
        let env = Env {
            clock: &clock,
            files: &ctx.files as &dyn NoticeFiles,
            procs: &procs,
            local: &local,
            version: VERSION,
        };
        let cmds =
            guarded(|| driver.handle(msg, &env)).unwrap_or_else(|| driver.after_panic(VERSION));
        for cmd in cmds {
            match cmd {
                Cmd::StartRead => {
                    let _ = ctx.to_reader.send(());
                }
                Cmd::Balloon => {
                    let _ = ctx
                        .to_ui
                        .send(ToUi::Balloon(last_good.clone().map(Box::new)));
                }
                Cmd::Icon(rows) => {
                    let _ = ctx.to_ui.send(ToUi::Icon(rows));
                }
                Cmd::Log(event) => {
                    if let Some(log) = ctx.log.as_mut() {
                        let _ = log.write(clock.wall(), event);
                    }
                }
                Cmd::PingUi => {
                    let _ = ctx.to_ui.send(ToUi::Ping);
                }
                Cmd::Stopped => {
                    let _ = ctx.done.send(());
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_codes_and_the_version_are_the_documented_ones() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_FAILED, 1);
        assert!(!VERSION.is_empty());
    }

    #[test]
    fn the_driver_is_told_an_item_state_once_and_again_only_when_it_changes() {
        let (to_driver, inbox) = channel::<Msg>();
        let mut ui = Ui::new(to_driver);
        // What a flood of "a host has registered" signals does: the tray looks each time, and
        // the answer is the same each time.
        for _ in 0..10_000 {
            ui.tell(IconState::Hidden);
        }
        assert!(!ui.shown);
        assert!(matches!(
            inbox.try_recv(),
            Ok(Msg::ItemState(IconState::Hidden))
        ));
        assert!(
            inbox.try_recv().is_err(),
            "the same state is not sent again"
        );
        ui.tell(IconState::Shown);
        ui.tell(IconState::Shown);
        assert!(ui.shown);
        assert!(matches!(
            inbox.try_recv(),
            Ok(Msg::ItemState(IconState::Shown))
        ));
        ui.tell(IconState::Hidden);
        assert!(matches!(
            inbox.try_recv(),
            Ok(Msg::ItemState(IconState::Hidden))
        ));
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn the_link_opens_again_only_after_the_wait() {
        let (to_driver, _inbox) = channel::<Msg>();
        let mut ui = Ui::new(to_driver);
        let now = Instant::now();
        assert!(ui.may_open(now), "the first choice opens");
        ui.opened = Some(now);
        assert!(!ui.may_open(now), "a second choice at once does not");
        assert!(!ui.may_open(now + OPEN_EVERY - Duration::from_millis(1)));
        assert!(
            ui.may_open(now + OPEN_EVERY),
            "after the wait it opens again"
        );
    }

    #[test]
    fn an_answer_is_shown_only_for_an_id() {
        assert_eq!(answer_linux(Some(3)), Answer::Shown);
        assert_eq!(answer_linux(None), Answer::Refused);
    }
}
