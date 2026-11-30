// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the local zone on macOS (design sections 3.3 and 10.3). The C library takes the
//! zone from the `TZ` and `TZDIR` variables, which a user can set to a path of their own. The
//! variables belong to the whole process, so each case runs in a child process: this test binary
//! again, with one ignored test that prints the offset.

#![cfg(target_os = "macos")]

mod common;

use std::ffi::{OsStr, OsString};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::Scratch;
use wren_core::ifaces::LocalTime;
use wren_sys_macos::MacosLocalTime;
use wren_testwriter as tw;

/// The variable that tells the ignored test it is the child of a case.
const CHILD_MARK: &str = "WREN_TEST_ZONE_CHILD";
/// The moment the child converts.
const MOMENT: i64 = 1_795_000_000;

#[test]
#[ignore = "a helper: it runs as the child process of the tests below"]
fn child_prints_the_offset() {
    if std::env::var_os(CHILD_MARK).is_none() {
        return;
    }
    println!("offset={:?}", MacosLocalTime.offset_secs(MOMENT));
}

/// The line the child prints with `TZ` and `TZDIR` set as given. Fails the test when the child has
/// not ended within 10 seconds: it then waits in an open of the zone file.
fn offset_with(tz: Option<&OsStr>, tzdir: Option<&OsStr>) -> String {
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    command
        .args([
            "--exact",
            "child_prints_the_offset",
            "--ignored",
            "--nocapture",
        ])
        .env(CHILD_MARK, "1")
        .env_remove("TZ")
        .env_remove("TZDIR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(tz) = tz {
        command.env("TZ", tz);
    }
    if let Some(tzdir) = tzdir {
        command.env("TZDIR", tzdir);
    }
    let mut child = command.spawn().expect("the child starts");
    let started = Instant::now();
    loop {
        match child.try_wait().expect("the child can be waited for") {
            Some(_) => break,
            None if started.elapsed() > Duration::from_secs(10) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the zone conversion did not return with TZ={tz:?} TZDIR={tzdir:?}");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let out = child.wait_with_output().expect("the child's output");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|line| line.starts_with("offset="))
        .unwrap_or("no offset line")
        .to_owned()
}

#[test]
fn a_zone_file_of_the_users_choice_is_never_opened_and_the_time_is_utc() {
    // A FIFO with no writer: an open of it never returns. The tray must not wait there.
    let scratch = Scratch::new("zone");
    let fifo = scratch.join("Zone");
    tw::fifo(&fifo).expect("mkfifo");
    let absolute = fifo.clone().into_os_string();
    let mut with_colon = OsString::from(":");
    with_colon.push(&absolute);
    // From the system's zone folder up to the root, then down to the FIFO.
    let mut climbing = OsString::from("../../../../../../../..");
    climbing.push(&absolute);
    for tz in [&absolute, &with_colon, &climbing] {
        assert_eq!(offset_with(Some(tz), None), "offset=None", "TZ={tz:?}");
    }
    // The zone folder moved to the user's folder, and a zone name that is the FIFO there.
    assert_eq!(
        offset_with(Some(OsStr::new("Zone")), Some(scratch.path().as_os_str())),
        "offset=None"
    );
}

#[test]
fn a_zone_rule_and_the_systems_own_zone_still_give_an_offset() {
    // A rule in the variable itself names no file of the user's: two hours east of UTC.
    assert_eq!(
        offset_with(Some(OsStr::new("XYZ-2")), None),
        "offset=Some(7200)"
    );
    // No variable: the system's zone, whatever it is.
    assert!(offset_with(None, None).starts_with("offset=Some("));
    assert!(offset_with(Some(OsStr::new(":/etc/localtime")), None).starts_with("offset=Some("));
}
