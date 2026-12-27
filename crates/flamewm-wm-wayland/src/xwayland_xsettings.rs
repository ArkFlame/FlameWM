//! The cursor theme for `XWayland` clients: GTK 3 and Qt xcb read `Gtk/CursorThemeName` and
//! `Gtk/CursorThemeSize` from XSETTINGS before their own settings.
//!
//! smithay's X11 window manager already owns `_XSETTINGS_S0`, so the keys go out on its
//! connection. Never open another X client here: `XWayland` answers only while the compositor loop
//! serves it, so a blocking round trip on that loop deadlocks the session at login.

use smithay::xwayland::X11Wm;
use smithay::xwayland::xwm::settings::Value;

/// Publishes the cursor theme and size. A no-op until the window manager is running.
pub fn publish(xwm: Option<&mut X11Wm>, theme: &str, size: u32) {
    let Some(xwm) = xwm else { return };
    let settings = [
        (
            "Gtk/CursorThemeName".to_owned(),
            Value::String(theme.to_owned()),
        ),
        (
            "Gtk/CursorThemeSize".to_owned(),
            Value::Integer(i32::try_from(size).unwrap_or(24)),
        ),
    ];
    if let Err(error) = xwm.set_xsettings(settings.into_iter()) {
        flamewm_api::diag_eprintln!("flamewm-wayland: XSettings cursor publish failed: {error}");
    }
}
