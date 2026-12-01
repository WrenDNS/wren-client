// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray host's watcher, `org.kde.StatusNotifierWatcher` (design sections 3.4 and 4.2): the
//! calls that register the item, the reads that say whether a host is registered, and the bus
//! rules that tell the item when the watcher comes or goes. Every answer is turned into a state by
//! `wren_core::linux_tray::icon_state_for_host`.

use wren_core::dbus::Message;

use crate::bus::{Bus, s};

/// The well-known name of the watcher, as the tray hosts own it.
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
/// The watcher's object path.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

/// The bus rules the item subscribes to: the watcher's name changes, a host registering with the
/// watcher, the notification service's action answers, and (on the system bus) the sleep signal.
pub const SESSION_RULES: [&str; 3] = [
    "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'",
    "type='signal',interface='org.kde.StatusNotifierWatcher',member='StatusNotifierHostRegistered'",
    "type='signal',interface='org.freedesktop.Notifications',member='ActionInvoked'",
];
/// The name of the login service on the system bus, which alone says that the computer sleeps or
/// has woken.
pub const LOGIN_NAME: &str = "org.freedesktop.login1";
/// The rule for the sleep signal on the system bus. It names the sender, so the bus hands over
/// the login service's own signal only. A signal sent to the tray's connection alone passes any
/// rule; the tray checks the sender of each one itself (`Ui::sleep_signal_counts`).
pub const SYSTEM_RULE: &str = "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.login1.Manager',member='PrepareForSleep'";

/// Whether a name has an owner on the bus (`org.freedesktop.DBus.NameHasOwner`). `false` on any
/// error.
pub fn has_owner(bus: &mut Bus, name: &str) -> bool {
    bus.call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        &[s(name)],
    )
    .ok()
    .and_then(|reply| reply.bool_arg(0))
    .unwrap_or(false)
}

/// Registers the item under `service` with the watcher. `true` when the watcher accepted it.
pub fn register(bus: &mut Bus, service: &str) -> bool {
    bus.call(
        WATCHER_NAME,
        WATCHER_PATH,
        WATCHER_IFACE,
        "RegisterStatusNotifierItem",
        &[s(service)],
    )
    .is_ok()
}

/// Whether a tray host is registered with the watcher. `false` on any error.
pub fn host_registered(bus: &mut Bus) -> bool {
    bus.get_bool_property(
        WATCHER_NAME,
        WATCHER_PATH,
        WATCHER_IFACE,
        "IsStatusNotifierHostRegistered",
    )
    .unwrap_or(false)
}

/// The name a `NameOwnerChanged` signal is about, with its new owner (`sss`: name, old, new).
pub fn name_owner_changed(signal: &Message) -> Option<(String, String)> {
    let name = signal.text_arg(0)?.to_owned();
    let new = signal.text_arg(2)?.to_owned();
    Some((name, new))
}
