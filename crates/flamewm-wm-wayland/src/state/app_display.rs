//! Which display protocol a launched application is pointed at.
//!
//! Toolkits draw natively on Wayland and fall back to `XWayland`. Forcing X11 cost a second copy of
//! every frame: 1080p60 browser video took 52% of a core in the browser on `XWayland`, 21% native.
//! `FLAMEWM_X11_APPS=1` restores X11 for every application.

use std::ffi::OsStr;
use std::process::Command;

/// `true` when the user asked for X11 applications.
pub(crate) fn x11_apps_requested() -> bool {
    std::env::var_os("FLAMEWM_X11_APPS").is_some_and(|value| value == "1")
}

/// Points `command` at `XWayland` `display` and, unless `x11_only`, at the Wayland `socket` too.
/// A variable the launch already sets (a desktop entry's `env`) is left alone.
pub(crate) fn apply(command: &mut Command, display: u32, socket: &OsStr, x11_only: bool) {
    command.env("DISPLAY", format!(":{display}"));
    // SDL stays on X11: fullscreen games are tuned against the `XWayland` path.
    let mut variables = vec![("SDL_VIDEODRIVER", "x11")];
    if x11_only {
        command.env_remove("WAYLAND_DISPLAY");
        variables.extend([
            ("GDK_BACKEND", "x11"),
            ("QT_QPA_PLATFORM", "xcb"),
            ("MOZ_ENABLE_WAYLAND", "0"),
        ]);
    } else {
        command.env("WAYLAND_DISPLAY", socket);
        variables.extend([
            ("GDK_BACKEND", "wayland,x11"),
            ("QT_QPA_PLATFORM", "wayland;xcb"),
            ("MOZ_ENABLE_WAYLAND", "1"),
            ("ELECTRON_OZONE_PLATFORM_HINT", "auto"),
        ]);
    }
    for (name, value) in variables {
        if !command
            .get_envs()
            .any(|(key, set)| key == name && set.is_some())
        {
            command.env(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(command: &Command, name: &str) -> Option<String> {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value?.to_str().map(str::to_owned))
    }

    #[test]
    fn applications_get_wayland_with_an_x11_fallback() {
        let mut command = Command::new("app");
        command.env("QT_QPA_PLATFORM", "xcb");
        apply(&mut command, 0, OsStr::new("wayland-9"), false);
        assert_eq!(value(&command, "DISPLAY").as_deref(), Some(":0"));
        assert_eq!(
            value(&command, "WAYLAND_DISPLAY").as_deref(),
            Some("wayland-9")
        );
        assert_eq!(
            value(&command, "GDK_BACKEND").as_deref(),
            Some("wayland,x11")
        );
        assert_eq!(value(&command, "QT_QPA_PLATFORM").as_deref(), Some("xcb"));
    }

    #[test]
    fn the_override_restores_x11() {
        let mut command = Command::new("app");
        apply(&mut command, 1, OsStr::new("wayland-9"), true);
        assert_eq!(value(&command, "WAYLAND_DISPLAY"), None);
        assert_eq!(value(&command, "MOZ_ENABLE_WAYLAND").as_deref(), Some("0"));
    }
}
