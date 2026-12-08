// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user interface thread of the tray (design 2.2, 2.3, 2.4, 2.6, 3.4, 10.4): the hidden window and
//! its message loop, the notification-area icon and its tooltip, the menu, the sign-in toast, and the
//! messages the system sends (the taskbar's re-creation, power, session end, DPI and settings).
//!
//! This thread opens no file and asks no process anything (design 3.4). Every decision comes from
//! wren-core: what a menu row does, what the toast says, which icon is wanted and with which rows.
//! What is answered goes back to the driver's thread as a message.
//!
//! The state lives in a thread-local, because the window procedure runs on this thread only. No
//! borrow of it is held across a call that can run a nested message loop (the menu).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, RGBQUAD, ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowExW,
    GetCursorPos, GetMessageW, HICON, HMENU, ICONINFO, IDI_APPLICATION, LoadIconW, MF_STRING, MSG,
    MSGFLT_DISALLOW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SPI_GETHIGHCONTRAST, SW_SHOWNORMAL,
    SetForegroundWindow, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
    WM_DPICHANGED, WM_ENDSESSION, WM_NULL, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_SETTINGCHANGE,
    WM_USER, WNDCLASSEXW,
};
use wren_core::art::{self, Style};
use wren_core::driver::Msg;
use wren_core::panel::Row;
use wren_core::tray::{
    Choice, TaskbarStep, after_taskbar_created, balloon, callback_is_for, choose, first_chars,
    icon_check_due, shuts_out_lower_senders, toast_xml, tooltip, windows_menu_text,
};

use super::launch::Opener;
use super::toast;
use super::worker::Inbound;

/// The window message the notification-area icon sends (design 3.4).
pub const WM_APP_TRAY: u32 = WM_APP + 1;
/// The window message that says the user interface has commands waiting (driver to window).
pub const WM_APP_CMD: u32 = WM_APP + 2;
/// The window message that says the stop event was signalled (design 5.3).
pub const WM_APP_STOP: u32 = WM_APP + 3;
/// The window message with which the driver asks whether this thread is alive (design 3.4).
pub const WM_APP_PING: u32 = WM_APP + 5;
/// The window message a test posts to choose a menu row by its index (test hooks only).
#[cfg(feature = "test-hooks")]
pub const WM_APP_TEST_CHOOSE: u32 = WM_APP + 4;
/// The window message a test posts to build and destroy the panel's menu many times, to measure that no
/// system object is left behind (test hooks only). The count is the first parameter.
#[cfg(feature = "test-hooks")]
pub const WM_APP_TEST_MENUS: u32 = WM_APP + 6;
/// The window message a test posts to make the user interface thread panic, to see the hook's line and
/// the exit code (test hooks only).
#[cfg(feature = "test-hooks")]
pub const WM_APP_TEST_PANIC: u32 = WM_APP + 7;

/// The notification-area event for a key that selects the icon (`WM_USER` + 1, design 2.6).
const NIN_KEYSELECT: u32 = WM_USER + 1;
/// The icon's id in the notification area. The product uses no `guidItem` in this build (design 6).
const ICON_ID: u32 = 1;
/// The first menu command id; a row's id is this plus its index.
const MENU_FIRST: u32 = 100;
/// How long the stop waits for the driver to say it has stopped (design 5.3).
const STOP_ACK_WAIT: Duration = Duration::from_secs(3);
/// The DPI a window reports when the system does not give one.
const DEFAULT_DPI: u32 = 96;
/// The icon's side in pixels when the system gives none that the art can draw.
const FALLBACK_SIDE: u32 = 16;

/// What the driver's thread asks the user interface to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCmd {
    /// The icon is wanted with these panel rows, or not wanted (`None`).
    Icon(Option<Vec<Row>>),
    /// Show the sign-in toast (design 2.4). It needs no icon.
    Balloon,
}

/// The channels the user interface uses.
pub struct Channels {
    /// To the driver's inbox.
    pub inbound: Sender<Inbound>,
    /// From the driver's thread.
    pub commands: Receiver<UiCmd>,
    /// The driver's answer that it has stopped.
    pub acks: Receiver<()>,
    /// The application ID the toast is sent under, or none (design 2.4): the product's and a test run's
    /// are different; a run with none shows no toast.
    pub app_id: Option<String>,
}

/// The state of the user interface thread.
struct Ui {
    window: HWND,
    inbound: Sender<Inbound>,
    commands: Receiver<UiCmd>,
    acks: Receiver<()>,
    /// The application ID of the toast, or none.
    app_id: Option<String>,
    opener: Opener,
    taskbar_created: u32,
    show_notice: u32,
    /// The icon is on the taskbar now.
    icon_present: bool,
    /// The panel the icon is wanted with, or `None` when no icon is wanted.
    wanted: Option<Vec<Row>>,
    /// The last add result the driver was told about, so it is told only of a change.
    reported: Option<bool>,
    /// The icon picture, or null.
    icon: HICON,
    /// The picture is this program's own (destroyed by it), not the system's shared stand-in.
    icon_owned: bool,
    /// The side of `icon` in pixels, and its look.
    side: u32,
    style: Style,
    /// A stop has begun; a second one does nothing.
    stopping: bool,
    /// Senders of a lower integrity level are shut out of the callback and the taskbar message.
    shut_lower: bool,
    /// When the taskbar last took the icon's record (an add or a check).
    checked: Option<Instant>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// True while a toast try runs on this thread. A single-threaded apartment can run messages during
    /// an outgoing call, so a second request that arrives then is dropped (design 3.4).
    static IN_TOAST: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on the state, when it exists and no other borrow is held.
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        slot.as_mut().map(f)
    })
}

