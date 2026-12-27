//! Pointer and keyboard aids read from settings: sticky keys, shake-to-locate with the cursor size it
//! restores, and the `hotCorner.*` actions. One reader serves the startup settings file and the live
//! bus snapshot, so both read the same keys with the same defaults.

use flamewm_api::pointer_controls::PointerControls;
use flamewm_api::settings::{SettingsSnapshot, setting_bool};
use flamewm_platform::settings::{DockPosition, HotCornerAction, ProductSettings};
use flamewm_window_core::desktop_edge::DragEdge;
use flamewm_window_core::hot_corner::hot_corners_from_snapshot;
use flamewm_window_core::pointer_edge::PointerEdgeSettings;

use crate::state::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Aids {
    pub sticky_keys: bool,
    pub shake_to_locate: bool,
    /// `workspaceWrap`: directional workspace shortcuts wrap at the grid edges (default on).
    pub workspace_wrap: bool,
    /// `hotCorner.*` in top-left, top-right, bottom-left, bottom-right order.
    pub hot_corners: [HotCornerAction; 4],
    /// Pointer device and click behaviour, applied to every libinput pointer and the click logic.
    pub pointer: PointerControls,
    /// `desktopEdge.*`: pointer push onto an outer edge switches desktop.
    pub pointer_edge: PointerEdgeSettings,
}

/// The pointer-edge settings of a parsed settings file. The dock reveal side follows the same
/// `dock.enabled` and `dock.autoHide` rule as [`PointerEdgeSettings::from_snapshot`].
pub(crate) fn pointer_edge_from_settings(settings: &ProductSettings) -> PointerEdgeSettings {
    PointerEdgeSettings {
        enabled: settings.desktop_edge_pointer_switch,
        delay_ms: u64::from(settings.desktop_edge_delay_ms),
        reveal: (settings.dock_enabled && settings.dock_auto_hide).then_some({
            match settings.dock_position {
                DockPosition::Top => DragEdge::Top,
                DockPosition::Left => DragEdge::Left,
                DockPosition::Right => DragEdge::Right,
                DockPosition::Bottom => DragEdge::Bottom,
            }
        }),
    }
}

/// The pointer controls of a parsed settings file. The effective view already resolves each group
/// member through its switch, so this matches [`PointerControls::from_snapshot`].
pub(crate) fn pointer_from_settings(settings: &ProductSettings) -> PointerControls {
    PointerControls {
        speed: settings.pointer_speed,
        raw_input: settings.pointer_raw_input,
        natural_scroll: settings.pointer_natural_scroll,
        left_handed: settings.pointer_left_handed,
        middle_emulation: settings.pointer_middle_emulation,
        tap_to_click: settings.pointer_tap_to_click,
        two_finger_scroll: settings.pointer_two_finger_scroll,
        disable_while_typing: settings.pointer_disable_while_typing,
        scroll_speed: settings.pointer_scroll_speed,
        double_click_ms: settings.pointer_double_click_ms,
    }
}

impl Aids {
    pub(crate) fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        Self {
            sticky_keys: setting_bool(snapshot, "stickyKeys", false),
            shake_to_locate: setting_bool(snapshot, "shakeToLocate", false),
            workspace_wrap: setting_bool(snapshot, "workspaceWrap", true),
            hot_corners: hot_corners_from_snapshot(snapshot),
            pointer: PointerControls::from_snapshot(snapshot),
            pointer_edge: PointerEdgeSettings::from_snapshot(snapshot),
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
            pointer: pointer_from_settings(settings),
            pointer_edge: pointer_edge_from_settings(settings),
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
        self.desktop_edge.configure_pointer_edge(aids.pointer_edge);
    }
}
