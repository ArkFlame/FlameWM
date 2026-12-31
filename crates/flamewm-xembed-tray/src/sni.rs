//! Pure parts of the `StatusNotifierItem` export for one docked icon: the object path, the bus name
//! that identifies the item, and the mapping from a host's click method to a tray click. No D-Bus
//! connection lives here; the export loop that serves the item calls these functions.

use crate::TrayClick;

/// Object path every exported item serves, as in `org.kde.StatusNotifierItem`.
pub const ITEM_PATH: &str = "/StatusNotifierItem";

/// Prefix of the per-icon well-known name. Each docked icon gets its own name, as KDE's
/// `xembed-sni-proxy` does, so a host can address one icon at a time.
pub const ITEM_BUS_PREFIX: &str = "org.kde.StatusNotifierItem-";

/// The well-known bus name of the item for one docked window: `org.kde.StatusNotifierItem-<pid>-<window>`.
/// The window id is unique on the X connection that docked it, so the pair is unique per session.
#[must_use]
pub fn item_bus_name(pid: u32, window: u32) -> String {
    format!("{ITEM_BUS_PREFIX}{pid}-{window}")
}

/// Maps a `StatusNotifierItem` click method, as a host calls it on the item, to the tray click that
/// is forwarded to the docked window. Returns `None` for any other method.
#[must_use]
pub fn click_for_method(method: &str) -> Option<TrayClick> {
    match method {
        "Activate" => Some(TrayClick::Activate),
        "SecondaryActivate" => Some(TrayClick::SecondaryActivate),
        "ContextMenu" => Some(TrayClick::ContextMenu),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_name_joins_pid_and_window_under_the_item_prefix() {
        assert_eq!(
            item_bus_name(4242, 0x0040_0007),
            "org.kde.StatusNotifierItem-4242-4194311"
        );
        assert!(item_bus_name(1, 2).starts_with(ITEM_BUS_PREFIX));
    }

    #[test]
    fn the_three_item_click_methods_map_to_their_tray_clicks() {
        assert_eq!(click_for_method("Activate"), Some(TrayClick::Activate));
        assert_eq!(
            click_for_method("SecondaryActivate"),
            Some(TrayClick::SecondaryActivate)
        );
        assert_eq!(
            click_for_method("ContextMenu"),
            Some(TrayClick::ContextMenu)
        );
    }

    #[test]
    fn other_methods_forward_nothing() {
        assert_eq!(click_for_method("Scroll"), None);
        assert_eq!(click_for_method("activate"), None);
        assert_eq!(click_for_method(""), None);
    }
}
