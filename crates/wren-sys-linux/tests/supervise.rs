// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the Linux watcher (design section 5.1): a child that ends with code 0 ends the
//! watcher; any other end starts the child again after a wait; a stop stops the child and the
//! watcher with code 0. The child is a shell script of the test's own, which writes a line each time
//! it starts.

#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::Scratch;
use wren_sys_linux::supervise::supervise;

/// Writes a child script in `dir` that appends one line to `log` each time it starts, then exits
/// with `code`.
fn child(dir: &Path, log: &Path, code: i32) -> std::path::PathBuf {
    let script = dir.join(format!("child-{code}.sh"));
    let body = format!(
        "#!/bin/sh\necho started >> '{}'\nexit {code}\n",
        log.display()
    );
    fs::write(&script, body).expect("the script is written");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("executable");
    script
}

fn starts(log: &Path) -> usize {
    fs::read_to_string(log)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[test]
fn a_child_that_exits_with_code_zero_ends_the_watcher() {
    let scratch = Scratch::new("watch-clean");
    let log = scratch.join("starts.log");
    let script = child(scratch.path(), &log, 0);
    let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
    let started = Instant::now();
    assert_eq!(supervise(&script, stop), 0);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "no restart after code 0"
    );
    assert_eq!(starts(&log), 1, "the child ran once");
}

#[test]
fn a_child_that_fails_is_started_again_until_a_stop_ends_the_watcher() {
    let scratch = Scratch::new("watch-restart");
    let log = scratch.join("starts.log");
    let script = child(scratch.path(), &log, 3);
    let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
    let flag: &'static AtomicBool = stop;
    let watcher = thread::spawn(move || supervise(&script, flag));
    // The first restart comes one second after the first end, the next two seconds after that.
    // The limit is wide, because a busy test computer starts the children late; the loop ends
    // as soon as the third start is seen.
    let until = Instant::now() + Duration::from_secs(30);
    while starts(&log) < 3 && Instant::now() < until {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        starts(&log) >= 3,
        "the child was started again: {} starts",
        starts(&log)
    );
    stop.store(true, Ordering::SeqCst);
    assert_eq!(
        watcher.join().unwrap_or(255),
        0,
        "a stop ends the watcher with code 0"
    );
}
