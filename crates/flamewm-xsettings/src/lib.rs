//! `FlameWM` `XSettings` producer owned by the window-manager process.
//!
//! Owns the `_XSETTINGS_S0` manager selection only when no owner exists yet.
//! Refuses to replace an existing owner. The pure parts (settings table, blob
//! encoding, serial bookkeeping) live in [`blob`]; the claim sequence runs over
//! the [`manager::ManagerPort`] trait, implemented for real X11 in [`x11`].

use std::collections::BTreeMap;

use flamewm_api::settings::{
    AppearanceMode, SettingValue, SettingsSnapshot, boolean_value, text_value,
};

pub const XSETTINGS_SELECTION: &str = "_XSETTINGS_S0";

/// `Xft/DPI` unit: dots per inch scaled by 1024, so 96 DPI is `BASE_DPI_X1024`.
pub const BASE_DPI_X1024: u32 = 96 * 1024;

/// Lowest text DPI published, in 1/1024 dpi. Zero or tiny values make GTK and Xft
/// text unusable; 72 dpi is the floor for a scale-derived value.
const MIN_TEXT_DPI_X1024: u32 = 72 * 1024;

/// Largest integer window scale GTK accepts; Plasma clamps to the same 5 (`MAX_GDK_SCALE`).
const MAX_WINDOW_SCALE: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XSettingsValue {
    Integer(i32),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XSettingsSnapshot {
    pub serial: u32,
    pub settings: BTreeMap<String, XSettingsValue>,
}

impl XSettingsSnapshot {
    #[must_use]
    pub fn get(&self, name: &str) -> Option<XSettingsValue> {
        self.settings.get(name).cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XSettingsInput {
    pub appearance: AppearanceMode,
    pub icon_theme: String,
    pub cursor_theme: String,
    pub cursor_size: u32,
    pub font_family: String,
    /// Whether GTK's configured font should use the standard bold face.
    pub font_bold: bool,
    pub font_size_points: u32,
    /// Device text DPI (`96 x scale`) in 1/1024 dpi, from [`dpi_x1024_for_scale`].
    pub dpi_x1024: u32,
    /// Integer window scale for `Gdk/WindowScalingFactor`, from [`window_scale_for_scale`].
    pub window_scale: u32,
    pub antialias: bool,
    pub hinting: bool,
    pub hint_style: String,
    pub rgba_order: String,
    /// Installed GTK3 theme name for `Net/ThemeName`; `None` keeps `theme_name_for`.
    pub gtk3_theme: Option<String>,
}

impl Default for XSettingsInput {
    fn default() -> Self {
        Self {
            appearance: AppearanceMode::Dark,
            icon_theme: "breeze-dark".to_owned(),
            // Must match the session env default (FlameWM-Breeze-Dark); "Breeze" is not bundled.
            cursor_theme: "FlameWM-Breeze-Dark".to_owned(),
            cursor_size: 24,
            font_family: "Liberation Sans".to_owned(),
            font_bold: false,
            font_size_points: 10,
            dpi_x1024: BASE_DPI_X1024,
            window_scale: 1,
            antialias: true,
            hinting: true,
            hint_style: "hintslight".to_owned(),
            rgba_order: "rgb".to_owned(),
            gtk3_theme: None,
        }
    }
}

/// Appearance policy for published `XSettings`.
///
/// Only an explicit `Dark` publishes the dark theme (`Flame-Dark`,
/// `Gtk/PreferDarkTheme` = 1). `Light` publishes the light theme. `System` must
/// be resolved first with [`resolve_system`]; unresolved, it publishes `Light`.
#[must_use]
pub fn published_appearance(mode: AppearanceMode) -> AppearanceMode {
    match mode {
        AppearanceMode::Dark => AppearanceMode::Dark,
        AppearanceMode::Light | AppearanceMode::System => AppearanceMode::Light,
    }
}

/// The host desktop's colour preference, as read by [`host_scheme_from_kdeglobals`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostScheme {
    Dark,
    Light,
    /// No source answered; `System` then resolves to light.
    Unknown,
}

/// Concrete mode for `AppearanceMode::System`: the host preference, or light when
/// it is unknown. The result is `Dark` or `Light`, never `System`.
#[must_use]
pub const fn resolve_system(host: HostScheme) -> AppearanceMode {
    match host {
        HostScheme::Dark => AppearanceMode::Dark,
        HostScheme::Light | HostScheme::Unknown => AppearanceMode::Light,
    }
}

/// Reads `ColorScheme=` from the `[General]` group of a `kdeglobals` body. A name
/// containing "dark" (any case) is dark, any other name is light. An absent or
/// empty key is `Unknown`. Pure: the caller supplies the file contents.
#[must_use]
pub fn host_scheme_from_kdeglobals(contents: &str) -> HostScheme {
    let mut in_general = false;
    for line in contents.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            in_general = section.trim_end_matches(']').trim() == "General";
            continue;
        }
        if !in_general {
            continue;
        }
        let Some(name) = line.strip_prefix("ColorScheme=").map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            return HostScheme::Unknown;
        }
        return if name.to_ascii_lowercase().contains("dark") {
            HostScheme::Dark
        } else {
            HostScheme::Light
        };
    }
    HostScheme::Unknown
}

