//! Exact colors from `examples/flamewm-v8/flamewm.css`, line 1 and component rules.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlphaColor {
    pub color: Rgb,
    pub alpha: u8,
}

pub const ACCENT: Rgb = Rgb(0x00ef_4048);
pub const DESKTOP: Rgb = Rgb(0x0000_0000);
pub const PANEL: Rgb = Rgb(0x001c_1c1c);
pub const SURFACE: Rgb = Rgb(0x0020_2020);
pub const SIDEBAR: Rgb = Rgb(0x001c_1c1c);
pub const TEXT: Rgb = Rgb(0x00f1_f2f3);
pub const MUTED: Rgb = Rgb(0x00ae_b4bb);
pub const STICKY_BACKGROUND: Rgb = Rgb(0x00ff_e56b);
pub const STICKY_TEXT: Rgb = Rgb(0x0017_1717);

pub const ACCENT_SOFT: AlphaColor = AlphaColor {
    color: ACCENT,
    alpha: 0x38,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub accent: Rgb,
    pub desktop: Rgb,
    pub panel: Rgb,
    pub surface: Rgb,
    pub sidebar: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub sticky_background: Rgb,
    pub sticky_text: Rgb,
}

impl Palette {
    pub const RWR_0_0_9: Self = Self {
        accent: ACCENT,
        desktop: DESKTOP,
        panel: PANEL,
        surface: SURFACE,
        sidebar: SIDEBAR,
        text: TEXT,
        muted: MUTED,
        sticky_background: STICKY_BACKGROUND,
        sticky_text: STICKY_TEXT,
    };
}

impl Palette {
    /// `highContrast` Dark: pure black surfaces and white text (WCAG 1.4.6, 7:1 AAA). Muted ink
    /// stays above 7:1 on the same surfaces.
    pub const HIGH_CONTRAST: Self = Self {
        accent: ACCENT,
        desktop: DESKTOP,
        panel: Rgb(0x0000_0000),
        surface: Rgb(0x0000_0000),
        sidebar: Rgb(0x0000_0000),
        text: Rgb(0x00ff_ffff),
        muted: Rgb(0x00e6_e6e6),
        sticky_background: STICKY_BACKGROUND,
        sticky_text: STICKY_TEXT,
    };
    /// `highContrast` Light: pure white surfaces and black text (WCAG 1.4.6, 7:1 AAA).
    pub const LIGHT_HIGH_CONTRAST: Self = Self {
        accent: ACCENT,
        desktop: DESKTOP,
        panel: Rgb(0x00ff_ffff),
        surface: Rgb(0x00ff_ffff),
        sidebar: Rgb(0x00ff_ffff),
        text: Rgb(0x0000_0000),
        muted: Rgb(0x0010_1010),
        sticky_background: STICKY_BACKGROUND,
        sticky_text: STICKY_TEXT,
    };
    /// Palette for `highContrast` on the given appearance.
    #[must_use]
    pub const fn high_contrast(light: bool) -> Self {
        if light {
            Self::LIGHT_HIGH_CONTRAST
        } else {
            Self::HIGH_CONTRAST
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::RWR_0_0_9
    }
}

/// Shell appearance mode that selects a palette. `Dark` is the shipped default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

/// Light-mode counterparts of the dark text and surface tokens. Each text token is checked
/// against the surfaces it sits on by the `contrast` tests below.
pub const LIGHT_SURFACE: Rgb = Rgb(0x00f4_f5f7);
pub const LIGHT_PANEL: Rgb = Rgb(0x00e4_e6e8);
pub const LIGHT_TEXT: Rgb = Rgb(0x0018_1b1e);
pub const LIGHT_MUTED: Rgb = Rgb(0x0043_4a52);

impl Palette {
    pub const LIGHT: Self = Self {
        accent: ACCENT,
        desktop: DESKTOP,
        panel: LIGHT_PANEL,
        surface: LIGHT_SURFACE,
        sidebar: LIGHT_PANEL,
        text: LIGHT_TEXT,
        muted: LIGHT_MUTED,
        sticky_background: STICKY_BACKGROUND,
        sticky_text: STICKY_TEXT,
    };

