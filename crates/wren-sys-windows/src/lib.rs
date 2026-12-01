// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Windows native layer of the notice part (design sections 3.3, 3.4 and 4; contract sections 4
//! and 5): the access-list rules of the ownership test, the status and presence files, process facts,
//! and the system clock and local zone.
//!
//! Everything here is compiled for Windows only. On other systems the crate is empty.

#![cfg(target_os = "windows")]

// The test hooks (the `test-hooks` feature: test folders and names from the environment, the injected
// owner, the recording launcher, the test window messages) are for debug builds only. A release build
// with the feature does not compile, so no released program can have them, whatever its build asked for.
#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!(
    "the test-hooks feature is for debug builds only: a release build must not have the test hooks"
);

mod acl;
pub mod console;
mod fsx;
pub mod instance;
pub mod log;
mod notice_files;
mod paths;
mod procs;
mod security;
pub mod stop;
mod system;
pub mod tray;
pub mod watcher;

pub use instance::{WindowsInstance, take_named as take_instance_lock_named};
pub use log::{WindowsLog, open_log_at};
pub use notice_files::WindowsNoticeFiles;
pub use procs::{WindowsProcessInfo, start_value};
pub use security::{current_user_sid, is_elevated};
pub use system::{SystemClock, WindowsLocalTime};
