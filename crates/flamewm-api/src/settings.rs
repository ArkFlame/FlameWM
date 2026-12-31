use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    Boolean(bool),
    Integer(i64),
    Percent(u8),
    Rgb(u32),
    Text(String),
}

/// Start menu layout keys. The schema defaults live in `flamewm-platform`; these names keep the
/// shell projection and the settings UI on the same spelling.
pub const START_SHOW_ALL_PROGRAMS_BUTTON_KEY: &str = "start.showAllProgramsButton";
pub const START_START_IN_ALL_PROGRAMS_KEY: &str = "start.startInAllPrograms";
pub const START_SHOW_SEARCH_BOX_KEY: &str = "start.showSearchBox";
/// Log Out, Restart and Shut Down from Start wait for a confirm strip while this is on.
pub const START_CONFIRM_SESSION_ACTIONS_KEY: &str = "start.confirmSessionActions";
pub const START_SHOW_ALL_PROGRAMS_BUTTON_DEFAULT: bool = false;
pub const START_START_IN_ALL_PROGRAMS_DEFAULT: bool = false;
pub const START_SHOW_SEARCH_BOX_DEFAULT: bool = false;
pub const START_CONFIRM_SESSION_ACTIONS_DEFAULT: bool = true;

/// `zoomLevel` bounds: the magnifier factor. 1.0 is off.
pub const ZOOM_LEVEL_MIN: f64 = 1.0;
pub const ZOOM_LEVEL_MAX: f64 = 8.0;

/// Parses a `zoomLevel` value. Finite numbers clamp into the range; anything else is `None`.
#[must_use]
pub fn parse_zoom_level(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(ZOOM_LEVEL_MIN, ZOOM_LEVEL_MAX))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppearanceMode {
    System,
    Light,
    #[default]
    Dark,
}

impl AppearanceMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    #[must_use]
    pub const fn prefers_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSnapshot {
    pub revision: u64,
    pub values: BTreeMap<String, SettingValue>,
}

impl SettingsSnapshot {
    #[must_use]
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            values: BTreeMap::new(),
        }
    }
}

/// Product default accent shared by every settings consumer. Must equal the picker's default red
/// swatch (`accent_for_swatch("red")` in flamewm-settings); a test there enforces it. The value is
/// Material red 700: white label ink on it measures 4.98:1 (WCAG AA for normal text is 4.5:1).
/// Saved accents are never rewritten; only the fallback for an absent setting changed.
pub const DEFAULT_ACCENT: &str = "#D32F2F";
pub const DEFAULT_ACCENT_RGB: u32 = 0x00d3_2f2f;

/// Resolve the shared `accent` setting to opaque `0x00RRGGBB`.
///
/// Settings normally stores a six-digit hex colour. The named values are retained for snapshots
/// written by older versions; all presentation and WM consumers use this resolver so fallback,
/// aliases and accepted hex forms cannot drift.
#[must_use]
pub fn accent_rgb(snapshot: &SettingsSnapshot) -> u32 {
    let Some(SettingValue::Text(value)) = snapshot.values.get("accent") else {
        return DEFAULT_ACCENT_RGB;
    };
    // No allocation: compare named values case-insensitively on the trimmed slice.
    let value = value.trim();
    if value.eq_ignore_ascii_case("red") {
        return 0x00ef_4048;
    }
    if value.eq_ignore_ascii_case("blue") {
        return 0x003d_aee9;
    }
    if value.eq_ignore_ascii_case("purple") {
        return 0x009b_59b6;
    }
    if value.eq_ignore_ascii_case("teal") {
        return 0x001a_bc9c;
    }
    if value.eq_ignore_ascii_case("green") {
        return 0x0027_ae60;
    }
    if value.eq_ignore_ascii_case("amber") {
        return 0x00f3_9c12;
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        u32::from_str_radix(hex, 16).unwrap_or(DEFAULT_ACCENT_RGB)
    } else {
        DEFAULT_ACCENT_RGB
    }
}

/// Typed readers: the stored value when its variant matches, else `None`.
#[must_use]
pub fn boolean_value(snapshot: &SettingsSnapshot, key: &str) -> Option<bool> {
    match snapshot.values.get(key) {
        Some(SettingValue::Boolean(value)) => Some(*value),
        _ => None,
    }
}

