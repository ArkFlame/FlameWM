//! The desktop identity a launched application receives.
//!
//! Chromium, Electron and `libsecret` clients choose their secret store from the desktop name. An
//! unknown name makes Chromium fall back to its built-in key, which cannot decrypt what was saved
//! under Plasma, and it drops those cookies. Applications therefore get the identity a Plasma
//! session gives them, whichever way `FlameWM` starts them. `FlameWM`'s own processes keep theirs.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

/// The desktop name FlameWM's own session environment gives its children.
const SESSION_DESKTOP: &str = "FlameWM";

/// Startup notification identifier supplied by the desktop launcher.
pub const DESKTOP_STARTUP_ID_ENV: &str = "DESKTOP_STARTUP_ID";

/// Session type a client on `XWayland` must see. Electron 38 and later start as a native Wayland
/// client whenever `XDG_SESSION_TYPE=wayland`; on `XWayland` the compositor has removed
/// `WAYLAND_DISPLAY`, so that client cannot connect and exits. `x11` keeps it on `XWayland`.
const XWAYLAND_SESSION_TYPE: &str = "x11";

/// Return the launch notification ID when the launcher supplied one.
#[must_use]
pub fn desktop_startup_id() -> Option<String> {
    std::env::var(DESKTOP_STARTUP_ID_ENV)
        .ok()
        .filter(|id| !id.is_empty())
}

/// Apply Plasma's identity to a command about to start an application or a user shell, and the
/// session type a child on `XWayland` must see.
///
/// The identity changes nothing without `KWallet`, with `FLAMEWM_WALLET=off`, when the launch
/// already names a desktop, or when the program is part of `FlameWM`. The session type applies to
/// every application that runs on `XWayland`, whatever the identity.
pub fn apply_app_identity(command: &mut Command) {
    apply_xwayland_session_type(command, |name| std::env::var_os(name));
    apply(command, identity_variables());
}

/// Whether the program is one of `FlameWM`'s own processes, which keep their own environment.
fn is_own_program(command: &Command) -> bool {
    Path::new(command.get_program())
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with("flamewm"))
}

/// Whether this command ends up on `XWayland`: a non-empty `DISPLAY` and no `WAYLAND_DISPLAY`.
///
/// The compositor removes `WAYLAND_DISPLAY` on the command itself. A launch from a program that
/// already runs on `XWayland` (the shell, a terminal) changes neither, so the inherited values
/// count too, when the inherited session still claims to be `wayland`.
fn runs_on_xwayland(command: &Command, inherited: impl Fn(&str) -> Option<OsString>) -> bool {
    let set_here = |name: &str| {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.map(OsStr::to_os_string))
    };
    let effective = |name: &str| set_here(name).unwrap_or_else(|| inherited(name));
    let present = |name: &str| effective(name).is_some_and(|value| !value.is_empty());
    present("DISPLAY")
        && !present("WAYLAND_DISPLAY")
        && (set_here("WAYLAND_DISPLAY").is_some()
            || inherited("XDG_SESSION_TYPE").is_some_and(|value| value == "wayland"))
}

/// Sets `XDG_SESSION_TYPE=x11` on an `XWayland` child, unless the launch already names one.
fn apply_xwayland_session_type(
    command: &mut Command,
    inherited: impl Fn(&str) -> Option<OsString>,
) {
    if is_own_program(command)
        || !runs_on_xwayland(command, inherited)
        || command.get_envs().any(|(key, _)| key == "XDG_SESSION_TYPE")
    {
        return;
    }
    command.env("XDG_SESSION_TYPE", XWAYLAND_SESSION_TYPE);
}

/// The identity variables a launched application receives, or `None` when nothing applies.
#[must_use]
pub fn identity_variables() -> Option<[(&'static str, &'static str); 3]> {
    if std::env::var_os("FLAMEWM_WALLET").is_some_and(|value| value == "off") {
        return None;
    }
    identity_for(crate::installed_kwallet_generations())
}

fn identity_for((kwallet5, kwallet6): (bool, bool)) -> Option<[(&'static str, &'static str); 3]> {
    let version = match (kwallet5, kwallet6) {
        (_, true) => "6",
        (true, false) => "5",
        (false, false) => return None,
    };
    Some([
        ("XDG_CURRENT_DESKTOP", "KDE"),
        ("KDE_FULL_SESSION", "true"),
        ("KDE_SESSION_VERSION", version),
    ])
}

