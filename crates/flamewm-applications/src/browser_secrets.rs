use super::*;
use flamewm_session_core::BrowserPasswordStore as Store;

pub(super) fn explicit_password_store(
    args: &[String],
) -> flamewm_session_core::BrowserPasswordStore {
    flamewm_session_core::browser_password_store(args.iter().skip(1).map(String::as_str))
}

pub(super) fn auto_wallet_version() -> FlameResult<Option<&'static str>> {
    // `std::env::vars` panics on a non-UTF-8 entry; the launch path must not die on one.
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    Ok(resolve_browser_kwallet_version(&env))
}

/// The secret-storage policy for FlameWM-owned browser launches.
/// Brave's recorded backend is resolved by the guard process; Helium is left
/// untouched unless its original backend is explicitly opted in. Explicit user
/// flags always win.
pub(super) fn browser_secret_version(
    program: &str,
    args: &[String],
) -> FlameResult<Option<&'static str>> {
    let brave = is_brave_program(program);
    let helium = is_helium_program(program);
    if !brave && !helium {
        return Ok(None);
    }
    match explicit_password_store(args) {
        Store::KWallet5 => return Ok(Some("5")),
        Store::KWallet6 => return Ok(Some("6")),
        Store::Other => return Ok(None),
        Store::Ambiguous => return Ok(Some("unknown")),
        Store::Unspecified => {}
    }
    if helium {
        // Helium's portal/OSCrypt path is not assumed to be KWallet. Only an
        // explicit opt-in applies the KWallet contract to it.
        return Ok(
            match std::env::var("FLAMEWM_HELIUM_PASSWORD_STORE").as_deref() {
                Ok("kwallet6") => Some("6"),
                Ok("kwallet5") => Some("5"),
                _ => None,
            },
        );
    }
    if let Ok(value) = std::env::var("FLAMEWM_BRAVE_PASSWORD_STORE") {
        match value.as_str() {
            "kwallet5" => return Ok(Some("5")),
            "kwallet6" => return Ok(Some("6")),
            "basic" => return Ok(Some("basic")),
            "none" => return Ok(Some("none")),
            "gnome-libsecret" => return Ok(Some("gnome-libsecret")),
            _ => {}
        }
    }
    let selected = auto_wallet_version()?;
    if selected.is_some() {
        return Ok(selected);
    }
    // Let Chromium select its saved backend and perform KDE's normal D-Bus
    // activation and unlock prompt. A running daemon is not required yet.
    Ok(Some("auto"))
}

/// Leave an existing non-KWallet or unidentified profile's desktop identity
/// untouched. Chromium owns activation and any unlock prompt.
pub fn prepare_kwallet_guard(command: &mut Command, version: &str) -> FlameResult<()> {
    if version != "auto" {
        return check_kwallet_guard(version);
    }
    // Explicit switches remain authoritative even for older generated overlays.
    let args = command
        .get_args()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>();
    if let Some(args) = args {
        use flamewm_session_core::{BrowserPasswordStore as Store, browser_password_store};
        match browser_password_store(args.iter().copied()) {
            Store::KWallet5 | Store::KWallet6 | Store::Other => return Ok(()),
            Store::Ambiguous => return check_kwallet_guard("unknown"),
            Store::Unspecified => {}
        }
    }
    use crate::browser_profile::SavedBackend;
    let saved = crate::browser_profile::saved_backend(command);
    let (generation, installed) = match saved {
        SavedBackend::KWallet5 => ("5", flamewm_session_core::installed_kwallet_generations().0),
        SavedBackend::KWallet6 => ("6", flamewm_session_core::installed_kwallet_generations().1),
        SavedBackend::Other => {
            // Keep the recorded libsecret backend authoritative even if the
            // ambient desktop would otherwise choose KWallet as a fallback.
            if command.get_args().any(|arg| arg == "--") {
                return Err(FlameError::new(
                    ErrorCode::Unavailable,
                    "Cannot safely select the recorded browser backend after an argument separator. Set its original --password-store explicitly.",
                ));
            }
            command.arg("--password-store=gnome-libsecret");
            return Ok(());
        }
        SavedBackend::NewProfile => return Ok(()),
        SavedBackend::Unknown => {
            return Err(FlameError::new(
                ErrorCode::Unavailable,
                "The existing browser profile's encryption backend could not be identified. Select its original --password-store explicitly or set FLAMEWM_BRAVE_PASSWORD_STORE to the verified existing backend.",
            ));
        }
    };
    if !installed {
        return Err(FlameError::new(
            ErrorCode::Unavailable,
            format!(
                "This profile identifies KWallet {generation}, which was not found. Restore that wallet service before launching."
            ),
        ));
    }
    command
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .env("XDG_SESSION_DESKTOP", "KDE")
        .env("KDE_SESSION_VERSION", generation);
    Ok(())
}

