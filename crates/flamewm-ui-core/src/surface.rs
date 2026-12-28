//! Canonical `FlameWM` surface material contract, renderer neutral.
//! Settings, Explorer, Terminal, Shell and WM decorations share these fill,
//! contour and alpha-blending rules. The renderer-specific `UiColor` mapping
//! lives in flamewm-ui-x11::surface_style.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::settings_groups::is_group_custom;
use flamewm_skin::palette::Palette;

/// Shared Surfaces fill for desktop menus: `surfaceColor` RGB with the `surfaceOpacity` alpha.
///
/// `width` is the band thickness of a contour (`windowOutlineWidth`); fills that have no stroke
/// carry `1`, the shared hairline width, and ignore it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceFill {
    pub rgb: u32,
    pub alpha: u8,
    pub width: u32,
}

const DEFAULT_SURFACE_RIM_PERCENT: u8 = crate::glass::DARK.rim_percent;

/// Maps `surfaceColor` / `surfaceOpacity` to a fill. Same mapping as the shell
/// `settings_projection::surface_background`; invalid colours fall back to the default.
#[must_use]
pub fn surface_fill(snapshot: &SettingsSnapshot) -> SurfaceFill {
    // highContrast is the opaque palette surface whatever the glass keys say; check it before the
    // full appearance build it would discard (the same order `dock_fill` uses).
    let high_contrast = crate::glass::high_contrast_from_settings(snapshot);
    if high_contrast {
        return SurfaceFill {
            rgb: crate::glass::palette_from_settings(snapshot).surface.0,
            alpha: 255,
            width: 1,
        };
    }
    surface_fill_with(
        snapshot,
        crate::glass::appearance_from_settings(snapshot),
        high_contrast,
    )
}

/// [`surface_fill`] for a caller that already resolved the appearance, so one projection resolves
/// the settings once instead of once per surface it paints. `high_contrast` is that caller's
/// already-checked flag.
fn surface_fill_with(
    snapshot: &SettingsSnapshot,
    appearance: crate::glass::Appearance,
    high_contrast: bool,
) -> SurfaceFill {
    // Menus, popups and Start take the GlassRegular resolver: alpha comes from glassOpacityPercent,
    // reduceTransparency makes it opaque. `surfaceColor` stays the user tint when glass is translucent.
    let material = crate::glass::resolve(
        crate::glass::MaterialRole::GlassRegular,
        appearance,
        100,
        crate::glass::RendererCaps {
            backdrop_blur: true,
        },
    );
    // highContrast: the opaque surface is the palette surface (pure black on Dark, white on Light).
    // The caller already checked the setting; re-reading it here would repeat that map lookup.
    let rgb = if high_contrast {
        crate::glass::palette_from_settings(snapshot).surface.0
    } else if appearance.reduce_transparency {
        material.tint_rgb
    } else if !is_group_custom(snapshot, "surface") {
        // Custom surface off: the theme default. Dark is the Dark surface, Light the Light surface, so
        // a stored colour from an earlier Dark session cannot pin dark glass into the Light theme.
        theme_surface_rgb(appearance)
    } else {
        match snapshot.values.get("surfaceColor") {
            // Light keeps the Dark preset tint only as the untouched default: it is swapped for the
            // light token. Any other saved colour is an explicit user choice and wins.
            Some(SettingValue::Text(value)) => {
                flamewm_api::color::parse_hex_u32(value).map(|rgb| {
                    if appearance.light && rgb == crate::glass::DARK.tint_rgb {
                        material.tint_rgb
                    } else {
                        rgb
                    }
                })
            }
            _ => None,
        }
        .unwrap_or(material.tint_rgb)
    };
    SurfaceFill {
        rgb,
        alpha: ((u32::from(material.alpha_permille) * 255 + 500) / 1000) as u8,
        width: 1,
    }
}

/// Surface colour the active theme uses when the Surfaces custom switch is off.
#[must_use]
pub fn theme_surface_rgb(appearance: crate::glass::Appearance) -> u32 {
    if appearance.light {
        Palette::LIGHT.surface.0
    } else {
        crate::glass::DEFAULT_SURFACE_RGB
    }
}

/// Titlebar material fill from the shared Surfaces policy.
///
/// Titlebars use the configured `surfaceColor` with the same effective opacity and
/// `reduceTransparency` behavior as other shared surfaces.
#[must_use]
pub fn titlebar_fill(snapshot: &SettingsSnapshot) -> SurfaceFill {
    surface_fill(snapshot)
}

/// `titlebarButtonStyle` as the shared titlebar shape: `square` is square, and an unset, empty or
/// unknown value is the `circle` default. Both window-manager backends read it through here.
#[must_use]
pub fn titlebar_button_shape(
    snapshot: &SettingsSnapshot,
) -> flamewm_skin::recipes::decoration::ButtonShape {
    use flamewm_skin::recipes::decoration::ButtonShape;
    match snapshot.values.get("titlebarButtonStyle") {
        Some(SettingValue::Text(value)) if value == "square" => ButtonShape::Square,
        _ => ButtonShape::Circle,
    }
}

