// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray item on the bus (design sections 2.2, 2.3, 2.6 and 3.4): the StatusNotifierItem object
//! that the tray host reads (its title, icon, tooltip and status), and the DBusMenu object that
//! holds the panel's rows. The item answers the calls a host makes; it never calls out itself.
//!
//! The choices are made by `wren-core` (`linux_tray` for the words and the pixmap, `tray::choose`
//! for what a chosen row does). This module only builds the replies.

use wren_core::dbus::Message;
use wren_core::linux_tray::{menu_items, pixmaps, row_index};
use wren_core::panel::Row;
use wren_core::tray::{Choice, balloon, choose, tooltip};

use crate::bus::{Bus, Value, array, b, byte, dict, i, object_path, s, structure, u, variant};

/// The object path of the StatusNotifierItem (the specification's fixed path).
pub const ITEM_PATH: &str = "/StatusNotifierItem";
/// The object path of the menu, as the item names it in its `Menu` property.
pub const MENU_PATH: &str = "/MenuBar";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const PEER_IFACE: &str = "org.freedesktop.DBus.Peer";
const INTROSPECTABLE_IFACE: &str = "org.freedesktop.DBus.Introspectable";
/// The icon name a host looks up first. No icon theme ships it, so hosts use the pixmap.
const ICON_NAME: &str = "wren-monitoring";
/// The error a call to a method the item does not have gets (design 10.1: a real error reply, not
/// silence).
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
/// The error a call to an object path the tray does not serve gets.
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
/// The error a call to an interface the object does not have gets.
const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
/// The error a read or write of a property the interface does not have gets.
const UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
/// The error a write of a property gets: every property of the item is read only.
const PROPERTY_READ_ONLY: &str = "org.freedesktop.DBus.Error.PropertyReadOnly";
/// The error a call with other arguments than its method takes gets.
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";

/// What the item holds, as the host reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The rows of the panel, as the last good state gave them (design 2.3). Empty when no icon is
    /// wanted.
    rows: Vec<Row>,
    /// Whether the icon is wanted (`Active`) or not (`Passive`).
    active: bool,
    /// The DBusMenu revision: it goes up at each change of the rows (the host re-reads the menu).
    revision: u32,
}

impl Default for Item {
    fn default() -> Self {
        Self::new()
    }
}

/// What the caller of [`Item::serve`] must still do after the reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Served {
    /// Nothing more.
    Nothing,
    /// The address of a row the person chose, to hand to the system (`tray::choose`).
    Open(String),
}