#[must_use]
pub fn percent_value(snapshot: &SettingsSnapshot, key: &str) -> Option<u8> {
    match snapshot.values.get(key) {
        Some(SettingValue::Percent(value)) => Some(*value),
        _ => None,
    }
}

#[must_use]
pub fn integer_value(snapshot: &SettingsSnapshot, key: &str) -> Option<i64> {
    match snapshot.values.get(key) {
        Some(SettingValue::Integer(value)) => Some(*value),
        _ => None,
    }
}

/// Non-blank text value, if stored.
#[must_use]
pub fn text_value<'a>(snapshot: &'a SettingsSnapshot, key: &str) -> Option<&'a str> {
    match snapshot.values.get(key) {
        Some(SettingValue::Text(value)) if !value.trim().is_empty() => Some(value.as_str()),
        _ => None,
    }
}

/// Typed value, else `default` (the same defaults every projection used).
#[must_use]
pub fn setting_bool(snapshot: &SettingsSnapshot, key: &str, default: bool) -> bool {
    boolean_value(snapshot, key).unwrap_or(default)
}

#[must_use]
pub fn setting_percent(snapshot: &SettingsSnapshot, key: &str, default: u8) -> u8 {
    percent_value(snapshot, key).unwrap_or(default)
}

#[must_use]
pub fn setting_integer(snapshot: &SettingsSnapshot, key: &str, default: i64) -> i64 {
    integer_value(snapshot, key).unwrap_or(default)
}

#[must_use]
pub fn setting_text(snapshot: &SettingsSnapshot, key: &str, default: &str) -> String {
    text_value(snapshot, key).map_or_else(|| default.to_owned(), str::to_owned)
}

/// True when `app_id` is listed in the `gameModeExclusions` text setting (comma-separated app ids). A
/// listed app's fullscreen window is not game mode. Matching trims and ignores ASCII case, as the
/// scheduler's exclusions do, and allocates nothing: it runs on every game-mode tick.
#[must_use]
pub fn game_mode_excluded(snapshot: &SettingsSnapshot, app_id: &str) -> bool {
    let app_id = app_id.trim();
    !app_id.is_empty()
        && text_value(snapshot, "gameModeExclusions").is_some_and(|list| {
            list.split(',')
                .map(str::trim)
                .any(|entry| !entry.is_empty() && entry.eq_ignore_ascii_case(app_id))
        })
}

/// `fullscreenScaling`: how a fullscreen client that keeps its own mode size fills the output.
/// `Stretch` (default) fills both axes, `Fit` keeps the aspect with letterbox bars, `Integer` keeps
/// the aspect at a whole-number scale and falls back to `Fit` when the client is larger than the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FullscreenScaling {
    #[default]
    Stretch,
    Fit,
    Integer,
}

impl FullscreenScaling {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stretch => "stretch",
            Self::Fit => "fit",
            Self::Integer => "integer",
        }
    }

    /// Exact wire text only; an unknown value is `None` so the caller can reject or default it.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "stretch" => Some(Self::Stretch),
            "fit" => Some(Self::Fit),
            "integer" => Some(Self::Integer),
            _ => None,
        }
    }
}

/// `fullscreenScaling` from the live snapshot. A missing, ill-typed or unknown value is `Stretch`.
#[must_use]
pub fn fullscreen_scaling(snapshot: &SettingsSnapshot) -> FullscreenScaling {
    text_value(snapshot, "fullscreenScaling")
        .and_then(|value| FullscreenScaling::parse(value.trim()))
        .unwrap_or_default()
}

/// Upper bound of `idleDisplayOffMinutes`, the same cap the platform validator applies on load.
pub const IDLE_DISPLAY_OFF_MINUTES_MAX: u16 = 240;

/// `idleDisplayOffMinutes`: minutes of idle time before outputs turn off. Zero (the default) is off.
/// Read from the live snapshot so a runtime edit takes effect without a restart; a missing,
/// ill-typed or out-of-range value falls back to off or to the cap.
#[must_use]
pub fn idle_display_off_minutes(snapshot: &SettingsSnapshot) -> u16 {
    minutes_setting(
        snapshot,
        "idleDisplayOffMinutes",
        IDLE_DISPLAY_OFF_MINUTES_MAX,
    )
}

