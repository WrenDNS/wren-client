// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform tests of the process facts on Windows (design sections 3.4, 4.3 and 11.2): the start value
//! and the owner of a live process of this user, the session, a process that has ended, and a process of
//! another user. Each child process is a command that waits on its input, which the test ends.

#![cfg(target_os = "windows")]

use std::process::{Child, Command, Stdio};

use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_sys_windows::WindowsProcessInfo;

/// A child process that waits until its input is closed or it is killed. Killed when dropped.
struct Holder {
    child: Child,
}

impl Holder {
    fn start() -> Self {
        let child = Command::new("cmd")
            .args(["/C", "set /p WREN_TEST_HOLD="])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("cmd runs");
        Self { child }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.end();
    }
}

#[test]
fn a_live_child_of_this_user_is_live_with_its_start_value() {
    let info = WindowsProcessInfo;
    let holder = Holder::start();
    let start = info
        .start_of_process(holder.pid())
        .expect("the child has a start value");
    assert!(info.is_live_same_user(ProcessId {
        pid: holder.pid(),
        start,
    }));
}

#[test]
fn a_start_value_that_is_not_the_process_s_is_not_the_same_process() {
    let info = WindowsProcessInfo;
    let holder = Holder::start();
    let start = info
        .start_of_process(holder.pid())
        .expect("the child has a start value");
    assert!(!info.is_live_same_user(ProcessId {
        pid: holder.pid(),
        start: start.wrapping_add(1),
    }));
}

#[test]
fn a_child_that_has_ended_is_not_live() {
    let info = WindowsProcessInfo;
    let mut holder = Holder::start();
    let pid = holder.pid();
    let start = info
        .start_of_process(pid)
        .expect("the child has a start value");
    holder.end();
    assert!(!info.is_live_same_user(ProcessId { pid, start }));
}

#[test]
fn a_child_is_in_the_session_of_this_process() {
    let holder = Holder::start();
    assert_eq!(WindowsProcessInfo.same_session(holder.pid()), Some(true));
}

#[test]
fn an_id_that_names_no_process_is_not_live_and_has_no_session() {
    let info = WindowsProcessInfo;
    let nothing = u32::MAX - 3;
    assert!(!info.is_live_same_user(ProcessId {
        pid: nothing,
        start: 1
    }));
    assert_eq!(info.same_session(nothing), None);
    assert_eq!(info.start_of_process(nothing), None);
}

#[test]
fn the_system_process_is_not_a_process_of_this_user() {
    let info = WindowsProcessInfo;
    // Process 4 is the system's own. Its owner is SYSTEM, so it is never this user's process, whatever
    // the start value is.
    let start = info.start_of_process(4).unwrap_or(0);
    assert!(!info.is_live_same_user(ProcessId { pid: 4, start }));
}

#[test]
fn this_process_has_its_own_start_value_as_the_system_reports_it() {
    let info = WindowsProcessInfo;
    let me = info.own_id().expect("this process has facts");
    assert_eq!(info.start_of_process(me.pid), Some(me.start));
    assert!(info.is_live_same_user(me));
}
