use super::*;

/// Nodes that are hidden before the first paint. The widget panels are authored without a
/// `hidden` attribute, so without an entry here they paint at the origin (the left edge) as
/// transparent surfaces on startup. Each one is shown only by its open path.
pub const TRANSIENT_HIDDEN_IDS: [&str; 14] = [
    "desktop-convert-preview",
    "sticky-move-preview",
    "desktop-drag-ghost",
    "desktop-selection",
    "sticky-1",
    "desktop-menu",
    "desktop-entry-menu",
    "desktop-convert-wheel",
    "sticky-menu",
    "desktop-confirm",
    "downloads-notice",
    "widget-menu",
    "widget-gallery",
    "widget-config",
];

/// Runtime-owned first-paint guard: hides selection/sticky/menus/confirm via
/// `hidden_nodes` so no transient node flashes before state sync decides it.
/// Restores authored display on `visible(id, true)`; `hidden_nodes` stays the
/// sole visibility override (authored CSS carries the visible display modes).
pub fn initialize_transient_visibility(document: &mut impl UiDocumentAccess) -> Result<(), String> {
    for id in TRANSIENT_HIDDEN_IDS {
        document.visible(id, false)?;
    }
    Ok(())
}