/// Light taskbar alpha floor (0.8 of 255). See `dock_fill`.
const LIGHT_TASKBAR_MIN_ALPHA: u8 = 204;

/// Taskbar/Dock fill from the resolved Dock material: Blur Only neutral, Inherit glass, or Custom
/// Tint. Reduce transparency yields the opaque Dock solid.
#[must_use]
pub fn dock_fill(snapshot: &SettingsSnapshot) -> SurfaceFill {
    // highContrast (WCAG 1.4.11): the taskbar and its capsules take the opaque palette surface, the
    // same as menus and Start, whatever the Dock material, tint or glass alpha says. Checked before
    // the appearance build it would discard.
    let high_contrast = crate::glass::high_contrast_from_settings(snapshot);
    if high_contrast {
        return SurfaceFill {
            rgb: crate::glass::palette_from_settings(snapshot).surface.0,
            alpha: 255,
            width: 1,
        };
    }
    // Blur Only and Custom Tint read only their own keys; resolving them directly avoids the full
    // appearance build (tint hex, light mode, backdrop and the regular-glass ink solve).
    if let Some(material) = crate::glass::non_inherit_dock_material_from_settings(snapshot) {
        return SurfaceFill {
            rgb: material.tint_rgb,
            alpha: ((u32::from(material.alpha_permille) * 255 + 500) / 1000) as u8,
            width: 1,
        };
    }
    let appearance = crate::glass::appearance_from_settings(snapshot);
    // Inherit is the shared surface: same surfaceColor, glass alpha and reduce-transparency solid
    // as popups and widgets, so the taskbar cannot drift from them.
    let mut fill = surface_fill_with(snapshot, appearance, high_contrast);
    // Light ink is dark: a translucent light bar over a dark wallpaper reads as dark glass
    // with dark text (Pass 12). Only the taskbar takes the floor; popups keep the glass alpha.
    if appearance.light && !appearance.reduce_transparency {
        fill.alpha = fill.alpha.max(LIGHT_TASKBAR_MIN_ALPHA);
    }
    fill
}

/// Taskbar/Dock `(opacity, blur)` percents for the pseudo-transparency backdrop. Shared by the X11
/// shell and the Wayland compositor so both backends read one Dock material.
#[must_use]
pub fn dock_backdrop_percents(snapshot: &SettingsSnapshot) -> (u8, u8) {
    // Flat materials are opaque with no backdrop, whatever the Dock mode.
    if crate::glass::reduce_transparency_from_settings(snapshot) {
        return (100, 0);
    }
    if let Some(material) = crate::glass::non_inherit_dock_material_from_settings(snapshot) {
        return (
            u8::try_from(material.alpha_permille / 10).unwrap_or(100),
            crate::glass::blur_percent_from_px(material.blur_px),
        );
    }
    let dock = crate::glass::resolve(
        crate::glass::MaterialRole::Dock,
        crate::glass::appearance_from_settings(snapshot),
        100,
        crate::glass::RendererCaps {
            backdrop_blur: true,
        },
    );
    (
        u8::try_from(dock.alpha_permille / 10).unwrap_or(100),
        crate::glass::blur_percent_from_px(dock.blur_px),
    )
}

/// Backdrop blur percent that menus and inheriting widgets use: the regular glass blur, 0 when
/// reduce transparency is on.
#[must_use]
pub fn surface_blur_percent(snapshot: &SettingsSnapshot) -> u8 {
    crate::glass::regular_blur_percent_from_settings(snapshot)
}

/// Thickness bounds shared by `surfaceOutlineWidth` and `windowOutlineWidth`: 1..=4 px.
pub const MAX_OUTLINE_WIDTH: u32 = 4;

fn outline_width(snapshot: &SettingsSnapshot, key: &str) -> u32 {
    match snapshot.values.get(key) {
        Some(SettingValue::Integer(value)) => u32::try_from(*value).unwrap_or(1),
        Some(SettingValue::Percent(value)) => u32::from(*value),
        _ => 1,
    }
    .clamp(1, MAX_OUTLINE_WIDTH)
}

/// Setting keys of one outline group.
struct OutlineKeys {
    color: &'static str,
    opacity: &'static str,
    width: &'static str,
}

const SURFACE_OUTLINE_KEYS: OutlineKeys = OutlineKeys {
    color: "surfaceOutlineColor",
    opacity: "surfaceOutlineOpacity",
    width: "surfaceOutlineWidth",
};

const WINDOW_OUTLINE_KEYS: OutlineKeys = OutlineKeys {
    color: "windowOutlineColor",
    opacity: "windowOutlineOpacity",
    width: "windowOutlineWidth",
};

