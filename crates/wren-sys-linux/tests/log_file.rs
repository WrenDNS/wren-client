// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the log file on Linux (design sections 6 and 10.5): the line format, the
//! rotation at 256 KiB with one older copy, the link and folder refusals, and the state folder.
//! The log of each test is in a folder of its own. As root the tests run the same way, because
//! the owner is passed in as this process's uid.

#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use common::{Scratch, now};
use wren_core::log::{Event, LOG_MAX_BYTES};
use wren_sys_linux::{LinuxLog, effective_uid, state_dir, state_dir_in};

/// A state folder of the test's own, mode 0700, with the owner of this process.
fn state(scratch: &Scratch) -> PathBuf {
    let dir = scratch.join("state");
    fs::create_dir(&dir).expect("the state folder");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    dir
}

#[test]
fn a_log_line_is_written_with_its_time_and_the_closed_words() {
    let scratch = Scratch::new("log-line");
    let dir = state(&scratch);
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    log.write(
        now(),
        Event::Start {
            version: "0.0.0",
            system: "linux",
        },
    )
    .expect("the line is written");
    log.write(now(), Event::Untrusted("status.owner"))
        .expect("the line is written");
    let text = fs::read_to_string(dir.join("wren").join("wren.log")).expect("the log");
    assert_eq!(
        text,
        "2026-11-30T09:00:00Z start version=0.0.0 system=linux\n\
         2026-11-30T09:00:00Z status untrusted reason=status.owner\n"
    );
}

#[test]
fn the_log_file_is_made_with_mode_0600() {
    let scratch = Scratch::new("log-mode");
    let dir = state(&scratch);
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("the line is written");
    let meta = fs::metadata(dir.join("wren").join("wren.log")).expect("the log");
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(meta.nlink(), 1);
}

#[test]
fn the_log_rotates_once_when_it_would_pass_the_cap() {
    let scratch = Scratch::new("log-rotate");
    let dir = state(&scratch);
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    // Each line is about 60 bytes; this writes more than the cap, so one rotation happens.
    let lines = LOG_MAX_BYTES / 40;
    for _ in 0..lines {
        log.write(now(), Event::Untrusted("status.owner"))
            .expect("the line is written");
    }
    let folder = dir.join("wren");
    let current = fs::metadata(folder.join("wren.log")).expect("the new log");
    let older = fs::metadata(folder.join("wren.log.1")).expect("the older copy");
    assert!(older.len() >= LOG_MAX_BYTES - 100, "{}", older.len());
    assert!(current.len() <= LOG_MAX_BYTES, "{}", current.len());
    assert!(current.len() + older.len() >= LOG_MAX_BYTES);
}

#[test]
fn a_log_that_is_a_link_is_not_followed() {
    let scratch = Scratch::new("log-link");
    let dir = state(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    let target = scratch.join("victim.txt");
    fs::write(&target, b"keep\n").expect("the target");
    symlink(&target, folder.join("wren.log")).expect("the link");
    assert!(LinuxLog::open(&dir, effective_uid()).is_err());
    assert_eq!(fs::read(&target).expect("the target"), b"keep\n".to_vec());
}

#[test]
fn a_log_with_a_second_link_is_refused() {
    let scratch = Scratch::new("log-hardlink");
    let dir = state(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    let other = scratch.join("other.txt");
    fs::write(&other, b"x\n").expect("the file");
    fs::hard_link(&other, folder.join("wren.log")).expect("the hard link");
    assert!(LinuxLog::open(&dir, effective_uid()).is_err());
    assert_eq!(fs::read(&other).expect("the file"), b"x\n".to_vec());
}

#[test]
fn a_folder_that_is_a_link_is_refused() {
    let scratch = Scratch::new("log-folder-link");
    let dir = state(&scratch);
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("the other folder");
    symlink(&elsewhere, dir.join("wren")).expect("the folder link");
    assert!(LinuxLog::open(&dir, effective_uid()).is_err());
    assert!(
        !elsewhere.join("wren.log").exists(),
        "nothing is written through the link"
    );
}

#[test]
fn a_folder_with_group_or_other_bits_is_refused() {
    let scratch = Scratch::new("log-folder-mode");
    let dir = state(&scratch);
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o770)).expect("mode 0770");
    assert!(LinuxLog::open(&dir, effective_uid()).is_err());
}

#[test]
fn the_state_folder_is_the_variable_only_when_it_is_absolute_and_the_users_own() {
    let scratch = Scratch::new("log-state");
    let dir = state(&scratch);
    let uid = effective_uid();
    assert_eq!(state_dir(Some(dir.as_os_str()), uid), Some(dir.clone()));
    // A relative value, or a folder that is not the user's, is not used. The home folder is then
    // the answer, when the user database has the user; it is never the variable's folder.
    let home_based = state_dir(Some(std::ffi::OsStr::new("relative/state")), uid);
    assert_ne!(home_based.as_deref(), Some(dir.as_path()));
    if let Some(path) = home_based {
        assert!(path.ends_with(Path::new(".local/state")));
    }
    let other_owner = state_dir(Some(dir.as_os_str()), uid.wrapping_add(1));
    assert_ne!(other_owner.as_deref(), Some(dir.as_path()));
}

