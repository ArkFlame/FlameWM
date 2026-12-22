use super::*;

/// A user-supplied Chromium secret-storage flag always wins over `FlameWM`'s policy.
pub(super) fn explicit_password_store(args: &[String]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--password-store=") {
            return Some(value.to_owned());
        }
        if arg == "--password-store" {
            return iter.next().cloned();
        }
    }
    None
}

pub(super) const WALLET_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
pub(super) const WALLET_WAIT_ATTEMPTS: usize = 3;
pub(super) const WALLET_WAIT_STEP: Duration = Duration::from_millis(250);

/// Resolve a well-known name without activating it. Subsequent calls target
/// its unique owner so a disappearing service cannot be auto-started.
fn wallet_owner(bus: &flamewm_dbus_reactor::BusPump, name: &str) -> Result<Option<String>, String> {
    use flamewm_dbus_reactor::Message;
    let call = Message::new_method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
    )
    .map_err(|error| format!("D-Bus owner request invalid: {error}"))?
    .append1(name.to_owned());
    match bus.call(call, WALLET_PROBE_TIMEOUT) {
        Ok(reply) => reply
            .read1::<String>()
            .map(Some)
            .map_err(|error| format!("D-Bus owner reply invalid: {error}")),
        Err(error) if error.name() == Some("org.freedesktop.DBus.Error.NameHasNoOwner") => Ok(None),
        Err(error) => Err(format!("D-Bus owner lookup failed: {error}")),
    }
}

/// Ask only an already-running daemon whether the existing wallet is open.
/// No wallet is opened and no secret material is read.
pub(super) fn wallet_ready(version: &str) -> Result<&'static str, String> {
    use flamewm_dbus_reactor::{BusKind, BusPump, Message};
    let bus = BusPump::connect(BusKind::Session)
        .map_err(|error| format!("session bus unavailable: {error}"))?;
    let (selected, service) = match version {
        "5" => ("5", "org.kde.kwalletd5"),
        "6" => ("6", "org.kde.kwalletd6"),
        _ => return Err("browser wallet backend is unknown".to_owned()),
    };
    let owner = wallet_owner(&bus, service)?
        .ok_or_else(|| format!("KWallet {selected} is not running"))?;
    let path = if selected == "6" {
        "/modules/kwalletd6"
    } else {
        "/modules/kwalletd5"
    };
    // Chromium asks KWallet for the network wallet. Query its name only.
    let name_call = Message::new_method_call(&owner, path, "org.kde.KWallet", "networkWallet")
        .map_err(|error| format!("KWallet call invalid: {error}"))?;
    let wallet: String = bus
        .send_with_reply(name_call, WALLET_PROBE_TIMEOUT)
        .map_err(|error| format!("KWallet is not reachable: {error}"))?
        .read1()
        .map_err(|error| format!("KWallet wallet name invalid: {error}"))?;
    if wallet.is_empty() {
        return Err("KWallet has no network wallet configured".to_owned());
    }
    let call = Message::new_method_call(&owner, path, "org.kde.KWallet", "isOpen")
        .map_err(|error| format!("KWallet call invalid: {error}"))?
        .append1(wallet.as_str());
    let reply = bus
        .send_with_reply(call, WALLET_PROBE_TIMEOUT)
        .map_err(|error| format!("KWallet is not reachable: {error}"))?;
    let open: bool = reply
        .read1()
        .map_err(|error| format!("KWallet reply invalid: {error}"))?;
    if !open {
        return Err(format!("KWallet {selected} is locked; unlock it and retry"));
    }
    Ok(selected)
}

/// PAM unlocks asynchronously at login. Wait briefly for the same wallet to
/// become open, then fail closed instead of letting Chromium fall back to a
/// different password store.
pub(super) fn wait_for_wallet(version: &str) -> Result<&'static str, String> {
    let mut last = String::new();
    for attempt in 0..WALLET_WAIT_ATTEMPTS {
        match wallet_ready(version) {
            Ok(selected) => return Ok(selected),
            Err(error) => last = error,
        }
        if attempt + 1 < WALLET_WAIT_ATTEMPTS {
            std::thread::sleep(WALLET_WAIT_STEP);
        }
    }
    Err(last)
}

pub(super) fn auto_wallet_version() -> FlameResult<Option<&'static str>> {
    // `std::env::vars` panics on a non-UTF-8 entry; the launch path must not die on one.
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    Ok(resolve_browser_kwallet_version(&env))
}

