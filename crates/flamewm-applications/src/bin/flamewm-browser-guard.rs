//! Guard an automatically selected `KWallet` before launching a browser.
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
