//! One glass and backdrop material projection for every shell surface: fill, node blur and the
//! pseudo-transparency percents beneath it.

use super::*;

/// Surface `(opacity, blur)` percents for the taskbar pseudo-transparency backdrop.
#[must_use]
pub fn taskbar_backdrop_percents(snapshot: &SettingsSnapshot) -> (u8, u8) {
    flamewm_ui_core::surface::dock_backdrop_percents(snapshot)
}

/// Dock pseudo-transparency `(opacity, blur)`: the Dock material while `dock.surfaceCustom` is off,
/// otherwise the Dock's own `surfaceOpacity` / `surfaceBlurPercent` overrides.
#[must_use]
pub fn dock_backdrop_percents(snapshot: &SettingsSnapshot) -> (u8, u8) {
    if flamewm_api::settings_groups::dock_surface_custom(snapshot) {
        let effective = flamewm_api::settings_groups::dock_effective_snapshot_cow(snapshot);
        flamewm_ui_core::glass::window_backdrop_material(
            &effective,
            percent_setting(&effective, "surfaceOpacity", DEFAULT_SURFACE_OPACITY),
            percent_setting(
                &effective,
                "surfaceBlurPercent",
                DEFAULT_SURFACE_BLUR_PERCENT,
            ),
        )
    } else {
        taskbar_backdrop_percents(snapshot)
    }
}

/// Resolved taskbar/Dock material for the current appearance settings. The Dock role never
/// reads the content glass tint, the contrast zone or `surfaceOpacity`.
#[must_use]
pub fn dock_material(snapshot: &SettingsSnapshot) -> flamewm_ui_core::glass::ResolvedMaterial {
    flamewm_ui_core::glass::resolve(
        flamewm_ui_core::glass::MaterialRole::Dock,
        glass_appearance(snapshot),
        100,
        flamewm_ui_core::glass::RendererCaps {
            backdrop_blur: true,
        },
    )
}

/// Maps the persisted glass settings to the resolver input. Absent or invalid keys use defaults.
#[must_use]
pub fn glass_appearance(snapshot: &SettingsSnapshot) -> flamewm_ui_core::glass::Appearance {
    flamewm_ui_core::glass::appearance_from_settings(snapshot)
}

/// Blur px at 1x to the `surfaceBlurPercent` scale (`px / 40 * 100`), capped at 100.
pub(super) fn blur_px_to_percent(blur_px: u16) -> u8 {
    let percent = (u32::from(blur_px) * 100 + 20) / 40;
    u8::try_from(percent.min(100)).unwrap_or(100)
}

/// The one glass material every shell surface root paints: the projected surface fill
/// (`surfaceColor` at the configured opacity) and the backdrop blur percent.
#[must_use]
pub fn surface_glass(snapshot: &SettingsSnapshot) -> (UiColor, u8) {
    (
        surface_background(snapshot),
        flamewm_ui_core::surface::surface_blur_percent(snapshot),
    )
}

/// The one glass application for every surface root: projected fill plus the backdrop blur
/// registration. Every popup and panel root goes through this, so a new surface cannot forget
/// either half of the material.
pub fn apply_surface_glass(
    document: &mut impl UiDocumentAccess,
    snapshot: &SettingsSnapshot,
    root: &str,
) -> Result<(), String> {
    let (fill, blur) = surface_glass(snapshot);
    document.surface_root(root)?;
    document.background(root, fill)?;
    document.node_backdrop(root, Some(blur))
}

/// Alpha byte as its percent, the inverse of the shared fill mapping.
#[must_use]
pub fn alpha_percent(alpha: u8) -> u8 {
    u8::try_from((u32::from(alpha) * 100 + 127) / 255).unwrap_or(100)
}

/// Pseudo-transparency `(opacity, blur)` for a surface: exactly the material its root paints,
/// so the layer beneath can never disagree with the fill above it.
#[must_use]
pub fn surface_backdrop_percents(snapshot: &SettingsSnapshot) -> (u8, u8) {
    let (fill, blur) = surface_glass(snapshot);
    (alpha_percent(fill.a), blur)
}