/// Upper bound of `idleDimMinutes`, the same cap the platform validator applies on load.
pub const IDLE_DIM_MINUTES_MAX: u16 = 240;

/// Default `idleDimMinutes`: five minutes, KDE powerdevil's AC default for `DimDisplayIdleTimeoutSec`.
pub const IDLE_DIM_MINUTES_DEFAULT: u16 = 5;

/// `idleDimMinutes`: minutes of idle time before the outputs dim to `IDLE_DIM_PERCENT` of their
/// level. Input restores them. Zero is off. A missing or ill-typed value reads as the default.
#[must_use]
pub fn idle_dim_minutes(snapshot: &SettingsSnapshot) -> u16 {
    let minutes = setting_integer(
        snapshot,
        "idleDimMinutes",
        i64::from(IDLE_DIM_MINUTES_DEFAULT),
    )
    .clamp(0, i64::from(IDLE_DIM_MINUTES_MAX));
    u16::try_from(minutes).unwrap_or(0)
}

/// Upper bound of `lockTimeoutMinutes`, the same cap the platform validator applies on load.
pub const LOCK_TIMEOUT_MINUTES_MAX: u16 = 240;

/// `lockTimeoutMinutes`: minutes of idle time before the session locks. Zero (the default) is manual
/// lock only. Read live like [`idle_display_off_minutes`], so an edit takes effect without a restart.
#[must_use]
pub fn lock_timeout_minutes(snapshot: &SettingsSnapshot) -> u16 {
    minutes_setting(snapshot, "lockTimeoutMinutes", LOCK_TIMEOUT_MINUTES_MAX)
}

/// Minutes after locking at which the screensaver turns the displays off; zero is never. With
/// ribbons that is after the animation has had its own time on screen.
#[must_use]
pub fn screensaver_display_off_minutes(snapshot: &SettingsSnapshot) -> u16 {
    let enabled = !matches!(
        snapshot.values.get("screensaverEnabled"),
        Some(SettingValue::Boolean(false))
    );
    let minutes = |key, default, max| setting_integer(snapshot, key, default).clamp(0, max) as u16;
    let after = minutes("screensaverAfterLockMinutes", 1, 60);
    if !enabled || after == 0 {
        return 0;
    }
    let ribbons = matches!(
        snapshot.values.get("screensaverMode"),
        Some(SettingValue::Text(mode)) if mode.trim() == "ribbons"
    );
    if !ribbons {
        return after;
    }
    match minutes("screensaverDisplayOffMinutes", 20, 240) {
        0 => 0,
        off => after.saturating_add(off),
    }
}

/// A whole-minute setting clamped to `0..=max`. Missing, ill-typed or negative values read as zero.
fn minutes_setting(snapshot: &SettingsSnapshot, key: &str, max: u16) -> u16 {
    let minutes = setting_integer(snapshot, key, 0).clamp(0, i64::from(max));
    u16::try_from(minutes).unwrap_or(0)
}

/// Nominal `cursorSize` in pixels: 24 when absent, ill-typed or not a positive integer, otherwise the
/// supported size it validates to (`flamewm-platform` `product_validate`: 28..=39 becomes 32). Every
/// consumer (compositor cursors, XSETTINGS, child `XCURSOR_SIZE`) must read this same value, or the
/// session carries two nominals. X11 reads it for shake-to-locate, which restores this size after an
/// enlarge. Wayland restores the size its compositor cursors were built at instead.
#[must_use]
pub fn cursor_size_px(snapshot: &SettingsSnapshot) -> u32 {
    const DEFAULT_CURSOR_SIZE_PX: u32 = 24;
    let size = u32::try_from(setting_integer(
        snapshot,
        "cursorSize",
        i64::from(DEFAULT_CURSOR_SIZE_PX),
    ))
    .ok()
    .filter(|size| *size > 0)
    .unwrap_or(DEFAULT_CURSOR_SIZE_PX);
    match size {
        0..=27 => 24,
        28..=39 => 32,
        40..=55 => 48,
        _ => 64,
    }
}

