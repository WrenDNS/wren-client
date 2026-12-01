// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the log file on Windows (design sections 6, 10.5 and 11.2): the line format,
//! the rotation at 256 KiB with one older copy, and the refusals. Each test uses a folder of its own
//! under the temporary folder as the local application data folder; the real folder is never used.

#![cfg(target_os = "windows")]

mod common;

use std::fs;
use std::os::windows::fs::symlink_dir;

use common::{Scratch, now};
use wren_core::log::{Event, LOG_MAX_BYTES};
use wren_sys_windows::{WindowsLog, current_user_sid, open_log_at};

#[test]
fn a_log_line_is_written_with_the_time_and_the_closed_words() {
    let scratch = Scratch::new("winlog-line");
    let local = scratch.path().to_path_buf();
    let mut log = open_log_at(&local, &me()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    log.write(now(), Event::Untrusted("status.owner"))
        .expect("written");
    let text = fs::read_to_string(local.join("Wren").join("wren.log")).expect("the log");
    assert_eq!(
        text,
        "2026-11-30T09:00:00Z stop\n2026-11-30T09:00:00Z status untrusted reason=status.owner\n"
    );
}

#[test]
fn the_log_rotates_once_when_it_would_pass_the_cap() {
    let scratch = Scratch::new("winlog-rotate");
    let local = scratch.path().to_path_buf();
    let mut log = open_log_at(&local, &me()).expect("the log opens");
    for _ in 0..(LOG_MAX_BYTES / 40) {
        log.write(now(), Event::Untrusted("status.owner"))
            .expect("written");
    }
    let folder = local.join("Wren");
    let current = fs::metadata(folder.join("wren.log")).expect("the new log");
    let older = fs::metadata(folder.join("wren.log.1")).expect("the older copy");
    assert!(older.len() >= LOG_MAX_BYTES - 100, "{}", older.len());
    assert!(current.len() <= LOG_MAX_BYTES, "{}", current.len());
}

#[test]
fn a_folder_that_is_a_link_is_refused_and_nothing_is_written_through_it() {
    let scratch = Scratch::new("winlog-link");
    let local = scratch.path().to_path_buf();
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("the target folder");
    if symlink_dir(&elsewhere, local.join("Wren")).is_err() {
        eprintln!("skipped: this system does not let a test make a folder link");
        return;
    }
    assert!(open_log_at(&local, &me()).is_err());
    assert!(!elsewhere.join("wren.log").exists());
}

#[test]
fn an_elevated_or_root_run_gets_no_log_at_the_system_place() {
    if wren_sys_windows::is_elevated() {
        assert!(WindowsLog::system().is_none());
    } else {
        eprintln!("skipped: this run is not elevated; the elevated case is checked by hand");
    }
}

use common::make_junction;

/// The length of the line `Event::Stop` makes at the test's time.
const STOP_LINE: u64 = 26;

/// The owner the folders this test run makes get, which the log's owner test is given as the user. A
/// standard run owns what it makes. An elevated run makes files owned by the Administrators group, `S-1-5-32-544`
/// (the system's default), so the test names that owner there; the product writes no log when elevated.
fn me() -> Vec<u8> {
    if wren_sys_windows::is_elevated() {
        vec![1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0]
    } else {
        current_user_sid().expect("the user's SID")
    }
}

#[test]
fn a_log_with_a_second_link_is_refused_and_the_other_name_is_untouched() {
    let scratch = Scratch::new("winlog-hardlink");
    let local = scratch.path().to_path_buf();
    let folder = local.join("Wren");
    fs::create_dir(&folder).expect("the folder");
    let other = scratch.join("other.txt");
    fs::write(&other, b"x\n").expect("the file");
    fs::hard_link(&other, folder.join("wren.log")).expect("the hard link");
    assert!(open_log_at(&local, &me()).is_err());
    assert_eq!(fs::read(&other).expect("the file"), b"x\n".to_vec());
}

#[test]
fn a_junction_in_place_of_the_folder_is_refused_and_nothing_is_written_through_it() {
    let scratch = Scratch::new("winlog-junction");
    let local = scratch.path().to_path_buf();
    let elsewhere = scratch.join("elsewhere");
    fs::create_dir(&elsewhere).expect("the target folder");
    make_junction(&local.join("Wren"), &elsewhere);
    assert!(open_log_at(&local, &me()).is_err());
    assert!(!elsewhere.join("wren.log").exists());
}

#[test]
fn a_write_that_ends_exactly_at_the_cap_does_not_rotate_and_one_byte_more_does() {
    let scratch = Scratch::new("winlog-edge");
    let local = scratch.path().to_path_buf();
    let folder = local.join("Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::write(
        folder.join("wren.log"),
        vec![b'x'; (LOG_MAX_BYTES - STOP_LINE) as usize],
    )
    .expect("the old log");
    let mut log = open_log_at(&local, &me()).expect("the log opens");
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
fn a_rotation_replaces_an_older_copy_that_exists() {
    let scratch = Scratch::new("winlog-target");
    let local = scratch.path().to_path_buf();
    let folder = local.join("Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::write(folder.join("wren.log.1"), b"old copy\n").expect("the older copy");
    fs::write(folder.join("wren.log"), vec![b'y'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = open_log_at(&local, &me()).expect("the log opens");
    log.write(now(), Event::Stop).expect("written");
    assert_eq!(
        fs::metadata(folder.join("wren.log.1"))
            .expect("older")
            .len(),
        LOG_MAX_BYTES
    );
}

#[test]
fn a_folder_in_place_of_the_older_copy_stops_the_rotation_and_the_log_does_not_grow() {
    let scratch = Scratch::new("winlog-target-dir");
    let local = scratch.path().to_path_buf();
    let folder = local.join("Wren");
    fs::create_dir(&folder).expect("the folder");
    fs::create_dir(folder.join("wren.log.1")).expect("the blocking folder");
    fs::write(folder.join("wren.log"), vec![b'z'; LOG_MAX_BYTES as usize]).expect("full log");
    let mut log = open_log_at(&local, &me()).expect("the log opens");
    assert!(log.write(now(), Event::Stop).is_err());
    assert_eq!(
        fs::metadata(folder.join("wren.log")).expect("log").len(),
        LOG_MAX_BYTES
    );
    assert!(folder.join("wren.log.1").is_dir());
}

#[test]
fn a_log_owned_by_another_user_is_refused() {
    let scratch = Scratch::new("winlog-owner");
    let local = scratch.path().to_path_buf();
    // A SID that is not this user's: the owner check must refuse the folder it just made.
    let other = vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    assert!(open_log_at(&local, &other).is_err());
}