fn outline_fill(snapshot: &SettingsSnapshot, keys: OutlineKeys) -> SurfaceFill {
    let rgb = match snapshot.values.get(keys.color) {
        Some(SettingValue::Text(value)) => flamewm_api::color::parse_hex_u32(value),
        _ => None,
    }
    .unwrap_or(0x0099_9999);
    let opacity = match snapshot.values.get(keys.opacity) {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => DEFAULT_SURFACE_RIM_PERCENT,
    };
    SurfaceFill {
        rgb,
        alpha: ((u16::from(opacity) * 255) / 100) as u8,
        width: outline_width(snapshot, keys.width),
    }
}

/// Shared surface outline (`surfaceOutlineColor`, `surfaceOutlineOpacity`, `surfaceOutlineWidth`):
/// neutral gray (#999999), 50 %, 1 px by default. All native surface renderers consume this contract.
#[must_use]
pub fn surface_stroke(snapshot: &SettingsSnapshot) -> SurfaceFill {
    outline_fill(snapshot, SURFACE_OUTLINE_KEYS)
}

/// Window frame outline. It inherits the surface outline unless `customWindowOutline` is on, in
/// which case `windowOutlineColor`/`Opacity`/`Width` apply.
#[must_use]
pub fn window_outline_stroke(snapshot: &SettingsSnapshot) -> SurfaceFill {
    // `outlines` off means "drawn on nothing": the fill is fully transparent and no
    // contour is emitted, rather than hiding the setting and drawing it anyway.
    if matches!(
        snapshot.values.get("outlines"),
        Some(SettingValue::Boolean(false))
    ) {
        return SurfaceFill {
            rgb: 0,
            alpha: 0,
            width: 1,
        };
    }
    if matches!(
        snapshot.values.get("customWindowOutline"),
        Some(SettingValue::Boolean(true))
    ) {
        outline_fill(snapshot, WINDOW_OUTLINE_KEYS)
    } else {
        surface_stroke(snapshot)
    }
}

#[cfg(test)]
mod window_outline_stroke_tests {
    use super::*;

    #[test]
    fn window_outline_defaults_to_neutral_gray_at_half_opacity_and_one_pixel() {
        let stroke = window_outline_stroke(&SettingsSnapshot::new(1));
        assert_eq!(stroke.rgb, 0x0099_9999);
        assert_eq!(stroke.alpha, 127);
        assert_eq!(stroke.width, 1);
    }

    #[test]
    fn missing_custom_window_outline_color_defaults_to_neutral_gray() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("customWindowOutline".into(), SettingValue::Boolean(true));

        let stroke = window_outline_stroke(&snapshot);
        assert_eq!(stroke.rgb, 0x0099_9999);
        assert_eq!(stroke.alpha, 127);
        assert_eq!(stroke.width, 1);
    }

    #[test]
    fn window_outline_width_is_read_and_clamped_to_one_through_four() {
        let width = |value: SettingValue| {
            let mut snapshot = SettingsSnapshot::new(1);
            snapshot
                .values
                .insert("customWindowOutline".into(), SettingValue::Boolean(true));
            snapshot.values.insert("windowOutlineWidth".into(), value);
            window_outline_stroke(&snapshot).width
        };
        assert_eq!(width(SettingValue::Integer(3)), 3);
        assert_eq!(width(SettingValue::Integer(0)), 1, "below the minimum");
        assert_eq!(width(SettingValue::Integer(9)), 4, "above the maximum");
        assert_eq!(width(SettingValue::Text("bogus".into())), 1);
    }

    #[test]
    fn outlines_off_makes_the_frame_outline_invisible() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(window_outline_stroke(&snapshot).alpha, 127);
        snapshot
            .values
            .insert("outlines".into(), SettingValue::Boolean(false));
        let stroke = window_outline_stroke(&snapshot);
        assert_eq!(stroke.alpha, 0, "disabled outlines must draw nothing");
    }

    #[test]
    fn window_outline_inherits_the_surface_outline_until_custom_is_on() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceOutlineOpacity".into(), SettingValue::Percent(80));
        snapshot
            .values
            .insert("surfaceOutlineWidth".into(), SettingValue::Integer(2));
        snapshot
            .values
            .insert("windowOutlineOpacity".into(), SettingValue::Percent(10));
        let inherited = window_outline_stroke(&snapshot);
        assert_eq!((inherited.alpha, inherited.width), (204, 2));
        snapshot
            .values
            .insert("customWindowOutline".into(), SettingValue::Boolean(true));
        let custom = window_outline_stroke(&snapshot);
        assert_eq!((custom.alpha, custom.width), (25, 1));
    }
}

#[cfg(test)]
mod titlebar_fill_tests {
    use super::*;

    #[test]
    fn taskbar_surface_fill_matches_the_surfaces_switch_and_opacity() {
        // SS07 inputs: surfaceColor #284F77 at surfaceOpacity 67 gives alpha 171/255 (67.06%).
        // Composited over black that is (27,53,80), the harness expectation.
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in [
            ("surfaceCustom", SettingValue::Boolean(true)),
            ("surfaceColor", SettingValue::Text("#284F77".into())),
            ("surfaceOpacity", SettingValue::Percent(67)),
        ] {
            snapshot.values.insert(key.into(), value);
        }
        let fill = surface_fill(&snapshot);
        assert_eq!(fill.rgb, 0x0028_4F77);
        assert_eq!(fill.alpha, 171);
    }

