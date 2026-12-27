//! The desktop identity a launched application receives.
//!
//! Chromium, Electron and `libsecret` clients choose their secret store from the desktop name. An
//! unknown name makes Chromium fall back to its built-in key, which cannot decrypt what was saved
//! under Plasma, and it drops those cookies. Applications therefore get the identity a Plasma
//! session gives them, whichever way `FlameWM` starts them. `FlameWM`'s own processes keep theirs.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// The desktop name FlameWM's own session environment gives its children.
const SESSION_DESKTOP: &str = "FlameWM";

/// Startup notification identifier supplied by the desktop launcher.
pub const DESKTOP_STARTUP_ID_ENV: &str = "DESKTOP_STARTUP_ID";

/// Return the launch notification ID when the launcher supplied one.
#[must_use]
pub fn desktop_startup_id() -> Option<String> {
    std::env::var(DESKTOP_STARTUP_ID_ENV)
        .ok()
        .filter(|id| !id.is_empty())
}

/// Apply Plasma's identity to a command about to start an application or a user shell.
///
/// Nothing changes without `KWallet`, with `FLAMEWM_WALLET=off`, when the launch already names a
/// desktop, or when the program is part of `FlameWM`.
pub fn apply_app_identity(command: &mut Command) {
    apply(command, identity_variables());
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
    let own = Path::new(command.get_program())
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with("flamewm"));
    // FlameWM's own session environment names FlameWM on every child it starts, autostart included.
    // That is the session's identity, not a choice the launch made, so it must not suppress the identity.
    let named = command.get_envs().any(|(key, value)| {
        key == "XDG_CURRENT_DESKTOP"
            && value.is_some_and(|value| value != OsStr::new(SESSION_DESKTOP))
    });
    if own || named {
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
}
