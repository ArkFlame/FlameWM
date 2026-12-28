use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use flamewm_api::panels::PanelEdge;
use flamewm_api::settings::{AppearanceMode, SettingValue};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::storage::write_atomic_text;

/// Every action the shortcut registry can bind is persistable; this allowlist used to lag it,
/// so a file overriding e.g. `OpenTerminalSuper` was rejected as a whole.
const KNOWN_HOTKEYS: [&str; crate::shortcuts::ACTIONS.len()] = crate::shortcuts::ACTIONS;

mod product;
mod slots;
mod stable;
mod types;

pub use product::*;
pub use slots::*;
pub(crate) use stable::*;
pub use types::*;

impl ProductSettings {
    /// Every switch-group member resolved for readers: a member is its default while its group
    /// switch is off, its stored value while on. Stored values are untouched, so turning a switch
    /// off never loses data and turning it back on restores them. Idempotent.
    #[must_use]
    pub fn effective(&self) -> Self {
        self.effective_cow().into_owned()
    }

    /// [`effective`](Self::effective) without the copy when it would change nothing: borrowed unless
    /// some switch that is off guards a member holding a non-default value. Readers that run per
    /// event (key, pointer, volume) use this instead of cloning the whole struct each time. "Would
    /// change nothing" is judged on the typed values the stable table's `get` reports.
    #[must_use]
    pub fn effective_cow(&self) -> Cow<'_, Self> {
        let resets_needed = flamewm_api::settings_groups::SWITCH_GROUPS
            .iter()
            .any(|group| {
                !switch_is_on(self, group.switch) && switch_guards_custom_values(self, group.switch)
            });
        if !resets_needed {
            return Cow::Borrowed(self);
        }
        let defaults = default_settings();
        let mut effective = self.clone();
        for group in flamewm_api::settings_groups::SWITCH_GROUPS {
            if switch_is_on(self, group.switch) {
                continue;
            }
            for (member, _) in group.members {
                if let Some(row) = stable_setting(member) {
                    let reset = (row.set)(&mut effective, defaults, None, member);
                    debug_assert!(reset.is_ok(), "{member} resets to its default");
                }
            }
        }
        Cow::Owned(effective)
    }

    /// Effective Start menu style. A disabled toggle or the `none` style both mean no animation.
    #[must_use]
    pub fn start_animation_style(&self) -> AnimationStyle {
        gated_animation(self.start_animation_enabled, self.start_animation)
    }

    /// Effective minimize style. A disabled toggle or the `none` style both mean no animation.
    #[must_use]
    pub fn minimize_animation_style(&self) -> AnimationStyle {
        gated_animation(self.minimize_animation_enabled, self.minimize_animation)
    }

    /// Effective maximize style. A disabled toggle or the `none` style both mean no animation.
    #[must_use]
    pub fn maximize_animation_style(&self) -> AnimationStyle {
        gated_animation(self.maximize_animation_enabled, self.maximize_animation)
    }

    /// Effective window-open style. A disabled toggle or the `none` style both mean no animation.
    #[must_use]
    pub fn window_open_animation_style(&self) -> AnimationStyle {
        gated_animation(
            self.window_open_animation_enabled,
            self.window_open_animation,
        )
    }

    /// Taskbar backdrop from the shared surface policy. See [`Backdrop`] for the blur-to-radius mapping.
    #[must_use]
    pub fn taskbar_backdrop(&self) -> Backdrop {
        backdrop(self.surface_opacity, self.surface_blur_percent)
    }

    /// Typed screensaver policy. Ribbon width converts tenths of a pixel to `f32` pixels.
    #[must_use]
    pub fn screensaver(&self) -> ScreensaverSettings {
        ScreensaverSettings {
            mode: self.screensaver_mode,
            after_lock: Duration::from_secs(u64::from(self.screensaver_after_lock_minutes) * 60),
            num_ribbons: u8::try_from(self.screensaver_num_ribbons).unwrap_or(u8::MAX),
            ribbon_width_px: f32::from(self.screensaver_ribbon_width_tenths) / 10.0,
            span_monitors: self.screensaver_span_monitors,
            display_off_minutes: self.screensaver_display_off_minutes,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConfigStore {
    current: ProductSettings,
}

/// True when the boolean `switch` stored in `snapshot` is on. An absent or unknown switch is off.
fn switch_is_on(snapshot: &ProductSettings, switch: &str) -> bool {
    stable_setting(switch).is_some_and(|row| (row.get)(snapshot) == SettingValue::Boolean(true))
}

/// True when `switch` is a group switch and one of its members holds a non-default stored value.
fn switch_guards_custom_values(snapshot: &ProductSettings, switch: &str) -> bool {
    let defaults = default_settings();
    flamewm_api::settings_groups::SWITCH_GROUPS
        .iter()
        .find(|group| group.switch == switch)
        .is_some_and(|group| {
            group.members.iter().any(|(member, _)| {
                stable_setting(member).is_some_and(|row| (row.get)(snapshot) != (row.get)(defaults))
            })
        })
}

impl ConfigStore {
    #[must_use]
    pub fn current(&self) -> &ProductSettings {
        &self.current
    }

    pub fn apply_snapshot(&mut self, snapshot: ProductSettings) -> FlameResult<()> {
        snapshot.validate()?;
        if snapshot.revision <= self.current.revision {
            return Err(FlameError::new(
                ErrorCode::StaleRevision,
                "settings revision is stale",
            ));
        }
        self.current = snapshot;
        Ok(())
    }

    /// Adopts persisted per-output scales without moving the settings revision.
    pub fn adopt_scales(&mut self, snapshot: &ProductSettings) {
        self.current
            .per_output_scale
            .clone_from(&snapshot.per_output_scale);
    }

    /// Adopts persisted panel edges without moving the settings revision.
    pub fn adopt_panel_edges(&mut self, snapshot: &ProductSettings) {
        self.current.panel_edges.clone_from(&snapshot.panel_edges);
    }

    /// Linux-first tmp+fsync+rename persistence matching the native `ConfigStore` contract.
    pub fn persist(path: &Path, snapshot: &ProductSettings) -> FlameResult<()> {
        snapshot.validate()?;
        if path.as_os_str().is_empty() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "settings persistence path is empty",
            ));
        }
        write_atomic_text(path, &Self::serialize(snapshot)).map_err(FlameError::io)
    }
}

