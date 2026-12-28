//! Shared liquid-glass surface tokens (Tahoe glass). Every native surface reads these through
//! the `surface` contract; presets only write existing `surface*` and `glass*` settings keys, so each
//! option stays individually editable.
//!
//! Mapping: `glassOpacityPercent` mirrors `surfaceOpacity` (tint alpha), and `glassBlurPx` is the
//! `surfaceBlurPercent` value converted to px (`blur_percent / 100 * BLUR_MAX_PX`, rounded).
//! The Dark and Light presets therefore keep the glass and surface keys in agreement.
//!
//! Source of truth: the regular glass and clear glass tokens of the Tahoe design-lab mockup
//! (`styles.css`). Percent fields convert CSS values: blur px / 40 * 100, alpha * 100.
//! Dark: regular glass `rgba(234,244,255,.12)`, 28px blur, saturate 170%, rim `.17`.
//! Light: clear glass `rgba(255,255,255,.045)`, 13px blur, saturate 155%, rim `.23`.

use std::cell::RefCell;

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::settings_groups::is_group_custom;
use flamewm_skin::palette::{
    BODY_MIN_CONTRAST, LIGHT_PANEL, LIGHT_SURFACE, Overlays, Palette, Rgb, contrast_ratio,
    effective_backdrop, ink_palette_on, scrim_alpha_floor_with,
};

mod presets {
    use super::*;

    /// Default `surfaceColor` RGB (neutral black, chroma zero), parsed from the single owner.
    pub const DEFAULT_SURFACE_RGB: u32 = 0x0000_0000;

    /// Blur percent to radius scale: `blur_percent / 100 * BLUR_MAX_PX` at 1x.
    pub const BLUR_MAX_PX: f32 = 40.0;

