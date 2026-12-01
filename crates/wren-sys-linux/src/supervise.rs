// SPDX-License-Identifier: AGPL-3.0-or-later
//! The watcher of Linux (design section 5.1): `wren` with no argument starts `wren --tray` as its
//! child and waits. The restart rule is `wren_core::watch`. The watcher reads no file, holds no lock
//! and shows nothing. On a stop signal it stops its child with `SIGTERM` and ends with code 0.

use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use wren_core::watch::{Backoff, Next};

/// How often the watcher looks at its child and at the stop flag.
const POLL: Duration = Duration::from_millis(100);

/// Runs the watcher: starts `exe --tray`, restarts it by the rule, and returns the exit code of the
/// watcher (0 for a clean end, design 5.1).
pub fn supervise(exe: &Path, stop: &AtomicBool) -> u8 {
    let mut backoff = Backoff::new();
    loop {
        if stop.load(Ordering::SeqCst) {
            return 0;
        }
        let started = Instant::now();
        let ended = run_child(exe, stop);
        let (code, ran_for) = match ended {
            ChildEnd::Stopped => return 0,
            ChildEnd::Exited(status) => (status.and_then(|s| s.code()), started.elapsed()),
        };
        match backoff.after_exit(code, ran_for) {
            Next::Finish => return 0,
            Next::Restart(wait) => {
                if sleep_unless_stopped(wait, stop) {
                    return 0;
                }
            }
        }
    }
}

/// How one run of the child ended: by the watcher's stop, or by its own exit (`None` when the
/// status is not known).
enum ChildEnd {
    Stopped,
    Exited(Option<ExitStatus>),
}

/// Starts the child and waits for it. A stop while it runs is passed to it as `SIGTERM`.
fn run_child(exe: &Path, stop: &AtomicBool) -> ChildEnd {
    let spawned = Command::new(exe).arg("--tray").stdin(Stdio::null()).spawn();
    let Ok(mut child) = spawned else {
        return ChildEnd::Exited(None);
    };
    loop {
        if stop.load(Ordering::SeqCst) {
            if let Ok(pid) = i32::try_from(child.id()) {
                send_term(pid);
            }
            let _ = child.wait();
            return ChildEnd::Stopped;
        }
        match child.try_wait() {
            Ok(Some(status)) => return ChildEnd::Exited(Some(status)),
            Ok(None) => thread::sleep(POLL),
            Err(_) => return ChildEnd::Exited(None),
        }
    }
}

/// Sleeps for `wait`, looking at the stop flag. `true` when a stop came first.
fn sleep_unless_stopped(wait: Duration, stop: &AtomicBool) -> bool {
    let until = Instant::now() + wait;
    loop {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        let now = Instant::now();
        if now >= until {
            return false;
        }
        thread::sleep(POLL.min(until.saturating_duration_since(now)));
    }
}

/// Sends `SIGTERM` to a process of this user. A failed send is ignored: the child then ends by
/// itself, or the watcher waits for it.
fn send_term(pid: i32) {
    // SAFETY: `kill` takes a process id and a signal number and reads no memory of ours.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}
