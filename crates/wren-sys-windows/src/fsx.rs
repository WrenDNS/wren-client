// SPDX-License-Identifier: AGPL-3.0-or-later
//! The opens, reads, renames and deletes of the notice files on Windows (design sections 4.1 and
//! 4.2): `NtCreateFile` with the flags the design names, relative to a folder handle, and the calls
//! on the handles it returns. Each `unsafe` block is one call, and each has a SAFETY comment.
//!
//! Every open of the notice files asks not to wait on an opportunistic lock (`FILE_COMPLETE_IF_OPLOCKED`)
//! and not to follow a link (`FILE_OPEN_REPARSE_POINT`); every handle is synchronous, so a read
//! returns when its data is in. The share mode is read, write and delete, so a replace by another
//! process (the agent's rename over the file) is not refused by this reader (design 4.1 step 4).

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_COMPLETE_IF_OPLOCKED, FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE,
    FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS,
    FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, FileRenameInformationEx, NtCreateFile,
    NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    HANDLE, NTSTATUS, STATUS_FILE_IS_A_DIRECTORY, STATUS_INVALID_DEVICE_REQUEST,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NO_SUCH_FILE,
    STATUS_NOT_A_DIRECTORY, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED,
    STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_PATH_NOT_FOUND, STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_SHARING_VIOLATION,
    STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TRAVERSE, FileDispositionInfo, GetFileInformationByHandle, READ_CONTROL,
    SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Kernel::OBJ_CASE_INSENSITIVE;

/// The share mode of every open of the notice files: read, write and delete (design 4.1, step 1 and 4).
pub const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// The options of every open of the notice files: no wait on an oplock, no link followed, and a
/// synchronous handle (design 4.1).
const NO_WAIT: u32 =
    FILE_COMPLETE_IF_OPLOCKED | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;

/// The rights a folder is opened with: list it, read its attributes and its access list, and wait on it.
pub const FOLDER_ACCESS: u32 =
    FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;

/// The rights a file is opened with to read it and check it.
pub const FILE_ACCESS: u32 = FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;

/// The rights the parent folder (`HomeXDR`) is opened with: traverse it, read its attributes and its access
/// list, and wait on it. The agent's access list gives Users exactly these (0x1200a0), and no right to list
/// the folder, so the open is allowed for a standard user and asks for nothing it does not need (design 4.1).
pub const PARENT_ACCESS: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;

/// The rights the status folder (`public`) is opened with, inside its parent handle: its attributes, its
/// access list and a wait. A name inside it is opened with the folder handle, so no list right is asked.
pub const PUBLIC_ACCESS: u32 = FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;

/// The offset of the root handle in the rename record: the width of its first (union) field, padded to
/// the width of a pointer (design 4.2 step 3). On a 64-bit system this is 8.
const RENAME_ROOT_AT: usize = size_of::<usize>();
/// The offset of the name in the rename record: after the root handle and the name length (4 bytes).
const RENAME_NAME_AT: usize = RENAME_ROOT_AT + size_of::<usize>() + 4;

/// What an NT open answered, as the notice files need it (design 4.1, steps 1 and 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A name that does not exist: the not-found answer of the design.
    NotFound,
    /// A name that exists, for a create that asks for a new one.
    Exists,
    /// Another handle holds the file in a way this open refuses: retried once by the reader.
    Sharing,
    /// A file where a folder was asked for.
    NotDirectory,
    /// A folder where a file was asked for.
    IsDirectory,
    /// A link or reparse point where none was allowed.
    Link,
    /// Any other failure, including an oplock break in progress (`STATUS_OPLOCK_BREAK_IN_PROGRESS`,
    /// which is a positive code, so it is not a success and is never read as one).
    Other,
}

/// The answer for an NT status code. Only the status `0` is a success of an open.
pub fn answer_of(status: NTSTATUS) -> Answer {
    match status {
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND | STATUS_NO_SUCH_FILE => {
            Answer::NotFound
        }
        STATUS_OBJECT_NAME_COLLISION => Answer::Exists,
        STATUS_SHARING_VIOLATION => Answer::Sharing,
        STATUS_NOT_A_DIRECTORY => Answer::NotDirectory,
        STATUS_FILE_IS_A_DIRECTORY => Answer::IsDirectory,
        STATUS_REPARSE_POINT_ENCOUNTERED => Answer::Link,
        _ => Answer::Other,
    }
}

