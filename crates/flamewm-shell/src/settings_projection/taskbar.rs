//! Taskbar clock and task-item projection.

use super::*;
use flamewm_platform::settings::MiddleClickAction;

/// Accent carries `accentOpacity` as alpha for every accent consumer.
/// Clock presentation keys; unknown or missing values fall back to the product defaults.
#[must_use]
pub fn clock_display(snapshot: &SettingsSnapshot) -> ClockDisplay {
    let defaults = ClockDisplay::default();
    let format = ClockFormat::parse(&text_setting(snapshot, "taskbarClockFormat", "24h"))
        .unwrap_or(defaults.format);
    ClockDisplay {
        format,
        show_seconds: bool_setting(snapshot, "taskbarShowSeconds", defaults.show_seconds),
        show_date: bool_setting(snapshot, "taskbarShowDate", defaults.show_date),
    }
}

/// Latest AI usage credentials probe (`usage_host::probe_widget_visible`), written by the shell loop.
/// Starts `false`, so the usage widget stays hidden until a probe finds a login.
static USAGE_WIDGET_VISIBLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether the notification center contains entries.
static NOTIFICATIONS_PRESENT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Latest `taskbarTasksAllScreens` value, stored by [`taskbar_items`] on every resolve.
/// Off (the default) keeps each panel listing only the windows on its own output.
static TASKS_ALL_SCREENS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Latest `taskbarMiddleClickAction` value, stored by [`taskbar_items`] on every resolve.
/// Starts at the product default (a new instance, as in Plasma).
static MIDDLE_CLICK_ACTION: std::sync::Mutex<MiddleClickAction> =
    std::sync::Mutex::new(MiddleClickAction::NewInstance);

/// Whether the taskbar lists windows from every output.
#[must_use]
pub fn tasks_all_screens() -> bool {
    TASKS_ALL_SCREENS.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a middle-click on a task button does, as last resolved from the settings.
#[must_use]
pub fn middle_click_action() -> MiddleClickAction {
    MIDDLE_CLICK_ACTION
        .lock()
        .map_or(MiddleClickAction::NewInstance, |action| *action)
}

/// The `taskbarMiddleClickAction` setting. An unknown value means the default, as the platform
/// settings reject it before it can be stored.
#[must_use]
pub fn middle_click_setting(snapshot: &SettingsSnapshot) -> MiddleClickAction {
    MiddleClickAction::parse(&text_setting(
        snapshot,
        "taskbarMiddleClickAction",
        "newInstance",
    ))
    .unwrap_or_default()
}

fn store_middle_click_action(action: MiddleClickAction) {
    if let Ok(mut stored) = MIDDLE_CLICK_ACTION.lock() {
        *stored = action;
    }
}

/// Output filter of the task list on a panel showing `panel_output`. `None` lists the windows
/// of every output (all-screens on); otherwise only the panel's own output. Every task-list
/// reader (projection, slot count, slot windows, click target) goes through this one rule.
#[must_use]
pub fn task_listing_output(
    panel_output: Option<&flamewm_api::OutputId>,
) -> Option<&flamewm_api::OutputId> {
    if tasks_all_screens() {
        None
    } else {
        panel_output
    }
}

pub fn set_notifications_present(present: bool) -> bool {
    NOTIFICATIONS_PRESENT.swap(present, std::sync::atomic::Ordering::Relaxed) != present
}

/// Stores a new probe result; returns `true` when it changed, so the caller reprojects the tray.
pub fn set_usage_widget_visible(visible: bool) -> bool {
    USAGE_WIDGET_VISIBLE.swap(visible, std::sync::atomic::Ordering::Relaxed) != visible
}

/// The usage settings gate the credentials probe independently of the last probe result.
#[must_use]
pub fn usage_item_enabled(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        super::usage::usage_enabled(Some(snapshot))
            && crate::taskbar::status::indicator_visible(&snapshot.values, "usage")
    })
}

/// The usage bit of [`taskbar_items`] alone. Tick paths read only this bit, and the full
/// struct also resolves the dock glass material and compares the whole settings map through the
/// appearance cache, so a per-tick caller pays for that work only to discard it.
#[must_use]
pub fn taskbar_usage_item(snapshot: Option<&SettingsSnapshot>) -> bool {
    USAGE_WIDGET_VISIBLE.load(std::sync::atomic::Ordering::Relaxed) && usage_item_enabled(snapshot)
}

/// The weather bit of [`taskbar_items`] alone (same reason as [`taskbar_usage_item`]). A missing
/// snapshot keeps the default, which is shown.
#[must_use]
pub fn taskbar_weather_item(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_none_or(|snapshot| {
        crate::taskbar::status::indicator_visible(&snapshot.values, "weather")
    })
}

