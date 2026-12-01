// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sign-in notification on Linux (design sections 2.4 and 10.1): one `Notify` call on the
//! session bus, with the words `wren-core` decided, the hint `desktop-entry` set to `wren`, and the
//! action that opens the explain link when the link is valid. The answer that counts as shown is
//! the id the service returns (design 2.4).

use wren_core::linux_tray::Balloon;

use crate::bus::{Bus, array, dict, i, s, u, variant};

/// The notification service's name and object path.
const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const IFACE: &str = "org.freedesktop.Notifications";
/// The action key of the explain link.
pub const OPEN_ACTION: &str = "open";

/// A notification the service took: the id it gave, and the bus name of the connection that
/// answered. An `ActionInvoked` signal counts only from that connection
/// (`wren_core::linux_tray::action_is_ours`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The id the service returned.
    pub id: u32,
    /// The unique bus name of the service's connection. Empty when the reply named none.
    pub by: String,
}

/// Sends the notification. What the service answered, or `None` when there is no service or it
/// refused.
pub fn notify(bus: &mut Bus, balloon: &Balloon, action_label: &str) -> Option<Shown> {
    let actions: Vec<String> = if balloon.link.is_some() {
        vec![OPEN_ACTION.to_owned(), action_label.to_owned()]
    } else {
        Vec::new()
    };
    let actions_value = array("s", actions.iter().map(|word| s(word)).collect()).ok()?;
    let hints = dict("v", vec![("desktop-entry".to_owned(), variant(s("wren")))]).ok()?;
    let reply = bus
        .call(
            SERVICE,
            PATH,
            IFACE,
            "Notify",
            &[
                s("Wren"),
                u(0),
                s(""),
                s(&balloon.summary),
                s(&balloon.body),
                actions_value,
                hints,
                i(-1),
            ],
        )
        .ok()?;
    let id = reply.body.parser().get::<u32>().ok()?;
    let by = reply.dynheader.sender.clone().unwrap_or_default();
    Some(Shown { id, by })
}