    /// Palette for a shell appearance. `Dark` returns the unchanged shipped palette.
    #[must_use]
    pub const fn for_appearance(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Dark => Self::RWR_0_0_9,
            Appearance::Light => Self::LIGHT,
        }
    }
}

/// Translucent overlay tokens that invert per appearance. White overlays are the Dark values and
/// vanish on light glass, so Light uses black overlays of the same role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlays {
    pub rim: AlphaColor,
    pub hover: AlphaColor,
    pub pressed: AlphaColor,
}

impl Overlays {
    pub const DARK: Self = Self {
        rim: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0x7f,
        },
        hover: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0x40,
        },
        pressed: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0x26,
        },
    };
    pub const LIGHT: Self = Self {
        rim: AlphaColor {
            color: Rgb(0),
            alpha: 0x33,
        },
        hover: AlphaColor {
            color: Rgb(0),
            alpha: 0x26,
        },
        pressed: AlphaColor {
            color: Rgb(0),
            alpha: 0x40,
        },
    };

    /// `highContrast` Dark: opaque white rim (WCAG 1.4.11, 3:1 against the panel) and stronger
    /// hover and pressed fills.
    pub const HIGH_CONTRAST: Self = Self {
        rim: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0xff,
        },
        hover: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0x59,
        },
        pressed: AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0x80,
        },
    };
    /// `highContrast` Light: opaque black rim and stronger hover and pressed fills.
    pub const LIGHT_HIGH_CONTRAST: Self = Self {
        rim: AlphaColor {
            color: Rgb(0),
            alpha: 0xff,
        },
        hover: AlphaColor {
            color: Rgb(0),
            alpha: 0x40,
        },
        pressed: AlphaColor {
            color: Rgb(0),
            alpha: 0x66,
        },
    };

    #[must_use]
    pub const fn for_appearance(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Dark => Self::DARK,
            Appearance::Light => Self::LIGHT,
        }
    }

    /// Overlays for `highContrast` on the given appearance.
    #[must_use]
    pub const fn high_contrast(light: bool) -> Self {
        if light {
            Self::LIGHT_HIGH_CONTRAST
        } else {
            Self::HIGH_CONTRAST
        }
    }
}

/// Source-over composite of a translucent colour onto an opaque base.
#[must_use]
pub fn composite(over: AlphaColor, base: Rgb) -> Rgb {
    let a = u32::from(over.alpha);
    let mix = |shift: u32| {
        let f = (over.color.0 >> shift) & 0xff;
        let b = (base.0 >> shift) & 0xff;
        ((f * a + b * (255 - a) + 127) / 255) << shift
    };
    Rgb(mix(16) | mix(8) | mix(0))
}

/// Minimum contrast of a hover fill against the surface it sits on (non-text state fill).
pub const HOVER_MIN_CONTRAST: f64 = 1.25;
/// Minimum contrast between the hover and pressed fills, so pressed reads as a distinct state.
pub const PRESSED_VS_HOVER_MIN_CONTRAST: f64 = 1.15;

/// Checks the hover and pressed overlays of `appearance` over the panel surface. Every surface
/// contract test calls this one owner, so the thresholds cannot drift between sheets.
pub fn check_overlay_contrast(appearance: Appearance) -> Result<(), String> {
    let base = Palette::for_appearance(appearance).panel;
    let overlays = Overlays::for_appearance(appearance);
    let hover = composite(overlays.hover, base);
    let pressed = composite(overlays.pressed, base);
    let hover_ratio = contrast_ratio(hover, base);
    if hover_ratio < HOVER_MIN_CONTRAST {
        return Err(format!(
            "{appearance:?} hover {hover_ratio:.2} < {HOVER_MIN_CONTRAST}"
        ));
    }
    let pressed_ratio = contrast_ratio(hover, pressed);
    if pressed_ratio < PRESSED_VS_HOVER_MIN_CONTRAST {
        return Err(format!(
            "{appearance:?} pressed/hover {pressed_ratio:.2} < {PRESSED_VS_HOVER_MIN_CONTRAST}"
        ));
    }
    Ok(())
}