/// Accepts an IANA zone name such as `Europe/Berlin` or `UTC`: ASCII letters, digits, `_`, `+`,
/// `-`, `/`, no leading `/` or `.`, no `..`, at most 64 bytes. Existence is checked separately.
#[must_use]
pub fn is_valid_time_zone_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('/')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-' | b'/'))
}

fn resolve<T: Slot>(value: Option<&SettingValue>, default: &T, key: &str) -> FlameResult<T> {
    value.map_or_else(|| Ok(default.clone()), |value| T::from_value(value, key))
}

fn wire_text(value: &SettingValue, flag: bool) -> String {
    match value {
        SettingValue::Text(text) => text.clone(),
        SettingValue::Boolean(on) if flag => u8::from(*on).to_string(),
        SettingValue::Boolean(on) => on.to_string(),
        SettingValue::Percent(percent) => percent.to_string(),
        SettingValue::Integer(number) => number.to_string(),
        SettingValue::Rgb(rgb) => rgb.to_string(),
    }
}

fn parse<T: std::str::FromStr>(value: &str, name: &str) -> FlameResult<T> {
    value
        .parse::<T>()
        .map_err(|_| FlameError::new(ErrorCode::InvalidArgument, format!("bad {name}")))
}

fn parse_panel_edge(value: &str) -> Option<PanelEdge> {
    match value {
        "bottom" => Some(PanelEdge::Bottom),
        "top" => Some(PanelEdge::Top),
        "left" => Some(PanelEdge::Left),
        "right" => Some(PanelEdge::Right),
        _ => None,
    }
}

fn legacy_wallpaper_mode(snapshot: &ProductSettings) -> BackgroundMode {
    if snapshot.wallpaper.is_empty() {
        BackgroundMode::Default
    } else {
        BackgroundMode::Custom
    }
}

