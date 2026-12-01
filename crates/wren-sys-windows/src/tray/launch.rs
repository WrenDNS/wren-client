// SPDX-License-Identifier: AGPL-3.0-or-later
//! How an explain link is opened (design 3.4 and 10.1). The decision and the argument come from
//! wren-core (`tray::choose`); this only hands the argument to the system.
//!
//! The system's handler is `ShellExecuteW` with the verb `open` and the checked address as the file.
//! No command line is built and no shell runs. The test hooks replace the handler with a recorder,
//! which writes the argument to the test's probe file instead of opening a browser.

/// The way a chosen link is handed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opener {
    /// The system's URL handler, through `ShellExecuteW` (the product's way).
    Shell,
    /// Records the argument that would be passed, and opens nothing (test hooks only).
    #[cfg(feature = "test-hooks")]
    Record,
}
