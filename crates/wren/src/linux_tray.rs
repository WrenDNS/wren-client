// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Linux entry points of the program (design sections 5.1 and 5.2): `wren --tray` runs the tray
//! of this session, and `wren` with no argument is the watcher that keeps the tray running. Both
//! install the stop signals first (design 5.3).

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::ExitCode;

use wren_sys_linux::tray::{self, Options};
use wren_sys_linux::{STATUS_DIR, effective_uid, state_dir, stop, supervise};

/// `wren --tray`: the tray of this session. Its exit code is 0 for a clean stop (design 5.3).
pub fn run_tray() -> ExitCode {
    // Without the handlers a stop signal ends the process at once; the tray then leaves its presence
    // file behind, which the agent reports as stale. The failure is not fatal: the tray still runs.
    let _ = stop::install();
    let options = Options {
        status_dir: PathBuf::from(STATUS_DIR),
        runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        state_dir: state_dir(
            std::env::var_os("XDG_STATE_HOME").as_deref(),
            effective_uid(),
        ),
        bus_path: None,
        stop: stop::flag(),
    };
    ExitCode::from(tray::run(options))
}

/// `wren` with no argument: the watcher (design 5.1). It starts `wren --tray` and restarts it.
pub fn run_watcher() -> ExitCode {
    let _ = stop::install();
    match std::env::current_exe() {
        Ok(exe) => ExitCode::from(supervise::supervise(&exe, stop::flag())),
        Err(_) => ExitCode::from(1),
    }
}
