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
    let _ = flamewm_ui_document::appearance_tokens::project_overlay_tokens(
        document,
        flamewm_ui_core::glass::overlays_from_settings(snapshot),
    );
    // The taskbar highlight is a third of the menu overlays, like the Windows 11 taskbar.
    let overlays = flamewm_ui_core::glass::overlays_from_settings(snapshot);
    for (name, overlay) in [
        ("--entry-hover", overlays.hover),
        ("--entry-pressed", overlays.pressed),
    ] {
        let _ = document.color_variable(name, rgb(overlay.color.0, overlay.alpha / 3));
    }
    let appearance = if flamewm_ui_core::glass::appearance_from_settings(snapshot).light {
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
    crate::projection::set_start_header_ink(start_header_ink(
        accent_color(snapshot),
        flamewm_ui_core::glass::appearance_from_settings(snapshot).light,
    ));
    Ok(())
}

/// Start section-letter ink. Dark keeps the accent. Light darkens the accent in 5% steps until it
/// reaches `BODY_MIN_CONTRAST` on the light Start surface (`--c-1c2740` Light tone).
pub(super) fn start_header_ink(accent: UiColor, light: bool) -> UiColor {
    if !light {
        return accent;
    }
    let surface = FIXED_TONES
        .iter()
        .find(|tone| tone.name == "--c-1c2740")
        .map_or(flamewm_skin::palette::Rgb(0x00eb_edee), |tone| {
            tone.light.color
        });
    let channels = |scale: u32| {
        let scale_channel = |c: u8| u32::from(c) * scale / 100;
        flamewm_skin::palette::Rgb(
            (scale_channel(accent.r) << 16)
                | (scale_channel(accent.g) << 8)
                | scale_channel(accent.b),
        )
    };
    (0..=100)
        .rev()
        .step_by(5)
        .map(channels)
        .find(|ink| {
            flamewm_skin::palette::contrast_ratio(*ink, surface)
                >= flamewm_skin::palette::BODY_MIN_CONTRAST
        })
        .map_or(rgb(0, 0xff), |ink| rgb(ink.0, 0xff))
}

/// `ui/shell/flamewm.css` accent-derived tokens with the alpha each keeps in its `:root` default.
pub(super) const ACCENT_TOKEN_ALPHAS: [(&str, u8); 8] = [
    ("--accent", 0xff),
    ("--accent-soft", ACCENT_SOFT_ALPHA),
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
    for (name, alpha) in ACCENT_TOKEN_ALPHAS {
        document.color_variable(name, accent_tint(snapshot, alpha))?;
    }
    // Only surfaces that draw a preview/selection outline compile this variable in.
    let _ = document.color_variable(
        "--preview-outline",
        UiColor {
            a: flamewm_ui_core::style::PREVIEW_OUTLINE_ALPHA,
            ..accent_color(snapshot)
        },
    );
    // Keyboard focus ring: the live accent hue, opaque at any accentOpacity (an indicator, like the
    // preview outline). Without this the built-in red default stays on every focus-visible border.
    document.color_variable(
        "--focus-ring",
        UiColor {
            a: 0xff,
            ..rgb(flamewm_ui_core::accent::accent(snapshot).0, 255)
        },
    )?;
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

/// Derived accent token: keeps the stylesheet's base alpha, scaled by `accentOpacity`.
pub(super) fn accent_tint(snapshot: &SettingsSnapshot, base_alpha: u8) -> UiColor {
    let accent = accent_color(snapshot);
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
mod start_header_tests {
    use super::*;

    #[test]
    fn light_header_ink_meets_body_contrast_and_dark_keeps_accent() {
        let accent = UiColor {
            a: 0xff,
            r: 0x3d,
            g: 0xae,
            b: 0xe9,
        };
        let ink = start_header_ink(accent, true);
        let surface = flamewm_skin::palette::Rgb(0x00eb_edee);
        let ratio = flamewm_skin::palette::contrast_ratio(
            flamewm_skin::palette::Rgb(
                (u32::from(ink.r) << 16) | (u32::from(ink.g) << 8) | u32::from(ink.b),
            ),
            surface,
        );
        assert!(
            ratio >= flamewm_skin::palette::BODY_MIN_CONTRAST,
            "ratio {ratio}"
        );
        assert_eq!(start_header_ink(accent, false), accent);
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