/// The secret-storage policy for FlameWM-owned browser launches.
/// Brave gets the existing `KWallet` generation; Helium is left untouched unless
/// its original backend is explicitly opted in. Explicit user flags always win.
pub(super) fn browser_secret_version(
    program: &str,
    args: &[String],
) -> FlameResult<Option<&'static str>> {
    let brave = is_brave_program(program);
    let helium = is_helium_program(program);
    if !brave && !helium {
        return Ok(None);
    }
    if let Some(explicit) = explicit_password_store(args) {
        return Ok(match explicit.as_str() {
            "kwallet6" => Some("6"),
            "kwallet5" => Some("5"),
            "kwallet" => auto_wallet_version()?,
            // A user who chose basic, libsecret or none keeps that choice.
            "basic" | "gnome-libsecret" | "none" => None,
            _ => None,
        });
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
    auto_wallet_version()
}

fn check_kwallet_with(
    version: &str,
    check: impl FnOnce(&str) -> Result<&'static str, String>,
) -> FlameResult<&'static str> {
    if !matches!(version, "5" | "6") {
        return Err(FlameError::new(
            ErrorCode::Unavailable,
            "Browser wallet backend is unknown. Set FLAMEWM_BRAVE_PASSWORD_STORE to the existing backend (kwallet5 or kwallet6), or configure the browser desktop entry with its original --password-store.",
        ));
    }
    check(version).map_err(|error| {
        FlameError::new(
            ErrorCode::Unavailable,
            format!(
                "browser launch paused to protect the existing profile: {error}. \
                 Unlock the existing KWallet wallet, then launch it again."
            ),
        )
    })
}

/// Prepare a child process for a guarded, KDE-compatible browser launch.
/// No wallet is opened or read. Refuse the launch if readiness is unknown.
pub fn prepare_kwallet_guard(command: &mut Command, version: &str) -> FlameResult<()> {
    let selected = check_kwallet_with(version, wait_for_wallet)?;
    command
        .env("XDG_CURRENT_DESKTOP", "KDE")
        .env("XDG_SESSION_DESKTOP", "KDE")
        .env("KDE_SESSION_VERSION", selected);
    Ok(())
}

/// Check a selected wallet without changing an explicitly chosen desktop.
pub fn check_kwallet_guard(version: &str) -> FlameResult<()> {
    check_kwallet_with(version, wait_for_wallet).map(|_| ())
}

/// Build a command which performs the wallet wait in a separate process.
/// WM and shell event loops must never wait on a D-Bus wallet probe.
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
    let explicit_desktop = args.iter().any(|arg| {
        arg.starts_with("XDG_CURRENT_DESKTOP=")
            || arg.starts_with("XDG_SESSION_DESKTOP=")
            || arg.starts_with("KDE_SESSION_VERSION=")
    });
    if explicit_desktop && explicit_password_store(args).is_none() {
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
    let explicit = explicit_password_store(args);
    let version = browser_secret_version(detected_program, args)?;
    let explicitly_opted_out = std::env::var("FLAMEWM_BRAVE_PASSWORD_STORE")
        .is_ok_and(|value| matches!(value.as_str(), "basic" | "none" | "gnome-libsecret"));
    if version.is_none()
        && (explicit
            .as_deref()
            .is_some_and(|value| !value.starts_with("kwallet"))
            || (explicitly_opted_out && explicit.is_none())
            || (is_helium_program(detected_program) && explicit.is_none()))
    {
        return Ok(Command::new(program));
    }
    let mut command = Command::new("flamewm-browser-guard");
    command.arg(version.unwrap_or("unknown"));
    if explicit.as_deref().is_some_and(|value| value != "kwallet") || explicit_desktop {
        command.arg("--preserve-desktop");
    }
    command.arg("--").arg(program);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_rejects_unavailable_wallet_and_invalid_generations() {
        let error = check_kwallet_with("6", |version| {
            assert_eq!(version, "6");
            Err("wallet locked".to_owned())
        })
        .unwrap_err();
        assert!(error.to_string().contains("wallet locked"));
        assert!(check_kwallet_with("7", |_| panic!("invalid generation probed")).is_err());
        assert_eq!(check_kwallet_with("5", |_| Ok("5")).unwrap(), "5");
    }

    #[test]
    fn unknown_backend_never_probes_or_guesses() {
        let error = check_kwallet_with("unknown", |_| panic!("unknown backend probed"))
            .unwrap_err();
        assert!(error.to_string().contains("FLAMEWM_BRAVE_PASSWORD_STORE"));
        assert!(check_kwallet_with("auto", |_| panic!("automatic backend probed")).is_err());
    }
}
