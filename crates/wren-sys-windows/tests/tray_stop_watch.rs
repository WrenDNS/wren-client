// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the watcher's stop checks and of the second instance's lookup (design sections
//! 5.1, 5.2 and 5.3). Every name is a test name with a random suffix, never the product's.

#![cfg(target_os = "windows")]

mod common;

use std::time::{Duration, Instant};

use common::unique_name;
use wren_sys_windows::stop;
use wren_sys_windows::tray::ask_running_tray;

#[test]
fn an_event_that_does_not_exist_is_not_signalled_and_a_wait_for_it_is_a_plain_sleep() {
    let name = unique_name(r"Local\Wren.Test.Absent");
    assert!(!stop::is_signalled(&name));
    let started = Instant::now();
    assert!(!stop::wait_named(&name, Duration::from_millis(120)));
    assert!(started.elapsed() >= Duration::from_millis(100));
}

#[test]
fn a_signalled_event_is_seen_by_the_watcher_without_creating_it_for_the_watcher() {
    let name = unique_name(r"Local\Wren.Test.Watch");
    let event = stop::create(&name).expect("the event is made by its owner");
    assert!(!stop::is_signalled(&name), "not yet signalled");
    assert!(!stop::wait_named(&name, Duration::from_millis(20)));
    stop::signal(&name).expect("signalled");
    assert!(stop::is_signalled(&name));
    assert!(stop::wait_named(&name, Duration::from_millis(500)));
    assert!(event.is_set());
}

#[test]
fn a_watcher_check_does_not_leave_an_event_behind() {
    let name = unique_name(r"Local\Wren.Test.NoCreate");
    assert!(!stop::is_signalled(&name));
    // The name is still free: a create under it makes a new event, and no watcher made it.
    let made = stop::create(&name);
    assert!(made.is_ok(), "{:?}", made.err());
}

#[test]
fn no_running_tray_means_no_show_message_is_posted() {
    let class = unique_name("Wren.Test.NoWindow");
    let show = unique_name("Wren.Test.Show");
    assert!(!ask_running_tray(&class, &show));
}

#[test]
fn a_signalled_event_that_is_not_the_trays_own_does_not_stop_the_watcher() {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::ptr::null;
    use windows_sys::Win32::System::Threading::CreateEventW;
    // Another program (a sandboxed one of the same user too) can make a signalled event under the
    // name while no tray holds it. It has not the access list of the tray's own event, and the
    // watcher must start the tray again all the same (design 5.1, 5.3).
    let name = unique_name(r"Local\Wren.Test.Planted");
    let text: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `text` is NUL-terminated and lives for the call; a manual-reset event that starts
    // signalled, with the default security.
    let handle = unsafe { CreateEventW(null(), 1, 1, text.as_ptr()) };
    assert!(!handle.is_null());
    // SAFETY: `handle` is a new handle from `CreateEventW`, owned by nothing else.
    let _planted = unsafe { OwnedHandle::from_raw_handle(handle) };
    assert!(!stop::is_signalled(&name), "a planted event is not a stop");
    let started = Instant::now();
    assert!(!stop::wait_named(&name, Duration::from_millis(120)));
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "the wait is still the whole wait"
    );
}
