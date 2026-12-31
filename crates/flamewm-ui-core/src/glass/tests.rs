//! Test-only coverage for the glass resolver and appearance/ink rules.
//!
//! Sibling of `glass.rs`; kept as a child module so private items stay reachable.

use super::*;

/// Translucent glass material: the Liquid Glass opt-in (`reduceTransparency` off). Test-only.
#[cfg(test)]
fn glass_on() -> Appearance {
    Appearance {
        reduce_transparency: false,
        ..Appearance::default()
    }
}

#[cfg(test)]
mod resolver_tests {

    use super::*;

    const ALL_ROLES: [MaterialRole; 7] = [
        MaterialRole::StandardContent,
        MaterialRole::ContrastZone,
        MaterialRole::GlassRegular,
        MaterialRole::GlassClear,
        MaterialRole::WindowChrome,
        MaterialRole::MenuBar,
        MaterialRole::Dock,
    ];
    const MODES: [TaskbarMode; 3] = [
        TaskbarMode::BlurOnly,
        TaskbarMode::Inherit,
        TaskbarMode::CustomTint,
    ];
    const CAPS: RendererCaps = RendererCaps {
        backdrop_blur: true,
    };

    fn with(reduce: bool, mode: TaskbarMode) -> Appearance {
        Appearance {
            reduce_transparency: reduce,
            taskbar_mode: mode,
            ..glass_on()
        }
    }

    #[test]
    fn defaults_are_translucent_black_at_75_percent() {
        let a = Appearance::default();
        assert!(!a.reduce_transparency, "translucent is the default");
        assert_eq!(a.glass_opacity_percent, 75);
        assert_eq!(a.tint_rgb, 0x0000_0000, "black base, chroma zero");
        assert_eq!(a.glass_blur_px, 28, "blur stays at the existing default");
        assert_eq!(
            Some(DEFAULT_SURFACE_RGB),
            flamewm_api::color::parse_hex_u32(flamewm_api::settings_groups::DEFAULT_SURFACE_COLOR),
            "the glass default must match the settings owner"
        );
        assert_eq!(
            a.glass_opacity_percent,
            flamewm_api::settings_groups::DEFAULT_SURFACE_OPACITY
        );
    }

    #[test]
    fn reduce_transparency_true_stays_opaque_with_default_tint() {
        let flat = Appearance {
            reduce_transparency: true,
            ..Appearance::default()
        };
        let m = resolve(MaterialRole::GlassRegular, flat, 100, CAPS);
        assert_eq!((m.alpha_permille, m.blur_px), (1000, 0));
    }

