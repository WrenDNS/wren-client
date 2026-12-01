// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform test of the stop signal on macOS (design section 5.3): `SIGTERM`, `SIGINT` and `SIGHUP`
//! set the stop flag. This test binary holds one test only, because the signal handler is process
//! wide and a signal sent to this process must not reach another test.

#![cfg(target_os = "macos")]

use wren_sys_macos::stop;

#[test]
fn each_stop_signal_sets_the_flag_once_the_handler_is_installed() {
    stop::install().expect("the handlers install");
    assert!(!stop::stop_requested());
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
        // SAFETY: the handler is installed above, so the signal runs it and returns.
        let rc = unsafe { libc::raise(signal) };
        assert_eq!(rc, 0, "raise {signal}");
        assert!(stop::stop_requested(), "signal {signal}");
    }
}