    /// One liquid-glass option set. Field names mirror the settings keys they write.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct GlassPreset {
        /// `surfaceColor` tint RGB.
        pub tint_rgb: u32,
        /// `surfaceOpacity` tint alpha percent.
        pub tint_percent: u8,
        /// `surfaceBlurPercent`.
        pub blur_percent: u8,
        /// `surfaceOutlineColor` rim RGB.
        pub rim_rgb: u32,
        /// `surfaceOutlineOpacity` rim alpha percent.
        pub rim_percent: u8,
        /// `surfaceSaturationPercent`: backdrop saturation, 100 is identity.
        pub saturation_percent: u8,
        /// `glassOpacityPercent` (4..=100): `GlassRegular` tint alpha. Same value as `tint_percent`,
        /// because the surface tint and the glass regular tint come from one CSS token.
        pub glass_opacity_percent: u8,
        /// `glassBlurPx` (0..=54): `GlassRegular` blur in logical px. Derived from `blur_percent`
        /// as `blur_percent / 100 * BLUR_MAX_PX`, rounded: Dark 70% -> 28px, Light 33% -> 13px.
        pub glass_blur_px: u8,
    }

    /// Shared rim alpha (`surfaceOutlineOpacity` default, and `--rim` in every glass sheet as `#ffffff7f`).
    /// The Settings help text and platform default read this same value.
    pub const RIM_PERCENT: u8 = 50;

    pub const DARK: GlassPreset = GlassPreset {
        tint_rgb: 0x00ea_f4ff,
        tint_percent: 12,
        blur_percent: 70,
        rim_rgb: 0x00ff_ffff,
        rim_percent: RIM_PERCENT,
        saturation_percent: 170,
        glass_opacity_percent: 12,
        glass_blur_px: 28,
    };

    pub const LIGHT: GlassPreset = GlassPreset {
        tint_rgb: 0x00ff_ffff,
        tint_percent: 5,
        blur_percent: 33,
        rim_rgb: 0x00ff_ffff,
        rim_percent: RIM_PERCENT,
        saturation_percent: 155,
        glass_opacity_percent: 5,
        glass_blur_px: 13,
    };

    impl GlassPreset {
        /// Settings keys and values this preset writes, in one fixed order.
        #[must_use]
        pub fn settings_values(self) -> [(&'static str, SettingValue); 9] {
            [
                // Liquid Glass writes `reduceTransparency` off, lifting any earlier flat choice.
                ("reduceTransparency", SettingValue::Boolean(false)),
                (
                    "surfaceColor",
                    SettingValue::Text(format!("#{:06x}", self.tint_rgb)),
                ),
                ("surfaceOpacity", SettingValue::Percent(self.tint_percent)),
                (
                    "surfaceBlurPercent",
                    SettingValue::Percent(self.blur_percent),
                ),
                (
                    "surfaceOutlineColor",
                    SettingValue::Text(format!("#{:06x}", self.rim_rgb)),
                ),
                (
                    "surfaceOutlineOpacity",
                    SettingValue::Percent(self.rim_percent),
                ),
                (
                    "surfaceSaturationPercent",
                    SettingValue::Percent(self.saturation_percent),
                ),
                (
                    "glassOpacityPercent",
                    SettingValue::Percent(self.glass_opacity_percent),
                ),
                ("glassBlurPx", SettingValue::Percent(self.glass_blur_px)),
            ]
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const _: () = assert!(LIGHT.tint_percent < DARK.tint_percent);

        #[test]
        fn dark_is_the_tahoe_default_and_light_is_clear() {
            assert_eq!(DARK.tint_rgb, 0x00ea_f4ff);
            assert_eq!(DARK.blur_percent, 70);
            assert_eq!(LIGHT.rim_percent, DARK.rim_percent);
            assert_eq!(DARK.rim_percent, RIM_PERCENT);
        }

        #[test]
        fn preset_glass_keys_follow_the_surface_tint_and_blur_mapping() {
            for preset in [DARK, LIGHT] {
                let values = preset.settings_values();
                let value = |key: &str| {
                    values
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, value)| value.clone())
                };
                assert_eq!(
                    value("glassOpacityPercent"),
                    Some(SettingValue::Percent(preset.tint_percent))
                );
                let blur_px = (f32::from(preset.blur_percent) / 100.0 * BLUR_MAX_PX).round() as u8;
                assert_eq!(preset.glass_blur_px, blur_px);
                assert_eq!(value("glassBlurPx"), Some(SettingValue::Percent(blur_px)));
            }
            assert_eq!((DARK.glass_opacity_percent, DARK.glass_blur_px), (12, 28));
            assert_eq!((LIGHT.glass_opacity_percent, LIGHT.glass_blur_px), (5, 13));
        }

        #[test]
        fn presets_write_each_surface_key_once_in_order() {
            let keys: Vec<_> = DARK.settings_values().iter().map(|(k, _)| *k).collect();
            assert_eq!(
                keys,
                [
                    "reduceTransparency",
                    "surfaceColor",
                    "surfaceOpacity",
                    "surfaceBlurPercent",
                    "surfaceOutlineColor",
                    "surfaceOutlineOpacity",
                    "surfaceSaturationPercent",
                    "glassOpacityPercent",
                    "glassBlurPx",
                ]
            );
            assert_eq!(
                LIGHT.settings_values()[1].1,
                SettingValue::Text("#ffffff".into())
            );
            assert_eq!(
                DARK.settings_values()[0].1,
                SettingValue::Boolean(false),
                "a preset turns reduceTransparency off"
            );
        }
    }
}

pub use presets::*;

/// Canonical material role a widget declares. Consumers never pick RGBA or blur themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialRole {
    StandardContent,
    ContrastZone,
    GlassRegular,
    GlassClear,
    WindowChrome,
    MenuBar,
    Dock,
}

/// Taskbar/Dock material mode (`taskbarMaterialMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskbarMode {
    BlurOnly,
    Inherit,
    CustomTint,
}

