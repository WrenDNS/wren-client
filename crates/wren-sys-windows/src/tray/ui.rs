// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user interface thread of the tray (design 2.2, 2.3, 2.4, 2.6, 3.4, 10.4): the hidden window and
//! its message loop, the notification-area icon and its tooltip, the menu, the balloon, and the
//! messages the system sends (the taskbar's re-creation, power, session end, DPI and settings).
//!
//! This thread opens no file and asks no process anything (design 3.4). Every decision comes from
//! wren-core: what a menu row does, what the balloon says, which icon is wanted and with which rows.
//! What is answered goes back to the driver's thread as a message.
//!
//! The state lives in a thread-local, because the window procedure runs on this thread only. No
//! borrow of it is held across a call that can run a nested message loop (the menu).

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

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
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONSHOW, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, HICON,
    ICONINFO, MF_STRING, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SPI_GETHIGHCONTRAST,
    SW_SHOWNORMAL, SetForegroundWindow, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CONTEXTMENU, WM_DESTROY,
    WM_DPICHANGED, WM_ENDSESSION, WM_NULL, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_SETTINGCHANGE,
    WM_USER, WNDCLASSEXW,
};
use wren_core::art::{self, Style};
use wren_core::driver::Msg;
use wren_core::panel::Row;
use wren_core::parts::notice::notify::Answer;
use wren_core::tray::{Choice, balloon, choose, first_chars, tooltip, windows_menu_text};

use super::launch::Opener;
use super::worker::Inbound;

/// The window message the notification-area icon sends (design 3.4).
pub const WM_APP_TRAY: u32 = WM_APP + 1;
/// The window message that says the user interface has commands waiting (driver to window).
pub const WM_APP_CMD: u32 = WM_APP + 2;
/// The window message that says the stop event was signalled (design 5.3).
pub const WM_APP_STOP: u32 = WM_APP + 3;
/// The window message a test posts to choose a menu row by its index (test hooks only).
#[cfg(feature = "test-hooks")]
pub const WM_APP_TEST_CHOOSE: u32 = WM_APP + 4;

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
    /// Show the sign-in balloon on the icon.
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
}

/// The state of the user interface thread.
struct Ui {
    window: HWND,
    inbound: Sender<Inbound>,
    commands: Receiver<UiCmd>,
    acks: Receiver<()>,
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
    /// The side of `icon` in pixels, and its look.
    side: u32,
    style: Style,
    /// A stop has begun; a second one does nothing.
    stopping: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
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
        opener,
        taskbar_created,
        show_notice,
        icon_present: false,
        wanted: None,
        reported: None,
        icon: null_mut(),
        side: 0,
        style: Style::Colour,
        stopping: false,
    };
    UI.with(|cell| *cell.borrow_mut() = Some(ui));
    Ok(window)
}

/// Registers a window message by name and returns its number (0 when the system refuses).
fn register_message(name: &str) -> u32 {
    let text = wide(name);
    // SAFETY: `text` is NUL-terminated and lives for the call.
    unsafe { RegisterWindowMessageW(text.as_ptr()) }
}

/// Posts the sign-in-style notice request to the running tray of this session, found by its window
/// class (design 5.2). `false` when no such window is found: nothing is shown.
pub fn post_show_notice(class: &str, show_name: &str) -> bool {
    let class_text = wide(class);
    // SAFETY: the class name is NUL-terminated and lives for the call; no window name is given.
    let window = unsafe { FindWindowW(class_text.as_ptr(), null()) };
    if window.is_null() {
        return false;
    }
    let message = register_message(show_name);
    if message == 0 {
        return false;
    }
    // SAFETY: `window` came from `FindWindowW` for this call; a window that has gone fails the post.
    unsafe { PostMessageW(window, message, 0, 0) != 0 }
}

