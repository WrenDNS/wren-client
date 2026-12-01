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
    let mut log =
        open_log_at(&local, &current_user_sid().expect("the user's SID")).expect("the log opens");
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
    let mut log =
        open_log_at(&local, &current_user_sid().expect("the user's SID")).expect("the log opens");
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
    assert!(open_log_at(&local, &current_user_sid().expect("the user's SID")).is_err());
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
