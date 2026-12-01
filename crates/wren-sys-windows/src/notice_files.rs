// SPDX-License-Identifier: AGPL-3.0-or-later
//! The notice files on Windows (design sections 4.1, 4.2 and 4.3; contract sections 4 and 5).
//!
//! The status file is read through handles, as on the other systems: the parent folder `HomeXDR` is
//! opened without following a link and checked on its handle first; the status folder `public` is opened
//! relative to the parent handle, also without following a link, and checked; the file is opened relative
//! to the `public` handle and checked on its own handle. The owner and the access list of each are read
//! from the handle (design 4.1, steps 3 and 6), never by name.
//!
//! The presence file is written as a temporary file in the user's own `Wren` folder and renamed over
//! the old one (design 4.2). The folders are the known folders of the system, not environment variables.
//!
//! The link count of the status file is not checked (owner decision of 2026-11-30, design 4.1 step 5).
//! The one-link rule stays for the presence file (contract section 5).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows_sys::Wdk::Storage::FileSystem::FILE_OPEN;
use windows_sys::Win32::Foundation::NTSTATUS;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_WRITE, SYNCHRONIZE, WRITE_OWNER,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData};
use wren_core::ifaces::{NoticeFiles, PresenceRead, ProcessId};
use wren_core::parts::notice::presence::{MAX_BYTES as PRESENCE_MAX, read_other};
use wren_core::status::{FileFacts, FolderFacts, Handed, Open, Read as StatusRead};

use crate::acl::holder_passes;
use crate::fsx::{
    Answer, FILE_ACCESS, FOLDER_ACCESS, PUBLIC_ACCESS, answer_of, create_file_in, create_folder_in,
    delete_in, delete_on_close, info_of, is_plain_dir, is_plain_file, open_file_in, open_folder_in,
    open_folder_path, open_for_attributes, open_parent_path, read_bounded, rename_into, write_all,
};
use crate::paths::{
    PRESENCE_FOLDER, PRESENCE_NAME, STATUS_NAME, presence_temp_name, status_folder,
};
use crate::security::{current_user_sid, is_elevated, owner_of, security_of, set_owner};
use crate::system::known_folder;

/// The most bytes the status read takes: one more than the cap, so the check can see an oversize file.
const STATUS_READ_MAX: u64 = wren_core::status::MAX_BYTES as u64 + 1;
/// The most bytes the presence read takes: one more than the cap, as for the status file.
const PRESENCE_READ_MAX: u64 = PRESENCE_MAX as u64 + 1;
/// The wait before the one retry of a sharing violation (design 4.1 step 4), inside the 5-second deadline.
const SHARING_RETRY_WAIT: Duration = Duration::from_secs(1);

/// The notice files of this user on this computer. `status_dir` is the status folder (`HomeXDR\public`)
/// in production, and `local_app_data` is the known local application data folder. A test points both at
/// folders of its own. Either is `None` when the system does not give its path, and then the part that
/// needs it does nothing (the status read is a read error; nothing is written).
#[derive(Debug, Clone)]
pub struct WindowsNoticeFiles {
    status_dir: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
}

impl WindowsNoticeFiles {
    /// The files at the system's folders: the status folder under the program data folder, and the
    /// presence folder under the local application data folder (design 4.1 and 4.2).
    pub fn system() -> Self {
        Self::new(
            known_folder(&FOLDERID_ProgramData).map(|data| status_folder(&data)),
            known_folder(&FOLDERID_LocalAppData),
        )
    }

    /// The files with the given folders. Used by the system and by the tests.
    pub fn new(status_dir: Option<PathBuf>, local_app_data: Option<PathBuf>) -> Self {
        Self {
            status_dir,
            local_app_data,
        }
    }

    /// The status folder this value reads, when the system gave one. Printed by the terminal commands.
    pub fn folder_path(&self) -> Option<&Path> {
        self.status_dir.as_deref()
    }

    /// The status read as [`NoticeFiles::read_status`], but the caller waits at most `deadline`
    /// (design section 4.4, 5 seconds). A read that misses it reports a read error on the file. The
    /// read goes on in its thread until it returns, and nothing else waits for it.
    pub fn read_status_within(&self, deadline: Duration) -> Handed {
        let files = self.clone();
        within(deadline, move || files.read_status())
    }