/// The message loop of the window's thread: runs until the window posts its quit message, and returns
/// the value it gives (0 for a clean stop).
pub fn message_loop() -> i32 {
    // SAFETY: `MSG` is plain data, and the loop fills it before reading it.
    let mut message: MSG = unsafe { zeroed() };
    loop {
        // SAFETY: `message` is a valid output for the call; a null window takes every message of the thread.
        let got = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if got == 0 {
            return i32::try_from(message.wParam).unwrap_or(0);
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

/// The window's number, for a thread that posts to it.
pub fn window_number() -> Option<usize> {
    with_ui(|ui| ui.window as usize)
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
        send(Msg::SecondInstance);
        return 0;
    }
    match message {
        WM_APP_TRAY => {
            on_callback(lparam);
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
        WM_CONTEXTMENU => {
            show_menu();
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
        WM_DESTROY => {
            // SAFETY: a plain call; it posts the quit message to this thread's queue.
            unsafe { PostQuitMessage(0) };
            0
        }
        #[cfg(feature = "test-hooks")]
        WM_APP_TEST_CHOOSE => {
            test_choose(wparam);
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

/// The notification-area callback: the event is the low word of `lparam` under version 4 (design 3.4).
fn on_callback(lparam: LPARAM) {
    let event = u32::try_from(lparam & 0xffff).unwrap_or(0);
    match event {
        NIN_BALLOONSHOW => send(Msg::Answer(Answer::Shown)),
        NIN_SELECT | NIN_KEYSELECT => show_menu(),
        _ => {}
    }
}

/// The driver's commands, in order.
fn drain_commands() {
    let commands: Vec<UiCmd> = with_ui(|ui| ui.commands.try_iter().collect()).unwrap_or_default();
    for command in commands {
        match command {
            UiCmd::Icon(rows) => {
                with_ui(|ui| apply_icon(ui, rows));
            }
            UiCmd::Balloon => {
                with_ui(balloon_now);
            }
        }
    }
}

/// The taskbar was made again, for example by a restart of Explorer (design 3.4): the icon is added
/// again at once, when it is wanted.
fn on_taskbar_created() {
    with_ui(|ui| {
        ui.icon_present = false;
        if ui.wanted.is_some() {
            let added = add_icon(ui);
            ui.icon_present = added;
            report(ui, added);
        }
    });
}

/// Brings the icon to what the driver wants: added (with a retry of an earlier failed add), or removed.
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
        (true, true) | (false, false) => {}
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
    unsafe { Shell_NotifyIconW(NIM_SETVERSION, &record) };
    true
}

/// Removes the icon from the notification area.
fn delete_icon(ui: &mut Ui) {
    let record = icon_record(ui, NIF_MESSAGE);
    // SAFETY: `record` is a complete record of this process's icon, alive for the call.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &record) };
}

/// Shows the sign-in balloon on the icon, when the icon is on the taskbar (design 2.4). The system's
/// answer comes back as `NIN_BALLOONSHOW`.
fn balloon_now(ui: &mut Ui) {
    if !ui.icon_present {
        return;
    }
    let (title, body) = balloon();
    let mut record = icon_record(ui, NIF_INFO | NIF_MESSAGE | NIF_ICON);
    copy_wide(&mut record.szInfoTitle, &first_chars(&title, 63));
    copy_wide(&mut record.szInfo, &first_chars(&body, 255));
    record.dwInfoFlags = NIIF_INFO;
    // SAFETY: `record` is a complete record of this process's icon, alive for the call.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &record) };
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
    if !ui.icon.is_null() {
        // SAFETY: the icon was made by `make_icon`, is not in use by the notification area when it is
        // replaced (the caller modifies the record after this), and is destroyed once here.
        unsafe { DestroyIcon(ui.icon) };
    }
    ui.icon = make_icon(side, style);
    ui.side = side;
    ui.style = style;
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
        return null_mut();
    }
    // SAFETY: the section has `pixels * 4` bytes at `bits`, and `bgra` has exactly that many.
    unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
    // A 1-bit mask with rows aligned to 16 bits, all clear: the alpha of the colour bitmap decides.
    let mask_stride = side.div_ceil(16) as usize * 2;
    let mask = vec![0_u8; mask_stride * side as usize];
    // SAFETY: the mask buffer holds the rows the call reads (`mask_stride` bytes per row).
    let mask_bitmap = unsafe { CreateBitmap(side as i32, side as i32, 1, 1, mask.as_ptr().cast()) };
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

/// Shows the menu of the panel rows (design 2.3) at the pointer, and carries out the row that is chosen.
/// No borrow of the state is held while the menu runs, because it runs its own message loop.
fn show_menu() {
    let Some((window, rows)) = with_ui(|ui| (ui.window, ui.wanted.clone())) else {
        return;
    };
    let Some(rows) = rows else {
        return;
    };
    // SAFETY: a plain call that makes a menu owned by this thread, destroyed below.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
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
        // SAFETY: `text` is NUL-terminated and lives for the call; the item id is a plain number.
        unsafe {
            AppendMenuW(
                menu,
                MF_STRING,
                (MENU_FIRST + offset) as usize,
                text.as_ptr(),
            )
        };
    }
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` is a valid output for the call.
    unsafe { GetCursorPos(&mut point) };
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
        let _ = ui.inbound.send(Inbound::Msg(Msg::Stop));
        let _ = ui.acks.recv_timeout(STOP_ACK_WAIT);
        if ui.icon_present {
            delete_icon(ui);
            ui.icon_present = false;
        }
        if !ui.icon.is_null() {
            // SAFETY: the icon is not in use any more (the record was removed above) and is destroyed once.
            unsafe { DestroyIcon(ui.icon) };
            ui.icon = null_mut();
        }
        ui.window
    });
    if let Some(window) = window {
        // SAFETY: the window is this thread's; its destruction sends the destroy message, which posts the quit.
        unsafe { DestroyWindow(window) };
    }
}

#[cfg(test)]
mod tests {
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
    fn the_menu_ids_are_the_first_plus_the_row_index() {
        assert_eq!(MENU_FIRST + 2, 102);
    }

    #[test]
    fn the_icon_picture_is_made_at_each_small_icon_size_in_both_looks() {
        for side in [16_u32, 20, 24, 32] {
            for style in [Style::Colour, Style::HighContrast] {
                let icon = make_icon(side, style);
                assert!(!icon.is_null(), "side {side}, {style:?}");
                // SAFETY: the icon was made above and is destroyed once here.
                unsafe { DestroyIcon(icon) };
            }
        }
    }

    #[test]
    fn a_size_the_art_cannot_draw_gives_no_icon() {
        assert!(make_icon(0, Style::Colour).is_null());
    }
}
