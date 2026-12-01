// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user's own folders and files for the lock and the log on macOS (design sections 4.2, 5.2 and
//! 10.5), each opened relative to its parent's handle and checked on that handle: no link is followed
//! as the last component, a folder is a directory owned by the given user, a private folder has no
//! group or other bits, and no access list lets anyone but the user and root write (V51). A file is a
//! regular file owned by the user with one link and the same access-list rule.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;

use crate::acl;
use crate::fsx::{mkdir_at, name, open_at};

/// Why a folder of the user cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderError {
    /// No folder of that name.
    Missing,
    /// A link, a file in its place, or a folder that fails a check.
    Refused,
}

/// Opens the folder `child` inside `parent`, following no link, and checks that it is a directory
/// owned by `owner` with an access list that lets no one else write. `private` also requires no
/// group or other permission bits.
fn open_checked(
    parent: &File,
    child: &str,
    owner: u32,
    private: bool,
) -> Result<File, FolderError> {
    let child_name = name(child).map_err(|_| FolderError::Refused)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    let folder = match open_at(parent, &child_name, flags, 0) {
        Ok(folder) => folder,
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => return Err(FolderError::Missing),
        Err(_) => return Err(FolderError::Refused),
    };
    let meta = folder.metadata().map_err(|_| FolderError::Refused)?;
    let bits_ok = !private || meta.mode() & 0o077 == 0;
    if meta.is_dir() && meta.uid() == owner && bits_ok && acl::only_uid_writes(&folder, owner) {
        Ok(folder)
    } else {
        Err(FolderError::Refused)
    }
}

/// Opens the folder `child` of `parent` checked as a user's folder (owner and access list), the way
/// `Library` and `Application Support` are checked. A missing folder is `Missing`.
pub fn open_user_dir(parent: &File, child: &str, owner: u32) -> Result<File, FolderError> {
    open_checked(parent, child, owner, false)
}

/// Opens the folder `child` of `parent` as a private folder of the user: checked as
/// [`open_user_dir`], and with no group or other bits.
pub fn open_private_dir(parent: &File, child: &str, owner: u32) -> Result<File, FolderError> {
    open_checked(parent, child, owner, true)
}

/// Opens the private folder `child` of `parent`, making it with mode 0700 when it is missing.
pub fn open_or_make_private_dir(
    parent: &File,
    child: &str,
    owner: u32,
) -> Result<File, FolderError> {
    match open_private_dir(parent, child, owner) {
        Err(FolderError::Missing) => {}
        other => return other,
    }
    let child_name: CString = name(child).map_err(|_| FolderError::Refused)?;
    // Another process may make it first; the open below then finds it.
    let _ = mkdir_at(parent, &child_name, 0o700);
    open_private_dir(parent, child, owner)
}

/// How many more times an open that makes a file is tried when the system answers "not found".
const CREATE_RETRIES: u32 = 10;

/// Opens the regular file `file_name` inside `folder` with `flags` and `mode`, following no link,
/// then checks it on the handle: a regular file owned by `owner` with one link and an access list
/// that lets no one else write. A file that fails the check is an error and is not read or written.
pub fn open_file(
    folder: &File,
    file_name: &CString,
    flags: libc::c_int,
    mode: libc::mode_t,
    owner: u32,
) -> io::Result<File> {
    // `O_NONBLOCK` so that a pipe in place of the file fails to open at once and never holds the
    // tray; it changes nothing for a regular file.
    let open_flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let mut tries = 0_u32;
    let file = loop {
        match open_at(folder, file_name, open_flags, mode) {
            Ok(file) => break file,
            // Two processes that make the same file at the same moment can make the system answer
            // "not found" to one of them although the folder is there. The open is tried again.
            Err(err)
                if err.raw_os_error() == Some(libc::ENOENT)
                    && flags & libc::O_CREAT != 0
                    && tries < CREATE_RETRIES =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(err) => return Err(err),
        }
    };
    let meta = file.metadata()?;
    if meta.is_file()
        && meta.nlink() == 1
        && meta.uid() == owner
        && acl::only_uid_writes(&file, owner)
    {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a regular file of the user with one link",
        ))
    }
}
