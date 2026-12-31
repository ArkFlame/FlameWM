//! Live WM copies of window-behaviour settings, refreshed at the settings sync point.
//!
//! Missing or non-boolean values keep the defaults from `flamewm-platform` settings.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use flamewm_api::settings::{SettingValue, SettingsSnapshot, setting_bool};
use flamewm_platform::settings::HotCornerAction;
use flamewm_window_core::dock_reserve::{ReserveEdge, dock_reserve_from_snapshot};
use flamewm_window_core::hot_corner::{Corner, corner_index, hot_corners_from_snapshot};

const DEFAULT_SNAP_PREVIEW_ENABLED: bool = true;
const DEFAULT_FOCUS_FOLLOWS_MOUSE: bool = false;
/// XP style: moves and resizes show an outline and apply the real geometry on release.
const DEFAULT_SHOW_CONTENT_WHILE_DRAGGING: bool = false;
/// `titlebars`: Server decoration draws the Flame titlebar band.
const DEFAULT_TITLEBARS: bool = true;
/// `windowShadows`: cached frame shadows behind floating normal/utility windows.
// OFF BY DEFAULT, AND IT STAYS OFF (owner order, #454). Agents are FORBIDDEN to turn window
// shadows on by default, here or anywhere else. Only the owner may change this.
const DEFAULT_WINDOW_SHADOWS: bool = false;
/// `taskbarActivities`: the shell shows running windows, so they may be minimized.
const DEFAULT_TASKBAR_ACTIVITIES: bool = true;
const DEFAULT_WINDOW_MARGIN: u32 = 2;
const MAX_WINDOW_MARGIN: u32 = 32;

/// `edgeSnap.enabled`: pointer edge and corner zones produce snap targets.
const DEFAULT_EDGE_SNAP_ENABLED: bool = true;
/// `edgeSnap.thresholdPx` default; the valid range is 4..=64 (see `flamewm-platform` settings).
const DEFAULT_EDGE_SNAP_THRESHOLD_PX: i32 = flamewm_window_core::EDGE_THRESHOLD;

/// `hotCorner.*` actions in top-left, top-right, bottom-left, bottom-right order.
static HOT_CORNERS: std::sync::Mutex<[HotCornerAction; 4]> =
    std::sync::Mutex::new([HotCornerAction::None; 4]);

/// `dock.*`: the edge and thickness the Dock cuts from the work area; `None` while it is hidden.
static DOCK_RESERVE: std::sync::Mutex<Option<(ReserveEdge, i32)>> = std::sync::Mutex::new(None);

/// True when any `hotCorner.*` has an action. Derived from `HOT_CORNERS` at sync time so the
/// per-turn gate reads one atomic instead of locking and scanning the array.
static HOT_CORNERS_ENABLED: AtomicBool = AtomicBool::new(false);

static SNAP_PREVIEW_ENABLED: AtomicBool = AtomicBool::new(DEFAULT_SNAP_PREVIEW_ENABLED);
static EDGE_SNAP_ENABLED: AtomicBool = AtomicBool::new(DEFAULT_EDGE_SNAP_ENABLED);
static SWITCH_WORKSPACE_ON_EDGE_DRAG: AtomicBool = AtomicBool::new(false);
static EDGE_SNAP_THRESHOLD_PX: AtomicU32 = AtomicU32::new(DEFAULT_EDGE_SNAP_THRESHOLD_PX as u32);
static FOCUS_FOLLOWS_MOUSE: AtomicBool = AtomicBool::new(DEFAULT_FOCUS_FOLLOWS_MOUSE);
static SHOW_CONTENT_WHILE_DRAGGING: AtomicBool =
    AtomicBool::new(DEFAULT_SHOW_CONTENT_WHILE_DRAGGING);
static TITLEBARS: AtomicBool = AtomicBool::new(DEFAULT_TITLEBARS);
static WINDOW_SHADOWS: AtomicBool = AtomicBool::new(DEFAULT_WINDOW_SHADOWS);
static TASKBAR_ACTIVITIES: AtomicBool = AtomicBool::new(DEFAULT_TASKBAR_ACTIVITIES);
/// `shareWallpaper`: one wallpaper spans the outputs instead of one copy per output.
static SHARE_WALLPAPER: AtomicBool = AtomicBool::new(false);
/// Live `accent` packed as `0x00RRGGBB`.
static ACCENT_RGB: AtomicU32 = AtomicU32::new(flamewm_api::settings::DEFAULT_ACCENT_RGB);
static WINDOW_MARGIN: AtomicU32 = AtomicU32::new(DEFAULT_WINDOW_MARGIN);
/// Shared `audioRaiseMaximum`: false until a snapshot says otherwise, matching the shell default.
static AUDIO_RAISE_MAXIMUM: AtomicBool = AtomicBool::new(false);
/// `stickyKeys`: modifier latch for shortcut matching. Off by default, so the key path is unchanged.
static STICKY_KEYS: AtomicBool = AtomicBool::new(false);

