// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the process facts on Linux (design sections 4.2, 4.3, 5.2 and 11.2): the stat
//! line of `/proc`, the session of a cgroup file, and the own process as the yield rule reads it.

#![cfg(target_os = "linux")]

mod common;

use wren_core::clock::Clock;
use wren_core::ifaces::LocalTime;
use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_sys_linux::{LinuxLocalTime, LinuxProcessInfo, SystemClock, parse_session, parse_stat};

/// A stat line whose field 22 is `start`, with `name` as the parenthesised field 2 (proc(5)).
fn stat_line(name: &str, start: u64) -> String {
    let mut line = format!("4312 ({name}) S");
    // Fields 4 to 52 follow the state. Field 22 is `start`; the others are small numbers.
    for field in 4..=21 {
        line.push_str(&format!(" {field}"));
    }
    line.push_str(&format!(" {start}"));
    for field in 23..=40 {
        line.push_str(&format!(" {field}"));
    }
    line
}

#[test]
fn stat_field_22_is_found_after_a_name_with_spaces_and_brackets() {
    let line = stat_line("my [odd] (name) x", 987_654);
    assert_eq!(parse_stat(&line), Some(('S', 987_654)));
}

#[test]
fn stat_name_ending_in_a_bracket_and_a_paren_is_still_counted_after_the_last_paren() {
    let line = stat_line("tail) [x]", 42);
    assert_eq!(parse_stat(&line), Some(('S', 42)));
}

#[test]
fn stat_lines_that_are_too_short_or_not_numbers_give_none_and_never_panic() {
    assert_eq!(parse_stat(""), None);
    assert_eq!(parse_stat("1 (x)"), None);
    assert_eq!(parse_stat("1 (x) S 1 2"), None);
    assert_eq!(parse_stat(")"), None);
    assert_eq!(
        parse_stat("1 (x) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 nope"),
        None
    );
    assert_eq!(
        parse_stat("1 (x) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 -5"),
        None
    );
    assert_eq!(parse_stat("\u{0}\u{7f}))((\n\r"), None);
}

#[test]
fn cgroup_v2_session_scope_gives_its_id() {
    let text = "0::/user.slice/user-1000.slice/session-2.scope\n";
    assert_eq!(parse_session(text), Some("2".to_owned()));
}

#[test]
fn cgroup_v1_lines_with_one_session_give_its_id() {
    let text = "1:name=systemd:/user.slice/user-1000.slice/session-14.scope\n2:cpu:/x\n";
    assert_eq!(parse_session(text), Some("14".to_owned()));
}

#[test]
fn two_different_sessions_give_none() {
    let text = "1:name=systemd:/session-1.scope\n2:cpu:/session-2.scope\n";
    assert_eq!(parse_session(text), None);
}

#[test]
fn a_session_id_that_is_not_letters_and_digits_gives_none() {
    assert_eq!(parse_session("0::/session-a-b.scope\n"), None);
    assert_eq!(parse_session("0::/session-.scope\n"), None);
    let long = format!("0::/session-{}.scope\n", "a".repeat(33));
    assert_eq!(parse_session(&long), None);
    let max = format!("0::/session-{}.scope\n", "a".repeat(32));
    assert!(parse_session(&max).is_some());
}

#[test]
fn no_session_component_gives_none() {
    assert_eq!(parse_session("0::/system.slice/cron.service\n"), None);
    assert_eq!(parse_session(""), None);
}

#[test]
fn own_process_is_live_with_its_own_start_and_not_with_another() {
    let procs = LinuxProcessInfo;
    let me = procs.own_id().expect("the own stat line is readable");
    assert!(
        procs.is_live_same_user(me),
        "our own process is live for us"
    );
    let later = ProcessId {
        start: me.start + 1,
        ..me
    };
    assert!(
        !procs.is_live_same_user(later),
        "a different start is not the same process"
    );
    let no_such = ProcessId {
        pid: u32::MAX,
        start: me.start,
    };
    assert!(
        !procs.is_live_same_user(no_such),
        "an absent pid is not live"
    );
}

#[test]
fn same_session_never_says_different_for_our_own_process() {
    let procs = LinuxProcessInfo;
    let pid = std::process::id();
    // The container may give no session scope: then the answer is None, which the yield rule
    // counts as another session. It must never say `false` for our own process.
    assert_ne!(procs.same_session(pid), Some(false));
}

#[test]
fn system_clock_and_local_time_give_plausible_values() {
    let clock = SystemClock::new();
    assert!(
        clock.wall().unix_secs() > 1_700_000_000,
        "the wall clock is after 2023"
    );
    assert!(LinuxLocalTime.offset_secs(0).is_some());
}