/// Lock mode implied by saved values alone: a saved path means custom, a non-default colour
/// means solid, and otherwise the bundled image.
fn legacy_lock_background_mode(snapshot: &ProductSettings) -> BackgroundMode {
    if !snapshot.lock_background_image.is_empty() {
        BackgroundMode::Custom
    } else if snapshot.lock_background_color != default_settings().lock_background_color {
        BackgroundMode::Solid
    } else {
        BackgroundMode::Default
    }
}

fn is_stable_key(key: &str) -> bool {
    key == "revision"
        || stable_setting(key).is_some()
        || key.starts_with("scale.")
        || key.starts_with("panel.edge.")
        || key.starts_with("hotkey.")
}

fn invalid<T>(message: &'static str) -> FlameResult<T> {
    Err(FlameError::new(ErrorCode::InvalidArgument, message))
}

fn invalid_owned<T>(message: String) -> FlameResult<T> {
    Err(FlameError::new(ErrorCode::InvalidArgument, message))
}

pub mod icon_theme;
mod load;
pub use load::{LoadOutcome, load_settings};
mod persist;
mod product_validate;
mod render_backend_migrate;
use render_backend_migrate::migrate_legacy_acceleration;
mod snapshot_parse;
mod snapshot_serialize;
mod validate;
use validate::*;

#[cfg(not(test))]
pub(crate) use persist::cleanup_own_temps;
pub(crate) use persist::{PersistOutcome, degraded_notice, persist_settings};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod load_tests;

#[cfg(test)]
mod glass_settings_tests;

#[cfg(test)]
mod accent_custom_tests;
#[cfg(test)]
mod accessibility_night_tests;
#[cfg(test)]
mod dock_settings_tests;
#[cfg(test)]
mod backend_matrix_tests;
#[cfg(test)]
mod edge_hot_corner_tests;
#[cfg(test)]
mod effective_cow_tests;
#[cfg(test)]
mod shake_settings_tests;
#[cfg(test)]
mod switch_contract_tests;
#[cfg(test)]
mod switch_group_tests;
#[cfg(test)]
mod switch_migration_tests;
#[cfg(test)]
mod switcher_all_workspaces_settings_tests;
#[cfg(test)]
mod taskbar_middle_click_settings_tests;
#[cfg(test)]
mod taskbar_tasks_all_screens_settings_tests;
#[cfg(test)]
mod usage_settings_tests;
#[cfg(test)]
mod weather_tint_settings_tests;
#[cfg(test)]
mod workspace_osd_settings_tests;
#[cfg(test)]
mod workspace_wrap_settings_tests;

#[cfg(test)]
mod outline_default_tests {
    use super::ProductSettings;

    #[test]
    fn outline_colors_default_to_neutral_gray_without_changing_outline_policy() {
        let defaults = ProductSettings::default();
        assert_eq!(defaults.surface_outline_color, "#999999");
        assert_eq!(defaults.window_outline_color, "#999999");
        assert_eq!(defaults.surface_outline_opacity, 50);
        assert_eq!(defaults.surface_outline_width, 1);
        assert!(!defaults.custom_window_outline);
        assert_eq!(defaults.window_outline_opacity, 50);
        assert_eq!(defaults.window_outline_width, 1);
        assert!(defaults.outlines);
    }
}

/// Pointer controls: the schema bounds for `pointerSpeed` and the `pointerRawInput` default.
#[cfg(test)]
mod pointer_tests {
    use super::{ConfigStore, ProductSettings};
    use flamewm_api::ErrorCode;

    fn load(text: &str) -> ProductSettings {
        ConfigStore::default()
            .parse_snapshot(text)
            .expect("valid pointer settings")
    }

    fn rejected(line: &str) -> bool {
        ConfigStore::default()
            .parse_snapshot(&format!("revision=2\n{line}\n"))
            .is_err_and(|error| error.code == ErrorCode::InvalidArgument)
    }

    #[test]
    fn defaults_use_neutral_speed_and_adaptive_acceleration() {
        let defaults = ProductSettings::default();
        assert_eq!(defaults.pointer_speed, 0);
        assert!(!defaults.pointer_raw_input);
        assert!(defaults.pointer_tap_to_click);
        assert!(defaults.pointer_two_finger_scroll);
        assert!(!defaults.pointer_disable_while_typing);
        assert_eq!(defaults.pointer_scroll_speed, 100);
        assert_eq!(defaults.pointer_double_click_ms, 400);
        // Every default is optional: the default file keeps its existing byte-for-byte shape.
        let text = ConfigStore::serialize(&defaults);
        assert!(!text.contains("pointerSpeed"), "{text}");
        assert!(!text.contains("pointerRawInput"), "{text}");
        assert!(!text.contains("pointerScrollSpeed"), "{text}");
    }