    /// Whether the `HomeXDR` folder above the status folder is a link, junction or other reparse point
    /// (design section 5.5, for the administrator). It is opened without following a link, and checked on
    /// the handle. The open asks only for the right to read the attributes, which the access list of a
    /// planted link cannot refuse (the user who plants the link sets that list). `false` when it cannot
    /// be checked.
    pub fn parent_is_link(&self) -> bool {
        let Some(parent) = self.status_dir.as_deref().and_then(Path::parent) else {
            return false;
        };
        open_for_attributes(parent)
            .ok()
            .and_then(|folder| info_of(&folder))
            .is_some_and(|info| info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
}

/// Runs `job` on a thread and waits at most `deadline` for its answer. A job that misses the deadline,
/// or a thread that cannot be made, gives a read error. The job goes on in its thread until it returns,
/// and nothing waits for it.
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

/// A read error on the file, with the folder passing its checks. The status check gives a read error for
/// it, whatever the folder's facts are.
fn read_error() -> Handed {
    Handed {
        folder: Open::Found(FolderFacts {
            plain_dir: true,
            owner_ok: true,
        }),
        file: Open::Error,
    }
}

/// The result of the folder open at step 1. A link or a file where the folder should be fails step 2:
/// the link is untrusted, not a read error. A not-found answer is a not-found answer.
fn folder_open_failed(status: NTSTATUS) -> Handed {
    match answer_of(status) {
        Answer::NotFound => Handed {
            folder: Open::NotFound,
            file: Open::NotFound,
        },
        Answer::NotDirectory | Answer::Link => Handed {
            folder: Open::Found(FolderFacts {
                plain_dir: false,
                owner_ok: false,
            }),
            file: Open::Error,
        },
        _ => read_error(),
    }
}

/// The ownership test of design section 4.1 (steps 3 and 6) on an open handle.
fn holder_ok(file: &std::fs::File) -> bool {
    security_of(file)
        .is_some_and(|security| holder_passes(&security.owner, security.dacl.as_deref()))
}

/// Whether the owner of an open handle is `sid`.
fn owner_is(file: &std::fs::File, sid: &[u8]) -> bool {
    owner_of(file).is_some_and(|owner| owner == sid)
}

/// Opens `notice.json` inside the folder, with one retry after a sharing violation (design 4.1 step 4).
fn open_status_file(folder: &std::fs::File) -> Result<std::fs::File, NTSTATUS> {
    let open = || open_file_in(folder, STATUS_NAME, FILE_ACCESS, FILE_OPEN);
    match open() {
        Err(status) if answer_of(status) == Answer::Sharing => {
            thread::sleep(SHARING_RETRY_WAIT);
            open()
        }
        other => other,
    }
}

/// The `Wren` folder for reading: `None` when it does not exist. A folder that is a link, or not the
/// user's own, is refused (design 4.2, 4.3).
fn open_presence_folder(
    local: &std::fs::File,
    me: &[u8],
) -> Result<Option<std::fs::File>, &'static str> {
    match open_folder_in(local, PRESENCE_FOLDER, FOLDER_ACCESS) {
        Ok(folder) => {
            let info = info_of(&folder).ok_or("presence-folder-owner")?;
            if is_plain_dir(&info) && owner_is(&folder, me) {
                Ok(Some(folder))
            } else {
                Err("presence-folder-owner")
            }
        }
        Err(status) if answer_of(status) == Answer::NotFound => Ok(None),
        Err(_) => Err("presence-folder"),
    }
}

/// The `Wren` folder for a write: opened when it exists, or made when it does not (design 4.2). An
/// elevated process makes it, and its file, with the user as owner (the lead's choice; design 4.2).
fn presence_folder_for_write(
    local: &std::fs::File,
    me: &[u8],
    elevated: bool,
) -> Result<std::fs::File, &'static str> {
    if let Some(folder) = open_presence_folder(local, me)? {
        return Ok(folder);
    }
    let access = FOLDER_ACCESS | if elevated { WRITE_OWNER } else { 0 };
    match create_folder_in(local, PRESENCE_FOLDER, access) {
        Ok(folder) => {
            if elevated && !set_owner(&folder, me) {
                return Err("presence-owner");
            }
            Ok(folder)
        }
        // Another process made it first: the open finds it, and it is checked as any other.
        Err(status) if answer_of(status) == Answer::Exists => {
            open_presence_folder(local, me)?.ok_or("presence-folder")
        }
        Err(_) => Err("presence-folder"),
    }
}

/// Makes the temporary file of a presence write (design 4.2, step 2). A temporary file of an earlier
/// run with this process id is deleted, by its own name and never its target, and made again once.
fn create_temp(
    folder: &std::fs::File,
    name: &str,
    elevated: bool,
) -> Result<std::fs::File, &'static str> {
    let access = FILE_GENERIC_WRITE | DELETE | SYNCHRONIZE | if elevated { WRITE_OWNER } else { 0 };
    match create_file_in(folder, name, access) {
        Ok(file) => Ok(file),
        Err(status) if answer_of(status) == Answer::Exists => {
            delete_in(folder, name).map_err(|_| "presence-create")?;
            create_file_in(folder, name, access).map_err(|_| "presence-create")
        }
        Err(_) => Err("presence-create"),
    }
}

/// Removes a file that was made for a write that failed: marked for deletion when its last handle
/// closes, which is when it is dropped here.
fn discard(file: std::fs::File) {
    let _ = delete_on_close(&file);
}

impl WindowsNoticeFiles {
    /// The status read with the ownership test replaced by "the owner is this user" and no access-list
    /// test. Only the live test runs of the tray use it (feature `test-hooks`), on folders the test
    /// writer made as the current user; the product's read is [`NoticeFiles::read_status`].
    #[cfg(feature = "test-hooks")]
    pub fn read_status_with_injected_owner(&self) -> Handed {
        let Some(me) = current_user_sid() else {
            return read_error();
        };
        self.read_status_with(&|file| owner_is(file, &me))
    }

