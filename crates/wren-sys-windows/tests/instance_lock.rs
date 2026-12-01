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

/// A mutex with a low integrity label under `name`, as a sandboxed program of this user would make
/// it. The handle keeps it alive.
fn low_label_mutex(name: &str) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
    // ML: a mandatory label; NW: no write-up; LW: the low integrity level.
    let sddl = wide("S:(ML;;NW;;;LW)");
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `sddl` is NUL-terminated and lives for the call; the descriptor is freed below.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    assert_ne!(ok, 0, "the label text is valid");
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let text = wide(name);
    // SAFETY: `attributes` and `text` live for the call, and the descriptor is alive for it.
    let handle = unsafe { CreateMutexW(&attributes, 0, text.as_ptr()) };
    // SAFETY: the descriptor came from the conversion above and is freed once, here.
    unsafe { LocalFree(descriptor as HLOCAL) };
    assert!(!handle.is_null(), "the low-label mutex is made");
    // SAFETY: `handle` is a new handle from `CreateMutexW`, owned by nothing else.
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

#[test]
fn a_mutex_with_a_lower_integrity_label_under_the_name_never_ends_the_tray() {
    // A sandboxed (low-integrity) program of the same user can make an object under the name first.
    // It is not a tray: the start runs as a tray, and is not a second instance (design 5.2: a lock
    // ends a new process only when its holder is a tray of this session).
    let name = unique_name(r"Local\Wren.Test.LowLabel");
    let _planted = low_label_mutex(&name);
    let (answer, lock) = take_instance_lock_named(&name);
    assert_eq!(answer, LockResult::Held(Holder::Other));
    assert!(lock.is_none());
    assert_eq!(start_for(answer), Start::Tray);
}
