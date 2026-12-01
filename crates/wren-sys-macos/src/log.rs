// SPDX-License-Identifier: AGPL-3.0-or-later
//! The log file on macOS (design sections 6 and 10.5): `~/Library/Logs/Wren/wren.log`, opened through
//! the handle of each folder on the way with no link followed, a regular file of the user with one
//! link and no access list for anyone else. Rotation is a rename inside the `Wren` folder's handle, to
//! the one older copy. No log is written as uid 0 (`wren_core::log::may_log`).

use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use wren_core::clock::UtcTime;
use wren_core::log::{Event, LOG_NAME, OLD_COPY_NAME, line, may_log, rotate_before};

use crate::fsx::{name, open_dir, rename_in};
use crate::system::{effective_uid, home_dir};
use crate::user_files::{open_file, open_or_make_private_dir, open_user_dir};

/// The library folder under the home folder (design section 6).
const LIBRARY: &str = "Library";
/// The folder of the user's logs under the library (design section 6).
const LOGS: &str = "Logs";
/// The program's folder under the logs folder (design section 6).
const FOLDER: &str = "Wren";

/// The log of this user, open for appending.
#[derive(Debug)]
pub struct MacosLog {
    folder: File,
    file: File,
    owner: u32,
}

impl MacosLog {
    /// Opens the log of `owner` under the home folder `home`. Used by the system and by the tests.
    pub fn open(home: &Path, owner: u32) -> io::Result<Self> {
        let home_dir = open_dir(home)?;
        let library =
            open_user_dir(&home_dir, LIBRARY, owner).map_err(|_| io::Error::other("library"))?;
        let logs = open_user_dir(&library, LOGS, owner).map_err(|_| io::Error::other("logs"))?;
        let folder = open_or_make_private_dir(&logs, FOLDER, owner)
            .map_err(|_| io::Error::other("log folder"))?;
        let file = open_log_file(&folder, owner)?;
        Ok(Self {
            folder,
            file,
            owner,
        })
    }

    /// The log of this process's user at the system's place, or `None` when no log may be written:
    /// as uid 0, or with no home folder.
    pub fn system() -> Option<Self> {
        let euid = effective_uid();
        if !may_log(euid, false) {
            return None;
        }
        let home = home_dir()?;
        Self::open(&home, euid).ok()
    }

    /// Appends one line for `event` at `time`. A failed write is an error the caller may ignore.
    pub fn write(&mut self, time: UtcTime, event: Event) -> io::Result<()> {
        let text = line(time, event).ok_or_else(|| io::Error::other("log line"))?;
        let len = self.file.metadata()?.len();
        if rotate_before(len, text.len() as u64) {
            self.rotate()?;
        }
        self.file.write_all(text.as_bytes())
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

/// Opens or makes the log file for appending, mode 0600, and checks it.
fn open_log_file(folder: &File, owner: u32) -> io::Result<File> {
    let file_name = name(LOG_NAME)?;
    let flags = libc::O_WRONLY | libc::O_APPEND | libc::O_CREAT;
    let file = open_file(folder, &file_name, flags, 0o600, owner)?;
    if file.metadata()?.nlink() != 1 {
        return Err(io::Error::other("log link count"));
    }
    Ok(file)
}
