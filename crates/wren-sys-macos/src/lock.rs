// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instance lock on macOS (design section 5.2): `wren.lock` in the `Wren` folder under
//! `~/Library/Application Support`, held with an exclusive non-blocking `flock`, made 0600 and not
//! followed. The lead reads macOS as allowing one graphical session per user at a time (V43), so the
//! lock is per user. The holder writes its `pid` and `pid_start`; `wren_core::instance` decides what a
//! held lock means.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;

use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_core::instance::{LOCK_MAX_BYTES, LockResult, holder_of, lock_content, parse_lock};

use crate::fsx::{name, open_dir};
use crate::user_files::{open_file, open_or_make_private_dir, open_user_dir};

/// The lock file's name in the `Wren` folder (design section 6).
const LOCK_NAME: &str = "wren.lock";
/// The library folder under the home folder (design section 6).
const LIBRARY: &str = "Library";
/// The support folder under the library (design section 6).
const SUPPORT: &str = "Application Support";
/// The program's folder under the support folder (design section 6).
const FOLDER: &str = "Wren";

/// A taken instance lock. It is released when this value is dropped, or when the process ends.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// Takes the instance lock under the home folder `home`, for the user `owner`. Returns what the lock
/// found, and the lock itself when it is ours. Any failure is `NoLock`, and the tray runs.
pub fn take(
    home: &Path,
    owner: u32,
    me: ProcessId,
    procs: &dyn ProcessInfo,
) -> (LockResult, Option<InstanceLock>) {
    match try_take(home, owner, me, procs) {
        Ok(answer) => answer,
        Err(_) => (LockResult::NoLock, None),
    }
}

/// The steps of [`take`] that can fail. Every error is the same answer there.
fn try_take(
    home: &Path,
    owner: u32,
    me: ProcessId,
    procs: &dyn ProcessInfo,
) -> io::Result<(LockResult, Option<InstanceLock>)> {
    let home_dir = open_dir(home)?;
    let library =
        open_user_dir(&home_dir, LIBRARY, owner).map_err(|_| io::Error::other("library"))?;
    let support =
        open_user_dir(&library, SUPPORT, owner).map_err(|_| io::Error::other("support"))?;
    let folder = open_or_make_private_dir(&support, FOLDER, owner)
        .map_err(|_| io::Error::other("lock folder"))?;
    let file_name = name(LOCK_NAME)?;
    let flags = libc::O_RDWR | libc::O_CREAT;
    let file = open_file(&folder, &file_name, flags, 0o600, owner)?;
    // SAFETY: the descriptor is live for the call because `file` is owned here.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        file.set_len(0)?;
        let _ = (&file).write_all(&lock_content(me));
        return Ok((LockResult::Taken, Some(InstanceLock { _file: file })));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
        return Err(err);
    }
    let content = read_holder(&file);
    let holder = holder_of(content.as_deref(), procs, me.pid);
    Ok((LockResult::Held(holder), None))
}

/// How many times, and how long between them, a start waits for a holder that has the lock and has not
/// yet written its identity. The holder writes within microseconds of taking the lock, so a start at
/// the same moment must not take the empty file for an unreadable holder and run a second tray.
const READ_TRIES: u32 = 40;
const READ_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

/// The holder's content, read again while it does not parse (at most `READ_TRIES` times). The last
/// content read is given whatever it is, and an unreadable holder is then decided by `holder_of`.
fn read_holder(file: &File) -> Option<Vec<u8>> {
    let mut content = read_head(file, LOCK_MAX_BYTES + 1);
    for _ in 1..READ_TRIES {
        if content.as_deref().and_then(parse_lock).is_some() {
            break;
        }
        std::thread::sleep(READ_PAUSE);
        content = read_head(file, LOCK_MAX_BYTES + 1);
    }
    content
}

/// The first `max` bytes of a file, read through its own handle from offset 0. `None` on error.
fn read_head(file: &File, max: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; max];
    let mut got = 0usize;
    while got < max {
        let n = file.read_at(buf.get_mut(got..)?, got as u64).ok()?;
        if n == 0 {
            break;
        }
        got += n;
    }
    buf.truncate(got);
    Some(buf)
}
