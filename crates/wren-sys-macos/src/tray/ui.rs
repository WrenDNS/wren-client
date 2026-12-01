// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status item, its menu, the timer, the wake observer and the hand-over from other threads
//! (design sections 2.2, 2.3, 2.6, 3.4 and 5.4). Everything here runs on the main thread, except
//! [`UiSender`], which only queues a command and wakes the main thread.
//!
//! The single target object is made on the main thread and kept for the process's life. Other
//! threads reach it only with `performSelectorOnMainThread:` on the selector `drain:`, so no Rust
//! state is touched from another thread.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSBitmapImageRep, NSEvent, NSEventModifierFlags, NSEventType,
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
    NSWindowOcclusionState, NSWorkspace, NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSInteger, NSNotification, NSObject,
    NSObjectProtocol, NSPoint, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer, NSURL,
};
use wren_core::art::{Style, mark};
use wren_core::driver::Msg;
use wren_core::macos_tray::{
    ICON_SIDE, IconPlan, IconReport, Mailbox, MenuAction, Placement, WorkspaceNote, icon_plan,
    icon_state, menu_changed, menu_items, quit_kind, quit_reaction, status_item_ready,
    workspace_reaction,
};
use wren_core::panel::Row;
use wren_core::tray::{Choice, choose};

use super::notify;

/// The exit code of a start that cannot run (the main thread is not the one AppKit needs).
const EXIT_FAILED: i32 = 1;
/// How long the timer waits between two looks at the stop flag, the driver's acknowledgement and
/// the icon's placement.
const TIMER_EVERY: f64 = 2.0;
/// How long a stop waits for the driver's acknowledgement before the process ends anyway (design
/// 5.3).
const STOP_WAIT: Duration = Duration::from_secs(5);
/// How long a quit (a session end or a quit request) waits for the driver's acknowledgement (design
/// 5.3). The bound is this time, measured from the quit: a one-shot timer set at the quit, in the
/// run loop's common modes, ends the run when it is due (see `quitDeadline:`), so a stuck driver
/// never holds a sign-out for longer. The driver deletes the presence file at once, so the wait is
/// short.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// The keyword of the quit reason, an attribute of the quit Apple event (`kAEQuitReason`,
/// `'why?'`).
const QUIT_REASON_KEYWORD: u32 = u32::from_be_bytes(*b"why?");

/// The quit reason of the Apple event being handled, as its four-character code, or `None` when
/// there is no current event or the event gives no reason (design 5.3, 10.6). AppKit calls the
/// application's terminate request while the quit event is the current one, on the main thread.
fn current_quit_reason() -> Option<u32> {
    let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent()?;
    // SAFETY: `attributeDescriptorForKeyword:` takes one keyword (a four-character code, a 32-bit
    // integer) and returns the attribute's descriptor, or nil. The descriptor is retained by the
    // return value, and the event is a live object of this call. The method is not in the typed
    // bindings of objc2-foundation 0.3.2 without the objc2-core-services crate, so it is sent
    // directly.
    let reason: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![&*event, attributeDescriptorForKeyword: QUIT_REASON_KEYWORD] };
    Some(reason?.enumCodeValue())
}

/// Where a link goes: the system's URL handler, or a file in a test folder (the test hooks only).
#[derive(Debug, Clone)]
pub enum Opener {
    /// `NSWorkspace` opens the checked address in the browser.
    Workspace,
    /// The address is written to this file instead, so a test sees it and nothing opens.
    Record(PathBuf),
}

impl Opener {
    /// Hands the checked address on. A failed write to a test file is ignored.
    fn open(&self, url: &str) {
        match self {
            Self::Workspace => open_with_workspace(url),
            Self::Record(path) => {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{url}");
                }
            }
        }
    }
}

/// Opens an address with `NSWorkspace`. The address has passed `wren-core`'s check, so it is one
/// `https` string with nothing a shell could read (design 4.1 step 12, 10.4).
fn open_with_workspace(url: &str) {
    let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return;
    };
    NSWorkspace::sharedWorkspace().openURL(&address);
}

/// What the driver asks the main thread to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCmd {
    /// The icon is wanted with these panel rows, or not wanted (`None`).
    Icon(Option<Vec<Row>>),
    /// Show the sign-in notification now (design 2.4). The answer comes back as a message.
    Balloon,
    /// Answer the driver's ping (design 3.4) with `Msg::UiAlive`.
    Ping,
}