/// Resolved appearance inputs, one per persisted setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Appearance {
    /// `reduceTransparency`.
    pub reduce_transparency: bool,
    /// `glassOpacityPercent` (4..=100).
    pub glass_opacity_percent: u8,
    /// Regular glass tint RGB: the `surfaceColor` when the Surfaces custom switch is on, else the
    /// shared default (neutral black). Chroma zero by default, so the translucent base is not blue.
    pub tint_rgb: u32,
    /// `glassBlurPx` (0..=54).
    pub glass_blur_px: u8,
    /// `taskbarMaterialMode`.
    pub taskbar_mode: TaskbarMode,
    /// `taskbarOpacityPercent` (0..=75).
    pub taskbar_opacity_percent: u8,
    /// `taskbarCustomTint` RGB.
    pub taskbar_custom_tint: u32,
    /// `appearance` is `light` (case-insensitive). `system` and `dark` resolve to the Dark palette.
    pub light: bool,
    /// Derived `wallpaperMeanRgb`: the backdrop glass shows. `None` until the desktop publishes it,
    /// which keeps the material-only ink and no scrim.
    pub backdrop_rgb: Option<u32>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            reduce_transparency: false,
            glass_opacity_percent: flamewm_api::settings_groups::DEFAULT_GLASS_OPACITY,
            tint_rgb: DEFAULT_SURFACE_RGB,
            glass_blur_px: 28,
            taskbar_mode: TaskbarMode::Inherit,
            taskbar_opacity_percent: 8,
            taskbar_custom_tint: 0x0058_79ee,
            light: false,
            backdrop_rgb: None,
        }
    }
}

/// Permille (0..=1000) to a tint alpha byte (0..=255), rounded to nearest.
fn permille_to_alpha(permille: u16) -> u8 {
    ((u32::from(permille.min(1000)) * 255 + 500) / 1000) as u8
}

/// Tint alpha byte to permille, rounded up so a floor is never undershot.
fn alpha_to_permille(alpha: u8) -> u16 {
    (u32::from(alpha) * 1000).div_ceil(255) as u16
}

/// Scrim that keeps the body and muted ink at 4.5:1 over the published backdrop: the scrim colour
/// and the least permille that reaches it. `None` without a backdrop or when no scrim can reach it.
fn scrim_for(appearance: Appearance) -> Option<(u32, u16)> {
    let backdrop = Rgb(appearance.backdrop_rgb?);
    let palette = ink_for(appearance)?;
    let scrim = if palette == Palette::RWR_0_0_9 {
        Rgb(0)
    } else {
        Rgb(0x00ff_ffff)
    };
    let text = scrim_alpha_floor_with(palette.text, backdrop, scrim, BODY_MIN_CONTRAST)?;
    let muted = scrim_alpha_floor_with(palette.muted, backdrop, scrim, BODY_MIN_CONTRAST)?;
    Some((scrim.0, alpha_to_permille(text.max(muted))))
}

/// The exact inputs the ink solve reads. Caching on this key (instead of the whole [`Appearance`])
/// shares one solve between every caller that only differs in taskbar or blur fields, for example
/// material resolution and the text-token projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct InkKey {
    light: bool,
    tint_rgb: u32,
    glass_opacity_percent: u8,
    backdrop_rgb: Option<u32>,
}

impl InkKey {
    const fn from_appearance(appearance: Appearance) -> Self {
        Self {
            light: appearance.light,
            tint_rgb: appearance.tint_rgb,
            glass_opacity_percent: appearance.glass_opacity_percent,
            backdrop_rgb: appearance.backdrop_rgb,
        }
    }
}

/// Ink palette for the glass over the published backdrop; `None` without one.
///
/// The WCAG solve inside `glass_ink` (luminance `powf` plus two scrim binary searches) is the
/// expensive part, and every projection rebuilds the same [`InkKey`] per frame. The result is pure
/// in that key, so a small cache cannot go stale.
fn ink_for(appearance: Appearance) -> Option<Palette> {
    ink_for_key(InkKey::from_appearance(appearance))
}

/// The regular-glass material `(tint_rgb, alpha_permille, blur_px)` memoized per [`Appearance`].
type RegularMaterial = (u32, u16, u16);

thread_local! {
    /// Pure ink solves, one per distinct [`InkKey`] on this thread, least recently used first. A
    /// thread-local table keeps the per-frame `resolve` and text-token projections off a shared
    /// mutex: the solve is pure in the key, so a per-thread copy cannot disagree with another thread's.
    static INK_CACHE: RefCell<Vec<(InkKey, Option<Palette>)>> = const { RefCell::new(Vec::new()) };
    /// Pure regular-glass materials, one per distinct [`Appearance`] on this thread, least recently
    /// used first.
    static REGULAR_CACHE: RefCell<Vec<(Appearance, RegularMaterial)>> =
        const { RefCell::new(Vec::new()) };
}