/// The host's colour preference: `[General] ColorScheme=` in `kdeglobals` under the XDG config dir,
/// located from `inherited`. Read only: this never opens the file for writing. Unreadable or absent
/// is `Unknown`.
#[must_use]
pub fn host_scheme(inherited: &BTreeMap<String, String>) -> HostScheme {
    let xdg = flamewm_api::paths::XdgDirs::from_lookup(|key| {
        inherited.get(key).map(std::ffi::OsString::from)
    });
    let Some(config) = xdg.config_dir() else {
        return HostScheme::Unknown;
    };
    flamewm_api::safe_config::read_text(&config.join("kdeglobals"))
        .map_or(HostScheme::Unknown, |text| {
            host_scheme_from_kdeglobals(&text)
        })
}

#[must_use]
pub fn theme_name_for(appearance: AppearanceMode) -> &'static str {
    if published_appearance(appearance).prefers_dark() {
        "Flame-Dark"
    } else {
        "Flame-Light"
    }
}

fn gtk3_theme_for(input: &XSettingsInput) -> &str {
    input
        .gtk3_theme
        .as_deref()
        .unwrap_or_else(|| theme_name_for(input.appearance))
}

/// `Xft/DPI` for a device scale factor: 96 × scale in `Xft/DPI` units. This is the value
/// `Xft.dpi` gets in `XWayland`'s `RESOURCE_MANAGER`, so GTK and Xlib clients agree. A
/// non-finite or non-positive scale falls back to 96 DPI.
#[must_use]
pub fn dpi_x1024_for_scale(scale: f64) -> u32 {
    if !scale.is_finite() || scale <= 0.0 {
        return BASE_DPI_X1024;
    }
    (f64::from(BASE_DPI_X1024) * scale).round() as u32
}

/// `Gdk/WindowScalingFactor` for a device scale: the integer part, clamped to `1..=5`. This is
/// Plasma's rule (`ConfigValueProvider::x11GlobalScaleFactor` truncated to `unsigned`), so GTK
/// windows take the integer part and the fraction lands only in the text DPI.
#[must_use]
pub fn window_scale_for_scale(scale: f64) -> u32 {
    if !scale.is_finite() || scale < 1.0 {
        return 1;
    }
    (scale.floor() as u32).clamp(1, MAX_WINDOW_SCALE)
}

/// Xcursor size for a device scale: `nominal x scale`, rounded to the nearest pixel. The compositor's
/// own cursor (`cursor::device_cursor_size`) rounds too, and the `XWayland` child environment uses that
/// value, so `Xcursor.size`, `Gtk/CursorThemeSize` and `XCURSOR_SIZE` agree (30 x 1.25 is 38 everywhere;
/// truncation gave 37 here and 38 in the environment). The scale is clamped to `1..=5`. A non-finite
/// scale keeps the nominal size.
#[must_use]
pub fn cursor_size_for_scale(nominal: u32, scale: f64) -> u32 {
    if !scale.is_finite() {
        return nominal;
    }
    let scale = scale.clamp(1.0, f64::from(MAX_WINDOW_SCALE));
    (f64::from(nominal) * scale).round() as u32
}

/// `Gtk/FontName` value: `family`, then ` Bold` when requested, then the point size.
fn gtk_font_name(input: &XSettingsInput) -> String {
    format!(
        "{}{} {}",
        input.font_family,
        if input.font_bold { " Bold" } else { "" },
        input.font_size_points
    )
}

