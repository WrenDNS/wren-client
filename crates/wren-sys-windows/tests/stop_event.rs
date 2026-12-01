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
