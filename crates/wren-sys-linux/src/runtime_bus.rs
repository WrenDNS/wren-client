// SPDX-License-Identifier: AGPL-3.0-or-later
//! The session bus socket in the runtime folder, the fallback for a session with no
//! `DBUS_SESSION_BUS_ADDRESS` (owner decision of 2026-12-01). The folder is opened once, without
//! following a link, and the checks and the use both go through that one handle: the socket `bus`
//! is read with `fstatat` on the handle, and connected to through the handle's `/proc/self/fd`
//! name. So the folder that was checked is the folder that is used.
//!
//! The decision itself is `wren_core::linux_tray::runtime_bus_allowed`; this module only reads the
//! facts the decision needs.

use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use wren_core::linux_tray::{PathFacts, runtime_bus_allowed, runtime_dir_is_absolute};

use crate::fsx::{name, open_dir};

/// The name of the bus socket inside the runtime folder.
const SOCKET_NAME: &str = "bus";

/// A bus socket of the runtime folder that passed every check. The folder stays open, so the
/// socket is connected to through it.
pub struct RuntimeSocket {
    /// The handle of the checked folder. The connection is made through it while it is open.
    pub folder: File,
    /// The path to connect to: the socket `bus` of the checked folder, named through the handle.
    pub path: PathBuf,
}

/// Finds the session bus socket in the runtime folder `runtime_dir` for the user `own_uid`. `None`
/// when the folder is not an absolute path that opens without a link, or when a check fails or the
/// socket is not there. A `None` gives the same result as a missing bus.
pub fn find(runtime_dir: &OsStr, own_uid: u32) -> Option<RuntimeSocket> {
    let bytes = runtime_dir.as_bytes();
    if !runtime_dir_is_absolute(bytes) {
        return None;
    }
    // `open_dir` follows no link as the last component, so a link to the folder is refused here.
    let folder = open_dir(Path::new(runtime_dir)).ok()?;
    let folder_facts = folder_facts(&folder);
    let socket_facts = socket_facts(&folder);
    if !runtime_bus_allowed(bytes, folder_facts, socket_facts, own_uid) {
        return None;
    }
    let path = PathBuf::from(format!(
        "/proc/self/fd/{}/{SOCKET_NAME}",
        folder.as_raw_fd()
    ));
    Some(RuntimeSocket { folder, path })
}

/// What the file system says of the open folder: read on the handle, so it is the folder checked.
fn folder_facts(folder: &File) -> Option<PathFacts> {
    let meta = folder.metadata().ok()?;
    Some(PathFacts::new(meta.mode(), meta.uid()))
}

/// What the file system says of the entry `bus` in the open folder, read without following a link.
fn socket_facts(folder: &File) -> Option<PathFacts> {
    let entry = name(SOCKET_NAME).ok()?;
    // SAFETY: a `stat` is plain data. The call below fills it in on success, and it is read only
    // after a success.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: the descriptor of `folder` is live for the call because `folder` is borrowed; `entry`
    // is a NUL-terminated string that lives for the call; `stat` is a buffer of the right type.
    let rc = unsafe {
        libc::fstatat(
            folder.as_raw_fd(),
            entry.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return None;
    }
    Some(PathFacts::new(stat.st_mode, stat.st_uid))
}
