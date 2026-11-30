// SPDX-License-Identifier: AGPL-3.0-or-later
//! The notice files on Linux (design sections 4.1, 4.2 and 4.3; contract sections 4 and 5).
//!
//! The status file is read through its folder's handle: the folder is opened without following a
//! link, checked on the handle, and the file is opened relative to it, also without following a
//! link, and checked on its own handle. The presence file is written as a temporary file in the
//! user's own folder and renamed over the old one.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use wren_core::ifaces::{NoticeFiles, PresenceRead, ProcessId};
use wren_core::parts::notice::presence::{MAX_BYTES as PRESENCE_MAX, read_other};
use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Read as StatusRead};

use crate::fsx::{mkdir_at, name, open_at, open_dir, rename_in, unlink_in};
use crate::system::effective_uid;

/// The folder of the status file on Linux (contract section 4).
pub const STATUS_DIR: &str = "/run/homexdr";
/// The status file's name (contract section 4).
const STATUS_NAME: &str = "notice.json";
/// The presence folder's name under the runtime folder (contract section 5).
const PRESENCE_FOLDER: &str = "wren";
/// The presence file's name (contract section 5).
const PRESENCE_NAME: &str = "xdr-presence.json";
/// The most bytes the status read takes: one more than the cap, so the check can see an oversize file.
const STATUS_READ_MAX: u64 = wren_core::status::MAX_BYTES as u64 + 1;
/// The most bytes the presence read takes: one more than the cap, as for the status file.
const PRESENCE_READ_MAX: u64 = PRESENCE_MAX as u64 + 1;
/// `ENOENT`: a name that does not exist.
const ENOENT: i32 = libc::ENOENT;
/// `ELOOP`: the last component is a link and the open refused to follow it.
const ELOOP: i32 = libc::ELOOP;
/// `ENOTDIR`: a folder was asked for and the last component is not one, such as a link.
const ENOTDIR: i32 = libc::ENOTDIR;

/// The notice files of this user on this computer. `status_dir` is the fixed system folder in
/// production; a test points it at a folder of its own. `runtime_dir` is `XDG_RUNTIME_DIR`, or
/// `None` when it is unset (design section 4.2: then nothing is written).
#[derive(Debug, Clone)]
pub struct LinuxNoticeFiles {
    status_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
}

impl LinuxNoticeFiles {
    /// The files at the fixed system folder, with the runtime folder read from `XDG_RUNTIME_DIR`.
    pub fn system() -> Self {
        Self::new(
            PathBuf::from(STATUS_DIR),
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        )
    }

    /// The files with the given folders. Used by the system and by the tests.
    pub fn new(status_dir: PathBuf, runtime_dir: Option<PathBuf>) -> Self {
        Self {
            status_dir,
            runtime_dir,
        }
    }

    /// The status read as [`NoticeFiles::read_status`], but the caller waits at most `deadline`
    /// (design section 4.4, 5 seconds). A read that misses it reports a read error on the file. The
    /// read goes on in its thread until it returns, and nothing else waits for it.
    pub fn read_status_within(&self, deadline: Duration) -> Handed {
        let files = self.clone();
        within(deadline, move || files.read_status())
    }

    /// The runtime folder, when it is set and absolute.
    fn runtime(&self) -> Option<&Path> {
        self.runtime_dir.as_deref().filter(|dir| dir.is_absolute())
    }
}

/// Runs `job` on a thread and waits at most `deadline` for its answer. A job that misses the
/// deadline, or a thread that cannot be made, gives a read error. The job goes on in its thread
/// until it returns, and nothing waits for it.
fn within(deadline: Duration, job: impl FnOnce() -> Handed + Send + 'static) -> Handed {
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new().spawn(move || {
        // The receiver may have gone after a timeout. Then nobody wants the result.
        let _ = tx.send(job());
    });
    if spawned.is_err() {
        return read_error();
    }
    rx.recv_timeout(deadline).unwrap_or_else(|_| read_error())
}

/// A read error on the file, with the folder passing its checks. The status check gives a read
/// error for it, whatever the folder's facts are.
fn read_error() -> Handed {
    Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Error,
    }
}