#[must_use]
pub fn build_settings(input: &XSettingsInput) -> XSettingsSnapshot {
    let dark = published_appearance(input.appearance).prefers_dark();
    let mut settings = BTreeMap::new();
    settings.insert(
        "Net/ThemeName".to_owned(),
        XSettingsValue::Text(gtk3_theme_for(input).to_owned()),
    );
    settings.insert(
        "Net/IconThemeName".to_owned(),
        XSettingsValue::Text(input.icon_theme.clone()),
    );
    settings.insert(
        "Xft/Antialias".to_owned(),
        XSettingsValue::Integer(i32::from(input.antialias)),
    );
    settings.insert(
        "Xft/Hinting".to_owned(),
        XSettingsValue::Integer(i32::from(input.hinting)),
    );
    settings.insert(
        "Xft/HintStyle".to_owned(),
        XSettingsValue::Text(input.hint_style.clone()),
    );
    settings.insert(
        "Xft/RGBA".to_owned(),
        XSettingsValue::Text(input.rgba_order.clone()),
    );
    // Plasma's kde-gtk-config (kded-xsettingsd/gtkconfig-xsettings.cpp, setGlobalScale and
    // setTextScale) publishes the integer scale as Gdk/WindowScalingFactor, the text DPI divided by
    // that integer as Gdk/UnscaledDPI, and no Xft/DPI. GTK then scales fonts once by the fraction
    // and windows by the integer, so nothing is scaled twice. The wire type is signed, so values
    // above `i32::MAX` saturate.
    let window_scale = input.window_scale.clamp(1, MAX_WINDOW_SCALE);
    settings.insert(
        "Gdk/WindowScalingFactor".to_owned(),
        XSettingsValue::Integer(i32::try_from(window_scale).unwrap_or(1)),
    );
    let unscaled_dpi = input.dpi_x1024.max(MIN_TEXT_DPI_X1024) / window_scale;
    settings.insert(
        "Gdk/UnscaledDPI".to_owned(),
        XSettingsValue::Integer(i32::try_from(unscaled_dpi).unwrap_or(i32::MAX)),
    );
    settings.insert(
        "Gtk/PreferDarkTheme".to_owned(),
        XSettingsValue::Integer(i32::from(dark)),
    );
    // Spec key for GTK3 dark preference. Installed libgdk's XSETTINGS table does
    // not list it, so GTK3 dark selection also relies on Net/ThemeName.
    settings.insert(
        "Gtk/ApplicationPreferDarkTheme".to_owned(),
        XSettingsValue::Integer(i32::from(dark)),
    );
    XSettingsSnapshot {
        serial: 0,
        settings,
    }
}

/// The text-valued entries of [`published_settings`]. It is derived from that table, so a
/// name or value here cannot differ from what is published.
#[must_use]
pub fn string_table(input: &XSettingsInput) -> BTreeMap<String, String> {
    published_settings(input)
        .into_iter()
        .filter_map(|(name, value)| match value {
            XSettingsValue::Text(text) => Some((name, text)),
            XSettingsValue::Integer(_) => None,
        })
        .collect()
}

/// Full published setting table: the integer/theme keys from `build_settings`
/// plus the canonical GTK font and cursor keys. The cursor theme is published
/// as `Gtk/CursorThemeName`; there is no `Xft/CursorTheme` key.
#[must_use]
pub fn published_settings(input: &XSettingsInput) -> BTreeMap<String, XSettingsValue> {
    let mut settings = build_settings(input).settings;
    settings.insert(
        "Gtk/FontName".to_owned(),
        XSettingsValue::Text(gtk_font_name(input)),
    );
    settings.insert(
        "Gtk/CursorThemeName".to_owned(),
        XSettingsValue::Text(input.cursor_theme.clone()),
    );
    settings.insert(
        "Gtk/CursorThemeSize".to_owned(),
        XSettingsValue::Integer(i32::try_from(input.cursor_size).unwrap_or(i32::MAX)),
    );
    settings
}

/// The settings-derived part of the `XSettings` input, shared by the X11 and Wayland sessions:
/// appearance, font family, bold, size offset and cursor size. Names that depend on the host (the
/// cursor and icon themes, the GTK3 theme, a `system` appearance) are the caller's to resolve.
#[must_use]
pub fn input_from_settings(snapshot: &SettingsSnapshot) -> XSettingsInput {
    let mut input = XSettingsInput::default();
    if let Some(appearance) = text_value(snapshot, "appearance").and_then(AppearanceMode::parse) {
        input.appearance = appearance;
    }
    if let Some(font_family) = text_value(snapshot, "fontFamily") {
        font_family.clone_into(&mut input.font_family);
    }
    if let Some(font_bold) = boolean_value(snapshot, "fontBold") {
        input.font_bold = font_bold;
    }
    if let Some(points) = font_size_points(snapshot) {
        input.font_size_points = points;
    }
    if let Some(size) = cursor_size(snapshot) {
        input.cursor_size = size;
    }
    input
}