/// `workspaceWrap`: directional workspace shortcuts wrap at the grid edges (default on).
const DEFAULT_WORKSPACE_WRAP: bool = true;
static WORKSPACE_WRAP: AtomicBool = AtomicBool::new(DEFAULT_WORKSPACE_WRAP);

/// Live `stickyKeys` switch read on every key record.
pub(crate) fn sticky_keys_enabled() -> bool {
    STICKY_KEYS.load(Ordering::Relaxed)
}

/// Live `workspaceWrap` switch read on every directional workspace shortcut.
pub(crate) fn workspace_wrap() -> bool {
    WORKSPACE_WRAP.load(Ordering::Relaxed)
}

/// `switcherAllWorkspaces`: Alt+Tab lists the windows of every workspace. Off by default.
static SWITCHER_ALL_WORKSPACES: AtomicBool = AtomicBool::new(false);

/// Live `switcherAllWorkspaces`: true lists windows of every workspace in the switcher.
pub(crate) fn switcher_all_workspaces() -> bool {
    SWITCHER_ALL_WORKSPACES.load(Ordering::Relaxed)
}

pub(crate) fn switch_workspace_on_edge_drag() -> bool {
    SWITCH_WORKSPACE_ON_EDGE_DRAG.load(Ordering::Relaxed)
}

/// `shakeToLocate`: a pointer shake enlarges the cursor. Off by default, so no motion feed.
static SHAKE_TO_LOCATE: AtomicBool = AtomicBool::new(false);
/// `cursorSize` nominal pixels, the size restored after a shake enlarges the cursor.
static CURSOR_SIZE: AtomicU32 = AtomicU32::new(24);

/// Live `shakeToLocate` switch read on every raw motion record.
pub(crate) fn shake_to_locate_enabled() -> bool {
    SHAKE_TO_LOCATE.load(Ordering::Relaxed)
}

/// Live nominal cursor size, in pixels.
pub(crate) fn cursor_size() -> u32 {
    CURSOR_SIZE.load(Ordering::Relaxed)
}

/// Live volume cap for the media keys, from the shared "raise maximum volume" value.
pub(crate) fn volume_cap_percent() -> u8 {
    flamewm_platform::system::volume_cap_percent(AUDIO_RAISE_MAXIMUM.load(Ordering::Relaxed))
}

const fn pack_rgb((r, g, b): (u8, u8, u8)) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

/// Pure mapping from a settings snapshot to `(snapPreviewEnabled, focusFollowsMouse)`.
fn window_behaviour_from_snapshot(snapshot: &SettingsSnapshot) -> (bool, bool) {
    (
        setting_bool(snapshot, "snapPreviewEnabled", DEFAULT_SNAP_PREVIEW_ENABLED),
        setting_bool(snapshot, "focusFollowsMouse", DEFAULT_FOCUS_FOLLOWS_MOUSE),
    )
}

/// Pure mapping from a settings snapshot to `switcherAllWorkspaces`: only an explicit `true` widens
/// the switcher to every workspace.
fn switcher_all_workspaces_from_snapshot(snapshot: &SettingsSnapshot) -> bool {
    setting_bool(snapshot, "switcherAllWorkspaces", false)
}

fn switch_workspace_on_edge_drag_from_snapshot(snapshot: &SettingsSnapshot) -> bool {
    setting_bool(snapshot, "switchWorkspaceOnEdgeDrag", true)
}

/// Pure mapping from a settings snapshot to `showContentWhileDragging`.
fn show_content_from_snapshot(snapshot: &SettingsSnapshot) -> bool {
    setting_bool(
        snapshot,
        "showContentWhileDragging",
        DEFAULT_SHOW_CONTENT_WHILE_DRAGGING,
    )
}

/// Pure mapping from a settings snapshot to the `defaultTerminal` override; empty when unset.
fn terminal_from_snapshot(snapshot: &SettingsSnapshot) -> String {
    match snapshot.values.get("defaultTerminal") {
        Some(SettingValue::Text(value)) => value.clone(),
        _ => String::new(),
    }
}

