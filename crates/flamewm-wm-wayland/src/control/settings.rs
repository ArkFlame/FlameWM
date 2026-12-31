//! Settings readers: per-output shell scales, chrome, edge snap, and media volume cap.

use super::*;

/// Settings read at startup through the quarantining platform loader.
///
/// `None` when no settings file exists (an unset profile, as before) and in greeter mode, which reads
/// no user settings. A corrupt file is moved aside and defaults are returned; the loader prints its
/// single notice. Read once per process, so every startup reader shares one result and the notice
/// cannot repeat.
pub(crate) fn startup_settings() -> Option<flamewm_platform::settings::ProductSettings> {
    if crate::greeter::is_active() {
        return None;
    }
    #[allow(clippy::items_after_statements)]
    static STARTUP: std::sync::OnceLock<Option<flamewm_platform::settings::ProductSettings>> =
        std::sync::OnceLock::new();
    STARTUP
        .get_or_init(|| {
            let path = settings_path();
            // Checked before the load: a corrupt file is moved aside by the load itself.
            if !path.is_file() {
                return None;
            }
            let epoch_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            Some(flamewm_platform::settings::load_settings(&path, epoch_secs).settings)
        })
        .clone()
}

/// `showContentWhileDragging`: true moves the live window during a drag; false (the default, as on
/// X11) keeps the window in place and draws an outline of where it would land.
pub(super) fn show_content_while_dragging(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> bool {
    use flamewm_api::settings::SettingValue;
    matches!(
        snapshot.values.get("showContentWhileDragging"),
        Some(SettingValue::Boolean(true))
    )
}

/// `focusFollowsMouse`: pointer entry focuses the window under the pointer. Off by default, as on
/// X11 `live_settings`; only an explicit `true` turns it on. It is a `windows` group member, so it
/// reads as off while `windowsCustom` is off, the same as the startup read through `effective()`.
pub(super) fn focus_follows_mouse(snapshot: &flamewm_api::settings::SettingsSnapshot) -> bool {
    use flamewm_api::settings::SettingValue;
    matches!(
        flamewm_api::settings_groups::effective_value(snapshot, "focusFollowsMouse"),
        Some(SettingValue::Boolean(true))
    )
}

/// `snapPreviewEnabled`: the snap-zone ring while a move targets a zone. On by default, as on X11
/// `live_settings`; only an explicit `false` hides it.
pub(super) fn snap_preview_enabled(snapshot: &flamewm_api::settings::SettingsSnapshot) -> bool {
    use flamewm_api::settings::SettingValue;
    match snapshot.values.get("snapPreviewEnabled") {
        Some(SettingValue::Boolean(value)) => *value,
        _ => true,
    }
}

/// `switcherAllWorkspaces`: Alt+Tab lists the windows of every workspace. Off by default, so only
/// an explicit `true` widens the list, as on X11 `live_settings`.
pub(super) fn switcher_all_workspaces(snapshot: &flamewm_api::settings::SettingsSnapshot) -> bool {
    use flamewm_api::settings::SettingValue;
    matches!(
        snapshot.values.get("switcherAllWorkspaces"),
        Some(SettingValue::Boolean(true))
    )
}

/// `zoomLevel`: the magnifier factor, clamped to 1.0..=8.0; a missing or non-numeric value is 1.0.
pub(super) fn zoom_level(snapshot: &flamewm_api::settings::SettingsSnapshot) -> f64 {
    use flamewm_api::settings::{SettingValue, ZOOM_LEVEL_MIN, parse_zoom_level};
    match snapshot.values.get("zoomLevel") {
        Some(SettingValue::Text(value)) => parse_zoom_level(value).unwrap_or(ZOOM_LEVEL_MIN),
        _ => ZOOM_LEVEL_MIN,
    }
}

/// `zoomFollowMode`: how the magnified view tracks the pointer; a missing or unknown value is proportional.
pub(super) fn zoom_follow_mode(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> crate::zoom::FollowMode {
    use flamewm_api::settings::SettingValue;
    match snapshot.values.get("zoomFollowMode") {
        Some(SettingValue::Text(value)) => {
            crate::zoom::FollowMode::from_setting(value).unwrap_or_default()
        }
        _ => crate::zoom::FollowMode::default(),
    }
}

/// `colourFilter`: the text value names a filter; a missing or non-text value keeps `None`.
pub(super) fn colour_filter(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> crate::colour_filter::ColourFilter {
    use flamewm_api::settings::SettingValue;
    match snapshot.values.get("colourFilter") {
        Some(SettingValue::Text(value)) => crate::colour_filter::ColourFilter::from_setting(value),
        _ => crate::colour_filter::ColourFilter::None,
    }
}

/// `fontFamily`: the titlebar font the user picked. A missing, non-text or blank value is `None`, which
/// keeps the built-in candidate order, the same as the X11 `ui_font_family` default path.
pub(super) fn font_family(snapshot: &flamewm_api::settings::SettingsSnapshot) -> Option<String> {
    use flamewm_api::settings::SettingValue;
    match snapshot.values.get("fontFamily") {
        Some(SettingValue::Text(value)) => Some(value.trim().to_owned()).filter(|v| !v.is_empty()),
        _ => None,
    }
}

/// The Fonts page title settings. A missing or ill-typed value keeps the product default. The numbers are
/// clamped the way the platform loader clamps them, so a hand-edited file cannot size the title out of range.
pub(super) fn title_style(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> crate::font::TitleStyle {
    use flamewm_api::settings::{setting_bool, setting_integer};
    let defaults = crate::font::TitleStyle::DEFAULT;
    crate::font::TitleStyle {
        size_offset: setting_integer(snapshot, "fontSizeOffset", i64::from(defaults.size_offset))
            .clamp(-2, 4) as i8,
        bold: setting_bool(snapshot, "fontBold", defaults.bold),
        shadow: setting_bool(snapshot, "textShadow", defaults.shadow),
        scale_percent: setting_integer(
            snapshot,
            "textScalePercent",
            i64::from(defaults.scale_percent),
        )
        .clamp(100, 200) as u16,
    }
}

#[cfg(test)]
mod title_style_tests {
    use crate::font::TitleStyle;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    fn read(values: Vec<(&str, SettingValue)>) -> TitleStyle {
        let values = values
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        super::title_style(&SettingsSnapshot {
            revision: 1,
            values,
        })
    }

    #[test]
    fn absent_values_keep_the_product_defaults() {
        assert_eq!(read(Vec::new()), TitleStyle::DEFAULT);
    }

    #[test]
    fn stored_values_are_read_as_typed() {
        assert_eq!(
            read(vec![
                ("fontSizeOffset", SettingValue::Integer(2)),
                ("fontBold", SettingValue::Boolean(true)),
                ("textShadow", SettingValue::Boolean(false)),
                ("textScalePercent", SettingValue::Integer(125)),
            ]),
            TitleStyle {
                size_offset: 2,
                bold: true,
                shadow: false,
                scale_percent: 125,
            }
        );
    }

    #[test]
    fn numbers_are_clamped_like_the_platform_loader() {
        let high = read(vec![
            ("fontSizeOffset", SettingValue::Integer(9)),
            ("textScalePercent", SettingValue::Integer(400)),
        ]);
        assert_eq!((high.size_offset, high.scale_percent), (4, 200));
        let low = read(vec![
            ("fontSizeOffset", SettingValue::Integer(-9)),
            ("textScalePercent", SettingValue::Integer(50)),
        ]);
        assert_eq!((low.size_offset, low.scale_percent), (-2, 100));
    }

    #[test]
    fn ill_typed_values_keep_the_defaults() {
        let style = read(vec![
            ("fontBold", SettingValue::Text("yes".into())),
            ("textShadow", SettingValue::Integer(1)),
            ("fontSizeOffset", SettingValue::Boolean(true)),
        ]);
        assert_eq!(style, TitleStyle::DEFAULT);
    }
}

#[cfg(test)]
mod font_family_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn read(value: Option<SettingValue>) -> Option<String> {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert("fontFamily".to_owned(), value);
        }
        super::font_family(&SettingsSnapshot {
            revision: 1,
            values,
        })
    }

    #[test]
    fn text_value_is_the_chosen_family() {
        assert_eq!(
            read(Some(SettingValue::Text("  Noto Sans ".into()))),
            Some("Noto Sans".to_owned())
        );
    }

    #[test]
    fn missing_blank_or_ill_typed_value_keeps_the_default_order() {
        assert_eq!(read(None), None);
        assert_eq!(read(Some(SettingValue::Text("   ".into()))), None);
        assert_eq!(read(Some(SettingValue::Boolean(true))), None);
    }
}

#[cfg(test)]
mod zoom_follow_tests {
    use crate::zoom::FollowMode;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn follow(value: Option<&str>) -> FollowMode {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert(
                "zoomFollowMode".to_owned(),
                SettingValue::Text(value.to_owned()),
            );
        }
        super::zoom_follow_mode(&SettingsSnapshot {
            revision: 1,
            values,
        })
    }

    #[test]
    fn follow_mode_reads_the_text_value_and_defaults_to_proportional() {
        assert_eq!(follow(None), FollowMode::Proportional);
        assert_eq!(follow(Some("push")), FollowMode::Push);
        assert_eq!(follow(Some("centred")), FollowMode::Centred);
        assert_eq!(follow(Some("bogus")), FollowMode::Proportional);
    }
}

#[cfg(test)]
mod colour_filter_tests {
    use crate::colour_filter::ColourFilter;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn snapshot(value: Option<SettingValue>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert("colourFilter".to_owned(), value);
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    #[test]
    fn missing_or_ill_typed_value_is_no_filter() {
        assert_eq!(super::colour_filter(&snapshot(None)), ColourFilter::None);
        assert_eq!(
            super::colour_filter(&snapshot(Some(SettingValue::Boolean(true)))),
            ColourFilter::None
        );
    }

    #[test]
    fn text_value_selects_the_named_filter() {
        assert_eq!(
            super::colour_filter(&snapshot(Some(SettingValue::Text("deuteranopia".into())))),
            ColourFilter::Deuteranopia
        );
        assert_eq!(
            super::colour_filter(&snapshot(Some(SettingValue::Text("bogus".into())))),
            ColourFilter::None
        );
    }
}

#[cfg(test)]
mod snap_preview_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn snapshot(value: Option<SettingValue>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert("snapPreviewEnabled".to_owned(), value);
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    #[test]
    fn preview_is_on_by_default_and_only_false_hides_it() {
        assert!(super::snap_preview_enabled(&snapshot(None)));
        assert!(super::snap_preview_enabled(&snapshot(Some(
            SettingValue::Boolean(true)
        ))));
        assert!(!super::snap_preview_enabled(&snapshot(Some(
            SettingValue::Boolean(false)
        ))));
    }
}

#[cfg(test)]
mod switcher_all_workspaces_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn snapshot(value: Option<SettingValue>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert("switcherAllWorkspaces".to_owned(), value);
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    // OBSERVABLE: the switcher is limited to the current workspace unless the setting is an explicit
    // true; a missing or ill-typed value keeps the default (off).
    #[test]
    fn switcher_lists_all_workspaces_only_on_an_explicit_true() {
        assert!(!super::switcher_all_workspaces(&snapshot(None)));
        assert!(!super::switcher_all_workspaces(&snapshot(Some(
            SettingValue::Boolean(false)
        ))));
        assert!(!super::switcher_all_workspaces(&snapshot(Some(
            SettingValue::Text("true".to_owned())
        ))));
        assert!(super::switcher_all_workspaces(&snapshot(Some(
            SettingValue::Boolean(true)
        ))));
    }
}

#[cfg(test)]
mod content_drag_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    fn snapshot(value: Option<SettingValue>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert("showContentWhileDragging".to_owned(), value);
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    #[test]
    fn outline_is_the_default_and_content_needs_true() {
        assert!(!super::show_content_while_dragging(&snapshot(None)));
        assert!(!super::show_content_while_dragging(&snapshot(Some(
            SettingValue::Boolean(false)
        ))));
        assert!(!super::show_content_while_dragging(&snapshot(Some(
            SettingValue::Text("true".into())
        ))));
        assert!(super::show_content_while_dragging(&snapshot(Some(
            SettingValue::Boolean(true)
        ))));
    }
}

#[cfg(test)]
mod focus_follows_mouse_tests {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use std::collections::BTreeMap;

    /// A snapshot with the `windows` switch set to `group_on` and `focusFollowsMouse` as given.
    fn snapshot(group_on: bool, value: Option<SettingValue>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        values.insert("windowsCustom".to_owned(), SettingValue::Boolean(group_on));
        if let Some(value) = value {
            values.insert("focusFollowsMouse".to_owned(), value);
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    #[test]
    fn off_by_default_and_only_true_turns_it_on() {
        assert!(!super::focus_follows_mouse(&snapshot(true, None)));
        assert!(!super::focus_follows_mouse(&snapshot(
            true,
            Some(SettingValue::Boolean(false))
        )));
        assert!(!super::focus_follows_mouse(&snapshot(
            true,
            Some(SettingValue::Text("true".into()))
        )));
        assert!(super::focus_follows_mouse(&snapshot(
            true,
            Some(SettingValue::Boolean(true))
        )));
    }

    #[test]
    fn a_stored_true_counts_only_while_the_windows_switch_is_on() {
        // Startup resolves group members through `ProductSettings::effective`; live must agree.
        assert!(!super::focus_follows_mouse(&snapshot(
            false,
            Some(SettingValue::Boolean(true))
        )));
    }

    #[test]
    fn a_later_snapshot_flips_the_live_value() {
        // The mirror re-reads this on every settings generation: off then on must flip, not stick.
        let off = super::focus_follows_mouse(&snapshot(true, Some(SettingValue::Boolean(false))));
        let on = super::focus_follows_mouse(&snapshot(true, Some(SettingValue::Boolean(true))));
        let off_again =
            super::focus_follows_mouse(&snapshot(true, Some(SettingValue::Boolean(false))));
        assert!(!off && on && !off_again);
    }
}

/// Live media-key volume cap: the shared `audioRaiseMaximum` toggle, off unless explicitly set.
pub(super) fn volume_cap(snapshot: &flamewm_api::settings::SettingsSnapshot) -> u8 {
    use flamewm_api::settings::SettingValue;
    let raise = matches!(
        snapshot
            .values
            .get(flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY),
        Some(SettingValue::Boolean(true))
    );
    flamewm_platform::system::volume_cap_percent(raise)
}

/// The per-output shell scales saved in the `FlameWM` settings file.
///
/// A file that fails validation yields no scales at all (see `shell_scales_from`), so a corrupt or
/// hand-edited value cannot present a scale the rest of the product would reject.
pub(super) fn saved_shell_scales() -> BTreeMap<String, u16> {
    // Greeter mode applies no user output scales, so every output keeps the default.
    if crate::greeter::is_active() {
        return BTreeMap::new();
    }
    shell_scales_at(&settings_path())
}

/// The saved scale of the nested output in percent (100 when none is saved), read at startup.
pub(crate) fn nested_output_scale_percent() -> u16 {
    startup_settings()
        .map(|settings| settings.per_output_scale)
        .unwrap_or_default()
        .get(OUTPUT_NAME)
        .copied()
        .unwrap_or(100)
}

/// The percent to apply after a settings-file change, or `None` to leave the output alone.
///
/// An unchanged mtime (`stamp == last_stamp`) returns before `saved` runs, so an idle turn never
/// parses the file. A missing or rejected scale keeps the applied one, so a half-written file cannot
/// reset the output. A saved value is clamped into 100..=200 and returned only when it differs from
/// `applied`, so a repeated look at the same value is a no-op.
pub(super) fn output_scale_to_apply(
    stamp: Option<std::time::SystemTime>,
    last_stamp: Option<std::time::SystemTime>,
    applied: u16,
    saved: impl FnOnce() -> Option<u16>,
) -> Option<u16> {
    if stamp == last_stamp {
        return None;
    }
    let percent = saved()?.clamp(100, 200);
    (percent != applied).then_some(percent)
}

#[cfg(test)]
mod output_scale_sync_tests {
    use super::{output_scale_to_apply, shell_scales_from};
    use std::time::{Duration, SystemTime};

    fn at(secs: u64) -> Option<SystemTime> {
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
    }

    #[test]
    fn unchanged_mtime_applies_nothing_and_never_reads_the_file() {
        let read = || -> Option<u16> { panic!("an unchanged mtime must not read the settings") };
        assert_eq!(output_scale_to_apply(at(1), at(1), 100, read), None);
    }

    #[test]
    fn changed_mtime_applies_the_saved_scale() {
        assert_eq!(
            output_scale_to_apply(at(2), at(1), 100, || Some(150)),
            Some(150)
        );
    }

    #[test]
    fn same_saved_value_after_a_new_mtime_is_idempotent() {
        assert_eq!(output_scale_to_apply(at(3), at(2), 150, || Some(150)), None);
    }

    #[test]
    fn missing_scale_keeps_the_applied_one() {
        assert_eq!(output_scale_to_apply(at(2), at(1), 150, || None), None);
    }

    #[test]
    fn malformed_file_is_ignored() {
        // The parser rejects a file with an unsupported step, so the scale reads as absent.
        let saved = shell_scales_from("scale.wayland-0=137\n")
            .get("wayland-0")
            .copied();
        assert_eq!(output_scale_to_apply(at(2), at(1), 150, || saved), None);
    }

    #[test]
    fn out_of_range_values_clamp_into_the_accepted_range() {
        assert_eq!(
            output_scale_to_apply(at(2), None, 100, || Some(250)),
            Some(200)
        );
        assert_eq!(
            output_scale_to_apply(at(2), None, 150, || Some(50)),
            Some(100)
        );
    }

    #[test]
    fn first_look_at_the_default_scale_is_a_no_op() {
        assert_eq!(output_scale_to_apply(at(1), None, 100, || Some(100)), None);
    }
}

/// The saved scale of the DRM connector (see `output_layout`).
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn output_scale_percent(connector: &str) -> u16 {
    crate::output_layout::output_scale_percent(&saved_shell_scales(), connector)
}

/// `titlebars` and `windowMargin` from a committed settings snapshot.
///
/// Read the way X11 `live_settings` reads them: a missing or ill-typed value keeps the product
/// default, and a margin outside the supported range falls back rather than being clamped silently.
pub(super) fn chrome_settings(snapshot: &flamewm_api::settings::SettingsSnapshot) -> (bool, i32) {
    use flamewm_api::settings::SettingValue;
    use flamewm_platform::settings::ProductSettings;

    /// Upper bound `ProductSettings::validate` enforces for `windowMargin`.
    const MAX_WINDOW_MARGIN: i64 = 32;

    // The defaults are fixed for the process: build them once instead of allocating every
    // default string on each settings sync.
    static DEFAULTS: std::sync::OnceLock<ProductSettings> = std::sync::OnceLock::new();
    let defaults = DEFAULTS.get_or_init(ProductSettings::default);
    let titlebars = match snapshot.values.get("titlebars") {
        Some(SettingValue::Boolean(value)) => *value,
        _ => defaults.titlebars,
    };
    let window_margin = match snapshot.values.get("windowMargin") {
        Some(SettingValue::Integer(value)) if (0..=MAX_WINDOW_MARGIN).contains(value) => {
            i32::try_from(*value).unwrap_or(i32::from(defaults.window_margin))
        }
        _ => i32::from(defaults.window_margin),
    };
    (titlebars, window_margin)
}

/// `(edgeSnap.enabled, edgeSnap.thresholdPx)` from a committed snapshot. Mirrors X11
/// `live_settings`: a missing or out-of-range threshold keeps the default.
pub(super) fn edge_snap_settings(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> (bool, i32) {
    use flamewm_api::settings::SettingValue;

    let enabled = match snapshot.values.get("edgeSnap.enabled") {
        Some(SettingValue::Boolean(value)) => *value,
        _ => true,
    };
    let threshold = match snapshot.values.get("edgeSnap.thresholdPx") {
        Some(SettingValue::Integer(value)) if (4..=64).contains(value) => *value as i32,
        _ => flamewm_window_core::EDGE_THRESHOLD,
    };
    (enabled, threshold)
}

/// Reads per-output scales from `path`. Split from `settings_path` so tests read a real file.
pub(super) fn shell_scales_at(path: &std::path::Path) -> BTreeMap<String, u16> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| shell_scales_from(&text))
        .unwrap_or_default()
}

/// Read only a complete, valid settings file. An invalid or missing file
/// must not be interpreted as a request to reset every output.
pub(super) fn valid_shell_scales_at(path: &std::path::Path) -> Option<BTreeMap<String, u16>> {
    let text = std::fs::read_to_string(path).ok()?;
    flamewm_platform::settings::ConfigStore::default()
        .parse_snapshot(&text)
        .ok()
        .map(|settings| settings.per_output_scale)
}

/// A valid settings file without an output override uses the default scale.
pub(super) fn scale_or_default(scales: &BTreeMap<String, u16>, output: &str) -> u16 {
    scales.get(output).copied().unwrap_or(100)
}

/// Parses settings text into per-output scales.
///
/// `parse_snapshot` validates every `scale.*` entry against the same 100..=200 in 5% steps rule
/// Settings enforces, and rejects the whole file when one is out of range. A rejected file
/// therefore yields no scales at all, which is why this needs no filter of its own.
pub(super) fn shell_scales_from(text: &str) -> BTreeMap<String, u16> {
    flamewm_platform::settings::ConfigStore::default()
        .parse_snapshot(text)
        .map(|settings| settings.per_output_scale)
        .unwrap_or_default()
}
