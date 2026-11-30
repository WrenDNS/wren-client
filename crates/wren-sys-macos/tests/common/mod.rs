// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers of the macOS platform tests (design section 11.2). Each test makes its files in a folder
//! of its own under the system's temporary folder, which the test run points at `/private/tmp`
//! (`TMPDIR`), on the same file system as a real run. The folder's name starts with `wren-test-`.

#![cfg(target_os = "macos")]
#![allow(dead_code)]

use std::fs;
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