/// Pure mapping from a settings snapshot to the `accent` colour. Accepts `#RRGGBB` and bare
/// `RRGGBB`, the same forms the shell accepts; invalid or missing values keep the neutral default.
fn accent_from_snapshot(snapshot: &SettingsSnapshot) -> (u8, u8, u8) {
    let rgb = flamewm_api::settings::accent_rgb(snapshot);
    ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Pure mapping from a settings snapshot to `(edgeSnap.enabled, edgeSnap.thresholdPx)`. An
/// out-of-range or ill-typed threshold keeps the default, matching `ProductSettings` validation.
fn edge_snap_from_snapshot(snapshot: &SettingsSnapshot) -> (bool, i32) {
    let threshold = match snapshot.values.get("edgeSnap.thresholdPx") {
        Some(SettingValue::Integer(value)) if (4..=64).contains(value) => *value as i32,
        _ => DEFAULT_EDGE_SNAP_THRESHOLD_PX,
    };
    (
        setting_bool(snapshot, "edgeSnap.enabled", DEFAULT_EDGE_SNAP_ENABLED),
        threshold,
    )
}

/// Snap target for a pointer at `pointer`, honouring `edgeSnap.enabled` and `thresholdPx`.
#[must_use]
pub(crate) fn snap_target_in_output(
    pointer: flamewm_api::Point,
    output: flamewm_api::Rect,
    work: flamewm_api::Rect,
) -> flamewm_window_core::SnapTarget {
    if !EDGE_SNAP_ENABLED.load(Ordering::Relaxed) {
        return flamewm_window_core::SnapTarget::None;
    }
    let edge = EDGE_SNAP_THRESHOLD_PX.load(Ordering::Relaxed) as i32;
    flamewm_window_core::snap_target_in_output_with(pointer, output, work, edge)
}

/// Action configured for `corner`.
pub(crate) fn hot_corner_action(corner: Corner) -> HotCornerAction {
    HOT_CORNERS.lock().map_or(HotCornerAction::None, |actions| {
        actions[corner_index(corner)]
    })
}

/// True when any corner has an action, so the WM must receive root pointer motion.
pub(crate) fn hot_corners_enabled() -> bool {
    HOT_CORNERS_ENABLED.load(Ordering::Relaxed)
}

/// Pure mapping from a settings snapshot to `windowShadows`; missing or ill-typed keeps off.
fn window_shadows_from_snapshot(snapshot: &SettingsSnapshot) -> bool {
    setting_bool(snapshot, "windowShadows", DEFAULT_WINDOW_SHADOWS)
}

fn window_margin_from_snapshot(snapshot: &SettingsSnapshot) -> u32 {
    match snapshot.values.get("windowMargin") {
        Some(SettingValue::Integer(value)) => u32::try_from(*value)
            .ok()
            .filter(|margin| *margin <= MAX_WINDOW_MARGIN)
            .unwrap_or(DEFAULT_WINDOW_MARGIN),
        _ => DEFAULT_WINDOW_MARGIN,
    }
}

/// Called from the single settings sync point on the WM thread.
pub(crate) fn sync(snapshot: &SettingsSnapshot) {
    let (snap_preview, focus_follows_mouse) = window_behaviour_from_snapshot(snapshot);
    SNAP_PREVIEW_ENABLED.store(snap_preview, Ordering::Relaxed);
    let (edge_snap, edge_threshold) = edge_snap_from_snapshot(snapshot);
    EDGE_SNAP_ENABLED.store(edge_snap, Ordering::Relaxed);
    EDGE_SNAP_THRESHOLD_PX.store(edge_threshold as u32, Ordering::Relaxed);
    if let Ok(mut actions) = HOT_CORNERS.lock() {
        *actions = hot_corners_from_snapshot(snapshot);
        HOT_CORNERS_ENABLED.store(
            actions
                .iter()
                .any(|action| *action != HotCornerAction::None),
            Ordering::Relaxed,
        );
    }
    if let Ok(mut reserve) = DOCK_RESERVE.lock() {
        *reserve = dock_reserve_from_snapshot(snapshot);
    }
    FOCUS_FOLLOWS_MOUSE.store(focus_follows_mouse, Ordering::Relaxed);
    SHOW_CONTENT_WHILE_DRAGGING.store(show_content_from_snapshot(snapshot), Ordering::Relaxed);
    TITLEBARS.store(
        setting_bool(snapshot, "titlebars", DEFAULT_TITLEBARS),
        Ordering::Relaxed,
    );
    WINDOW_SHADOWS.store(window_shadows_from_snapshot(snapshot), Ordering::Relaxed);
    TASKBAR_ACTIVITIES.store(
        setting_bool(snapshot, "taskbarActivities", DEFAULT_TASKBAR_ACTIVITIES),
        Ordering::Relaxed,
    );
    SHARE_WALLPAPER.store(
        setting_bool(snapshot, "shareWallpaper", false),
        Ordering::Relaxed,
    );
    ACCENT_RGB.store(pack_rgb(accent_from_snapshot(snapshot)), Ordering::Relaxed);
    WINDOW_MARGIN.store(window_margin_from_snapshot(snapshot), Ordering::Relaxed);
    AUDIO_RAISE_MAXIMUM.store(
        setting_bool(
            snapshot,
            flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY,
            false,
        ),
        Ordering::Relaxed,
    );
    STICKY_KEYS.store(
        setting_bool(snapshot, "stickyKeys", false),
        Ordering::Relaxed,
    );
    WORKSPACE_WRAP.store(
        setting_bool(snapshot, "workspaceWrap", DEFAULT_WORKSPACE_WRAP),
        Ordering::Relaxed,
    );
    SWITCHER_ALL_WORKSPACES.store(
        switcher_all_workspaces_from_snapshot(snapshot),
        Ordering::Relaxed,
    );
    SWITCH_WORKSPACE_ON_EDGE_DRAG.store(
        switch_workspace_on_edge_drag_from_snapshot(snapshot),
        Ordering::Relaxed,
    );
    SHAKE_TO_LOCATE.store(
        setting_bool(snapshot, "shakeToLocate", false),
        Ordering::Relaxed,
    );
    CURSOR_SIZE.store(
        flamewm_api::settings::cursor_size_px(snapshot),
        Ordering::Relaxed,
    );
    flamewm_render_x11::apply_render_backend_setting(snapshot);
    flamewm_applications::terminal::set_configured_terminal(&terminal_from_snapshot(snapshot));
}

/// Live system accent as `(r, g, b)`; neutral default before the first snapshot.
pub(crate) fn accent_rgb() -> (u8, u8, u8) {
    let packed = ACCENT_RGB.load(Ordering::Relaxed);
    ((packed >> 16) as u8, (packed >> 8) as u8, packed as u8)
}

pub(crate) fn window_margin() -> i32 {
    WINDOW_MARGIN.load(Ordering::Relaxed) as i32
}

pub(crate) fn snap_preview_enabled() -> bool {
    SNAP_PREVIEW_ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn focus_follows_mouse() -> bool {
    FOCUS_FOLLOWS_MOUSE.load(Ordering::Relaxed)
}

/// `shareWallpaper` (default `false`): whether the desktop shares one wallpaper over all outputs.
pub(crate) fn share_wallpaper() -> bool {
    SHARE_WALLPAPER.load(Ordering::Relaxed)
}

/// `false` (default) draws an outline during interactive move/resize.
pub(crate) fn show_content_while_dragging() -> bool {
    SHOW_CONTENT_WHILE_DRAGGING.load(Ordering::Relaxed)
}

/// `titlebars` (default `true`): Server frames include the titlebar band.
pub(crate) fn titlebars() -> bool {
    TITLEBARS.load(Ordering::Relaxed)
}

/// `windowShadows` (default `false`): floating windows cast a cached shadow.
pub(crate) fn window_shadows() -> bool {
    WINDOW_SHADOWS.load(Ordering::Relaxed)
}

/// `taskbarActivities` (default `true`): the shell lists running windows, so minimize is allowed.
pub(crate) fn dock_reserve() -> Option<(ReserveEdge, i32)> {
    DOCK_RESERVE.lock().ok().and_then(|reserve| *reserve)
}

pub(crate) fn taskbar_activities() -> bool {
    TASKBAR_ACTIVITIES.load(Ordering::Relaxed)
}

#[cfg(test)]
mod switcher_all_workspaces_tests {
    use super::*;

    // OBSERVABLE: the X11 switcher stays on the current workspace unless the setting is an explicit
    // true; a missing or ill-typed value keeps the default (off).
    #[test]
    fn switcher_all_workspaces_is_off_unless_explicitly_true() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert!(!switcher_all_workspaces_from_snapshot(&snapshot));
        snapshot.values.insert(
            "switcherAllWorkspaces".into(),
            SettingValue::Text("true".into()),
        );
        assert!(!switcher_all_workspaces_from_snapshot(&snapshot));
        snapshot
            .values
            .insert("switcherAllWorkspaces".into(), SettingValue::Boolean(false));
        assert!(!switcher_all_workspaces_from_snapshot(&snapshot));
        snapshot
            .values
            .insert("switcherAllWorkspaces".into(), SettingValue::Boolean(true));
        assert!(switcher_all_workspaces_from_snapshot(&snapshot));
    }
}

#[cfg(test)]
mod switch_workspace_edge_drag_tests {
    use super::*;

    #[test]
    fn switch_workspace_on_edge_drag_defaults_on_and_a_boolean_overrides_it() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert!(switch_workspace_on_edge_drag_from_snapshot(&snapshot));
        snapshot.values.insert(
            "switchWorkspaceOnEdgeDrag".into(),
            SettingValue::Text("false".into()),
        );
        assert!(switch_workspace_on_edge_drag_from_snapshot(&snapshot));
        snapshot.values.insert(
            "switchWorkspaceOnEdgeDrag".into(),
            SettingValue::Boolean(false),
        );
        assert!(!switch_workspace_on_edge_drag_from_snapshot(&snapshot));
    }
}