/// WCAG 2.x relative luminance of an opaque colour.
///
/// Contrast solves run on every titlebar, accent label, glass material and fixed shell tone, and
/// each solve spends three `powf` calls here. The sRGB transfer curve only depends on one byte, so
/// the 256 linear values are computed once and indexed instead. Composition shift: every WCAG
/// luminance stops transcendental work and becomes three table loads.
#[must_use]
pub fn relative_luminance(color: Rgb) -> f64 {
    let lut = srgb_to_linear();
    let channel = |shift: u32| lut[((color.0 >> shift) & 0xff) as usize];
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// sRGB byte -> WCAG linear-light channel, exactly the per-channel formula the solve used inline.
fn srgb_to_linear() -> &'static [f64; 256] {
    static LUT: OnceLock<[f64; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0_f64; 256];
        for (value, slot) in table.iter_mut().enumerate() {
            let c = value as f64 / 255.0;
            *slot = if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

/// WCAG 2.x contrast ratio between two opaque colours, in `1.0..=21.0`.
#[must_use]
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    contrast_from_luminance(relative_luminance(a), b)
}

/// The same ratio when the caller has already solved `a`'s luminance: contrast solves that try
/// many bases against one fixed ink (scrim binary searches, ink polarity) recompute it otherwise.
fn contrast_from_luminance(la: f64, b: Rgb) -> f64 {
    let lb = relative_luminance(b);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Label ink for text drawn on an accent fill: white or the Light text ink, whichever has the higher
/// WCAG contrast against `accent`. Dark text wins on light accents such as the picker blue `#3DAEE9`; white wins on the red default.
///
/// The WCAG solve runs `powf` per contrast. Accent-fill labels repaint every frame from a handful of
/// distinct accents, so a small cache keyed by the accent removes the solve from the per-frame path.
#[must_use]
pub fn on_accent(accent: Rgb) -> Rgb {
    thread_local! {
        /// One-entry cache in front of the shared map: one accent repeats for every
        /// widget of a surface, and this hit takes no mutex.
        static LAST_ON_ACCENT: std::cell::Cell<Option<(Rgb, Rgb)>> =
            const { std::cell::Cell::new(None) };
    }
    if let Some((cached, ink)) = LAST_ON_ACCENT.with(std::cell::Cell::get)
        && cached == accent
    {
        return ink;
    }
    let resolved = on_accent_cached(accent);
    LAST_ON_ACCENT.with(|last| last.set(Some((accent, resolved))));
    resolved
}

fn on_accent_cached(accent: Rgb) -> Rgb {
    let cache = on_accent_cache();
    {
        let cache = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hit) = cache.get(&accent) {
            return *hit;
        }
    }
    let resolved = on_accent_uncached(accent);
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Evict one entry, not all: clearing the memo re-solves every accent still on
    // screen on the next frame, so a full cache used to cost a burst of `powf`.
    if cache.len() >= INK_CACHE_CAP
        && let Some(oldest) = cache.keys().next().copied()
    {
        cache.remove(&oldest);
    }
    cache.insert(accent, resolved);
    resolved
}

fn on_accent_cache() -> &'static Mutex<HashMap<Rgb, Rgb>> {
    static CACHE: OnceLock<Mutex<HashMap<Rgb, Rgb>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn on_accent_uncached(accent: Rgb) -> Rgb {
    const WHITE: Rgb = Rgb(0x00ff_ffff);
    let accent_luminance = relative_luminance(accent);
    if contrast_from_luminance(accent_luminance, WHITE)
        >= contrast_from_luminance(accent_luminance, LIGHT_TEXT)
    {
        WHITE
    } else {
        LIGHT_TEXT
    }
}

/// Text palette for ink drawn on a neutral `surface`: Dark or Light, whichever has the higher WCAG
/// contrast. Dark glass keeps the shipped Dark palette; light glass gets the Light text and panel.
///
/// Chrome and decorations ask this per frame for the same titlebar material, so the solved palette
/// is cached by surface RGB rather than re-running both contrast ratios for every window.
#[must_use]
pub fn ink_palette_on(surface: Rgb) -> Palette {
    thread_local! {
        /// One-entry cache in front of the shared map, like [`on_accent`]: every window of
        /// one material asks for the same surface, and this hit takes no mutex.
        static LAST_INK: std::cell::Cell<Option<(Rgb, Palette)>> =
            const { std::cell::Cell::new(None) };
    }
    if let Some((cached, ink)) = LAST_INK.with(std::cell::Cell::get)
        && cached == surface
    {
        return ink;
    }
    let cache = ink_palette_cache();
    {
        let cache = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hit) = cache.get(&surface) {
            LAST_INK.with(|last| last.set(Some((surface, *hit))));
            return *hit;
        }
    }
    let resolved = ink_palette_on_uncached(surface);
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // One out, one in: a cleared cache re-runs both contrast ratios for every
    // titlebar material on the next frame.
    if cache.len() >= INK_CACHE_CAP
        && let Some(oldest) = cache.keys().next().copied()
    {
        cache.remove(&oldest);
    }
    cache.insert(surface, resolved);
    LAST_INK.with(|last| last.set(Some((surface, resolved))));
    resolved
}