/// A string as the wide characters the system takes, with a terminating zero.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies `text` into a fixed wide buffer with a terminating zero, cut so no surrogate pair is split.
fn copy_wide(buffer: &mut [u16], text: &str) {
    let room = buffer.len().saturating_sub(1);
    let mut units: Vec<u16> = text.encode_utf16().take(room).collect();
    if units
        .last()
        .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
    {
        units.pop();
    }
    for (slot, unit) in buffer.iter_mut().zip(units.iter()) {
        *slot = *unit;
    }
    let end = units.len().min(buffer.len().saturating_sub(1));
    if let Some(slot) = buffer.get_mut(end) {
        *slot = 0;
    }
}

/// Creates the hidden window and records the user interface's state on this thread. The window is a
/// top-level window that is never shown, not a message-only window, because those do not get the
/// `TaskbarCreated` broadcast (design 3.4).
pub fn create(
    class: &str,
    show_name: &str,
    opener: Opener,
    channels: Channels,
) -> Result<HWND, &'static str> {
    // SAFETY: a plain call with a constant context value; the answer is not needed, because a process
    // that cannot set it keeps the system's scaling, which the icon size still follows.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let class_text = wide(class);
    // SAFETY: no module name means the program's own module.
    let instance = unsafe { GetModuleHandleW(null()) };
    let class_record = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(window_procedure),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_text.as_ptr(),
        hIconSm: null_mut(),
    };
    // SAFETY: `class_record` and the name it points to live for the call.
    if unsafe { RegisterClassExW(&class_record) } == 0 {
        return Err("window-class");
    }
    // SAFETY: the class is registered above; every pointer argument is null or a live wide string.
    let window = unsafe {
        CreateWindowExW(
            0,
            class_text.as_ptr(),
            class_text.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if window.is_null() {
        return Err("window");
    }
    let taskbar_created = register_message("TaskbarCreated");
    let show_notice = register_message(show_name);
    let ui = Ui {
        window,
        inbound: channels.inbound,
        commands: channels.commands,
        acks: channels.acks,
        app_id: channels.app_id,
        opener,
        taskbar_created,
        show_notice,
        icon_present: false,
        wanted: None,
        reported: None,
        icon: null_mut(),
        icon_owned: false,
        side: 0,
        style: Style::Colour,
        stopping: false,
        shut_lower: shuts_out_lower_senders(crate::security::is_elevated()),
        checked: None,
    };
    UI.with(|cell| *cell.borrow_mut() = Some(ui));
    super::panic::WINDOW.store(window as usize, std::sync::atomic::Ordering::SeqCst);
    Ok(window)
}

/// Registers a window message by name and returns its number (0 when the system refuses).
fn register_message(name: &str) -> u32 {
    let text = wide(name);
    // SAFETY: `text` is NUL-terminated and lives for the call.
    unsafe { RegisterWindowMessageW(text.as_ptr()) }
}

/// The most windows of the tray's class a second instance posts to.
const SHOW_WINDOWS_MAX: usize = 32;

/// Posts the sign-in-style notice request to the running tray of this session, found by its window
/// class (design 5.2). `false` when no such window is found or none takes the message: nothing is shown.
///
/// Any program can make a window with the tray's class name, and a search by class gives only the
/// first one. So the message goes to every top-level window of the class (up to a fixed count): a
/// look-alike window cannot take it away from the running tray. The message carries nothing.
pub fn post_show_notice(class: &str, show_name: &str) -> bool {
    let message = register_message(show_name);
    if message == 0 {
        return false;
    }
    let class_text = wide(class);
    let mut posted = false;
    let mut after: HWND = null_mut();
    for _ in 0..SHOW_WINDOWS_MAX {
        // SAFETY: the class name is NUL-terminated and lives for the call; no window name is given. A
        // null parent searches the top-level windows, after the window found last.
        let window = unsafe { FindWindowExW(null_mut(), after, class_text.as_ptr(), null()) };
        if window.is_null() {
            break;
        }
        // SAFETY: `window` came from the search above; a window that has gone fails the post.
        posted |= unsafe { PostMessageW(window, message, 0, 0) } != 0;
        after = window;
    }
    posted
}

/// The message loop of the window's thread: runs until the stop posts its quit message, and returns 0
/// for that clean stop (design 5.3).
///
/// A quit message that no stop of this tray asked for is dropped and the loop goes on. Another program
/// of the same user can post one, and it would end the tray with code 0, which the watcher reads as a
/// clean stop and does not start the tray again (design 5.1). The stop event is the way to stop.
pub fn message_loop() -> i32 {
    // SAFETY: `MSG` is plain data, and the loop fills it before reading it.
    let mut message: MSG = unsafe { zeroed() };
    loop {
        // SAFETY: `message` is a valid output for the call; a null window takes every message of the thread.
        let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if got == 0 {
            if with_ui(|ui| ui.stopping).unwrap_or(false) {
                return 0;
            }
            continue;
        }
        if got < 0 {
            return 1;
        }
        // SAFETY: the message was filled by `GetMessageW` above.
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// The window procedure: the messages of this window, each mapped to one call on the state, then the
/// system's default for the rest.
unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let (taskbar, show) = with_ui(|ui| (ui.taskbar_created, ui.show_notice)).unwrap_or((0, 0));
    if message != 0 && message == taskbar {
        on_taskbar_created();
        return 0;
    }
    if message != 0 && message == show {
        #[cfg(feature = "test-hooks")]
        with_ui(|ui| {
            let _ = ui
                .inbound
                .send(Inbound::Probe("second-instance-asked".to_owned()));
        });
        send(Msg::SecondInstance);
        return 0;
    }
    match message {
        WM_APP_TRAY => {
            on_callback(wparam, lparam);
            0
        }
        WM_APP_CMD => {
            drain_commands();
            0
        }
        WM_APP_STOP => {
            stop();
            0
        }
        WM_APP_PING => {
            #[cfg(feature = "test-hooks")]
            with_ui(|ui| {
                let _ = ui.inbound.send(Inbound::Probe("ping-answered".to_owned()));
            });
            send(Msg::UiAlive);
            0
        }
        #[cfg(feature = "test-hooks")]
        WM_APP_TEST_PANIC => panic!("test panic on the user interface thread"),
        WM_CONTEXTMENU => {
            show_menu(None);
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wparam != 0 {
                stop();
            }
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC as usize || wparam == PBT_APMRESUMESUSPEND as usize
            {
                send(Msg::Wake);
            }
            1
        }
        WM_DPICHANGED | WM_SETTINGCHANGE => {
            refresh_icon();
            0
        }
        // The tray has no close: nothing closes the hidden window but the stop (design 2.3, 5.3). The
        // default would destroy the window and end the tray with code 0 and no stop.
        WM_CLOSE => 0,
        WM_DESTROY => {
            // Only the stop destroys the window. A destroy message that another program posted is not
            // one, and ends nothing.
            if with_ui(|ui| ui.stopping).unwrap_or(false) {
                // SAFETY: a plain call; it posts the quit message to this thread's queue.
                unsafe { PostQuitMessage(0) };
            }
            0
        }
        #[cfg(feature = "test-hooks")]
        WM_APP_TEST_CHOOSE => {
            test_choose(wparam);
            0
        }
        #[cfg(feature = "test-hooks")]
        WM_APP_TEST_MENUS => {
            test_menus(wparam);
            0
        }
        // SAFETY: the default procedure takes the arguments the system gave this procedure.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// Sends a message to the driver's thread.
fn send(msg: Msg) {
    with_ui(|ui| {
        let _ = ui.inbound.send(Inbound::Msg(msg));
    });
}

/// What an event of the notification-area callback asks for (design 3.4, 2.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Callback {
    /// Open the menu: a mouse select, a keyboard select, or the context menu (right click, menu key).
    OpenMenu,
    /// Nothing is done.
    Ignore,
}

/// The meaning of one callback event. Under version 4 the event is the low word of `lparam`, and the
/// right click and the menu key arrive as `WM_CONTEXTMENU` in that word, not as a window message.
fn callback_of(event: u32) -> Callback {
    match event {
        NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU => Callback::OpenMenu,
        _ => Callback::Ignore,
    }
}

/// The anchor point of a menu event under version 4: the signed low and high words of `wparam`, which can
/// be negative on a screen to the left of or above the main one.
fn anchor_of(wparam: WPARAM) -> (i32, i32) {
    let x = i32::from((wparam & 0xffff) as u16 as i16);
    let y = i32::from(((wparam >> 16) & 0xffff) as u16 as i16);
    (x, y)
}

/// The notification-area callback: under version 4 the event is the low word of `lparam` and the
/// icon's id is its high word (design 3.4). A callback for another id is not this icon's.
fn on_callback(wparam: WPARAM, lparam: LPARAM) {
    let event = u32::try_from(lparam & 0xffff).unwrap_or(0);
    let id = u32::try_from((lparam >> 16) & 0xffff).unwrap_or(u32::MAX);
    if !callback_is_for(ICON_ID, id) {
        return;
    }
    match callback_of(event) {
        Callback::OpenMenu => show_menu(Some(anchor_of(wparam))),
        Callback::Ignore => {}
    }
}

/// The driver's commands, in order.
fn drain_commands() {
    // One command at a time, each taken just before it runs: the toast's outgoing call can run a
    // nested drain, which then takes the commands that came after, in order. A batch taken up front
    // would let this loop apply an older icon command after the nested one applied a newer one.
    while let Some(command) = with_ui(|ui| ui.commands.try_recv().ok()).flatten() {
        match command {
            UiCmd::Icon(rows) => {
                with_ui(|ui| apply_icon(ui, rows));
            }
            UiCmd::Balloon => toast_now(),
        }
    }
}

/// The taskbar says it was made again, for example after a restart of Explorer (design 3.4). wren-core
/// decides from whether the taskbar still has the icon: a lost icon is added again at once, and an
/// icon that is still there is kept (the message can come from any program of the same user).
fn on_taskbar_created() {
    with_ui(|ui| {
        let wanted = ui.wanted.is_some();
        let still_there = wanted && modify_icon(ui);
        match after_taskbar_created(wanted, still_there) {
            TaskbarStep::Nothing => {}
            TaskbarStep::Keep => {
                ui.icon_present = true;
                report(ui, true);
            }
            TaskbarStep::Add => {
                // A record the system may still hold in part is cleared first; a delete of an absent
                // icon does nothing.
                delete_icon(ui);
                let added = add_icon(ui);
                ui.icon_present = added;
                report(ui, added);
            }
        }
    });
}

/// Gives the taskbar the icon's record again, without adding it. `false` when the taskbar does not
/// have the icon.
fn modify_icon(ui: &mut Ui) -> bool {
    ensure_icon(ui);
    let record = icon_record(ui, NIF_MESSAGE | NIF_ICON);
    // SAFETY: `record` is a complete record of this process's icon, alive for the call.
    let kept = unsafe { Shell_NotifyIconW(NIM_MODIFY, &record) } != 0;
    ui.checked = Some(Instant::now());
    if kept {
        shut_out_lower_senders(ui);
    }
    kept
}

/// Brings the icon to what the driver wants: added (with a retry of an earlier failed add), or removed.
/// An icon that is wanted and was added is checked with the taskbar from time to time, and added again
/// when the taskbar no longer has it.
fn apply_icon(ui: &mut Ui, rows: Option<Vec<Row>>) {
    let wanted = rows.is_some();
    ui.wanted = rows;
    match (wanted, ui.icon_present) {
        (true, false) => {
            let added = add_icon(ui);
            ui.icon_present = added;
            report(ui, added);
        }
        (false, true) => {
            delete_icon(ui);
            ui.icon_present = false;
            report(ui, false);
        }
        (true, true) => {
            if icon_check_due(ui.checked.map(|at| at.elapsed())) && !modify_icon(ui) {
                delete_icon(ui);
                let added = add_icon(ui);
                ui.icon_present = added;
                report(ui, added);
            }
        }
        (false, false) => {}
    }
}

/// Tells the driver the add result, once per change.
fn report(ui: &mut Ui, added: bool) {
    if ui.reported != Some(added) {
        ui.reported = Some(added);
        let _ = ui.inbound.send(Inbound::Msg(Msg::IconAdded(added)));
    }
}

/// The notification data of the icon: the window, the id, the callback, the picture and the tooltip
/// (design 2.2: `NIF_TIP` with `NIF_SHOWTIP`, on every add and modify).
fn icon_record(ui: &Ui, flags: u32) -> NOTIFYICONDATAW {
    // SAFETY: the record is plain data; every field is set below before it is used.
    let mut record: NOTIFYICONDATAW = unsafe { zeroed() };
    record.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    record.hWnd = ui.window;
    record.uID = ICON_ID;
    record.uFlags = flags | NIF_TIP | NIF_SHOWTIP;
    record.uCallbackMessage = WM_APP_TRAY;
    record.hIcon = ui.icon;
    copy_wide(&mut record.szTip, &first_chars(&tooltip(), 127));
    record
}

/// Adds the icon. Version 4 is set after the add, so the callback carries the event (design 3.4).
fn add_icon(ui: &mut Ui) -> bool {
    ensure_icon(ui);
    let mut record = icon_record(ui, NIF_MESSAGE | NIF_ICON);
    // SAFETY: `record` is a complete record of this process's window, alive for the call.
    if unsafe { Shell_NotifyIconW(NIM_ADD, &record) } == 0 {
        return false;
    }
    record.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: as above; the version is the only change, and the add already succeeded.
    if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &record) } == 0 {
        // Without version 4 the callback has another layout, and the menu and the balloon answer would
        // be read wrongly. The icon is taken down again and counts as not added, so it is tried again.
        delete_icon(ui);
        return false;
    }
    shut_out_lower_senders(ui);
    ui.checked = Some(Instant::now());
    true
}

/// Shuts senders of a lower integrity level out of the icon's callback message and the taskbar's
/// re-creation message, when wren-core says so (design 10.6). The notification area opens both to them
/// when an icon is added, so that a taskbar below an elevated program can reach it; this is done again
/// after each add. A failed call changes nothing: the messages then stay as the system left them.
fn shut_out_lower_senders(ui: &Ui) {
    if !ui.shut_lower {
        return;
    }
    for message in [WM_APP_TRAY, ui.taskbar_created] {
        if message == 0 {
            continue;
        }
        // SAFETY: the window is this thread's; no result record is asked for.
        unsafe { ChangeWindowMessageFilterEx(ui.window, message, MSGFLT_DISALLOW, null_mut()) };
    }
}

/// Removes the icon from the notification area.
fn delete_icon(ui: &mut Ui) {
    remove_icon_of(ui.window as usize);
}

/// Removes this process's icon of the window given by its number, from any thread. The panic hook uses
/// it, so a process that a panic ends does not leave a dead icon in the notification area.
pub fn remove_icon_of(window: usize) {
    if window == 0 {
        return;
    }
    // SAFETY: the record is plain data; only the size, the window and the id are set, which is all a
    // delete reads.
    let mut record: NOTIFYICONDATAW = unsafe { zeroed() };
    record.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    record.hWnd = window as HWND;
    record.uID = ICON_ID;
    // SAFETY: `record` is a complete record of this process's icon, alive for the call. A window that
    // is not this process's, or an icon that is not there, makes the call fail and changes nothing.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &record) };
}

/// Sends the sign-in toast (design 2.4, 3.4) and reports what came of it.
///
/// It runs with no borrow of the user interface state held: an outgoing call of the single-threaded
/// apartment can run window messages, and one that found the state borrowed would be dropped. A request
/// that arrives while a try runs is dropped; the driver's answer wait counts it as an unanswered try. A
/// panic gives no answer, which the wait counts the same way. The log lines and then the answer go to
/// the driver, which stays the only writer of the sign-in state and the presence file.
fn toast_now() {
    if IN_TOAST.replace(true) {
        return;
    }
    let app_id = with_ui(|ui| ui.app_id.clone()).flatten();
    let (title, body) = balloon();
    let xml = toast_xml(&title, &body);
    let tried = super::panic::guarded(|| toast::run(app_id.as_deref(), &xml));
    IN_TOAST.set(false);
    if let Some((answer, events)) = tried {
        for event in events {
            send(Msg::Note(event));
        }
        send(Msg::Answer(answer));
    }
}

/// The icon's picture for the system's small-icon size and the high-contrast setting, made again when
/// either changes (design 2.6 and the DPI rules).
fn ensure_icon(ui: &mut Ui) {
    // SAFETY: a plain query for the window's DPI; zero (no answer) is replaced below.
    let dpi = match unsafe { GetDpiForWindow(ui.window) } {
        0 => DEFAULT_DPI,
        dpi => dpi,
    };
    // SAFETY: a plain query for the system's small-icon width at that DPI.
    let side = u32::try_from(unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }).unwrap_or(0);
    let side = if side == 0 { FALLBACK_SIDE } else { side };
    let style = if high_contrast_on() {
        Style::HighContrast
    } else {
        Style::Colour
    };
    if !ui.icon.is_null() && ui.side == side && ui.style == style {
        return;
    }
    release_icon(ui);
    ui.icon = make_icon(side, style);
    ui.icon_owned = !ui.icon.is_null();
    if ui.icon.is_null() {
        // The picture could not be made: the system's own application icon stands in, so the notice is
        // never an empty square. It is shared, never destroyed by this program.
        // SAFETY: a null module and a system icon id; the call gives a shared icon.
        ui.icon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    }
    ui.side = side;
    ui.style = style;
}

