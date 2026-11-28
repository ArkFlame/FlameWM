//! Resolver input mapped from persisted glass settings.
//!
//! Sibling of `glass.rs`; the facade re-exports this module so public paths stay unchanged.
use super::*;

/// Resolver input from the persisted glass settings. The glass keys are the only authority. Legacy
/// `surfaceOpacity` / `surfaceBlurPercent` seed the glass values only when the glass key is absent.
#[must_use]
pub fn appearance_from_settings(snapshot: &SettingsSnapshot) -> Appearance {
    let defaults = Appearance::default();
    let glass_opacity_percent = glass_opacity_from_settings(snapshot);
    let tint_rgb = tint_rgb_from_settings(snapshot);
    Appearance {
        // highContrast (WCAG 1.4.11, KDE High Contrast, Windows contrast themes) also makes every
        // material opaque with no blur, the same flat look as reduceTransparency.
        reduce_transparency: reduce_transparency_from_settings(snapshot),
        glass_opacity_percent,
        tint_rgb,
        glass_blur_px: glass_blur_px_from_settings(snapshot),
        taskbar_mode: taskbar_mode_from_settings(snapshot),
        taskbar_opacity_percent: taskbar_opacity_from_settings(snapshot),
        taskbar_custom_tint: taskbar_custom_tint_from_settings(snapshot)
            .unwrap_or(defaults.taskbar_custom_tint),
        light: appearance_is_light(snapshot),
        backdrop_rgb: wallpaper_mean_rgb(snapshot),
    }
}

/// `taskbarMaterialMode`; an unset or unknown value is the Inherit default.
fn taskbar_mode_from_settings(snapshot: &SettingsSnapshot) -> TaskbarMode {
    match snapshot.values.get("taskbarMaterialMode") {
        Some(SettingValue::Text(value)) if value == "inherit" => TaskbarMode::Inherit,
        Some(SettingValue::Text(value)) if value == "custom-tint" => TaskbarMode::CustomTint,
        Some(SettingValue::Text(value)) if value == "blur-only" => TaskbarMode::BlurOnly,
        _ => Appearance::default().taskbar_mode,
    }
}

/// `taskbarOpacityPercent`, clamped to the 75 percent ceiling.
fn taskbar_opacity_from_settings(snapshot: &SettingsSnapshot) -> u8 {
    match snapshot.values.get("taskbarOpacityPercent") {
        Some(SettingValue::Percent(value)) => (*value).min(75),
        _ => Appearance::default().taskbar_opacity_percent,
    }
}

fn taskbar_custom_tint_from_settings(snapshot: &SettingsSnapshot) -> Option<u32> {
    match snapshot.values.get("taskbarCustomTint") {
        Some(SettingValue::Text(value)) => flamewm_api::color::parse_hex_u32(value),
        _ => None,
    }
}

/// `glassBlurPx` in logical px, clamped to 54. The glass key is the live one; the legacy
/// `surfaceBlurPercent` seeds it only while the glass key is absent, so a desktop that already
/// carries `glassBlurPx` skips one settings lookup.
pub(crate) fn glass_blur_px_from_settings(snapshot: &SettingsSnapshot) -> u8 {
    match percent_u8_key(snapshot, "glassBlurPx") {
        Some(px) => px.min(54),
        None => match snapshot.values.get("surfaceBlurPercent") {
            Some(SettingValue::Percent(value)) => (u16::from((*value).min(100)) * 40 / 100) as u8,
            _ => Appearance::default().glass_blur_px,
        }
        .min(54),
    }
}

/// `reduceTransparency` or high contrast, the exact flat-material rule `appearance_from_settings`
/// applies. Public to the crate so a surface that only needs the flat flag skips a full appearance.
pub(crate) fn reduce_transparency_from_settings(snapshot: &SettingsSnapshot) -> bool {
    matches!(
        snapshot.values.get("reduceTransparency"),
        Some(SettingValue::Boolean(true))
    ) || high_contrast_from_settings(snapshot)
}

/// Backdrop blur percent of a regular glass surface, derived without building [`Appearance`] or
/// running the ink solve. `resolve(MaterialRole::GlassRegular, ...)` takes its blur straight from
/// `glassBlurPx`; the scrim can raise the alpha but never the blur, so the two always agree.
pub(crate) fn regular_blur_percent_from_settings(snapshot: &SettingsSnapshot) -> u8 {
    if reduce_transparency_from_settings(snapshot) {
        0
    } else {
        blur_percent_from_px(scale_px(
            u16::from(glass_blur_px_from_settings(snapshot)),
            100,
        ))
    }
}

/// Resolved material of a Dock that does not inherit the shared glass, read straight from the
/// setting keys. `None` for Inherit, whose alpha the ink scrim can lift and which therefore needs
/// the full regular-glass solve. One owner: this mirrors the Dock branch of [`resolve`].
pub(crate) fn non_inherit_dock_material_from_settings(
    snapshot: &SettingsSnapshot,
) -> Option<ResolvedMaterial> {
    let mode = taskbar_mode_from_settings(snapshot);
    if mode == TaskbarMode::Inherit {
        return None;
    }
    let reduce_transparency = reduce_transparency_from_settings(snapshot);
    let (tint_rgb, alpha_permille, blur_px) = match (mode, reduce_transparency) {
        (TaskbarMode::CustomTint, true) => (
            taskbar_custom_tint_from_settings(snapshot)
                .unwrap_or(Appearance::default().taskbar_custom_tint),
            1000,
            0,
        ),
        (_, true) => (
            if appearance_is_light(snapshot) {
                LIGHT_PANEL.0
            } else {
                STANDARD_RGB
            },
            1000,
            0,
        ),
        (TaskbarMode::CustomTint, false) => (
            taskbar_custom_tint_from_settings(snapshot)
                .unwrap_or(Appearance::default().taskbar_custom_tint),
            u16::from(taskbar_opacity_from_settings(snapshot)) * 10,
            scale_px(taskbar_blur_px(glass_blur_px_from_settings(snapshot)), 100),
        ),
        (_, false) => (
            NEUTRAL_RGB,
            u16::from(taskbar_opacity_from_settings(snapshot)) * 10,
            scale_px(taskbar_blur_px(glass_blur_px_from_settings(snapshot)), 100),
        ),
    };
    Some(ResolvedMaterial {
        tint_rgb,
        alpha_permille,
        blur_px,
    })
}