/// The name of an absolute path as NT takes it: the path with the `\??\` prefix (design 4.1, step 1).
/// `None` for a path that is not absolute.
pub fn nt_path(path: &Path) -> Option<Vec<u16>> {
    if !path.is_absolute() {
        return None;
    }
    let mut name: Vec<u16> = r"\??\".encode_utf16().collect();
    name.extend(path.as_os_str().encode_wide());
    Some(name)
}

/// A name inside a folder, as NT takes it: UTF-16 without a terminator.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Opens or creates an object by name. With `root`, the name is relative to that folder handle; without
/// it, the name is an absolute NT path. `name` is UTF-16 without a terminator.
pub fn nt_open(
    root: Option<&File>,
    name: &[u16],
    access: u32,
    options: u32,
    disposition: u32,
) -> Result<File, NTSTATUS> {
    let Ok(bytes) = u16::try_from(name.len() * 2) else {
        return Err(STATUS_OBJECT_NAME_INVALID);
    };
    let text = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root.map_or(null_mut(), |dir| dir.as_raw_handle()),
        ObjectName: &text,
        Attributes: OBJ_CASE_INSENSITIVE as u32,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle: HANDLE = null_mut();
    // SAFETY: `IO_STATUS_BLOCK` is a plain C struct, and the zero value is valid for it.
    let mut status_block: IO_STATUS_BLOCK = unsafe { zeroed() };
    // SAFETY: `handle` and `status_block` live for the call and are written by it. `attributes` names
    // `text`, which names `name`; all three live until the call returns. The file size and the extended
    // attributes are not given (null and zero), and the allocation size is not used.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status_block,
            null(),
            0,
            SHARE_ALL,
            disposition,
            options,
            null(),
            0,
        )
    };
    finish_open(status, handle)
}

/// The result of an open from its status and the handle the call wrote. Only the status `0` is a plain
/// success. Another success status (`status >= 0`, such as `STATUS_OPLOCK_BREAK_IN_PROGRESS`, which the
/// system gives with a valid handle when the open asked not to wait on an oplock) is an error here, and
/// the handle it gave is closed, so no path keeps a handle it does not use. A failure status gives no
/// handle.
fn finish_open(status: NTSTATUS, handle: HANDLE) -> Result<File, NTSTATUS> {
    if status == 0 && !handle.is_null() {
        // SAFETY: the call succeeded, so `handle` is a new handle that nothing else holds. The new owner
        // is the only one that closes it.
        return Ok(File::from(unsafe { OwnedHandle::from_raw_handle(handle) }));
    }
    if status >= 0 && !handle.is_null() {
        // SAFETY: a success status other than 0 still gave a new handle, which nothing else holds. The
        // owner made here closes it when it goes out of scope.
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
    }
    Err(if status == 0 {
        STATUS_UNSUCCESSFUL
    } else {
        status
    })
}

/// Opens a folder by its absolute path, without following a link at its last part (design 4.1 step 1).
pub fn open_folder_path(path: &Path) -> Result<File, NTSTATUS> {
    let Some(name) = nt_path(path) else {
        return Err(STATUS_OBJECT_NAME_INVALID);
    };
    nt_open(
        None,
        &name,
        FOLDER_ACCESS,
        FILE_DIRECTORY_FILE | NO_WAIT,
        FILE_OPEN,
    )
}

/// Opens whatever is at an absolute path, without following a link at its last part, with the right to
/// read its attributes and nothing else (design 5.5, the parent `HomeXDR`). The object may be a folder,
/// a file or a link of either kind. The system gives the right to read the attributes of a name to
/// everyone who may list the folder it is in, so the access list of a planted link cannot refuse this
/// open. An open that also asks to list the object, to read its access list or to wait on it can be
/// refused by that list, so this handle is not a synchronous one: it serves only to ask for the
/// attributes, never to read.
pub fn open_for_attributes(path: &Path) -> Result<File, NTSTATUS> {
    let Some(name) = nt_path(path) else {
        return Err(STATUS_OBJECT_NAME_INVALID);
    };
    nt_open(
        None,
        &name,
        FILE_READ_ATTRIBUTES,
        FILE_COMPLETE_IF_OPLOCKED | FILE_OPEN_REPARSE_POINT,
        FILE_OPEN,
    )
}

