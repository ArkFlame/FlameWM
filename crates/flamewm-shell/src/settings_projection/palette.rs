//! Palette and accent token projection shared by shell surfaces.

use super::*;

/// Neutral tokens (`--panel`, `--surface`, `--sidebar`, `--text`, `--muted`), the overlays and every
/// fixed `--c-<hex>` chrome tone follow the appearance. Dark writes equal the shipped `:root`
/// values. Tokens a surface does not compile are skipped.
pub(super) fn project_palette_tokens(
    document: &mut impl UiDocumentAccess,
    snapshot: &SettingsSnapshot,
) -> Result<(), String> {
    let palette = flamewm_ui_core::glass::palette_from_settings(snapshot);
    for (name, color) in [
        ("--panel", palette.panel),
        ("--surface", palette.surface),
        ("--sidebar", palette.sidebar),
        ("--text", palette.text),
        ("--muted", palette.muted),
    ] {
        let _ = document.color_variable(name, rgb(color.0, 255));
    }
    // One overlay and one appearance resolution serve every token below. The taskbar highlight is a
    // third of the menu overlays, like the Windows 11 taskbar.
    let overlays = flamewm_ui_core::glass::overlays_from_settings(snapshot);
    let _ = flamewm_ui_document::appearance_tokens::project_overlay_tokens(document, overlays);
    for (name, overlay) in [
        ("--entry-hover", overlays.hover),
        ("--entry-pressed", overlays.pressed),
    ] {
        let _ = document.color_variable(name, rgb(overlay.color.0, overlay.alpha / 3));
    }
    // `appearance_is_light` is the flag `appearance_from_settings` stores in `light`; reading the
    // single key skips the full appearance (and its cache key compare) for this projection.
    let light = flamewm_ui_core::glass::appearance_is_light(snapshot);
    let appearance = if light {
        Appearance::Light
    } else {
        Appearance::Dark
    };
    // highContrast: opaque chrome surfaces (`--c-1c2740` start menu, dock and panel tones) take the
    // palette surface, so the fixed tones follow the same set as `--panel`. Translucent scrims keep
    // their alpha.
    let high_contrast = flamewm_ui_core::glass::high_contrast_from_settings(snapshot);
    for tone in FIXED_TONES {
        let color = tone.for_appearance(appearance);
        let (value, alpha) =
            if high_contrast && tone.role == ToneRole::Surface && color.alpha == 0xff {
                (palette.surface.0, 0xff)
            } else {
                (color.color.0, color.alpha)
            };
        let _ = document.color_variable(tone.name, rgb(value, alpha));
    }
    Ok(())
}

/// `ui/shell/flamewm.css` accent-derived tokens with the alpha each keeps in its `:root` default.
pub(super) const ACCENT_TOKEN_ALPHAS: [(&str, u8); 10] = [
    ("--accent", 0xff),
    ("--accent-soft", ACCENT_SOFT_ALPHA),
    (
        "--accent-select",
        flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA,
    ),
    (
        "--accent-select-edge",
        flamewm_ui_core::context_menu::MENU_SELECT_EDGE_ALPHA,
    ),
    ("--accent-strong", 0xdd),
    ("--desktop-hover", 0x26),
    ("--desktop-hover-border", 0x4d),
    ("--desktop-selected", 0x47),
    ("--desktop-selected-border", 0xa6),
    ("--snap-fill", 0x33),
];

/// Projects every accent-derived token from the live `accent`/`accentOpacity` pair.
pub(super) fn project_accent_tokens(
    document: &mut impl UiDocumentAccess,
    snapshot: &SettingsSnapshot,
) -> Result<(), String> {
    project_palette_tokens(document, snapshot)?;
    // One accent resolution feeds every derived token: the hue is shared, only the alpha differs.
    let accent = accent_color(snapshot);
    for (name, alpha) in ACCENT_TOKEN_ALPHAS {
        document.color_variable(name, accent_tint(accent, alpha))?;
    }
    // Only surfaces that draw a preview/selection outline compile this variable in.
    let _ = document.color_variable(
        "--preview-outline",
        UiColor {
            a: flamewm_ui_core::style::PREVIEW_OUTLINE_ALPHA,
            ..accent
        },
    );
    // Keyboard focus ring: the live accent hue, opaque at any accentOpacity (an indicator, like the
    // preview outline). Without this the built-in red default stays on every focus-visible border.
    document.color_variable("--focus-ring", UiColor { a: 0xff, ..accent })?;
    Ok(())
}

pub(super) fn accent_color(snapshot: &SettingsSnapshot) -> UiColor {
    let accent = rgb(flamewm_ui_core::accent::accent(snapshot).0, 255);
    let opacity = percent_setting(snapshot, "accentOpacity", DEFAULT_ACCENT_OPACITY);
    UiColor {
        a: opacity_alpha(opacity),
        ..accent
    }
}

/// Derived accent token: keeps the stylesheet's base alpha, scaled by `accentOpacity`. `accent` is
/// the [`accent_color`] of the same snapshot.
pub(super) fn accent_tint(accent: UiColor, base_alpha: u8) -> UiColor {
    UiColor {
        a: ((u16::from(base_alpha) * u16::from(accent.a)) / 255) as u8,
        ..accent
    }
}

pub(super) fn opacity_alpha(percent: u8) -> u8 {
    // Settings files validate 0..100, but the control wire accepts any u8. Clamp at the
    // conversion boundary so an out-of-range percent saturates to full alpha instead of
    // wrapping when narrowed back to u8.
    let scaled = (u16::from(percent.min(100)) * 255) / 100;
    u8::try_from(scaled).unwrap_or(u8::MAX)
}

pub(super) fn rgb(value: u32, alpha: u8) -> UiColor {
    UiColor {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
        a: alpha,
    }
}

#[cfg(test)]
mod opacity_alpha_tests {
    use super::opacity_alpha;

    #[test]
    fn valid_percents_keep_the_existing_alpha() {
        assert_eq!(opacity_alpha(0), 0);
        assert_eq!(opacity_alpha(50), 127);
        assert_eq!(opacity_alpha(100), u8::MAX);
    }

    #[test]
    fn out_of_range_percent_saturates_instead_of_wrapping() {
        for percent in [101, 128, 200, u8::MAX] {
            assert_eq!(opacity_alpha(percent), u8::MAX, "percent {percent}");
        }
    }
}
