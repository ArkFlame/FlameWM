//! Backend matrix for the settings keys.
//!
//! Every key the settings UI writes (`data-setting` in ui/settings.html, where one
//! attribute may hold several space-separated keys, plus the three action keys)
//! has one row: the backends that read it, and one consumer file.
//!
//! Letters: W = flamewm-wm-wayland, X = flamewm-wm / flamewm-wm-x11,
//! S = flamewm-shell, L = flamewm-lock, D = flamewm-desktop.
//! A key is served on the Wayland session when it has W, S, L or D: the
//! compositor and the session processes that run beside it. Shared crates
//! (flamewm-api, flamewm-ui-core) count through their shell or desktop consumer.
//!
//! Citations are paths under `crates/<crate>/src/`. Rows were checked by rg, not
//! by running the code. See docs/SETTINGS_BACKEND_MATRIX.md.

use std::collections::BTreeSet;

const HTML: &str = include_str!("../../../../ui/settings.html");
const STABLE: &str = include_str!("stable.rs");

/// Keys that are not `data-setting` attributes but are still settings.
const ACTION_KEYS: &[&str] = &[
    "startAnimation",
    "windowOpenAnimation",
    "windowCloseAnimation",
];

/// Rows with no Wayland-session consumer, each with the reason it is not served.
const EXCEPTIONS: &[(&str, &str)] = &[(
    "windowCloseAnimation",
    "X11 only: flamewm-wm-x11 animation.rs. The Wayland close transition is not implemented (settings units 2-4).",
)];

