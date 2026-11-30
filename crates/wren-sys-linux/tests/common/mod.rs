// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers of the Linux platform tests (design section 11.2). Each test makes its files in a folder
//! of its own under the system's temporary folder, on the same file system as a real run.

#![cfg(target_os = "linux")]
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use wren_core::clock::UtcTime;
use wren_core::ifaces::NoticeFiles;
use wren_core::status::{Outcome, check};
use wren_core::time::parse_utc;
use wren_sys_linux::{LinuxNoticeFiles, effective_uid};

/// The wall clock the status tests use. The good files are written with the same time.
pub const NOW_TEXT: &str = "2026-11-30T09:00:00Z";

/// The uid of the normal user that the container's run of the tests uses.
pub const USER_UID: u32 = 1000;

/// Whether this test process runs as root.
pub fn is_root() -> bool {
    effective_uid() == 0
}

/// The fixed wall clock of the status tests.
pub fn now() -> UtcTime {
    parse_utc(NOW_TEXT).expect("the test time is valid")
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
        let path =
            std::env::temp_dir().join(format!("wren-platform-{}-{n}-{tag}", std::process::id()));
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
pub fn outcome(files: &LinuxNoticeFiles) -> Outcome {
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