/// The ownership test of design section 4.1 steps 3 and 6 on Unix: owner uid 0 and no write bit
/// for group or others.
fn system_owned_ok(meta: &fs::Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}

/// Whether a presence folder or file is the user's own, with none of the `bits` set in its mode.
fn users_own_ok(meta: &fs::Metadata, bits: u32) -> bool {
    meta.uid() == effective_uid() && meta.mode() & bits == 0
}

/// Reads at most `max` bytes of an open file. The file is closed when this returns.
fn read_bounded(file: File, max: u64) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    file.take(max).read_to_end(&mut buf).ok()?;
    Some(buf)
}

impl NoticeFiles for LinuxNoticeFiles {
    /// Steps 1 to 7 of design section 4.1 on the handles.
    fn read_status(&self) -> Handed {
        let folder = match open_dir(&self.status_dir) {
            Ok(folder) => folder,
            Err(err) => return folder_open_failed(&err),
        };
        let Ok(meta) = folder.metadata() else {
            return read_error();
        };
        // Steps 2 and 3, on the handle.
        let folder_facts = FolderFacts {
            plain_dir: meta.is_dir(),
            owner_ok: meta.is_dir() && system_owned_ok(&meta),
        };
        // A failure stops the steps (design 4.1): the file of a folder that failed its checks is
        // neither opened nor read. The status check ignores the file value at this point.
        if !(folder_facts.plain_dir && folder_facts.owner_ok) {
            return Handed {
                folder: Open::Found(folder_facts),
                file: Open::Error,
            };
        }
        let Ok(file_name) = name(STATUS_NAME) else {
            return read_error();
        };
        // Step 4: the file, opened relative to the folder, no link followed, no block on a FIFO.
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let file = match open_at(&folder, &file_name, flags, 0) {
            Ok(file) => file,
            Err(err) if err.raw_os_error() == Some(ENOENT) => {
                return Handed {
                    folder: Open::Found(folder_facts),
                    file: Open::NotFound,
                };
            }
            // A link as the file's name: not a plain file (step 5).
            Err(err) if err.raw_os_error() == Some(ELOOP) => {
                return Handed {
                    folder: Open::Found(folder_facts),
                    file: Open::Found(FileFacts {
                        plain_file_one_link: false,
                        owner_ok: false,
                        read: StatusRead::Failed,
                    }),
                };
            }
            Err(_) => {
                return Handed {
                    folder: Open::Found(folder_facts),
                    file: Open::Error,
                };
            }
        };
        // Steps 5 and 6 on the handle. Step 7 reads only when both pass, so a FIFO is never read.
        let Ok(file_meta) = file.metadata() else {
            return Handed {
                folder: Open::Found(folder_facts),
                file: Open::Error,
            };
        };
        // The link count is not checked (owner decision of 2026-11-30): on macOS any user can make a
        // hard link to a root-owned file, and a hard link gives no write.
        let plain_file = file_meta.is_file();
        let owner_ok = system_owned_ok(&file_meta);
        let read = if plain_file && owner_ok {
            match read_bounded(file, STATUS_READ_MAX) {
                Some(bytes) => StatusRead::Bytes(bytes),
                None => StatusRead::Failed,
            }
        } else {
            // Not read: the status check stops at step 5 or 6 and never looks at this value.
            StatusRead::Failed
        };
        Handed {
            folder: Open::Found(folder_facts),
            file: Open::Found(FileFacts {
                plain_file_one_link: plain_file,
                owner_ok,
                read,
            }),
        }
    }

