// SPDX-License-Identifier: AGPL-3.0-or-later
//! Logic and texts of the Wren tray. This crate makes no OS call and does no I/O.

#![warn(missing_docs)]

pub mod art;
pub mod clock;
pub mod dbus;
pub mod driver;
pub mod explain_url;
pub mod ifaces;
pub mod instance;
pub mod linux_tray;
pub mod log;
pub mod macos_tray;
pub mod panel;
pub mod parts;
pub mod status;
pub mod text;
pub mod texts;
pub mod time;
pub mod tray;
pub mod watch;