fn ink_palette_cache() -> &'static Mutex<HashMap<Rgb, Palette>> {
    static CACHE: OnceLock<Mutex<HashMap<Rgb, Palette>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ink_palette_on_uncached(surface: Rgb) -> Palette {
    let surface_luminance = relative_luminance(surface);
    if contrast_from_luminance(surface_luminance, Palette::RWR_0_0_9.text)
        >= contrast_from_luminance(surface_luminance, Palette::LIGHT.text)
    {
        Palette::RWR_0_0_9
    } else {
        Palette::LIGHT
    }
}

/// Cap for the accent-ink and surface-ink caches. A live desktop holds a handful of distinct accents
/// and titlebar materials, so a full cache is reset rather than grown.
const INK_CACHE_CAP: usize = 16;

/// WCAG AA contrast for body text.
pub const BODY_MIN_CONTRAST: f64 = 4.5;

/// Mean colour of backdrop samples (for example a 16x16 wallpaper downsample), averaged per
/// sRGB channel. Empty input returns black. Computed once per backdrop change, never per frame.
#[must_use]
pub fn mean_backdrop(samples: &[Rgb]) -> Rgb {
    if samples.is_empty() {
        return Rgb(0);
    }
    let (mut sum_r, mut sum_g, mut sum_b) = (0_u64, 0_u64, 0_u64);
    for sample in samples {
        sum_r += u64::from((sample.0 >> 16) & 0xff);
        sum_g += u64::from((sample.0 >> 8) & 0xff);
        sum_b += u64::from(sample.0 & 0xff);
    }
    let count = samples.len() as u64;
    let channel = |sum: u64| ((sum + count / 2) / count) as u32;
    Rgb((channel(sum_r) << 16) | (channel(sum_g) << 8) | channel(sum_b))
}

/// Colour a glass surface shows: `tint` at `alpha` (0..=255) over the backdrop sample.
#[must_use]
pub fn effective_backdrop(tint: Rgb, alpha: u8, backdrop: Rgb) -> Rgb {
    composite(AlphaColor { color: tint, alpha }, backdrop)
}