    #[test]
    fn titlebar_uses_the_shared_surface_fill_policy() {
        let snapshot = SettingsSnapshot::new(1);
        assert_eq!(titlebar_fill(&snapshot), surface_fill(&snapshot));

        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(65));
        snapshot
            .values
            .insert("glassOpacityPercent".into(), SettingValue::Percent(42));
        assert_eq!(titlebar_fill(&snapshot), surface_fill(&snapshot));
    }

    #[test]
    fn configured_surface_color_is_exact_at_full_opacity() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        snapshot
            .values
            .insert("surfaceColor".into(), SettingValue::Text("#202326".into()));
        snapshot
            .values
            .insert("glassOpacityPercent".into(), SettingValue::Percent(100));
        snapshot
            .values
            .insert("surfaceCustom".into(), SettingValue::Boolean(true));
        let fill = titlebar_fill(&snapshot);
        assert_eq!((fill.rgb, fill.alpha), (0x0020_2326, 255));
        assert_eq!(fill, surface_fill(&snapshot));
    }

    #[test]
    fn reduce_transparency_keeps_the_opaque_titlebar_solid() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(true));
        let fill = titlebar_fill(&snapshot);
        assert_eq!((fill.rgb, fill.alpha), (0x0020_2020, 255));
    }
}

#[cfg(test)]
mod surface_stroke_contract_tests {
    use super::*;
    #[test]
    fn shared_contour_defaults_to_neutral_gray_at_half_opacity() {
        let stroke = surface_stroke(&SettingsSnapshot::new(1));
        assert_eq!(stroke.rgb, 0x0099_9999);
        assert_eq!(stroke.alpha, 127);
        assert_eq!(stroke.width, 1);
    }
    #[test]
    fn border_is_independent_from_surface_opacity_and_accepts_zero() {
        let mut s = SettingsSnapshot::new(1);
        s.values
            .insert("surfaceOpacity".into(), SettingValue::Percent(100));
        s.values.insert(
            "surfaceOutlineColor".into(),
            SettingValue::Text("#112233".into()),
        );
        s.values
            .insert("surfaceOutlineOpacity".into(), SettingValue::Percent(0));
        assert_eq!(
            surface_stroke(&s),
            SurfaceFill {
                rgb: 0x0011_2233,
                alpha: 0,
                width: 1,
            }
        );
        s.values
            .insert("surfaceOutlineOpacity".into(), SettingValue::Percent(100));
        assert_eq!(surface_stroke(&s).alpha, 255);
    }
}

/// Glass material tuning read from the `surface*Percent` keys. Defaults are the Dark preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlassMaterial {
    pub saturation_percent: u32,
}

/// Reads the glass material keys; missing or non-percent values use the Dark preset.
#[must_use]
pub fn glass_material(snapshot: &SettingsSnapshot) -> GlassMaterial {
    let read = |key: &str, default: u8| match snapshot.values.get(key) {
        Some(SettingValue::Percent(value)) => u32::from(*value),
        _ => u32::from(default),
    };
    let dark = crate::glass::DARK;
    GlassMaterial {
        saturation_percent: read("surfaceSaturationPercent", dark.saturation_percent).min(200),
    }
}

/// Scales each channel's distance from its Rec.601 luma by `percent / 100`, clamped to 0..=255.
/// 100 returns the input unchanged.
#[must_use]
pub fn saturate_rgb(rgb: u32, percent: u32) -> u32 {
    let channels = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
    let luma = (channels[0] * 77 + channels[1] * 150 + channels[2] * 29) / 256;
    let mut out = 0_u32;
    for (index, channel) in channels.iter().enumerate() {
        let value =
            i64::from(luma) + (i64::from(*channel) - i64::from(luma)) * i64::from(percent) / 100;
        let clamped = value.clamp(0, 255) as u32;
        out |= clamped << (16 - 8 * index as u32);
    }
    out
}

#[cfg(test)]
mod glass_material_tests {
    use super::*;

    #[test]
    fn saturation_is_identity_at_100_and_clamps() {
        assert_eq!(saturate_rgb(0x0012_3456, 100), 0x0012_3456);
        assert_eq!(saturate_rgb(0x00ff_ffff, 200), 0x00ff_ffff);
        assert_eq!(saturate_rgb(0x0000_0000, 200), 0);
        // Grey has no chroma: any boost leaves it unchanged.
        assert_eq!(saturate_rgb(0x0080_8080, 165), 0x0080_8080);
        // Boosting a reddish tone moves red further from green and blue.
        let boosted = saturate_rgb(0x0040_2020, 165);
        assert!((boosted >> 16) & 0xff > 0x40);
        assert!((boosted >> 8) & 0xff < 0x20);
    }

