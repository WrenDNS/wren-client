// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the instance lock on Linux (design sections 5.2 and 11.1, 11.2). Each test
//! takes its lock in a runtime folder of its own, with a session name of its own, so no test can
//! see a lock of the real program. The folders are owned by the test's own user, so the tests run
//! the same as root and as a normal user.

#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use common::Scratch;
use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_core::instance::{Holder, LockResult, Start, start_for};
use wren_sys_linux::{effective_uid, take_instance_lock};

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

/// A runtime folder of the test's own, with mode 0700 and the owner of this process.
fn runtime(scratch: &Scratch) -> std::path::PathBuf {
    let dir = scratch.join("runtime");
    fs::create_dir(&dir).expect("the runtime folder");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    dir
}

#[test]
fn the_first_tray_takes_the_lock_and_names_itself_in_it() {
    let scratch = Scratch::new("lock-first");
    let dir = runtime(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c1"), me(), &table);
    assert_eq!(result, LockResult::Taken);
    assert!(lock.is_some());
    let text = fs::read(dir.join("wren").join("wren-c1.lock")).expect("the lock file");
    assert_eq!(text, b"4312 134088516123456789\n".to_vec());
}

#[test]
fn a_second_tray_of_the_same_session_finds_a_live_holder_and_is_a_second_instance() {
    let scratch = Scratch::new("lock-second");
    let dir = runtime(&scratch);
    // The first tray is this test's lock holder, with `me` as its identity.
    let holder_table = Table {
        same_session: Some(true),
    };
    let (_, held) = take_instance_lock(&dir, effective_uid(), Some("c2"), first(), &holder_table);
    assert!(held.is_some());

    // The second tray sees the first as live and in its own session.
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c2"), me(), &holder_table);
    assert_eq!(result, LockResult::Held(Holder::LiveSameSession));
    assert!(lock.is_none());
    assert_eq!(start_for(result), Start::SecondInstance);
}

#[test]
fn a_holder_in_another_session_or_of_an_unknown_session_does_not_end_a_tray() {
    let scratch = Scratch::new("lock-other");
    let dir = runtime(&scratch);
    let holder = Table {
        same_session: Some(true),
    };
    let (_, held) = take_instance_lock(&dir, effective_uid(), Some("c3"), first(), &holder);
    assert!(held.is_some());
    for same in [Some(false), None] {
        let table = Table { same_session: same };
        let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c3"), me(), &table);
        assert_eq!(result, LockResult::Held(Holder::Other), "{same:?}");
        assert!(lock.is_none());
        assert_eq!(start_for(result), Start::Tray);
    }
}

#[test]
fn a_session_that_cannot_be_learned_takes_no_lock_and_makes_no_file() {
    let scratch = Scratch::new("lock-nosession");
    let dir = runtime(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    for session in [None, Some(""), Some("c-1"), Some("../x")] {
        let (result, lock) = take_instance_lock(&dir, effective_uid(), session, me(), &table);
        assert_eq!(result, LockResult::NoLock, "{session:?}");
        assert!(lock.is_none());
    }
    assert!(!dir.join("wren").exists(), "no folder, no file");
}

#[test]
fn a_runtime_folder_with_other_bits_gives_no_lock() {
    let scratch = Scratch::new("lock-mode");
    let dir = runtime(&scratch);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("mode 0755");
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c4"), me(), &table);
    assert_eq!(result, LockResult::NoLock);
    assert!(lock.is_none());
}

#[test]
fn a_relative_runtime_folder_gives_no_lock() {
    let table = Table {
        same_session: Some(true),
    };
    let (result, _) = take_instance_lock(
        std::path::Path::new("relative-runtime"),
        effective_uid(),
        Some("c5"),
        me(),
        &table,
    );
    assert_eq!(result, LockResult::NoLock);
}

#[test]
fn a_lock_file_that_is_a_link_is_not_followed() {
    let scratch = Scratch::new("lock-link");
    let dir = runtime(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the wren folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    let target = scratch.join("target.txt");
    fs::write(&target, b"untouched\n").expect("the target");
    symlink(&target, folder.join("wren-c6.lock")).expect("the link");
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c6"), me(), &table);
    assert_eq!(result, LockResult::NoLock);
    assert!(lock.is_none());
    assert_eq!(
        fs::read(&target).expect("the target"),
        b"untouched\n".to_vec()
    );
}

#[test]
fn a_lock_is_released_when_its_holder_lets_go() {
    let scratch = Scratch::new("lock-release");
    let dir = runtime(&scratch);
    let table = Table {
        same_session: Some(true),
    };
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c7"), me(), &table);
    assert_eq!(result, LockResult::Taken);
    drop(lock);
    let (again, _) = take_instance_lock(&dir, effective_uid(), Some("c7"), first(), &table);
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

#[test]
fn many_starts_at_once_give_one_tray_and_the_rest_second_instances() {
    // The holder writes its identity after it takes the lock. A second start that reads the file in
    // between must wait for it and not take the empty file for an unreadable holder.
    for round in 0..200_u32 {
        let scratch = Scratch::new("lock-race");
        let dir = runtime(&scratch);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut threads = Vec::new();
        for n in 0..6_u32 {
            let dir = dir.clone();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                let id = ProcessId {
                    pid: 5000 + n,
                    start: 777,
                };
                barrier.wait();
                let (result, lock) =
                    take_instance_lock(&dir, effective_uid(), Some("c8"), id, &Everyone);
                // The lock is kept until every start has answered.
                (result, lock)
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
    let scratch = Scratch::new("lock-stale");
    let dir = runtime(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the wren folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    // A longer, older content than the new one: nothing of it may stay.
    fs::write(
        folder.join("wren-c9.lock"),
        b"99999 123456789012345678\nleft over\n",
    )
    .expect("the stale file");
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c9"), me(), &Everyone);
    assert_eq!(result, LockResult::Taken);
    assert!(lock.is_some());
    assert_eq!(
        fs::read(folder.join("wren-c9.lock")).expect("the lock file"),
        b"4312 134088516123456789\n".to_vec()
    );
}

#[test]
fn a_lock_file_with_a_second_link_is_refused() {
    let scratch = Scratch::new("lock-hardlink");
    let dir = runtime(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the wren folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    let other = scratch.join("other.txt");
    fs::write(&other, b"keep\n").expect("the other file");
    fs::hard_link(&other, folder.join("wren-c10.lock")).expect("the hard link");
    let (result, lock) = take_instance_lock(&dir, effective_uid(), Some("c10"), me(), &Everyone);
    assert_eq!(result, LockResult::NoLock);
    assert!(lock.is_none());
    assert_eq!(
        fs::read(&other).expect("the other file"),
        b"keep\n".to_vec()
    );
}

#[test]
fn a_pipe_in_place_of_the_lock_file_gives_no_lock_and_does_not_block() {
    let scratch = Scratch::new("lock-fifo");
    let dir = runtime(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the wren folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    make_fifo(&folder.join("wren-c11.lock"));
    let answer = common::finishes_within(std::time::Duration::from_secs(10), move || {
        take_instance_lock(&dir, effective_uid(), Some("c11"), me(), &Everyone).0
    });
    assert_eq!(answer, LockResult::NoLock);
}

/// Makes a named pipe at `path`.
fn make_fifo(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let text = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path");
    // SAFETY: `text` is NUL-terminated and lives for the call.
    let rc = unsafe { libc::mkfifo(text.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo");
}
