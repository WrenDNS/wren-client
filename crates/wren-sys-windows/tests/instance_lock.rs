// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the instance lock on Windows (design sections 5.2 and 11.2). Each test takes a
//! mutex of its own name, with a random suffix, so the real `Local\Wren.Instance` is never touched.

#![cfg(target_os = "windows")]

mod common;

use common::unique_name;
use wren_core::instance::{Holder, LockResult, Start, start_for};
use wren_sys_windows::take_instance_lock_named;

#[test]
fn the_first_instance_takes_the_lock_and_a_second_one_in_the_session_finds_it_held() {
    let name = unique_name(r"Local\Wren.Test.Instance");
    let (first, lock) = take_instance_lock_named(&name);
    assert_eq!(first, LockResult::Taken);
    assert!(lock.is_some());

    let (second, none) = take_instance_lock_named(&name);
    assert_eq!(second, LockResult::Held(Holder::LiveSameSession));
    assert!(none.is_none());
    assert_eq!(start_for(second), Start::SecondInstance);
}

#[test]
fn the_lock_is_free_again_when_its_holder_lets_go() {
    let name = unique_name(r"Local\Wren.Test.Release");
    let (_, lock) = take_instance_lock_named(&name);
    assert!(lock.is_some());
    drop(lock);
    let (again, _) = take_instance_lock_named(&name);
    assert_eq!(again, LockResult::Taken);
}
