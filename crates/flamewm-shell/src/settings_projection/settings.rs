//! Typed settings readers with defaults for shell projections.

use super::*;

/// Flame-owned icon theme (`iconTheme`) resolved against `appearance` exactly as the desktop does,
/// so the Breeze family picks its dark or light variant. Unset resolves to the product default.
#[must_use]
pub fn icon_theme_name(snapshot: Option<&SettingsSnapshot>) -> String {
    let configured = snapshot
        .and_then(|snapshot| flamewm_api::settings::text_value(snapshot, "iconTheme"))
        .unwrap_or_default();
    let appearance = snapshot
        .and_then(|snapshot| flamewm_api::settings::text_value(snapshot, "appearance"))
        .unwrap_or_default();
    flamewm_integrations_linux::icons::resolve_icon_theme(configured, appearance)
}

/// Start Favorites from the settings snapshot; absent or non-text values mean no favorites.
#[must_use]
pub fn start_favorites(snapshot: Option<&SettingsSnapshot>) -> Vec<String> {
    match snapshot.and_then(|settings| {
        settings
            .values
            .get(flamewm_platform::settings::START_FAVORITES_KEY)
    }) {
        Some(SettingValue::Text(text)) => flamewm_shell_core::start_menu::decode_favorites(text),
        _ => Vec::new(),
    }
}

pub(super) use flamewm_api::settings::{
    setting_bool as bool_setting, setting_integer as integer_setting,
    setting_percent as percent_setting, setting_text as text_setting,
};