/// The process's target object, as an address. It is leaked at start, so the address stays valid
/// for the process's life, and any thread may send it the `drain:` selector.
static TARGET: OnceLock<usize> = OnceLock::new();

/// The commands the worker queues for the main thread, in the order posted.
pub type Commands = Arc<Mailbox<UiCmd>>;

/// The worker's side of the hand-over: queues a command and wakes the main thread.
#[derive(Debug, Clone)]
pub struct UiSender {
    queue: Commands,
}

/// A command queue for the main thread: the sender for the worker, and the queue [`run`] drains.
pub fn command_channel() -> (UiSender, Commands) {
    let queue: Commands = Arc::new(Mailbox::new());
    (
        UiSender {
            queue: Arc::clone(&queue),
        },
        queue,
    )
}

impl UiSender {
    /// Queues `cmd`. The main thread is woken only when the queue was empty: one wake carries every
    /// command queued before it runs (see [`Mailbox::post`]).
    pub fn send(&self, cmd: UiCmd) -> bool {
        if self.queue.post(cmd) {
            wake_main();
        }
        true
    }

    /// Wakes the main thread so it looks at its queues now (used after the driver's
    /// acknowledgement).
    pub fn wake(&self) {
        wake_main();
    }
}

/// Asks the main thread to run `drain:`. Before [`run`] has made the target, there is nothing to
/// wake; the timer finds the queued command within its period.
fn wake_main() {
    let Some(address) = TARGET.get().copied() else {
        return;
    };
    // SAFETY: `address` is the target object, leaked by `run` for the process's life, so the
    // pointer is valid for as long as the process runs, and the reference is only used to send a
    // message.
    let target = unsafe { &*(address as *const AnyObject) };
    // SAFETY: `performSelectorOnMainThread:` may be sent from any thread. The selector `drain:` is
    // one the target implements with one object argument, and it runs on the main thread, where the
    // object's state is used. No argument object is passed.
    let _: () = unsafe {
        msg_send![target, performSelectorOnMainThread: sel!(drain:), withObject: None::<&AnyObject>, waitUntilDone: false]
    };
}

/// What [`run`] needs from the program.
pub struct RunArgs {
    /// Where the main thread reports: the notification's answer, the ping's answer, the icon's
    /// state, and the stop.
    pub to_driver: Sender<Msg>,
    /// The commands from the worker (see [`command_channel`]).
    pub commands: Commands,
    /// The driver's acknowledgement that it has stopped.
    pub acks: Receiver<()>,
    /// Where a link goes.
    pub opener: Opener,
    /// Whether a stop signal has arrived (design 5.3).
    pub stop_requested: fn() -> bool,
    /// Started on the main thread once the target exists and before the run loop starts: the worker
    /// threads begin here, so nothing they send is lost.
    pub start: Box<dyn FnOnce()>,
}

/// The target's instance variables: the channels and the options it was made with, and the state
/// only the main thread touches.
pub struct Ivars {
    to_driver: Sender<Msg>,
    commands: Commands,
    acks: Receiver<()>,
    stop_requested: fn() -> bool,
    opener: Opener,
    state: RefCell<State>,
    exit_code: Cell<Option<i32>>,
    /// Whether the quit has been started: it runs once, however many times the system asks.
    quit_started: Cell<bool>,
    /// When the quit was passed to the driver, for the wait that ends it if the driver is stuck.
    quit_sent_at: Cell<Option<Instant>>,
    /// Whether the system's terminate request is waiting for this application's answer.
    terminate_waiting: Cell<bool>,
}

/// The state the main thread keeps between calls.
#[derive(Default)]
struct State {
    /// The status item, while the icon is wanted.
    item: Option<Retained<NSStatusItem>>,
    /// The panel rows of the menu, for choosing a link.
    rows: Vec<Row>,
    /// The icon state last sent to the driver.
    last_sent: Option<wren_core::ifaces::IconState>,
    /// When the stop was passed to the driver, so a stop never waits for it for long.
    stop_sent_at: Option<Instant>,
    /// Whether the driver has been told to stop.
    stop_sent: bool,
    /// What the driver was last told about the icon being added.
    report: IconReport,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class adds no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    #[name = "WrenTrayTarget"]
    struct Target;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        // SAFETY: the signature matches the selector: one object argument, no result.
        #[unsafe(method(drain:))]
        fn drain(&self, _argument: Option<&AnyObject>) {
            self.service();
        }