impl Item {
    /// The item before the first decision: no icon wanted, no rows.
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            active: false,
            revision: 0,
        }
    }

    /// The rows the icon shows now, or `None` when no icon is wanted. Returns `true` when the
    /// visible state changed, so the caller sends the change signals.
    pub fn set_rows(&mut self, rows: Option<Vec<Row>>) -> bool {
        let before = (self.active, self.rows.clone());
        match rows {
            Some(rows) => {
                self.active = true;
                self.rows = rows;
            }
            None => {
                self.active = false;
                self.rows = Vec::new();
            }
        }
        let changed = before != (self.active, self.rows.clone());
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
        changed
    }

    /// Sends the signals that tell a host the item changed: the icon, the tooltip, the status and
    /// the menu's layout (the specification's signal names).
    pub fn announce(&self, bus: &mut Bus) {
        bus.signal(ITEM_PATH, ITEM_IFACE, "NewIcon", &[]);
        bus.signal(ITEM_PATH, ITEM_IFACE, "NewToolTip", &[]);
        bus.signal(ITEM_PATH, ITEM_IFACE, "NewStatus", &[s(self.status_word())]);
        bus.signal(
            MENU_PATH,
            MENU_IFACE,
            "LayoutUpdated",
            &[u(self.revision), i(0)],
        );
    }

    /// The host-facing status word.
    pub fn status_word(&self) -> &'static str {
        if self.active { "Active" } else { "Passive" }
    }

    /// Answers one method call addressed to the item or the menu, and reports what else to do. Every
    /// call that cannot be served gets a real error reply (design 10.1): `UnknownObject` for a path
    /// the tray does not have, `UnknownInterface` for an interface the object does not have (also
    /// as the argument of the property calls), `UnknownMethod` for a method the interface does not
    /// have, `InvalidArgs` for arguments other than the method takes, `UnknownProperty` and
    /// `PropertyReadOnly` for the property calls.
    pub fn serve(&self, bus: &mut Bus, call: Message) -> Served {
        let path = call.path.clone().unwrap_or_default();
        let interface = call.interface.clone().unwrap_or_default();
        let member = call.member.clone().unwrap_or_default();
        let own = match path.as_str() {
            ITEM_PATH => ITEM_IFACE,
            MENU_PATH => MENU_IFACE,
            _ => {
                bus.reply_error(&call, UNKNOWN_OBJECT);
                return Served::Nothing;
            }
        };
        let known_interface = matches!(
            interface.as_str(),
            PEER_IFACE | PROPERTIES_IFACE | INTROSPECTABLE_IFACE
        ) || interface == own;
        if !known_interface && !interface.is_empty() {
            bus.reply_error(&call, UNKNOWN_INTERFACE);
            return Served::Nothing;
        }
        let Some(expected) = expected_args(&path, &interface, &member) else {
            bus.reply_error(&call, UNKNOWN_METHOD);
            return Served::Nothing;
        };
        if call.body_signature() != expected {
            bus.reply_error(&call, INVALID_ARGS);
            return Served::Nothing;
        }
        if interface == PROPERTIES_IFACE && call.text_arg(0) != Some(own) {
            bus.reply_error(&call, UNKNOWN_INTERFACE);
            return Served::Nothing;
        }
        match (path.as_str(), interface.as_str(), member.as_str()) {
            (_, PEER_IFACE, "Ping") => bus.reply(&call, &[]),
            (_, INTROSPECTABLE_IFACE, "Introspect") => {
                let xml = if path == ITEM_PATH {
                    ITEM_XML
                } else {
                    MENU_XML
                };
                bus.reply(&call, &[s(xml)]);
            }
            (_, PROPERTIES_IFACE, "Set") => {
                let known = call
                    .text_arg(1)
                    .is_some_and(|name| self.property(own, name).is_some());
                let error = if known {
                    PROPERTY_READ_ONLY
                } else {
                    UNKNOWN_PROPERTY
                };
                bus.reply_error(&call, error);
            }
            (ITEM_PATH, PROPERTIES_IFACE, "Get") => self.property_reply(bus, &call, ITEM_IFACE),
            (ITEM_PATH, PROPERTIES_IFACE, "GetAll") => {
                self.all_properties_reply(bus, &call, ITEM_IFACE)
            }
            (
                ITEM_PATH,
                ITEM_IFACE,
                "Activate" | "SecondaryActivate" | "ContextMenu" | "Scroll",
            ) => {
                // A click on the icon does nothing: the menu is the panel (design 2.3).
                bus.reply(&call, &[]);
            }
            (MENU_PATH, PROPERTIES_IFACE, "Get") => self.property_reply(bus, &call, MENU_IFACE),
            (MENU_PATH, PROPERTIES_IFACE, "GetAll") => {
                self.all_properties_reply(bus, &call, MENU_IFACE)
            }
            (MENU_PATH, MENU_IFACE, "GetLayout") => self.layout_reply(bus, &call),
            (MENU_PATH, MENU_IFACE, "GetGroupProperties") => self.group_reply(bus, &call),
            (MENU_PATH, MENU_IFACE, "AboutToShow") => bus.reply(&call, &[b(false)]),
            (MENU_PATH, MENU_IFACE, "Event") => return self.event(bus, &call),
            _ => {}
        }
        Served::Nothing
    }

    /// The menu's properties for a row or the root: the label, enabled and visible.
    fn row_properties(label: &str) -> Vec<(String, Value)> {
        vec![
            ("label".to_owned(), variant(s(label))),
            ("enabled".to_owned(), variant(b(true))),
            ("visible".to_owned(), variant(b(true))),
        ]
    }

    /// The item's properties, as the StatusNotifierItem interface names them (design 2.6).
    fn item_properties(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("Category", s("ApplicationStatus")),
            ("Id", s("wren")),
            ("Title", s(&tooltip())),
            ("Status", s(self.status_word())),
            ("WindowId", i(0)),
            ("IconName", s(ICON_NAME)),
            ("OverlayIconName", s("")),
            ("AttentionIconName", s("")),
            ("ToolTip", tooltip_value()),
            ("ItemIsMenu", b(true)),
            ("Menu", object_path(MENU_PATH)),
            ("IconThemePath", s("")),
        ]
    }

    /// The pixmaps the item offers, as the `a(iiay)` value of `IconPixmap`.
    fn pixmap_value() -> Value {
        let items: Vec<Value> = pixmaps()
            .into_iter()
            .map(|picture| {
                let bytes: Vec<Value> = picture.argb.iter().map(|value| byte(*value)).collect();
                structure(vec![
                    i(picture.width),
                    i(picture.height),
                    array("y", bytes).unwrap_or_else(|_| array_empty()),
                ])
            })
            .collect();
        array("(iiay)", items).unwrap_or_else(|_| array_empty())
    }

    /// The value of one item property, by its name, or `None` for a name the item does not have.
    fn item_property(&self, name: &str) -> Option<Value> {
        if name == "IconPixmap" {
            return Some(Self::pixmap_value());
        }
        self.item_properties()
            .into_iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    /// The value of one property of `interface` (the item's or the menu's), or `None` for a name it
    /// does not have.
    fn property(&self, interface: &str, name: &str) -> Option<Value> {
        match (interface, name) {
            (ITEM_IFACE, name) => self.item_property(name),
            (MENU_IFACE, "Version") => Some(u(3)),
            (MENU_IFACE, "TextDirection") => Some(s("ltr")),
            (MENU_IFACE, "Status") => Some(s("normal")),
            (MENU_IFACE, "IconThemePath") => array("s", Vec::new()).ok(),
            _ => None,
        }
    }

    /// The reply to `Properties.Get` for `interface`: the value in a variant.
    fn property_reply(&self, bus: &mut Bus, call: &Message, interface: &str) {
        let value = call
            .text_arg(1)
            .and_then(|name| self.property(interface, name));
        match value {
            Some(value) => bus.reply(call, &[variant(value)]),
            None => bus.reply_error(call, UNKNOWN_PROPERTY),
        }
    }

    /// The reply to `Properties.GetAll` for `interface`: a dictionary of every property.
    fn all_properties_reply(&self, bus: &mut Bus, call: &Message, interface: &str) {
        let entries: Vec<(String, Value)> = match interface {
            ITEM_IFACE => {
                let mut all: Vec<(String, Value)> = self
                    .item_properties()
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect();
                all.push(("IconPixmap".to_owned(), Self::pixmap_value()));
                all
            }
            _ => MENU_PROPERTIES
                .iter()
                .filter_map(|name| Some(((*name).to_owned(), self.property(MENU_IFACE, name)?)))
                .collect(),
        };
        let entries: Vec<(String, Value)> = entries
            .into_iter()
            .map(|(name, value)| (name, variant(value)))
            .collect();
        match dict("v", entries) {
            Ok(dictionary) => bus.reply(call, &[dictionary]),
            Err(_) => bus.reply_error(call, "org.freedesktop.DBus.Error.Failed"),
        }
    }

    /// One menu item as the `(ia{sv}av)` struct DBusMenu uses, with no children.
    fn item_struct(id: i32, label: &str) -> Value {
        let props = dict("v", Self::row_properties(label).into_iter().collect())
            .unwrap_or_else(|_| array_empty());
        structure(vec![
            i(id),
            props,
            array("v", Vec::new()).unwrap_or_else(|_| array_empty()),
        ])
    }

    /// The reply to `GetLayout`: the root with one child per row. A layout asked for below the
    /// root gives the item with no children, because the menu has one level only (design 2.3).
    fn layout_reply(&self, bus: &mut Bus, call: &Message) {
        let parent = call.i32_arg(0).unwrap_or(0);
        let children: Vec<Value> = if parent == 0 {
            menu_items(&self.rows)
                .iter()
                .map(|item| variant(Self::item_struct(item.id, &item.label)))
                .collect()
        } else {
            Vec::new()
        };
        let root_props = dict(
            "v",
            vec![("children-display".to_owned(), variant(s("submenu")))],
        )
        .unwrap_or_else(|_| array_empty());
        let root = structure(vec![
            i(0),
            root_props,
            array("v", children).unwrap_or_else(|_| array_empty()),
        ]);
        bus.reply(call, &[u(self.revision), root]);
    }

    /// The reply to `GetGroupProperties` for the ids asked for: each row's properties.
    fn group_reply(&self, bus: &mut Bus, call: &Message) {
        let items = menu_items(&self.rows);
        let ids = int_array(call, 0);
        let rows: Vec<Value> = items
            .iter()
            .filter(|item| ids.as_ref().is_none_or(|ids| ids.contains(&item.id)))
            .map(|item| {
                let props = dict("v", Self::row_properties(&item.label).into_iter().collect())
                    .unwrap_or_else(|_| array_empty());
                structure(vec![i(item.id), props])
            })
            .collect();
        match array("(ia{sv})", rows) {
            Ok(list) => bus.reply(call, &[list]),
            Err(_) => bus.reply_error(call, "org.freedesktop.DBus.Error.Failed"),
        }
    }

    /// A menu event: a click on a row. A click on the explain link gives the address to open
    /// (design 2.3, 10.1); every other event does nothing.
    fn event(&self, bus: &mut Bus, call: &Message) -> Served {
        let id = call.i32_arg(0).unwrap_or(0);
        let kind = call.text_arg(1).unwrap_or_default().to_owned();
        bus.reply(call, &[]);
        if kind != "clicked" {
            return Served::Nothing;
        }
        let Some(index) = row_index(id) else {
            return Served::Nothing;
        };
        match choose(&self.rows, index) {
            Choice::Open(url) => Served::Open(url),
            Choice::Nothing => Served::Nothing,
        }
    }
}

