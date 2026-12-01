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

#[test]
fn an_object_of_another_type_under_the_name_gives_no_lock_and_never_a_second_instance() {
    let name = unique_name(r"Local\Wren.Test.OtherType");
    let _event = wren_sys_windows::stop::create(&name).expect("an event under the name");
    let (answer, lock) = take_instance_lock_named(&name);
    assert_eq!(answer, LockResult::NoLock);
    assert!(lock.is_none());
    assert_eq!(start_for(answer), Start::Tray);
}

#[test]
fn an_old_error_code_on_the_thread_does_not_make_a_first_instance_a_second_one() {
    let name = unique_name(r"Local\Wren.Test.OldError");
    // SAFETY: sets the last-error value of this thread only.
    unsafe { windows_sys::Win32::Foundation::SetLastError(183) };
    let (answer, lock) = take_instance_lock_named(&name);
    assert_eq!(answer, LockResult::Taken);
    assert!(lock.is_some());
}

#[test]
fn many_starts_at_once_give_one_tray_and_the_rest_second_instances() {
    for round in 0..50 {
        let name = unique_name(r"Local\Wren.Test.Race");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let name = name.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    take_instance_lock_named(&name)
                })
            })
            .collect();
        let answers: Vec<_> = threads
            .into_iter()
            .map(|t| t.join().expect("a start"))
            .collect();
        let taken = answers.iter().filter(|a| a.0 == LockResult::Taken).count();
        let second = answers
            .iter()
            .filter(|a| a.0 == LockResult::Held(Holder::LiveSameSession))
            .count();
        assert_eq!((taken, second), (1, 5), "round {round}");
    }
}
