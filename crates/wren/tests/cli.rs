// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests of the terminal commands (design sections 5.5 and 16.6). They never write to the system's
//! status folder: the folder-dependent test runs only where that folder is absent.

use std::process::Command;

fn wren(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_wren"))
        .args(args)
        .output()
        .expect("the program runs")
}

/// An argument the program does not know is a usage error on every system. The commands that start
/// the tray or the watcher are never run here: on Windows they start a real tray in the session.
#[test]
fn an_unknown_argument_is_a_usage_error() {
    for args in [vec!["--print", "extra"], vec!["--bogus"]] {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| std::ffi::OsStr::new(*a)).collect();
        let out = wren(&args);
        assert_eq!(out.status.code(), Some(64));
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
    }
}

/// With no argument, the program is the watcher on Windows (design 5.1), and a usage error elsewhere
/// in this build. Only the usage case runs here.
#[cfg(not(any(windows, target_os = "linux")))]
#[test]
fn no_argument_is_a_usage_error_on_this_system() {
    let out = wren(&[]);
    assert_eq!(out.status.code(), Some(64));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
}

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_a_usage_error_and_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(&[0xff, 0xfe, b'-']);
    let out = wren(&[bad]);
    assert_eq!(out.status.code(), Some(64));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
}

#[cfg(target_os = "linux")]
#[test]
fn with_no_status_folder_print_shows_nothing_and_check_says_not_found() {
    if std::path::Path::new("/run/homexdr").exists() {
        eprintln!("skipped: /run/homexdr exists on this computer and is not touched by tests");
        return;
    }
    let printed = wren(&[std::ffi::OsStr::new("--print")]);
    assert_eq!(printed.status.code(), Some(1));
    assert!(printed.stdout.is_empty());

    let checked = wren(&[std::ffi::OsStr::new("--check")]);
    assert_eq!(checked.status.code(), Some(1));
    let text = String::from_utf8_lossy(&checked.stdout).into_owned();
    assert!(
        text.contains("There is no monitoring status file on this computer. Wren shows no notice.")
    );
    assert!(text.contains("Status folder: /run/homexdr"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_to_the_terminal_is_not_a_panic() {
    if std::path::Path::new("/run/homexdr").exists() {
        eprintln!("skipped: /run/homexdr exists on this computer and is not touched by tests");
        return;
    }
    let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
        eprintln!("skipped: /dev/full is not there");
        return;
    };
    let out = Command::new(env!("CARGO_BIN_EXE_wren"))
        .arg("--check")
        .stdout(full)
        .output()
        .expect("the program runs");
    // Every write fails with "no space left". The exit code is still the read's: not found.
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_usage_error_with_an_error_stream_that_cannot_be_written_is_not_a_panic() {
    let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
        eprintln!("skipped: /dev/full is not there");
        return;
    };
    let status = Command::new(env!("CARGO_BIN_EXE_wren"))
        .arg("--bogus")
        .stderr(full)
        .status()
        .expect("the program runs");
    // A panic would end the program with code 101.
    assert_eq!(status.code(), Some(64));
}