/// Least scrim alpha (0..=255) that lets `ink` reach `target` over `base`. The scrim is black when
/// `ink` is lighter than `base` and white otherwise, so it always pushes the base away from the ink.
/// Contrast only grows with scrim alpha, so a binary search finds the floor. `Some(0)` when `ink`
/// already meets `target`; `None` when even a full scrim cannot.
#[must_use]
pub fn scrim_alpha_floor(ink: Rgb, base: Rgb, target: f64) -> Option<u8> {
    // Solve the ink luminance once: the scrim choice and the search both use it.
    let ink_luminance = relative_luminance(ink);
    let scrim = if ink_luminance > relative_luminance(base) {
        Rgb(0)
    } else {
        Rgb(0x00ff_ffff)
    };
    scrim_floor(ink_luminance, base, scrim, target)
}

/// [`scrim_alpha_floor`] with the scrim colour fixed by the caller, so several inks share one scrim.
#[must_use]
pub fn scrim_alpha_floor_with(ink: Rgb, base: Rgb, scrim: Rgb, target: f64) -> Option<u8> {
    scrim_floor(relative_luminance(ink), base, scrim, target)
}

/// Binary search shared by both floor entry points, with the ink luminance already solved.
fn scrim_floor(ink_luminance: f64, base: Rgb, scrim: Rgb, target: f64) -> Option<u8> {
    // `ink` is fixed across the whole search, so solve its luminance once instead of once per
    // probe (the binary search runs about eight composites, and two floors run per glass surface).
    let meets = |alpha: u8| {
        contrast_from_luminance(
            ink_luminance,
            composite(
                AlphaColor {
                    color: scrim,
                    alpha,
                },
                base,
            ),
        ) >= target
    };
    if !meets(u8::MAX) {
        return None;
    }
    let (mut lo, mut hi) = (0_u8, u8::MAX);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if meets(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some(lo)
}

/// Ink for one glass surface: the text palette chosen against the effective backdrop, and the scrim
/// floor each ink colour needs to reach `target` over that backdrop. The caller raises the surface
/// tint to `max(user_alpha, scrim)`, so the opacity setting still applies above the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlassInk {
    pub palette: Palette,
    /// Scrim floor for the body text colour.
    pub text_scrim: Option<u8>,
    /// Scrim floor for the muted colour, which is the least contrasting token.
    pub muted_scrim: Option<u8>,
}

