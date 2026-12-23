use super::*;
use crate::browser_profile::SavedBackend;
use flamewm_session_core::BrowserPasswordStore as Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserPolicy {
    Brave,
    Helium,
    Chromium,
}

pub(crate) struct BrowserSpec {
    pub(crate) policy: BrowserPolicy,
    pub(crate) programs: &'static [&'static str],
    pub(crate) desktop_ids: &'static [&'static str],
    pub(crate) data_dir: &'static str,
}

/// Chromium-family browsers recognized by the launch guard. Each entry owns
/// its executable names, desktop IDs and default user-data directory.
pub(crate) const BROWSERS: &[BrowserSpec] = &[
    BrowserSpec {
        policy: BrowserPolicy::Brave,
        programs: &[
            "brave-browser",
            "brave-browser-stable",
            "brave",
            "brave-bin",
        ],
        desktop_ids: &[
            "brave-browser.desktop",
            "brave-browser-stable.desktop",
            "com.brave.Browser.desktop",
        ],
        data_dir: "BraveSoftware/Brave-Browser",
    },
    BrowserSpec {
        policy: BrowserPolicy::Helium,
        programs: &["helium-browser", "helium", "helium-bin", "net.imput.helium"],
        desktop_ids: &["net.imput.helium.desktop"],
        data_dir: "net.imput.helium",
    },
    BrowserSpec {
        policy: BrowserPolicy::Chromium,
        programs: &["google-chrome", "google-chrome-stable", "chrome"],
        desktop_ids: &[
            "google-chrome.desktop",
            "google-chrome-stable.desktop",
            "com.google.Chrome.desktop",
        ],
        data_dir: "google-chrome",
    },
    BrowserSpec {
        policy: BrowserPolicy::Chromium,
        programs: &["chromium", "chromium-browser", "chromium-browser-stable"],
        desktop_ids: &[
            "chromium.desktop",
            "chromium-browser.desktop",
            "org.chromium.Chromium.desktop",
        ],
        data_dir: "chromium",
    },
    BrowserSpec {
        policy: BrowserPolicy::Chromium,
        programs: &["microsoft-edge", "microsoft-edge-stable"],
        desktop_ids: &["microsoft-edge.desktop", "microsoft-edge-stable.desktop"],
        data_dir: "microsoft-edge",
    },
    BrowserSpec {
        policy: BrowserPolicy::Chromium,
        programs: &["vivaldi", "vivaldi-stable", "vivaldi-bin"],
        desktop_ids: &["vivaldi-stable.desktop", "vivaldi.desktop"],
        data_dir: "vivaldi",
    },
    BrowserSpec {
        policy: BrowserPolicy::Chromium,
        programs: &["opera", "opera-stable"],
        desktop_ids: &["opera.desktop", "opera-stable.desktop"],
        data_dir: "opera",
    },
];

pub(crate) fn browser_for_program(program: &str) -> Option<&'static BrowserSpec> {
    let name = Path::new(program).file_name()?.to_str()?;
    BROWSERS.iter().find(|spec| spec.programs.contains(&name))
}

pub(crate) fn browser_for_desktop_id(id: &str) -> Option<&'static BrowserSpec> {
    BROWSERS.iter().find(|spec| spec.desktop_ids.contains(&id))
}

