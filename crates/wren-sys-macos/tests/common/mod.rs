// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers of the macOS platform tests (design section 11.2). Each test makes its files in a folder
//! of its own under the system's temporary folder, which the test run points at `/private/tmp`
//! (`TMPDIR`), on the same file system as a real run. The folder's name starts with `wren-test-`.

#![cfg(target_os = "macos")]
#![allow(dead_code)]

use std::ffi::{c_int, c_void};
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use wren_core::clock::UtcTime;
use wren_core::ifaces::NoticeFiles;
use wren_core::status::{Outcome, check};
use wren_core::time::parse_utc;
use wren_sys_macos::{MacosNoticeFiles, effective_uid};

/// The wall clock the status tests use. The good files are written with the same time.
pub const NOW_TEXT: &str = "2026-11-30T09:00:00Z";

/// A uid that is neither root nor the test's own user. The owner checks are exact, and a root run
/// makes files owned by this number to see them refused. It need not name an account.
pub const USER_UID: u32 = 1000;

/// Whether this test process runs as root.
pub fn is_root() -> bool {
    effective_uid() == 0
}

/// The fixed wall clock of the status tests.
pub fn now() -> UtcTime {
    parse_utc(NOW_TEXT).expect("the test time is valid")
}

/// The account name of uid 0 or of the running user, for `chmod +a`. It is asked for at run time and
/// never written into the repository. No other user is named.
pub fn account_of(uid: u32) -> String {
    if uid == 0 {
        return "root".to_owned();
    }
    assert_eq!(
        uid,
        effective_uid(),
        "the tests name only root and the running user"
    );
    let out = Command::new("/usr/bin/id")
        .arg("-un")
        .output()
        .expect("id runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Adds an access-list entry with `chmod +a`, for example `everyone allow write`.
pub fn chmod_acl(path: &Path, spec: &str) {
    let status = Command::new("/bin/chmod")
        .arg("+a")
        .arg(spec)
        .arg(path)
        .status()
        .expect("chmod runs");
    assert!(status.success(), "chmod +a {spec} failed");
}

// The calls that put an access list on a file from the system's stored form of it.
unsafe extern "C" {
    fn acl_copy_int(buf: *const c_void) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, acl: *mut c_void, acl_type: c_int) -> c_int;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// The rights bit that the system reads as "all rights" (`KAUTH_ACE_GENERIC_ALL`).
pub const GENERIC_ALL: u32 = 1 << 21;
/// The rights bit that the system reads as "every write right" (`KAUTH_ACE_GENERIC_WRITE`).
pub const GENERIC_WRITE: u32 = 1 << 23;

/// Gives `path` an access list of one allow entry for everyone whose rights word is `rights`, bit
/// for bit. `chmod +a` has no name for some bits, and the list calls of the C library refuse them,
/// so the list is made in the system's stored form (`kauth_filesec`, big-endian): the magic number,
/// an empty owner and group, one entry, no flags, then the entry's identifier (the group
/// `everyone`), its kind (allow) and its rights. The caller owns `path`.
pub fn raw_acl_for_everyone(path: &Path, rights: u32) {
    let everyone = [
        0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0, 0, 0, 0x0c,
    ];
    let mut stored = Vec::new();
    stored.extend_from_slice(&0x012c_c16d_u32.to_be_bytes());
    stored.extend_from_slice(&[0; 32]);
    stored.extend_from_slice(&1_u32.to_be_bytes());
    stored.extend_from_slice(&0_u32.to_be_bytes());
    stored.extend_from_slice(&everyone);
    stored.extend_from_slice(&1_u32.to_be_bytes());
    stored.extend_from_slice(&rights.to_be_bytes());
    // SAFETY: `stored` is a whole stored list of one entry, and it lives for the call.
    let acl = unsafe { acl_copy_int(stored.as_ptr().cast()) };
    assert!(!acl.is_null(), "the stored list is taken");
    let file = fs::File::open(path).expect("the path opens");
    // SAFETY: the descriptor is live for the call, and `acl` is the live list made above.
    let rc = unsafe { acl_set_fd_np(file.as_raw_fd(), acl, 0x0000_0100) };
    // SAFETY: `acl` came from `acl_copy_int` above and is freed here, once.
    let _ = unsafe { acl_free(acl) };
    assert_eq!(rc, 0, "the list is set");
}

/// Sets or clears the user-immutable flag of `path` with `chflags`.
pub fn set_uchg(path: &Path, on: bool) {
    let flag = if on { "uchg" } else { "nouchg" };
    let status = Command::new("/usr/bin/chflags")
        .arg(flag)
        .arg(path)
        .status()
        .expect("chflags runs");
    assert!(status.success(), "chflags {flag} failed");
}

/// Clears the user-immutable flag of every path it holds when dropped, so a test folder can be
/// removed after a test that set the flag. Declare it after the folder it clears, so it drops first.
pub struct Immutable(pub Vec<PathBuf>);

impl Drop for Immutable {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = Command::new("/usr/bin/chflags")
                .arg("nouchg")
                .arg(path)
                .status();
        }
    }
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

/// The status check of the files, at the test's fixed time.
pub fn outcome(files: &MacosNoticeFiles) -> Outcome {
    check(files.read_status(), now())
}

/// Runs `sudo -n` with `args`. `false` when sudo is not allowed without a password, or the command
/// fails. Only the callers below use it, and only on paths inside a `wren-test-` folder.
fn sudo(args: &[&str]) -> bool {
    Command::new("/usr/bin/sudo")
        .arg("-n")
        .arg("--")
        .args(args)
        .status()
        .is_ok_and(|status| status.success())
}

/// Whether a command may be run as root with `sudo -n`.
pub fn can_sudo() -> bool {
    is_root() || sudo(&["/usr/bin/true"])
}

/// Makes `path` root's own with `mode`, with `sudo -n` when this process is not root. The path must
/// be inside a `wren-test-` folder.
pub fn make_root_owned(path: &Path, mode: &str) {
    let text = path.to_str().expect("the test path is text");
    assert!(
        text.contains("/wren-test-"),
        "root commands run only inside a wren-test- folder"
    );
    let owner = if is_root() {
        run_plain("/usr/sbin/chown", &["root:wheel", text])
    } else {
        sudo(&["/usr/sbin/chown", "root:wheel", text])
    };
    assert!(owner, "chown to root failed");
    let moded = if is_root() {
        run_plain("/bin/chmod", &[mode, text])
    } else {
        sudo(&["/bin/chmod", mode, text])
    };
    assert!(moded, "chmod {mode} failed");
}

/// Adds an access-list entry to a path that root owns, with `sudo -n` when this process is not root.
pub fn root_acl(path: &Path, spec: &str) {
    root_acl_args(path, &["+a", spec]);
}

/// Adds an access-list entry at position `index` of the list of a path that root owns.
pub fn root_acl_at(path: &Path, index: u32, spec: &str) {
    root_acl_args(path, &["+a#", &index.to_string(), spec]);
}

fn root_acl_args(path: &Path, args: &[&str]) {
    let text = path.to_str().expect("the test path is text");
    assert!(
        text.contains("/wren-test-"),
        "root commands run only inside a wren-test- folder"
    );
    let mut all = vec!["/bin/chmod"];
    all.extend_from_slice(args);
    all.push(text);
    let done = if is_root() {
        run_plain(all[0], &all[1..])
    } else {
        sudo(&all)
    };
    assert!(done, "chmod {args:?} failed");
}

fn run_plain(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .status()
        .is_ok_and(|status| status.success())
}

/// Removes a folder that holds files of root's, when dropped. Declare it after the `Scratch` it
/// lives in, so it drops first. The path must be inside a `wren-test-` folder.
pub struct RootCleanup(pub PathBuf);

impl Drop for RootCleanup {
    fn drop(&mut self) {
        let Some(text) = self.0.to_str() else {
            return;
        };
        if !text.contains("/wren-test-") {
            return;
        }
        if is_root() {
            let _ = run_plain("/bin/rm", &["-rf", text]);
        } else {
            let _ = sudo(&["/bin/rm", "-rf", text]);
        }
    }
}

/// Runs `job` on a thread and fails the test when it does not finish within `limit`. A check that
/// blocks on a FIFO would otherwise hang the test run.
pub fn finishes_within<T: Send + 'static>(
    limit: Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(_) => panic!("the job did not finish within {limit:?}"),
    }
}