const MATRIX: &[(&str, &str, &str)] = &[
    ("accent", "WXSLD", "flamewm-wm-wayland/snap_preview.rs"),
    (
        "adaptivePriorityEnabled",
        "W",
        "flamewm-wm-wayland/resource_emit.rs",
    ),
    (
        "appearanceStyle",
        "S",
        "flamewm-shell/settings_projection/surfaces.rs",
    ),
    ("avatarImage", "L", "flamewm-lock/settings.rs"),
    (
        "cornerRadiusPx",
        "S",
        "flamewm-shell/settings_projection/surfaces.rs",
    ),
    ("cursorSize", "WX", "flamewm-wm-wayland/cursor.rs"),
    ("cursorTheme", "WXSD", "flamewm-wm-wayland/cursor.rs"),
    (
        "focusFollowsMouse",
        "WX",
        "flamewm-wm-wayland/state/focus.rs",
    ),
    (
        "fontBold",
        "WXSLD",
        "flamewm-wm-wayland/control/settings.rs",
    ),
    ("fontFamily", "WXSL", "flamewm-wm-wayland/font.rs"),
    (
        "fontSizeOffset",
        "WXSLD",
        "flamewm-wm-wayland/control/settings.rs",
    ),
    (
        "gameModeQuotasEnabled",
        "WX",
        "flamewm-wm-wayland/resource_emit.rs",
    ),
    ("glassBlurPx", "D", "flamewm-desktop/settings_values.rs"),
    (
        "glassOpacityPercent",
        "XSD",
        "flamewm-shell/settings_projection/project.rs",
    ),
    (
        "highContrast",
        "SD",
        "flamewm-shell/settings_projection/palette.rs",
    ),
    (
        "idleDisplayOffMinutes",
        "WX",
        "flamewm-wm-wayland/output_power.rs",
    ),
    (
        "keyboardRepeatDelayMs",
        "W",
        "flamewm-wm-wayland/control/mirror.rs",
    ),
    (
        "keyboardRepeatRate",
        "W",
        "flamewm-wm-wayland/control/mirror.rs",
    ),
    ("lockBackgroundBlurPercent", "L", "flamewm-lock/settings.rs"),
    ("lockBackgroundColor", "L", "flamewm-lock/settings.rs"),
    ("lockBackgroundDimPercent", "L", "flamewm-lock/settings.rs"),
    ("lockBackgroundImage", "L", "flamewm-lock/settings.rs"),
    ("lockBackgroundMode", "L", "flamewm-lock/greeter.rs"),
    ("lockClockFormat", "L", "flamewm-lock/clock.rs"),
    ("lockOnSleep", "WX", "flamewm-wm-wayland/drm/init.rs"),
    ("lockShowDate", "L", "flamewm-lock/settings.rs"),
    ("lockShowUsername", "L", "flamewm-lock/settings.rs"),
    (
        "maximizeAnimation",
        "WX",
        "flamewm-wm-wayland/state/transition.rs",
    ),
    (
        "minimizeAnimation",
        "WX",
        "flamewm-wm-wayland/state/transition.rs",
    ),
    (
        "outlines",
        "WXSD",
        "flamewm-wm-wayland/input/move_feedback.rs",
    ),
    (
        "pointerDisableWhileTyping",
        "W",
        "flamewm-wm-wayland/input/aids.rs",
    ),
    (
        "pointerDoubleClickMs",
        "WXD",
        "flamewm-wm-wayland/input/buttons.rs",
    ),
    ("pointerLeftHanded", "W", "flamewm-wm-wayland/input/aids.rs"),
    (
        "pointerMiddleEmulation",
        "W",
        "flamewm-wm-wayland/input/aids.rs",
    ),
    (
        "pointerNaturalScroll",
        "W",
        "flamewm-wm-wayland/input/aids.rs",
    ),
    ("pointerRawInput", "WX", "flamewm-wm-wayland/drm/input.rs"),
    (
        "pointerScrollSpeed",
        "W",
        "flamewm-wm-wayland/input/pointer.rs",
    ),
    ("pointerSpeed", "WX", "flamewm-wm-wayland/drm/input.rs"),
    ("pointerTapToClick", "W", "flamewm-wm-wayland/input/aids.rs"),
    (
        "pointerTwoFingerScroll",
        "W",
        "flamewm-wm-wayland/input/aids.rs",
    ),
    (
        "reduceTransparency",
        "WXSD",
        "flamewm-wm-wayland/render/mod.rs",
    ),
    (
        "reducedMotion",
        "WS",
        "flamewm-wm-wayland/state/transition.rs",
    ),
    (
        "screensaverAfterLockMinutes",
        "WL",
        "flamewm-wm-wayland/state/windows.rs",
    ),
    (
        "screensaverDisplayOffMinutes",
        "WL",
        "flamewm-wm-wayland/state/windows.rs",
    ),
    (
        "screensaverMode",
        "WL",
        "flamewm-wm-wayland/state/windows.rs",
    ),
    ("shakeToLocate", "WX", "flamewm-wm-wayland/input/aids.rs"),
    ("showAllProgramsByDefault", "S", "flamewm-shell/start.rs"),
    (
        "showContentWhileDragging",
        "WX",
        "flamewm-wm-wayland/state/mod.rs",
    ),
    (
        "snapPreviewEnabled",
        "WX",
        "flamewm-wm-wayland/control/settings.rs",
    ),
    ("stickyKeys", "WX", "flamewm-wm-wayland/state/mod.rs"),
    (
        "surfaceColor",
        "XSLD",
        "flamewm-shell/settings_projection/surfaces.rs",
    ),
    (
        "switcherAllWorkspaces",
        "WX",
        "flamewm-wm-wayland/control/settings.rs",
    ),
    (
        "surfaceOpacity",
        "XSLD",
        "flamewm-shell/settings_projection/surfaces.rs",
    ),
    (
        "surfaceOutlineColor",
        "D",
        "flamewm-desktop/settings_values.rs",
    ),
    (
        "surfaceOutlineOpacity",
        "D",
        "flamewm-desktop/settings_values.rs",
    ),
    (
        "surfaceOutlineWidth",
        "S",
        "flamewm-shell/settings_projection/project.rs",
    ),
    (
        "surfacePaddingPx",
        "SD",
        "flamewm-shell/app/launcher_session.rs",
    ),
    (
        "taskbarBatteryOnlyWhenRelevant",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    ("taskbarHeight", "S", "flamewm-shell/taskbar_scale.rs"),
    (
        "taskbarHideBatteryPercentageWhenIdle",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarMiddleClickAction",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarNotificationsOnlyWhenRelevant",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarSeparate",
        "S",
        "flamewm-shell/projection/panel/view.rs",
    ),
    (
        "taskbarShowBattery",
        "S",
        "flamewm-shell/event_router/route.rs",
    ),
    (
        "taskbarShowBluetooth",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowClock",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarShowDesktopButton",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarShowMedia",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowNetwork",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowNotifications",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowUsage",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowVolume",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowWeather",
        "S",
        "flamewm-shell/taskbar/status/mod.rs",
    ),
    (
        "taskbarShowWorkspaces",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    (
        "taskbarStyle",
        "S",
        "flamewm-shell/settings_projection/project.rs",
    ),
    (
        "taskbarTasksAllScreens",
        "S",
        "flamewm-shell/settings_projection/taskbar.rs",
    ),
    ("textScalePercent", "WXSD", "flamewm-wm-wayland/font.rs"),
    (
        "textShadow",
        "WSLD",
        "flamewm-wm-wayland/control/settings.rs",
    ),
    ("titlebars", "WXS", "flamewm-wm-wayland/control/settings.rs"),
    (
        "widgetOpacityPercent",
        "D",
        "flamewm-desktop/settings_values.rs",
    ),
    ("windowMargin", "WX", "flamewm-wm-wayland/state/windows.rs"),
    (
        "windowOutlineColor",
        "W",
        "flamewm-wm-wayland/render/titlebar.rs",
    ),
    (
        "windowOutlineOpacity",
        "W",
        "flamewm-wm-wayland/control/mirror.rs",
    ),
    (
        "windowOutlineWidth",
        "WX",
        "flamewm-wm-wayland/render/titlebar.rs",
    ),
    (
        "windowShadows",
        "WX",
        "flamewm-wm-wayland/control/mirror.rs",
    ),
    ("workspaceOsd", "S", "flamewm-shell/osd.rs"),
    ("workspaceWrap", "WX", "flamewm-wm-wayland/input/aids.rs"),
    ("zoomFollowMode", "WX", "flamewm-wm-wayland/state/mod.rs"),
    ("zoomLevel", "WX", "flamewm-wm-wayland/state/mod.rs"),
    ("dock.autoHide", "S", "flamewm-shell/dock.rs"),
    ("dock.autoHideCovered", "S", "flamewm-shell/app/dock.rs"),
    ("dock.cornerStyle", "S", "flamewm-shell/dock.rs"),
    ("dock.enabled", "S", "flamewm-shell/dock.rs"),
    ("dock.hoverScale", "S", "flamewm-shell/dock.rs"),
    ("dock.iconSize", "S", "flamewm-shell/dock.rs"),
    ("dock.launchBounce", "S", "flamewm-shell/dock.rs"),
    ("dock.pinned", "S", "flamewm-shell/dock.rs"),
    ("dock.position", "S", "flamewm-shell/dock.rs"),
    ("dock.reserveSpace", "S", "flamewm-shell/dock.rs"),
    ("dock.showRunning", "S", "flamewm-shell/dock.rs"),
    ("dock.showTrash", "S", "flamewm-shell/dock.rs"),
    ("dock.surfaceColor", "S", "flamewm-api/settings_groups.rs"),
    ("dock.surfaceCustom", "S", "flamewm-api/settings_groups.rs"),
    ("dock.surfaceOpacity", "S", "flamewm-api/settings_groups.rs"),
    (
        "dock.surfaceOutlineColor",
        "S",
        "flamewm-api/settings_groups.rs",
    ),
    (
        "dock.surfaceOutlineOpacity",
        "S",
        "flamewm-api/settings_groups.rs",
    ),
    (
        "dock.surfaceOutlineWidth",
        "S",
        "flamewm-api/settings_groups.rs",
    ),
    ("taskbar.enabled", "S", "flamewm-shell/app/helpers.rs"),
    (
        "taskbar.fill",
        "S",
        "flamewm-shell/settings_projection/project.rs",
    ),
    (
        "taskbar.gradientEdge",
        "S",
        "flamewm-shell/runtime/panels.rs",
    ),
    (
        "startAnimation",
        "S",
        "flamewm-shell/settings_projection/start.rs",
    ),
    (
        "windowOpenAnimation",
        "WX",
        "flamewm-wm-wayland/state/transition.rs",
    ),
    ("windowCloseAnimation", "X", "flamewm-wm-x11/animation.rs"),
];

fn served_on_wayland(backends: &str) -> bool {
    backends.chars().any(|letter| "WSLD".contains(letter))
}

/// Every key named in a `data-setting` attribute. One attribute may hold several keys.
fn html_setting_keys() -> BTreeSet<&'static str> {
    HTML.split("data-setting=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .flat_map(|value| value.split_whitespace())
        .collect()
}

#[test]
fn every_html_setting_key_has_a_matrix_row() {
    let matrix: BTreeSet<&str> = MATRIX.iter().map(|(key, _, _)| *key).collect();
    let missing: Vec<&str> = html_setting_keys()
        .into_iter()
        .filter(|key| !matrix.contains(key))
        .collect();
    assert!(
        missing.is_empty(),
        "settings.html keys without a backend row: {missing:?}"
    );
}

#[test]
fn every_matrix_row_is_a_html_key_or_an_action_key() {
    let html = html_setting_keys();
    let unknown: Vec<&str> = MATRIX
        .iter()
        .map(|(key, _, _)| *key)
        .filter(|key| !html.contains(key) && !ACTION_KEYS.contains(key))
        .collect();
    assert!(
        unknown.is_empty(),
        "matrix rows that are neither settings.html keys nor action keys: {unknown:?}"
    );
    for action in ACTION_KEYS {
        assert!(
            MATRIX.iter().any(|(key, _, _)| key == action),
            "action key {action} has no matrix row"
        );
    }
}

#[test]
fn matrix_rows_are_unique_and_known_to_the_stable_table() {
    let mut seen = BTreeSet::new();
    for (key, _, _) in MATRIX {
        assert!(seen.insert(*key), "duplicate matrix row: {key}");
        assert!(
            STABLE.contains(&format!("\"{key}\"")),
            "{key} is not in settings/stable.rs"
        );
    }
}

#[test]
fn keys_without_a_wayland_consumer_are_exactly_the_exceptions() {
    let unserved: BTreeSet<&str> = MATRIX
        .iter()
        .filter(|(_, backends, _)| !served_on_wayland(backends))
        .map(|(key, _, _)| *key)
        .collect();
    let listed: BTreeSet<&str> = EXCEPTIONS.iter().map(|(key, _)| *key).collect();
    assert_eq!(
        unserved, listed,
        "keys with no Wayland-session consumer must be listed in EXCEPTIONS, and only those"
    );
    for (key, reason) in EXCEPTIONS {
        assert!(!reason.trim().is_empty(), "{key} exception needs a reason");
    }
}

#[test]
fn title_text_settings_are_served_on_wayland() {
    for key in [
        "fontBold",
        "fontFamily",
        "fontSizeOffset",
        "textScalePercent",
        "textShadow",
    ] {
        let row = MATRIX
            .iter()
            .find(|(name, _, _)| *name == key)
            .unwrap_or_else(|| panic!("{key} has no matrix row"));
        assert!(
            row.1.contains('W'),
            "{key} must be read by flamewm-wm-wayland, got {}",
            row.1
        );
    }
}