fn apply(command: &mut Command, identity: Option<[(&'static str, &'static str); 3]>) {
    let Some(identity) = identity else { return };
    // FlameWM's own session environment names FlameWM on every child it starts, autostart included.
    // That is the session's identity, not a choice the launch made, so it must not suppress the identity.
    let named = command.get_envs().any(|(key, value)| {
        key == "XDG_CURRENT_DESKTOP"
            && value.is_some_and(|value| value != OsStr::new(SESSION_DESKTOP))
    });
    if is_own_program(command) || named {
        return;
    }
    for (key, value) in identity {
        command.env(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(command: &Command) -> Vec<(String, String)> {
        command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into(),
                    value?.to_string_lossy().into(),
                ))
            })
            .collect()
    }

    #[test]
    fn every_application_gets_the_plasma_identity_however_it_is_wrapped() {
        for program in ["helium", "nice", "code", "/bin/bash"] {
            let mut command = Command::new(program);
            apply(&mut command, identity_for((true, true)));
            assert_eq!(
                identity(&command),
                [
                    ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
                    ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
                    ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
                ],
                "{program}"
            );
        }
    }

    #[test]
    fn own_processes_named_desktops_and_walletless_systems_are_left_alone() {
        let mut own = Command::new("/usr/bin/flamewm-explorer");
        apply(&mut own, identity_for((true, true)));
        assert!(identity(&own).is_empty());

        let mut named = Command::new("app");
        named.env("XDG_CURRENT_DESKTOP", "GNOME");
        apply(&mut named, identity_for((true, true)));
        assert_eq!(identity(&named).len(), 1);

        // Autostart and other session children carry FlameWM's own session desktop; they still get Plasma's.
        let mut session_child = Command::new("app");
        session_child.env("XDG_CURRENT_DESKTOP", "FlameWM");
        apply(&mut session_child, identity_for((true, true)));
        assert!(
            identity(&session_child)
                .contains(&("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()))
        );

        let mut walletless = Command::new("app");
        apply(&mut walletless, identity_for((false, false)));
        assert!(identity(&walletless).is_empty());
    }
    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    #[test]
    fn a_launch_from_an_xwayland_program_is_told_the_session_is_x11() {
        let shell_env = |name: &str| match name {
            "DISPLAY" => Some(OsString::from(":0")),
            "XDG_SESSION_TYPE" => Some(OsString::from("wayland")),
            _ => None,
        };
        let mut child = Command::new("tuxedo-control-center");
        apply_xwayland_session_type(&mut child, shell_env);
        assert!(identity(&child).contains(&("XDG_SESSION_TYPE".to_owned(), "x11".to_owned())));
    }

    fn xwayland_child(program: &str) -> Command {
        let mut command = Command::new(program);
        command.env("DISPLAY", ":0").env_remove("WAYLAND_DISPLAY");
        command
    }

    #[test]
    fn xwayland_children_are_told_to_use_an_x11_session_type() {
        let mut child = xwayland_child("tuxedo-control-center");
        apply_xwayland_session_type(&mut child, no_env);
        let envs = identity(&child);
        assert!(envs.contains(&("XDG_SESSION_TYPE".to_owned(), "x11".to_owned())));
        assert!(envs.contains(&("DISPLAY".to_owned(), ":0".to_owned())));
    }

    #[test]
    fn native_wayland_children_keep_the_inherited_session_type() {
        let mut native = Command::new("app");
        native.env("WAYLAND_DISPLAY", "wayland-flame");
        apply_xwayland_session_type(&mut native, no_env);
        assert!(
            identity(&native)
                .iter()
                .all(|(key, _)| key != "XDG_SESSION_TYPE")
        );
    }

    #[test]
    fn a_display_the_compositor_did_not_remove_wayland_for_is_not_xwayland() {
        let mut x11_session = Command::new("app");
        x11_session.env("DISPLAY", ":0");
        apply_xwayland_session_type(&mut x11_session, no_env);
        assert!(
            identity(&x11_session)
                .iter()
                .all(|(key, _)| key != "XDG_SESSION_TYPE")
        );
    }

    #[test]
    fn an_empty_display_is_not_xwayland() {
        let mut child = Command::new("app");
        child.env("DISPLAY", "").env_remove("WAYLAND_DISPLAY");
        apply_xwayland_session_type(&mut child, no_env);
        assert!(
            identity(&child)
                .iter()
                .all(|(key, _)| key != "XDG_SESSION_TYPE")
        );
    }

    #[test]
    fn an_explicit_session_type_from_the_launch_wins() {
        let mut child = xwayland_child("app");
        child.env("XDG_SESSION_TYPE", "wayland");
        apply_xwayland_session_type(&mut child, no_env);
        let envs = identity(&child);
        assert!(envs.contains(&("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned())));
    }

    #[test]
    fn flamewm_processes_on_xwayland_keep_their_session_type() {
        let mut own = xwayland_child("/usr/bin/flamewm-explorer");
        apply_xwayland_session_type(&mut own, no_env);
        assert!(
            identity(&own)
                .iter()
                .all(|(key, _)| key != "XDG_SESSION_TYPE")
        );
    }
}