    #[test]
    fn material_defaults_to_dark_and_reads_keys() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(glass_material(&snapshot).saturation_percent, 170);
        snapshot.values.insert(
            "surfaceSaturationPercent".into(),
            SettingValue::Percent(100),
        );
        let material = glass_material(&snapshot);
        assert_eq!(material.saturation_percent, 100);
    }
}

#[cfg(test)]
mod titlebar_surface_tests {
    use super::*;

    /// Titlebars take the shared surface fill unchanged, so with default settings a titlebar paints
    /// the same colour and alpha as the panel and menus (black at 75%, the shipped surface contract).
    #[test]
    fn titlebar_fill_defaults_match_the_shared_surface() {
        let snapshot = SettingsSnapshot::new(1);
        let bar = titlebar_fill(&snapshot);
        assert_eq!(bar, surface_fill(&snapshot));
        assert_eq!((bar.rgb, bar.alpha), (0x0000_0000, 191));
    }
}

/// Blend a configured surface contour over an opaque RGB pixel. This is
/// shared by X11 frame pixels and software-rendered titlebar edges, which
/// must round channels identically at the configured opacity.
#[must_use]
pub const fn blend_surface_over_rgb(base: u32, overlay: SurfaceFill) -> u32 {
    let alpha = overlay.alpha as u32;
    let reverse = 255 - alpha;
    let source = overlay.rgb;
    let red = (((source >> 16 & 0xff) * alpha + (base >> 16 & 0xff) * reverse) / 255) << 16;
    let green = (((source >> 8 & 0xff) * alpha + (base >> 8 & 0xff) * reverse) / 255) << 8;
    let blue = ((source & 0xff) * alpha + (base & 0xff) * reverse) / 255;
    red | green | blue
}

#[cfg(test)]
mod surface_blend_tests {
    use super::*;
    #[test]
    fn blend_preserves_existing_channel_rounding() {
        for alpha in [0_u8, 1, 25, 63, 127, 254, 255] {
            for bg in [0, 0x0012_3456, 0x00ff_ffff, 0x0000_00ff] {
                for fg in [0, 0x00ab_cdef, 0x00ff_ffff] {
                    let expected = [16, 8, 0].into_iter().fold(0, |out, shift| {
                        out | (((((fg >> shift) & 255) * u32::from(alpha)
                            + ((bg >> shift) & 255) * (255 - u32::from(alpha)))
                            / 255)
                            << shift)
                    });
                    assert_eq!(
                        blend_surface_over_rgb(
                            bg,
                            SurfaceFill {
                                rgb: fg,
                                alpha,
                                width: 1
                            }
                        ),
                        expected
                    );
                }
            }
        }
    }
}

/// Fractional coverage of a 1px inner outline on a rounded surface.
/// Both the native titlebar and UI renderer use the same surface material; this
/// pure geometry is reusable without coupling the skin to an X11 backend.
#[must_use]
pub fn inner_contour_coverage(w: u32, h: u32, radius: u32, x: u32, y: u32) -> u8 {
    if w == 0 || h == 0 || x >= w || y >= h {
        return 0;
    }
    let r = radius.min(w.min(h) / 2);
    let side = r + 2;
    // Corner coverage is mirror-symmetric and depends only on the distance to the nearest
    // two edges, so corner pixels read a per-radius table. Edges and tiny surfaces sample directly.
    if w >= 2 * side + 2 && h >= 2 * side + 2 {
        let fx = x.min(w - 1 - x);
        let fy = y.min(h - 1 - y);
        if fx < side && fy < side {
            return corner_tile_coverage(r, (fy * side + fx) as usize);
        }
    }
    inner_contour_direct(w, h, radius, x, y)
}

/// One byte of the `(r+2)^2` top-left corner coverage for radius `r`, sampled on a reference
/// surface large enough that no far edge reaches it. Built once per radius; later calls only
/// index it.
///
/// `index` is read while the thread-local tile is borrowed instead of returning an `Arc` and
/// dropping it at the call site: `inner_contour_coverage` runs per pixel, and an `Arc` clone per
/// pixel cost an atomic increment and decrement for a value that was only indexed once.
fn corner_tile_coverage(r: u32, index: usize) -> u8 {
    thread_local! {
        /// Radius most recently sampled on this thread. `inner_contour_coverage` runs per
        /// pixel and one radius repeats for a whole contour, so this hit skips the global
        /// map lock and lookup.
        static LAST_TILE: std::cell::RefCell<Option<(u32, Arc<[u8]>)>> =
            const { std::cell::RefCell::new(None) };
    }
    LAST_TILE.with(|last| {
        let mut last = last.borrow_mut();
        if !matches!(&*last, Some((radius, _)) if *radius == r) {
            *last = Some((r, corner_tile_uncached(r)));
        }
        match &*last {
            Some((_, tile)) => tile[index],
            None => 0,
        }
    })
}