/// The properties of the menu interface, in the order `GetAll` lists them.
const MENU_PROPERTIES: [&str; 4] = ["Version", "TextDirection", "Status", "IconThemePath"];

/// The introspection of the item's object: the interfaces it has, for the tools that ask
/// (`gdbus introspect`, `busctl introspect`, and `gdbus call` to type its arguments).
const ITEM_XML: &str = concat!(
    "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" ",
    "\"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n",
    "<node>\n",
    " <interface name=\"org.freedesktop.DBus.Introspectable\">\n",
    "  <method name=\"Introspect\"><arg name=\"xml\" type=\"s\" direction=\"out\"/></method>\n",
    " </interface>\n",
    " <interface name=\"org.freedesktop.DBus.Peer\">\n",
    "  <method name=\"Ping\"/>\n",
    " </interface>\n",
    " <interface name=\"org.freedesktop.DBus.Properties\">\n",
    "  <method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\n",
    "  <method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\n",
    "  <method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\n",
    " </interface>\n",
    " <interface name=\"org.kde.StatusNotifierItem\">\n",
    "  <method name=\"ContextMenu\"><arg name=\"x\" type=\"i\" direction=\"in\"/><arg name=\"y\" type=\"i\" direction=\"in\"/></method>\n",
    "  <method name=\"Activate\"><arg name=\"x\" type=\"i\" direction=\"in\"/><arg name=\"y\" type=\"i\" direction=\"in\"/></method>\n",
    "  <method name=\"SecondaryActivate\"><arg name=\"x\" type=\"i\" direction=\"in\"/><arg name=\"y\" type=\"i\" direction=\"in\"/></method>\n",
    "  <method name=\"Scroll\"><arg name=\"delta\" type=\"i\" direction=\"in\"/><arg name=\"orientation\" type=\"s\" direction=\"in\"/></method>\n",
    "  <signal name=\"NewIcon\"/>\n",
    "  <signal name=\"NewToolTip\"/>\n",
    "  <signal name=\"NewStatus\"><arg type=\"s\"/></signal>\n",
    "  <property name=\"Category\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"Id\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"Title\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"Status\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"WindowId\" type=\"i\" access=\"read\"/>\n",
    "  <property name=\"IconName\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"IconPixmap\" type=\"a(iiay)\" access=\"read\"/>\n",
    "  <property name=\"OverlayIconName\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"AttentionIconName\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"ToolTip\" type=\"(sa(iiay)ss)\" access=\"read\"/>\n",
    "  <property name=\"ItemIsMenu\" type=\"b\" access=\"read\"/>\n",
    "  <property name=\"Menu\" type=\"o\" access=\"read\"/>\n",
    "  <property name=\"IconThemePath\" type=\"s\" access=\"read\"/>\n",
    " </interface>\n",
    "</node>\n",
);