    /// The presence file at the tray's own path, with the handle checks of design section 4.3.
    fn read_presence(&self) -> PresenceRead {
        let Some(runtime) = self.runtime() else {
            return PresenceRead::Unusable("runtime-folder");
        };
        let runtime_dir = match open_dir(runtime) {
            Ok(dir) => dir,
            Err(err) if err.raw_os_error() == Some(ENOENT) => return PresenceRead::NoFile,
            Err(_) => return PresenceRead::Unusable("runtime-folder"),
        };
        let folder = match open_presence_folder(&runtime_dir) {
            Ok(folder) => folder,
            Err(PresenceFolderError::Missing) => return PresenceRead::NoFile,
            // A link, or a folder that is not the user's own: the file cannot be used (design 4.3).
            Err(PresenceFolderError::Refused) => return PresenceRead::Unusable("presence-folder"),
        };
        let Ok(file_name) = name(PRESENCE_NAME) else {
            return PresenceRead::Unusable("presence-name");
        };
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let file = match open_at(&folder, &file_name, flags, 0) {
            Ok(file) => file,
            Err(err) if err.raw_os_error() == Some(ENOENT) => return PresenceRead::NoFile,
            Err(_) => return PresenceRead::Unusable("presence-open"),
        };
        match file.metadata() {
            Ok(meta) if meta.is_file() && meta.nlink() == 1 && meta.uid() == effective_uid() => {}
            _ => return PresenceRead::Unusable("presence-file"),
        }
        match read_bounded(file, PRESENCE_READ_MAX) {
            Some(bytes) => PresenceRead::Bytes(bytes),
            None => PresenceRead::Unusable("presence-read"),
        }
    }

    /// Writes the presence file: a temporary file made with `O_EXCL` and no link followed, mode
    /// 0600, then a rename over the file (design section 4.2 steps 2 and 3).
    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        // One open of the runtime folder, checked on its handle, and every step below is relative
        // to that handle: nothing between the check and the use goes back to the path.
        let runtime_dir = self.open_runtime_for_write()?;
        let folder = open_or_make_presence_folder(&runtime_dir)?;
        let tmp = name(&format!("{PRESENCE_NAME}.{}.tmp", std::process::id()))
            .map_err(|_| "presence-name")?;
        let target = name(PRESENCE_NAME).map_err(|_| "presence-name")?;
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        let mut file = match open_at(&folder, &tmp, flags, 0o600) {
            Ok(file) => file,
            // A temporary file of an earlier run with this pid (a crash, then the pid came round
            // again). The folder is the user's own, so the name is removed, a link of that name
            // itself and never its target, and the file is made again once.
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                unlink_in(&folder, &tmp).map_err(|_| "presence-create")?;
                open_at(&folder, &tmp, flags, 0o600).map_err(|_| "presence-create")?
            }
            Err(_) => return Err("presence-create"),
        };
        let written = file.write_all(bytes);
        drop(file);
        if written.is_err() {
            let _ = unlink_in(&folder, &tmp);
            return Err("presence-write");
        }
        rename_in(&folder, &tmp, &target).map_err(|_| {
            let _ = unlink_in(&folder, &tmp);
            "presence-rename"
        })
    }

    /// Deletes the presence file when its `pid` and `pid_start` are `me` (design section 4.2). A file
    /// of another process, or one that cannot be read, is left alone and is not an error.
    fn delete_own_presence(&self, me: ProcessId) -> Result<(), &'static str> {
        let Some(runtime) = self.runtime() else {
            return Ok(());
        };
        let Ok(runtime_dir) = open_dir(runtime) else {
            return Ok(());
        };
        let Ok(folder) = open_presence_folder(&runtime_dir) else {
            return Ok(());
        };
        let Ok(file_name) = name(PRESENCE_NAME) else {
            return Ok(());
        };
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let Ok(file) = open_at(&folder, &file_name, flags, 0) else {
            return Ok(());
        };
        let Some(bytes) = read_bounded(file, PRESENCE_READ_MAX) else {
            return Ok(());
        };
        match read_other(&bytes) {
            Some(other) if other.process == me => {
                unlink_in(&folder, &file_name).map_err(|_| "presence-delete")
            }
            _ => Ok(()),
        }
    }

    /// Whether this tray may write the presence file (design section 4.2): not uid 0; the runtime
    /// folder set, absolute, the user's own, mode 0700; and the `wren` folder, when it exists, the
    /// user's own with no group or other bits.
    fn can_write_presence(&self) -> Result<(), &'static str> {
        let runtime_dir = self.open_runtime_for_write()?;
        match open_presence_folder(&runtime_dir) {
            Ok(_) => Ok(()),
            // Not made yet: `write_presence` makes it.
            Err(PresenceFolderError::Missing) => Ok(()),
            Err(PresenceFolderError::Refused) => Err("presence-folder-owner"),
        }
    }
}

