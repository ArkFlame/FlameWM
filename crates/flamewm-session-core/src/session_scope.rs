//! Places the desktop session's components in systemd's `session.slice`, as Plasma does with its
//! `Slice=session.slice` units (`.vendor/kwin-master/plasma-kwin_wayland.service.in`,
//! `.vendor/plasma-workspace/ksmserver/plasma-ksmserver.service.in`). The desktop and shell then
//! get the session's CPU, IO and memory weights instead of competing with applications, which
//! launch in `app.slice` with `CPUWeight=100`.
//!
//! The compositor is not wrapped here. The native backend finds its login session by the cgroup of
//! its own PID (`GetSessionByPID`) before it takes the DRM device, and a process inside
//! `session.slice` belongs to no session. It stays in the login session scope, with the weights of
//! that scope, and XWayland, which the compositor starts, stays there with it.
//!
//! `systemd-run --scope` creates the scope and then execs the target in the same process, so the
//! supervisor's child handle, its PID and its exit status are unchanged. Without a user manager, or
//! when a transient scope cannot be created, the command is the plain program.

use std::ffi::OsStr;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The user slice Plasma's session units use.
pub const SESSION_SLICE: &str = "session.slice";
/// Weights are relative to the default of 100 that app scopes set explicitly.
const CPU_WEIGHT: &str = "CPUWeight=200";
const IO_WEIGHT: &str = "IOWeight=200";
/// Best-effort protection from reclaim for the desktop and shell.
const MEMORY_LOW: &str = "MemoryLow=256M";

/// Bounds the one-time `systemd-run` probe. The caller is the session or the compositor, so a user
/// manager that never answers must not hang them: a timeout counts as "not usable".
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Step between checks of the running probe: short enough that a quick probe costs almost nothing.
const PROBE_POLL: Duration = Duration::from_millis(10);

/// Per-process sequence for scope names; unique for this process lifetime.
static SCOPE_SEQ: AtomicU64 = AtomicU64::new(0);
/// Result of the one-time probe, cached for the process lifetime.
static SCOPE_PROBE: OnceLock<bool> = OnceLock::new();

/// Command that starts `program` as a component of the desktop session: inside a transient scope in
/// `session.slice` when the user manager can create one, otherwise the plain program.
///
/// A program that is not an executable absolute path is spawned unwrapped, so a missing binary still
/// fails at spawn time: `systemd-run` would start fine and report the failure only after its exit.
pub fn component_command(program: &OsStr) -> Command {
    wrap(program, user_scopes_usable() && is_executable_path(program))
}

fn is_executable_path(program: &OsStr) -> bool {
    let path = std::path::Path::new(program);
    path.is_absolute() && flamewm_api::paths::is_executable_file(path)
}

/// Builds the wrapped command, or the plain one when `usable` is false. Arguments added to the
/// returned command are passed to `program` after the `--` separator.
fn wrap(program: &OsStr, usable: bool) -> Command {
    if !usable {
        return Command::new(program);
    }
    let seq = SCOPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut command = Command::new("systemd-run");
    command
        .args(["--user", "--scope", "--collect", "--quiet"])
        .arg(format!("--slice={SESSION_SLICE}"))
        .arg(format!(
            "--unit=flamewm-session-{}-{seq}",
            std::process::id()
        ))
        .args([
            "-p",
            CPU_WEIGHT,
            "-p",
            IO_WEIGHT,
            "-p",
            MEMORY_LOW,
            "-p",
            "Delegate=no",
            "--",
        ])
        .arg(program);
    command
}

/// True when a systemd user manager is present for this session: systemd is the init, and the
/// runtime directory holds its socket directory.
pub fn user_manager_present() -> bool {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    std::path::Path::new("/run/systemd/system").is_dir()
        && std::path::Path::new(&runtime).join("systemd").is_dir()
}

/// True when `systemd-run --user --scope` can create a transient scope. Cached after the first call.
/// The check runs once per process, bounded by [`PROBE_TIMEOUT`].
pub fn user_scopes_usable() -> bool {
    *SCOPE_PROBE.get_or_init(|| user_manager_present() && probe_scopes())
}