/// Brave and Helium have a per-browser opt-in variable. Unknown wrappers keep
/// the historical Brave setting; recognized Chromium browsers do not inherit it.
#[must_use]
pub fn browser_password_store_env(program: &str) -> Option<&'static str> {
    match browser_for_program(program).map(|spec| spec.policy) {
        Some(BrowserPolicy::Helium) => Some("FLAMEWM_HELIUM_PASSWORD_STORE"),
        Some(BrowserPolicy::Chromium) => None,
        Some(BrowserPolicy::Brave) | None => Some("FLAMEWM_BRAVE_PASSWORD_STORE"),
    }
}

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
/// Brave uses the browser's native wallet selection. Helium is left untouched
/// unless opted in. Explicit user flags always win.
pub(super) fn browser_secret_version(
    program: &str,
    args: &[String],
) -> FlameResult<Option<&'static str>> {
    if browser_for_program(program).is_none() {
        return Ok(None);
    }
    match explicit_password_store(args) {
        Store::KWallet5 => return Ok(Some("5")),
        Store::KWallet6 => return Ok(Some("6")),
        Store::Other => return Ok(None),
        Store::Ambiguous => return Ok(Some("unknown")),
        Store::Unspecified => {}
    }
    if is_helium_program(program) {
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
    if !is_brave_program(program) {
        return Ok(Some("auto"));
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
    // Chromium handles wallet activation and unlock prompts.
    Ok(Some("brave-native"))
}

/// Replace the command with the same execution plus one leading browser switch.
/// A leading switch precedes every original argument, including any `--`.
fn prepend_switch(command: &mut Command, switch: &str) {
    let args = command
        .get_args()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    let program = command.get_program().to_os_string();
    let envs = command
        .get_envs()
        .map(|(name, value)| (name.to_os_string(), value.map(std::ffi::OsString::from)))
        .collect::<Vec<_>>();
    let current_dir = command.get_current_dir().map(Path::to_path_buf);
    let mut rebuilt = Command::new(program);
    rebuilt.arg(switch);
    rebuilt.args(args);
    for (name, value) in envs {
        match value {
            Some(value) => rebuilt.env(name, value),
            None => rebuilt.env_remove(name),
        };
    }
    if let Some(current_dir) = current_dir {
        rebuilt.current_dir(current_dir);
    }
    *command = rebuilt;
}

/// Plasma supplies these variables at session startup. Scope them to Brave so `FlameWM` and its other
/// applications retain their real desktop identity. With no `KWallet` installed,
/// leave the browser's environment unchanged and let it start normally.
fn configure_brave_wallet(command: &mut Command, installed: (bool, bool)) {
    let version = if installed.1 {
        "6"
    } else if installed.0 {
        "5"
    } else {
        return;
    };
    command
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .env("KDE_FULL_SESSION", "true")
        .env("KDE_SESSION_VERSION", version);
}

/// Prepare a browser without blocking it on wallet discovery. Brave selects
/// its backend using the Plasma environment. Other Chromium profiles retain recorded
/// backend handling for compatibility.
pub fn prepare_kwallet_guard(command: &mut Command, version: &str) -> FlameResult<()> {
    if version != "auto" && version != "brave-native" {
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
            Store::Ambiguous => return Ok(()),
            Store::Unspecified => {}
        }
    }
    let program = command.get_program();
    if version == "brave-native" {
        // Desktop entries can use a wrapper with an unrelated executable name.
        if command.get_args().all(|arg| arg.to_str().is_some()) {
            configure_brave_wallet(
                command,
                flamewm_session_core::installed_kwallet_generations(),
            );
        }
        return Ok(());
    }
    let spec = program.to_str().and_then(browser_for_program);
    // Older overlays passed `auto` for Brave wrappers such as brave-cdp.
    // The new overlays identify Brave explicitly with `brave-native`.
    let legacy_brave_wrapper = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("brave-"));
    if legacy_brave_wrapper || spec.is_some_and(|spec| spec.policy == BrowserPolicy::Brave) {
        // Non-UTF-8 arguments are passed through without changing the environment.
        if command.get_args().all(|arg| arg.to_str().is_some()) {
            configure_brave_wallet(
                command,
                flamewm_session_core::installed_kwallet_generations(),
            );
        }
        return Ok(());
    }
    let Some(spec) = spec else {
        return Ok(());
    };
    if spec.policy != BrowserPolicy::Chromium {
        return Ok(());
    }
    let saved = crate::browser_profile::saved_backend(command);
    let wallet = match saved {
        SavedBackend::NewProfile | SavedBackend::Unknown => return Ok(()),
        SavedBackend::KWallet5 => {
            Some(("5", flamewm_session_core::installed_kwallet_generations().0))
        }
        SavedBackend::KWallet6 => {
            Some(("6", flamewm_session_core::installed_kwallet_generations().1))
        }
        SavedBackend::Other => None,
    };
    let switch = match wallet {
        Some((generation, installed)) => {
            if !installed {
                return Ok(());
            }
            format!("--password-store=kwallet{generation}")
        }
        None => "--password-store=gnome-libsecret".to_owned(),
    };
    prepend_switch(command, &switch);
    Ok(())
}