/// Opens the parent folder of the status folder by its absolute path, without following a link at its last
/// part, with [`PARENT_ACCESS`] (design 4.1, the parent step). A link there opens as the link itself, which
/// the caller refuses on its attributes; nothing is read through it.
pub fn open_parent_path(path: &Path) -> Result<File, NTSTATUS> {
    let Some(name) = nt_path(path) else {
        return Err(STATUS_OBJECT_NAME_INVALID);
    };
    nt_open(
        None,
        &name,
        PARENT_ACCESS,
        FILE_DIRECTORY_FILE | NO_WAIT,
        FILE_OPEN,
    )
}

/// Opens a folder inside `parent`, with the rights given (the access of an existing folder).
pub fn open_folder_in(parent: &File, name: &str, access: u32) -> Result<File, NTSTATUS> {
    nt_open(
        Some(parent),
        &wide(name),
        access,
        FILE_DIRECTORY_FILE | NO_WAIT,
        FILE_OPEN,
    )
}

/// Makes a folder inside `parent`. Fails with `Answer::Exists` when the name is taken.
pub fn create_folder_in(parent: &File, name: &str, access: u32) -> Result<File, NTSTATUS> {
    nt_open(
        Some(parent),
        &wide(name),
        access,
        FILE_DIRECTORY_FILE | NO_WAIT,
        FILE_CREATE,
    )
}

/// Opens a file inside `folder`, with the rights and the disposition given.
pub fn open_file_in(
    folder: &File,
    name: &str,
    access: u32,
    disposition: u32,
) -> Result<File, NTSTATUS> {
    nt_open(
        Some(folder),
        &wide(name),
        access,
        FILE_NON_DIRECTORY_FILE | NO_WAIT,
        disposition,
    )
}

/// Makes a file inside `folder`. Fails with `Answer::Exists` when the name is taken, and never follows a
/// link of that name (the name of a link is refused, not its target).
pub fn create_file_in(folder: &File, name: &str, access: u32) -> Result<File, NTSTATUS> {
    nt_open(
        Some(folder),
        &wide(name),
        access,
        FILE_NON_DIRECTORY_FILE | NO_WAIT,
        FILE_CREATE,
    )
}

/// Reads at most `max` bytes of an open file. Nothing more is read, and the file is left open for the
/// caller to close.
pub fn read_bounded(file: &mut File, max: u64) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    Read::take(&mut *file, max).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Writes all of `bytes` to an open file.
pub fn write_all(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)
}

/// The attributes and the link count of an open file or folder (design 4.1 steps 2 and 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    /// The file attributes, as the system reports them for the handle.
    pub attributes: u32,
    /// The number of hard links to the file.
    pub links: u32,
}

/// The attributes and link count of an open handle. `None` when the system does not give them.
pub fn info_of(file: &File) -> Option<Info> {
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain C struct, and the zero value is valid for it.
    let mut raw: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    // SAFETY: the handle is live for the call (`file` is borrowed), and `raw` is written by the call.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut raw) };
    (ok != 0).then_some(Info {
        attributes: raw.dwFileAttributes,
        links: raw.nNumberOfLinks,
    })
}

