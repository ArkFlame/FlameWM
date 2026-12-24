//! The desktop identity a launched application receives.
//!
//! Chromium, Electron and `libsecret` clients choose their secret store from the desktop name. An
//! unknown name makes Chromium fall back to its built-in key, which cannot decrypt what was saved
//! under Plasma, and it drops those cookies. Applications therefore get the identity a Plasma
//! session gives them, whichever way `FlameWM` starts them. `FlameWM`'s own processes keep theirs.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// Apply Plasma's identity to a command about to start an application or a user shell.
///
/// Nothing changes without `KWallet`, with `FLAMEWM_WALLET=off`, when the launch already names a
/// desktop, or when the program is part of `FlameWM`.
pub fn apply_app_identity(command: &mut Command) {
    if std::env::var_os("FLAMEWM_WALLET").is_some_and(|value| value == "off") {
        return;
    }
    apply(command, crate::installed_kwallet_generations());
}

fn apply(command: &mut Command, (kwallet5, kwallet6): (bool, bool)) {
    let version = match (kwallet5, kwallet6) {
        (_, true) => "6",
        (true, false) => "5",
        (false, false) => return,
    };
    let own = Path::new(command.get_program())
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with("flamewm") && name != "flamewm-browser-guard");
    let named = command
        .get_envs()
        .any(|(key, value)| key == "XDG_CURRENT_DESKTOP" && value.is_some());
    if own || named {
        return;
    }
    command
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .env("KDE_FULL_SESSION", "true")
        .env("KDE_SESSION_VERSION", version);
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
        for program in ["helium", "nice", "code", "/bin/bash", "flamewm-browser-guard"] {
            let mut command = Command::new(program);
            apply(&mut command, (true, true));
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
        apply(&mut own, (true, true));
        assert!(identity(&own).is_empty());

        let mut named = Command::new("app");
        named.env("XDG_CURRENT_DESKTOP", "GNOME");
        apply(&mut named, (true, true));
        assert_eq!(identity(&named).len(), 1);

        let mut walletless = Command::new("app");
        apply(&mut walletless, (false, false));
        assert!(identity(&walletless).is_empty());
    }
}
