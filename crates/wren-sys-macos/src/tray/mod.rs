// SPDX-License-Identifier: AGPL-3.0-or-later
//! The macOS tray's AppKit layer (design sections 2.3, 2.4, 2.6, 3.4, 5.2 and 5.4). It shows what
//! `wren-core` decides and reports what the system says; it decides nothing itself.
//!
//! Threads (design 3.4): the main thread runs `NSApplication` and everything AppKit. Other threads
//! (the driver and the reader in the `wren` program) talk to it only through [`command_channel`]: a
//! command is queued, and the main thread is woken with a message to its own object, so the command
//! is carried out on the main thread. The main thread reports back over the driver's message channel.
//!
//! The notification is asked for only from inside an app bundle; outside one the call is never made
//! (design 2.4, V5), see [`notify`].

mod notify;
mod ui;

pub use notify::{bundle_identifier, sign_in_balloon};
pub use ui::{Commands, Opener, RunArgs, UiCmd, UiSender, command_channel, run};