#[cfg(test)]
mod typed_reader_tests {
    use super::*;

    #[test]
    fn typed_readers_fall_back_on_missing_variant_or_blank_text() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("b".into(), SettingValue::Boolean(true));
        snapshot
            .values
            .insert("p".into(), SettingValue::Percent(40));
        snapshot.values.insert("i".into(), SettingValue::Integer(7));
        snapshot
            .values
            .insert("blank".into(), SettingValue::Text("  ".into()));
        snapshot
            .values
            .insert("s".into(), SettingValue::Text("x".into()));
        assert!(setting_bool(&snapshot, "b", false));
        assert!(!setting_bool(&snapshot, "p", false));
        assert_eq!(setting_percent(&snapshot, "p", 0), 40);
        assert_eq!(setting_integer(&snapshot, "i", 0), 7);
        assert_eq!(setting_integer(&snapshot, "p", 3), 3);
        assert_eq!(setting_text(&snapshot, "blank", "d"), "d");
        assert_eq!(setting_text(&snapshot, "s", "d"), "x");
        assert_eq!(text_value(&snapshot, "s"), Some("x"));
    }

    #[test]
    fn game_mode_exclusions_match_listed_apps_case_insensitively() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert!(
            !game_mode_excluded(&snapshot, "org.example.Game"),
            "no list exempts nothing"
        );
        snapshot.values.insert(
            "gameModeExclusions".into(),
            SettingValue::Text(" org.example.Game , ,dosbox ".into()),
        );
        assert!(game_mode_excluded(&snapshot, "org.example.Game"));
        assert!(game_mode_excluded(&snapshot, "ORG.EXAMPLE.GAME"));
        assert!(game_mode_excluded(&snapshot, "dosbox"));
        assert!(
            !game_mode_excluded(&snapshot, "org.example"),
            "whole ids only"
        );
        assert!(
            !game_mode_excluded(&snapshot, ""),
            "a window without an app id is never listed"
        );
        snapshot
            .values
            .insert("gameModeExclusions".into(), SettingValue::Text("  ".into()));
        assert!(
            !game_mode_excluded(&snapshot, "dosbox"),
            "blank list exempts nothing"
        );
    }

    #[test]
    fn idle_display_off_reads_the_live_snapshot_and_clamps() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(idle_display_off_minutes(&snapshot), 0, "missing is off");
        snapshot
            .values
            .insert("idleDisplayOffMinutes".into(), SettingValue::Integer(15));
        assert_eq!(idle_display_off_minutes(&snapshot), 15);
        snapshot
            .values
            .insert("idleDisplayOffMinutes".into(), SettingValue::Integer(9_999));
        assert_eq!(
            idle_display_off_minutes(&snapshot),
            IDLE_DISPLAY_OFF_MINUTES_MAX
        );
        snapshot
            .values
            .insert("idleDisplayOffMinutes".into(), SettingValue::Integer(-5));
        assert_eq!(idle_display_off_minutes(&snapshot), 0, "negative is off");
        snapshot.values.insert(
            "idleDisplayOffMinutes".into(),
            SettingValue::Text("10".into()),
        );
        assert_eq!(idle_display_off_minutes(&snapshot), 0, "ill-typed is off");
    }

    #[test]
    fn idle_dim_defaults_to_five_minutes_and_clamps() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(idle_dim_minutes(&snapshot), 5, "missing is the default");
        snapshot
            .values
            .insert("idleDimMinutes".into(), SettingValue::Integer(15));
        assert_eq!(idle_dim_minutes(&snapshot), 15);
        snapshot
            .values
            .insert("idleDimMinutes".into(), SettingValue::Integer(9_999));
        assert_eq!(idle_dim_minutes(&snapshot), IDLE_DIM_MINUTES_MAX);
        snapshot
            .values
            .insert("idleDimMinutes".into(), SettingValue::Integer(0));
        assert_eq!(idle_dim_minutes(&snapshot), 0, "zero is off");
        snapshot
            .values
            .insert("idleDimMinutes".into(), SettingValue::Integer(-5));
        assert_eq!(idle_dim_minutes(&snapshot), 0, "negative is off");
        snapshot
            .values
            .insert("idleDimMinutes".into(), SettingValue::Text("10".into()));
        assert_eq!(idle_dim_minutes(&snapshot), 5, "ill-typed is the default");
    }

    #[test]
    fn lock_timeout_reads_the_live_snapshot_and_clamps() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(lock_timeout_minutes(&snapshot), 0, "missing is manual lock");
        snapshot
            .values
            .insert("lockTimeoutMinutes".into(), SettingValue::Integer(5));
        assert_eq!(lock_timeout_minutes(&snapshot), 5);
        snapshot
            .values
            .insert("lockTimeoutMinutes".into(), SettingValue::Integer(9_999));
        assert_eq!(lock_timeout_minutes(&snapshot), LOCK_TIMEOUT_MINUTES_MAX);
        snapshot
            .values
            .insert("lockTimeoutMinutes".into(), SettingValue::Integer(-5));
        assert_eq!(
            lock_timeout_minutes(&snapshot),
            0,
            "negative is manual lock"
        );
    }
}