    #[test]
    fn default_glass_uses_black_tint_and_light_ink_on_dark_backdrop() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(appearance_from_settings(&snapshot).tint_rgb, 0);
        snapshot.values.insert(
            "wallpaperMeanRgb".into(),
            SettingValue::Integer(0x0010_1010),
        );
        let ink = palette_from_settings(&snapshot);
        assert_eq!(
            ink.text,
            Palette::RWR_0_0_9.text,
            "light text on black glass"
        );
    }

    #[test]
    fn surface_color_applies_only_with_surface_custom_on() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceColor".into(), SettingValue::Text("#eaf4ff".into()));
        assert_eq!(
            appearance_from_settings(&snapshot).tint_rgb,
            0,
            "custom off: default"
        );
        snapshot
            .values
            .insert("surfaceCustom".into(), SettingValue::Boolean(true));
        assert_eq!(
            appearance_from_settings(&snapshot).tint_rgb,
            0x00ea_f4ff,
            "custom on: stored colour"
        );
    }

    #[test]
    fn taskbar_defaults_are_unchanged() {
        let a = Appearance::default();
        assert_eq!(a.taskbar_mode, TaskbarMode::Inherit);
        assert_eq!(
            (a.taskbar_opacity_percent, a.taskbar_custom_tint),
            (8, 0x0058_79ee)
        );
    }

    #[test]
    fn missing_or_invalid_taskbar_mode_inherits_surface_glass() {
        let empty = SettingsSnapshot::new(0);
        assert_eq!(
            appearance_from_settings(&empty).taskbar_mode,
            TaskbarMode::Inherit
        );
    }

    #[test]
    fn standard_content_is_solid() {
        let m = resolve(
            MaterialRole::StandardContent,
            with(false, TaskbarMode::BlurOnly),
            100,
            CAPS,
        );
        assert_eq!(
            m,
            ResolvedMaterial {
                tint_rgb: STANDARD_RGB,
                alpha_permille: 1000,
                blur_px: 0
            }
        );
    }

    #[test]
    fn contrast_zone_is_always_glassified() {
        let m = resolve(
            MaterialRole::ContrastZone,
            with(false, TaskbarMode::BlurOnly),
            100,
            CAPS,
        );
        assert_eq!(
            (m.tint_rgb, m.alpha_permille, m.blur_px),
            (CONTRAST_GLASS_RGB, 280, 26)
        );
    }

    #[test]
    fn dock_blur_only_uses_its_own_material() {
        let m = resolve(
            MaterialRole::Dock,
            with(false, TaskbarMode::BlurOnly),
            100,
            CAPS,
        );
        assert_eq!(
            (m.tint_rgb, m.alpha_permille, m.blur_px),
            (NEUTRAL_RGB, 80, 34)
        );
    }

    #[test]
    fn taskbar_modes_are_independent_of_content_glass() {
        let base = Appearance {
            glass_opacity_percent: 30,
            glass_blur_px: 4,
            ..glass_on()
        };
        let regular_ = resolve(MaterialRole::GlassRegular, base, 100, CAPS);
        let inherit = resolve(
            MaterialRole::Dock,
            Appearance {
                taskbar_mode: TaskbarMode::Inherit,
                ..base
            },
            100,
            CAPS,
        );
        assert_eq!(inherit, regular_);
        let blur = resolve(
            MaterialRole::Dock,
            Appearance {
                taskbar_mode: TaskbarMode::BlurOnly,
                ..base
            },
            100,
            CAPS,
        );
        assert_eq!(
            (blur.tint_rgb, blur.alpha_permille, blur.blur_px),
            (NEUTRAL_RGB, 80, 16)
        );
        let custom = resolve(
            MaterialRole::Dock,
            Appearance {
                taskbar_mode: TaskbarMode::CustomTint,
                taskbar_opacity_percent: 50,
                ..base
            },
            100,
            CAPS,
        );
        assert_eq!((custom.tint_rgb, custom.alpha_permille), (0x0058_79ee, 500));
    }

    #[test]
    fn reduce_transparency_wins_over_every_role_and_mode() {
        for role in ALL_ROLES {
            for mode in MODES {
                let m = resolve(role, with(true, mode), 150, CAPS);
                assert!(m.is_opaque(), "{role:?} {mode:?}");
                assert_eq!(m.blur_px, 0, "{role:?} {mode:?}");
            }
        }
    }

    #[test]
    fn reduce_transparency_keeps_custom_tint_only_for_dock() {
        let a = with(true, TaskbarMode::CustomTint);
        assert_eq!(
            resolve(MaterialRole::Dock, a, 100, CAPS).tint_rgb,
            0x0058_79ee
        );
        assert_eq!(
            resolve(MaterialRole::GlassRegular, a, 100, CAPS).tint_rgb,
            STANDARD_RGB
        );
    }

    #[test]
    fn blur_scales_with_output_scale_and_drops_without_caps() {
        let m = resolve(MaterialRole::GlassRegular, glass_on(), 150, CAPS);
        assert_eq!(m.blur_px, 42);
        let no = resolve(
            MaterialRole::GlassRegular,
            glass_on(),
            150,
            RendererCaps {
                backdrop_blur: false,
            },
        );
        assert_eq!((no.blur_px, no.alpha_permille), (0, 750));
    }

    #[test]
    fn taskbar_blur_floor_and_offset() {
        assert_eq!(taskbar_blur_px(0), 16);
        assert_eq!(taskbar_blur_px(10), 16);
        assert_eq!(taskbar_blur_px(28), 34);
        assert_eq!(taskbar_blur_px(54), 60);
    }

    #[test]
    fn every_role_and_mode_resolves_within_bounds() {
        for role in ALL_ROLES {
            for mode in MODES {
                let m = resolve(role, with(false, mode), 100, CAPS);
                assert!(m.alpha_permille <= 1000);
                assert!(m.blur_px <= 60);
            }
        }
    }
}

#[cfg(test)]
mod appearance_golden_tests {
    use super::*;

