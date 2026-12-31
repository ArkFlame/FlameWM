//! `--greeter`: run the compositor as a greetd greeter host and nothing else.
//!
//! The compositor starts the greeter client (`FlameGreet`), skips `XWayland`, the shell autostart, the
//! control API and every user-config read, and exits with the client's status: 0 when the greeter
//! exits after a started session, anything else otherwise.
//!
//! Usage: `flamewm-wayland --greeter [--variant wayland] [--config <path>]`. `GREETD_SOCK` must name a
//! reachable greetd socket. The `x11` variant is not part of this crate.

use std::cell::Cell;
use std::error::Error;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::reexports::calloop::channel::{self, Event};
use smithay::reexports::calloop::{LoopHandle, LoopSignal};

use crate::state::State;

/// The greeter client program. It takes no arguments: `FlameGreet` exits with a usage error on any, so
/// the compositor's `--config` is accepted here and never forwarded.
const CLIENT_PROGRAM: &str = "/usr/bin/FlameGreet";

/// Exit status when the client cannot be waited on or dies without a status.
const CLIENT_LOST: i32 = 1;

/// Set once by `main` when `--greeter` is parsed, before any settings, layout or user-path read.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Marks this process as the greeter host. Call it before anything reads user configuration.
pub(crate) fn mark_active() {
    ACTIVE.store(true, Ordering::Relaxed);
}

/// True in greeter mode. Every user-config reader checks this and takes the product defaults, or the
/// login screen's trusted export, instead of the signed-in user's files and environment.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) config: Option<PathBuf>,
}

/// Parses the arguments after the program name. `Ok(None)` means `--greeter` is absent, so the normal
/// compositor path runs unchanged. Errors are usage errors (exit 2).
pub(crate) fn parse(argv: &[String]) -> Result<Option<Options>, String> {
    if !argv.iter().any(|arg| arg == "--greeter") {
        return Ok(None);
    }
    let mut options = Options::default();
    let mut variant = "wayland";
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--greeter" => {}
            "--variant" => {
                variant = rest
                    .next()
                    .ok_or("--variant needs a value: wayland")?
                    .as_str();
            }
            "--config" => {
                let path = rest.next().ok_or("--config needs a path")?;
                options.config = Some(PathBuf::from(path));
            }
            other => return Err(format!("unknown greeter argument: {other}")),
        }
    }
    match variant {
        "wayland" => Ok(Some(options)),
        "x11" => Err("the x11 greeter variant is not built into flamewm-wayland".into()),
        other => Err(format!("unknown greeter variant: {other}")),
    }
}

/// Preflight before any compositor state exists: `GREETD_SOCK` must be set and accept a connection.
/// The probe connects and drops at once, so greetd sees a closed client and no request.
pub(crate) fn check_socket() -> Result<(), String> {
    let socket = std::env::var_os("GREETD_SOCK")
        .filter(|value| !value.is_empty())
        .ok_or("GREETD_SOCK is not set; --greeter must run under greetd")?;
    UnixStream::connect(&socket).map(drop).map_err(|error| {
        format!(
            "greetd socket {} unreachable: {error}",
            Path::new(&socket).display()
        )
    })
}

/// The client command line: the program with no arguments and this compositor's display.
fn client_command(wayland_display: &str) -> Command {
    let mut command = Command::new(CLIENT_PROGRAM);
    // The client must reach this compositor, whatever greetd put in the environment.
    command.env("WAYLAND_DISPLAY", wayland_display);
    command
}

/// Starts the greeter client and stops the event loop when it exits. The wait happens on a helper
/// thread that reports through a calloop channel, so the loop never polls and idles without timers.
/// The exit status is stored in `exit` for `run` to return.
pub(crate) fn start_client(
    options: &Options,
    wayland_display: &str,
    handle: &LoopHandle<'static, State>,
    signal: LoopSignal,
    exit: Rc<Cell<Option<i32>>>,
) -> Result<(), Box<dyn Error>> {
    if options.config.is_some() {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: --config is not used in greeter mode; FlameGreet reads its fixed config"
        );
    }
    let mut child = client_command(wayland_display).spawn()?;
    let (sender, receiver) = channel::channel::<i32>();
    std::thread::Builder::new()
        .name("flamewm-greeter-wait".into())
        .spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = sender.send(code.unwrap_or(CLIENT_LOST));
        })?;
    handle.insert_source(receiver, move |event, (), _state| {
        let code = match event {
            Event::Msg(code) => code,
            Event::Closed => CLIENT_LOST,
        };
        exit.set(Some(code));
        signal.stop();
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Options, parse};
    use std::path::PathBuf;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn absent_flag_leaves_the_compositor_path_alone() {
        assert_eq!(parse(&args(&["--probe"])), Ok(None));
    }

    #[test]
    fn bare_greeter_uses_wayland_and_no_config() {
        assert_eq!(parse(&args(&["--greeter"])), Ok(Some(Options::default())));
    }

    #[test]
    fn config_and_variant_are_accepted() {
        assert_eq!(
            parse(&args(&[
                "--greeter",
                "--variant",
                "wayland",
                "--config",
                "/etc/x.toml"
            ])),
            Ok(Some(Options {
                config: Some(PathBuf::from("/etc/x.toml")),
            }))
        );
    }

    #[test]
    fn client_is_started_with_no_arguments() {
        let command = super::client_command("wayland-1");
        assert_eq!(command.get_program().to_str(), Some(super::CLIENT_PROGRAM));
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn x11_variant_and_unknown_arguments_are_usage_errors() {
        assert!(parse(&args(&["--greeter", "--variant", "x11"])).is_err());
        assert!(parse(&args(&["--greeter", "--variant", "drm"])).is_err());
        assert!(parse(&args(&["--greeter", "--shell", "x"])).is_err());
        assert!(parse(&args(&["--greeter", "--config"])).is_err());
    }
}