    /// Steps 1 to 7 of design section 4.1 on the handles. `owner_test` is the ownership test of steps
    /// 3 and 6 on a handle; the system's own is [`holder_ok`], and a test gives another, so the steps
    /// around it can be proved as a standard user.
    fn read_status_with(&self, owner_test: &dyn Fn(&std::fs::File) -> bool) -> Handed {
        let Some(dir) = self.status_dir.as_deref() else {
            return read_error();
        };
        let (Some(parent_path), Some(name)) =
            (dir.parent(), dir.file_name().and_then(|n| n.to_str()))
        else {
            return read_error();
        };
        // Step 1, the parent (`HomeXDR`): opened without following a link, with the rights of the agent's
        // list for Users. A missing parent is not found; a link, a file or a parent that fails its test is
        // an untrusted read, and `public` is not looked at (design 4.1, the parent step).
        let parent = match open_parent_path(parent_path) {
            Ok(parent) => parent,
            Err(status) => return folder_open_failed(status),
        };
        let Some(parent_info) = info_of(&parent) else {
            return read_error();
        };
        let parent_facts = FolderFacts {
            plain_dir: is_plain_dir(&parent_info),
            owner_ok: is_plain_dir(&parent_info) && owner_test(&parent),
        };
        if !(parent_facts.plain_dir && parent_facts.owner_ok) {
            return Handed {
                folder: Open::Found(parent_facts),
                file: Open::Error,
            };
        }
        // Step 1 again, the status folder: opened relative to the parent handle, never by its full path, so
        // a link swapped in for the parent after its check cannot change what is opened.
        let folder = match open_folder_in(&parent, name, PUBLIC_ACCESS) {
            Ok(folder) => folder,
            Err(status) => return folder_open_failed(status),
        };
        let Some(folder_info) = info_of(&folder) else {
            return read_error();
        };
        // Steps 2 and 3, on the handle. A failure stops the steps: the file of a folder that failed its
        // checks is neither opened nor read.
        let folder_facts = FolderFacts {
            plain_dir: is_plain_dir(&folder_info),
            owner_ok: is_plain_dir(&folder_info) && owner_test(&folder),
        };
        if !(folder_facts.plain_dir && folder_facts.owner_ok) {
            return Handed {
                folder: Open::Found(folder_facts),
                file: Open::Error,
            };
        }
        // Step 4: the file, relative to the folder handle, with no wait on an oplock.
        let mut file = match open_status_file(&folder) {
            Ok(file) => file,
            Err(status) => {
                let file = match answer_of(status) {
                    Answer::NotFound => Open::NotFound,
                    // A link or a folder as the file's name: not a plain file (step 5).
                    Answer::Link | Answer::IsDirectory => Open::Found(FileFacts {
                        plain_file_one_link: false,
                        owner_ok: false,
                        read: StatusRead::Failed,
                    }),
                    _ => Open::Error,
                };
                return Handed {
                    folder: Open::Found(folder_facts),
                    file,
                };
            }
        };
        // Steps 5 and 6 on the handle. The link count is not checked (owner decision of 2026-11-30).
        let Some(file_info) = info_of(&file) else {
            return Handed {
                folder: Open::Found(folder_facts),
                file: Open::Error,
            };
        };
        let plain_file = is_plain_file(&file_info);
        let owner_ok = owner_test(&file);
        // Step 7 reads only when both checks pass, so nothing else is read.
        let read = if plain_file && owner_ok {
            match read_bounded(&mut file, STATUS_READ_MAX) {
                Some(bytes) => StatusRead::Bytes(bytes),
                None => StatusRead::Failed,
            }
        } else {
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
}

impl NoticeFiles for WindowsNoticeFiles {
    /// Steps 1 to 7 of design section 4.1 on the handles.
    fn read_status(&self) -> Handed {
        self.read_status_with(&holder_ok)
    }

    /// The presence file at the tray's own path, with the handle checks of design section 4.3.
    fn read_presence(&self) -> PresenceRead {
        let Some(local) = self.local_app_data.as_deref() else {
            return PresenceRead::Unusable("local-folder");
        };
        let Some(me) = current_user_sid() else {
            return PresenceRead::Unusable("presence-owner");
        };
        let local_dir = match open_folder_path(local) {
            Ok(dir) => dir,
            Err(status) if answer_of(status) == Answer::NotFound => return PresenceRead::NoFile,
            Err(_) => return PresenceRead::Unusable("local-folder"),
        };
        let folder = match open_presence_folder(&local_dir, &me) {
            Ok(Some(folder)) => folder,
            Ok(None) => return PresenceRead::NoFile,
            Err(why) => return PresenceRead::Unusable(why),
        };
        let mut file = match open_file_in(&folder, PRESENCE_NAME, FILE_ACCESS, FILE_OPEN) {
            Ok(file) => file,
            Err(status) if answer_of(status) == Answer::NotFound => return PresenceRead::NoFile,
            Err(_) => return PresenceRead::Unusable("presence-open"),
        };
        // A regular file of the user's own, with one link (contract section 5).
        let usable = info_of(&file).is_some_and(|info| is_plain_file(&info) && info.links == 1)
            && owner_is(&file, &me);
        if !usable {
            return PresenceRead::Unusable("presence-file");
        }
        match read_bounded(&mut file, PRESENCE_READ_MAX) {
            Some(bytes) => PresenceRead::Bytes(bytes),
            None => PresenceRead::Unusable("presence-read"),
        }
    }

    /// Writes the presence file: a temporary file made with no link followed, then a rename over the file
    /// (design section 4.2 steps 2 and 3). A failure removes the temporary file and keeps the old one.
    fn write_presence(&self, bytes: &[u8]) -> Result<(), &'static str> {
        let local = self.local_app_data.as_deref().ok_or("local-folder")?;
        let me = current_user_sid().ok_or("presence-owner")?;
        let elevated = is_elevated();
        let local_dir = open_folder_path(local).map_err(|_| "local-folder")?;
        let folder = presence_folder_for_write(&local_dir, &me, elevated)?;
        let mut file = create_temp(&folder, &presence_temp_name(std::process::id()), elevated)?;
        if elevated && !set_owner(&file, &me) {
            discard(file);
            return Err("presence-owner");
        }
        if write_all(&mut file, bytes).is_err() {
            discard(file);
            return Err("presence-write");
        }
        if rename_into(&file, &folder, PRESENCE_NAME).is_err() {
            discard(file);
            return Err("presence-rename");
        }
        Ok(())
    }

    /// Deletes the presence file when its `pid` and `pid_start` are `me` (design section 4.2). A file of
    /// another process, or one that cannot be read, is left alone and is not an error. The file is
    /// deleted through the handle that was read, so the file removed is the one checked.
    fn delete_own_presence(&self, me: ProcessId) -> Result<(), &'static str> {
        let (Some(local), Some(owner)) = (self.local_app_data.as_deref(), current_user_sid())
        else {
            return Ok(());
        };
        let Ok(local_dir) = open_folder_path(local) else {
            return Ok(());
        };
        let Ok(Some(folder)) = open_presence_folder(&local_dir, &owner) else {
            return Ok(());
        };
        let Ok(mut file) = open_file_in(&folder, PRESENCE_NAME, FILE_ACCESS | DELETE, FILE_OPEN)
        else {
            return Ok(());
        };
        let Some(bytes) = read_bounded(&mut file, PRESENCE_READ_MAX) else {
            return Ok(());
        };
        match read_other(&bytes) {
            Some(other) if other.process == me => {
                delete_on_close(&file).map_err(|_| "presence-delete")
            }
            _ => Ok(()),
        }
    }

