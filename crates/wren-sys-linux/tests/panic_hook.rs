// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform test of the panic hook (design 10.2): a panic outside the driver's step ends the
//! process with code 3 after one log line that holds the file and the line and nothing of the
//! message; a panic inside a guarded step is logged and the process goes on. The test starts its own
//! test program again as a child, because the hook ends the process it runs in.

#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::thread;
use std::time::Duration;

use common::Scratch;
use wren_sys_linux::panic::{guarded, install_panic_hook};

const SECRET: &str = "a-secret-from-the-status-file";
const DIR_VAR: &str = "WREN_TEST_PANIC_DIR";
const MODE_VAR: &str = "WREN_TEST_PANIC_MODE";

/// The child's work: install the hook and panic. It does nothing when the test runs on its own.
#[test]
fn child_entry() {
    let (Some(dir), Some(mode)) = (std::env::var_os(DIR_VAR), std::env::var_os(MODE_VAR)) else {
        return;
    };
    install_panic_hook(Some(dir.into()));
    if mode == "guarded" {
        let answer = guarded(|| {
            if std::hint::black_box(true) {
                panic!("{SECRET}");
            }
            1
        });
        println!("survived {answer:?}");
        return;
    }
    let worker = thread::spawn(|| {
        if std::hint::black_box(true) {
            panic!("{SECRET}");
        }
    });
    let _ = worker.join();
    thread::sleep(Duration::from_secs(20));
    println!("not ended");
}

fn run_child(mode: &str) -> (std::process::Output, String) {
    let scratch = Scratch::new("panic-hook");
    let dir = scratch.join("state");
    fs::create_dir(&dir).expect("the state folder");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode 0700");
    let output = Command::new(std::env::current_exe().expect("the test program"))
        .args(["child_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env(DIR_VAR, &dir)
        .env(MODE_VAR, mode)
        .output()
        .expect("the child runs");
    let log = fs::read_to_string(dir.join("wren").join("wren.log")).unwrap_or_default();
    (output, log)
}

#[test]
fn a_panic_outside_a_guarded_step_ends_the_process_with_code_3_and_logs_only_the_place() {
    let (output, log) = run_child("thread");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!shown.contains(SECRET), "the message reached the output");
    assert!(!shown.contains("not ended"));
    assert!(
        log.contains(" panic file=panic_hook.rs line="),
        "the log line: {log:?}"
    );
    assert!(!log.contains(SECRET), "the message reached the log");
    assert_eq!(log.lines().count(), 1);
}

#[test]
fn a_panic_inside_a_guarded_step_is_logged_and_the_process_goes_on() {
    let (output, log) = run_child("guarded");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(shown.contains("survived None"), "{shown}");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(SECRET),
        "the message reached stderr"
    );
    assert!(log.contains(" panic file=panic_hook.rs line="), "{log:?}");
}
