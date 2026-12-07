//! Menu, popup and surface background colours and corner radius.

use super::*;

/// Shared surface glass for the audio, Wi-Fi and calendar popups: the `surfaceColor` /
/// `surfaceOpacity` fill plus the backdrop blur on the popup root. Layers inside stay transparent.
pub fn project_menu_background(
    document: &mut impl UiDocumentAccess,
    snapshot: &SettingsSnapshot,
    root: &str,
) -> Result<(), String> {
    // The one surface glass: projected fill plus the backdrop blur registration. Popups used to
    // get only the fill, so their blur depended on the separate window backdrop.
    apply_surface_glass(document, snapshot, root)?;
    project_surface_outline(document, root, snapshot)?;
    document.corner_radius(root, popup_corner_radius(snapshot))?;
    document.surface_padding(
        root,
        flamewm_api::settings::surface_padding_override(snapshot),
    )?;
    // Popups own their accent too: the `--accent` token drives the battery bar, and the
    // Wi-Fi/audio track override reads the global task accent, which must match this snapshot.
    crate::projection::set_task_accent(accent_color(snapshot));
    project_accent_tokens(document, snapshot)
}

/// Popup and menu corner radius from the `decoration` setting: Rounded 12, Squared 0.
#[must_use]
pub fn popup_corner_radius(snapshot: &SettingsSnapshot) -> f32 {
    let rounded = text_setting(snapshot, "decoration", "rounded") != "squared";
    let inir = text_setting(snapshot, "appearanceStyle", "default") == "inir";
    let override_px = percent_setting(snapshot, "cornerRadiusPx", 0);
    resolve_popup_corner_radius(rounded, inir, override_px) as f32
}

/// Pure resolution behind [`popup_corner_radius`]. An explicit `cornerRadiusPx` wins; otherwise
/// the `inir` preset uses the iNiR panel radius; otherwise the `decoration` shape decides. With the
/// defaults (`rounded`, `default`, `0`) this is the shipped 12 px, so existing users see no change.
#[must_use]
pub const fn resolve_popup_corner_radius(rounded: bool, inir: bool, override_px: u8) -> i32 {
    if override_px > 0 {
        return override_px as i32;
    }
    if inir && rounded {
        return INIR_PANEL_RADIUS_PX;
    }
    shape_radius(rounded)
}

/// iNiR `rounding.verylarge` panel radius, clamped to the 20-28 px band the port uses.
pub const INIR_PANEL_RADIUS_PX: i32 = 24;

#[cfg(test)]
mod popup_radius_tests {
    use super::*;

    #[test]
    fn shipped_defaults_keep_the_twelve_pixel_radius() {
        assert_eq!(resolve_popup_corner_radius(true, false, 0), 12);
        assert_eq!(resolve_popup_corner_radius(false, false, 0), 0);
    }

    #[test]
    fn inir_preset_raises_rounded_radius_and_keeps_squared_flat() {
        assert_eq!(
            resolve_popup_corner_radius(true, true, 0),
            INIR_PANEL_RADIUS_PX
        );
        assert!((20..=28).contains(&INIR_PANEL_RADIUS_PX));
        assert_eq!(resolve_popup_corner_radius(false, true, 0), 0);
    }

    #[test]
    fn explicit_override_wins_over_preset_and_decoration() {
        assert_eq!(resolve_popup_corner_radius(false, true, 16), 16);
        assert_eq!(resolve_popup_corner_radius(true, false, 4), 4);
    }
}

/// Start menu background colour: the shared surface pair, same as [`surface_background`].
#[must_use]
pub fn menu_background(snapshot: &SettingsSnapshot) -> UiColor {
    surface_background(snapshot)
}

/// Shared surface colour with the `surfaceOpacity` alpha (taskbar, popups, desktop menus).
/// The mapping is owned by `flamewm_ui_core::context_menu::surface_fill`.
#[must_use]
pub fn surface_background(snapshot: &SettingsSnapshot) -> UiColor {
    shared_surface_background(snapshot)
}