    /// Whether this tray may write the presence file (design section 4.2): the local application data
    /// folder is known, the user's own token is known, and the `Wren` folder, when it exists, is the
    /// user's own and not a link.
    fn can_write_presence(&self) -> Result<(), &'static str> {
        let local = self.local_app_data.as_deref().ok_or("local-folder")?;
        let me = current_user_sid().ok_or("presence-owner")?;
        let local_dir = open_folder_path(local).map_err(|_| "local-folder")?;
        open_presence_folder(&local_dir, &me).map(|_| ())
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

    #[test]
    fn a_folder_that_is_a_link_or_not_a_folder_is_untrusted_and_a_missing_one_is_not_found() {
        use windows_sys::Win32::Foundation::{
            STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_NOT_FOUND,
        };
        let missing = folder_open_failed(STATUS_OBJECT_NAME_NOT_FOUND);
        assert_eq!(missing.folder, Open::NotFound);
        let file_in_place = folder_open_failed(STATUS_NOT_A_DIRECTORY);
        assert_eq!(
            file_in_place.folder,
            Open::Found(FolderFacts {
                plain_dir: false,
                owner_ok: false
            })
        );
        assert_eq!(folder_open_failed(0xC000_0022_u32 as i32), read_error());
    }

    // ---- Steps 4 to 7 and the sharing retry, proved as a standard user with an injected owner test ----

    use std::fs;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;
    use wren_core::clock::UtcTime;
    use wren_core::status::{Outcome, Reason, check};
    use wren_core::time::parse_utc;

    use crate::acl::{list_passes, parse};

    const NOW_TEXT: &str = "2026-11-30T09:00:00Z";

    /// A folder of its own under the system's temporary folder, named `wren-test-*`, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("wren-test-unit-{}-{n}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("the scratch folder is made");
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn now() -> UtcTime {
        parse_utc(NOW_TEXT).expect("the test time is valid")
    }

    /// The owner a file made by this process gets: the user for a standard run, and the Administrators
    /// group for an elevated run (the system's default owner of a file made with an administrator token).
    /// It is read from a file made now, so the tests hold for either kind of run.
    fn owner_of_new_files() -> Vec<u8> {
        let scratch = Scratch::new("owner-probe");
        let path = scratch.join("probe");
        fs::write(&path, b"x").expect("the probe is made");
        let file = fs::File::open(&path).expect("the probe opens");
        owner_of(&file).expect("the owner of the probe is read")
    }

    /// The owner test of these tests' run: the owner of the handle is whoever owns a file this process
    /// makes, and the real access list of the handle is laid out as the parser reads it. Every holder in
    /// the list counts as trusted (the list of a user's file on a managed computer holds groups the test
    /// cannot name), so what these tests prove is the steps around the rule and the parser over real
    /// bytes, not the rule itself.
    fn user_counts_as_trusted(file: &std::fs::File) -> bool {
        let made_here = owner_of_new_files();
        let Some(security) = security_of(file) else {
            return false;
        };
        let Some(entries) = security.dacl.as_deref().and_then(parse) else {
            return false;
        };
        security.owner == made_here && list_passes(&entries, &|_| true)
    }

    fn never(_: &std::fs::File) -> bool {
        false
    }

    /// A status folder with a good status file in it, made by this user.
    fn good_folder(scratch: &Scratch) -> PathBuf {
        let folder = scratch.join("public");
        fs::create_dir(&folder).expect("the folder is made");
        fs::write(
            folder.join(STATUS_NAME),
            wren_testwriter::status_json(NOW_TEXT, "running"),
        )
        .expect("the file is made");
        folder
    }

    fn files_at(folder: PathBuf) -> WindowsNoticeFiles {
        WindowsNoticeFiles::new(Some(folder), None)
    }

