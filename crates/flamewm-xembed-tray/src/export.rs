//! Pure D-Bus shapes of an exported `StatusNotifierItem`: the property map, the introspection XML and
//! the error names. Nothing here touches the bus or X, so each shape is unit-tested on its own.

use std::collections::BTreeMap;

use dbus::arg::{RefArg, Variant};

use crate::CapturedIcon;

pub const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
pub const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
pub const INTROSPECTABLE_INTERFACE: &str = "org.freedesktop.DBus.Introspectable";

pub const ERROR_UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
pub const ERROR_UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
pub const ERROR_UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
pub const ERROR_PROPERTY_READ_ONLY: &str = "org.freedesktop.DBus.Error.PropertyReadOnly";
pub const ERROR_INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";

/// The `a(iiay)` shape of `IconPixmap`: `(width, height, ARGB32 bytes in network order)`.
pub type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

/// A property map as `GetAll` returns it: `a{sv}`.
pub type PropertyMap = BTreeMap<String, Variant<Box<dyn RefArg>>>;

/// What the exported item shows: the window it stands for and its live title and icon.
#[derive(Debug, Clone, Copy)]
pub struct ItemView<'a> {
    pub window: u32,
    pub title: &'a str,
    pub icon: Option<&'a CapturedIcon>,
}

/// Every property of the item, keyed by name. Read-only; `Set` is refused by the caller.
#[must_use]
pub fn properties(item: &ItemView) -> PropertyMap {
    let mut map = PropertyMap::new();
    let mut put = |name: &str, value: Variant<Box<dyn RefArg>>| {
        map.insert(name.to_owned(), value);
    };
    put("Category", boxed(String::from("ApplicationStatus")));
    put("Id", boxed(item.window.to_string()));
    put("Title", boxed(item.title.to_owned()));
    put("Status", boxed(String::from("Active")));
    put("WindowId", boxed(i32::try_from(item.window).unwrap_or(0)));
    put("IconName", boxed(String::new()));
    put("IconPixmap", boxed(pixmaps(item.icon)));
    put("OverlayIconName", boxed(String::new()));
    put("AttentionIconName", boxed(String::new()));
    put("AttentionIconPixmap", boxed(Pixmaps::new()));
    put("ItemIsMenu", boxed(false));
    put(
        "ToolTip",
        boxed((
            String::new(),
            Pixmaps::new(),
            item.title.to_owned(),
            String::new(),
        )),
    );
    map
}

/// The `IconPixmap` value for one icon; empty when there is none or its size does not fit `i32`.
fn pixmaps(icon: Option<&CapturedIcon>) -> Pixmaps {
    let Some(icon) = icon else {
        return Pixmaps::new();
    };
    match (i32::try_from(icon.width), i32::try_from(icon.height)) {
        (Ok(width), Ok(height)) => vec![(width, height, icon.argb.clone())],
        _ => Pixmaps::new(),
    }
}

fn boxed<T: RefArg + 'static>(value: T) -> Variant<Box<dyn RefArg>> {
    Variant(Box::new(value) as Box<dyn RefArg>)
}

/// Introspection XML for the three interfaces the item serves. The property list must match
/// [`properties`]; a test checks that.
#[must_use]
pub const fn introspection_xml() -> &'static str {
    r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
  </interface>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg name="interface" type="s" direction="in"/><arg name="property" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method>
    <method name="GetAll"><arg name="interface" type="s" direction="in"/><arg name="properties" type="a{sv}" direction="out"/></method>
    <method name="Set"><arg name="interface" type="s" direction="in"/><arg name="property" type="s" direction="in"/><arg name="value" type="v" direction="in"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg name="xml" type="s" direction="out"/></method>
  </interface>
</node>
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view<'a>(title: &'a str, icon: Option<&'a CapturedIcon>) -> ItemView<'a> {
        ItemView {
            window: 0x0040_0007,
            title,
            icon,
        }
    }

    #[test]
    fn property_map_has_every_documented_property() {
        let map = properties(&view("Steam", None));
        let mut names: Vec<&str> = map.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "AttentionIconName",
                "AttentionIconPixmap",
                "Category",
                "IconName",
                "IconPixmap",
                "Id",
                "ItemIsMenu",
                "OverlayIconName",
                "Status",
                "Title",
                "ToolTip",
                "WindowId",
            ]
        );
    }

    #[test]
    fn introspection_declares_every_property_it_serves() {
        let xml = introspection_xml();
        for name in properties(&view("", None)).keys() {
            assert!(
                xml.contains(&format!("<property name=\"{name}\"")),
                "{name} missing from the introspection XML"
            );
        }
    }

    #[test]
    fn pixmaps_carry_the_icon_size_and_bytes() {
        let icon = CapturedIcon {
            width: 2,
            height: 1,
            argb: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        assert_eq!(pixmaps(Some(&icon)), vec![(2, 1, icon.argb.clone())]);
        assert_eq!(pixmaps(None).len(), 0);
    }

    #[test]
    fn pixmaps_drop_an_icon_whose_size_does_not_fit_i32() {
        let icon = CapturedIcon {
            width: u32::MAX,
            height: 1,
            argb: Vec::new(),
        };
        assert_eq!(pixmaps(Some(&icon)).len(), 0);
    }

    #[test]
    fn window_id_is_the_stable_identity_string() {
        let map = properties(&view("", None));
        let id = map.get("Id").expect("Id is served");
        let text =
            id.0.as_any()
                .downcast_ref::<String>()
                .expect("Id is a string");
        assert_eq!(text, "4194311");
    }
}
