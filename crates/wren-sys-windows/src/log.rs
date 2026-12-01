// SPDX-License-Identifier: AGPL-3.0-or-later
//! The log file on Windows (design sections 6 and 10.5): `wren.log` in the `Wren` folder under the
//! local application data folder, the same folder as the presence file. It is opened through the
//! folder's handle with no link followed: the folder is a plain folder owned by the user, and the
//! file is a plain file owned by the user with one link. Rotation is a rename inside that handle, to
//! the one older copy. An elevated process writes no log (`is_elevated`).

use std::fs::File;
use std::io::{self, Write};

use windows_sys::Wdk::Storage::FileSystem::FILE_OPEN_IF;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_READ_ATTRIBUTES, READ_CONTROL, SYNCHRONIZE,
};
use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
use wren_core::clock::UtcTime;
use wren_core::log::{Event, LOG_NAME, OLD_COPY_NAME, line, rotate_before};

use crate::fsx::{
    Answer, FOLDER_ACCESS, answer_of, create_folder_in, info_of, is_plain_dir, is_plain_file,
    open_file_in, open_folder_in, open_folder_path, rename_into,
};
use crate::paths::PRESENCE_FOLDER;
use crate::security::{current_user_sid, is_elevated, owner_of};
use crate::system::known_folder;

/// The rights the log file is opened with: append, read its attributes and its owner (the owner test),
/// delete for the rotation's rename, and wait on it.
const LOG_ACCESS: u32 =
    FILE_APPEND_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | DELETE | SYNCHRONIZE;

/// The log of this user, open for appending. Each write is one line (design 10.5).
#[derive(Debug)]
pub struct WindowsLog {
    folder: File,
    file: File,
    me: Vec<u8>,
}

impl WindowsLog {
    /// The log of this process's user at the system's place, or `None` when no log may be written:
    /// the process is elevated, or the local application data folder cannot be found.
    pub fn system() -> Option<Self> {
        if is_elevated() {
            return None;
        }
        let local = known_folder(&FOLDERID_LocalAppData)?;
        let local = open_folder_path(&local).ok()?;
        Self::open_in(&local, &current_user_sid()?).ok()
    }

    /// Opens the log of the user with SID `me` in the `Wren` folder inside `local`, the handle of the
    /// local application data folder. Used by the system and by the tests.
    pub fn open_in(local: &File, me: &[u8]) -> io::Result<Self> {
        let folder = open_or_make_folder(local, me)?;
        let file = open_log_file(&folder, me)?;
        Ok(Self {
            folder,
            file,
            me: me.to_vec(),
        })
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
        rename_into(&self.file, &self.folder, OLD_COPY_NAME)?;
        self.file = open_log_file(&self.folder, &self.me)?;
        Ok(())
    }
}

/// The `Wren` folder for the log: opened when it exists, made when it does not, and checked as a
/// plain folder owned by the user.
fn open_or_make_folder(local: &File, me: &[u8]) -> io::Result<File> {
    let folder = match open_folder_in(local, PRESENCE_FOLDER, FOLDER_ACCESS) {
        Ok(folder) => folder,
        Err(status) if answer_of(status) == Answer::NotFound => {
            match create_folder_in(local, PRESENCE_FOLDER, FOLDER_ACCESS) {
                Ok(folder) => folder,
                Err(status) if answer_of(status) == Answer::Exists => {
                    open_folder_in(local, PRESENCE_FOLDER, FOLDER_ACCESS)
                        .map_err(|_| io::Error::other("log folder"))?
                }
                Err(_) => return Err(io::Error::other("log folder")),
            }
        }
        Err(_) => return Err(io::Error::other("log folder")),
    };
    let info = info_of(&folder).ok_or_else(|| io::Error::other("log folder"))?;
    let owned = owner_of(&folder).as_deref() == Some(me);
    if is_plain_dir(&info) && owned {
        Ok(folder)
    } else {
        Err(io::Error::other("log folder owner"))
    }
}

/// Opens or makes `wren.log` for appending and checks it: a plain file owned by the user with one
/// link. A file that fails the check is refused, and nothing is written to it.
fn open_log_file(folder: &File, me: &[u8]) -> io::Result<File> {
    let file = open_file_in(folder, LOG_NAME, LOG_ACCESS, FILE_OPEN_IF)
        .map_err(|_| io::Error::other("log file"))?;
    let info = info_of(&file).ok_or_else(|| io::Error::other("log file"))?;
    let owned = owner_of(&file).as_deref() == Some(me);
    if is_plain_file(&info) && info.links == 1 && owned {
        Ok(file)
    } else {
        Err(io::Error::other("log file owner or links"))
    }
}

/// Opens the log of the user with SID `me` in the `Wren` folder under the folder at `local`. The
/// folder is opened as a handle first, with no link followed. Used by the tests, which give a folder
/// of their own in place of the local application data folder.
pub fn open_log_at(local: &std::path::Path, me: &[u8]) -> io::Result<WindowsLog> {
    let local = open_folder_path(local).map_err(|_| io::Error::other("local folder"))?;
    WindowsLog::open_in(&local, me)
}