    #[test]
    fn the_real_access_list_of_a_users_own_file_parses_and_is_judged_by_its_entries() {
        let scratch = Scratch::new("real-acl");
        let folder = good_folder(&scratch);
        let file = fs::File::open(folder.join(STATUS_NAME)).expect("the file opens");
        let security = security_of(&file).expect("the owner and the list are read");
        let entries = parse(security.dacl.as_deref().expect("the file has a list"))
            .expect("the system's own list is laid out as the parser expects");
        assert!(!entries.is_empty());
        assert_eq!(
            security.owner,
            owner_of_new_files(),
            "a file made by this run is owned as the system owns the files of this run"
        );
        if !is_elevated() {
            assert_eq!(
                security.owner,
                current_user_sid().expect("a token"),
                "a standard user's file is owned by the user"
            );
        }
        // Every entry is a well-formed allow entry with a SID, and the file gives write rights to some
        // holder (at least its owner), so a list that trusts nobody fails and one that trusts all passes.
        assert!(list_passes(&entries, &|_| true));
        assert!(!list_passes(&entries, &|_| false));
        // The real rule refuses it on either kind of run. A standard run owns the file, and the user is no
        // trusted owner. An elevated run's file is the Administrators group's, a trusted owner, but it is
        // made in the user's own temporary folder, whose list gives the user account itself every right,
        // and an account is no trusted holder of a write right.
        assert!(
            !holder_passes(&security.owner, security.dacl.as_deref()),
            "a file made in the user's own folder is never a good holder"
        );
    }

    #[test]
    fn a_plain_file_in_a_plain_folder_is_a_good_read_when_the_owner_test_passes() {
        let scratch = Scratch::new("steps-good");
        let files = files_at(good_folder(&scratch));
        let handed = files.read_status_with(&user_counts_as_trusted);
        assert!(matches!(check(handed, now()), Outcome::Good(_)));
    }

    #[test]
    fn a_second_hard_link_to_the_status_file_does_not_make_it_untrusted() {
        // Owner decision of 2026-11-30 (design 4.1 step 5): the link count is not checked.
        let scratch = Scratch::new("steps-hard-link");
        let folder = good_folder(&scratch);
        fs::hard_link(folder.join(STATUS_NAME), scratch.join("other-name.json"))
            .expect("the hard link is made");
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        assert!(matches!(check(handed, now()), Outcome::Good(_)));
    }

