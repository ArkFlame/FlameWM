//! Resolver input mapped from persisted glass settings.
//!
//! Sibling of `glass.rs`; the facade re-exports this module so public paths stay unchanged.
use super::*;
use std::collections::BTreeMap;

/// Cached appearances per thread, most recently used last. The key is the full persisted values
/// map, never `revision`: a derived snapshot copies the values but carries a fresh revision. Keying
/// on content also keeps an unrelated setting change from serving a stale appearance.
const APPEARANCE_CACHE_CAP: usize = 8;

thread_local! {
    static APPEARANCE_CACHE: RefCell<Vec<(BTreeMap<String, SettingValue>, Appearance)>> =
        const { RefCell::new(Vec::new()) };
}

/// Resolver input from the persisted glass settings. The glass keys are the only authority. Legacy
/// `surfaceOpacity` / `surfaceBlurPercent` seed the glass values only when the glass key is absent.
///
/// Repeated projections over the same snapshot content reuse one appearance; the nine key lookups
/// and hex parse below run only when that content changes.
#[must_use]
pub fn appearance_from_settings(snapshot: &SettingsSnapshot) -> Appearance {
    let hit = APPEARANCE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        // The hottest entry is the last one (hits are moved there), so search from the
        // back: a repeated projection then compares against one map, not up to eight.
        let index = cache
            .iter()
            .rposition(|(values, _)| values == &snapshot.values)?;
        let appearance = cache[index].1;
        if index + 1 != cache.len() {
            let entry = cache.remove(index);
            cache.push(entry);
        }
        Some(appearance)
    });
    if let Some(appearance) = hit {
        return appearance;
    }
    let appearance = appearance_uncached(snapshot);
    APPEARANCE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= APPEARANCE_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((snapshot.values.clone(), appearance));
    });
    appearance
}