#[cfg(test)]
mod fullscreen_scaling_tests {
    use super::{FullscreenScaling, SettingValue, SettingsSnapshot, fullscreen_scaling};

    #[test]
    fn default_is_stretch_and_wire_values_round_trip() {
        assert_eq!(FullscreenScaling::default(), FullscreenScaling::Stretch);
        for mode in [
            FullscreenScaling::Stretch,
            FullscreenScaling::Fit,
            FullscreenScaling::Integer,
        ] {
            assert_eq!(FullscreenScaling::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(FullscreenScaling::parse("Fit"), None, "wire text is exact");
        assert_eq!(FullscreenScaling::parse(""), None);
    }

    #[test]
    fn missing_or_ill_typed_value_reads_as_stretch() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(fullscreen_scaling(&snapshot), FullscreenScaling::Stretch);
        snapshot
            .values
            .insert("fullscreenScaling".into(), SettingValue::Integer(2));
        assert_eq!(fullscreen_scaling(&snapshot), FullscreenScaling::Stretch);
        snapshot.values.insert(
            "fullscreenScaling".into(),
            SettingValue::Text("letterbox".into()),
        );
        assert_eq!(fullscreen_scaling(&snapshot), FullscreenScaling::Stretch);
        snapshot.values.insert(
            "fullscreenScaling".into(),
            SettingValue::Text("integer".into()),
        );
        assert_eq!(fullscreen_scaling(&snapshot), FullscreenScaling::Integer);
    }
}

#[cfg(test)]
mod accent_tests {
    use super::{DEFAULT_ACCENT_RGB, SettingValue, SettingsSnapshot, accent_rgb};

    fn snapshot(value: &str) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("accent".into(), SettingValue::Text(value.into()));
        snapshot
    }

    #[test]
    fn accent_uses_one_default_and_accepts_hash_bare_hex_and_case() {
        assert_eq!(accent_rgb(&SettingsSnapshot::new(0)), DEFAULT_ACCENT_RGB);
        assert_eq!(accent_rgb(&snapshot("#12aBcD")), 0x0012_abcd);
        assert_eq!(accent_rgb(&snapshot("123456")), 0x0012_3456);
        assert_eq!(accent_rgb(&snapshot(" #EF4048 ")), 0x00ef_4048);
    }

    #[test]
    fn accent_keeps_legacy_names_and_invalid_values_fall_back() {
        assert_eq!(accent_rgb(&snapshot("red")), 0x00ef_4048);
        assert_eq!(accent_rgb(&snapshot("blue")), 0x003d_aee9);
        assert_eq!(accent_rgb(&snapshot("nonsense")), DEFAULT_ACCENT_RGB);
        assert_eq!(accent_rgb(&snapshot("#GG0000")), DEFAULT_ACCENT_RGB);
    }