/// `cursorSize` is one of the supported pixel sizes; anything else keeps the `XSettings` default.
fn cursor_size(snapshot: &SettingsSnapshot) -> Option<u32> {
    match snapshot.values.get("cursorSize") {
        Some(SettingValue::Integer(size)) => u32::try_from(*size)
            .ok()
            .filter(|size| matches!(*size, 24 | 32 | 48 | 64)),
        _ => None,
    }
}

/// `fontSizeOffset` is relative; `XSettings` publishes an absolute point size, so the offset is
/// applied to the default base size and clamped to 1..=72.
fn font_size_points(snapshot: &SettingsSnapshot) -> Option<u32> {
    let base = i64::from(XSettingsInput::default().font_size_points);
    match snapshot.values.get("fontSizeOffset") {
        Some(SettingValue::Integer(offset)) => u32::try_from((base + offset).clamp(1, 72)).ok(),
        _ => None,
    }
}

pub mod blob;
pub mod manager;
mod x11;

pub use blob::{PublishedSetting, PublishedState, encode_blob, next_publication};
pub use manager::{
    ManagerOwnership, ManagerPort, SelectionClear, XSettingsManager, acquire_manager,
    ownership_after_clear,
};
pub use x11::{X11ManagerPort, X11XSettingsManager, claim_x11_manager};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_is_default_and_publishes_dark_preference() {
        assert_eq!(AppearanceMode::default(), AppearanceMode::Dark);
        let snapshot = build_settings(&XSettingsInput::default());
        assert_eq!(
            snapshot.get("Gtk/PreferDarkTheme"),
            Some(XSettingsValue::Integer(1))
        );
        assert_eq!(
            snapshot.get("Gtk/ApplicationPreferDarkTheme"),
            Some(XSettingsValue::Integer(1))
        );
        assert!(snapshot.settings.contains_key("Net/ThemeName"));
        assert!(snapshot.settings.contains_key("Net/IconThemeName"));
        assert!(snapshot.settings.contains_key("Gdk/UnscaledDPI"));
        assert!(snapshot.settings.contains_key("Xft/Antialias"));
        assert!(snapshot.settings.contains_key("Xft/Hinting"));
        let strings = string_table(&XSettingsInput::default());
        assert_eq!(
            strings.get("Net/ThemeName").map(String::as_str),
            Some("Flame-Dark")
        );
        assert_eq!(
            strings.get("Net/IconThemeName").map(String::as_str),
            Some("breeze-dark")
        );
    }

    #[test]
    fn published_table_carries_canonical_gtk_keys() {
        let settings = published_settings(&XSettingsInput::default());
        assert_eq!(
            settings.get("Gtk/FontName"),
            Some(&XSettingsValue::Text("Liberation Sans 10".to_owned()))
        );
        assert_eq!(
            settings.get("Gtk/CursorThemeName"),
            Some(&XSettingsValue::Text("FlameWM-Breeze-Dark".to_owned()))
        );
        assert_eq!(
            settings.get("Gtk/CursorThemeSize"),
            Some(&XSettingsValue::Integer(24))
        );
        assert_eq!(
            settings.get("Gdk/UnscaledDPI"),
            Some(&XSettingsValue::Integer(96 * 1024))
        );
        assert_eq!(
            settings.get("Gdk/WindowScalingFactor"),
            Some(&XSettingsValue::Integer(1))
        );
        assert!(!settings.contains_key("Xft/DPI"));
        assert!(!settings.contains_key("Xft/CursorTheme"));
    }

    #[test]
    fn gtk_font_name_publishes_bold_face_without_changing_family_or_size() {
        let input = XSettingsInput {
            font_family: "Noto Sans".to_owned(),
            font_bold: true,
            font_size_points: 13,
            ..XSettingsInput::default()
        };
        let expected = XSettingsValue::Text("Noto Sans Bold 13".to_owned());
        assert_eq!(
            published_settings(&input).get("Gtk/FontName"),
            Some(&expected)
        );
        assert_eq!(
            string_table(&input).get("Gtk/FontName").map(String::as_str),
            Some("Noto Sans Bold 13")
        );
    }

    #[test]
    fn system_appearance_publishes_light_policy() {
        assert_eq!(
            published_appearance(AppearanceMode::System),
            AppearanceMode::Light
        );
        assert_eq!(
            published_appearance(AppearanceMode::Dark),
            AppearanceMode::Dark
        );
        let input = XSettingsInput {
            appearance: AppearanceMode::System,
            ..XSettingsInput::default()
        };
        let snapshot = build_settings(&input);
        assert_eq!(
            snapshot.get("Gtk/PreferDarkTheme"),
            Some(XSettingsValue::Integer(0))
        );
        assert_eq!(
            snapshot.get("Gtk/ApplicationPreferDarkTheme"),
            Some(XSettingsValue::Integer(0))
        );
        assert_eq!(
            string_table(&input)
                .get("Net/ThemeName")
                .map(String::as_str),
            Some("Flame-Light")
        );
    }

    #[test]
    fn light_snapshot_clears_dark_preference() {
        let input = XSettingsInput {
            appearance: AppearanceMode::Light,
            ..XSettingsInput::default()
        };
        let snapshot = build_settings(&input);
        assert_eq!(
            snapshot.get("Gtk/PreferDarkTheme"),
            Some(XSettingsValue::Integer(0))
        );
        let strings = string_table(&input);
        assert_eq!(
            strings.get("Net/ThemeName").map(String::as_str),
            Some("Flame-Light")
        );
    }

    #[test]
    fn installed_gtk3_theme_overrides_flame_name_only_when_set() {
        let default = XSettingsInput::default();
        assert_eq!(
            published_settings(&default).get("Net/ThemeName"),
            Some(&XSettingsValue::Text("Flame-Dark".to_owned()))
        );
        let input = XSettingsInput {
            gtk3_theme: Some("Breeze-Dark".to_owned()),
            ..XSettingsInput::default()
        };
        assert_eq!(
            published_settings(&input).get("Net/ThemeName"),
            Some(&XSettingsValue::Text("Breeze-Dark".to_owned()))
        );
        assert_eq!(
            string_table(&input)
                .get("Net/ThemeName")
                .map(String::as_str),
            Some("Breeze-Dark")
        );
    }

    #[test]
    fn dpi_follows_the_device_scale_and_falls_back_on_bad_input() {
        assert_eq!(dpi_x1024_for_scale(1.0), 96 * 1024);
        assert_eq!(dpi_x1024_for_scale(2.0), 192 * 1024);
        assert_eq!(dpi_x1024_for_scale(1.25), 120 * 1024);
        assert_eq!(dpi_x1024_for_scale(0.0), 96 * 1024);
        assert_eq!(dpi_x1024_for_scale(-2.0), 96 * 1024);
        assert_eq!(dpi_x1024_for_scale(f64::NAN), 96 * 1024);
        assert_eq!(dpi_x1024_for_scale(f64::INFINITY), 96 * 1024);
    }

    /// The text size GTK3 ends up with: its window scale times the unscaled DPI, in 1/1024 dpi.
    fn gtk_effective_dpi(settings: &BTreeMap<String, XSettingsValue>) -> i64 {
        let int = |name: &str| match settings.get(name) {
            Some(XSettingsValue::Integer(value)) => i64::from(*value),
            other => panic!("{name} missing or not an integer: {other:?}"),
        };
        int("Gdk/WindowScalingFactor") * int("Gdk/UnscaledDPI")
    }

    #[test]
    fn gtk_text_scales_once_for_every_device_scale() {
        for scale in [1.0, 1.25, 1.5, 2.0, 2.5, 3.0] {
            let input = XSettingsInput {
                dpi_x1024: dpi_x1024_for_scale(scale),
                window_scale: window_scale_for_scale(scale),
                ..XSettingsInput::default()
            };
            let snapshot = published_settings(&input);
            let want = i64::from(dpi_x1024_for_scale(scale));
            let got = gtk_effective_dpi(&snapshot);
            // Integer division of the unscaled DPI may drop less than one window-scale unit.
            let window = i64::from(window_scale_for_scale(scale));
            assert!(
                (got - want).abs() < window,
                "scale {scale}: effective {got} vs {want}"
            );
            assert!(!snapshot.contains_key("Xft/DPI"), "scale {scale}");
        }
    }

    #[test]
    fn window_scale_is_the_integer_part_of_the_device_scale() {
        assert_eq!(window_scale_for_scale(1.0), 1);
        assert_eq!(window_scale_for_scale(1.25), 1);
        assert_eq!(window_scale_for_scale(1.99), 1);
        assert_eq!(window_scale_for_scale(2.0), 2);
        assert_eq!(window_scale_for_scale(2.5), 2);
        assert_eq!(window_scale_for_scale(9.0), 5);
        assert_eq!(window_scale_for_scale(0.5), 1);
        assert_eq!(window_scale_for_scale(f64::NAN), 1);
    }

    #[test]
    fn cursor_size_scales_by_the_device_scale_and_rounds() {
        assert_eq!(cursor_size_for_scale(24, 1.0), 24);
        assert_eq!(cursor_size_for_scale(24, 1.25), 30);
        // The live 30 nominal at 1.25: 37.5 rounds to 38, matching the compositor and XCURSOR_SIZE.
        assert_eq!(cursor_size_for_scale(30, 1.25), 38);
        assert_eq!(cursor_size_for_scale(24, 1.99), 48);
        assert_eq!(cursor_size_for_scale(24, 2.0), 48);
        assert_eq!(cursor_size_for_scale(24, 9.0), 120);
        assert_eq!(cursor_size_for_scale(24, 0.5), 24);
        assert_eq!(cursor_size_for_scale(24, f64::NAN), 24);
    }

    #[test]
    fn unscaled_dpi_is_floored_and_saturates_at_the_signed_wire_maximum() {
        let dpi = |dpi_x1024| {
            let input = XSettingsInput {
                dpi_x1024,
                ..XSettingsInput::default()
            };
            published_settings(&input).get("Gdk/UnscaledDPI").cloned()
        };
        assert_eq!(dpi(0), Some(XSettingsValue::Integer(72 * 1024)));
        assert_eq!(dpi(24 * 1024), Some(XSettingsValue::Integer(72 * 1024)));
        assert_eq!(dpi(120 * 1024), Some(XSettingsValue::Integer(120 * 1024)));
        assert_eq!(dpi(u32::MAX), Some(XSettingsValue::Integer(i32::MAX)));
    }

    #[test]
    fn system_resolves_to_the_host_scheme_before_publishing() {
        assert_eq!(resolve_system(HostScheme::Dark), AppearanceMode::Dark);
        assert_eq!(resolve_system(HostScheme::Light), AppearanceMode::Light);
        assert_eq!(resolve_system(HostScheme::Unknown), AppearanceMode::Light);
        let input = XSettingsInput {
            appearance: resolve_system(HostScheme::Dark),
            ..XSettingsInput::default()
        };
        assert_eq!(theme_name_for(input.appearance), "Flame-Dark");
        assert_eq!(
            build_settings(&input).get("Gtk/PreferDarkTheme"),
            Some(XSettingsValue::Integer(1))
        );
    }

    #[test]
    fn kdeglobals_color_scheme_is_read_from_the_general_group_only() {
        let general = |scheme: &str| format!("[General]\nColorScheme={scheme}\n");
        assert_eq!(
            host_scheme_from_kdeglobals(&general("BreezeDark")),
            HostScheme::Dark
        );
        assert_eq!(
            host_scheme_from_kdeglobals(&general("BreezeLight")),
            HostScheme::Light
        );
        assert_eq!(
            host_scheme_from_kdeglobals("[Colors:Window]\nColorScheme=BreezeDark\n"),
            HostScheme::Unknown
        );
        assert_eq!(
            host_scheme_from_kdeglobals(&general("")),
            HostScheme::Unknown
        );
        assert_eq!(host_scheme_from_kdeglobals(""), HostScheme::Unknown);
    }

    #[test]
    fn string_table_is_exactly_the_published_text_entries() {
        let input = XSettingsInput::default();
        let published = published_settings(&input);
        let strings = string_table(&input);
        for (name, text) in &strings {
            assert_eq!(
                published.get(name),
                Some(&XSettingsValue::Text(text.clone())),
                "{name} must match the published value"
            );
        }
        let text_count = published
            .values()
            .filter(|value| matches!(value, XSettingsValue::Text(_)))
            .count();
        assert_eq!(strings.len(), text_count);
        assert!(!strings.contains_key("Xft/CursorTheme"));
    }
}

#[cfg(test)]
mod bench_xsettings;