/// Validate the requested generation without preventing the browser from
/// activating KWallet or displaying its normal unlock prompt.
pub fn check_kwallet_guard(version: &str) -> FlameResult<()> {
    if matches!(
        version,
        "5" | "6" | "auto" | "basic" | "none" | "gnome-libsecret"
    ) {
        Ok(())
    } else {
        Err(FlameError::new(
            ErrorCode::Unavailable,
            "Browser wallet backend is ambiguous. Select the existing backend with a single --password-store switch.",
        ))
    }
}

/// Build the guard command in a separate process so profile inspection never
/// blocks the window manager.
pub(super) fn browser_launch_command(
    program: &str,
    args: &[String],
    app_id: Option<&DesktopAppId>,
) -> FlameResult<Command> {
    if Path::new(program).file_name() == Some(std::ffi::OsStr::new("flamewm-browser-guard")) {
        // The generated desktop entry already delegates to the guard.
        return Ok(Command::new(program));
    }
    // A desktop entry may invoke a wrapper whose basename is unrelated to the
    // browser. Its desktop ID still identifies the launch as Chromium.
    let chromium_entry =
        app_id.is_some_and(|id| flamewm_session_core::CHROMIUM_DESKTOP_IDS.contains(&id.as_str()));
    let other_chromium = chromium_entry
        && app_id.is_some_and(|id| !flamewm_session_core::is_brave_desktop_id(id.as_str()))
        && !is_brave_program(program);
    let explicit_desktop =
        flamewm_session_core::explicit_desktop_identity(args.iter().map(String::as_str));
    let explicit = explicit_password_store(args);
    // Other browsers retain their own backend selection unless they request a wallet.
    if (other_chromium || explicit_desktop) && explicit == Store::Unspecified {
        return Ok(Command::new(program));
    }
    let detected_program = if chromium_entry {
        "brave-browser"
    } else {
        program
    };
    if !is_brave_program(detected_program) && !is_helium_program(detected_program) {
        return Ok(Command::new(program));
    }
    let version = if other_chromium {
        match explicit {
            Store::KWallet5 => Some("5"),
            Store::KWallet6 => Some("6"),
            Store::Other | Store::Unspecified => None,
            Store::Ambiguous => Some("unknown"),
        }
    } else {
        browser_secret_version(detected_program, args)?
    };
    let explicitly_opted_out = std::env::var("FLAMEWM_BRAVE_PASSWORD_STORE")
        .is_ok_and(|value| matches!(value.as_str(), "basic" | "none" | "gnome-libsecret"));
    if version.is_none()
        && (explicit == Store::Other
            || (explicitly_opted_out && explicit == Store::Unspecified)
            || (is_helium_program(detected_program) && explicit == Store::Unspecified))
    {
        return Ok(Command::new(program));
    }
    let mut command = Command::new("flamewm-browser-guard");
    command.arg(version.unwrap_or("unknown"));
    if explicit != Store::Unspecified || explicit_desktop {
        command.arg("--preserve-desktop");
    }
    command.arg("--").arg(program);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_brave_desktop_does_not_inherit_brave_wallet_selection() {
        let id = DesktopAppId::new("chromium.desktop");
        let argv = vec!["chromium".to_owned()];
        let command = browser_launch_command("chromium", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "chromium");
        assert!(command.get_args().next().is_none());

        for (flag, expected) in [
            ("--password-store=kwallet5", "5"),
            ("--password-store=kwallet", "unknown"),
        ] {
            let argv = vec!["chromium".to_owned(), flag.to_owned()];
            let command = browser_launch_command("chromium", &argv, Some(&id)).unwrap();
            assert_eq!(
                command.get_args().next(),
                Some(std::ffi::OsStr::new(expected))
            );
        }
        let argv = vec!["chromium".to_owned(), "--password-store=basic".to_owned()];
        let command = browser_launch_command("chromium", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "chromium");
    }

    #[test]
    fn brave_binary_under_chromium_desktop_id_keeps_brave_guard() {
        let id = DesktopAppId::new("chromium.desktop");
        let argv = vec!["brave-browser".to_owned()];
        let command = browser_launch_command("brave-browser", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "flamewm-browser-guard");
    }

    #[test]
    fn launch_routing_guards_ambiguous_and_ignores_trailing_environment_words() {
        let brave = |extra: &[&str]| -> Vec<String> {
            std::iter::once("brave-browser")
                .chain(extra.iter().copied())
                .map(str::to_owned)
                .collect()
        };
        // An ambiguous switch reaches the guard as `unknown`; the guard refuses without probing.
        let command =
            browser_launch_command("brave-browser", &brave(&["--password-store=kwallet"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "flamewm-browser-guard");
        assert!(command.get_args().any(|arg| arg == "unknown"));
        // A URI or argument that looks like a desktop identity is not environment.
        let command =
            browser_launch_command("brave-browser", &brave(&["XDG_CURRENT_DESKTOP=KDE"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "flamewm-browser-guard");
        // An explicit non-KWallet choice keeps its direct launch.
        let command =
            browser_launch_command("brave-browser", &brave(&["--password-store=none"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "brave-browser");
    }
}