/// Destroys the icon picture when it is this program's own, and forgets it. The notification area keeps
/// its own copy, so a picture replaced while the icon is shown is not in use.
fn release_icon(ui: &mut Ui) {
    if ui.icon_owned && !ui.icon.is_null() {
        // SAFETY: the icon was made by `make_icon`, and is destroyed once here (the pointer is cleared).
        unsafe { DestroyIcon(ui.icon) };
    }
    ui.icon = null_mut();
    ui.icon_owned = false;
}

/// Makes the icon picture from the placeholder art (wren-core's `art`): a 32-bit colour bitmap with its
/// alpha and an all-clear mask. Null when the system refuses.
fn make_icon(side: u32, style: Style) -> HICON {
    let Some(rgba) = art::mark(side, style) else {
        return null_mut();
    };
    let pixels = side as usize * side as usize;
    let mut bgra = Vec::with_capacity(pixels * 4);
    for pixel in rgba.as_chunks::<4>().0 {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: side as i32,
        // A negative height means the rows run from the top, as the art has them.
        biHeight: -(side as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let info = BITMAPINFO {
        bmiHeader: header,
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    let mut bits: *mut c_void = null_mut();
    // SAFETY: the screen's device context is taken and released around the call; `info` is a complete
    // header for a top-down 32-bit bitmap, and `bits` receives the section's pointer.
    let colour = unsafe {
        let hdc = GetDC(null_mut());
        let colour = CreateDIBSection(hdc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), hdc);
        colour
    };
    if colour.is_null() || bits.is_null() {
        if !colour.is_null() {
            // SAFETY: the section was made above, is not selected into any context, and is deleted once.
            unsafe { DeleteObject(colour) };
        }
        return null_mut();
    }
    // SAFETY: the section has `pixels * 4` bytes at `bits`, and `bgra` has exactly that many.
    unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
    // A 1-bit mask with rows aligned to 16 bits, all clear: the alpha of the colour bitmap decides.
    let mask_stride = side.div_ceil(16) as usize * 2;
    let mask = vec![0_u8; mask_stride * side as usize];
    // SAFETY: the mask buffer holds the rows the call reads (`mask_stride` bytes per row).
    let mask_bitmap = unsafe { CreateBitmap(side as i32, side as i32, 1, 1, mask.as_ptr().cast()) };
    if mask_bitmap.is_null() {
        // SAFETY: the section was made above and is deleted once.
        unsafe { DeleteObject(colour) };
        return null_mut();
    }
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bitmap,
        hbmColor: colour,
    };
    // SAFETY: `info` names two live bitmaps, which the call copies.
    let icon = unsafe { CreateIconIndirect(&info) };
    // SAFETY: the bitmaps are not used after the call and are deleted once here.
    unsafe {
        DeleteObject(colour);
        DeleteObject(mask_bitmap);
    }
    icon
}

/// Whether Windows high contrast is on (design 2.6).
fn high_contrast_on() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: 0,
        lpszDefaultScheme: null_mut(),
    };
    // SAFETY: `contrast` is the size the call names and lives for the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&mut contrast as *mut HIGHCONTRASTW).cast(),
            0,
        )
    };
    ok != 0 && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
}