    fn snapshot_with_appearance(value: Option<&str>) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        if let Some(value) = value {
            snapshot
                .values
                .insert("appearance".into(), SettingValue::Text(value.into()));
        }
        snapshot
    }

    #[test]
    fn neutral_palette_tokens_follow_appearance() {
        assert_eq!(
            palette_from_settings(&snapshot_with_appearance(None)),
            Palette::RWR_0_0_9
        );
        assert_eq!(
            palette_from_settings(&snapshot_with_appearance(Some("light"))),
            Palette::LIGHT
        );
    }

    fn regular_at(appearance: Appearance) -> ResolvedMaterial {
        resolve(
            MaterialRole::GlassRegular,
            appearance,
            100,
            RendererCaps {
                backdrop_blur: true,
            },
        )
    }

    /// Dark default output is bit-identical to the pre-light-mode resolver values.
    #[test]
    fn default_and_dark_materials_are_bit_identical() {
        for snapshot in [
            snapshot_with_appearance(None),
            snapshot_with_appearance(Some("dark")),
            snapshot_with_appearance(Some("system")),
        ] {
            // Translucent default golden: black base at 75%, blur 28px, no tint chroma.
            let appearance = Appearance {
                reduce_transparency: false,
                ..appearance_from_settings(&snapshot)
            };
            assert!(!appearance.light);
            assert_eq!(
                regular_at(appearance),
                ResolvedMaterial {
                    tint_rgb: 0x0000_0000,
                    alpha_permille: 750,
                    blur_px: 28,
                }
            );
            let standard = resolve(
                MaterialRole::StandardContent,
                appearance,
                100,
                RendererCaps {
                    backdrop_blur: true,
                },
            );
            assert_eq!(standard.tint_rgb, 0x0020_2020);
            let chrome = resolve(
                MaterialRole::WindowChrome,
                appearance,
                100,
                RendererCaps {
                    backdrop_blur: true,
                },
            );
            assert_eq!(chrome.tint_rgb, 0x001c_1c1c);
        }
        assert_eq!(
            appearance_from_settings(&snapshot_with_appearance(None)),
            Appearance::default()
        );
    }

    #[test]
    fn light_appearance_uses_palette_light_tokens() {
        let appearance = Appearance {
            reduce_transparency: false,
            ..appearance_from_settings(&snapshot_with_appearance(Some("LIGHT")))
        };
        assert!(appearance.light);
        assert_eq!(regular_at(appearance).tint_rgb, LIGHT_SURFACE.0);
        let standard = resolve(
            MaterialRole::StandardContent,
            appearance,
            100,
            RendererCaps {
                backdrop_blur: true,
            },
        );
        assert_eq!(standard.tint_rgb, LIGHT_PANEL.0);
        let opaque = resolve(
            MaterialRole::GlassRegular,
            Appearance {
                reduce_transparency: true,
                ..appearance
            },
            100,
            RendererCaps {
                backdrop_blur: true,
            },
        );
        assert_eq!(opaque.tint_rgb, LIGHT_PANEL.0);
        assert!(opaque.is_opaque());
    }
}

#[cfg(test)]
mod backdrop_ink_tests {
    use super::*;
    use flamewm_skin::palette::{AlphaColor, composite, contrast_ratio};

    const BODY: f64 = 4.5;
    /// Bright pink wallpaper under Settings Dark sidebar labels (measured 2.0 to 2.2:1 before).
    const BRIGHT_PINK: u32 = 0x00ff_b6c1;
    /// Measured Task Manager Light backdrop sample (upper end).
    const MID_VIOLET: u32 = 0x0071_6c87;
    const CAPS: RendererCaps = RendererCaps {
        backdrop_blur: true,
    };

    fn with_backdrop(light: bool, rgb: u32, opacity: u8) -> Appearance {
        Appearance {
            light,
            backdrop_rgb: Some(rgb),
            glass_opacity_percent: opacity,
            ..glass_on()
        }
    }