fn corner_tile_uncached(r: u32) -> Arc<[u8]> {
    static TILES: OnceLock<Mutex<HashMap<u32, Arc<[u8]>>>> = OnceLock::new();
    let cache = TILES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(tile) = cache.get(&r) {
        return Arc::clone(tile);
    }
    let side = r + 2;
    let reference = 2 * side + 2;
    let mut values = Vec::with_capacity((side * side) as usize);
    for fy in 0..side {
        for fx in 0..side {
            values.push(inner_contour_direct(reference, reference, r, fx, fy));
        }
    }
    let tile: Arc<[u8]> = values.into();
    cache.insert(r, Arc::clone(&tile));
    tile
}

fn inner_contour_direct(w: u32, h: u32, radius: u32, x: u32, y: u32) -> u8 {
    fn inside(x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
        if x < 0.0 || y < 0.0 || x >= w || y >= h {
            return false;
        }
        if r <= 0.0 {
            return true;
        }
        let cx = x.clamp(r, w - r);
        let cy = y.clamp(r, h - r);
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    }
    if w == 0 || h == 0 || x >= w || y >= h {
        return 0;
    }
    // Only pixels within one pixel of the outside can contribute.
    let r = radius.min(w.min(h) / 2);
    let near_left = x <= r;
    let near_right = x.saturating_add(r).saturating_add(1) >= w;
    let near_top = y <= r;
    let near_bottom = y.saturating_add(r).saturating_add(1) >= h;
    if (!(near_left || near_right) || !(near_top || near_bottom))
        && x >= 1
        && y >= 1
        && x + 1 < w
        && y + 1 < h
    {
        return 0;
    }
    let outer_r = r as f32;
    let inner_r = outer_r - 1.0;
    let mut hits = 0_u32;
    for sy in 0..4 {
        for sx in 0..4 {
            let px = x as f32 + (sx as f32 + 0.5) / 4.0;
            let py = y as f32 + (sy as f32 + 0.5) / 4.0;
            if inside(px, py, w as f32, h as f32, outer_r)
                && (w <= 2
                    || h <= 2
                    || !inside(
                        px - 1.0,
                        py - 1.0,
                        (w - 2) as f32,
                        (h - 2) as f32,
                        inner_r.max(0.0),
                    ))
            {
                hits += 1;
            }
        }
    }
    ((hits * 255 + 8) / 16) as u8
}

#[cfg(test)]
mod rounded_contour_tests {
    use super::inner_contour_coverage as alpha;
    #[test]
    fn outlined_corners_curve_and_interior_stays_empty() {
        assert_eq!(alpha(100, 60, 12, 0, 0), 0);
        assert!(alpha(100, 60, 12, 11, 0) > 0);
        assert!(alpha(100, 60, 12, 0, 11) > 0);
        assert_eq!(alpha(100, 60, 12, 30, 30), 0);
        assert!(alpha(100, 60, 12, 99, 49) > 0);
        assert_eq!(alpha(100, 60, 0, 30, 30), 0);
        assert_eq!(alpha(100, 60, 0, 0, 0), 255);
    }

    #[test]
    fn cached_corner_table_matches_direct_sampling() {
        for (w, h, radius) in [
            (100, 60, 12),
            (40, 40, 24),
            (17, 9, 4),
            (64, 64, 0),
            (120, 80, 24),
        ] {
            let r = radius.min(w.min(h) / 2);
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        alpha(w, h, radius, x, y),
                        super::inner_contour_direct(w, h, r, x, y),
                        "{w}x{h} r{radius} at {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn contour_is_mirror_symmetric_on_both_axes() {
        let (w, h, r) = (90, 50, 16);
        for y in 0..h {
            for x in 0..w {
                assert_eq!(alpha(w, h, r, x, y), alpha(w, h, r, w - 1 - x, y));
                assert_eq!(alpha(w, h, r, x, y), alpha(w, h, r, x, h - 1 - y));
            }
        }
    }
}

#[cfg(test)]
mod glass_settings_contract_tests {
    use super::*;