        // SAFETY: the timer passes its own object; the signature matches.
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            self.service();
        }

        // SAFETY: the menu item passes itself; the signature matches.
        #[unsafe(method(menuChosen:))]
        fn menu_chosen(&self, sender: Option<&AnyObject>) {
            self.chosen(sender);
        }

        // SAFETY: the notification centre passes the notification; the signature matches.
        #[unsafe(method(wake:))]
        fn wake(&self, _notification: Option<&NSNotification>) {
            self.workspace(WorkspaceNote::Wake);
        }

        // SAFETY: the timer passes its own object; the signature matches the selector.
        #[unsafe(method(quitDeadline:))]
        fn quit_deadline(&self, _timer: Option<&AnyObject>) {
            // The quit waits no longer than QUIT_WAIT. An acknowledgement that has come is the
            // answer, and a driver that ended without one gives a failure, as in `check_driver`.
            // `finish` removes the status item, which a quit does anyway.
            let code = match self.ivars().acks.try_recv() {
                Err(TryRecvError::Disconnected) => EXIT_FAILED,
                Ok(()) | Err(TryRecvError::Empty) => 0,
            };
            self.finish(code);
        }
    }

    // SAFETY: the protocol's methods are optional, and the one implemented below has the signature
    // AppKit calls it with.
    unsafe impl NSApplicationDelegate for Target {
        // SAFETY: AppKit passes the application object; the signature matches the selector. A quit
        // is never refused (design 5.3): the answer is "later" only while the driver's
        // acknowledgement is awaited, and `finish` gives the answer "now" then.
        #[unsafe(method(applicationShouldTerminate:))]
        fn application_should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            self.start_quit(quit_reaction(quit_kind(current_quit_reason())));
            let ivars = self.ivars();
            if ivars.exit_code.get().is_some() {
                return NSApplicationTerminateReply::TerminateNow;
            }
            ivars.terminate_waiting.set(true);
            NSApplicationTerminateReply::TerminateLater
        }
    }
);

impl Target {
    /// The target as a plain object, for the APIs that take one.
    fn as_object(&self) -> &AnyObject {
        self
    }

    /// The target with its channels and options, not yet registered anywhere.
    fn new(mtm: MainThreadMarker, ivars: Ivars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }

    /// The main thread's work for one call: the queued commands, the acknowledgement, the stop, and
    /// the icon's placement. Every entry point ends here.
    fn service(&self) {
        let commands = self.ivars().commands.take_all();
        for command in commands {
            self.apply(command);
        }
        self.check_driver();
        self.check_stop();
        self.check_placement();
    }

    /// Carries out one command from the worker.
    fn apply(&self, command: UiCmd) {
        match command {
            UiCmd::Icon(rows) => self.apply_icon(rows),
            UiCmd::Balloon => notify::sign_in_balloon(self.ivars().to_driver.clone()),
            UiCmd::Ping => {
                let _ = self.ivars().to_driver.send(Msg::UiAlive);
            }
        }
    }

