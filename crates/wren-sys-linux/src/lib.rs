// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Linux native layer of the notice part (design sections 3.3, 3.4 and 4): the status and
//! presence files through the system calls of design section 4, process facts from `/proc`, and
//! the system clock and local zone.
//!
//! Everything here is compiled for Linux only. On other systems the crate is empty.

#![cfg(target_os = "linux")]

mod fsx;
mod notice_files;
mod procs;
mod system;

pub use notice_files::{LinuxNoticeFiles, STATUS_DIR};
pub use procs::{LinuxProcessInfo, parse_session, parse_stat};
pub use system::{LinuxLocalTime, SystemClock, effective_uid};
