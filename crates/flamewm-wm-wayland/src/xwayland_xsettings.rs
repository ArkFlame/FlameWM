//! The XSETTINGS table `XWayland` clients read: GTK and Qt take the cursor, font, icon and theme
//! names, the dark preference and the Xft DPI from here before their own settings.
//!
//! The table is the one `flamewm-wm` publishes on the X11 session (`flamewm_xsettings::published_settings`),
//! built from the same settings (`flamewm_xsettings::input_from_settings`), so both sessions agree.
//!
//! smithay's X11 window manager already owns `_XSETTINGS_S0`, so the keys go out on its
//! connection. Never open another X client here: `XWayland` answers only while the compositor loop
//! serves it, so a blocking round trip on that loop deadlocks the session at login.

use std::collections::BTreeMap;

use flamewm_api::settings::{AppearanceMode, SettingsSnapshot, text_value};
use flamewm_integrations_linux::icons::resolve_icon_theme;
use flamewm_session_core::gtk3_theme_name;
use flamewm_xsettings::{
    XSettingsInput, XSettingsValue, dpi_x1024_for_scale, host_scheme, published_settings,
    resolve_system,
};
use smithay::xwayland::X11Wm;
use smithay::xwayland::xwm::settings::Value;

/// The live XSETTINGS state of the Wayland session.
#[derive(Default)]
pub struct Live {
    /// The settings-derived input. Before the first settings sync it holds the defaults, with the
    /// cursor set when `XWayland` starts.
    input: XSettingsInput,
    /// The table last written. smithay rewrites the whole property on every update, so a sync that
    /// changes nothing writes nothing.
    sent: Option<BTreeMap<String, XSettingsValue>>,
}

impl Live {
    /// Replaces the settings-derived input after a committed settings snapshot.
    pub fn set_input(&mut self, input: XSettingsInput) {
        self.input = input;
    }

    /// Sets the cursor theme and size the compositor draws with.
    pub fn set_cursor(&mut self, theme: &str, size: u32) {
        theme.clone_into(&mut self.input.cursor_theme);
        self.input.cursor_size = size;
    }

    /// The input the next publish uses.
    #[must_use]
    pub fn input(&self) -> &XSettingsInput {
        &self.input
    }

    /// Forgets the table last written: a new `XWayland` server has no XSETTINGS yet.
    pub fn forget_sent(&mut self) {
        self.sent = None;
    }
}

/// Builds the input from a committed settings snapshot. Host-dependent names resolve the way
/// `flamewm-wm` resolves them: a `system` appearance follows the host, and the icon and GTK3
/// themes follow the resolved mode. `cursor_theme` and `cursor_size` are the ones the compositor
/// draws with, so the published cursor matches what is on screen.
#[must_use]
pub fn input_from_snapshot(
    snapshot: &SettingsSnapshot,
    cursor_theme: &str,
    cursor_size: u32,
) -> XSettingsInput {
    let mut input = flamewm_xsettings::input_from_settings(snapshot);
    cursor_theme.clone_into(&mut input.cursor_theme);
    input.cursor_size = cursor_size;
    let inherited: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    if input.appearance == AppearanceMode::System {
        input.appearance = resolve_system(host_scheme(&inherited));
    }
    let configured_icon = text_value(snapshot, "iconTheme").unwrap_or_default();
    input.icon_theme = resolve_icon_theme(configured_icon, input.appearance.as_str());
    input.gtk3_theme = gtk3_theme_name(input.appearance, &inherited).map(str::to_owned);
    input
}

/// The `Xft.*` `RESOURCE_MANAGER` lines matching the table's `Xft/*` keys, for Xlib clients. Xlib
/// reads the booleans as 0 or 1.
#[must_use]
pub fn xft_lines(input: &XSettingsInput) -> Vec<(&'static str, String)> {
    vec![
        ("Xft.antialias", u8::from(input.antialias).to_string()),
        ("Xft.hinting", u8::from(input.hinting).to_string()),
        ("Xft.hintstyle", input.hint_style.clone()),
        ("Xft.rgba", input.rgba_order.clone()),
    ]
}

/// Publishes the table for the device `scale`, when the window manager runs and the table differs
/// from the last one written. `Xft/DPI` is `96 x scale` in 1/1024 dpi: the same dpi `Xft.dpi` gets in
/// `RESOURCE_MANAGER`, so GTK and Xlib clients agree.
pub fn publish(xwm: Option<&mut X11Wm>, live: &mut Live, scale: f64) {
    let Some(xwm) = xwm else { return };
    let mut input = live.input.clone();
    input.dpi_x1024 = dpi_x1024_for_scale(scale);
    let table = published_settings(&input);
    if live.sent.as_ref() == Some(&table) {
        return;
    }
    let settings: Vec<(String, Value)> = table
        .iter()
        .map(|(name, value)| (name.clone(), to_value(value)))
        .collect();
    match xwm.set_xsettings(settings.into_iter()) {
        Ok(()) => live.sent = Some(table),
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: XSettings publish failed: {error}");
        }
    }
}

fn to_value(value: &XSettingsValue) -> Value {
    match value {
        XSettingsValue::Integer(number) => Value::Integer(*number),
        XSettingsValue::Text(text) => Value::String(text.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xft_lines_match_the_xsettings_table() {
        let input = XSettingsInput::default();
        let table = published_settings(&input);
        assert_eq!(table["Xft/Antialias"], XSettingsValue::Integer(1));
        assert_eq!(table["Xft/Hinting"], XSettingsValue::Integer(1));
        assert_eq!(
            table["Xft/HintStyle"],
            XSettingsValue::Text("hintslight".to_owned())
        );
        assert_eq!(table["Xft/RGBA"], XSettingsValue::Text("rgb".to_owned()));
        assert_eq!(
            xft_lines(&input),
            vec![
                ("Xft.antialias", "1".to_owned()),
                ("Xft.hinting", "1".to_owned()),
                ("Xft.hintstyle", "hintslight".to_owned()),
                ("Xft.rgba", "rgb".to_owned()),
            ]
        );
    }
}
