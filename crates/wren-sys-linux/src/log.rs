// SPDX-License-Identifier: AGPL-3.0-or-later
//! The log file on Linux (design sections 6 and 10.5): `wren.log` in the `wren` folder under the
//! user's state folder. Opened through the folder's handle with no link followed, a regular file of
//! the user with one link, in a folder of the user with no group or other bits. Rotation is a rename
//! inside that handle, to the one older copy. No log is written as uid 0 (`wren_core::log::may_log`).

use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use wren_core::clock::UtcTime;
use wren_core::log::{Event, LOG_NAME, OLD_COPY_NAME, line, may_log, rotate_before};

use crate::fsx::{name, open_dir, rename_in};
use crate::system::effective_uid;
use crate::user_files::{open_file, open_or_make_folder};

/// The folder under the state folder (design section 6).
const FOLDER: &str = "wren";

/// The log of this user, open for appending. Each write is one line (design 10.5).
#[derive(Debug)]
pub struct LinuxLog {
    folder: File,
    file: File,
    owner: u32,
}

impl LinuxLog {
    /// Opens the log of `owner` under `state_dir`, which must already exist. Used by the system and
    /// by the tests. The caller decides whether a log may be written at all.
    pub fn open(state_dir: &Path, owner: u32) -> io::Result<Self> {
        let base = open_dir(state_dir)?;
        let folder = open_or_make_folder(&base, FOLDER, owner)
            .map_err(|_| io::Error::other("log folder"))?;
        let file = open_log_file(&folder, owner)?;
        Ok(Self {
            folder,
            file,
            owner,
        })
    }

    /// The log of this process's user at the system's place, or `None` when no log may be written:
    /// as uid 0, or when no state folder can be found.
    pub fn system() -> Option<Self> {
        let euid = effective_uid();
        if !may_log(euid, false) {
            return None;
        }
        let dir = state_dir(std::env::var_os("XDG_STATE_HOME").as_deref(), euid)?;
        Self::open(&dir, euid).ok()
    }

    /// Appends one line for `event` at `time`. A failed write is an error the caller may ignore:
    /// the tray never ends for want of a log (design 10.5).
    pub fn write(&mut self, time: UtcTime, event: Event) -> io::Result<()> {
        let text = line(time, event).ok_or_else(|| io::Error::other("log line"))?;
        let len = self.file.metadata()?.len();
        if rotate_before(len, text.len() as u64) {
            self.rotate()?;
        }
        (&self.file).write_all(text.as_bytes())
    }

    /// Renames the log to the one older copy inside the folder's handle, then starts a new log.
    fn rotate(&mut self) -> io::Result<()> {
        let from = name(LOG_NAME)?;
        let to = name(OLD_COPY_NAME)?;
        rename_in(&self.folder, &from, &to)?;
        self.file = open_log_file(&self.folder, self.owner)?;
        Ok(())
    }
}

/// Opens or makes the log file for appending, with mode 0600, and checks it (design 10.5).
fn open_log_file(folder: &File, owner: u32) -> io::Result<File> {
    let file_name = name(LOG_NAME)?;
    let flags = libc::O_WRONLY | libc::O_APPEND | libc::O_CREAT;
    let file = open_file(folder, &file_name, flags, 0o600, owner)?;
    if file.metadata()?.nlink() != 1 {
        return Err(io::Error::other("log link count"));
    }
    Ok(file)
}

/// The state folder of the user's log (design section 6): `$XDG_STATE_HOME/wren` when the variable
/// is an absolute path to a directory owned by the user, else `.local/state/wren` under the home
/// folder from the user database. `None` when neither can be found.
pub fn state_dir(xdg: Option<&OsStr>, euid: u32) -> Option<PathBuf> {
    state_dir_in(xdg, euid, || home_of(euid))
}

/// [`state_dir`] with the home folder given by `home`, which is asked only when the variable is not
/// used. A home folder that is not an absolute path gives `None`: a relative path would be taken from
/// the current folder of the process.
pub fn state_dir_in(
    xdg: Option<&OsStr>,
    euid: u32,
    home: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = xdg.map(Path::new).filter(|dir| dir.is_absolute()) {
        let owned = open_dir(dir)
            .and_then(|folder| folder.metadata())
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == euid);
        if owned {
            return Some(dir.to_path_buf());
        }
    }
    home()
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".local").join("state"))
}

/// The home folder of a user from the user database (`getpwuid_r`). `None` when it is not there.
fn home_of(uid: u32) -> Option<PathBuf> {
    let mut passwd = MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 16_384];
    let mut found: *mut libc::passwd = null_mut();
    // SAFETY: `passwd` and `buf` are valid for writes of their full length, and the call writes
    // `found` only with a pointer into `passwd` or `buf`, which both outlive the reads below.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            passwd.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        )
    };
    if rc != 0 || found.is_null() {
        return None;
    }
    // SAFETY: `found` is non-null and points at the `passwd` written above, so reading its field is
    // valid while `passwd` is alive.
    let pw_dir = unsafe { (*found).pw_dir };
    if pw_dir.is_null() {
        return None;
    }
    // SAFETY: `pw_dir` is non-null and is a NUL-terminated string inside `buf`, which lives until
    // this function returns; it is copied out before then.
    let dir = unsafe { CStr::from_ptr(pw_dir) };
    Some(PathBuf::from(OsString::from_vec(dir.to_bytes().to_vec())))
}
