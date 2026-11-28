use super::*;

/// Desktop context-menu roots whose surface follows the Surfaces settings.
pub const MENU_SURFACE_IDS: [&str; 6] = [
    "desktop-menu",
    "desktop-entry-menu",
    "desktop-convert-wheel",
    "sticky-menu",
    "desktop-confirm",
    "downloads-notice",
];

/// Projects `surfaceColor` / `surfaceOpacity` fill and the `decoration` corner radius
/// (Rounded 12 / Squared 0) onto one desktop menu root. Every menu open, confirm and
/// live settings sync goes through here, so shape and fill stay in step with the shell.
pub fn project_menu_surface(
    document: &mut impl UiDocumentAccess,
    id: &str,
    snapshot: &SettingsSnapshot,
) -> Result<(), String> {
    let fill = surface_fill(snapshot);
    document.background(
        id,
        UiColor {
            r: (fill.rgb >> 16) as u8,
            g: (fill.rgb >> 8) as u8,
            b: fill.rgb as u8,
            a: fill.alpha,
        },
    )?;
    document.corner_radius(
        id,
        if id == "desktop-convert-wheel" {
            164.0
        } else {
            menu_surface(snapshot).radius as f32
        },
    )?;
    // Same themed outline as the taskbar and popups, not the static bright `--rim` fallback.
    flamewm_ui_document::surface_style::project_surface_outline(document, id, snapshot)?;
    // Translucent menus blur the wallpaper beneath them; 0 clears the backdrop.
    document.node_backdrop(id, Some(surface_blur_percent(snapshot)))
}

/// Global `surfaceBlurPercent` (0..=100) that menus and inheriting widgets blur beneath them.
pub(crate) fn surface_blur_percent(snapshot: &SettingsSnapshot) -> u8 {
    flamewm_ui_core::surface::surface_blur_percent(snapshot)
}

/// Clears a desktop menu root's node backdrop (menu hidden).
pub fn clear_menu_backdrop(document: &mut impl UiDocumentAccess, id: &str) -> Result<(), String> {
    document.node_backdrop(id, None)
}

/// Semantic layer assignment, run once at document init. Static ids plus the
/// generated item slots; never called per-frame so visibility math stays raw.
pub fn assign_document_layers(document: &mut impl UiDocumentAccess) -> Result<(), String> {
    document.layer("desktop", UiLayer::SurfaceBackground)?;
    document.layer("desktop-wallpaper-selection", UiLayer::Background)?;
    document.layer("desktop-watermark", UiLayer::Content)?;
    for index in 0..SLOT_COUNT {
        document.layer(&format!("desktop-item-{index}"), UiLayer::Content)?;
    }
    document.layer("desktop-selection", UiLayer::Selection)?;
    document.layer("desktop-drag-ghost", UiLayer::Floating)?;
    document.layer("desktop-convert-preview", UiLayer::Floating)?;
    document.layer("sticky-move-preview", UiLayer::Floating)?;
    for slot in 0..STICKY_SLOT_COUNT {
        document.layer(&format!("sticky-{}", slot + 1), UiLayer::Floating)?;
    }
    document.layer("desktop-menu", UiLayer::Popover)?;
    document.layer("desktop-entry-menu", UiLayer::Popover)?;
    document.layer("desktop-convert-wheel", UiLayer::Popover)?;
    document.layer("sticky-menu", UiLayer::Popover)?;
    document.layer("desktop-rename", UiLayer::Popover)?;
    document.layer("desktop-confirm", UiLayer::Modal)?;
    document.layer("downloads-notice", UiLayer::Modal)?;
    Ok(())
}
