// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the instance lock on macOS (design sections 5.2 and 11.2). Each test takes its
//! lock under a home folder of its own, so no test can see a lock of the real program.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use common::Scratch;
use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_core::instance::{Holder, LockResult, Start, start_for};
use wren_sys_macos::{effective_uid, take_instance_lock};

/// This test's own process, as the lock sees it.
fn me() -> ProcessId {
    ProcessId {
        pid: 4312,
        start: 134_088_516_123_456_789,
    }
}

/// The first tray of the test, a different process of this user.
fn first() -> ProcessId {
    ProcessId {
        pid: 4000,
        start: 1_234_567_890_123,
    }
}

/// A fake process table: `first` is live, in `same_session` or not.
struct Table {
    same_session: Option<bool>,
}

impl ProcessInfo for Table {
    fn is_live_same_user(&self, id: ProcessId) -> bool {
        id == first()
    }

    fn same_session(&self, _pid: u32) -> Option<bool> {
        self.same_session
    }
}

/// A home folder with the `Library/Application Support` folders the lock needs.
fn home(scratch: &Scratch) -> std::path::PathBuf {
    let home = scratch.join("home");
    fs::create_dir_all(home.join("Library").join("Application Support")).expect("the folders");
    fs::set_permissions(home.join("Library"), fs::Permissions::from_mode(0o755)).expect("mode");
    home
}

#[test]
fn the_first_tray_takes_the_lock_and_names_itself_in_it() {
    let scratch = Scratch::new("mac-lock-first");
    let home = home(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &table);
    assert_eq!(result, LockResult::Taken);
    assert!(lock.is_some());
    let path = home.join("Library/Application Support/Wren/wren.lock");
    assert_eq!(
        fs::read(path).expect("the lock file"),
        b"4312 134088516123456789\n".to_vec()
    );
}

#[test]
fn a_second_tray_finds_a_live_holder_in_its_session_and_is_a_second_instance() {
    let scratch = Scratch::new("mac-lock-second");
    let home = home(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    let (_, held) = take_instance_lock(&home, effective_uid(), first(), &table);
    assert!(held.is_some());
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &table);
    assert_eq!(result, LockResult::Held(Holder::LiveSameSession));
    assert!(lock.is_none());
    assert_eq!(start_for(result), Start::SecondInstance);
}

#[test]
fn a_holder_in_another_session_or_of_an_unknown_session_does_not_end_a_tray() {
    let scratch = Scratch::new("mac-lock-other");
    let home = home(&scratch);
    let holder = Table {
        same_session: Some(true),
    };
    let (_, held) = take_instance_lock(&home, effective_uid(), first(), &holder);
    assert!(held.is_some());
    for same in [Some(false), None] {
        let table = Table { same_session: same };
        let (result, _) = take_instance_lock(&home, effective_uid(), me(), &table);
        assert_eq!(result, LockResult::Held(Holder::Other), "{same:?}");
        assert_eq!(start_for(result), Start::Tray);
    }
}

#[test]
fn a_lock_file_that_is_a_link_is_not_followed() {
    let scratch = Scratch::new("mac-lock-link");
    let home = home(&scratch);
    let folder = home.join("Library/Application Support/Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode");
    let target = scratch.join("target.txt");
    fs::write(&target, b"untouched\n").expect("the target");
    symlink(&target, folder.join("wren.lock")).expect("the link");
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &table);
    assert_eq!(result, LockResult::NoLock);
    assert!(lock.is_none());
    assert_eq!(
        fs::read(&target).expect("the target"),
        b"untouched\n".to_vec()
    );
}

#[test]
fn a_lock_is_released_when_its_holder_lets_go() {
    let scratch = Scratch::new("mac-lock-release");
    let home = home(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &table);
    assert_eq!(result, LockResult::Taken);
    drop(lock);
    let (again, _) = take_instance_lock(&home, effective_uid(), first(), &table);
    assert_eq!(again, LockResult::Taken);
}

/// A process table in which every process is live, of this user and in this session.
struct Everyone;

impl ProcessInfo for Everyone {
    fn is_live_same_user(&self, _id: ProcessId) -> bool {
        true
    }

    fn same_session(&self, _pid: u32) -> Option<bool> {
        Some(true)
    }
}

/// The `Wren` folder under `Application Support` of a home folder, made with mode 0700.
fn wren_folder(home: &std::path::Path) -> std::path::PathBuf {
    let folder = home.join("Library/Application Support/Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode");
    folder
}

#[test]
fn many_starts_at_once_give_one_tray_and_the_rest_second_instances() {
    // The holder writes its identity after it takes the lock. A second start that reads the file in
    // between must wait for it and not take the empty file for an unreadable holder.
    for round in 0..200_u32 {
        let scratch = Scratch::new("mac-lock-race");
        let home = home(&scratch);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut threads = Vec::new();
        for n in 0..6_u32 {
            let home = home.clone();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                let id = ProcessId {
                    pid: 5000 + n,
                    start: 777,
                };
                barrier.wait();
                take_instance_lock(&home, effective_uid(), id, &Everyone)
            }));
        }
        let answers: Vec<_> = threads
            .into_iter()
            .map(|t| t.join().expect("a start"))
            .collect();
        let taken = answers
            .iter()
            .filter(|(r, _)| *r == LockResult::Taken)
            .count();
        let second = answers
            .iter()
            .filter(|(r, _)| *r == LockResult::Held(Holder::LiveSameSession))
            .count();
        assert_eq!((taken, second), (1, 5), "round {round}: {answers:?}");
    }
}

#[test]
fn a_lock_file_left_by_a_crashed_holder_does_not_hold_anything() {
    let scratch = Scratch::new("mac-lock-stale");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    fs::write(
        folder.join("wren.lock"),
        b"99999 123456789012345678\nleft over\n",
    )
    .expect("the stale file");
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &Everyone);
    assert_eq!(result, LockResult::Taken);
    assert!(lock.is_some());
    assert_eq!(
        fs::read(folder.join("wren.lock")).expect("the lock file"),
        b"4312 134088516123456789\n".to_vec()
    );
}

#[test]
fn a_lock_file_with_a_second_link_is_refused() {
    let scratch = Scratch::new("mac-lock-hardlink");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let other = scratch.join("other.txt");
    fs::write(&other, b"keep\n").expect("the other file");
    fs::hard_link(&other, folder.join("wren.lock")).expect("the hard link");
    let (result, lock) = take_instance_lock(&home, effective_uid(), me(), &Everyone);
    assert_eq!(result, LockResult::NoLock);
    assert!(lock.is_none());
    assert_eq!(
        fs::read(&other).expect("the other file"),
        b"keep\n".to_vec()
    );
}

#[test]
fn a_pipe_in_place_of_the_lock_file_gives_no_lock_and_does_not_block() {
    use std::os::unix::ffi::OsStrExt;
    let scratch = Scratch::new("mac-lock-fifo");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let text =
        std::ffi::CString::new(folder.join("wren.lock").as_os_str().as_bytes()).expect("a path");
    // SAFETY: `text` is NUL-terminated and lives for the call.
    assert_eq!(unsafe { libc::mkfifo(text.as_ptr(), 0o600) }, 0);
    let answer = common::finishes_within(std::time::Duration::from_secs(10), move || {
        take_instance_lock(&home, effective_uid(), me(), &Everyone).0
    });
    assert_eq!(answer, LockResult::NoLock);
}