#[test]
fn root_gets_no_log_at_the_system_place() {
    if effective_uid() != 0 {
        eprintln!("skipped: this test needs root");
        return;
    }
    assert!(LinuxLog::system().is_none());
}

/// The `wren` folder of a state folder, made with mode 0700.
fn wren_folder(dir: &Path) -> PathBuf {
    let folder = dir.join("wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    folder
}

/// The length of the line `Event::Stop` makes at the test's time.
const STOP_LINE: u64 = 26;

#[test]
fn a_write_that_ends_exactly_at_the_cap_does_not_rotate_and_one_byte_more_does() {
    let scratch = Scratch::new("log-edge");
    let dir = state(&scratch);
    let folder = wren_folder(&dir);
    fs::write(
        folder.join("wren.log"),
        vec![b'x'; (LOG_MAX_BYTES - STOP_LINE) as usize],
    )
    .expect("the old log");
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    assert_eq!(
        fs::metadata(folder.join("wren.log")).expect("log").len(),
        LOG_MAX_BYTES
    );
    assert!(!folder.join("wren.log.1").exists(), "no rotation yet");
    log.write(now(), Event::Stop).expect("written");
    assert_eq!(
        fs::metadata(folder.join("wren.log.1"))
            .expect("older")
            .len(),
        LOG_MAX_BYTES
    );
    assert_eq!(
        fs::metadata(folder.join("wren.log")).expect("log").len(),
        STOP_LINE
    );
}

#[test]
fn a_rotation_replaces_an_older_copy_and_a_link_of_that_name_is_replaced_not_followed() {
    let scratch = Scratch::new("log-target");
    let dir = state(&scratch);
    let folder = wren_folder(&dir);
    let victim = scratch.join("victim.txt");
    fs::write(&victim, b"keep\n").expect("the victim");
    symlink(&victim, folder.join("wren.log.1")).expect("the link");
    fs::write(folder.join("wren.log"), vec![b'y'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    assert_eq!(fs::read(&victim).expect("the victim"), b"keep\n".to_vec());
    let older = fs::symlink_metadata(folder.join("wren.log.1")).expect("older");
    assert!(older.is_file() && older.len() == LOG_MAX_BYTES);
}

#[test]
fn a_folder_in_place_of_the_older_copy_stops_the_rotation_and_the_log_does_not_grow() {
    let scratch = Scratch::new("log-target-dir");
    let dir = state(&scratch);
    let folder = wren_folder(&dir);
    fs::create_dir(folder.join("wren.log.1")).expect("the blocking folder");
    fs::write(folder.join("wren.log"), vec![b'z'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = LinuxLog::open(&dir, effective_uid()).expect("the log opens");
    assert!(log.write(now(), Event::Stop).is_err());
    assert_eq!(
        fs::metadata(folder.join("wren.log")).expect("log").len(),
        LOG_MAX_BYTES
    );
    assert!(folder.join("wren.log.1").is_dir());
}

#[test]
fn a_pipe_in_place_of_the_log_is_refused_and_does_not_block() {
    let scratch = Scratch::new("log-fifo");
    let dir = state(&scratch);
    let folder = wren_folder(&dir);
    let text =
        std::ffi::CString::new(folder.join("wren.log").to_str().expect("a path")).expect("a path");
    // SAFETY: `text` is NUL-terminated and lives for the call.
    assert_eq!(unsafe { libc::mkfifo(text.as_ptr(), 0o600) }, 0);
    let opened = common::finishes_within(std::time::Duration::from_secs(10), move || {
        LinuxLog::open(&dir, effective_uid()).is_err()
    });
    assert!(opened);
}

#[test]
fn a_folder_owned_by_someone_else_is_refused() {
    let scratch = Scratch::new("log-owner");
    let dir = state(&scratch);
    wren_folder(&dir);
    assert!(LinuxLog::open(&dir, effective_uid().wrapping_add(1)).is_err());
}

#[test]
fn a_home_folder_that_is_not_absolute_gives_no_state_folder() {
    let uid = effective_uid();
    let relative = || Some(PathBuf::from("relative-home"));
    assert_eq!(state_dir_in(None, uid, relative), None);
    assert_eq!(state_dir_in(None, uid, || None), None);
    let absolute = || Some(PathBuf::from("/home/someone"));
    assert_eq!(
        state_dir_in(None, uid, absolute),
        Some(PathBuf::from("/home/someone/.local/state"))
    );
}