/// The introspection of the menu's object (see [`ITEM_XML`]).
const MENU_XML: &str = concat!(
    "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" ",
    "\"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n",
    "<node>\n",
    " <interface name=\"org.freedesktop.DBus.Introspectable\">\n",
    "  <method name=\"Introspect\"><arg name=\"xml\" type=\"s\" direction=\"out\"/></method>\n",
    " </interface>\n",
    " <interface name=\"org.freedesktop.DBus.Peer\">\n",
    "  <method name=\"Ping\"/>\n",
    " </interface>\n",
    " <interface name=\"org.freedesktop.DBus.Properties\">\n",
    "  <method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\n",
    "  <method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\n",
    "  <method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\n",
    " </interface>\n",
    " <interface name=\"com.canonical.dbusmenu\">\n",
    "  <method name=\"GetLayout\"><arg name=\"parentId\" type=\"i\" direction=\"in\"/><arg name=\"recursionDepth\" type=\"i\" direction=\"in\"/><arg name=\"propertyNames\" type=\"as\" direction=\"in\"/><arg name=\"revision\" type=\"u\" direction=\"out\"/><arg name=\"layout\" type=\"(ia{sv}av)\" direction=\"out\"/></method>\n",
    "  <method name=\"GetGroupProperties\"><arg name=\"ids\" type=\"ai\" direction=\"in\"/><arg name=\"propertyNames\" type=\"as\" direction=\"in\"/><arg name=\"properties\" type=\"a(ia{sv})\" direction=\"out\"/></method>\n",
    "  <method name=\"AboutToShow\"><arg name=\"id\" type=\"i\" direction=\"in\"/><arg name=\"needUpdate\" type=\"b\" direction=\"out\"/></method>\n",
    "  <method name=\"Event\"><arg name=\"id\" type=\"i\" direction=\"in\"/><arg name=\"eventId\" type=\"s\" direction=\"in\"/><arg name=\"data\" type=\"v\" direction=\"in\"/><arg name=\"timestamp\" type=\"u\" direction=\"in\"/></method>\n",
    "  <signal name=\"LayoutUpdated\"><arg name=\"revision\" type=\"u\"/><arg name=\"parent\" type=\"i\"/></signal>\n",
    "  <property name=\"Version\" type=\"u\" access=\"read\"/>\n",
    "  <property name=\"TextDirection\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"Status\" type=\"s\" access=\"read\"/>\n",
    "  <property name=\"IconThemePath\" type=\"as\" access=\"read\"/>\n",
    " </interface>\n",
    "</node>\n",
);