/// `systemd-run --user --scope -- /bin/true` exits 0 only when a transient scope can be created.
fn probe_scopes() -> bool {
    let mut command = Command::new("systemd-run");
    command
        .args(["--user", "--scope", "--quiet", "--", "/bin/true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    run_bounded_probe(command, PROBE_TIMEOUT)
}

/// Runs `command` and reports whether it exits 0 within `timeout`. A probe still running at the
/// deadline is killed and reaped, so a user manager that never answers leaves no `systemd-run`
/// behind; the caller stops waiting at the same deadline.
fn run_bounded_probe(mut command: Command, timeout: Duration) -> bool {
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let (verdict, answer) = std::sync::mpsc::channel();
    let waiter = std::thread::Builder::new()
        .name("flamewm-scope-probe".into())
        .spawn(move || {
            let deadline = std::time::Instant::now() + timeout;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let _ = verdict.send(status.success());
                        return;
                    }
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(PROBE_POLL);
                    }
                    // Past the deadline, or no status can be read: answer, then kill and reap.
                    _ => {
                        let _ = verdict.send(false);
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                }
            }
        });
    waiter.is_ok() && answer.recv_timeout(timeout).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn bounded_probe_reports_the_exit_status_of_a_quick_command() {
        assert!(run_bounded_probe(
            Command::new("true"),
            Duration::from_secs(5)
        ));
        assert!(!run_bounded_probe(
            Command::new("false"),
            Duration::from_secs(5)
        ));
    }

    #[test]
    fn bounded_probe_gives_up_on_a_hung_command_at_its_deadline() {
        let started = std::time::Instant::now();
        assert!(!run_bounded_probe(
            {
                let mut sleeper = Command::new("sleep");
                sleeper.arg("30");
                sleeper
            },
            Duration::from_millis(200)
        ));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn unusable_user_manager_keeps_the_plain_program() {
        let command = wrap(OsStr::new("/usr/bin/flamewm-desktop"), false);
        assert_eq!(
            command.get_program(),
            OsStr::new("/usr/bin/flamewm-desktop")
        );
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn usable_user_manager_wraps_in_session_slice_with_weights() {
        let command = wrap(OsStr::new("/usr/bin/flamewm-desktop"), true);
        assert_eq!(command.get_program(), OsStr::new("systemd-run"));
        let args = args_of(&command);
        assert!(args.contains(&"--scope".to_owned()));
        assert!(args.contains(&"--slice=session.slice".to_owned()));
        assert!(args.contains(&"CPUWeight=200".to_owned()));
        assert!(args.contains(&"IOWeight=200".to_owned()));
        assert!(args.contains(&"MemoryLow=256M".to_owned()));
        // The program follows the separator, so arguments appended later reach it.
        let separator = args.iter().position(|arg| arg == "--").expect("separator");
        assert_eq!(args[separator + 1], "/usr/bin/flamewm-desktop");
    }

    /// Live check on a user manager: the component reports its own cgroup after exec, so the read
    /// cannot race the scope creation. Skipped where no user manager can create scopes.
    #[test]
    fn spawned_component_runs_in_session_slice() {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        if !user_scopes_usable() {
            return;
        }
        let mut child = component_command(OsStr::new("/bin/sh"))
            .args(["-c", "cat /proc/self/cgroup; exec sleep 30"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn component");
        let mut cgroup = String::new();
        let read = BufReader::new(child.stdout.take().expect("stdout")).read_line(&mut cgroup);
        let _ = child.kill();
        let _ = child.wait();
        read.expect("read cgroup line");
        assert!(
            cgroup.contains("/session.slice/flamewm-session-"),
            "component left session.slice: {cgroup}"
        );
    }

    #[test]
    fn missing_or_relative_programs_are_never_wrapped() {
        assert!(!is_executable_path(OsStr::new(
            "/nonexistent/flamewm-test-desktop"
        )));
        assert!(!is_executable_path(OsStr::new("true")));
        assert!(is_executable_path(OsStr::new("/bin/sh")));
    }

    #[test]
    fn scope_names_are_unique_within_the_process() {
        let first = args_of(&wrap(OsStr::new("true"), true));
        let second = args_of(&wrap(OsStr::new("true"), true));
        let unit = |args: &[String]| {
            args.iter()
                .find(|arg| arg.starts_with("--unit="))
                .cloned()
                .expect("unit")
        };
        assert_ne!(unit(&first), unit(&second));
    }
}