    fn with(pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    #[test]
    fn dock_fill_follows_taskbar_material_mode() {
        let blur_only = dock_fill(&with(&[(
            "taskbarMaterialMode",
            SettingValue::Text("blur-only".into()),
        )]));
        assert_eq!((blur_only.rgb, blur_only.alpha), (0x00ff_ffff, 20));
        let inherit = dock_fill(&with(&[(
            "taskbarMaterialMode",
            SettingValue::Text("inherit".into()),
        )]));
        assert_eq!(
            (inherit.rgb, inherit.alpha),
            (crate::glass::DEFAULT_SURFACE_RGB, 191)
        );
        let custom = dock_fill(&with(&[
            (
                "taskbarMaterialMode",
                SettingValue::Text("custom-tint".into()),
            ),
            ("taskbarCustomTint", SettingValue::Text("#5879ee".into())),
            ("taskbarOpacityPercent", SettingValue::Percent(50)),
        ]));
        assert_eq!((custom.rgb, custom.alpha), (0x0058_79ee, 128));
    }

    #[test]
    fn inherit_taskbar_fill_is_exactly_the_shared_surface_fill() {
        for reduce in [false, true] {
            let snapshot = with(&[
                ("reduceTransparency", SettingValue::Boolean(reduce)),
                ("surfaceColor", SettingValue::Text("#333333".into())),
                ("taskbarMaterialMode", SettingValue::Text("inherit".into())),
            ]);
            let dock = dock_fill(&snapshot);
            let surface = surface_fill(&snapshot);
            assert_eq!(
                (dock.rgb, dock.alpha),
                (surface.rgb, surface.alpha),
                "reduce={reduce}"
            );
        }
    }

    fn channel_spread(rgb: u32) -> u32 {
        let channels = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
        channels.iter().max().unwrap() - channels.iter().min().unwrap()
    }

    #[test]
    fn default_flat_and_glass_surfaces_are_neutral_for_every_accent() {
        for appearance in ["dark", "light"] {
            for accent in ["red", "blue", "#22c55e"] {
                for reduce in [true, false] {
                    let snapshot = with(&[
                        ("appearance", SettingValue::Text(appearance.into())),
                        ("accent", SettingValue::Text(accent.into())),
                        ("reduceTransparency", SettingValue::Boolean(reduce)),
                    ]);
                    let fill = surface_fill(&snapshot);
                    let spread = channel_spread(fill.rgb);
                    assert!(
                        spread <= 4,
                        "{appearance}/{accent}/reduce={reduce}: default surface {:06x} has chroma spread {spread}",
                        fill.rgb
                    );
                }
            }
        }
    }

    #[test]
    fn reduce_transparency_makes_every_fill_and_dock_opaque_without_blur() {
        let reduced = with(&[("reduceTransparency", SettingValue::Boolean(true))]);
        let menu = surface_fill(&reduced);
        assert_eq!((menu.rgb, menu.alpha), (0x0020_2020, 255));
        assert_eq!(surface_blur_percent(&reduced), 0);
        let dock = dock_fill(&reduced);
        assert_eq!((dock.rgb, dock.alpha), (0x0020_2020, 255));
        let custom_dock = dock_fill(&with(&[
            ("reduceTransparency", SettingValue::Boolean(true)),
            (
                "taskbarMaterialMode",
                SettingValue::Text("custom-tint".into()),
            ),
            ("taskbarCustomTint", SettingValue::Text("#5879ee".into())),
        ]));
        assert_eq!((custom_dock.rgb, custom_dock.alpha), (0x0058_79ee, 255));
    }

    #[test]
    fn menu_blur_is_regular_glass_blur_as_percent() {
        // Default glassBlurPx 28 over 40 px is 70%.
        assert_eq!(
            surface_blur_percent(&SettingsSnapshot::new(1)),
            70,
            "translucent default keeps the regular glass blur"
        );
        assert_eq!(surface_blur_percent(&with(&[])), 70);
    }

    #[test]
    fn surface_blur_owns_blur_unless_glass_custom() {
        let legacy = with(&[("surfaceBlurPercent", SettingValue::Percent(50))]);
        assert_eq!(
            crate::glass::appearance_from_settings(&legacy).glass_blur_px,
            20
        );
        // Without glassCustom the Surfaces blur slider owns the blur, so a glassBlurPx mirror left
        // by a preset must not shadow it (glass/settings.rs).
        let mirror_left_by_preset = with(&[
            ("surfaceBlurPercent", SettingValue::Percent(50)),
            ("glassBlurPx", SettingValue::Percent(10)),
        ]);
        assert_eq!(
            crate::glass::appearance_from_settings(&mirror_left_by_preset).glass_blur_px,
            20
        );
        // With glassCustom on, the glass key is live and wins over the surface key.
        let custom = with(&[
            ("glassCustom", SettingValue::Boolean(true)),
            ("surfaceBlurPercent", SettingValue::Percent(50)),
            ("glassBlurPx", SettingValue::Percent(10)),
        ]);
        assert_eq!(
            crate::glass::appearance_from_settings(&custom).glass_blur_px,
            10
        );
    }
}

#[cfg(test)]
mod light_surface_tests {
    use super::*;
    use flamewm_api::settings::SettingValue;

    fn with(appearance: &str, color: &str) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        snapshot
            .values
            .insert("surfaceCustom".into(), SettingValue::Boolean(true));
        snapshot
            .values
            .insert("appearance".into(), SettingValue::Text(appearance.into()));
        snapshot
            .values
            .insert("surfaceColor".into(), SettingValue::Text(color.into()));
        snapshot
    }

    #[test]
    fn light_replaces_only_the_default_dark_surface_colour() {
        assert_eq!(surface_fill(&with("light", "#eaf4ff")).rgb, 0x00f4_f5f7);
        assert_eq!(surface_fill(&with("light", "#123456")).rgb, 0x0012_3456);
        assert_eq!(surface_fill(&with("dark", "#eaf4ff")).rgb, 0x00ea_f4ff);
    }
}

#[cfg(test)]
mod surface_theme_default_tests {
    use super::*;