    #[test]
    fn a_file_without_pointer_keys_takes_the_new_defaults() {
        // The existing user's file has no pointer keys, so it reads the shipped defaults.
        let parsed = load("revision=1170\ncursorCustom=true\n");
        assert_eq!(parsed.pointer_speed, 0);
        assert!(!parsed.pointer_raw_input);
    }

    #[test]
    fn explicit_values_survive_the_new_defaults() {
        let parsed = load("revision=2\npointerSpeed=-20\npointerRawInput=true\n");
        assert_eq!(parsed.pointer_speed, -20);
        assert!(parsed.pointer_raw_input);
    }

    #[test]
    fn the_new_touchpad_and_click_keys_parse_and_reject_bad_values() {
        let parsed = load(
            "revision=2\npointerNaturalScroll=true\npointerLeftHanded=true\n\
             pointerMiddleEmulation=true\npointerTapToClick=false\n\
             pointerTwoFingerScroll=false\npointerDisableWhileTyping=true\n\
             pointerScrollSpeed=300\npointerDoubleClickMs=600\n",
        );
        assert!(parsed.pointer_natural_scroll);
        assert!(parsed.pointer_left_handed);
        assert!(parsed.pointer_middle_emulation);
        assert!(!parsed.pointer_tap_to_click);
        assert!(!parsed.pointer_two_finger_scroll);
        assert!(parsed.pointer_disable_while_typing);
        assert_eq!(parsed.pointer_scroll_speed, 300);
        assert_eq!(parsed.pointer_double_click_ms, 600);
        assert_eq!(load(&ConfigStore::serialize(&parsed)), parsed);
        assert!(rejected("pointerScrollSpeed=9"), "below 10 percent");
        assert!(rejected("pointerScrollSpeed=2001"), "above 2000 percent");
        assert!(rejected("pointerDoubleClickMs=99"), "below 100 ms");
        assert!(rejected("pointerDoubleClickMs=2001"), "above 2000 ms");
        assert!(rejected("pointerTapToClick=sometimes"));
    }

    #[test]
    fn the_documented_range_is_accepted_and_out_of_range_percents_are_rejected() {
        for speed in -100..=100 {
            let parsed = load(&format!("revision=2\npointerSpeed={speed}\n"));
            assert_eq!(parsed.pointer_speed, speed, "pointerSpeed={speed}");
        }
        assert!(rejected("pointerSpeed=-101"), "-101 is below the range");
        assert!(rejected("pointerSpeed=101"), "101 is above the range");
        assert!(rejected("pointerSpeed=-1000"));
        assert!(rejected("pointerSpeed=1000"));
        // The bounds themselves are inclusive.
        assert_eq!(load("revision=2\npointerSpeed=-100\n").pointer_speed, -100);
        assert_eq!(load("revision=2\npointerSpeed=100\n").pointer_speed, 100);
    }

    #[test]
    fn raw_input_both_spellings_parse() {
        assert!(load("revision=2\npointerRawInput=true\n").pointer_raw_input);
        assert!(!load("revision=2\npointerRawInput=false\n").pointer_raw_input);
    }

    #[test]
    fn both_keys_round_trip_and_write_only_when_set() {
        let parsed = load("revision=2\npointerSpeed=-50\npointerRawInput=true\n");
        let text = ConfigStore::serialize(&parsed);
        assert!(text.contains("pointerSpeed=-50\n"), "{text}");
        assert!(text.contains("pointerRawInput=true\n"), "{text}");
        assert_eq!(load(&text), parsed);
    }

    #[test]
    fn fractional_and_non_numeric_values_are_rejected() {
        assert!(rejected("pointerSpeed=0.5"));
        assert!(rejected("pointerSpeed=fast"));
        assert!(rejected("pointerRawInput=maybe"));
    }
}