    /// Shows the status item with its menu and picture, or removes it. The status item is made the
    /// first time the icon is wanted, and the driver is told whether it was added, once per change
    /// (a removal is told as not added, as the Windows tray tells it). The menu is made again only
    /// when the rows changed. An item that cannot be made ready (no button, no picture) is taken
    /// down and reported as not added, and the next command tries again (design 4.2, 4.4).
    fn apply_icon(&self, rows: Option<Vec<Row>>) {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let mut state = ivars.state.borrow_mut();
        match icon_plan(rows.as_deref()) {
            IconPlan::Remove => {
                if let Some(item) = state.item.take() {
                    NSStatusBar::systemStatusBar().removeStatusItem(&item);
                }
                state.rows.clear();
                state.last_sent = None;
                if let Some(msg) = state.report.note(false) {
                    let _ = ivars.to_driver.send(msg);
                }
            }
            IconPlan::Show {
                tooltip,
                accessible,
            } => {
                let rows = rows.unwrap_or_default();
                let fresh = state.item.is_none();
                if fresh {
                    let item = NSStatusBar::systemStatusBar()
                        .statusItemWithLength(NSVariableStatusItemLength);
                    let button = item.button(mtm);
                    let picture = picture(ICON_SIDE);
                    if !status_item_ready(button.is_some(), picture.is_some()) {
                        NSStatusBar::systemStatusBar().removeStatusItem(&item);
                        state.last_sent = None;
                        if let Some(msg) = state.report.note(false) {
                            let _ = ivars.to_driver.send(msg);
                        }
                        return;
                    }
                    keep_visible(&item);
                    if let (Some(button), Some(picture)) = (button, picture) {
                        button.setImage(Some(&picture));
                        button.setToolTip(Some(&NSString::from_str(&tooltip)));
                        button.setAccessibilityLabel(Some(&NSString::from_str(&accessible)));
                    }
                    state.item = Some(item);
                }
                if fresh || menu_changed(Some(&state.rows), &rows) {
                    let menu = self.build_menu(&rows);
                    if let Some(item) = state.item.as_ref() {
                        item.setMenu(Some(&menu));
                    }
                    state.rows = rows;
                }
                if let Some(msg) = state.report.note(true) {
                    let _ = ivars.to_driver.send(msg);
                }
            }
        }
    }