/// Looks `key` up in a table kept least recently used first. A hit moves its entry to the back, so
/// the front is always the entry a later insert evicts.
fn lru_get<K: PartialEq, V: Copy>(entries: &mut Vec<(K, V)>, key: &K) -> Option<V> {
    let index = entries
        .iter()
        .rposition(|(candidate, _)| candidate == key)?;
    let value = entries[index].1;
    if index + 1 != entries.len() {
        let entry = entries.remove(index);
        entries.push(entry);
    }
    Some(value)
}

/// Stores `key` as the most recently used entry, dropping the least recently used one when the table
/// is full. Callers insert only after a miss, so `key` is never already present.
fn lru_insert<K, V>(entries: &mut Vec<(K, V)>, cap: usize, key: K, value: V) {
    if entries.len() >= cap {
        entries.remove(0);
    }
    entries.push((key, value));
}

fn ink_for_key(key: InkKey) -> Option<Palette> {
    if let Some(hit) = INK_CACHE.with(|cache| lru_get(&mut cache.borrow_mut(), &key)) {
        return hit;
    }
    let resolved = ink_for_uncached(key);
    // Only the coldest solve is dropped: the ink solve is the expensive part of every frame's
    // projection, so clearing the memo would re-solve every key.
    INK_CACHE.with(|cache| {
        lru_insert(&mut cache.borrow_mut(), INK_CACHE_CAP, key, resolved);
    });
    resolved
}

fn ink_for_uncached(key: InkKey) -> Option<Palette> {
    let backdrop = Rgb(key.backdrop_rgb?);
    let tint = Rgb(if key.light {
        LIGHT_SURFACE.0
    } else {
        key.tint_rgb
    });
    let alpha = permille_to_alpha(u16::from(key.glass_opacity_percent) * 10);
    // Only the palette is cached; the two scrim binary searches `glass_ink` also runs would be
    // discarded here.
    Some(ink_palette_on(effective_backdrop(tint, alpha, backdrop)))
}

/// `(opacity_percent, blur_percent)` that a window's surfaces request from `surfaceOpacity` and
/// `surfaceBlurPercent`, before the `reduceTransparency` gate of [`window_backdrop_material`].
/// Missing or non-percent values take the packaged defaults: opacity 75, blur 80.
#[must_use]
pub fn surface_opacity_blur(snapshot: &SettingsSnapshot) -> (u8, u8) {
    let blur = match snapshot.values.get("surfaceBlurPercent") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => 80,
    };
    let opacity = match snapshot.values.get("surfaceOpacity") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => flamewm_api::settings_groups::DEFAULT_SURFACE_OPACITY,
    };
    (opacity, blur)
}

/// Window backdrop `(opacity_percent, blur_percent)` for an app whose surfaces follow
/// `surfaceOpacity` / `surfaceBlurPercent`. Flat (`reduceTransparency` on) is opaque with no blur, so
/// the wallpaper capture is never requested for it. The default is translucent (`reduceTransparency` off).
#[must_use]
pub fn window_backdrop_material(
    snapshot: &SettingsSnapshot,
    opacity_percent: u8,
    blur_percent: u8,
) -> (u8, u8) {
    // One flag, already the exact rule `appearance_from_settings` folds in; skip the full
    // appearance parse (tint, blur, taskbar, backdrop) for it.
    if reduce_transparency_from_settings(snapshot) {
        (100, 0)
    } else {
        (opacity_percent, blur_percent)
    }
}

/// Derived `wallpaperMeanRgb` as a packed rgb value.
fn wallpaper_mean_rgb(snapshot: &SettingsSnapshot) -> Option<u32> {
    match snapshot.values.get("wallpaperMeanRgb") {
        Some(SettingValue::Integer(rgb)) if (0..=0x00ff_ffff).contains(rgb) => Some(*rgb as u32),
        _ => None,
    }
}

/// Renderer capabilities that affect the resolved material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererCaps {
    /// False when the active path cannot sample the backdrop; blur is then dropped, alpha kept.
    pub backdrop_blur: bool,
}

/// Final material for one surface. `alpha_permille` keeps the 4.5% clear-glass token exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedMaterial {
    pub tint_rgb: u32,
    pub alpha_permille: u16,
    /// Backdrop blur in device px at `output_scale_percent`.
    pub blur_px: u16,
}

