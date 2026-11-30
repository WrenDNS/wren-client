// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the process facts on macOS (design sections 4.2, 4.3, 5.2 and 11.2): the start
//! value of `proc_pidinfo`, the liveness of a process, and the session of a process. The start value
//! is checked against the elapsed time that `ps` reports, which is a separate source.

#![cfg(target_os = "macos")]

mod common;

use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::Scratch;
use wren_core::clock::Clock;
use wren_core::ifaces::{LocalTime, ProcessId, ProcessInfo};
use wren_sys_macos::{MacosLocalTime, MacosProcessInfo, SystemClock};

/// Copies `sleep` to a file whose name holds a space, brackets and a closing parenthesis, and starts
/// it with `30` seconds to run. The system takes the process name from the file name.
fn odd_named_child(scratch: &Scratch) -> Child {
    let sleep = "/bin/sleep";
    let path = scratch.join("wren test [a] (b) c) d");
    std::fs::copy(sleep, &path).expect("copy sleep");
    // A file just written can be "text file busy" while another test forks; try again.
    for _ in 0..100 {
        match Command::new(&path).arg("30").spawn() {
            Ok(child) => return child,
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    panic!("the child did not start");
}

/// The seconds that `ps` reports as the elapsed time of `pid`, in its `[[dd-]hh:]mm:ss` form.
fn elapsed_by_ps(pid: u32) -> u64 {
    let out = Command::new("/bin/ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().expect("days"), clock),
        None => (0, text.as_str()),
    };
    let mut total = days * 86_400;
    for part in clock.split(':') {
        total = total * 60 + part.parse::<u64>().expect("a number of ps");
    }
    total
}

/// The state letter of `pid` as `ps` reports it, for the zombie test.
fn state_by_ps(pid: u32) -> String {
    let out = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The wall-clock seconds now.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

#[test]
fn own_process_is_live_with_its_own_start_and_not_with_another() {
    let procs = MacosProcessInfo;
    let me = procs.own_id().expect("the own process facts are readable");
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
    let zero = ProcessId {
        pid: 0,
        start: me.start,
    };
    assert!(
        !procs.is_live_same_user(zero),
        "pid 0 is not a process of ours"
    );
}

#[test]
fn a_live_process_of_another_user_with_its_true_start_is_not_live_for_us() {
    let procs = MacosProcessInfo;
    // A normal user asks about launchd, which root owns. Root asks about a child that runs as
    // uid 1000, a number that need not name an account.
    let mut child = None;
    let pid = if common::is_root() {
        let mut command = Command::new("/bin/sleep");
        command.arg("30").uid(common::USER_UID);
        let started = command.spawn().expect("the child of another user starts");
        let pid = started.id();
        child = Some(started);
        pid
    } else {
        1
    };
    let start = procs.start_of_process(pid);
    let live = start.map(|start| procs.is_live_same_user(ProcessId { pid, start }));
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
    // The start of a process of another user may be unreadable for a normal user; if it is read,
    // the process is still not ours.
    if let Some(live) = live {
        assert!(!live, "a process of another user is not live for us");
    } else {
        assert!(!common::is_root(), "root reads the start of its child");
    }
}

#[test]
fn the_start_value_of_our_own_process_agrees_with_the_elapsed_time_ps_reports() {
    let me = MacosProcessInfo.own_id().expect("own facts");
    let started_secs = me.start / 1_000_000;
    let since_start = now_secs().saturating_sub(started_secs);
    let by_ps = elapsed_by_ps(me.pid);
    assert!(
        since_start.abs_diff(by_ps) <= 5,
        "start gives {since_start} s, ps gives {by_ps} s"
    );
}

#[test]
fn an_odd_named_child_is_live_with_its_start_and_the_start_agrees_with_ps() {
    let scratch = Scratch::new("odd-name");
    let mut child = odd_named_child(&scratch);
    let pid = child.id();
    let procs = MacosProcessInfo;
    let start = procs
        .start_of_process(pid)
        .expect("the child's start is readable");
    let live = procs.is_live_same_user(ProcessId { pid, start });
    let not_later = procs.is_live_same_user(ProcessId {
        pid,
        start: start + 1,
    });
    let since_start = now_secs().saturating_sub(start / 1_000_000);
    let by_ps = elapsed_by_ps(pid);
    let _ = child.kill();
    let _ = child.wait();
    assert!(live, "a child with an odd name is a live process of ours");
    assert!(!not_later, "the same child with another start is not live");
    assert!(
        since_start.abs_diff(by_ps) <= 5,
        "start gives {since_start} s, ps gives {by_ps} s"
    );
}

#[test]
fn a_zombie_is_not_live() {
    let scratch = Scratch::new("zombie");
    let mut child = odd_named_child(&scratch);
    let pid = child.id();
    let start = MacosProcessInfo
        .start_of_process(pid)
        .expect("the child's start is readable");
    let id = ProcessId { pid, start };
    // `kill` sends SIGKILL; the process stays a zombie until it is waited for.
    child.kill().expect("kill");
    let mut zombie = false;
    for _ in 0..200 {
        if state_by_ps(pid).contains('Z') {
            zombie = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let live = MacosProcessInfo.is_live_same_user(id);
    let _ = child.wait();
    assert!(zombie, "the child became a zombie");
    assert!(!live, "a zombie is not live");
}

#[test]
fn a_child_in_our_session_is_in_the_same_session_and_one_in_a_new_session_is_not() {
    let scratch = Scratch::new("session");
    let mut same = odd_named_child(&scratch);
    let same_pid = same.id();
    let procs = MacosProcessInfo;
    let same_answer = procs.same_session(same_pid);

    // A child in a session of its own: `setsid` between the fork and the exec.
    let sleep = scratch.join("sleep-in-a-new-session");
    std::fs::copy("/bin/sleep", &sleep).expect("copy sleep");
    let mut command = Command::new(&sleep);
    command.arg("30");
    // SAFETY: the closure makes one system call, `setsid`, which is safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut other = command.spawn().expect("the child in a new session starts");
    let other_answer = procs.same_session(other.id());
    let _ = other.kill();
    let _ = other.wait();
    let _ = same.kill();
    let _ = same.wait();

    assert_eq!(
        same_answer,
        Some(true),
        "a child of ours shares our session"
    );
    assert_eq!(
        other_answer,
        Some(false),
        "a child in a new session does not"
    );
}

#[test]
fn the_session_of_our_own_process_is_never_said_to_differ() {
    let procs = MacosProcessInfo;
    let pid = std::process::id();
    assert_eq!(procs.same_session(pid), Some(true));
    assert_eq!(
        procs.same_session(u32::MAX),
        None,
        "an absent pid has no session"
    );
}

#[test]
fn system_clock_and_local_time_give_plausible_values() {
    let clock = SystemClock::new();
    assert!(
        clock.wall().unix_secs() > 1_700_000_000,
        "the wall clock is after 2023"
    );
    assert!(MacosLocalTime.offset_secs(0).is_some());
}
