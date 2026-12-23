//! Guard browser launches against unverified password-store changes.
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

fn fail(message: &str) -> ExitCode {
    let _ = writeln!(std::io::stderr().lock(), "flamewm-browser-guard: {message}");
    // Desktop launchers usually have no terminal. Notification failure must not
    // cause the browser to launch without the guard.
    let _ = Command::new("notify-send")
        .args(["--app-name=FlameWM", "Browser launch paused", message])
        .status();
    ExitCode::FAILURE
}

fn helium_program(program: &std::ffi::OsStr) -> bool {
    std::path::Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                "helium-browser" | "helium" | "helium-bin" | "net.imput.helium"
            )
        })
}

// Older session overlays used `unknown` for an unqualified Brave command.
// Preserve refusal for explicit ambiguous switches and desktop overrides.
fn effective_version(
    version: &str,
    preserve_desktop: bool,
    args: &[std::ffi::OsString],
    opt_in: Option<&str>,
) -> String {
    use flamewm_session_core::{BrowserPasswordStore, browser_password_store};
    let words = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>();
    if !preserve_desktop && let Some(words) = words.as_deref() {
        match browser_password_store(words.iter().copied()) {
            BrowserPasswordStore::KWallet5 => return "5".to_owned(),
            BrowserPasswordStore::KWallet6 => return "6".to_owned(),
            BrowserPasswordStore::Other => return "auto".to_owned(),
            BrowserPasswordStore::Ambiguous => return "unknown".to_owned(),
            BrowserPasswordStore::Unspecified => match opt_in {
                Some("kwallet5") => return "5".to_owned(),
                Some("kwallet6") => return "6".to_owned(),
                Some(value @ ("basic" | "none" | "gnome-libsecret")) => {
                    return value.to_owned();
                }
                _ => {}
            },
        }
    }
    if version == "unknown"
        && !preserve_desktop
        && words.as_deref().is_some_and(|words| {
            browser_password_store(words.iter().copied()) == BrowserPasswordStore::Unspecified
        })
    {
        return "auto".to_owned();
    }
    if !preserve_desktop && matches!(version, "5" | "6") {
        // Old generated overlays may contain a generation inferred from installed
        // packages. Only a current explicit opt-in can force that backend.
        return if opt_in
            == Some(if version == "5" {
                "kwallet5"
            } else {
                "kwallet6"
            }) {
            version.to_owned()
        } else {
            "auto".to_owned()
        };
    }
    if !preserve_desktop && matches!(version, "basic" | "none" | "gnome-libsecret") {
        return if opt_in == Some(version) {
            version.to_owned()
        } else {
            "auto".to_owned()
        };
    }
    version.to_owned()
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(version) = args.next().and_then(|value| value.into_string().ok()) else {
        return fail("Expected a KWallet generation and command.");
    };
    let separator = args.next();
    let preserve_desktop = separator.as_deref() == Some(std::ffi::OsStr::new("--preserve-desktop"));
    if preserve_desktop && args.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
        return fail("Expected -- before the browser command.");
    }
    if !preserve_desktop && separator.as_deref() != Some(std::ffi::OsStr::new("--")) {
        return fail("Expected -- before the browser command.");
    }
    let Some(program) = args.next() else {
        return fail("Missing browser command.");
    };
    let args: Vec<_> = args.collect();
    let opt_in = if helium_program(&program) {
        std::env::var("FLAMEWM_HELIUM_PASSWORD_STORE").ok()
    } else {
        std::env::var("FLAMEWM_BRAVE_PASSWORD_STORE").ok()
    };
    let version = effective_version(&version, preserve_desktop, &args, opt_in.as_deref());
    let mut command = Command::new(program);
    let explicit_store = args.iter().any(|arg| {
        arg.to_str().is_some_and(|arg| {
            arg == "--password-store"
                || arg == "-password-store"
                || arg.starts_with("--password-store=")
                || arg.starts_with("-password-store=")
        })
    });
    if !preserve_desktop && !explicit_store {
        match version.as_str() {
            "5" | "6" => {
                command.arg(format!("--password-store=kwallet{version}"));
            }
            "basic" | "none" | "gnome-libsecret" => {
                command.arg(format!("--password-store={version}"));
            }
            _ => {}
        }
    }
    command.args(args);
    let prepared = if preserve_desktop {
        flamewm_applications::check_kwallet_guard(&version)
    } else {
        flamewm_applications::prepare_kwallet_guard(&mut command, &version)
    };
    if let Err(error) = prepared {
        return fail(&error.to_string());
    }
    let error = command.exec();
    fail(&format!("Could not start browser: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{effective_version, helium_program};
    use std::ffi::{OsStr, OsString};

    #[test]
    fn only_helium_selects_the_helium_opt_in() {
        assert!(helium_program(OsStr::new("/usr/bin/helium-browser")));
        assert!(helium_program(OsStr::new("helium")));
        assert!(!helium_program(OsStr::new("brave-browser")));
        assert!(!helium_program(OsStr::new("/opt/brave wrapper")));
    }

    #[test]
    fn old_unqualified_overlay_requires_automatic_profile_check() {
        assert_eq!(
            effective_version("unknown", false, &["%U".into()], None),
            "auto"
        );
        assert_eq!(effective_version("unknown", true, &[], None), "unknown");
        let args = [OsString::from("--password-store=kwallet")];
        assert_eq!(effective_version("unknown", false, &args, None), "unknown");
        assert_eq!(effective_version("6", false, &[], None), "auto");
        assert_eq!(effective_version("6", false, &[], Some("kwallet6")), "6");
        assert_eq!(effective_version("6", true, &[], None), "6");
        assert_eq!(
            effective_version(
                "5",
                false,
                &["--password-store=gnome-libsecret".into()],
                Some("kwallet5")
            ),
            "auto"
        );
        assert_eq!(
            effective_version(
                "5",
                false,
                &["--password-store=kwallet6".into()],
                Some("kwallet5")
            ),
            "6"
        );
    }
}
