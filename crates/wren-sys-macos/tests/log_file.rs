// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the log file on macOS (design sections 6, 10.5 and 11.2): the line format, the
//! rotation at 256 KiB with one older copy, and the link refusals. Each test uses a home folder of its
//! own; the real `~/Library/Logs` is never used.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use common::{Scratch, now};
use wren_core::log::{Event, LOG_MAX_BYTES};
use wren_sys_macos::{MacosLog, effective_uid};

/// A home folder of the test's own, with `Library/Logs` in it.
fn home(scratch: &Scratch) -> std::path::PathBuf {
    let home = scratch.join("home");
    fs::create_dir_all(home.join("Library").join("Logs")).expect("the folders");
    fs::set_permissions(home.join("Library"), fs::Permissions::from_mode(0o755)).expect("mode");
    home
}

#[test]
fn a_log_line_is_written_with_the_time_and_the_closed_words() {
    let scratch = Scratch::new("mac-log-line");
    let home = home(&scratch);
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    log.write(now(), Event::Untrusted("status.owner"))
        .expect("written");
    let text = fs::read_to_string(home.join("Library/Logs/Wren/wren.log")).expect("the log");
    assert_eq!(
        text,
        "2026-11-30T09:00:00Z stop\n2026-11-30T09:00:00Z status untrusted reason=status.owner\n"
    );
}

#[test]
fn the_log_file_is_made_with_mode_0600_and_one_link() {
    let scratch = Scratch::new("mac-log-mode");
    let home = home(&scratch);
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    let meta = fs::metadata(home.join("Library/Logs/Wren/wren.log")).expect("the log");
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(meta.nlink(), 1);
}

#[test]
fn the_log_rotates_once_when_it_would_pass_the_cap() {
    let scratch = Scratch::new("mac-log-rotate");
    let home = home(&scratch);
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
    for _ in 0..(LOG_MAX_BYTES / 40) {
        log.write(now(), Event::Untrusted("status.owner"))
            .expect("written");
    }
    let folder = home.join("Library/Logs/Wren");
    let current = fs::metadata(folder.join("wren.log")).expect("the new log");
    let older = fs::metadata(folder.join("wren.log.1")).expect("the older copy");
    assert!(older.len() >= LOG_MAX_BYTES - 100, "{}", older.len());
    assert!(current.len() <= LOG_MAX_BYTES, "{}", current.len());
}

#[test]
fn a_log_that_is_a_link_is_not_followed() {
    let scratch = Scratch::new("mac-log-link");
    let home = home(&scratch);
    let folder = home.join("Library/Logs/Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode");
    let target = scratch.join("victim.txt");
    fs::write(&target, b"keep\n").expect("the target");
    symlink(&target, folder.join("wren.log")).expect("the link");
    assert!(MacosLog::open(&home, effective_uid()).is_err());
    assert_eq!(fs::read(&target).expect("the target"), b"keep\n".to_vec());
}

#[test]
fn a_folder_that_is_a_link_is_refused() {
    let scratch = Scratch::new("mac-log-folder-link");
    let home = home(&scratch);
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("the other folder");
    symlink(&elsewhere, home.join("Library/Logs/Wren")).expect("the folder link");
    assert!(MacosLog::open(&home, effective_uid()).is_err());
    assert!(!elsewhere.join("wren.log").exists());
}

#[test]
fn root_gets_no_log_at_the_system_place() {
    if effective_uid() != 0 {
        eprintln!("skipped: this test needs root");
        return;
    }
    assert!(MacosLog::system().is_none());
}

/// The `Wren` folder of a home folder's logs, made with mode 0700.
fn wren_folder(home: &std::path::Path) -> std::path::PathBuf {
    let folder = home.join("Library/Logs/Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).expect("mode");
    folder
}

/// The length of the line `Event::Stop` makes at the test's time.
const STOP_LINE: u64 = 26;

#[test]
fn a_write_that_ends_exactly_at_the_cap_does_not_rotate_and_one_byte_more_does() {
    let scratch = Scratch::new("mac-log-edge");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    fs::write(
        folder.join("wren.log"),
        vec![b'x'; (LOG_MAX_BYTES - STOP_LINE) as usize],
    )
    .expect("the old log");
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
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
    let scratch = Scratch::new("mac-log-target");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let victim = scratch.join("victim.txt");
    fs::write(&victim, b"keep\n").expect("the victim");
    symlink(&victim, folder.join("wren.log.1")).expect("the link");
    fs::write(folder.join("wren.log"), vec![b'y'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    assert_eq!(fs::read(&victim).expect("the victim"), b"keep\n".to_vec());
    let older = fs::symlink_metadata(folder.join("wren.log.1")).expect("older");
    assert!(older.is_file() && older.len() == LOG_MAX_BYTES);
}

#[test]
fn a_folder_in_place_of_the_older_copy_stops_the_rotation_and_the_log_does_not_grow() {
    let scratch = Scratch::new("mac-log-target-dir");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    fs::create_dir(folder.join("wren.log.1")).expect("the blocking folder");
    fs::write(folder.join("wren.log"), vec![b'z'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = MacosLog::open(&home, effective_uid()).expect("the log opens");
    assert!(log.write(now(), Event::Stop).is_err());
    assert_eq!(
        fs::metadata(folder.join("wren.log")).expect("log").len(),
        LOG_MAX_BYTES
    );
    assert!(folder.join("wren.log.1").is_dir());
}

#[test]
fn a_log_with_a_second_link_is_refused() {
    let scratch = Scratch::new("mac-log-hardlink");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let other = scratch.join("other.txt");
    fs::write(&other, b"x\n").expect("the file");
    fs::hard_link(&other, folder.join("wren.log")).expect("the hard link");
    assert!(MacosLog::open(&home, effective_uid()).is_err());
    assert_eq!(fs::read(&other).expect("the file"), b"x\n".to_vec());
}

#[test]
fn a_pipe_in_place_of_the_log_is_refused_and_does_not_block() {
    use std::os::unix::ffi::OsStrExt;
    let scratch = Scratch::new("mac-log-fifo");
    let home = home(&scratch);
    let folder = wren_folder(&home);
    let text =
        std::ffi::CString::new(folder.join("wren.log").as_os_str().as_bytes()).expect("a path");
    // SAFETY: `text` is NUL-terminated and lives for the call.
    assert_eq!(unsafe { libc::mkfifo(text.as_ptr(), 0o600) }, 0);
    let refused = common::finishes_within(std::time::Duration::from_secs(10), move || {
        MacosLog::open(&home, effective_uid()).is_err()
    });
    assert!(refused);
}

#[test]
fn a_log_folder_with_group_or_other_bits_is_refused() {
    let scratch = Scratch::new("mac-log-folder-mode");
    let home = home(&scratch);
    let folder = home.join("Library/Logs/Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o770)).expect("mode");
    assert!(MacosLog::open(&home, effective_uid()).is_err());
}