    fn snapshot_with(pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    #[test]
    fn light_taskbar_inherit_has_legible_alpha_floor() {
        let light = dock_fill(&snapshot_with(&[
            ("appearance", SettingValue::Text("light".into())),
            ("taskbarMaterialMode", SettingValue::Text("inherit".into())),
        ]));
        assert_eq!(light.alpha, LIGHT_TASKBAR_MIN_ALPHA);
        assert_eq!(light.rgb, Palette::LIGHT.surface.0);
        let dark = dock_fill(&snapshot_with(&[
            ("appearance", SettingValue::Text("dark".into())),
            ("taskbarMaterialMode", SettingValue::Text("inherit".into())),
        ]));
        assert!(dark.alpha < LIGHT_TASKBAR_MIN_ALPHA);
    }

    #[test]
    fn default_surface_follows_the_light_theme_when_custom_is_off() {
        let snapshot = snapshot_with(&[
            ("appearance", SettingValue::Text("light".into())),
            ("glassOpacityPercent", SettingValue::Percent(100)),
            ("surfaceColor", SettingValue::Text("#202326".into())),
        ]);
        assert_eq!(surface_fill(&snapshot).rgb, Palette::LIGHT.surface.0);
        assert_eq!(dock_fill(&snapshot).rgb, Palette::LIGHT.surface.0);
    }

    #[test]
    fn default_surface_is_black_when_custom_is_off() {
        let snapshot = snapshot_with(&[
            ("glassOpacityPercent", SettingValue::Percent(100)),
            ("surfaceColor", SettingValue::Text("#f4f5f7".into())),
        ]);
        assert_eq!(
            surface_fill(&snapshot).rgb,
            crate::glass::DEFAULT_SURFACE_RGB
        );
    }

    #[test]
    fn custom_surface_colour_is_kept_when_custom_is_on_in_either_theme() {
        for appearance in ["light", "dark"] {
            let snapshot = snapshot_with(&[
                ("appearance", SettingValue::Text(appearance.into())),
                ("glassOpacityPercent", SettingValue::Percent(100)),
                ("surfaceCustom", SettingValue::Boolean(true)),
                ("surfaceColor", SettingValue::Text("#336699".into())),
            ]);
            assert_eq!(surface_fill(&snapshot).rgb, 0x0033_6699, "{appearance}");
        }
    }

    #[test]
    fn reduce_transparency_still_wins_over_the_theme_default() {
        let snapshot = snapshot_with(&[
            ("appearance", SettingValue::Text("light".into())),
            ("reduceTransparency", SettingValue::Boolean(true)),
        ]);
        let fill = surface_fill(&snapshot);
        assert_eq!(
            (fill.alpha, fill.rgb),
            (255, flamewm_skin::palette::LIGHT_PANEL.0)
        );
    }
}

#[cfg(test)]
mod high_contrast_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    use super::{dock_fill, surface_fill};

    /// highContrast (WCAG 1.4.11): menus and Start are opaque and take the palette surface, so
    /// glass alpha and tint cannot make them translucent or grey.
    #[test]
    fn high_contrast_menu_fill_is_opaque_palette_surface() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("highContrast".into(), SettingValue::Boolean(true));
        let fill = surface_fill(&snapshot);
        assert_eq!((fill.rgb, fill.alpha), (0x0000_0000, 255));
    }

    /// The taskbar fill follows the palette under highContrast, not the Dock tint (9,10,11).
    #[test]
    fn high_contrast_dock_fill_is_opaque_palette_surface() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("highContrast".into(), SettingValue::Boolean(true));
        let fill = dock_fill(&snapshot);
        assert_eq!((fill.rgb, fill.alpha), (0x0000_0000, 255));
    }

    #[test]
    fn default_menu_fill_stays_translucent() {
        let fill = surface_fill(&SettingsSnapshot::new(1));
        assert_ne!(fill.alpha, 255);
    }
}

#[cfg(test)]
mod cached_surface_fill_tests {
    use super::*;

    fn snapshot(revision: u64, pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(revision);
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    fn custom_pairs(opacity: u8) -> Vec<(&'static str, SettingValue)> {
        vec![
            ("surfaceCustom", SettingValue::Boolean(true)),
            ("surfaceColor", SettingValue::Text("#336699".into())),
            ("surfaceOpacity", SettingValue::Percent(opacity)),
        ]
    }

    #[test]
    fn fills_are_unchanged_when_only_the_revision_changes() {
        let pairs = custom_pairs(50);
        let first = snapshot(1, &pairs);
        let derived = snapshot(2, &pairs);
        assert_eq!(surface_fill(&first), surface_fill(&derived));
        assert_eq!(dock_fill(&first), dock_fill(&derived));
    }

    #[test]
    fn fills_track_changed_content_at_the_same_revision() {
        let first = snapshot(1, &custom_pairs(50));
        let changed = snapshot(1, &custom_pairs(80));
        assert_ne!(surface_fill(&first), surface_fill(&changed));
        assert_ne!(dock_fill(&first), dock_fill(&changed));
    }
}
