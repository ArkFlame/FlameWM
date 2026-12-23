//! Prepare browser launches for the KDE wallet integration.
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

// Older session overlays used `unknown` for an unqualified Brave command.
// Preserve refusal for explicit ambiguous switches and desktop overrides.
fn effective_version(version: &str, preserve_desktop: bool, args: &[std::ffi::OsString]) -> String {
    use flamewm_session_core::{BrowserPasswordStore, browser_password_store};
    if version == "unknown" && !preserve_desktop {
        let words = args
            .iter()
            .map(|arg| arg.to_str())
            .collect::<Option<Vec<_>>>();
        if words
            .is_some_and(|words| browser_password_store(words) == BrowserPasswordStore::Unspecified)
        {
            return "auto".to_owned();
        }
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
    let version = effective_version(&version, preserve_desktop, &args);
    let mut command = Command::new(program);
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
    use super::effective_version;
    use std::ffi::OsString;

    #[test]
    fn old_unqualified_overlay_uses_automatic_kde_identity() {
        assert_eq!(effective_version("unknown", false, &["%U".into()]), "auto");
        assert_eq!(effective_version("unknown", true, &[]), "unknown");
        let args = [OsString::from("--password-store=kwallet")];
        assert_eq!(effective_version("unknown", false, &args), "unknown");
        assert_eq!(effective_version("6", false, &[]), "6");
    }
}
