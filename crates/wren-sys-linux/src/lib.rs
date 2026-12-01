// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Linux native layer of the notice part (design sections 3.3, 3.4 and 4): the status and
//! presence files through the system calls of design section 4, process facts from `/proc`, and
//! the system clock and local zone. It also holds the instance lock (5.2), the stop signal (5.3)
//! and the log file (6, 10.5).
//!
//! Everything here is compiled for Linux only. On other systems the crate is empty.

#![cfg(target_os = "linux")]

mod bus;
mod fsx;
mod item;
pub mod lock;
pub mod log;
mod notice_files;
mod notification;
mod open;
pub mod panic;
mod procs;
mod runtime_bus;
pub mod stop;
pub mod supervise;
mod system;
pub mod tray;
mod user_files;
mod watcher;

pub use lock::{InstanceLock, take as take_instance_lock};
pub use log::{LinuxLog, state_dir, state_dir_in};
pub use notice_files::{LinuxNoticeFiles, STATUS_DIR};
pub use procs::{LinuxProcessInfo, parse_session, parse_stat};
pub use system::{LinuxLocalTime, SystemClock, effective_uid};