/// Accept legacy overlay values. Wallet availability and unknown switches must
/// never prevent the browser from starting.
pub fn check_kwallet_guard(_version: &str) -> FlameResult<()> {
    Ok(())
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
    // browser. Its desktop ID still identifies the launch as Chromium-family.
    let program_spec = browser_for_program(program);
    let desktop_spec = app_id.and_then(|id| browser_for_desktop_id(id.as_str()));
    let spec = match desktop_spec {
        Some(spec) if spec.policy == BrowserPolicy::Brave => Some(spec),
        _ => program_spec.or(desktop_spec),
    };
    let explicit_desktop =
        flamewm_session_core::explicit_desktop_identity(args.iter().map(String::as_str));
    let explicit = explicit_password_store(args);
    // A launch that sets its own KDE identity, or an explicit non-wallet
    // choice, keeps its direct launch.
    if explicit_desktop && explicit == Store::Unspecified {
        return Ok(Command::new(program));
    }
    let Some(spec) = spec else {
        return Ok(Command::new(program));
    };
    let other_chromium = spec.policy == BrowserPolicy::Chromium;
    if explicit == Store::Other
        || (other_chromium && explicit == Store::Unspecified && program_spec.is_none())
    {
        // An unrelated wrapper has no profile path to inspect; leave it alone.
        return Ok(Command::new(program));
    }
    let detected_program = if spec.policy == BrowserPolicy::Brave && !is_brave_program(program) {
        spec.programs[0]
    } else if program_spec.is_some() {
        program
    } else {
        spec.programs[0]
    };
    let version = if other_chromium {
        match explicit {
            Store::KWallet5 => Some("5"),
            Store::KWallet6 => Some("6"),
            Store::Other => None,
            Store::Ambiguous => Some("unknown"),
            Store::Unspecified => Some("auto"),
        }
    } else {
        browser_secret_version(detected_program, args)?
    };
    let explicitly_opted_out = std::env::var("FLAMEWM_BRAVE_PASSWORD_STORE")
        .is_ok_and(|value| matches!(value.as_str(), "basic" | "none" | "gnome-libsecret"));
    if version.is_none()
        && (explicit == Store::Other
            || (explicitly_opted_out && explicit == Store::Unspecified)
            || (spec.policy == BrowserPolicy::Helium && explicit == Store::Unspecified))
    {
        return Ok(Command::new(program));
    }
    if spec.policy == BrowserPolicy::Brave {
        // Launch Brave directly. A stale or missing compatibility helper must
        // not prevent a launch initiated by FlameWM itself.
        let mut command = Command::new(program);
        match version {
            Some("brave-native") => configure_brave_wallet(
                &mut command,
                flamewm_session_core::installed_kwallet_generations(),
            ),
            Some(generation @ ("5" | "6")) if explicit == Store::Unspecified => {
                command.arg(format!("--password-store=kwallet{generation}"));
            }
            Some(store @ ("basic" | "none" | "gnome-libsecret"))
                if explicit == Store::Unspecified =>
            {
                command.arg(format!("--password-store={store}"));
            }
            _ => {}
        }
        return Ok(command);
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
    fn non_brave_desktop_uses_auto_guard_and_explicit_switches() {
        let id = DesktopAppId::new("chromium.desktop");
        let argv = vec!["chromium".to_owned()];
        let command = browser_launch_command("chromium", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "flamewm-browser-guard");
        assert_eq!(
            command.get_args().next(),
            Some(std::ffi::OsStr::new("auto"))
        );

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
    fn every_chromium_family_browser_reaches_the_guard() {
        for (program, desktop_id) in [
            ("google-chrome", "google-chrome.desktop"),
            ("google-chrome-stable", "com.google.Chrome.desktop"),
            ("chromium", "org.chromium.Chromium.desktop"),
            ("microsoft-edge", "microsoft-edge.desktop"),
            ("vivaldi-stable", "vivaldi-stable.desktop"),
            ("opera", "opera.desktop"),
        ] {
            let argv = vec![program.to_owned()];
            let from_program = browser_launch_command(program, &argv, None).unwrap();
            assert_eq!(
                from_program.get_program(),
                "flamewm-browser-guard",
                "{program}"
            );
            assert_eq!(
                from_program.get_args().next(),
                Some(std::ffi::OsStr::new("auto"))
            );
            let id = DesktopAppId::new(desktop_id);
            let from_desktop = browser_launch_command(program, &argv, Some(&id)).unwrap();
            assert_eq!(
                from_desktop.get_program(),
                "flamewm-browser-guard",
                "{desktop_id}"
            );
        }
        // A wrapper desktop launch with no profile path to inspect is left alone.
        let id = DesktopAppId::new("google-chrome.desktop");
        let argv = vec!["custom-wrapper".to_owned()];
        let command = browser_launch_command("custom-wrapper", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "custom-wrapper");
    }

    #[test]
    fn brave_binary_under_chromium_desktop_id_uses_native_launch() {
        let id = DesktopAppId::new("chromium.desktop");
        let argv = vec!["brave-browser".to_owned()];
        let command = browser_launch_command("brave-browser", &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), "brave-browser");
    }

    #[test]
    fn brave_desktop_wrapper_launches_without_an_installed_guard() {
        let id = DesktopAppId::new("com.brave.Browser.desktop");
        let argv = vec![
            "/home/user/.local/bin/brave-cdp".to_owned(),
            "https://example.org".to_owned(),
        ];
        let command = browser_launch_command(&argv[0], &argv, Some(&id)).unwrap();
        assert_eq!(command.get_program(), argv[0].as_str());
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn brave_launch_preserves_ambiguous_switches_and_ignores_trailing_environment_words() {
        let brave = |extra: &[&str]| -> Vec<String> {
            std::iter::once("brave-browser")
                .chain(extra.iter().copied())
                .map(str::to_owned)
                .collect()
        };
        // An ambiguous switch is forwarded unchanged for the browser to interpret.
        let command =
            browser_launch_command("brave-browser", &brave(&["--password-store=kwallet"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "brave-browser");
        assert_eq!(command.get_args().count(), 0);
        // A URI or argument that looks like a desktop identity is not environment.
        let command =
            browser_launch_command("brave-browser", &brave(&["XDG_CURRENT_DESKTOP=KDE"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "brave-browser");
        // An explicit non-KWallet choice keeps its direct launch.
        let command =
            browser_launch_command("brave-browser", &brave(&["--password-store=none"]), None)
                .unwrap();
        assert_eq!(command.get_program(), "brave-browser");
    }

    #[test]
    fn brave_wallet_environment_is_scoped_and_optional() {
        for (installed, expected) in [
            ((false, false), None),
            ((true, false), Some("5")),
            ((false, true), Some("6")),
            ((true, true), Some("6")),
        ] {
            let mut command = Command::new("brave-browser");
            command.arg("--user-data-dir=/example");
            configure_brave_wallet(&mut command, installed);
            let env = command.get_envs().collect::<BTreeMap<_, _>>();
            assert_eq!(
                env.get(std::ffi::OsStr::new("KDE_SESSION_VERSION"))
                    .and_then(|value| *value)
                    .and_then(|value| value.to_str()),
                expected
            );
            assert_eq!(command.get_args().count(), 1);
            if expected.is_some() {
                assert_eq!(
                    env.get(std::ffi::OsStr::new("XDG_CURRENT_DESKTOP"))
                        .and_then(|value| *value)
                        .and_then(|value| value.to_str()),
                    Some("KDE")
                );
            } else {
                assert!(env.is_empty());
            }
        }
    }

    #[test]
    fn recorded_chromium_backend_is_prepended_even_after_a_separator() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-browser-secrets-test-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        let profile = root.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("Local State"),
            br#"{"os_crypt":{"freedesktop_secret":{"backend":"gnome-libsecret"}}}"#,
        )
        .unwrap();
        let mut command = Command::new("opera");
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .args(["--", "https://example.invalid/"]);
        prepare_kwallet_guard(&mut command, "auto").unwrap();
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(args[0], "--password-store=gnome-libsecret");
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.invalid/")
        );
        assert_eq!(args.len(), 4);
        std::fs::remove_dir_all(root).unwrap();
    }
}
