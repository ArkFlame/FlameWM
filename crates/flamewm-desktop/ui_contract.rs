//! Shell-critical desktop UI IDs shared by the build script and runtime.
//!
//! The compiled RWR, not the authored HTML, must contain these elements.

pub const REQUIRED_DESKTOP_IDS: &[&str] = &[
    "desktop",
    "desktop-wallpaper-selection",
    "desktop-watermark",
    "desktop-selection",
    "desktop-overflow",
    "sticky-move-preview",
    "desktop-drag-ghost",
    "desktop-convert-preview",
    "desktop-convert-preview-icon",
    "desktop-convert-preview-line-1",
    "desktop-convert-preview-line-2",
    "desktop-convert-preview-status",
    "desktop-rename",
    "desktop-confirm",
    "downloads-notice",
    "downloads-notice-text",
    "downloads-notice-ok",
];

/// Nodes of the separate popup window that hosts the blank and entry desktop menus
/// (`ui/desktop/menu-popup.html`). Kept out of the main desktop document so the menus stack above
/// windows as `DropdownMenu` popups.
pub const REQUIRED_MENU_POPUP_IDS: &[&str] = &[
    "desktop-menu",
    "menu-row-terminal",
    "menu-row-folder",
    "menu-row-note",
    "menu-row-widgets",
    "menu-row-desktop",
    "menu-row-icons",
    "menu-row-icons-check",
    "menu-row-settings",
    "desktop-entry-menu",
    "menu-row-rename",
    "menu-row-shortcut",
    "menu-row-convert",
    "menu-row-properties",
    "menu-row-delete",
    "menu-row-empty-trash",
    "widget-menu",
    "widget-row-configure",
    "widget-row-edit",
    "widget-row-lock",
    "widget-row-lock-label",
    "widget-row-gallery",
    "widget-row-remove",
    "sticky-menu",
    "sticky-row-yellow",
    "sticky-row-pink",
    "sticky-row-blue",
    "sticky-row-green",
    "sticky-row-bold",
    "sticky-row-delete",
    "desktop-convert-wheel",
    "convert-wheel-hub-text",
    "convert-wheel-highlight",
    "convert-slot-0",
    "convert-slot-1",
    "convert-slot-2",
    "convert-slot-3",
    "convert-slot-4",
    "convert-slot-5",
    "convert-slot-6",
    "convert-slot-7",
];

/// Reject an old/partial popup document before the desktop menu host uses it.
pub fn require_menu_popup_nodes(mut contains: impl FnMut(&str) -> bool) -> Result<(), String> {
    for id in REQUIRED_MENU_POPUP_IDS {
        if !contains(id) {
            return Err(format!(
                "desktop menu popup RWR is missing required node '{id}' (stale desktop UI artifact)"
            ));
        }
    }
    Ok(())
}

/// Nodes of the drop confirmation popup (`ui/desktop/drop-confirm.html`): the move/copy dialog,
/// the progress line and the acknowledge page for failed files.
pub const REQUIRED_DROP_CONFIRM_IDS: &[&str] = &[
    "drop-confirm",
    "drop-confirm-title",
    "drop-confirm-names",
    "drop-confirm-route",
    "drop-confirm-status",
    "drop-confirm-error-0",
    "drop-confirm-error-1",
    "drop-confirm-error-2",
    "drop-confirm-error-more",
    "drop-confirm-choices",
    "drop-confirm-move",
    "drop-confirm-copy",
    "drop-confirm-cancel",
    "drop-confirm-acknowledge",
    "drop-confirm-ok",
];

/// Reject an old/partial drop confirmation document before the desktop drop host uses it.
pub fn require_drop_confirm_nodes(mut contains: impl FnMut(&str) -> bool) -> Result<(), String> {
    for id in REQUIRED_DROP_CONFIRM_IDS {
        if !contains(id) {
            return Err(format!(
                "drop confirmation RWR is missing required node '{id}' (stale desktop UI artifact)"
            ));
        }
    }
    Ok(())
}

/// Reject an old/partial compiled document before it reaches desktop projection.
/// The caller owns the lookup, so build and runtime check the same inventory.
pub fn require_desktop_nodes(mut contains: impl FnMut(&str) -> bool) -> Result<(), String> {
    for id in REQUIRED_DESKTOP_IDS {
        if !contains(id) {
            return Err(format!(
                "desktop compiled RWR is missing required node '{id}' (stale desktop UI artifact or incomplete UI merge)"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_contract_passes() {
        assert!(require_desktop_nodes(|id| REQUIRED_DESKTOP_IDS.contains(&id)).is_ok());
    }

    #[test]
    fn missing_convert_wheel_fails_the_original_startup_gate() {
        let error = require_menu_popup_nodes(|id| {
            id != "desktop-convert-wheel" && REQUIRED_MENU_POPUP_IDS.contains(&id)
        })
        .expect_err("old compiled UI must not be allowed to launch");
        assert!(error.contains("desktop-convert-wheel"), "{error}");
    }

    #[test]
    fn missing_one_conversion_choice_cannot_pass_as_complete() {
        let error = require_menu_popup_nodes(|id| {
            id != "convert-slot-7" && REQUIRED_MENU_POPUP_IDS.contains(&id)
        })
        .expect_err("an incomplete radial menu is not valid");
        assert!(error.contains("convert-slot-7"), "{error}");
    }
}