/// Whether the object is a folder and not a link or other reparse point (design 4.1 step 2).
pub fn is_plain_dir(info: &Info) -> bool {
    info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
        && info.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

/// Whether the object is a file and not a folder, a link or other reparse point (design 4.1 step 5).
pub fn is_plain_file(info: &Info) -> bool {
    info.attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0
}

/// Sets one class of information on an open handle, with its record.
fn set_info(file: &File, class: i32, record: &[u8]) -> io::Result<()> {
    let Ok(len) = u32::try_from(record.len()) else {
        return Err(io::Error::other("record too long"));
    };
    // SAFETY: the handle is live for the call, and `record` is valid for `len` bytes for the call. The
    // class is one of the file information classes named by the callers.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            class,
            record.as_ptr().cast::<c_void>(),
            len,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Marks an open file for deletion when its last handle closes (design 4.2, step 4 and the own-file
/// delete). The file is removed by the close, not by its name, so the file deleted is the one held open.
pub fn delete_on_close(file: &File) -> io::Result<()> {
    // FILE_DISPOSITION_INFO is one BOOLEAN: true marks the file for deletion.
    set_info(file, FileDispositionInfo, &[1])
}

/// Renames an open file to `name` inside `folder`, replacing a file of that name (design 4.2 step 3).
/// The rename is made by `NtSetInformationFile`: the Win32 call `SetFileInformationByHandle` refuses a
/// root folder handle (ERROR_INVALID_PARAMETER, found by test), and the name must be relative to the
/// folder that was checked, not to a path.
///
/// The first try is the rename class with flags (`FileRenameInformationEx`), with the replace flag and
/// the flag that replaces a file other handles hold open with delete sharing: a reader of the old file
/// (the agent, another tray, a scanner) keeps its handle and the bytes it opened, and the name gets the
/// new file. The rename class without flags refuses to replace a file while any other handle is open on
/// it, so each read of the presence file at the moment of a write would lose that write. A system or a
/// file system that does not know the class with flags gets the class without them.
pub fn rename_into(file: &File, folder: &File, name: &str) -> io::Result<()> {
    let root = folder.as_raw_handle() as usize;
    let name = wide(name);
    let with_flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
    let status = match set_rename(file, FileRenameInformationEx, with_flags, root, &name)? {
        status if flags_not_known(status) => {
            set_rename(file, FileRenameInformation, REPLACE_IF_EXISTS, root, &name)?
        }
        status => status,
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "the rename failed with status {status:#x}"
        )))
    }
}

/// The first field of the rename record without flags: the boolean `ReplaceIfExists`, true.
const REPLACE_IF_EXISTS: u32 = 1;

/// Whether a status says that the system, or the file system of the folder, does not know the rename
/// class with flags or one of its flags. Any other status is the answer of the rename itself.
fn flags_not_known(status: NTSTATUS) -> bool {
    matches!(
        status,
        STATUS_INVALID_INFO_CLASS
            | STATUS_INVALID_PARAMETER
            | STATUS_NOT_SUPPORTED
            | STATUS_NOT_IMPLEMENTED
            | STATUS_INVALID_DEVICE_REQUEST
    )
}

/// One rename call of the class given, with `first` as the first field of its record (the flags, or the
/// replace boolean). Gives the status of the call.
fn set_rename(
    file: &File,
    class: i32,
    first: u32,
    root: usize,
    name: &[u16],
) -> io::Result<NTSTATUS> {
    let bytes =
        rename_record(first, root, name).ok_or_else(|| io::Error::other("name too long"))?;
    // The record holds a handle, so it starts on a boundary the width of a pointer.
    let record = aligned_words(&bytes);
    let Ok(len) = u32::try_from(bytes.len()) else {
        return Err(io::Error::other("record too long"));
    };
    // SAFETY: `IO_STATUS_BLOCK` is a plain C struct, and the zero value is valid for it.
    let mut block: IO_STATUS_BLOCK = unsafe { zeroed() };
    // SAFETY: the handle is live for the call, `block` lives for the call and is written by it, and
    // `record` holds at least `len` bytes (`bytes.len()` rounded up to whole words), aligned, for the
    // call. The class is one of the two rename classes of the system, which share one record layout.
    Ok(unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut block,
            record.as_ptr().cast::<c_void>(),
            len,
            class,
        )
    })
}

