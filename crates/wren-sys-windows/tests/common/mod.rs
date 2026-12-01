// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers of the Windows platform tests (design section 11.2). Each test makes its files in a folder
//! of its own under the system's temporary folder, named `wren-test-*`, and removes it when it ends.
//! No test reads or changes the status folder of the computer: a test gives a folder as a parameter.

#![cfg(target_os = "windows")]
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use wren_core::clock::UtcTime;
use wren_core::ifaces::NoticeFiles;
use wren_core::status::{Outcome, check};
use wren_core::time::parse_utc;
use wren_sys_windows::{WindowsNoticeFiles, current_user_sid, is_elevated};

/// The wall clock the status tests use. The good files are written with the same time.
pub const NOW_TEXT: &str = "2026-11-30T09:00:00Z";

/// The file name of the status file (contract section 4).
pub const STATUS_NAME: &str = "notice.json";

/// The fixed wall clock of the status tests.
pub fn now() -> UtcTime {
    parse_utc(NOW_TEXT).expect("the test time is valid")
}

/// Whether this test run is elevated. A test that needs an Administrators- or SYSTEM-owned file skips
/// itself, with a line on the error stream, when this is false.
pub fn elevated_run() -> bool {
    is_elevated()
}

/// A folder of its own for one test, removed when the test ends.
pub struct Scratch {
    path: PathBuf,
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

impl Scratch {
    /// A new empty folder whose name holds the test's `tag`.
    pub fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("wren-test-{}-{n}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the scratch folder can be made");
        Self { path }
    }

    /// The folder's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A path inside the folder.
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A status file of contract schema 1 with the given time and `agent` value.
pub fn status_bytes(written_at: &str, agent: &str) -> Vec<u8> {
    wren_testwriter::status_json(written_at, agent)
}

/// Gives a folder the access list of `sddl` as a protected list, with the system's own parser of the
/// security descriptor language. Only an elevated run may set the access list of a folder it does not
/// own, so the callers of this helper check [`elevated_run`] first.
pub fn set_folder_access(folder: &Path, sddl: &str) {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };

    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `text` is a NUL-terminated wide string that lives for the call; the system allocates the
    // descriptor, which is freed below.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    };
    assert!(ok != 0, "the access list text must parse");
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = null_mut();
    // SAFETY: `descriptor` is the one the call above made; the out-pointers are valid for the call.
    let ok =
        unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) };
    assert!(ok != 0 && present != 0, "the access list text has a list");
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `path` is NUL-terminated and lives for the call; `dacl` points into `descriptor`, which is
    // still alive. No owner or group is set (null).
    let status = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            dacl,
            null_mut(),
        )
    };
    // SAFETY: `descriptor` was allocated by the system in the call above and is freed once, here.
    unsafe {
        LocalFree(descriptor as HLOCAL);
    }
    assert_eq!(status, 0, "the access list is set");
}

/// The status check of the files, at the test's fixed time.
pub fn outcome(files: &WindowsNoticeFiles) -> Outcome {
    check(files.read_status(), now())
}

/// Makes a junction at `link` that points to `target`, with the terminal's own `mklink`. A junction needs
/// no administrator right. The test fails when the link is not made.
pub fn make_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("cmd runs");
    assert!(
        status.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&status.stdout)
    );
}

/// Runs `job` on a thread and fails the test when it does not finish within `limit`. A check that blocks
/// would otherwise hang the test run.
pub fn finishes_within<T: Send + 'static>(
    limit: Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(_) => panic!("the job did not finish within {limit:?}"),
    }
}