/// Taskbar item visibility keys; a missing snapshot or key means its default.
#[must_use]
pub fn taskbar_items(snapshot: Option<&SettingsSnapshot>) -> TaskbarItems {
    let defaults = TaskbarItems::default();
    let usage = USAGE_WIDGET_VISIBLE.load(std::sync::atomic::Ordering::Relaxed);
    let Some(snapshot) = snapshot else {
        TASKS_ALL_SCREENS.store(false, std::sync::atomic::Ordering::Relaxed);
        store_middle_click_action(MiddleClickAction::default());
        return TaskbarItems {
            usage: false,
            notifications_present: NOTIFICATIONS_PRESENT.load(std::sync::atomic::Ordering::Relaxed),
            ..defaults
        };
    };
    TASKS_ALL_SCREENS.store(
        bool_setting(snapshot, "taskbarTasksAllScreens", false),
        std::sync::atomic::Ordering::Relaxed,
    );
    store_middle_click_action(middle_click_setting(snapshot));
    let visible =
        |indicator: &str| crate::taskbar::status::indicator_visible(&snapshot.values, indicator);
    TaskbarItems {
        usage: usage && usage_item_enabled(Some(snapshot)),
        weather: visible("weather"),
        volume: visible("volume"),
        network: visible("network"),
        bluetooth: visible("bluetooth"),
        media: visible("media"),
        notifications: visible("notifications"),
        notifications_only_when_relevant: bool_setting(
            snapshot,
            "taskbarNotificationsOnlyWhenRelevant",
            defaults.notifications_only_when_relevant,
        ),
        notifications_present: NOTIFICATIONS_PRESENT.load(std::sync::atomic::Ordering::Relaxed),
        assistant: bool_setting(snapshot, "assistant.enabled", defaults.assistant)
            && visible("assistant"),
        battery: visible("battery"),
        battery_percentage: bool_setting(
            snapshot,
            "taskbarShowBatteryPercentage",
            defaults.battery_percentage,
        ),
        battery_percentage_hide_when_idle: bool_setting(
            snapshot,
            "taskbarHideBatteryPercentageWhenIdle",
            defaults.battery_percentage_hide_when_idle,
        ),
        battery_only_when_relevant: bool_setting(
            snapshot,
            "taskbarBatteryOnlyWhenRelevant",
            defaults.battery_only_when_relevant,
        ),
        clock: bool_setting(snapshot, "taskbarShowClock", defaults.clock),
        workspaces: bool_setting(snapshot, "taskbarShowWorkspaces", defaults.workspaces),
        start_button: bool_setting(snapshot, "taskbarShowStartButton", defaults.start_button),
        pinned_apps: bool_setting(snapshot, "taskbarShowPinnedApps", defaults.pinned_apps),
        window_title: bool_setting(snapshot, "taskbarShowWindowTitle", defaults.window_title),
        app_names: bool_setting(snapshot, "taskbarShowAppNames", defaults.app_names),
        single_row_workspaces: bool_setting(
            snapshot,
            "taskbarSingleRowWorkspaces",
            defaults.single_row_workspaces,
        ),
        desktop_button: bool_setting(
            snapshot,
            "taskbarShowDesktopButton",
            defaults.desktop_button,
        ),
        activities: bool_setting(snapshot, "taskbarActivities", defaults.activities),
        separate: bool_setting(snapshot, "taskbarSeparate", defaults.separate),
        blur_percent: blur_px_to_percent(dock_material(snapshot).blur_px),
    }
}

#[cfg(test)]
mod middle_click_setting_tests {
    use super::*;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    fn with_value(value: &str) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(
            "taskbarMiddleClickAction".to_owned(),
            SettingValue::Text(value.to_owned()),
        );
        snapshot
    }

    // OBSERVABLE: a missing key, or a value the platform would not store, resolves to the
    // product default (a new instance).
    #[test]
    fn missing_or_unknown_value_resolves_to_new_instance() {
        assert_eq!(
            middle_click_setting(&SettingsSnapshot::new(1)),
            MiddleClickAction::NewInstance
        );
        assert_eq!(
            middle_click_setting(&with_value("bogus")),
            MiddleClickAction::NewInstance
        );
    }

    // OBSERVABLE: each wire value maps to its action.
    #[test]
    fn wire_values_map_to_their_actions() {
        assert_eq!(
            middle_click_setting(&with_value("none")),
            MiddleClickAction::None
        );
        assert_eq!(
            middle_click_setting(&with_value("close")),
            MiddleClickAction::Close
        );
        assert_eq!(
            middle_click_setting(&with_value("toggleMinimized")),
            MiddleClickAction::ToggleMinimized
        );
    }
}