    #[test]
    fn fresh_snapshot_resolves_to_the_red_default() {
        assert_eq!(super::DEFAULT_ACCENT, "#D32F2F");
        assert_eq!(DEFAULT_ACCENT_RGB, 0x00d3_2f2f);
        assert_eq!(accent_rgb(&SettingsSnapshot::new(0)), 0x00d3_2f2f);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChange {
    pub key: String,
    pub value: Option<SettingValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsTransaction {
    pub expected_revision: u64,
    pub changes: Vec<SettingsChange>,
    pub reset_section: Option<String>,
}

impl SettingsTransaction {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.reset_section.is_none()
    }
}

/// `appearanceStyle` presets. `default` keeps the shipped look; `inir` raises the popup and panel
/// corner radius to the iNiR panel size. A preset only changes token values, so it costs no
/// runtime work beyond the paint of the surfaces it already draws.
pub const APPEARANCE_STYLES: &[&str] = &["default", "inir"];

/// Largest `cornerRadiusPx` override. `0` keeps the preset or decoration radius.
pub const CORNER_RADIUS_MAX_PX: u8 = 32;

/// Largest `surfacePaddingPx`: inner padding of popup, widget and launcher surfaces. `0` keeps the
/// style default.
pub const SURFACE_PADDING_MAX_PX: u8 = 24;

/// Bounds of `widgetOpacityPercent`, the opacity of desktop widget cards. `100` is the shipped look.
pub const WIDGET_OPACITY_MIN_PERCENT: u8 = 20;
pub const WIDGET_OPACITY_MAX_PERCENT: u8 = 100;

/// Effective `surfacePaddingPx`: the stored value clamped into `0..=SURFACE_PADDING_MAX_PX`.
#[must_use]
pub fn surface_padding_px(snapshot: &SettingsSnapshot) -> u8 {
    setting_percent(snapshot, "surfacePaddingPx", 0).min(SURFACE_PADDING_MAX_PX)
}

/// Per-node padding override for popup, widget-card and launcher roots, in px on all edges.
/// `None` for the shipped 0 keeps the style padding; otherwise the clamped value.
#[must_use]
pub fn surface_padding_override(snapshot: &SettingsSnapshot) -> Option<f32> {
    let px = surface_padding_px(snapshot);
    (px > 0).then(|| f32::from(px))
}

/// Effective `widgetOpacityPercent`, clamped into its bounds. Missing values mean the shipped 100.
#[must_use]
pub fn widget_opacity_percent(snapshot: &SettingsSnapshot) -> u8 {
    setting_percent(snapshot, "widgetOpacityPercent", WIDGET_OPACITY_MAX_PERCENT)
        .clamp(WIDGET_OPACITY_MIN_PERCENT, WIDGET_OPACITY_MAX_PERCENT)
}

#[cfg(test)]
mod surface_option_tests {
    use super::{
        SURFACE_PADDING_MAX_PX, SettingValue, SettingsSnapshot, surface_padding_override,
        surface_padding_px, widget_opacity_percent,
    };

    fn with(key: &str, value: SettingValue) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(key.into(), value);
        snapshot
    }

    #[test]
    fn defaults_keep_the_shipped_look() {
        let empty = SettingsSnapshot::new(0);
        assert_eq!(surface_padding_px(&empty), 0);
        assert_eq!(widget_opacity_percent(&empty), 100);
    }

    #[test]
    fn stored_values_round_trip_inside_their_bounds() {
        let padding = with("surfacePaddingPx", SettingValue::Percent(12));
        assert_eq!(surface_padding_px(&padding), 12);
        let opacity = with("widgetOpacityPercent", SettingValue::Percent(60));
        assert_eq!(widget_opacity_percent(&opacity), 60);
    }

    #[test]
    fn out_of_range_values_clamp_into_bounds() {
        let padding = with("surfacePaddingPx", SettingValue::Percent(200));
        assert_eq!(surface_padding_px(&padding), SURFACE_PADDING_MAX_PX);
        let low = with("widgetOpacityPercent", SettingValue::Percent(3));
        assert_eq!(widget_opacity_percent(&low), 20);
        let high = with("widgetOpacityPercent", SettingValue::Percent(250));
        assert_eq!(widget_opacity_percent(&high), 100);
    }

    #[test]
    fn zero_padding_means_no_override_and_nonzero_overrides_every_edge() {
        assert_eq!(surface_padding_override(&SettingsSnapshot::new(0)), None);
        let twelve = with("surfacePaddingPx", SettingValue::Percent(12));
        assert_eq!(surface_padding_override(&twelve), Some(12.0));
    }

    #[test]
    fn padding_override_clamps_to_the_maximum() {
        let huge = with("surfacePaddingPx", SettingValue::Percent(255));
        assert_eq!(
            surface_padding_override(&huge),
            Some(f32::from(SURFACE_PADDING_MAX_PX))
        );
    }
}

/// Keyboard layouts `keyboardLayout` accepts: xkb layout names as `xkbcommon` spells them, one
/// Settings segment each. The list is the single source for the platform validation and the
/// compositor's keymap, so a saved value is always one the seat can compile.
///
/// A fixed list rather than free text: a layout name that xkb does not ship would make the seat
/// compile an empty keymap and leave the session without a keyboard.
pub const KEYBOARD_LAYOUTS: &[&str] = &[
    "us", "gb", "de", "fr", "es", "it", "pt", "br", "nl", "be", "ch", "at", "se", "no", "dk", "fi",
    "pl", "cz", "hu", "ro", "ru", "ua", "tr", "gr", "ca", "jp", "kr",
];

/// The layouts Settings offers as one-click segments.
///
/// A strict subset of [`KEYBOARD_LAYOUTS`]: the accepted set stays open so a saved profile from a
/// fuller keyboard picker still validates, while the panel shows the common ones instead of 27
/// buttons.
pub const KEYBOARD_LAYOUT_CHOICES: &[&str] = &["us", "gb", "de", "fr", "es", "it", "pt", "br"];

/// Layout used when `keyboardLayout` is unset, and the fallback for a value outside
/// [`KEYBOARD_LAYOUTS`].
pub const DEFAULT_KEYBOARD_LAYOUT: &str = KEYBOARD_LAYOUTS[0];

/// Inclusive bounds of `pointerSpeed`, in percent of libinput's normalized acceleration range.
///
/// The compositor maps the value to libinput with `speed = percent / 100.0`, so [`POINTER_SPEED_MIN`]
/// is libinput's slowest setting, 0 is the device default and [`POINTER_SPEED_MAX`] its fastest.
pub const POINTER_SPEED_MIN: i8 = -100;

/// Inclusive upper bound of `pointerSpeed`; see [`POINTER_SPEED_MIN`].
pub const POINTER_SPEED_MAX: i8 = 100;

/// Default `pointerSpeed`: neutral libinput speed (#518).
pub const DEFAULT_POINTER_SPEED: i8 = 0;

/// Default `pointerRawInput`: false selects adaptive acceleration.
pub const DEFAULT_POINTER_RAW_INPUT: bool = false;

/// Inclusive bounds of `pointerScrollSpeed`, in percent. Plasma's `Scrolling speed` runs 0.1x to 20x.
pub const POINTER_SCROLL_SPEED_MIN: u16 = 10;

/// Inclusive upper bound of `pointerScrollSpeed`; see [`POINTER_SCROLL_SPEED_MIN`].
pub const POINTER_SCROLL_SPEED_MAX: u16 = 2000;

/// Default `pointerScrollSpeed`: 1x, Plasma's default.
pub const DEFAULT_POINTER_SCROLL_SPEED: u16 = 100;

/// The `pointerDoubleClickMs` values Settings offers as one-click segments. Any value inside the
/// bounds still validates.
pub const DOUBLE_CLICK_MS_CHOICES: [u16; 5] = [250, 400, 600, 800, 1000];

/// Inclusive bounds of `pointerDoubleClickMs`, in milliseconds. Plasma's `DoubleClickInterval`.
pub const DOUBLE_CLICK_MS_MIN: u16 = 100;

/// Inclusive upper bound of `pointerDoubleClickMs`; see [`DOUBLE_CLICK_MS_MIN`].
pub const DOUBLE_CLICK_MS_MAX: u16 = 2000;

/// Inclusive bounds of `keyboardRepeatDelayMs`, the hold time before a key repeats (KDE Plasma's
/// keyboard kcfg). Every reader clamps or validates against these, so they live here once.
pub const KEYBOARD_REPEAT_DELAY_MS_MIN: u16 = 100;
pub const KEYBOARD_REPEAT_DELAY_MS_MAX: u16 = 5000;
/// Inclusive bounds of `keyboardRepeatRate`, repeats per second. Wayland's `repeat_info` takes a
/// whole number, so the floor is 1, not a fraction.
pub const KEYBOARD_REPEAT_RATE_MIN: u16 = 1;
pub const KEYBOARD_REPEAT_RATE_MAX: u16 = 200;
/// Default `keyboardRepeatDelayMs` and `keyboardRepeatRate`: KDE Plasma's 600 ms and 25 per second.
pub const DEFAULT_KEYBOARD_REPEAT_DELAY_MS: u16 = 600;
pub const DEFAULT_KEYBOARD_REPEAT_RATE: u16 = 25;

/// Default `pointerDoubleClickMs`: Plasma's 400 ms.
pub const DEFAULT_DOUBLE_CLICK_MS: u16 = 400;

/// Longest `assistant.apiKey` the Settings field accepts, in characters.
pub const ASSISTANT_API_KEY_MAX_CHARS: usize = 200;

/// Validates `assistant.apiKey`. Empty is valid and means the built-in default key; otherwise the
/// value must start with `ark_`, contain no whitespace or control characters, and be at most
/// `ASSISTANT_API_KEY_MAX_CHARS` long. Returns the inline message, or `None` when valid.
#[must_use]
pub fn assistant_api_key_error(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        return None;
    }
    let shape_ok = value.starts_with("ark_")
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        && value.chars().count() <= ASSISTANT_API_KEY_MAX_CHARS;
    if shape_ok {
        None
    } else {
        Some("Use an ARK AI key: starts with ark_, no spaces, up to 200 characters")
    }
}

