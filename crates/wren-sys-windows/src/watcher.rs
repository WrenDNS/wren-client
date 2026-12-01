// SPDX-License-Identifier: AGPL-3.0-or-later
//! The watcher (design section 5.1): `wren` started with no argument on Windows starts `wren --tray`
//! as its child and waits. The restart rule is wren-core's (`watch::Backoff`); this file starts the
//! child, waits for it and checks the stop event during the wait. The watcher reads no file, holds no
//! lock and shows nothing.

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use wren_core::watch::{Backoff, Next};

use crate::stop::{is_signalled, wait_named};

/// The argument that starts the tray in the child.
pub const TRAY_ARGUMENT: &str = "--tray";

/// Runs the watcher until the child ends with code 0 or the stop event is signalled. Returns the
/// watcher's exit code, which is 0 for both. The child is started from the program's own path, never
/// through a shell or a search path.
pub fn run(stop_name: &str) -> u8 {
    let Some(program) = own_program() else {
        return 1;
    };
    let mut backoff = Backoff::new();
    loop {
        let started = Instant::now();
        let code = Command::new(&program)
            .arg(TRAY_ARGUMENT)
            .status()
            .ok()
            .and_then(|status| status.code());
        match backoff.after_exit(code, started.elapsed()) {
            Next::Finish => return 0,
            Next::Restart(wait) => {
                if is_signalled(stop_name) || wait_named(stop_name, wait) {
                    return 0;
                }
            }
        }
    }
}

/// The path of this program, as the system gives it.
fn own_program() -> Option<PathBuf> {
    std::env::current_exe().ok()
}