/// The bytes as 64-bit words in memory order, so that the buffer starts on an 8-byte boundary and the
/// handle inside a record is aligned. The last word is padded with zero bytes. Windows runs on little
/// endian processors only, so the words hold the bytes in order.
fn aligned_words(bytes: &[u8]) -> Vec<u64> {
    bytes
        .chunks(8)
        .map(|chunk| {
            let mut word = [0_u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            u64::from_le_bytes(word)
        })
        .collect()
}

/// The length in bytes of a name of `units` UTF-16 units, as the record's length field holds it. `None`
/// when it does not fit that field.
fn name_length(units: usize) -> Option<u32> {
    u32::try_from(units.checked_mul(2)?).ok()
}

/// The record of a rename to `name` in the folder whose handle is `root` (design 4.2 step 3): the
/// first field (the flags of the class with flags, or the replace boolean of the class without), the
/// root handle at the pointer offset, the name length in bytes, and the name. `None` when the name is
/// too long for the record's length field.
pub fn rename_record(first: u32, root: usize, name: &[u16]) -> Option<Vec<u8>> {
    let bytes = name_length(name.len())?;
    let mut record = Vec::with_capacity(RENAME_NAME_AT + name.len() * 2);
    // The first (union) field of the record.
    record.extend_from_slice(&first.to_le_bytes());
    record.resize(RENAME_ROOT_AT, 0);
    record.extend_from_slice(&root.to_le_bytes());
    record.extend_from_slice(&bytes.to_le_bytes());
    for unit in name {
        record.extend_from_slice(&unit.to_le_bytes());
    }
    Some(record)
}

/// Deletes the file or link `name` inside `folder` by its own handle, opened without following a link
/// (design 4.2 step 2: the name is removed, never its target).
pub fn delete_in(folder: &File, name: &str) -> io::Result<()> {
    let file = open_file_in(folder, name, DELETE | SYNCHRONIZE, FILE_OPEN)
        .map_err(|_| io::Error::other("the file to delete cannot be opened"))?;
    delete_on_close(&file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, WRITE_OWNER};

    #[test]
    fn each_status_has_its_answer_and_an_oplock_break_is_never_a_success() {
        assert_eq!(answer_of(STATUS_OBJECT_NAME_NOT_FOUND), Answer::NotFound);
        assert_eq!(answer_of(STATUS_OBJECT_PATH_NOT_FOUND), Answer::NotFound);
        assert_eq!(answer_of(STATUS_NO_SUCH_FILE), Answer::NotFound);
        assert_eq!(answer_of(STATUS_OBJECT_NAME_COLLISION), Answer::Exists);
        assert_eq!(answer_of(STATUS_SHARING_VIOLATION), Answer::Sharing);
        assert_eq!(answer_of(STATUS_NOT_A_DIRECTORY), Answer::NotDirectory);
        assert_eq!(answer_of(STATUS_FILE_IS_A_DIRECTORY), Answer::IsDirectory);
        assert_eq!(answer_of(STATUS_REPARSE_POINT_ENCOUNTERED), Answer::Link);
        // STATUS_OPLOCK_BREAK_IN_PROGRESS is 0x108, a positive code: it must be an error here.
        assert_eq!(answer_of(0x0000_0108), Answer::Other);
        assert_eq!(
            answer_of(0xC000_0022_u32 as i32),
            Answer::Other,
            "access denied"
        );
    }

    #[test]
    fn an_open_gives_a_file_only_for_status_zero_and_a_handle() {
        // A failure status, or a success with no handle, gives an error and nothing to close.
        assert_eq!(
            finish_open(STATUS_OBJECT_NAME_NOT_FOUND, null_mut()).err(),
            Some(STATUS_OBJECT_NAME_NOT_FOUND)
        );
        assert_eq!(
            finish_open(0, null_mut()).err(),
            Some(STATUS_UNSUCCESSFUL),
            "status 0 with no handle is not an open file"
        );
        // The oplock break is a success code with a handle: tested with a real oplock in tests/oplock.rs.
        assert_eq!(finish_open(0x0000_0108, null_mut()).err(), Some(0x108));
    }

    #[test]
    fn a_path_becomes_an_nt_path_only_when_it_is_absolute() {
        let path = Path::new(r"C:\ProgramData\HomeXDR\public");
        let name = nt_path(path).expect("absolute");
        let text = String::from_utf16(&name).expect("utf-16");
        assert_eq!(text, r"\??\C:\ProgramData\HomeXDR\public");
        assert!(nt_path(Path::new(r"relative\public")).is_none());
    }

    #[test]
    fn the_folder_and_file_rights_hold_the_read_control_the_checks_need() {
        assert_ne!(FOLDER_ACCESS & READ_CONTROL, 0);
        assert_ne!(FILE_ACCESS & READ_CONTROL, 0);
        assert_ne!(FILE_ACCESS & FILE_READ_DATA, 0);
        assert_eq!(
            FILE_ACCESS & WRITE_OWNER,
            0,
            "the reader never asks to change an owner"
        );
        assert_eq!(FILE_GENERIC_READ & FILE_READ_DATA, FILE_READ_DATA);
    }

    #[test]
    fn the_plain_checks_refuse_a_link_and_a_folder_in_the_wrong_place() {
        let folder = Info {
            attributes: FILE_ATTRIBUTE_DIRECTORY,
            links: 1,
        };
        assert!(is_plain_dir(&folder));
        assert!(!is_plain_file(&folder));
        let junction = Info {
            attributes: FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
            links: 1,
        };
        assert!(!is_plain_dir(&junction));
        let link = Info {
            attributes: FILE_ATTRIBUTE_REPARSE_POINT,
            links: 1,
        };
        assert!(!is_plain_file(&link));
        let file = Info {
            attributes: 0x20,
            links: 2,
        };
        assert!(
            is_plain_file(&file),
            "the link count is not part of the file check"
        );
    }

    #[test]
    fn the_rename_record_has_the_flag_the_root_the_length_and_the_name_at_their_offsets() {
        let name = wide("xdr-presence.json");
        let record = rename_record(1, 0x1234_5678_9abc, &name).expect("a short name fits");
        assert_eq!(record.len(), RENAME_NAME_AT + name.len() * 2);
        assert_eq!(&record[0..4], &1_u32.to_le_bytes(), "replace if exists");
        let flagged = rename_record(3, 0x1234_5678_9abc, &name).expect("a short name fits");
        assert_eq!(&flagged[0..4], &3_u32.to_le_bytes(), "the flags");
        assert_eq!(
            &flagged[4..],
            &record[4..],
            "the rest of the record is the same"
        );
        assert_eq!(
            &record[4..RENAME_ROOT_AT],
            &[0_u8; 4][..RENAME_ROOT_AT - 4],
            "padding is zero"
        );
        assert_eq!(
            &record[RENAME_ROOT_AT..RENAME_ROOT_AT + size_of::<usize>()],
            &0x1234_5678_9abc_usize.to_le_bytes(),
            "root handle"
        );
        let length = (name.len() * 2) as u32;
        assert_eq!(
            &record[RENAME_NAME_AT - 4..RENAME_NAME_AT],
            &length.to_le_bytes(),
            "name length in bytes"
        );
        let units: Vec<u16> = record[RENAME_NAME_AT..]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(units, name);
        assert_eq!(
            RENAME_NAME_AT, 20,
            "the name starts at byte 20 on a 64-bit system"
        );
    }

    #[test]
    fn the_rename_record_is_copied_into_an_aligned_buffer_with_every_byte_in_order() {
        let record = rename_record(1, 0x1234_5678_9abc, &wide("xdr-presence.json")).expect("fits");
        let words = aligned_words(&record);
        assert_eq!(words.as_ptr() as usize % 8, 0, "aligned on 8 bytes");
        assert_eq!(words.len(), record.len().div_ceil(8));
        // SAFETY: the words are `words.len() * 8` initialised bytes of one allocation.
        let seen = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), record.len()) };
        assert_eq!(seen, &record[..], "the bytes are the record's, in order");
        assert!(aligned_words(&[]).is_empty());
    }

    #[test]
    fn the_rename_with_flags_replaces_an_open_file_and_falls_back_only_when_it_is_not_known() {
        assert_eq!(
            FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS,
            3,
            "replace, and replace a file that other handles hold open"
        );
        assert_eq!(FileRenameInformationEx, 65);
        assert_eq!(FileRenameInformation, 10);
        for status in [
            STATUS_INVALID_INFO_CLASS,
            STATUS_INVALID_PARAMETER,
            STATUS_NOT_SUPPORTED,
            STATUS_NOT_IMPLEMENTED,
            STATUS_INVALID_DEVICE_REQUEST,
        ] {
            assert!(flags_not_known(status), "{status:#x}");
        }
        // A refusal of the rename itself is final: access denied, a sharing violation, a folder in the
        // way. So is success.
        for status in [
            0xC000_0022_u32 as i32,
            STATUS_SHARING_VIOLATION,
            STATUS_OBJECT_NAME_COLLISION,
            STATUS_FILE_IS_A_DIRECTORY,
            0,
        ] {
            assert!(!flags_not_known(status), "{status:#x}");
        }
    }

    #[test]
    fn a_name_too_long_for_its_length_field_is_refused_not_truncated() {
        assert_eq!(name_length(10), Some(20));
        assert_eq!(name_length(u32::MAX as usize / 2), Some(u32::MAX - 1));
        assert_eq!(name_length(u32::MAX as usize / 2 + 1), None);
    }
}
