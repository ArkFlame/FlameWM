//! The one place that builds a `notify-send` child, for processes that notify without a bus
//! connection. The caller spawns the command with its own non-blocking, reaping launcher, so
//! priority, application identity and stdio stay that caller's policy.

use std::process::Command;

/// `notify-send --app-name=<app_name> [--urgency=<urgency>] <args>`. `args` are passed verbatim,
/// including any `--` end-of-options marker.
#[must_use]
pub fn command(app_name: &str, urgency: Option<&str>, args: &[&str]) -> Command {
    let mut command = Command::new("notify-send");
    command.arg(format!("--app-name={app_name}"));
    if let Some(urgency) = urgency {
        command.arg(format!("--urgency={urgency}"));
    }
    command.args(args);
    command
}