/// Single owner for legible glass ink: polarity from the effective backdrop, then scrim floors.
#[must_use]
pub fn glass_ink(tint: Rgb, alpha: u8, backdrop: Rgb, target: f64) -> GlassInk {
    let effective = effective_backdrop(tint, alpha, backdrop);
    let palette = ink_palette_on(effective);
    GlassInk {
        palette,
        text_scrim: scrim_alpha_floor(palette.text, effective, target),
        muted_scrim: scrim_alpha_floor(palette.muted, effective, target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `highContrast` (WCAG 1.4.6): text and muted ink reach 7:1 on every surface they sit on.
    #[test]
    fn high_contrast_text_reaches_aaa_on_every_surface() {
        for light in [false, true] {
            let p = Palette::high_contrast(light);
            for surface in [p.panel, p.surface, p.sidebar] {
                assert!(contrast_ratio(p.text, surface) >= 7.0, "text light={light}");
                assert!(
                    contrast_ratio(p.muted, surface) >= 7.0,
                    "muted light={light}"
                );
            }
        }
    }

    /// `highContrast` (WCAG 1.4.11): the rim and the accent focus ring reach 3:1 on the panel.
    #[test]
    fn high_contrast_ui_edges_reach_3_to_1() {
        for light in [false, true] {
            let p = Palette::high_contrast(light);
            let rim = composite(Overlays::high_contrast(light).rim, p.panel);
            assert!(contrast_ratio(rim, p.panel) >= 3.0, "rim light={light}");
            assert!(
                contrast_ratio(p.accent, p.panel) >= 3.0,
                "accent light={light}"
            );
        }
    }

    /// High-contrast overlays keep hover and pressed distinct from each other and from the panel.
    #[test]
    fn high_contrast_overlay_states_stay_distinct() {
        for light in [false, true] {
            let p = Palette::high_contrast(light);
            let o = Overlays::high_contrast(light);
            let hover = composite(o.hover, p.panel);
            let pressed = composite(o.pressed, p.panel);
            assert!(
                contrast_ratio(hover, p.panel) >= HOVER_MIN_CONTRAST,
                "hover light={light}"
            );
            assert!(
                contrast_ratio(hover, pressed) >= PRESSED_VS_HOVER_MIN_CONTRAST,
                "pressed light={light}"
            );
        }
    }

    /// WCAG AA for normal text.
    const AA_TEXT: f64 = 4.5;
    /// Shipped Dark titlebar material (`DEFAULT_SURFACE_RGB`).
    const DESKTOP_DARK_SURFACE: Rgb = Rgb(0x0033_3333);

    #[test]
    fn ink_follows_the_surface_it_sits_on() {
        assert_eq!(ink_palette_on(DESKTOP_DARK_SURFACE), Palette::RWR_0_0_9);
        assert_eq!(ink_palette_on(LIGHT_SURFACE), Palette::LIGHT);
        assert_eq!(ink_palette_on(LIGHT_PANEL), Palette::LIGHT);
    }

    #[test]
    fn default_palette_is_the_shipped_dark_palette() {
        assert_eq!(Palette::default(), Palette::RWR_0_0_9);
        assert_eq!(
            Palette::for_appearance(Appearance::Dark),
            Palette::RWR_0_0_9
        );
        assert_eq!(Palette::RWR_0_0_9.text, Rgb(0x00f1_f2f3));
        assert_eq!(Palette::RWR_0_0_9.surface, Rgb(0x0020_2020));
    }

    #[test]
    fn contrast_reference_values() {
        assert!((contrast_ratio(Rgb(0x00ff_ffff), Rgb(0)) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(Rgb(0x0077_7777), Rgb(0x0077_7777)) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn dark_text_tokens_meet_aa_on_every_surface() {
        let p = Palette::RWR_0_0_9;
        for bg in [p.surface, p.panel, p.sidebar] {
            assert!(contrast_ratio(p.text, bg) >= AA_TEXT, "text on {bg:?}");
            assert!(contrast_ratio(p.muted, bg) >= AA_TEXT, "muted on {bg:?}");
        }
    }

    #[test]
    fn light_text_tokens_meet_aa_on_every_surface() {
        let p = Palette::for_appearance(Appearance::Light);
        for bg in [p.surface, p.panel, p.sidebar] {
            assert!(contrast_ratio(p.text, bg) >= AA_TEXT, "text on {bg:?}");
            assert!(contrast_ratio(p.muted, bg) >= AA_TEXT, "muted on {bg:?}");
        }
    }

    #[test]
    fn light_palette_inverts_text_against_surface() {
        let p = Palette::for_appearance(Appearance::Light);
        assert!(relative_luminance(p.surface) > relative_luminance(p.text));
        assert!(relative_luminance(p.panel) > relative_luminance(p.muted));
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[test]
    fn hover_and_pressed_overlays_meet_contrast_on_each_appearance() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            assert_eq!(check_overlay_contrast(appearance), Ok(()));
        }
    }

    #[test]
    fn light_overlays_are_dark_so_they_show_on_light_glass() {
        assert_eq!(Overlays::LIGHT.hover.color, Rgb(0));
        assert_eq!(Overlays::LIGHT.pressed.color, Rgb(0));
    }

    #[test]
    fn dark_overlays_are_the_shipped_white_alphas() {
        assert_eq!(Overlays::DARK.hover.alpha, 0x40);
        assert_eq!(Overlays::DARK.pressed.alpha, 0x26);
        assert_eq!(Overlays::DARK.rim.alpha, 0x7f);
    }

    #[test]
    fn composite_at_full_and_zero_alpha() {
        let white = AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0xff,
        };
        assert_eq!(composite(white, Rgb(0)), Rgb(0x00ff_ffff));
        let clear = AlphaColor {
            color: Rgb(0x00ff_ffff),
            alpha: 0,
        };
        assert_eq!(composite(clear, Rgb(0x0012_3456)), Rgb(0x0012_3456));
    }

    #[test]
    fn on_accent_picks_the_higher_contrast_ink() {
        // Shipped default accent (Material red 700): white is 4.98:1, dark ink is 3.5:1, so white wins.
        let default_accent = Rgb(0x00d3_2f2f);
        assert_eq!(on_accent(default_accent), Rgb(0x00ff_ffff));
        assert!(contrast_ratio(on_accent(default_accent), default_accent) >= 4.5);
        // The previous blue default (white 2.5:1) takes dark ink; the rule still picks it per accent.
        assert_eq!(on_accent(Rgb(0x003d_aee9)), LIGHT_TEXT);
        assert_eq!(on_accent(Rgb(0)), Rgb(0x00ff_ffff));
        assert_eq!(on_accent(Rgb(0x00ff_ffff)), LIGHT_TEXT);
        for accent in [Rgb(0x00ef_4048), Rgb(0x0021_7bc0), Rgb(0x0090_ee40)] {
            let ink = on_accent(accent);
            let other = if ink == LIGHT_TEXT {
                Rgb(0x00ff_ffff)
            } else {
                LIGHT_TEXT
            };
            assert!(contrast_ratio(ink, accent) >= contrast_ratio(other, accent));
        }
    }
}

#[cfg(test)]
mod glass_ink_tests {
    use super::*;

    /// `glass::LIGHT`: white tint at 5%, alpha 13/255.
    const LIGHT_TINT: Rgb = Rgb(0x00ff_ffff);
    const LIGHT_ALPHA: u8 = 13;
    /// `glass::DARK`: `#eaf4ff` tint at 12%, alpha 31/255.
    const DARK_TINT: Rgb = Rgb(0x00ea_f4ff);
    const DARK_ALPHA: u8 = 31;
    /// Measured Task Manager Light backdrop samples under the rows.
    const TM_LOW: Rgb = Rgb(0x005b_6182);
    const TM_HIGH: Rgb = Rgb(0x0071_6c87);
    /// Measured bright pink wallpaper under Settings Dark sidebar labels.
    const PINK: Rgb = Rgb(0x00ff_b6c1);
    /// Bright Light wallpaper stand-in for Finder tiles. Not a captured sample.
    const BRIGHT: Rgb = Rgb(0x00f0_f0f0);

    /// Contrast of `ink` over `base` after `floor` of the scrim `ink` was given.
    fn contrast_with_floor(ink: Rgb, base: Rgb, floor: u8) -> f64 {
        let scrim = if relative_luminance(ink) > relative_luminance(base) {
            Rgb(0)
        } else {
            Rgb(0x00ff_ffff)
        };
        contrast_ratio(
            ink,
            composite(
                AlphaColor {
                    color: scrim,
                    alpha: floor,
                },
                base,
            ),
        )
    }

    #[test]
    fn mean_backdrop_averages_per_channel_and_handles_empty() {
        assert_eq!(mean_backdrop(&[]), Rgb(0));
        assert_eq!(
            mean_backdrop(&[Rgb(0x0000_0000), Rgb(0x00ff_ffff)]),
            Rgb(0x0080_8080)
        );
        assert_eq!(mean_backdrop(&[Rgb(0x0012_3456)]), Rgb(0x0012_3456));
    }

    #[test]
    fn effective_backdrop_is_the_backdrop_at_zero_and_the_tint_at_full_alpha() {
        assert_eq!(effective_backdrop(LIGHT_TINT, 0, TM_LOW), TM_LOW);
        assert_eq!(effective_backdrop(LIGHT_TINT, 255, TM_LOW), LIGHT_TINT);
    }

    #[test]
    fn task_manager_light_muted_was_1_5_to_1_8_before_the_owner() {
        // Before: the Light palette was chosen from the material alone, so muted was #434a52.
        let before_low = contrast_ratio(LIGHT_MUTED, TM_LOW);
        let before_high = contrast_ratio(LIGHT_MUTED, TM_HIGH);
        assert!((before_low - 1.49).abs() < 0.02, "{before_low}");
        assert!((before_high - 1.79).abs() < 0.02, "{before_high}");
    }

    #[test]
    fn task_manager_light_glass_gets_dark_ink_and_a_scrim_floor() {
        for backdrop in [TM_LOW, TM_HIGH] {
            let ink = glass_ink(LIGHT_TINT, LIGHT_ALPHA, backdrop, BODY_MIN_CONTRAST);
            let effective = effective_backdrop(LIGHT_TINT, LIGHT_ALPHA, backdrop);
            assert_eq!(ink.palette, Palette::RWR_0_0_9, "{backdrop:?}");
            for (token, floor) in [
                (ink.palette.text, ink.text_scrim),
                (ink.palette.muted, ink.muted_scrim),
            ] {
                let floor = floor.expect("a scrim reaches 4.5:1 on this backdrop");
                assert!(contrast_with_floor(token, effective, floor) >= BODY_MIN_CONTRAST);
                if floor > 0 {
                    assert!(contrast_with_floor(token, effective, floor - 1) < BODY_MIN_CONTRAST);
                }
            }
        }
        // The upper sample needs scrim for body text: Dark ink alone is 4.04:1 there.
        let high = glass_ink(LIGHT_TINT, LIGHT_ALPHA, TM_HIGH, BODY_MIN_CONTRAST);
        assert!(high.text_scrim.is_some_and(|floor| floor > 0));
    }

    #[test]
    fn settings_dark_sidebar_on_pink_flips_to_dark_ink() {
        // Before: Dark ink #f1f2f3 was 1.41:1 on the pink glass.
        let effective = effective_backdrop(DARK_TINT, DARK_ALPHA, PINK);
        assert!(contrast_ratio(Palette::RWR_0_0_9.text, effective) < 2.0);
        let ink = glass_ink(DARK_TINT, DARK_ALPHA, PINK, BODY_MIN_CONTRAST);
        assert_eq!(ink.palette, Palette::LIGHT);
        assert_eq!(ink.text_scrim, Some(0));
    }

    #[test]
    fn finder_bright_backdrop_takes_dark_ink() {
        let ink = glass_ink(LIGHT_TINT, LIGHT_ALPHA, BRIGHT, BODY_MIN_CONTRAST);
        assert_eq!(ink.palette, Palette::LIGHT);
    }

    #[test]
    fn scrim_floor_is_zero_when_ink_already_reaches_target() {
        assert_eq!(
            scrim_alpha_floor(LIGHT_TEXT, Rgb(0x00ff_ffff), BODY_MIN_CONTRAST),
            Some(0)
        );
    }

    #[test]
    fn scrim_floor_is_none_when_no_scrim_can_reach_target() {
        // Mid grey ink over mid grey base: even a full white or black scrim stays below 21:1.
        assert_eq!(
            scrim_alpha_floor(Rgb(0x0077_7777), Rgb(0x0077_7777), 21.0),
            None
        );
    }

    #[test]
    fn scrim_floor_is_the_least_alpha_that_reaches_target() {
        let floor = scrim_alpha_floor(Rgb(0x00ae_b4bb), TM_LOW, BODY_MIN_CONTRAST).unwrap();
        assert!(floor > 0);
        assert!(contrast_with_floor(Rgb(0x00ae_b4bb), TM_LOW, floor) >= BODY_MIN_CONTRAST);
        assert!(contrast_with_floor(Rgb(0x00ae_b4bb), TM_LOW, floor - 1) < BODY_MIN_CONTRAST);
    }
}