impl ResolvedMaterial {
    #[must_use]
    pub const fn is_opaque(self) -> bool {
        self.alpha_permille >= 1000
    }
}

/// Dark-theme solid chrome and the opaque fallback color.
pub const STANDARD_RGB: u32 = 0x0020_2020;
const CONTRAST_GLASS_RGB: u32 = 0x0018_253e;
const CONTRAST_GLASS_ALPHA_PERMILLE: u16 = 280;
const CONTRAST_GLASS_BLUR_PX: u16 = 26;
const CLEAR_ALPHA_PERMILLE: u16 = 45;
const CLEAR_BLUR_PX: u16 = 13;
const WINDOW_CHROME_RGB: u32 = 0x001c_1c1c;
const WINDOW_CHROME_ALPHA_PERMILLE: u16 = 600;
const WINDOW_CHROME_BLUR_PX: u16 = 17;
const NEUTRAL_RGB: u32 = 0x00ff_ffff;
/// Minimum Dock/Taskbar blur, and the glass blur offset it follows.
pub const TASKBAR_BLUR_MIN_PX: u16 = 16;
pub const TASKBAR_BLUR_OFFSET_PX: u16 = 6;

/// Blur radius in device px: logical px times `output_scale_percent / 100`, rounded.
#[must_use]
pub fn scale_px(logical: u16, output_scale_percent: u16) -> u16 {
    let scaled = u32::from(logical) * u32::from(output_scale_percent);
    u16::try_from((scaled + 50) / 100).unwrap_or(u16::MAX)
}

/// Opaque standard chrome for the resolved appearance (`Palette::LIGHT.panel` in light mode).
const fn standard_rgb(appearance: Appearance) -> u32 {
    if appearance.light {
        LIGHT_PANEL.0
    } else {
        STANDARD_RGB
    }
}

/// Cap for the appearance-keyed material cache. A live desktop holds a handful of distinct glass
/// appearances, so a full cache evicts its oldest entry rather than growing.
const REGULAR_CACHE_CAP: usize = 16;

/// Same rationale as `REGULAR_CACHE_CAP`: a live desktop has a handful of distinct ink appearances.
const INK_CACHE_CAP: usize = 16;

/// Regular glass material from the glass opacity and blur settings.
///
/// The legibility solve is the expensive part of [`resolve`]: WCAG luminance uses `powf` and the
/// scrim floor runs two binary searches. Every consumer rebuilds the same [`Appearance`] per frame,
/// so one cache hit replaces the whole solve. The result is pure in `Appearance`, so no entry can
/// go stale when settings change: the changed value hashes to a different key. The map is
/// thread-local, so paint threads never serialise on one cache lock.
fn regular(appearance: Appearance) -> (u32, u16, u16) {
    if let Some(hit) = REGULAR_CACHE.with(|cache| lru_get(&mut cache.borrow_mut(), &appearance)) {
        return hit;
    }
    let resolved = regular_uncached(appearance);
    // Evict only the least recently used material so the others stay warm; a reset made the next
    // frame re-run the scrim binary searches for every appearance.
    REGULAR_CACHE.with(|cache| {
        lru_insert(
            &mut cache.borrow_mut(),
            REGULAR_CACHE_CAP,
            appearance,
            resolved,
        );
    });
    resolved
}

fn regular_uncached(appearance: Appearance) -> (u32, u16, u16) {
    let tint = glass_tint_rgb(appearance);
    let alpha = (u16::from(appearance.glass_opacity_percent) * 10).min(1000);
    let blur = u16::from(appearance.glass_blur_px);
    // Legibility is judged on the surface actually drawn: the user tint at the user alpha over the
    // backdrop. The ink palette is chosen on that same surface, so only a failing surface takes the
    // scrim, and the scrim floor is solved over the raw backdrop it replaces the tint on.
    let Some(palette) = ink_for(appearance) else {
        return (tint, alpha, blur);
    };
    let backdrop = Rgb(appearance.backdrop_rgb.unwrap_or_default());
    let drawn = effective_backdrop(Rgb(tint), permille_to_alpha(alpha), backdrop);
    let legible = contrast_ratio(palette.text, drawn) >= BODY_MIN_CONTRAST
        && contrast_ratio(palette.muted, drawn) >= BODY_MIN_CONTRAST;
    if legible {
        return (tint, alpha, blur);
    }
    // The scrim never drops below the user opacity, so the setting still applies above the floor.
    match scrim_for(appearance) {
        Some((rgb, floor)) => (rgb, floor.max(alpha), blur),
        None => (tint, alpha, blur),
    }
}