impl LinuxNoticeFiles {
    /// Opens the runtime folder for a write and checks it on the open handle (design 4.2): not
    /// uid 0; the folder set, absolute, a directory that is the user's own with mode 0700.
    fn open_runtime_for_write(&self) -> Result<File, &'static str> {
        if effective_uid() == 0 {
            return Err("root");
        }
        let runtime = self.runtime().ok_or("runtime-folder")?;
        let runtime_dir = open_dir(runtime).map_err(|_| "runtime-folder")?;
        let meta = runtime_dir.metadata().map_err(|_| "runtime-folder")?;
        // The whole mode is 0700: the permission bits, and no set-user, set-group or sticky bit.
        let ok = meta.is_dir() && meta.uid() == effective_uid() && meta.mode() & 0o7777 == 0o700;
        if ok {
            Ok(runtime_dir)
        } else {
            Err("runtime-folder-mode")
        }
    }
}

/// Why the `wren` folder cannot be used for reading or checking.
enum PresenceFolderError {
    /// No such folder.
    Missing,
    /// A link, or a folder that is not the user's own or has group or other bits.
    Refused,
}

/// Opens the `wren` folder inside the runtime folder, following no link, and checks that it is the
/// user's own with no group or other bits.
fn open_presence_folder(runtime_dir: &File) -> Result<File, PresenceFolderError> {
    let folder_name = name(PRESENCE_FOLDER).map_err(|_| PresenceFolderError::Refused)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    let folder = match open_at(runtime_dir, &folder_name, flags, 0) {
        Ok(folder) => folder,
        Err(err) if err.raw_os_error() == Some(ENOENT) => return Err(PresenceFolderError::Missing),
        Err(_) => return Err(PresenceFolderError::Refused),
    };
    let meta = folder
        .metadata()
        .map_err(|_| PresenceFolderError::Refused)?;
    if meta.is_dir() && users_own_ok(&meta, 0o077) {
        Ok(folder)
    } else {
        Err(PresenceFolderError::Refused)
    }
}

/// The `wren` folder for a write: opened, or made with mode 0700 when missing, then checked.
fn open_or_make_presence_folder(runtime_dir: &File) -> Result<File, &'static str> {
    match open_presence_folder(runtime_dir) {
        Ok(folder) => return Ok(folder),
        Err(PresenceFolderError::Refused) => return Err("presence-folder-owner"),
        Err(PresenceFolderError::Missing) => {}
    }
    let folder_name = name(PRESENCE_FOLDER).map_err(|_| "presence-folder")?;
    // Another process may make it first; the open below then finds it.
    let _ = mkdir_at(runtime_dir, &folder_name, 0o700);
    open_presence_folder(runtime_dir).map_err(|_| "presence-folder-owner")
}

/// The result of the folder open at step 1. A link as the folder fails step 2 (design section 4.1,
/// a reading of the table: the link is untrusted, not a read error). With `O_DIRECTORY` and
/// `O_NOFOLLOW` Linux answers `ENOTDIR` for a final link, and `ELOOP` without `O_DIRECTORY`; both
/// are the same answer here, as is a path that is not a folder at all.
fn folder_open_failed(err: &io::Error) -> Handed {
    match err.raw_os_error() {
        Some(ENOENT) => Handed {
            folder: Open::NotFound,
            file: Open::NotFound,
        },
        Some(ELOOP | ENOTDIR) => Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: false,
                owner_ok: false,
            }),
            file: Open::Error,
        },
        _ => read_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_that_misses_its_deadline_is_a_read_error_and_does_not_hold_the_caller() {
        let started = std::time::Instant::now();
        let answer = within(Duration::from_millis(50), || {
            thread::sleep(Duration::from_secs(3));
            Handed {
                folder: Open::NotFound,
                file: Open::NotFound,
            }
        });
        assert_eq!(answer, read_error());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_read_that_answers_in_time_gives_its_own_answer() {
        let own = Handed {
            folder: Open::NotFound,
            file: Open::NotFound,
        };
        let sent = own.clone();
        assert_eq!(within(Duration::from_secs(5), move || sent), own);
    }
}