    /// The menu for the panel rows: one item per row, text rows with no action, the link row with
    /// the target's action and its index as the tag.
    fn build_menu(&self, rows: &[Row]) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        // The items keep their own look: nothing is greyed by the menu (design 2.3, V2).
        menu.setAutoenablesItems(false);
        for item in menu_items(rows) {
            let title = NSString::from_str(&item.title);
            let (action, tag) = match item.action {
                MenuAction::None => (None, 0),
                MenuAction::Choose(index) => (Some(sel!(menuChosen:)), index),
            };
            // SAFETY: the title is a string object and the action, when given, is the target's
            // selector.
            let entry = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &title,
                    action,
                    &NSString::from_str(""),
                )
            };
            if action.is_some() {
                // SAFETY: the target is this object, which the process keeps for its whole life
                // (see `run`), so the menu item's weak reference to it stays valid.
                unsafe { entry.setTarget(Some(self.as_object())) };
                entry.setTag(NSInteger::try_from(tag).unwrap_or(0));
            }
            menu.addItem(&entry);
        }
        menu
    }

    /// Choosing a menu item: a link goes through `wren-core`'s check and the opener, and any other
    /// row does nothing.
    fn chosen(&self, sender: Option<&AnyObject>) {
        let Some(item) = sender.and_then(|object| object.downcast_ref::<NSMenuItem>()) else {
            return;
        };
        let Ok(index) = usize::try_from(item.tag()) else {
            return;
        };
        let ivars = self.ivars();
        // The state is let go before the address is handed on: the system's opener may run this
        // thread's loop, and a command that arrives then must find the state free.
        let choice = choose(&ivars.state.borrow().rows, index);
        if let Choice::Open(url) = choice {
            ivars.opener.open(&url);
        }
    }

    /// A workspace note (design 3.4, 5.4): the wake sends the driver its message; a session change
    /// is not acted on.
    fn workspace(&self, note: WorkspaceNote) {
        if let Some(msg) = workspace_reaction(note) {
            let _ = self.ivars().to_driver.send(msg);
        }
    }

    /// Asks the driver's acknowledgement, without waiting. A driver that ended without one ends the
    /// run with a failure code. A quit the driver has not answered in [`QUIT_WAIT`] ends the run
    /// anyway, so a stuck driver never holds a sign-out for longer.
    fn check_driver(&self) {
        let ivars = self.ivars();
        match ivars.acks.try_recv() {
            Ok(()) => self.finish(0),
            Err(TryRecvError::Disconnected) => self.finish(EXIT_FAILED),
            Err(TryRecvError::Empty) => {
                let overdue = ivars
                    .quit_sent_at
                    .get()
                    .is_some_and(|sent| sent.elapsed() >= QUIT_WAIT);
                if overdue {
                    self.finish(0);
                }
            }
        }
    }

    /// Passes a stop signal to the driver once, and ends the run when the driver does not answer in
    /// time (design 5.3).
    fn check_stop(&self) {
        let ivars = self.ivars();
        let mut state = ivars.state.borrow_mut();
        if !state.stop_sent && (ivars.stop_requested)() {
            state.stop_sent = true;
            state.stop_sent_at = Some(Instant::now());
            let _ = ivars.to_driver.send(Msg::Stop);
        }
        let overdue = state
            .stop_sent_at
            .is_some_and(|sent| sent.elapsed() >= STOP_WAIT);
        drop(state);
        if overdue {
            self.finish(0);
        }
    }

    /// Reports the status item's placement to the driver when it changed (design 4.2, V13).
    fn check_placement(&self) {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let mut state = ivars.state.borrow_mut();
        let Some(item) = state.item.as_ref() else {
            return;
        };
        keep_visible(item);
        let placement = item.button(mtm).map(|button| {
            let window = button.window();
            let has_window = window.is_some();
            let on_screen = window.as_ref().is_some_and(|w| w.screen().is_some());
            let occlusion_visible = window
                .as_ref()
                .is_some_and(|w| w.occlusionState().contains(NSWindowOcclusionState::Visible));
            Placement {
                has_window,
                on_screen,
                occlusion_visible,
            }
        });
        let now = icon_state(placement);
        if state.last_sent != Some(now) {
            state.last_sent = Some(now);
            let _ = ivars.to_driver.send(Msg::IconSeen(now));
        }
    }

    /// Starts the quit (design 5.3): `msg` is the session end or the quit request. The driver
    /// deletes the presence file, as at a stop, and then acknowledges, which ends the run in
    /// [`Target::check_driver`]. It runs at most once, and it never waits here, so the main thread
    /// stays free while the driver works (the hand-over wakes it when the acknowledgement comes).
    fn start_quit(&self, msg: Msg) {
        let ivars = self.ivars();
        if ivars.quit_started.replace(true) {
            return;
        }
        let _ = ivars.to_driver.send(msg);
        ivars.quit_sent_at.set(Some(Instant::now()));
        // The wait's end is a timer in the common modes: AppKit waits for the answer in the modal
        // panel mode, where the tick timer (default mode only) does not fire. SAFETY: the selector
        // is `quitDeadline:`, which the target implements with one object argument. The timer is
        // added to this thread's run loop, which keeps it until it fires once.
        unsafe {
            let deadline = NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                QUIT_WAIT.as_secs_f64(),
                self.as_object(),
                sel!(quitDeadline:),
                None,
                false,
            );
            NSRunLoop::currentRunLoop().addTimer_forMode(&deadline, NSRunLoopCommonModes);
        }
    }

    /// Ends the run with `code`: the status item goes, and the run loop stops.
    fn finish(&self, code: i32) {
        let ivars = self.ivars();
        if ivars.exit_code.get().is_some() {
            return;
        }
        ivars.exit_code.set(Some(code));
        if let Some(item) = ivars.state.borrow_mut().item.take() {
            NSStatusBar::systemStatusBar().removeStatusItem(&item);
        }
        let app = NSApplication::sharedApplication(self.mtm());
        if ivars.terminate_waiting.replace(false) {
            // The system's terminate request waits for this answer. A yes reply makes AppKit end
            // the process itself with status 0, which is the clean stop's code (design 5.3). A
            // failure is ended here with its own code instead. Nothing after `run` is needed on
            // this path: the log is written line by line, the instance lock is a `flock` that the
            // process exit releases, and the presence file is left as the driver left it, as with
            // the yes reply.
            if code != 0 {
                std::process::exit(code);
            }
            app.replyToApplicationShouldTerminate(true);
        }
        app.stop(None);
        // `stop:` takes effect when the loop next looks at its events, so an application event is
        // posted to make it look now (the usual way to end a run loop from a callback).
        let wake = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::ZERO,
            NSEventModifierFlags(0),
            0.0,
            0,
            None,
            0,
            0,
            0,
        );
        if let Some(event) = wake {
            app.postEvent_atStart(&event, true);
        }
    }
}

/// Makes the status item visible when AppKit holds it as not visible. AppKit takes the item's
/// visibility from the program's defaults when it makes the item, and a person can store such a
/// default for their own programs. Wren offers no way to hide the notice (design 5.3, 10.6), so the
/// item is set visible when it is made and at every look at its placement. An item the system
/// itself keeps out of view is not changed by this, and is reported as hidden (design 4.2).
fn keep_visible(item: &NSStatusItem) {
    if !item.isVisible() {
        item.setVisible(true);
    }
}

