// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the stop event on Windows (design sections 5.3 and 11.2). Each test uses an
//! event of its own name, with a random suffix; the real `Local\Wren.Stop` is never created here.

#![cfg(target_os = "windows")]

mod common;

use common::unique_name;
use wren_sys_windows::stop;

#[test]
fn the_stop_event_is_not_set_until_a_second_process_signals_it() {
    let name = unique_name(r"Local\Wren.Test.Stop");
    let event = stop::create(&name).expect("the event is made");
    assert!(!event.is_set());
    stop::signal(&name).expect("the signal is sent");
    assert!(event.is_set());
}

#[test]
fn a_second_create_under_the_same_name_uses_the_event_when_this_user_owns_it() {
    let name = unique_name(r"Local\Wren.Test.Again");
    let _first = stop::create(&name).expect("the first event");
    let second = stop::create(&name);
    assert!(second.is_ok(), "same owner: {:?}", second.err());
}

#[test]
fn signalling_an_event_that_does_not_exist_is_an_error() {
    let name = unique_name(r"Local\Wren.Test.Missing");
    assert!(stop::signal(&name).is_err());
}

#[test]
fn the_live_event_has_the_designed_access_list_and_no_other_principal() {
    let name = unique_name(r"Local\Wren.Test.Acl");
    let event = stop::create(&name).expect("the event is made");
    let text = event.access_list_text().expect("the access list");
    // Three entries only, each an allow entry: SYSTEM, Administrators, and this user.
    assert_eq!(text.matches("(A;").count(), 3, "{text}");
    assert_eq!(text.matches('(').count(), 3, "{text}");
    assert!(text.contains(";SY)") && text.contains(";BA)"), "{text}");
    assert!(
        text.contains(";0x100002;;;S-1-"),
        "the user may only signal and wait: {text}"
    );
    for other in [";WD)", ";AU)", ";BU)", ";IU)", ";S-1-5-4)"] {
        assert!(!text.contains(other), "{other} in {text}");
    }
}

#[test]
fn a_mutex_under_the_name_is_not_used_as_a_stop_event() {
    let name = unique_name(r"Local\Wren.Test.StopOtherType");
    let (_, lock) = wren_sys_windows::take_instance_lock_named(&name);
    assert!(lock.is_some());
    assert!(stop::create(&name).is_err());
    assert!(stop::signal(&name).is_err());
}

#[test]
fn several_starts_at_once_each_get_the_event_and_none_fails() {
    for _ in 0..30 {
        let name = unique_name(r"Local\Wren.Test.StopRace");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let name = name.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    stop::create(&name).map(|event| event.is_set())
                })
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().expect("a start"), Ok(false));
        }
    }
}
