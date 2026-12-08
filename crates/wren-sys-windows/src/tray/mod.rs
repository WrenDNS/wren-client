// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Windows tray (design sections 2, 3.4, 5.2 and 5.3): one process per user session, with a hidden
//! window, a notification-area icon, a menu, the sign-in toast, and the notice files.
//!
//! Threads (design 3.4): the user interface thread (this function's caller: the window, the icon, the
//! menu), the reader (one status read at a time, with the 5-second deadline kept by wren-core), the
//! driver (the notice part and the presence file), and a thread that waits for the stop event. Only the
//! user interface thread touches a window. The stop event ends the message loop with exit code 0.
//!
//! What the program does with a second start (design 5.2): the second process posts the show message
//! to the running tray and exits with code 0; it changes no file and shows no icon.

mod config;
mod files;
mod launch;
mod panic;
mod toast;
mod ui;
mod worker;

pub use config::{APP_ID, Config, LogSite};

pub use launch::Opener;

use std::sync::mpsc::channel;
use std::thread;

use wren_core::driver::Msg;
use wren_core::log::Event;

use wren_core::instance::{Start, start_for};

use crate::instance::take_named;
use crate::procs::WindowsProcessInfo;
use crate::stop;
use crate::system::{SystemClock, WindowsLocalTime};

/// The exit code of a start that cannot run: the configuration was refused, or no window or identity
/// could be made.
const EXIT_FAILED: u8 = 1;
/// The exit code of a test configuration the checks refused.
const EXIT_REFUSED: u8 = 2;

/// The version of the program, as the log and the panel show it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Runs the tray: the single-instance decision, then the window, the threads and the message loop until
/// a stop. Returns the process exit code (design 5.3: a clean stop is 0).
pub fn run_tray() -> u8 {
    let config = match Config::for_run() {
        Ok(config) => config,
        Err(_) => return EXIT_REFUSED,
    };
    // Before the second-instance step: a panic in any step of this process logs one line and ends it
    // with the panic code (design 3.2, 10.2), not with the default hook's message and Rust's code 101.
    panic::install(config.log.clone());
    let (lock, _instance) = take_named(&config.instance_name);
    if start_for(lock) == Start::SecondInstance {
        // A second instance changes nothing (design 5.2): it only asks the running tray to show the notice.
        let _ = ui::post_show_notice(&config.window_class, &config.show_message);
        return 0;
    }
    if config.product {
        set_application_id();
    }
    let stop_made = stop::create(&config.stop_name);
    let refused_name = stop_made.as_ref().err() == Some(&"stop-name-not-ours");
    let stop_event = stop_made.ok();
    let Some(me) = WindowsProcessInfo.own_id() else {
        return EXIT_FAILED;
    };

    let (to_driver, inbox) = channel::<worker::Inbound>();
    let (to_ui, commands) = channel::<ui::UiCmd>();
    let (acks_tx, acks) = channel::<()>();
    let window = match ui::create(
        &config.window_class,
        &config.show_message,
        config.opener,
        ui::Channels {
            inbound: to_driver.clone(),
            commands,
            acks,
            app_id: config.app_id.map(str::to_owned),
        },
    ) {
        Ok(window) => window as usize,
        Err(_) => return EXIT_FAILED,
    };
    let reader = worker::start_reader(config.files.clone(), to_driver.clone());
    let log = config.log.open();
    let ctx = worker::DriverContext {
        files: config.files.clone(),
        me,
        clock: SystemClock::new(),
        local: WindowsLocalTime,
        procs: WindowsProcessInfo,
        log,
        inbox,
        to_self: to_driver.clone(),
        reader,
        to_ui,
        window,
        acks: acks_tx,
        version: VERSION,
        #[cfg(feature = "test-hooks")]
        probe: config.probe.clone(),
    };
    let _ = to_driver.send(worker::Inbound::Msg(Msg::Note(Event::Start {
        version: VERSION,
        system: "windows",
    })));
    if refused_name {
        let _ = to_driver.send(worker::Inbound::Msg(Msg::Note(Event::StopNameNotOurs)));
    }
    thread::spawn(move || worker::run_driver(ctx));
    if let Some(stop_event) = stop_event {
        // The waiter runs on its own thread, so it names the window by its number (the user interface
        // state is on the window's thread only).
        thread::spawn(move || {
            stop_event.wait_forever();
            worker::post_to_window(window, ui::WM_APP_STOP, 0, 0);
        });
    }
    let code = ui::message_loop();
    u8::try_from(code).unwrap_or(EXIT_FAILED)
}

/// Asks the running tray of this session to show the notice (design 5.2): the message goes to the
/// window of the given class. `false` when no such window is found, and then nothing is shown.
pub fn ask_running_tray(class: &str, show_message: &str) -> bool {
    ui::post_show_notice(class, show_message)
}

/// Sets the application ID the notification settings list the program by (design 6, V4). Only the
/// product sets it; a test does not.
fn set_application_id() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let id: Vec<u16> = APP_ID.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the identifier is NUL-terminated and lives for the call.
    unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
}

/// The lock of the tests that make system objects (windows, menus, apartments), so a count of the
/// process's objects is not moved by another test's objects.
#[cfg(test)]
mod test_lock {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    static GUI_LOCK: Mutex<()> = Mutex::new(());

    pub fn gui_lock() -> MutexGuard<'static, ()> {
        GUI_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