/// Makes the icon again for a new size or look, and modifies the icon when it is on the taskbar.
fn refresh_icon() {
    with_ui(|ui| {
        let before = (ui.side, ui.style);
        ensure_icon(ui);
        if ui.icon_present && before != (ui.side, ui.style) {
            let record = icon_record(ui, NIF_ICON);
            // SAFETY: `record` is a complete record of this process's icon, alive for the call.
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &record) };
        }
    });
}

/// Makes the popup menu of the panel rows (design 2.3, 10.4): one plain-text item per row, with each `&`
/// doubled. The caller destroys it. Null when the system cannot make one.
fn build_menu(rows: &[Row]) -> HMENU {
    // SAFETY: a plain call that makes a menu owned by this thread; the caller destroys it.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return menu;
    }
    for (index, row) in rows.iter().enumerate() {
        let label = match row {
            Row::Text(words) => words.as_str(),
            Row::Link { label, .. } => label.as_str(),
        };
        let text = wide(&windows_menu_text(label));
        let Ok(offset) = u32::try_from(index) else {
            continue;
        };
        // SAFETY: `text` is NUL-terminated and lives for the call, which copies it; the item id is a number.
        unsafe {
            AppendMenuW(
                menu,
                MF_STRING,
                (MENU_FIRST + offset) as usize,
                text.as_ptr(),
            )
        };
    }
    menu
}