/// Regular glass tint: the resolved `surfaceColor` (neutral black by default), or
/// `Palette::LIGHT.surface` in light mode.
const fn glass_tint_rgb(appearance: Appearance) -> u32 {
    if appearance.light {
        LIGHT_SURFACE.0
    } else {
        appearance.tint_rgb
    }
}

/// Taskbar blur: `max(16, glass_blur + 6)` logical px.
#[must_use]
pub fn taskbar_blur_px(glass_blur_px: u8) -> u16 {
    (u16::from(glass_blur_px) + TASKBAR_BLUR_OFFSET_PX).max(TASKBAR_BLUR_MIN_PX)
}

/// Pure role resolver. Precedence: reduce transparency, then Dock, then the role default.
/// `ContrastZone` is always glassified; it is not a setting. Blur is scaled by output scale and dropped without backdrop support.
#[must_use]
pub fn resolve(
    role: MaterialRole,
    appearance: Appearance,
    output_scale_percent: u16,
    caps: RendererCaps,
) -> ResolvedMaterial {
    let (tint_rgb, alpha_permille, logical_blur) = if appearance.reduce_transparency {
        let opaque = match role {
            MaterialRole::Dock if appearance.taskbar_mode == TaskbarMode::CustomTint => {
                appearance.taskbar_custom_tint
            }
            _ => standard_rgb(appearance),
        };
        return ResolvedMaterial {
            tint_rgb: opaque,
            alpha_permille: 1000,
            blur_px: 0,
        };
    } else {
        match role {
            MaterialRole::StandardContent => (standard_rgb(appearance), 1000, 0),
            MaterialRole::ContrastZone => (
                CONTRAST_GLASS_RGB,
                CONTRAST_GLASS_ALPHA_PERMILLE,
                CONTRAST_GLASS_BLUR_PX,
            ),
            MaterialRole::GlassRegular => {
                let (rgb, alpha, blur) = regular(appearance);
                (rgb, alpha, blur)
            }
            MaterialRole::GlassClear | MaterialRole::MenuBar => {
                (NEUTRAL_RGB, CLEAR_ALPHA_PERMILLE, CLEAR_BLUR_PX)
            }
            MaterialRole::WindowChrome => (
                if appearance.light {
                    LIGHT_PANEL.0
                } else {
                    WINDOW_CHROME_RGB
                },
                WINDOW_CHROME_ALPHA_PERMILLE,
                WINDOW_CHROME_BLUR_PX,
            ),
            MaterialRole::Dock => match appearance.taskbar_mode {
                TaskbarMode::Inherit => {
                    let (rgb, alpha, blur) = regular(appearance);
                    (rgb, alpha, blur)
                }
                TaskbarMode::BlurOnly => (
                    NEUTRAL_RGB,
                    (u16::from(appearance.taskbar_opacity_percent) * 10).min(1000),
                    taskbar_blur_px(appearance.glass_blur_px),
                ),
                TaskbarMode::CustomTint => (
                    appearance.taskbar_custom_tint,
                    (u16::from(appearance.taskbar_opacity_percent) * 10).min(1000),
                    taskbar_blur_px(appearance.glass_blur_px),
                ),
            },
        }
    };
    let blur_px = if caps.backdrop_blur {
        // At the default 100% output scale `scale_px` is the identity (the rounding term never
        // carries), so skip the multiply/divide.
        if output_scale_percent == 100 {
            logical_blur
        } else {
            scale_px(logical_blur, output_scale_percent)
        }
    } else {
        0
    };
    ResolvedMaterial {
        tint_rgb,
        alpha_permille,
        blur_px,
    }
}

mod settings;

pub use settings::*;
pub(crate) use settings::{
    non_inherit_dock_material_from_settings, reduce_transparency_from_settings,
    regular_blur_percent_from_settings,
};

#[cfg(test)]
mod tests;
