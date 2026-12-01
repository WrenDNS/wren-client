// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user's own folders and files for the lock and the log (design sections 4.2, 5.2 and 10.5),
//! each opened relative to its folder's handle and checked on that handle. No link is followed as
//! the last component, a folder must be a plain directory owned by the given user with no group or
//! other bits, and a file must be a regular file owned by that user with one link.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;

use crate::fsx::{mkdir_at, name, open_at};

/// Why a folder of the user cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderError {
    /// No folder of that name.
    Missing,
    /// A link, a file in its place, or a folder that is not the owner's or has group or other bits.
    Refused,
}

/// Opens the folder `name` inside `parent`, following no link, and checks it: a plain directory,
/// owned by `owner`, with no group or other permission bits.
pub fn open_folder(parent: &File, name_text: &str, owner: u32) -> Result<File, FolderError> {
    let folder_name = name(name_text).map_err(|_| FolderError::Refused)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    let folder = match open_at(parent, &folder_name, flags, 0) {
        Ok(folder) => folder,
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => return Err(FolderError::Missing),
        Err(_) => return Err(FolderError::Refused),
    };
    let meta = folder.metadata().map_err(|_| FolderError::Refused)?;
    if meta.is_dir() && meta.uid() == owner && meta.mode() & 0o077 == 0 {
        Ok(folder)
    } else {
        Err(FolderError::Refused)
    }
}

/// Opens the folder `name` inside `parent`, making it with mode 0700 when it is missing, then checks
/// it as [`open_folder`] does.
pub fn open_or_make_folder(
    parent: &File,
    name_text: &str,
    owner: u32,
) -> Result<File, FolderError> {
    match open_folder(parent, name_text, owner) {
        Err(FolderError::Missing) => {}
        other => return other,
    }
    let folder_name = name(name_text).map_err(|_| FolderError::Refused)?;
    // Another process may make it first; the open below then finds it.
    let _ = mkdir_at(parent, &folder_name, 0o700);
    open_folder(parent, name_text, owner)
}

/// Opens the regular file `file_name` inside `folder`, with `flags` and `mode` (created only when
/// `flags` has `O_CREAT`), following no link, then checks it on the handle: a regular file owned by
/// `owner` with one link. A file that fails the check is an error, and is not read or written.
pub fn open_file(
    folder: &File,
    file_name: &CString,
    flags: libc::c_int,
    mode: libc::mode_t,
    owner: u32,
) -> io::Result<File> {
    // `O_NONBLOCK` so that a pipe in place of the file fails to open at once and never holds the
    // tray; it changes nothing for a regular file.
    let file = open_at(
        folder,
        file_name,
        flags | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        mode,
    )?;
    let meta = file.metadata()?;
    if meta.is_file() && meta.nlink() == 1 && meta.uid() == owner {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a regular file of the user with one link",
        ))
    }
}