#[cfg(test)]
mod hot_corner_settings_tests {
    use super::*;

    #[test]
    fn hot_corner_wire_values_map_per_corner_and_unknown_is_none() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(
            "hotCorner.topRight".into(),
            SettingValue::Text("show-desktop".into()),
        );
        snapshot.values.insert(
            "hotCorner.bottomLeft".into(),
            SettingValue::Text("Lock".into()),
        );
        assert_eq!(
            hot_corners_from_snapshot(&snapshot),
            [
                HotCornerAction::None,
                HotCornerAction::ShowDesktop,
                HotCornerAction::None,
                HotCornerAction::None,
            ]
        );
    }
}

#[cfg(test)]
mod show_content_tests {
    use super::*;

    #[test]
    fn edge_snap_defaults_and_threshold_range_follow_settings() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(edge_snap_from_snapshot(&snapshot), (true, 16));
        snapshot
            .values
            .insert("edgeSnap.enabled".into(), SettingValue::Boolean(false));
        snapshot
            .values
            .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(4));
        assert_eq!(edge_snap_from_snapshot(&snapshot), (false, 4));
        snapshot
            .values
            .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(64));
        assert_eq!(edge_snap_from_snapshot(&snapshot), (false, 64));
        snapshot
            .values
            .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(3));
        assert_eq!(edge_snap_from_snapshot(&snapshot).1, 16);
        snapshot
            .values
            .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(65));
        assert_eq!(edge_snap_from_snapshot(&snapshot).1, 16);
    }

    #[test]
    fn window_margin_defaults_to_two_and_rejects_out_of_range_values() {
        assert_eq!(window_margin_from_snapshot(&SettingsSnapshot::new(1)), 2);
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("windowMargin".into(), SettingValue::Integer(8));
        assert_eq!(window_margin_from_snapshot(&snapshot), 8);
        snapshot
            .values
            .insert("windowMargin".into(), SettingValue::Integer(0));
        assert_eq!(
            window_margin_from_snapshot(&snapshot),
            0,
            "0 means no margin"
        );
        snapshot
            .values
            .insert("windowMargin".into(), SettingValue::Integer(99));
        assert_eq!(window_margin_from_snapshot(&snapshot), 2);
        snapshot
            .values
            .insert("windowMargin".into(), SettingValue::Integer(-1));
        assert_eq!(window_margin_from_snapshot(&snapshot), 2);
    }

    #[test]
    fn show_content_defaults_off_and_maps_booleans() {
        assert!(!show_content_from_snapshot(&SettingsSnapshot::new(1)));
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(
            "showContentWhileDragging".into(),
            SettingValue::Boolean(true),
        );
        assert!(show_content_from_snapshot(&snapshot));
        snapshot.values.insert(
            "showContentWhileDragging".into(),
            SettingValue::Text("yes".into()),
        );
        assert!(!show_content_from_snapshot(&snapshot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in entries {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    #[test]
    fn missing_keys_keep_defaults() {
        assert_eq!(
            window_behaviour_from_snapshot(&SettingsSnapshot::new(1)),
            (true, false)
        );
    }

    #[test]
    fn raise_maximum_drives_the_media_key_cap_live() {
        let key = flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY;
        let raise = |value| {
            AUDIO_RAISE_MAXIMUM.store(
                setting_bool(
                    &snapshot(&[(key, SettingValue::Boolean(value))]),
                    key,
                    false,
                ),
                Ordering::Relaxed,
            );
            volume_cap_percent()
        };
        assert_eq!(raise(true), 150);
        assert_eq!(raise(false), 100);
        AUDIO_RAISE_MAXIMUM.store(false, Ordering::Relaxed);
        assert_eq!(volume_cap_percent(), 100);
    }

    #[test]
    fn explicit_booleans_map_directly() {
        let mapped = window_behaviour_from_snapshot(&snapshot(&[
            ("snapPreviewEnabled", SettingValue::Boolean(false)),
            ("focusFollowsMouse", SettingValue::Boolean(true)),
        ]));
        assert_eq!(mapped, (false, true));
    }

    #[test]
    fn default_terminal_maps_text_and_defaults_empty() {
        assert_eq!(terminal_from_snapshot(&SettingsSnapshot::new(1)), "");
        let configured = snapshot(&[("defaultTerminal", SettingValue::Text("kitty".into()))]);
        assert_eq!(terminal_from_snapshot(&configured), "kitty");
    }

    #[test]
    fn missing_accent_uses_the_shared_product_default() {
        let default = flamewm_api::settings::DEFAULT_ACCENT_RGB;
        assert_eq!(
            accent_from_snapshot(&SettingsSnapshot::new(1)),
            ((default >> 16) as u8, (default >> 8) as u8, default as u8)
        );
    }

    #[test]
    fn accent_accepts_hash_and_bare_hex() {
        assert_eq!(
            accent_from_snapshot(&snapshot(&[(
                "accent",
                SettingValue::Text("#ef4048".into())
            )])),
            (0xef, 0x40, 0x48)
        );
        assert_eq!(
            accent_from_snapshot(&snapshot(&[(
                "accent",
                SettingValue::Text("123456".into())
            )])),
            (0x12, 0x34, 0x56)
        );
    }

    #[test]
    fn invalid_accent_falls_back_to_the_shared_product_default() {
        assert_eq!(
            accent_from_snapshot(&snapshot(&[(
                "accent",
                SettingValue::Text("#GG0000".into())
            )])),
            {
                let default = flamewm_api::settings::DEFAULT_ACCENT_RGB;
                ((default >> 16) as u8, (default >> 8) as u8, default as u8)
            }
        );
    }

    #[test]
    fn non_boolean_values_fall_back_to_defaults() {
        let mapped = window_behaviour_from_snapshot(&snapshot(&[
            ("snapPreviewEnabled", SettingValue::Integer(0)),
            ("focusFollowsMouse", SettingValue::Integer(1)),
        ]));
        assert_eq!(mapped, (true, false));
    }

    #[test]
    fn titlebars_and_activities_default_on_and_map_booleans() {
        // Pure mapping only: `sync` writes process globals that parallel WM tests read.
        let empty = SettingsSnapshot::new(1);
        assert!(setting_bool(&empty, "titlebars", DEFAULT_TITLEBARS));
        assert!(setting_bool(
            &empty,
            "taskbarActivities",
            DEFAULT_TASKBAR_ACTIVITIES
        ));
        let off = snapshot(&[
            ("titlebars", SettingValue::Boolean(false)),
            ("taskbarActivities", SettingValue::Boolean(false)),
        ]);
        assert!(!setting_bool(&off, "titlebars", DEFAULT_TITLEBARS));
        assert!(!setting_bool(
            &off,
            "taskbarActivities",
            DEFAULT_TASKBAR_ACTIVITIES
        ));
        let junk = snapshot(&[("titlebars", SettingValue::Integer(0))]);
        assert!(setting_bool(&junk, "titlebars", DEFAULT_TITLEBARS));
    }

    #[test]
    fn window_shadows_default_off_and_honour_a_true_value() {
        assert!(!window_shadows_from_snapshot(&SettingsSnapshot::new(1)));
        let on = snapshot(&[("windowShadows", SettingValue::Boolean(true))]);
        assert!(window_shadows_from_snapshot(&on));
        let junk = snapshot(&[("windowShadows", SettingValue::Integer(1))]);
        assert!(!window_shadows_from_snapshot(&junk));
    }
}
