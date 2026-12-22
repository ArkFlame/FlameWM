//! Pointer and keyboard aids read from settings: sticky keys, shake-to-locate with the cursor size it
//! restores, and the `hotCorner.*` actions. One reader serves the startup settings file and the live
//! bus snapshot, so both read the same keys with the same defaults.

use flamewm_api::settings::{
    POINTER_SPEED_MAX, POINTER_SPEED_MIN, SettingValue, SettingsSnapshot, setting_bool,
};
use flamewm_api::settings_groups::effective_value;
use flamewm_platform::settings::{HotCornerAction, ProductSettings};
use flamewm_window_core::hot_corner::hot_corners_from_snapshot;

use crate::state::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Aids {
    pub sticky_keys: bool,
    pub shake_to_locate: bool,
    /// `workspaceWrap`: directional workspace shortcuts wrap at the grid edges (default on).
    pub workspace_wrap: bool,
    /// `hotCorner.*` in top-left, top-right, bottom-left, bottom-right order.
    pub hot_corners: [HotCornerAction; 4],
    /// `pointerSpeed` (percent) and `pointerRawInput`, applied to every libinput pointer.
    pub pointer: (i8, bool),
}

impl Aids {
    pub(crate) fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        // Group members resolve through their switch (`cursorCustom`), as the startup read does
        // through `ProductSettings::effective()`. A raw read here would disagree with startup.
        let speed = match effective_value(snapshot, "pointerSpeed") {
            Some(SettingValue::Integer(value)) => value,
            _ => 0,
        }
        .clamp(i64::from(POINTER_SPEED_MIN), i64::from(POINTER_SPEED_MAX));
        let raw_input = matches!(
            effective_value(snapshot, "pointerRawInput"),
            Some(SettingValue::Boolean(true))
        );
        Self {
            sticky_keys: setting_bool(snapshot, "stickyKeys", false),
            shake_to_locate: setting_bool(snapshot, "shakeToLocate", false),
            workspace_wrap: setting_bool(snapshot, "workspaceWrap", true),
            hot_corners: hot_corners_from_snapshot(snapshot),
            pointer: (i8::try_from(speed).unwrap_or(0), raw_input),
        }
    }

    pub(crate) fn from_settings(settings: &ProductSettings) -> Self {
        Self {
            sticky_keys: settings.sticky_keys,
            shake_to_locate: settings.shake_to_locate,
            workspace_wrap: settings.workspace_wrap,
            hot_corners: [
                settings.hot_corner_top_left,
                settings.hot_corner_top_right,
                settings.hot_corner_bottom_left,
                settings.hot_corner_bottom_right,
            ],
            pointer: (settings.pointer_speed, settings.pointer_raw_input),
        }
    }

    /// Startup values: the saved settings file, or the product defaults when none is readable.
    pub(crate) fn saved() -> Self {
        match crate::control::startup_settings() {
            Some(settings) => Self::from_settings(&settings.effective()),
            None => Self::from_settings(&ProductSettings::default()),
        }
    }
}

impl State {
    /// Applies one set of aids. Cheap enough for every settings sync: each part keeps its state
    /// when its value has not changed.
    pub(crate) fn apply_aids(&mut self, aids: Aids) {
        self.sticky.set_enabled(aids.sticky_keys);
        self.shake_configure(aids.shake_to_locate);
        self.workspace_wrap = aids.workspace_wrap;
        self.hot_corners_configure(aids.hot_corners);
        self.pointer_controls = aids.pointer;
    }
}