/// The template picture of the status item: the placeholder mark of `wren-core` at `side` pixels,
/// shown at half that size in points. A template image is coloured by the system (design 2.2).
fn picture(side: u32) -> Option<Retained<NSImage>> {
    let bytes = mark(side, Style::Colour)?;
    let pixels = NSInteger::try_from(side).ok()?;
    let row_bytes = NSInteger::try_from(side.checked_mul(4)?).ok()?;
    let points = f64::from(side) / 2.0;
    // SAFETY: NULL planes ask the representation to allocate its own buffer. The colour space name
    // is a constant of AppKit, and the other values describe 8-bit RGBA rows of `row_bytes` bytes.
    let rep: Retained<NSBitmapImageRep> = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            ptr::null_mut(),
            pixels,
            pixels,
            8,
            4,
            true,
            false,
            objc2_app_kit::NSCalibratedRGBColorSpace,
            row_bytes,
            32,
        )
    }?;
    let data = rep.bitmapData();
    let side_len = usize::try_from(side).ok()?;
    let expected = side_len.checked_mul(side_len)?.checked_mul(4)?;
    if data.is_null() || bytes.len() != expected {
        return None;
    }
    // SAFETY: the representation allocated `side * side * 4` bytes at `data` (its rows are
    // `row_bytes` long, which is `side * 4`), and `bytes` holds exactly that many, so the copy
    // stays inside both.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
    rep.setSize(NSSize::new(points, points));
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(points, points));
    image.addRepresentation(&rep);
    image.setTemplate(true);
    Some(image)
}

/// Starts the run loop on the main thread: the status item's target, the wake observer and the
/// timer, then the worker threads through `start`, then the application loop until a stop. Returns
/// the exit code: 0 for a clean stop (design 5.3), 1 when the thread is not the main one or the run
/// ends without a stop.
pub fn run(args: RunArgs) -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        return EXIT_FAILED;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let RunArgs {
        to_driver,
        commands,
        acks,
        opener,
        stop_requested,
        start,
    } = args;
    let target = Target::new(
        mtm,
        Ivars {
            to_driver,
            commands,
            acks,
            stop_requested,
            opener,
            state: RefCell::new(State::default()),
            exit_code: Cell::new(None),
            quit_started: Cell::new(false),
            quit_sent_at: Cell::new(None),
            terminate_waiting: Cell::new(false),
        },
    );
    // The one reference the process keeps: the address for the worker's hand-over stays valid after
    // this function returns, so it is never freed. The application's delegate is weak, so the same
    // object is kept alive by this reference too.
    let address = Retained::into_raw(target.clone()) as usize;
    let _ = TARGET.set(address);
    app.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    // SAFETY: the selector is `wake:`, which the target implements with the notification's
    // signature. The observer is removed by nothing: the process ends with the run loop.
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserver_selector_name_object(
                &target,
                sel!(wake:),
                Some(NSWorkspaceDidWakeNotification),
                None,
            );
    }
    // SAFETY: the selector is `tick:`, which the target implements. The timer is scheduled on this
    // thread's run loop and holds the target while it runs.
    let _timer: Retained<NSTimer> = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            TIMER_EVERY,
            &target,
            sel!(tick:),
            None,
            true,
        )
    };
    start();
    app.run();
    target.ivars().exit_code.get().unwrap_or(EXIT_FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_opener_writes_the_checked_address_to_its_file_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("wren-test-opener-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder for the test");
        let file = dir.join("opened.txt");
        let opener = Opener::Record(file.clone());
        opener.open("https://xdr.example.test/monitoring");
        let text = std::fs::read_to_string(&file).expect("the file was written");
        assert_eq!(text, "https://xdr.example.test/monitoring\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_is_queued_for_the_main_thread_in_order() {
        let (sender, queue) = command_channel();
        // No target exists in a unit test, so the wake does nothing; the queue still holds the
        // commands.
        assert!(sender.send(UiCmd::Ping));
        assert!(sender.send(UiCmd::Balloon));
        assert_eq!(queue.take_all(), vec![UiCmd::Ping, UiCmd::Balloon]);
    }
}