#[cfg(test)]
mod assistant_api_key_tests {
    use super::{ASSISTANT_API_KEY_MAX_CHARS, assistant_api_key_error};

    #[test]
    fn empty_and_ark_keys_are_valid() {
        assert_eq!(assistant_api_key_error(""), None);
        assert_eq!(assistant_api_key_error("ark_23bRexample"), None);
        let longest = format!("ark_{}", "a".repeat(ASSISTANT_API_KEY_MAX_CHARS - 4));
        assert_eq!(assistant_api_key_error(&longest), None);
    }

    #[test]
    fn wrong_prefix_spaces_controls_and_overlong_values_are_invalid() {
        assert!(assistant_api_key_error("sk_23bRexample").is_some());
        assert!(assistant_api_key_error("ARK_23bR").is_some());
        assert!(assistant_api_key_error("ark_23 bR").is_some());
        assert!(assistant_api_key_error("ark_23bR\t").is_some());
        assert!(assistant_api_key_error("ark_23bR\u{7}").is_some());
        let long = format!("ark_{}", "a".repeat(ASSISTANT_API_KEY_MAX_CHARS - 3));
        assert!(assistant_api_key_error(&long).is_some());
    }
}

#[cfg(test)]
mod text_reader_whitespace_tests {
    use super::{
        FullscreenScaling, SettingValue, SettingsSnapshot, fullscreen_scaling,
        screensaver_display_off_minutes,
    };

    fn with_text(key: &str, value: &str) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert(key.into(), SettingValue::Text(value.into()));
        snapshot
    }

    #[test]
    fn fullscreen_scaling_ignores_surrounding_whitespace() {
        assert_eq!(
            fullscreen_scaling(&with_text("fullscreenScaling", " integer ")),
            FullscreenScaling::Integer
        );
        assert_eq!(
            fullscreen_scaling(&with_text("fullscreenScaling", "fit\n")),
            FullscreenScaling::Fit
        );
        assert_eq!(
            fullscreen_scaling(&with_text("fullscreenScaling", "bogus")),
            FullscreenScaling::Stretch
        );
    }

    #[test]
    fn screensaver_ribbons_mode_ignores_surrounding_whitespace() {
        let mut snapshot = with_text("screensaverMode", " ribbons ");
        snapshot.values.insert(
            "screensaverAfterLockMinutes".into(),
            SettingValue::Integer(2),
        );
        snapshot.values.insert(
            "screensaverDisplayOffMinutes".into(),
            SettingValue::Integer(10),
        );
        assert_eq!(screensaver_display_off_minutes(&snapshot), 12);
    }
}
