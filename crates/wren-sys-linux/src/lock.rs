// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instance lock of one session on Linux (design section 5.2): `wren-<session>.lock` in the
//! `wren` folder under the runtime folder, held with an exclusive non-blocking `flock`. The holder
//! writes its `pid` and `pid_start` into the file. The decision of what a held lock means is in
//! `wren-core` (`instance`); this module only takes the lock and reports what it found.

use std::fs::File;
use std::io;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;

use wren_core::ifaces::{ProcessId, ProcessInfo};
use wren_core::instance::{
    LOCK_MAX_BYTES, LockResult, holder_of, lock_content, parse_lock, session_name_ok,
};

use crate::fsx::{name, open_dir};
use crate::user_files::{open_file, open_or_make_folder};

/// The folder under the runtime folder that holds the locks and the presence file (design 5.2, 6).
const FOLDER: &str = "wren";

/// A taken instance lock. The lock is released when this value is dropped, or when the process ends.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// The lock file's name for `session`, which must already have passed [`session_name_ok`].
fn lock_name(session: &str) -> String {
    format!("wren-{session}.lock")
}

/// Takes this session's lock under `runtime_dir`, for the user `owner`. Returns what the lock
/// found and the lock itself when it is ours. Any failure is `NoLock`: the tray then runs without
/// the lock (design 5.2), and nothing here ends the process.
pub fn take(
    runtime_dir: &Path,
    owner: u32,
    session: Option<&str>,
    me: ProcessId,
    procs: &dyn ProcessInfo,
) -> (LockResult, Option<InstanceLock>) {
    let Some(session) = session.filter(|id| session_name_ok(Some(id))) else {
        return (LockResult::NoLock, None);
    };
    match try_take(runtime_dir, owner, session, me, procs) {
        Ok(answer) => answer,
        Err(_) => (LockResult::NoLock, None),
    }
}

/// The steps of [`take`] that can fail. Every error is the same answer there.
fn try_take(
    runtime_dir: &Path,
    owner: u32,
    session: &str,
    me: ProcessId,
    procs: &dyn ProcessInfo,
) -> io::Result<(LockResult, Option<InstanceLock>)> {
    if !runtime_dir.is_absolute() {
        return Err(io::Error::other("runtime folder not absolute"));
    }
    let runtime = open_dir(runtime_dir)?;
    let meta = runtime.metadata()?;
    // The runtime folder is the user's own and its mode is 0700 (design 4.2), as for the presence file.
    if !(meta.is_dir() && meta.uid() == owner && meta.mode() & 0o7777 == 0o700) {
        return Err(io::Error::other("runtime folder"));
    }
    let folder = open_or_make_folder(&runtime, FOLDER, owner)
        .map_err(|_| io::Error::other("lock folder"))?;
    let file_name = name(&lock_name(session))?;
    let flags = libc::O_RDWR | libc::O_CREAT;
    let file = open_file(&folder, &file_name, flags, 0o600, owner)?;
    // SAFETY: the descriptor is live for the call because `file` is borrowed and owned here.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        // The lock is ours: the content names this process. A failed write leaves the lock held.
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