    #[test]
    fn a_failed_owner_test_on_the_file_reads_no_bytes_and_is_untrusted_for_the_owner() {
        let scratch = Scratch::new("steps-file-owner");
        let folder = good_folder(&scratch);
        // The folder passes; the file does not.
        let folder_only = |file: &std::fs::File| file.metadata().is_ok_and(|meta| meta.is_dir());
        let handed = files_at(folder).read_status_with(&folder_only);
        match &handed.file {
            Open::Found(facts) => {
                assert!(!facts.owner_ok);
                assert_eq!(facts.read, StatusRead::Failed, "nothing is read");
            }
            other => panic!("expected the file's facts, got {other:?}"),
        }
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Owner));
    }

    #[test]
    fn a_folder_that_fails_the_owner_test_is_not_opened_for_its_file() {
        // The file is held with no sharing: an open of it would wait one second for a retry and then fail
        // with a read error of the file. The answer is an untrusted folder, at once, with no file read.
        let scratch = Scratch::new("steps-folder-owner");
        let folder = good_folder(&scratch);
        let _held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join(STATUS_NAME))
            .expect("the holder opens the file");
        let started = Instant::now();
        let handed = files_at(folder).read_status_with(&never);
        assert!(started.elapsed() < Duration::from_millis(900));
        assert_eq!(handed.file, Open::Error);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Owner));
    }

    #[test]
    fn a_folder_in_place_of_the_status_file_is_untrusted_as_a_file() {
        let scratch = Scratch::new("steps-dir-as-file");
        let folder = scratch.join("public");
        fs::create_dir_all(folder.join(STATUS_NAME)).expect("the folder in the way is made");
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::File));
    }

    #[test]
    fn a_junction_in_place_of_the_status_file_is_untrusted_as_a_file_and_not_followed() {
        let scratch = Scratch::new("steps-junction-as-file");
        let target = scratch.join("target");
        fs::create_dir(&target).expect("the target is made");
        let folder = scratch.join("public");
        fs::create_dir(&folder).expect("the folder is made");
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(folder.join(STATUS_NAME))
            .arg(&target)
            .output()
            .expect("cmd runs");
        assert!(made.status.success(), "mklink /J works");
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::File));
    }

    #[test]
    fn a_missing_status_file_in_a_good_folder_is_not_found() {
        let scratch = Scratch::new("steps-no-file");
        let folder = scratch.join("public");
        fs::create_dir(&folder).expect("the folder is made");
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        assert_eq!(check(handed, now()), Outcome::NotFound);
    }

    #[test]
    fn a_status_file_over_the_cap_is_read_one_byte_past_it_and_is_untrusted_for_its_size() {
        let scratch = Scratch::new("steps-big");
        let folder = good_folder(&scratch);
        fs::write(folder.join(STATUS_NAME), vec![b' '; 50_000]).expect("the big file is made");
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        match &handed.file {
            Open::Found(FileFacts {
                read: StatusRead::Bytes(bytes),
                ..
            }) => assert_eq!(bytes.len(), wren_core::status::MAX_BYTES + 1),
            other => panic!("expected bytes, got {other:?}"),
        }
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Size));
    }

    #[test]
    fn a_sharing_violation_is_tried_once_more_after_a_second_and_a_release_in_that_time_reads() {
        let scratch = Scratch::new("steps-sharing-released");
        let folder = good_folder(&scratch);
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join(STATUS_NAME))
            .expect("the holder opens the file");
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let started = Instant::now();
        let handed = files_at(folder).read_status_with(&user_counts_as_trusted);
        let waited = started.elapsed();
        release.join().expect("the holder thread ends");
        assert!(
            waited >= SHARING_RETRY_WAIT - Duration::from_millis(50),
            "the retry waits a second: {waited:?}"
        );
        assert!(waited < Duration::from_secs(3), "{waited:?}");
        assert!(matches!(check(handed, now()), Outcome::Good(_)));
    }

    #[test]
    fn a_sharing_violation_that_lasts_is_a_read_error_after_one_retry_inside_the_deadline() {
        let scratch = Scratch::new("steps-sharing-held");
        let folder = good_folder(&scratch);
        let _held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join(STATUS_NAME))
            .expect("the holder opens the file");
        let files = files_at(folder);
        let started = Instant::now();
        let handed = within(Duration::from_secs(5), move || {
            files.read_status_with(&user_counts_as_trusted)
        });
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(950),
            "one retry: {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(3),
            "only one retry: {waited:?}"
        );
        assert_eq!(check(handed, now()), Outcome::ReadError);
    }

    // ---- The parent folder `HomeXDR` first, then `public` relative to its handle (design 4.1) ----

    /// A `HomeXDR` folder of the scratch folder with a good status file under `public`. Returns the `public`
    /// path, which is the status folder the tests read.
    fn chain_at(scratch: &Scratch) -> PathBuf {
        let public = scratch.join("HomeXDR").join("public");
        fs::create_dir_all(&public).expect("the chain is made");
        fs::write(
            public.join(STATUS_NAME),
            wren_testwriter::status_json(NOW_TEXT, "running"),
        )
        .expect("the status file is made");
        public
    }

    /// A junction at `link` to `target`, made with the terminal's `mklink` (no administrator right).
    fn junction_to(link: &Path, target: &Path) {
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("cmd runs");
        assert!(made.status.success(), "mklink /J works");
    }

    #[test]
    fn a_parent_that_is_a_junction_to_a_tree_with_a_good_file_is_never_a_good_read() {
        // The owner test accepts everything, so only the link check can refuse the junction.
        let scratch = Scratch::new("chain-junction-parent");
        let tree = scratch.join("tree");
        let inside = tree.join("public");
        fs::create_dir_all(&inside).expect("the tree is made");
        fs::write(
            inside.join(STATUS_NAME),
            wren_testwriter::status_json(NOW_TEXT, "running"),
        )
        .expect("the forged file is made");
        let parent = scratch.join("HomeXDR");
        junction_to(&parent, &tree);
        let handed = files_at(parent.join("public")).read_status_with(&|_| true);
        let answer = check(handed, now());
        assert!(
            !matches!(answer, Outcome::Good(_)),
            "a junction parent is never a good read: {answer:?}"
        );
        assert_eq!(answer, Outcome::Untrusted(Reason::Folder));
    }

    #[test]
    fn a_plain_parent_and_a_plain_status_folder_are_a_good_read_through_the_chain() {
        let scratch = Scratch::new("chain-good");
        let public = chain_at(&scratch);
        let handed = files_at(public).read_status_with(&user_counts_as_trusted);
        assert!(matches!(check(handed, now()), Outcome::Good(_)));
    }

    #[test]
    fn a_parent_that_fails_its_owner_test_is_untrusted_even_when_public_is_missing() {
        // The parent is present and user-owned; `public` is not there. The answer is the parent's, not not-found.
        let scratch = Scratch::new("chain-parent-owner-first");
        let parent = scratch.join("HomeXDR");
        fs::create_dir(&parent).expect("the parent is made");
        let handed = files_at(parent.join("public")).read_status_with(&nobody_is_trusted);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Owner));
    }

    /// An owner test that refuses everything, as the real one does for a folder this user made.
    fn nobody_is_trusted(_: &std::fs::File) -> bool {
        false
    }

    #[test]
    fn a_parent_swapped_with_a_junction_during_many_reads_never_gives_the_junction_targets_bytes() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        // The owner test accepts everything, so the only thing that can refuse the junction is the link check on
        // the parent handle. The junction's tree holds a different status file; no read may return its bytes.
        let scratch = Scratch::new("chain-race");
        chain_at(&scratch);
        let evil_tree = scratch.join("evil");
        let evil = evil_tree.join("public");
        fs::create_dir_all(&evil).expect("the evil tree is made");
        let evil_bytes = wren_testwriter::status_json(NOW_TEXT, "stopped");
        fs::write(evil.join(STATUS_NAME), &evil_bytes).expect("the evil file is made");
        let stop = Arc::new(AtomicBool::new(false));
        let swapper = {
            let stop = Arc::clone(&stop);
            let parent = scratch.join("HomeXDR");
            let aside = scratch.join("aside");
            let evil_tree = evil_tree.clone();
            thread::spawn(move || {
                let mut swaps = 0_u32;
                while !stop.load(Ordering::SeqCst) {
                    if fs::rename(&parent, &aside).is_ok() {
                        junction_try(&parent, &evil_tree);
                        let _ = fs::remove_dir(&parent);
                        let _ = fs::rename(&aside, &parent);
                        swaps += 1;
                    }
                }
                swaps
            })
        };
        let files = files_at(scratch.join("HomeXDR").join("public"));
        let started = Instant::now();
        let mut reads = 0_u32;
        while started.elapsed() < Duration::from_millis(1500) {
            let handed = files.read_status_with(&|_| true);
            reads += 1;
            if let Open::Found(FileFacts {
                read: StatusRead::Bytes(bytes),
                ..
            }) = &handed.file
            {
                assert_ne!(
                    bytes, &evil_bytes,
                    "a read returned the junction target's bytes"
                );
            }
        }
        stop.store(true, Ordering::SeqCst);
        let swaps = swapper.join().expect("the swapper ends");
        assert!(reads > 10 && swaps > 2, "{reads} reads, {swaps} swaps");
    }

    #[test]
    fn a_junction_in_place_of_the_status_folder_is_untrusted_as_a_folder_once_the_parent_passes() {
        let scratch = Scratch::new("chain-public-junction");
        let target = scratch.join("target");
        fs::create_dir(&target).expect("the target is made");
        fs::write(
            target.join(STATUS_NAME),
            wren_testwriter::status_json(NOW_TEXT, "running"),
        )
        .expect("the file is made");
        let parent = scratch.join("HomeXDR");
        fs::create_dir(&parent).expect("the parent is made");
        let link = parent.join("public");
        junction_to(&link, &target);
        let handed = files_at(link).read_status_with(&user_counts_as_trusted);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Folder));
    }

    #[test]
    fn a_file_in_place_of_the_status_folder_is_untrusted_as_a_folder_once_the_parent_passes() {
        let scratch = Scratch::new("chain-public-file");
        let parent = scratch.join("HomeXDR");
        fs::create_dir(&parent).expect("the parent is made");
        fs::write(parent.join("public"), b"not a folder").expect("the file is made");
        let handed = files_at(parent.join("public")).read_status_with(&user_counts_as_trusted);
        assert_eq!(check(handed, now()), Outcome::Untrusted(Reason::Folder));
    }

    /// Makes a junction, and says nothing when it is not made (the swapper goes on either way).
    fn junction_try(link: &Path, target: &Path) {
        let _ = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output();
    }

    /// Adds a deny entry for the list-directory right of the Users group on `path` itself. The entry carries no
    /// inheritance flags, so the children keep the access they inherited (`/inheritance:r` would strip it).
    fn users_cannot_list(path: &Path) -> bool {
        Command::new("icacls")
            .arg(path)
            .args(["/deny"])
            .arg("*S-1-5-32-545:(RD)")
            .output()
            .is_ok_and(|done| done.status.success())
    }

    /// Restores the inherited access lists of the folders it holds when it is dropped, so the scratch folder
    /// can be removed.
    struct RestoreAccess(Vec<PathBuf>);

    impl Drop for RestoreAccess {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = Command::new("icacls").arg(path).arg("/reset").output();
            }
        }
    }

    #[test]
    fn the_parent_and_the_status_folder_read_without_the_list_right() {
        // The user's own list gives the rights; a deny of list-directory on the parent and on `public` takes
        // only the list right away. The chain still reads, so no list right is needed (design 4.1, the
        // parent step and the status folder).
        let scratch = Scratch::new("chain-no-list");
        let public = chain_at(&scratch);
        let parent = scratch.join("HomeXDR");
        let _restore = RestoreAccess(vec![parent.clone(), public.clone()]);
        assert!(users_cannot_list(&parent), "the deny is set on the parent");
        assert!(fs::read_dir(&parent).is_err(), "the list right is refused");
        assert!(users_cannot_list(&public), "the deny is set on public");
        assert!(fs::read_dir(&public).is_err(), "the list right is refused");
        let handed = files_at(public).read_status_with(&|_| true);
        let answer = check(handed, now());
        assert!(matches!(answer, Outcome::Good(_)), "{answer:?}");
    }

    /// Replaces the access list of `path` with these entries only, with nothing inherited. The owner of an
    /// object may always set its list, so a standard user can do this to a fixture of its own.
    fn only_these_entries(path: &Path, entries: &[&str]) -> bool {
        let set = Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .args(entries)
            .output()
            .is_ok_and(|done| done.status.success());
        // An elevated run can leave an entry of the running user behind (the user is not the owner there, the
        // Administrators group is), and the fixture is the agent's lists only, so it is taken out by its SID.
        let me = current_user_sid().expect("a token");
        let removed = Command::new("icacls")
            .arg(path)
            .arg("/remove:g")
            .arg(format!("*{}", sid_text(&me)))
            .output()
            .is_ok_and(|done| done.status.success());
        set && removed
    }

    /// The text form of a binary SID, `S-1-5-...`.
    fn sid_text(sid: &[u8]) -> String {
        let authority = sid[2..8]
            .iter()
            .fold(0_u64, |all, byte| (all << 8) | u64::from(*byte));
        let mut text = format!("S-{}-{authority}", sid[0]);
        let mut at = 8;
        while let Some(part) = sid.get(at..at + 4) {
            let value = u32::from_le_bytes([part[0], part[1], part[2], part[3]]);
            text.push_str(&format!("-{value}"));
            at += 4;
        }
        text
    }

    /// The rights that the list of an open handle gives to the Users group on the object itself.
    fn rights_of_users(file: &std::fs::File) -> u32 {
        let users = crate::acl::sid_of(&[32, 545]);
        let security = security_of(file).expect("the list is read");
        parse(security.dacl.as_deref().expect("a list"))
            .expect("the list parses")
            .iter()
            .filter(|entry| entry.sid == users && !entry.inherit_only)
            .fold(0, |rights, entry| rights | entry.mask)
    }

    #[test]
    fn the_chain_reads_under_access_lists_equal_to_the_agents_with_no_list_right_on_the_parent() {
        // The agent's lists, set on a fixture of this user: SYSTEM and Administrators full, Users 0x1200a0 on
        // the parent (no list right), Users read and list on `public`, Users read on the file. The owner is
        // this user, so the owner test here is the real rule for the list with the owner taken as trusted.
        const SYSTEM: &str = "*S-1-5-18";
        const ADMINISTRATORS: &str = "*S-1-5-32-544";
        const USERS: &str = "*S-1-5-32-545";
        let scratch = Scratch::new("chain-agent-lists");
        let public = chain_at(&scratch);
        let parent = scratch.join("HomeXDR");
        let file = public.join(STATUS_NAME);
        let _restore = RestoreAccess(vec![parent.clone(), public.clone(), file.clone()]);
        assert!(only_these_entries(
            &file,
            &[
                &format!("{SYSTEM}:F"),
                &format!("{ADMINISTRATORS}:F"),
                &format!("{USERS}:(R)"),
            ],
        ));
        assert!(only_these_entries(
            &public,
            &[
                &format!("{SYSTEM}:(OI)(CI)F"),
                &format!("{ADMINISTRATORS}:(OI)(CI)F"),
                &format!("{USERS}:(RX)"),
                &format!("{USERS}:(OI)(IO)(R)"),
            ],
        ));
        assert!(only_these_entries(
            &parent,
            &[
                &format!("{SYSTEM}:(OI)(CI)F"),
                &format!("{ADMINISTRATORS}:(OI)(CI)F"),
                &format!("{USERS}:(X,RA,RC,S)"),
            ],
        ));
        // The parent opens with the rights the reader asks for, which are the rights the list gives Users.
        let opened = open_parent_path(&parent).expect("the parent opens with the reader's rights");
        assert_eq!(rights_of_users(&opened), 0x0012_00a0);
        assert_eq!(crate::fsx::PARENT_ACCESS, 0x0012_00a0);
        assert_eq!(
            PUBLIC_ACCESS & !0x0012_00a9,
            0,
            "inside the rights on public"
        );
        drop(opened);
        // An elevated run holds the rights of Administrators, so nothing is refused to it.
        if !is_elevated() {
            assert!(fs::read_dir(&parent).is_err(), "the list right is refused");
            assert!(
                crate::fsx::open_folder_path(&parent).is_err(),
                "an open that asks for the list right is refused"
            );
        }
        let lists_pass = |file: &std::fs::File| {
            security_of(file).is_some_and(|security| {
                holder_passes(&crate::acl::system_sid(), security.dacl.as_deref())
            })
        };
        let handed = files_at(public.clone()).read_status_with(&lists_pass);
        let answer = check(handed, now());
        assert!(
            matches!(answer, Outcome::Good(_)),
            "{answer:?} {:?} {:?} {:?}",
            describe(&parent),
            describe(&scratch.join("HomeXDR").join("public")),
            describe(&file)
        );
        // The product's own read of the same chain, with the real owner rule. The lists are the agent's on
        // both kinds of run, so the owner alone decides: a standard run owns the chain and is refused for
        // it, and an elevated run's chain is the Administrators group's and reads as good.
        let real = check(files_at(public).read_status(), now());
        if is_elevated() {
            assert_eq!(
                owner_of(&open_parent_path(&parent).expect("the parent opens")),
                Some(crate::acl::administrators_sid()),
                "an elevated run's folder is the Administrators group's"
            );
            assert!(matches!(real, Outcome::Good(_)), "{real:?}");
        } else {
            assert_eq!(
                real,
                Outcome::Untrusted(Reason::Owner),
                "the agent's lists on a chain the user owns"
            );
        }
    }

    fn describe(path: &Path) -> String {
        let opened = if path.is_dir() {
            crate::fsx::open_folder_path(path).or_else(|_| open_parent_path(path))
        } else {
            fs::File::open(path).map_err(|_| 0)
        };
        let Ok(file) = opened else {
            return "no open".to_string();
        };
        let Some(security) = security_of(&file) else {
            return "no security".to_string();
        };
        let tag = |sid: &[u8]| {
            if sid == crate::acl::system_sid() {
                "system"
            } else if sid == crate::acl::administrators_sid() {
                "admins"
            } else if sid == crate::acl::sid_of(&[32, 545]) {
                "users"
            } else {
                "other"
            }
        };
        let rid = |sid: &[u8]| {
            sid.get(sid.len().saturating_sub(4)..)
                .and_then(|tail| <[u8; 4]>::try_from(tail).ok())
                .map(u32::from_le_bytes)
        };
        let entries = security.dacl.as_deref().and_then(parse).map(|list| {
            list.iter()
                .map(|e| {
                    format!(
                        "{:?}/{}/{:x}/{}/{:?}/{}",
                        e.kind,
                        e.inherit_only,
                        e.mask,
                        tag(&e.sid),
                        rid(&e.sid),
                        e.sid.len()
                    )
                })
                .collect::<Vec<_>>()
        });
        format!("owner={} dacl={entries:?}", tag(&security.owner))
    }
}