    #[test]
    fn no_published_backdrop_keeps_the_material_only_ink() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("appearance".into(), SettingValue::Text("light".into()));
        assert_eq!(palette_from_settings(&snapshot), Palette::LIGHT);
        assert_eq!(appearance_from_settings(&snapshot).backdrop_rgb, None);
    }

    #[test]
    fn published_backdrop_is_read_from_the_derived_key() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(
            "wallpaperMeanRgb".into(),
            SettingValue::Integer(0x00ff_b6c1),
        );
        assert_eq!(
            appearance_from_settings(&snapshot).backdrop_rgb,
            Some(BRIGHT_PINK)
        );
        snapshot
            .values
            .insert("wallpaperMeanRgb".into(), SettingValue::Integer(-1));
        assert_eq!(appearance_from_settings(&snapshot).backdrop_rgb, None);
    }

    #[test]
    fn bright_wallpaper_flips_dark_appearance_to_dark_ink() {
        assert_eq!(
            ink_for(with_backdrop(false, BRIGHT_PINK, 12)),
            Some(Palette::LIGHT)
        );
    }

    #[test]
    fn dark_wallpaper_keeps_shipped_ink_and_needs_no_scrim() {
        let appearance = with_backdrop(false, 0, 12);
        assert_eq!(ink_for(appearance), Some(Palette::RWR_0_0_9));
        assert_eq!(scrim_for(appearance), Some((0, 0)));
        let material = resolve(MaterialRole::GlassRegular, appearance, 100, CAPS);
        assert_eq!(material.alpha_permille, 120);
        assert_eq!(material.tint_rgb, glass_tint_rgb(appearance));
    }

    #[test]
    fn mid_wallpaper_gets_a_scrim_that_reaches_body_contrast() {
        let appearance = with_backdrop(true, MID_VIOLET, 5);
        let material = resolve(MaterialRole::GlassRegular, appearance, 100, CAPS);
        assert!(material.alpha_permille > 50, "{material:?}");
        let palette = ink_for(appearance).expect("backdrop present");
        let surface = composite(
            AlphaColor {
                color: Rgb(material.tint_rgb),
                alpha: permille_to_alpha(material.alpha_permille),
            },
            Rgb(MID_VIOLET),
        );
        assert!(contrast_ratio(palette.text, surface) >= BODY);
        assert!(contrast_ratio(palette.muted, surface) >= BODY);
    }

    #[test]
    fn user_opacity_above_the_floor_is_kept() {
        let appearance = with_backdrop(true, MID_VIOLET, 42);
        let material = resolve(MaterialRole::GlassRegular, appearance, 100, CAPS);
        assert!(material.alpha_permille >= 420, "{material:?}");
    }

    #[test]
    fn drawn_regular_glass_meets_body_contrast_over_appearance_and_backdrop_grid() {
        const LEVELS: [u32; 6] = [0x00, 0x33, 0x66, 0x99, 0xcc, 0xff];
        for light in [false, true] {
            for opacity in [4_u8, 8, 12, 22, 33, 42] {
                for r in LEVELS {
                    for g in LEVELS {
                        for b in LEVELS {
                            let rgb = (r << 16) | (g << 8) | b;
                            let appearance = with_backdrop(light, rgb, opacity);
                            let material =
                                resolve(MaterialRole::GlassRegular, appearance, 100, CAPS);
                            let palette = ink_for(appearance).expect("backdrop present");
                            let surface = composite(
                                AlphaColor {
                                    color: Rgb(material.tint_rgb),
                                    alpha: permille_to_alpha(material.alpha_permille),
                                },
                                Rgb(rgb),
                            );
                            assert!(
                                contrast_ratio(palette.text, surface) >= BODY,
                                "text light={light} opacity={opacity} rgb={rgb:06x} {material:?}"
                            );
                            assert!(
                                contrast_ratio(palette.muted, surface) >= BODY,
                                "muted light={light} opacity={opacity} rgb={rgb:06x} {material:?}"
                            );
                            assert!(
                                material.alpha_permille >= u16::from(opacity) * 10,
                                "user opacity is the floor: {material:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn alpha_conversions_round_so_a_floor_is_not_undershot() {
        assert_eq!(permille_to_alpha(1000), 255);
        assert_eq!(alpha_to_permille(255), 1000);
        assert!(alpha_to_permille(permille_to_alpha(500)) >= 500);
    }
}

#[cfg(test)]
mod translucent_default_gate_tests {
    use super::*;

    #[test]
    fn unset_settings_resolve_every_material_translucent_black_with_blur() {
        let snapshot = SettingsSnapshot::new(1);
        let appearance = appearance_from_settings(&snapshot);
        assert!(!appearance.reduce_transparency);
        for role in [MaterialRole::GlassRegular, MaterialRole::Dock] {
            let material = resolve(
                role,
                appearance,
                100,
                RendererCaps {
                    backdrop_blur: true,
                },
            );
            assert_eq!(material.tint_rgb, 0, "{role:?} black base");
            assert_eq!(material.alpha_permille, 750, "{role:?} 75%");
            assert_eq!(material.blur_px, 28, "{role:?} keeps the existing blur");
        }
    }

    #[test]
    fn reduce_transparency_true_keeps_every_material_opaque_without_blur() {
        let snapshot = {
            let mut s = SettingsSnapshot::new(1);
            s.values
                .insert("reduceTransparency".into(), SettingValue::Boolean(true));
            s
        };
        let appearance = appearance_from_settings(&snapshot);
        for role in [
            MaterialRole::GlassRegular,
            MaterialRole::Dock,
            MaterialRole::WindowChrome,
        ] {
            let material = resolve(
                role,
                appearance,
                100,
                RendererCaps {
                    backdrop_blur: true,
                },
            );
            assert!(material.is_opaque(), "{role:?}");
            assert_eq!(material.blur_px, 0, "{role:?}");
        }
    }

    #[test]
    fn window_backdrop_is_translucent_by_default_and_opaque_only_when_flat() {
        let translucent = SettingsSnapshot::new(1);
        assert_eq!(window_backdrop_material(&translucent, 75, 70), (75, 70));
        let flat = {
            let mut s = SettingsSnapshot::new(1);
            s.values
                .insert("reduceTransparency".into(), SettingValue::Boolean(true));
            s
        };
        assert_eq!(window_backdrop_material(&flat, 75, 70), (100, 0));
    }

    #[test]
    fn explicit_glass_opt_in_keeps_translucent_material() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        let material = resolve(
            MaterialRole::GlassRegular,
            appearance_from_settings(&snapshot),
            100,
            RendererCaps {
                backdrop_blur: true,
            },
        );
        assert!(!material.is_opaque());
        assert_eq!(material.blur_px, 28);
    }
}

#[cfg(test)]
mod surface_opacity_mapping_tests {
    use super::*;
    use crate::surface::surface_fill;

    fn snapshot(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in entries {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    #[test]
    fn surfaces_opacity_wins_over_a_stale_glass_mirror_when_glass_is_not_custom() {
        // The Surfaces slider writes only surfaceOpacity; glassOpacityPercent keeps its old 75.
        let snapshot = snapshot(&[
            ("surfaceCustom", SettingValue::Boolean(true)),
            ("surfaceOpacity", SettingValue::Percent(67)),
            ("surfaceColor", SettingValue::Text("#00ff00".into())),
            ("glassOpacityPercent", SettingValue::Percent(75)),
        ]);
        assert_eq!(
            appearance_from_settings(&snapshot).glass_opacity_percent,
            67
        );
        assert_eq!(surface_fill(&snapshot).alpha, 171);
    }

    #[test]
    fn custom_glass_group_keeps_its_own_opacity() {
        let snapshot = snapshot(&[
            ("glassCustom", SettingValue::Boolean(true)),
            ("surfaceOpacity", SettingValue::Percent(67)),
            ("glassOpacityPercent", SettingValue::Percent(75)),
        ]);
        assert_eq!(
            appearance_from_settings(&snapshot).glass_opacity_percent,
            75
        );
    }

    #[test]
    fn popup_and_dock_material_composite_identically_over_green() {
        let snapshot = snapshot(&[
            ("surfaceCustom", SettingValue::Boolean(true)),
            ("surfaceOpacity", SettingValue::Percent(67)),
            ("glassOpacityPercent", SettingValue::Percent(75)),
        ]);
        let popup = surface_fill(&snapshot);
        let dock = crate::surface::dock_fill(&snapshot);
        let composite = |fill: crate::surface::SurfaceFill| {
            let alpha = u32::from(fill.alpha);
            let channel = |foreground: u8, background: u8| {
                (u32::from(foreground) * alpha + u32::from(background) * (255 - alpha) + 127) / 255
            };
            [
                channel(((fill.rgb >> 16) & 0xff) as u8, 0),
                channel(((fill.rgb >> 8) & 0xff) as u8, 255),
                channel((fill.rgb & 0xff) as u8, 0),
            ]
        };
        assert_eq!(popup, dock);
        assert_eq!(composite(popup), composite(dock));
        let [r, g, b] = composite(popup);
        assert!(
            g > r && g > b,
            "green stays the dominant channel through the tint"
        );
    }
}

#[cfg(test)]
mod high_contrast_flat_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    use super::{appearance_from_settings, window_backdrop_material};

    /// highContrast turns the translucent material flat, the same as reduceTransparency.
    #[test]
    fn high_contrast_resolves_to_flat_material() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("highContrast".into(), SettingValue::Boolean(true));
        assert!(appearance_from_settings(&snapshot).reduce_transparency);
        assert_eq!(window_backdrop_material(&snapshot, 67, 40), (100, 0));
    }

    #[test]
    fn default_material_keeps_surface_opacity_and_blur() {
        let snapshot = SettingsSnapshot::new(1);
        assert!(!appearance_from_settings(&snapshot).reduce_transparency);
        assert_eq!(window_backdrop_material(&snapshot, 67, 40), (67, 40));
    }
}

#[cfg(test)]
mod fast_path_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    use super::{
        MaterialRole, RendererCaps, ResolvedMaterial, appearance_from_settings,
        blur_percent_from_px, non_inherit_dock_material_from_settings,
        regular_blur_percent_from_settings, resolve,
    };

    const CAPS: RendererCaps = RendererCaps {
        backdrop_blur: true,
    };

    fn snapshot(pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    /// The blur fast path must equal the full regular-glass resolution for every input shape.
    #[test]
    fn regular_blur_fast_path_matches_resolution() {
        let cases: [Vec<(&str, SettingValue)>; 5] = [
            Vec::new(),
            vec![("glassBlurPx", SettingValue::Percent(40))],
            vec![("surfaceBlurPercent", SettingValue::Percent(70))],
            vec![("reduceTransparency", SettingValue::Boolean(true))],
            vec![("highContrast", SettingValue::Boolean(true))],
        ];
        for pairs in cases {
            let snapshot = snapshot(&pairs);
            let resolved = resolve(
                MaterialRole::GlassRegular,
                appearance_from_settings(&snapshot),
                100,
                CAPS,
            );
            assert_eq!(
                regular_blur_percent_from_settings(&snapshot),
                blur_percent_from_px(resolved.blur_px),
                "{pairs:?}"
            );
        }
    }

    /// The non-inherit Dock fast path must reproduce `resolve(MaterialRole::Dock, ...)` exactly.
    #[test]
    fn non_inherit_dock_fast_path_matches_resolution() {
        let cases: [Vec<(&str, SettingValue)>; 5] = [
            vec![(
                "taskbarMaterialMode",
                SettingValue::Text("blur-only".into()),
            )],
            vec![
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("blur-only".into()),
                ),
                ("taskbarOpacityPercent", SettingValue::Percent(40)),
                ("glassBlurPx", SettingValue::Percent(33)),
            ],
            vec![
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("custom-tint".into()),
                ),
                ("taskbarCustomTint", SettingValue::Text("#112233".into())),
            ],
            vec![
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("blur-only".into()),
                ),
                ("reduceTransparency", SettingValue::Boolean(true)),
            ],
            vec![
                (
                    "taskbarMaterialMode",
                    SettingValue::Text("custom-tint".into()),
                ),
                ("highContrast", SettingValue::Boolean(true)),
            ],
        ];
        for pairs in cases {
            let snapshot = snapshot(&pairs);
            let expected = resolve(
                MaterialRole::Dock,
                appearance_from_settings(&snapshot),
                100,
                CAPS,
            );
            let actual: ResolvedMaterial =
                non_inherit_dock_material_from_settings(&snapshot).expect("non-inherit mode");
            assert_eq!(actual, expected, "{pairs:?}");
        }
    }

    #[test]
    fn inherit_mode_needs_the_full_solve() {
        assert!(non_inherit_dock_material_from_settings(&SettingsSnapshot::new(1)).is_none());
    }

    #[test]
    fn lru_evicts_the_least_recently_used_entry_not_an_arbitrary_one() {
        use crate::glass::{lru_get, lru_insert};
        let mut table: Vec<(u8, u8)> = Vec::new();
        for key in 0..4 {
            lru_insert(&mut table, 4, key, key * 10);
        }
        // Touch 0 so 1 becomes the coldest entry.
        assert_eq!(lru_get(&mut table, &0), Some(0));
        lru_insert(&mut table, 4, 4, 40);
        assert_eq!(
            lru_get(&mut table, &1),
            None,
            "coldest key 1 must be evicted"
        );
        assert_eq!(
            lru_get(&mut table, &0),
            Some(0),
            "touched key 0 must survive"
        );
        assert_eq!(table.len(), 4);
    }
}
