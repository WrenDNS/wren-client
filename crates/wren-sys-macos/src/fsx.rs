// SPDX-License-Identifier: AGPL-3.0-or-later
//! The few system calls std does not give: opens that follow no link, and names relative to a
//! folder handle (design section 4.1 step 4 and section 4.2). Each `unsafe` block is one call.
//!
//! Every open here has `O_CLOEXEC` and `O_NOCTTY`. A name that the tray opens may be a terminal
//! device where a file should be, and a process that leads a session and has no terminal would
//! take that device as its controlling terminal by opening it. `O_NOCTTY` rules that out.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Turns a path or a name into a C string. A name with a NUL byte is an error, not a panic.
fn cstr(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in a name"))
}

/// Takes ownership of a descriptor that a call just returned, or reports the call's error.
fn own(fd: libc::c_int) -> io::Result<File> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a descriptor that the successful open call above just returned. Nothing else
    // holds it, so the new owner is the only one that closes it.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// Opens `path` as a directory. The last component is never followed: a link there fails with
/// `ELOOP` or `ENOTDIR`. Earlier components are followed, as the system does for every path.
pub fn open_dir(path: &Path) -> io::Result<File> {
    let name = cstr(path.as_os_str().as_bytes())?;
    let flags =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY;
    // SAFETY: `name` is a NUL-terminated string that lives for the whole call.
    own(unsafe { libc::open(name.as_ptr(), flags) })
}

/// Opens `name` inside the folder `dir`, with `flags` added to `O_CLOEXEC` and `O_NOCTTY`. A link
/// as the last component fails when `flags` has `O_NOFOLLOW`.
pub fn open_at(
    dir: &File,
    name: &CString,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> io::Result<File> {
    // The mode is a variadic argument of `openat`, so it is passed at the width C promotes it to.
    let mode = libc::c_uint::from(mode);
    // SAFETY: the descriptor of `dir` is live for the call because `dir` is borrowed, and `name`
    // is a NUL-terminated string that lives for the whole call.
    own(unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOCTTY,
            mode,
        )
    })
}

/// Makes a folder `name` inside `dir` with the given mode.
pub fn mkdir_at(dir: &File, name: &CString, mode: libc::mode_t) -> io::Result<()> {
    // SAFETY: the descriptor of `dir` is live for the call, and `name` is NUL-terminated.
    let rc = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), mode) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Renames `from` in `dir` to `to` in `dir`, replacing a file of that name. A link of that name is
/// replaced itself, never followed.
pub fn rename_in(dir: &File, from: &CString, to: &CString) -> io::Result<()> {
    let fd = dir.as_raw_fd();
    // SAFETY: both names are NUL-terminated and live for the call; the descriptor is live because
    // `dir` is borrowed.
    let rc = unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Removes the name `name` from `dir`. A link is removed itself, never followed.
pub fn unlink_in(dir: &File, name: &CString) -> io::Result<()> {
    // SAFETY: the descriptor is live for the call and `name` is NUL-terminated.
    let rc = unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A C string for a fixed or generated name of this crate.
pub fn name(text: &str) -> io::Result<CString> {
    cstr(text.as_bytes())
}