fn appearance_uncached(snapshot: &SettingsSnapshot) -> Appearance {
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

/// `glassBlurPx` in logical px, clamped to 54. Ownership follows the glass switch, the same rule
/// as `glass_opacity_from_settings`. With `glassCustom` on, the glass key is live and
/// `surfaceBlurPercent` only fills in when it is absent. Otherwise the Surfaces blur slider's
/// `surfaceBlurPercent` is live: it writes that key alone, so a `glassBlurPx` mirror left by a
/// preset must not shadow it.
pub(crate) fn glass_blur_px_from_settings(snapshot: &SettingsSnapshot) -> u8 {
    let glass = percent_u8_key(snapshot, "glassBlurPx").map(|px| px.min(54));
    let surface = match snapshot.values.get("surfaceBlurPercent") {
        Some(SettingValue::Percent(value)) => Some(surface_blur_px(*value)),
        _ => None,
    };
    let custom = matches!(
        snapshot.values.get("glassCustom"),
        Some(SettingValue::Boolean(true))
    );
    let px = if custom {
        glass.or(surface)
    } else {
        surface.or(glass)
    };
    px.unwrap_or(Appearance::default().glass_blur_px).min(54)
}

/// `surfaceBlurPercent` in logical px: `percent / 100 * 40`, rounded to nearest. The presets in
/// `glass.rs` round the same way, so a preset's mirrored `glassBlurPx` equals its percent.
fn surface_blur_px(percent: u8) -> u8 {
    ((u32::from(percent.min(100)) * 40 + 50) / 100) as u8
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
            (u16::from(taskbar_opacity_from_settings(snapshot)) * 10).min(1000),
            scale_px(taskbar_blur_px(glass_blur_px_from_settings(snapshot)), 100),
        ),
        (_, false) => (
            NEUTRAL_RGB,
            (u16::from(taskbar_opacity_from_settings(snapshot)) * 10).min(1000),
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

#[cfg(test)]
mod appearance_cache_tests {
    use super::*;

    fn snapshot(revision: u64, pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(revision);
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    fn cache_len() -> usize {
        APPEARANCE_CACHE.with(|cache| cache.borrow().len())
    }

    fn cached_opacities() -> Vec<u8> {
        APPEARANCE_CACHE.with(|cache| {
            cache
                .borrow()
                .iter()
                .map(|(values, _)| match values.get("surfaceOpacity") {
                    Some(SettingValue::Percent(value)) => *value,
                    _ => u8::MAX,
                })
                .collect()
        })
    }

    #[test]
    fn equal_content_hits_cache_and_changed_content_invalidates_it() {
        APPEARANCE_CACHE.with(|cache| cache.borrow_mut().clear());
        let pairs: &[(&str, SettingValue)] = &[("surfaceOpacity", SettingValue::Percent(40))];
        let first = appearance_from_settings(&snapshot(1, pairs));
        assert_eq!(cache_len(), 1);

        let derived = appearance_from_settings(&snapshot(2, pairs));
        assert_eq!(derived, first);
        assert_eq!(cache_len(), 1, "a new revision with equal content is a hit");

        let changed = appearance_from_settings(&snapshot(
            3,
            &[("surfaceOpacity", SettingValue::Percent(80))],
        ));
        assert_ne!(changed, first);
        assert_eq!(changed.glass_opacity_percent, 80);
        assert_eq!(cache_len(), 2, "changed content must add a new entry");
    }

    #[test]
    fn cache_stays_bounded() {
        APPEARANCE_CACHE.with(|cache| cache.borrow_mut().clear());
        for opacity in 0..20_u8 {
            let appearance = appearance_from_settings(&snapshot(
                u64::from(opacity),
                &[("surfaceOpacity", SettingValue::Percent(opacity))],
            ));
            assert_eq!(appearance.glass_opacity_percent, opacity);
        }
        assert!(cache_len() > 0 && cache_len() <= APPEARANCE_CACHE_CAP);
    }

    #[test]
    fn eviction_removes_the_least_recently_used_content() {
        APPEARANCE_CACHE.with(|cache| cache.borrow_mut().clear());
        for opacity in 0..8_u8 {
            let appearance = appearance_from_settings(&snapshot(
                1,
                &[("surfaceOpacity", SettingValue::Percent(opacity))],
            ));
            assert_eq!(appearance.glass_opacity_percent, opacity);
        }
        assert_eq!(cached_opacities(), (0..8).collect::<Vec<_>>());

        // Touch key 0 so key 1 becomes the least recently used entry.
        let touched = appearance_from_settings(&snapshot(
            1,
            &[("surfaceOpacity", SettingValue::Percent(0))],
        ));
        assert_eq!(touched.glass_opacity_percent, 0);
        assert_eq!(cached_opacities().last(), Some(&0));

        let evicting = appearance_from_settings(&snapshot(
            1,
            &[("surfaceOpacity", SettingValue::Percent(8))],
        ));
        assert_eq!(evicting.glass_opacity_percent, 8);
        let keys = cached_opacities();
        assert!(keys.contains(&0), "touched key 0 must survive");
        assert!(
            !keys.contains(&1),
            "least recently used key 1 must be evicted"
        );
        assert_eq!(cache_len(), APPEARANCE_CACHE_CAP);
    }

    #[test]
    fn cached_appearance_matches_direct_resolution_in_every_glass_mode() {
        APPEARANCE_CACHE.with(|cache| cache.borrow_mut().clear());
        let cases: &[&[(&str, SettingValue)]] = &[
            &[],
            &[
                ("appearance", SettingValue::Text("light".into())),
                ("wallpaperMeanRgb", SettingValue::Integer(0x00a0_b1c2)),
            ],
            &[("reduceTransparency", SettingValue::Boolean(true))],
            &[
                ("highContrast", SettingValue::Boolean(true)),
                ("appearance", SettingValue::Text("light".into())),
            ],
            &[
                ("surfaceCustom", SettingValue::Boolean(true)),
                ("surfaceColor", SettingValue::Text("#336699".into())),
            ],
            &[
                ("glassCustom", SettingValue::Boolean(true)),
                ("glassOpacityPercent", SettingValue::Percent(30)),
                ("surfaceOpacity", SettingValue::Percent(80)),
            ],
            &[("glassBlurPx", SettingValue::Percent(12))],
            &[
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("custom-tint".into()),
                ),
                ("taskbarCustomTint", SettingValue::Text("#ff8800".into())),
                ("taskbarOpacityPercent", SettingValue::Percent(75)),
            ],
            &[
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("blur-only".into()),
                ),
                ("surfaceBlurPercent", SettingValue::Percent(50)),
            ],
        ];
        for pairs in cases {
            let snapshot = snapshot(1, pairs);
            let direct = appearance_uncached(&snapshot);
            // First call fills the cache; the second must take the hit path.
            assert_eq!(appearance_from_settings(&snapshot), direct);
            assert_eq!(appearance_from_settings(&snapshot), direct);
        }
    }
}

#[cfg(test)]
mod blur_owner_tests {
    use super::*;

    fn blur(pairs: &[(&str, SettingValue)]) -> u8 {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        glass_blur_px_from_settings(&snapshot)
    }

    /// The Dark preset writes `glassBlurPx` 28 beside `surfaceBlurPercent` 70. The Surfaces slider
    /// then moves only `surfaceBlurPercent`, and the regular glass must follow it.
    #[test]
    fn surfaces_slider_is_live_over_a_preset_glass_mirror() {
        assert_eq!(
            blur(&[
                ("glassBlurPx", SettingValue::Percent(28)),
                ("surfaceBlurPercent", SettingValue::Percent(35)),
            ]),
            14
        );
    }

    #[test]
    fn custom_glass_group_owns_its_blur_key() {
        assert_eq!(
            blur(&[
                ("glassCustom", SettingValue::Boolean(true)),
                ("glassBlurPx", SettingValue::Percent(12)),
                ("surfaceBlurPercent", SettingValue::Percent(70)),
            ]),
            12
        );
    }

    #[test]
    fn missing_keys_fall_back_in_order() {
        assert_eq!(blur(&[("glassBlurPx", SettingValue::Percent(12))]), 12);
        assert_eq!(
            blur(&[("surfaceBlurPercent", SettingValue::Percent(50))]),
            20
        );
        assert_eq!(
            blur(&[
                ("glassCustom", SettingValue::Boolean(true)),
                ("surfaceBlurPercent", SettingValue::Percent(50)),
            ]),
            20
        );
        assert_eq!(blur(&[]), Appearance::default().glass_blur_px);
    }

    #[test]
    fn glass_px_is_clamped_to_54() {
        assert_eq!(blur(&[("glassBlurPx", SettingValue::Percent(90))]), 54);
    }

    #[test]
    fn surface_percent_rounds_to_nearest_px_like_the_presets() {
        assert_eq!(surface_blur_px(4), 2);
        assert_eq!(surface_blur_px(3), 1);
        assert_eq!(surface_blur_px(70), 28);
        assert_eq!(surface_blur_px(33), 13);
        assert_eq!(surface_blur_px(100), 40);
        assert_eq!(surface_blur_px(250), 40);
    }
}
