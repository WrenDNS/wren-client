// SPDX-License-Identifier: AGPL-3.0-or-later
//! The custom actions of the Wren Windows installer (design sections 5.3 and 7.1).
//!
//! The installer's tables call the exported functions below, one per action. Each one reads the
//! program path from its CustomActionData (the installer passes the value of the property named
//! after the action), does its one job and returns 0 or 1603. The DLL starts no child program,
//! opens no console and shows no window. It reads and writes nothing a standard user can write:
//! the only named object it opens is the stop event of each session, checked as design section 5.3
//! says.
//!
//! Everything is compiled for Windows only. On other systems the crate is empty, so the workspace
//! checks run there.

#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod msi;
mod task;
mod trays;

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Why an action failed: the source line that gave up and the code it had (an HRESULT, a Win32
/// code or 0). The installer's verbose log shows both, so a failure on a runner can be read.
#[derive(Debug, Clone, Copy)]
pub struct Failure {
    pub line: u32,
    pub code: i64,
}

impl Failure {
    pub fn at(line: u32, code: i64) -> Self {
        Self { line, code }
    }
}

/// `ERROR_SUCCESS`: the action worked.
const SUCCESS: u32 = 0;
/// `ERROR_INSTALL_FAILURE`: the action failed, so the installer rolls back (design 7.1).
const FAILURE: u32 = 1603;

/// Runs one action with the program path from its CustomActionData. A panic is caught here: it
/// must not cross the installer's call, and it fails the action instead. The outcome goes to the
/// installer's verbose log, where a failure shows the line and the code that gave up.
fn run(hinstall: u32, name: &str, body: impl FnOnce(&str) -> Result<(), Failure>) -> u32 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let data = msi::custom_action_data(hinstall)?;
        body(&data)
    }));
    match outcome {
        Ok(Ok(())) => {
            msi::log(hinstall, &format!("{name}: done"));
            SUCCESS
        }
        Ok(Err(failure)) => {
            msi::log(
                hinstall,
                &format!(
                    "{name}: failed at line {} with code 0x{:08X}",
                    failure.line, failure.code as u32
                ),
            );
            FAILURE
        }
        Err(_) => {
            msi::log(hinstall, &format!("{name}: panicked"));
            FAILURE
        }
    }
}

/// Deferred: stop every tray of the program before its files are replaced or removed (design
/// 5.3). Used on an uninstall (also the old release's uninstall inside an upgrade) and on a
/// repair, which starts the trays again afterwards; it is also the rollback of a start (design
/// 7.1). The stop writes its outcome to the installer's log: which trays ended after the stop
/// event and which the fallback ended.
#[unsafe(export_name = "WrenStopTrays")]
pub extern "system" fn wren_stop_trays(hinstall: u32) -> u32 {
    run(hinstall, "stop_all", |program| {
        trays::stop_all(program, &|line| msi::log(hinstall, line))
    })
}

/// Deferred: make or replace the scheduled task `\Wren\Tray` (design 5.1, 6 and 7.1), on an
/// install, an upgrade and a repair.
#[unsafe(export_name = "WrenRegisterTask")]
pub extern "system" fn wren_register_task(hinstall: u32) -> u32 {
    run(hinstall, "register", task::register)
}

/// Deferred: start the task once, so a tray starts in each signed-in session (design 7.1, V27).
/// Its rollback is [`wren_stop_trays`], which stops what this action started. It is also the
/// rollback of the stop on a repair: a failed repair starts the trays again.
#[unsafe(export_name = "WrenStartTask")]
pub extern "system" fn wren_start_task(hinstall: u32) -> u32 {
    run(hinstall, "start", task::start)
}

/// Deferred: check the task folder `\Wren` first on a repair (owner decision of 2026-12-02). A
/// folder that is not the package's fails the repair before the task is disabled or a tray is
/// stopped; a missing folder is fine. It changes nothing, so it has no rollback.
#[unsafe(export_name = "WrenCheckTaskFolder")]
pub extern "system" fn wren_check_task_folder(hinstall: u32) -> u32 {
    run(hinstall, "check", |program| {
        task::check_folder(program, &|line| msi::log(hinstall, line))
    })
}

/// Deferred: disable the task before the trays are stopped, on a repair and on an uninstall
/// (owner decision of 2026-12-02), so that a sign-in in between starts no tray that holds the old
/// file. A repair registers the task again after the files, which enables it; an uninstall removes
/// it. Its rollback is [`wren_enable_task`].
#[unsafe(export_name = "WrenDisableTask")]
pub extern "system" fn wren_disable_task(hinstall: u32) -> u32 {
    run(hinstall, "disable", |program| {
        task::disable(program, &|line| msi::log(hinstall, line))
    })
}

/// Rollback of [`wren_disable_task`]: enable the task again, so that a failed repair or a failed
/// uninstall leaves it enabled.
#[unsafe(export_name = "WrenEnableTask")]
pub extern "system" fn wren_enable_task(hinstall: u32) -> u32 {
    run(hinstall, "enable", |program| {
        task::enable(program, &|line| msi::log(hinstall, line))
    })
}

/// Rollback of a fresh install: remove the task the install made (design 7.1).
#[unsafe(export_name = "WrenRollbackRegisterTask")]
pub extern "system" fn wren_rollback_register_task(hinstall: u32) -> u32 {
    run(hinstall, "remove_ignoring_path", task::remove_ignoring_path)
}

/// Deferred: remove the task on uninstall (design 7.1).
#[unsafe(export_name = "WrenRemoveTask")]
pub extern "system" fn wren_remove_task(hinstall: u32) -> u32 {
    run(hinstall, "remove_ignoring_path", task::remove_ignoring_path)
}

/// Rollback of the uninstall and of a repair: register the task again (design 7.1).
#[unsafe(export_name = "WrenRollbackRemoveTask")]
pub extern "system" fn wren_rollback_remove_task(hinstall: u32) -> u32 {
    run(hinstall, "register", task::register)
}