/// A name for one test's lock or event: `prefix` with a suffix that is unique in this run, so no
/// test can use the product's own name or another test's.
pub fn unique_name(prefix: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!(
        "{prefix}.{}.{n}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    )
}

/// Makes a manual-reset event named `name`, as another program of this user would, and gives its
/// handle. With `sddl`, the event gets that security descriptor; without it, the security a program
/// gets when it names none. The test fails when the event is not made.
pub fn make_event(name: &str, sddl: Option<&str>) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::FromRawHandle;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::System::Threading::CreateEventW;

    let wide_name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    if let Some(sddl) = sddl {
        let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `text` is a NUL-terminated wide string that lives for the call; the system allocates
        // the descriptor, which is freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        };
        assert!(ok != 0, "the security text must parse: {sddl}");
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let given = if descriptor.is_null() {
        null()
    } else {
        &attributes as *const SECURITY_ATTRIBUTES
    };
    // SAFETY: `wide_name` is NUL-terminated and lives for the call; `given` is null or points at
    // `attributes`, whose descriptor is alive until it is freed below.
    let handle = unsafe { CreateEventW(given, 1, 0, wide_name.as_ptr()) };
    if !descriptor.is_null() {
        // SAFETY: `descriptor` was allocated by the system in the conversion above and is freed once.
        unsafe {
            LocalFree(descriptor as HLOCAL);
        }
    }
    assert!(!handle.is_null(), "the event is made");
    // SAFETY: `handle` is a new handle from `CreateEventW`, owned by nothing else.
    unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) }
}

/// Makes a folder (and its parents) that the user owns, as the product's own folder in the user's profile
/// is. A standard run owns what it makes. An elevated run makes folders owned by the Administrators group,
/// which the presence reader refuses as not the user's own (design 4.2), so the owner is set to the user.
pub fn make_user_folder(path: &Path) {
    fs::create_dir_all(path).expect("the folder is made");
    if is_elevated() {
        give_to_user(path);
    }
}

/// Sets the owner of `path` to the user of this run and leaves its access list as it is. Only an elevated
/// run needs this, and only an elevated run may do it to an object the Administrators group owns.
pub fn give_to_user(path: &Path) {
    let me = current_user_sid().expect("the user's SID");
    let done = Command::new("icacls")
        .arg(path)
        .arg("/setowner")
        .arg(format!("*{}", sid_text(&me)))
        .output()
        .expect("icacls runs");
    assert!(done.status.success(), "the owner is set to the user");
}

/// The text form of a binary SID, `S-1-5-...`.
pub fn sid_text(sid: &[u8]) -> String {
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

/// The SID of the Administrators group, `S-1-5-32-544`, in binary form: the owner the system gives to
/// what an elevated process makes.
pub const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];

/// The owner of the object at `path`, in binary form, read by the system's own call and not by the
/// product's reader, so a test can state an owner without the code it tests.
pub fn owner_of_path(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetLengthSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut owner: PSID = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `wide` is NUL-terminated and lives for the call. `owner` and `descriptor` are written by
    // the call; the owner points into the descriptor, which is freed below after the copy.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    assert!(status == 0 && !owner.is_null(), "the owner is read");
    // SAFETY: `owner` is a SID inside `descriptor`, which is alive until it is freed below. Its length
    // is read from its own header, and the bytes of that length are copied.
    let bytes = unsafe {
        let length = GetLengthSid(owner) as usize;
        std::slice::from_raw_parts(owner.cast::<u8>(), length).to_vec()
    };
    // SAFETY: `descriptor` was allocated by the system in the call above and is freed once, here.
    unsafe {
        LocalFree(descriptor as HLOCAL);
    }
    bytes
}

/// Writes one line to the error stream past the test harness. The harness keeps what a passing test
/// prints with the print macros, so a skip said that way never reaches the log of a run that passes. A
/// line written here does, on a line of its own, and it names no user, computer or path.
pub fn note(line: &str) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(format!("\nwren-test: {line}\n").as_bytes());
}

/// Whether the test named `test`, which needs an elevated run, runs. The answer goes to the log of the
/// run either way, so a run that passes shows which of these tests proved their case and which skipped.
pub fn runs_elevated(test: &str) -> bool {
    if elevated_run() {
        note(&format!("ran elevated: {test}"));
        true
    } else {
        note(&format!("skipped, this run is not elevated: {test}"));
        false
    }
}