/// The product's name as the text table has it (the title of the sign-in notification).
fn product_name() -> String {
    balloon().0
}

/// The tooltip value: no icon name, no pixmap, the product's name and the fixed sentence (design 2.2).
fn tooltip_value() -> Value {
    structure(vec![
        s(""),
        array("(iiay)", Vec::new()).unwrap_or_else(|_| array_empty()),
        s(&product_name()),
        s(&tooltip()),
    ])
}

/// An empty array of a value that makes no problem (the fallback of every builder above).
fn array_empty() -> Value {
    array("y", Vec::new()).unwrap_or_else(|_| i(0))
}

/// The arguments each method of the item and the menu takes, as a signature. `None` for a method
/// the item does not have. A call's arguments must match this before its method runs.
fn expected_args(path: &str, interface: &str, member: &str) -> Option<&'static str> {
    match (path, interface, member) {
        (_, PEER_IFACE, "Ping") => Some(""),
        (_, INTROSPECTABLE_IFACE, "Introspect") => Some(""),
        (_, PROPERTIES_IFACE, "Set") => Some("ssv"),
        (ITEM_PATH | MENU_PATH, PROPERTIES_IFACE, "Get") => Some("ss"),
        (ITEM_PATH | MENU_PATH, PROPERTIES_IFACE, "GetAll") => Some("s"),
        (ITEM_PATH, ITEM_IFACE, "Activate" | "SecondaryActivate" | "ContextMenu") => Some("ii"),
        (ITEM_PATH, ITEM_IFACE, "Scroll") => Some("is"),
        (MENU_PATH, MENU_IFACE, "GetLayout") => Some("iias"),
        (MENU_PATH, MENU_IFACE, "GetGroupProperties") => Some("aias"),
        (MENU_PATH, MENU_IFACE, "AboutToShow") => Some("i"),
        (MENU_PATH, MENU_IFACE, "Event") => Some("isvu"),
        _ => None,
    }
}

/// The `ai` argument at `index` of a call (for `GetGroupProperties`), or `None` when it is not one.
fn int_array(call: &Message, index: usize) -> Option<Vec<i32>> {
    match call.body.get(index)? {
        Value::Array { items, .. } => items.iter().map(Value::as_i32).collect(),
        _ => None,
    }
}
