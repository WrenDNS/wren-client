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

mod msi;
mod task;
mod trays;

use std::panic::{AssertUnwindSafe, catch_unwind};

/// `ERROR_SUCCESS`: the action worked.
const SUCCESS: u32 = 0;
/// `ERROR_INSTALL_FAILURE`: the action failed, so the installer rolls back (design 7.1).
const FAILURE: u32 = 1603;

/// Runs one action with the program path from its CustomActionData. A panic is caught here: it
/// must not cross the installer's call, and it fails the action instead.
fn run(hinstall: u32, body: fn(&str) -> Result<(), ()>) -> u32 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let data = msi::custom_action_data(hinstall)?;
        body(&data)
    }));
    match outcome {
        Ok(Ok(())) => SUCCESS,
        _ => FAILURE,
    }
}

/// Deferred: stop every tray of the program before its files are replaced or removed (design
/// 5.3). Used at install, upgrade and uninstall; skipped on a repair (design 7.1).
#[unsafe(export_name = "WrenStopTrays")]
pub extern "system" fn wren_stop_trays(hinstall: u32) -> u32 {
    run(hinstall, trays::stop_all)
}

/// Deferred: make or replace the scheduled task `\Wren\Tray` (design 5.1, 6 and 7.1).
#[unsafe(export_name = "WrenRegisterTask")]
pub extern "system" fn wren_register_task(hinstall: u32) -> u32 {
    run(hinstall, task::register)
}

/// Deferred: start the task once, so a tray starts in each signed-in session (design 7.1, V27).
/// Its rollback is [`wren_stop_trays`], which stops what this action started.
#[unsafe(export_name = "WrenStartTask")]
pub extern "system" fn wren_start_task(hinstall: u32) -> u32 {
    run(hinstall, task::start)
}

/// Rollback of a fresh install: remove the task the install made (design 7.1).
#[unsafe(export_name = "WrenRollbackRegisterTask")]
pub extern "system" fn wren_rollback_register_task(hinstall: u32) -> u32 {
    run(hinstall, task::remove_ignoring_path)
}

/// Deferred: remove the task on uninstall (design 7.1).
#[unsafe(export_name = "WrenRemoveTask")]
pub extern "system" fn wren_remove_task(hinstall: u32) -> u32 {
    run(hinstall, task::remove_ignoring_path)
}

/// Rollback of the uninstall: register the task again (design 7.1).
#[unsafe(export_name = "WrenRollbackRemoveTask")]
pub extern "system" fn wren_rollback_remove_task(hinstall: u32) -> u32 {
    run(hinstall, task::register)
}