/// Shows the menu of the panel rows (design 2.3) at the pointer, and carries out the row that is chosen.
/// No borrow of the state is held while the menu runs, because it runs its own message loop.
fn show_menu(anchor: Option<(i32, i32)>) {
    let Some((window, rows)) = with_ui(|ui| (ui.window, ui.wanted.clone())) else {
        return;
    };
    let Some(rows) = rows else {
        return;
    };
    let menu = build_menu(&rows);
    if menu.is_null() {
        return;
    }
    let mut point = POINT { x: 0, y: 0 };
    match anchor {
        Some((x, y)) => point = POINT { x, y },
        // SAFETY: `point` is a valid output for the call.
        None => unsafe {
            GetCursorPos(&mut point);
        },
    }
    // SAFETY: the window belongs to this thread; the menu is taken down by the system before the call returns.
    let chosen = unsafe {
        SetForegroundWindow(window);
        let chosen = TrackPopupMenuEx(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            window,
            null(),
        );
        // The standard way to let the menu go away when the pointer leaves it (the system's rule).
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        chosen
    };
    if let Some(index) = u32::try_from(chosen)
        .ok()
        .and_then(|id| id.checked_sub(MENU_FIRST))
    {
        choose_row(usize::try_from(index).unwrap_or(usize::MAX), &rows);
    }
}

