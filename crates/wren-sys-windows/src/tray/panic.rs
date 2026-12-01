// SPDX-License-Identifier: AGPL-3.0-or-later
//! Panics (design 3.2 and 10.2). A panic inside the driver's step (wren-core's decisions) is caught and
//! gives the step's safe answer, the fixed sentence alone. A panic anywhere else (the window procedure,
//! the reader, the native calls) ends the process with a non-zero code after one log line, so the
//! watcher starts the tray again. The hook logs only the source file's name and the line, never the
//! message, because a message can carry part of the string that caused it.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, set_hook};
use std::sync::atomic::{AtomicUsize, Ordering};

use wren_core::clock::Clock;
use wren_core::log::panic_site;

use super::config::LogSite;
use crate::system::SystemClock;

/// The exit code of a process that a panic outside the driver's step ended.
pub const EXIT_PANIC: i32 = 3;

/// The hidden window's number, set once the window exists, so the hook can take its icon down.
pub static WINDOW: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// True while this thread runs a guarded step, where a panic is caught and the process goes on.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `step`, catching a panic. `None` when it panicked (the hook has logged it).
pub fn guarded<R>(step: impl FnOnce() -> R) -> Option<R> {
    GUARDED.with(|flag| flag.set(true));
    let result = catch_unwind(AssertUnwindSafe(step)).ok();
    GUARDED.with(|flag| flag.set(false));
    result
}

/// Whether the calling thread is inside a guarded step.
fn in_guard() -> bool {
    GUARDED.with(Cell::get)
}

/// Installs the panic hook. It writes one line to the log (when this process may have one) and, for a
/// panic outside a guarded step, ends the process.
pub fn install(log: LogSite) {
    set_hook(Box::new(move |info| {
        let (file, line) = info
            .location()
            .map_or(("", 0), |place| (place.file(), place.line()));
        // The name is kept for the log line only: a few bytes, once per panic.
        let file: &'static str = Box::leak(file.to_owned().into_boxed_str());
        if let Some(mut open) = log.open() {
            let _ = open.write(SystemClock::new().wall(), panic_site(file, line));
        }
        if !in_guard() {
            super::ui::remove_icon_of(WINDOW.load(Ordering::SeqCst));
            std::process::exit(EXIT_PANIC);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_that_returns_gives_its_value_and_leaves_the_guard() {
        assert_eq!(guarded(|| 7), Some(7));
        assert!(!in_guard());
    }

    #[test]
    fn a_step_that_panics_gives_none_and_leaves_the_guard() {
        // The default hook prints to the test's stderr, which is fine here.
        let result = guarded(|| {
            if std::hint::black_box(true) {
                panic!("a test panic");
            }
            1
        });
        assert_eq!(result, None);
        assert!(!in_guard());
    }
}
