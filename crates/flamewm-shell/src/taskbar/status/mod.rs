pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod media;
pub mod network;

use std::collections::BTreeMap;

use flamewm_api::settings::SettingValue;
use flamewm_api::system::SystemSnapshot;
use flamewm_shell_core::{StatusPopovers, StatusViews};

/// Page count for a slot grid: at least one page, otherwise rounded up.
/// Shared by the audio and network popovers, which page the same way.
fn ceil_div(total: usize, per_page: usize) -> usize {
    if total == 0 {
        1
    } else {
        total.div_ceil(per_page)
    }
}

/// Row action that opens the one-row indicator menu's confirmation.
pub const DISABLE_MENU_ACTION: &str = "status.menu.disable";
/// Confirmation buttons. Cancel keeps the indicator; Ok hides and persists.
pub const CONFIRM_CANCEL_ACTION: &str = "status.confirm.cancel";
pub const CONFIRM_OK_ACTION: &str = "status.confirm.ok";
/// Exact prompt the confirmation shows. Kept here so the shell and its tests
/// read one spelling.
pub const DISABLE_CONFIRM_TEXT: &str =
    "Are you sure you want to disable this icon? You can enable it back in settings.";

/// Tray-button action id to the stable indicator id it renders. The action
/// ids are the panel markup's `data-action` values, so a right-click on a
/// tray glyph resolves the same node a left click does.
#[must_use]
pub fn indicator_for_action(action: &str) -> Option<&'static str> {
    match action {
        "media.toggle" | "media.open" => Some("media"),
        "weather.open" => Some("weather"),
        "assistant.open" => Some("assistant"),
        "volume.open" => Some("volume"),
        "network.open" => Some("network"),
        "bluetooth.open" => Some("bluetooth"),
        "notification.center.open" => Some("notifications"),
        "battery.open" => Some("battery"),
        "usage.open" => Some("usage"),
        _ => None,
    }
}

/// Settings key that owns one indicator's visibility. Every indicator the
/// tray can render has an entry, so disabling one always has a Settings
/// control; an unknown id has none and can never be hidden.
#[must_use]
pub fn indicator_setting_key(indicator: &str) -> Option<&'static str> {
    match indicator {
        "media" => Some("taskbarShowMedia"),
        "weather" => Some("taskbarShowWeather"),
        "assistant" => Some("assistant.taskbarIcon"),
        "volume" => Some("taskbarShowVolume"),
        "network" => Some("taskbarShowNetwork"),
        "bluetooth" => Some("taskbarShowBluetooth"),
        "notifications" => Some("taskbarShowNotifications"),
        "battery" => Some("taskbarShowBattery"),
        "usage" => Some("taskbarShowUsage"),
        _ => None,
    }
}

/// True when one indicator's setting is on. A missing key is on (the product
/// default), and an unknown id stays visible: the mapping is the single
/// authority, so a future indicator needs a `indicator_setting_key` entry
/// before it can be disabled.
#[must_use]
pub fn indicator_visible(values: &BTreeMap<String, SettingValue>, indicator: &str) -> bool {
    match indicator_setting_key(indicator) {
        Some(key) => !matches!(values.get(key), Some(SettingValue::Boolean(false))),
        None => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusView {
    pub views: StatusViews,
    pub popovers: StatusPopovers,
}

#[must_use]
pub fn project(snapshot: &SystemSnapshot) -> StatusView {
    StatusView {
        views: views(snapshot),
        popovers: StatusPopovers {
            audio: audio::popover(snapshot),
            media: media::popover(snapshot),
            network: network::popover(snapshot),
        },
    }
}

/// Status icons and visibility only, without the popup models. The taskbar tray
/// projection reads nothing but `views`, so a system snapshot change no longer
/// allocates the network access-point rows and joined media detail string for
/// popovers that may not even be open.
#[must_use]
pub fn views(snapshot: &SystemSnapshot) -> StatusViews {
    // Parity with `from_snapshot_gated` (verified field-by-field): audio and
    // network use identical visible/enabled/muted/icon/label gating and
    // percent clamping, so the core gated constructor is the single source.
    // Media is the one intentional divergence: core shows it whenever the
    // backend is not `Unavailable`, while `media::project` additionally
    // requires `Available` + Playing/Paused (and gates its text on that), so
    // the shell re-applies that rule to the core view. `apply` reuses the
    // metadata the gated constructor already cloned from this same snapshot
    // and clears it when hidden, instead of cloning it a second time per
    // tray derivation only to drop the core copy.
    let mut views = StatusViews::from_snapshot_gated(snapshot);
    views.media = media::apply(views.media, snapshot);
    views
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(key: &str, on: bool) -> BTreeMap<String, SettingValue> {
        BTreeMap::from([(key.to_owned(), SettingValue::Boolean(on))])
    }

    #[test]
    fn every_tray_action_resolves_to_a_setting_backed_indicator() {
        for action in [
            "media.toggle",
            "weather.open",
            "assistant.open",
            "volume.open",
            "network.open",
            "bluetooth.open",
            "notification.center.open",
            "battery.open",
            "usage.open",
        ] {
            let indicator = indicator_for_action(action).expect(action);
            assert!(
                indicator_setting_key(indicator).is_some(),
                "{action} -> {indicator} has no Settings key"
            );
        }
        assert_eq!(indicator_for_action("task.slot.3"), None);
    }

    #[test]
    fn indicators_default_visible_and_follow_their_setting_round_trip() {
        let empty = BTreeMap::new();
        for indicator in ["media", "weather", "assistant", "usage"] {
            assert!(indicator_visible(&empty, indicator), "{indicator} default");
            let key = indicator_setting_key(indicator).expect(indicator);
            assert!(!indicator_visible(&values(key, false), indicator));
            assert!(indicator_visible(&values(key, true), indicator));
        }
    }

    #[test]
    fn unknown_indicator_has_no_key_and_stays_visible() {
        assert_eq!(indicator_setting_key("future"), None);
        assert!(indicator_visible(&BTreeMap::new(), "future"));
    }
}
