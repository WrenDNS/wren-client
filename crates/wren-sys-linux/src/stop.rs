// SPDX-License-Identifier: AGPL-3.0-or-later
//! The stop signal on Linux (design section 5.3): `SIGTERM`, `SIGINT` and `SIGHUP` give the same
//! clean stop as the program's own stop. The handler only sets a flag; the program polls it.

use std::io;
use std::mem::zeroed;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by the handler when a stop signal arrives.
static STOP: AtomicBool = AtomicBool::new(false);

/// The signals that stop the program cleanly (design 5.3).
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// The handler: a store to an atomic flag, which is safe in a signal handler.
extern "C" fn on_stop(_signal: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Installs the handler for the three stop signals. Returns the first error the system gives.
pub fn install() -> io::Result<()> {
    for signal in STOP_SIGNALS {
        // SAFETY: a zeroed `sigaction` is a valid value; its handler and mask are set below.
        let mut action: libc::sigaction = unsafe { zeroed() };
        action.sa_sigaction = on_stop as *const () as libc::sighandler_t;
        // SAFETY: `sa_mask` is a valid set for the call to clear.
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        // SAFETY: `action` lives for the call. The old action is not wanted, so the pointer is null.
        let rc = unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Whether a stop signal has arrived since the program started.
pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// The flag the handler sets, for the tray and the watcher to read.
pub fn flag() -> &'static AtomicBool {
    &STOP
}