/// Carries out the choice of row `index` (design 2.3, 10.1). Only the explain link does anything.
fn choose_row(index: usize, rows: &[Row]) {
    let Some((window, opener, inbound)) = with_ui(|ui| (ui.window, ui.opener, ui.inbound.clone()))
    else {
        return;
    };
    match choose(rows, index) {
        Choice::Nothing => {}
        Choice::Open(url) => open_link(window, opener, &url, &inbound),
    }
}

/// Hands the checked address to the system (design 10.1), or records it in a test.
fn open_link(window: HWND, opener: Opener, url: &str, inbound: &Sender<Inbound>) {
    match opener {
        Opener::Shell => {
            let _ = inbound;
            let verb = wide("open");
            let address = wide(url);
            // SAFETY: the verb and the address are NUL-terminated and live for the call; no parameters, no
            // directory. The system opens the address in the handler of its scheme.
            unsafe {
                ShellExecuteW(
                    window,
                    verb.as_ptr(),
                    address.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            };
        }
        #[cfg(feature = "test-hooks")]
        Opener::Record => {
            let _ = inbound.send(Inbound::Probe(format!("link-argument {url}")));
        }
    }
}

/// Builds and destroys the panel's menu `count` times, for the leak measurement (test hooks only).
#[cfg(feature = "test-hooks")]
fn test_menus(count: usize) {
    let rows = with_ui(|ui| ui.wanted.clone())
        .flatten()
        .unwrap_or_default();
    for _ in 0..count.min(100_000) {
        let menu = build_menu(&rows);
        if !menu.is_null() {
            // SAFETY: the menu was made above and is destroyed once.
            unsafe { DestroyMenu(menu) };
        }
    }
    with_ui(|ui| {
        let _ = ui
            .inbound
            .send(Inbound::Probe(format!("menus-built {count}")));
    });
}

/// Chooses row `index` of the current panel, as a test asks for (test hooks only).
#[cfg(feature = "test-hooks")]
fn test_choose(index: usize) {
    let rows = with_ui(|ui| ui.wanted.clone()).flatten();
    if let Some(rows) = rows {
        choose_row(index, &rows);
    }
}

/// Removes the icon and frees its picture, and ends the window (design 5.3). The driver is asked to stop
/// first, and its answer is waited for up to a few seconds.
fn stop() {
    let first = with_ui(|ui| {
        if ui.stopping {
            false
        } else {
            ui.stopping = true;
            true
        }
    })
    .unwrap_or(false);
    if !first {
        return;
    }
    let window = with_ui(|ui| {
        super::worker::STOP_ASKED.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = ui.inbound.send(Inbound::Msg(Msg::Stop));
        let _ = ui.acks.recv_timeout(STOP_ACK_WAIT);
        if ui.icon_present {
            delete_icon(ui);
            ui.icon_present = false;
        }
        release_icon(ui);
        ui.window
    });
    if let Some(window) = window {
        // SAFETY: the window is this thread's; its destruction sends the destroy message, which posts the quit.
        unsafe { DestroyWindow(window) };
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_lock::gui_lock;
    use super::*;

    #[test]
    fn a_wide_copy_keeps_the_terminator_and_never_splits_a_pair() {
        let mut buffer = [0_u16; 4];
        copy_wide(&mut buffer, "abcdef");
        assert_eq!(buffer, [b'a' as u16, b'b' as u16, b'c' as u16, 0]);
        // Two code units of a pair in four slots: the high surrogate at the cut is dropped.
        let mut small = [0_u16; 3];
        copy_wide(&mut small, "a\u{1F600}");
        assert_eq!(small[0], b'a' as u16);
        assert_eq!(small[1], 0, "the high surrogate is not left alone");
    }

    #[test]
    fn the_wide_text_is_zero_terminated() {
        let text = wide("Wren");
        assert_eq!(text.last(), Some(&0));
        assert_eq!(text.len(), 5);
    }

    #[test]
    fn the_right_click_the_keyboard_and_the_select_open_the_menu_and_the_old_balloon_message_does_nothing()
     {
        assert_eq!(callback_of(WM_CONTEXTMENU), Callback::OpenMenu);
        assert_eq!(callback_of(NIN_SELECT), Callback::OpenMenu);
        assert_eq!(callback_of(NIN_KEYSELECT), Callback::OpenMenu);
        // The toast sends no icon callback: the old balloon's shown message does nothing (design 2.4,
        // `NIN_BALLOONSHOW` is `WM_USER` + 2).
        assert_eq!(callback_of(0x402), Callback::Ignore);
        // A mouse move and the other balloon events do nothing.
        for other in [0x200_u32, 0x405, 0x406, 0x407, 0] {
            assert_eq!(callback_of(other), Callback::Ignore, "{other:#x}");
        }
    }

    #[test]
    fn the_menu_anchor_is_the_signed_low_and_high_words() {
        assert_eq!(anchor_of(0x0010_0020), (0x20, 0x10));
        // A screen to the left and above the main one has negative coordinates.
        assert_eq!(anchor_of(0xfff6_fff0), (-16, -10));
        assert_eq!(anchor_of(0), (0, 0));
    }

    #[test]
    fn the_menu_ids_are_the_first_plus_the_row_index() {
        assert_eq!(MENU_FIRST + 2, 102);
    }

    #[test]
    fn the_icon_picture_is_made_at_each_small_icon_size_in_both_looks() {
        let _lock = gui_lock();
        for side in [16_u32, 20, 24, 32] {
            for style in [Style::Colour, Style::HighContrast] {
                let icon = make_icon(side, style);
                assert!(!icon.is_null(), "side {side}, {style:?}");
                // SAFETY: the icon was made above and is destroyed once here.
                unsafe { DestroyIcon(icon) };
            }
        }
    }

    /// The number of GDI or USER objects this process holds (`GR_GDIOBJECTS` is 0, `GR_USEROBJECTS` is 1).
    fn gui_objects(kind: u32) -> u32 {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources};
        // SAFETY: the pseudo handle of this process is valid for the call.
        unsafe { GetGuiResources(GetCurrentProcess(), kind) }
    }

    #[test]
    fn making_and_destroying_the_icon_picture_many_times_leaves_no_gdi_or_user_object() {
        let _lock = gui_lock();
        // The first pass warms any one-time allocation of the system.
        for style in [Style::Colour, Style::HighContrast] {
            let icon = make_icon(16, style);
            // SAFETY: made above, destroyed once.
            unsafe { DestroyIcon(icon) };
        }
        let gdi = gui_objects(0);
        let user = gui_objects(1);
        for round in 0..1000_u32 {
            let side = [16_u32, 20, 24, 32][(round % 4) as usize];
            let style = if round % 2 == 0 {
                Style::Colour
            } else {
                Style::HighContrast
            };
            let icon = make_icon(side, style);
            assert!(!icon.is_null());
            // SAFETY: made above, destroyed once.
            unsafe { DestroyIcon(icon) };
        }
        assert_eq!(gui_objects(0), gdi, "GDI objects left behind");
        assert_eq!(gui_objects(1), user, "USER objects left behind");
    }

    #[test]
    fn building_and_destroying_the_menu_many_times_leaves_no_user_object() {
        let _lock = gui_lock();
        let rows = vec![
            Row::Text("This computer is monitored & watched.".to_owned()),
            Row::Link {
                label: "Read more".to_owned(),
                url: "https://xdr.example.test/".to_owned(),
            },
            Row::Text("\u{6f22}\u{5b57} \u{1F600}".to_owned()),
        ];
        let warm = build_menu(&rows);
        assert!(!warm.is_null());
        // SAFETY: made above, destroyed once.
        unsafe { DestroyMenu(warm) };
        let user = gui_objects(1);
        for _ in 0..2000 {
            let menu = build_menu(&rows);
            assert!(!menu.is_null());
            // SAFETY: made above, destroyed once.
            unsafe { DestroyMenu(menu) };
        }
        assert_eq!(gui_objects(1), user, "menus left behind");
    }

    /// A tray window on a thread of its own, with the test in the driver's place. No icon is asked
    /// for, so nothing shows in the notification area.
    struct Rig {
        window: usize,
        class: String,
        show: String,
        inbound: Receiver<Inbound>,
        acks: Sender<()>,
        _commands: Sender<UiCmd>,
        thread: std::thread::JoinHandle<i32>,
    }

    /// A name no other test and no product uses.
    fn test_name(what: &str) -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!(
            "Wren.Test.{what}.{}.{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        )
    }

    fn start_rig() -> Rig {
        let class = test_name("Window");
        let show = test_name("Show");
        let (to_driver, inbound) = std::sync::mpsc::channel::<Inbound>();
        let (commands_tx, commands) = std::sync::mpsc::channel::<UiCmd>();
        let (acks_tx, acks) = std::sync::mpsc::channel::<()>();
        let (made_tx, made) = std::sync::mpsc::channel::<usize>();
        let (class_name, show_name) = (class.clone(), show.clone());
        let thread = std::thread::spawn(move || {
            let channels = Channels {
                inbound: to_driver,
                commands,
                acks,
                app_id: None,
            };
            let window = create(&class_name, &show_name, Opener::Shell, channels)
                .expect("the test window is made");
            made_tx.send(window as usize).expect("the test waits");
            message_loop()
        });
        let window = made
            .recv_timeout(Duration::from_secs(5))
            .expect("the window exists");
        Rig {
            window,
            class,
            show,
            inbound,
            acks: acks_tx,
            _commands: commands_tx,
            thread,
        }
    }

    impl Rig {
        fn post(&self, message: u32, wparam: usize, lparam: isize) {
            // SAFETY: the window is this process's; a failed post fails the test on what it expects.
            unsafe { PostMessageW(self.window as HWND, message, wparam, lparam) };
        }

        /// Waits for `wanted` from the user interface thread, for up to two seconds.
        fn gets(&self, wanted: &Msg) -> bool {
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
                match self.inbound.recv_timeout(left) {
                    Ok(Inbound::Msg(msg)) if msg == *wanted => return true,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
            false
        }

        /// Stops the tray as the stop event does, answering for the driver, and gives the loop's value.
        fn stop(self) -> i32 {
            self.post(WM_APP_STOP, 0, 0);
            assert!(self.gets(&Msg::Stop), "the driver is asked to stop");
            self.acks.send(()).expect("the window waits for the answer");
            self.thread.join().expect("the loop ends")
        }
    }

    #[test]
    fn a_close_a_destroy_or_a_quit_that_the_tray_did_not_ask_for_does_not_end_it() {
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowThreadProcessId, IsWindow, PostThreadMessageW, WM_QUIT,
        };
        let _lock = gui_lock();
        let rig = start_rig();
        let mut process = 0_u32;
        // SAFETY: the window is this process's; `process` is a valid output.
        let thread = unsafe { GetWindowThreadProcessId(rig.window as HWND, &mut process) };
        // SAFETY: a plain query.
        assert_eq!(process, unsafe { GetCurrentProcessId() });
        // What another program of the same user can post (design 10.6): each would have ended the tray
        // with code 0 and no stop, so the watcher would not start it again.
        rig.post(WM_CLOSE, 0, 0);
        rig.post(WM_DESTROY, 0, 0);
        // SAFETY: the thread is this process's window thread.
        unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
        rig.post(WM_QUIT, 0, 0);
        // The loop still answers after all four.
        rig.post(WM_APP_PING, 0, 0);
        assert!(rig.gets(&Msg::UiAlive), "the tray still runs");
        // SAFETY: a plain query on a window number.
        assert_ne!(
            unsafe { IsWindow(rig.window as HWND) },
            0,
            "the window is still there"
        );
        let window = rig.window;
        assert_eq!(rig.stop(), 0, "a real stop is still clean");
        // SAFETY: a plain query on a window number.
        assert_eq!(
            unsafe { IsWindow(window as HWND) },
            0,
            "the stop took the window down"
        );
    }

    #[test]
    fn the_second_instance_reaches_the_tray_when_a_look_alike_window_was_made_after_it() {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
        let _lock = gui_lock();
        let rig = start_rig();
        // A window of the same class, made later: it is the first one a search by class finds. In a
        // real attack it belongs to another program, which registers the class name for itself.
        let class_text = wide(&rig.class);
        // SAFETY: the class is registered by the tray's thread for this module; the pointers are null
        // or live wide strings. The window belongs to this thread and is destroyed below.
        let decoy = unsafe {
            CreateWindowExW(
                0,
                class_text.as_ptr(),
                class_text.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        // SAFETY: a plain query on a window number.
        assert_ne!(
            unsafe { IsWindow(decoy) },
            0,
            "the look-alike window is made"
        );
        assert!(post_show_notice(&rig.class, &rig.show));
        assert!(
            rig.gets(&Msg::SecondInstance),
            "the running tray is asked, not only the look-alike window"
        );
        // SAFETY: the decoy is this thread's window, destroyed once.
        unsafe { DestroyWindow(decoy) };
        assert_eq!(rig.stop(), 0);
    }

    #[test]
    fn a_size_the_art_cannot_draw_gives_no_icon() {
        let _lock = gui_lock();
        assert!(make_icon(0, Style::Colour).is_null());
    }
}
