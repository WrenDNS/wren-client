// SPDX-License-Identifier: AGPL-3.0-or-later
//! The macOS native layer of the notice part (design sections 3.3, 3.4 and 4; contract sections 4
//! and 5): the status and presence files through the system calls of design section 4, the
//! extended access lists that the ownership test reads, process facts through `proc_pidinfo`, and
//! the system clock and local zone. It also holds the instance lock (5.2), the stop signal (5.3)
//! and the log file (6, 10.5).
//!
//! Everything here is compiled for macOS only. On other systems the crate is empty.

#![cfg(target_os = "macos")]

mod acl;
mod fsx;
pub mod lock;
pub mod log;
mod notice_files;
mod procs;
pub mod stop;
mod system;
pub mod tray;
mod user_files;

pub use lock::{InstanceLock, take as take_instance_lock};
pub use log::MacosLog;
pub use notice_files::{MacosNoticeFiles, STATUS_DIR};
pub use procs::MacosProcessInfo;
pub use system::{MacosLocalTime, SystemClock, effective_uid, home_dir};
