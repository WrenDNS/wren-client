// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opening the explain link (design sections 3.4, 10.1): the desktop's `OpenURI` portal on the
//! session bus when it answers, else `xdg-open` with the address as its one argument. No shell
//! runs. The address is one `wren-core` has checked (`tray::open_argument`).

use std::process::{Command, Stdio};

use crate::bus::{Bus, dict, s};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const OPEN_IFACE: &str = "org.freedesktop.portal.OpenURI";

/// Hands `url` to the system. `true` when the portal took it or `xdg-open` started.
pub fn open(bus: &mut Bus, url: &str) -> bool {
    let portal_options = dict("v", Vec::new());
    if let Ok(options) = portal_options
        && bus
            .call(
                PORTAL,
                PORTAL_PATH,
                OPEN_IFACE,
                "OpenURI",
                &[s(""), s(url), options],
            )
            .is_ok()
    {
        return true;
    }
    spawn_xdg_open(url)
}

/// Starts `xdg-open` with the address as its one argument, and reaps it on a thread of its own.
fn spawn_xdg_open(url: &str) -> bool {
    let child = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}