/// The Surfaces slider writes surfaceOpacity only, so while the glass group is not custom the
/// surface key is the live value and the glass mirror is stale. A custom glass group owns its key.
fn glass_opacity_from_settings(snapshot: &SettingsSnapshot) -> u8 {
    let percent = |key: &str| match snapshot.values.get(key) {
        Some(SettingValue::Percent(value)) => Some(*value),
        _ => None,
    };
    let custom = matches!(
        snapshot.values.get("glassCustom"),
        Some(SettingValue::Boolean(true))
    );
    let value = if custom {
        percent("glassOpacityPercent").or_else(|| percent("surfaceOpacity"))
    } else {
        percent("surfaceOpacity").or_else(|| percent("glassOpacityPercent"))
    };
    value
        .unwrap_or(Appearance::default().glass_opacity_percent)
        .min(100)
}

/// Regular-glass tint from `surfaceColor`; the stored colour applies only with the Surfaces custom
/// switch on, the same rule as `surface_fill`.
fn tint_rgb_from_settings(snapshot: &SettingsSnapshot) -> u32 {
    match snapshot.values.get("surfaceColor") {
        Some(SettingValue::Text(value)) if is_group_custom(snapshot, "surface") => {
            flamewm_api::color::parse_hex_u32(value).unwrap_or(DEFAULT_SURFACE_RGB)
        }
        _ => DEFAULT_SURFACE_RGB,
    }
}

/// Overlay tokens (`--rim`, `--hover-fill`, `--pressed-fill`) for the snapshot's appearance.
/// Shares the selector with `palette_from_settings` so both follow one `appearance` value.
#[must_use]
pub fn overlays_from_settings(snapshot: &SettingsSnapshot) -> Overlays {
    // Overlays only need the light flag, not the full material resolution (tint parsing, blur
    // mapping, backdrop lookup) that building an `Appearance` costs on every projection.
    let light = appearance_is_light(snapshot);
    if high_contrast_from_settings(snapshot) {
        return Overlays::high_contrast(light);
    }
    if light {
        Overlays::LIGHT
    } else {
        Overlays::DARK
    }
}

/// `appearance` is `light` (case-insensitive). `system` and `dark` resolve to the Dark palette.
/// Public so a token projection that only needs this flag skips building a full [`Appearance`].
#[must_use]
pub fn appearance_is_light(snapshot: &SettingsSnapshot) -> bool {
    matches!(
        snapshot.values.get("appearance"),
        Some(SettingValue::Text(value)) if value.eq_ignore_ascii_case("light")
    )
}

/// `highContrast` toggle (WCAG 1.4.6 and 1.4.11 palette). Default off.
#[must_use]
pub fn high_contrast_from_settings(snapshot: &SettingsSnapshot) -> bool {
    matches!(
        snapshot.values.get("highContrast"),
        Some(SettingValue::Boolean(true))
    )
}

/// Neutral text and surface tokens for the snapshot's appearance. Dark returns the shipped
/// palette; `appearance=light` returns `Palette::LIGHT`. Shared by every consumer that projects
/// `--text`, `--muted`, `--panel`, `--surface` or `--sidebar` at runtime.
#[must_use]
pub fn palette_from_settings(snapshot: &SettingsSnapshot) -> Palette {
    // Text-token projection needs only the ink inputs: appearance mode, high contrast, the
    // reduce-transparency flag, the glass tint/opacity and the backdrop. Reading those directly
    // skips the taskbar mode, taskbar tint/opacity and blur parsing that full material resolution
    // does, and the shared ink cache then hits the same entry as `resolve`.
    let light = appearance_is_light(snapshot);
    if high_contrast_from_settings(snapshot) {
        return Palette::high_contrast(light);
    }
    let reduce_transparency = matches!(
        snapshot.values.get("reduceTransparency"),
        Some(SettingValue::Boolean(true))
    );
    if !reduce_transparency {
        let key = InkKey {
            light,
            tint_rgb: tint_rgb_from_settings(snapshot),
            glass_opacity_percent: glass_opacity_from_settings(snapshot),
            backdrop_rgb: wallpaper_mean_rgb(snapshot),
        };
        if let Some(palette) = ink_for_key(key) {
            return palette;
        }
    }
    if light {
        Palette::LIGHT
    } else {
        Palette::RWR_0_0_9
    }
}

/// Glass-blur percent for backdrop consumers: `blur_px / BLUR_MAX_PX * 100`, capped at 100.
#[must_use]
pub fn blur_percent_from_px(blur_px: u16) -> u8 {
    let percent = (u32::from(blur_px) * 100 + 20) / 40;
    u8::try_from(percent.min(100)).unwrap_or(100)
}

fn percent_u8_key(snapshot: &SettingsSnapshot, key: &str) -> Option<u8> {
    match snapshot.values.get(key) {
        Some(SettingValue::Percent(value)) => Some(*value),
        _ => None,
    }
}
