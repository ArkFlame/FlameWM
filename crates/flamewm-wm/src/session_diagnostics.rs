//! Session-side I/O for preflight, the persistent session log and child stdio.
//!
//! Included by `bin/flamewm-session.rs` (like `session_app_compat.rs`). Classification and
//! formatting live in `flamewm_session_core::diagnostics`; this file only gathers facts.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use flamewm_session_core::SessionPaths;
use flamewm_session_core::diagnostics::{
    DirState, Finding, LOG_ROTATE_BYTES, Severity, X_EXTENSIONS, component_finding, config_dir_for,
    dir_finding, display_finding, extension_finding, fallback_log_path, log_line,
    open_log_no_follow, runtime_dir_finding, session_log_path, truncate_if_full,
};
use flamewm_wm_x11::dependencies::{INVENTORY, Impact, install_hint, log_missing_once};
use flamewm_wm_x11::startup_safety::{
    DeadlineSocket, connect_x_server, retry_until_ready, run_with_socket_deadline,
};
use rustix::fs::{Access, access};
use rustix::process::getuid;
use std::time::Duration;
use x11rb::protocol::xproto::ConnectionExt as _;

/// Upper bound for the preflight X probe. A wedged server that accepts the socket but never
/// answers the handshake must cost seconds, not the whole login.
const X_PROBE_LIMIT: Duration = Duration::from_secs(3);

/// Total time the preflight waits for the X server to answer before the display is reported
/// unreachable. The display manager starts the server before it runs this session, but the first
/// answer can come later than one probe: on 2026-12-25 the server was up under SDDM when a single
/// 3 s probe timed out, and that one verdict aborted the whole login. KDE's startplasma does no
/// probe and trusts the display manager (.vendor/plasma-workspace/startkde/startplasma.cpp); this
/// bounded wait is the cheap stand-in. It costs nothing when the server answers on the first try.
const X_READY_BUDGET: Duration = Duration::from_secs(15);

/// Pause between probe attempts, paid only while the server is not answering.
const X_PROBE_RETRY_PAUSE: Duration = Duration::from_millis(250);

struct SessionLog {
    file: File,
    path: PathBuf,
    /// True when the per-user state directory was unusable and `/tmp` received the log.
    fallback: bool,
}

static SESSION_LOG: OnceLock<SessionLog> = OnceLock::new();

/// Opens the persistent log, creating its directory and rotating an oversized previous log. A
/// failure in the state directory falls back to `/tmp`; with neither, the session still runs and
/// logs only to its own stderr. Idempotent: the first call wins.
pub fn init_session_log(home: Option<&Path>) {
    if SESSION_LOG.get().is_some() {
        return;
    }
    let fallback_path = fallback_log_path(getuid().as_raw());
    let primary = session_log_path(
        env::var_os("XDG_STATE_HOME").as_deref(),
        home,
        &fallback_path,
    );
    let opened = open_log(&primary)
        .map(|file| (file, primary.clone(), false))
        .or_else(|_| open_log(&fallback_path).map(|file| (file, fallback_path.clone(), true)));
    if let Ok((file, path, fallback)) = opened {
        let _ = SESSION_LOG.set(SessionLog {
            file,
            path,
            fallback,
        });
        log(
            "session",
            &format!(
                "start pid={} uid={} DISPLAY={}",
                std::process::id(),
                getuid().as_raw(),
                env::var("DISPLAY").unwrap_or_else(|_| "(unset)".to_owned())
            ),
        );
    }
}

fn open_log(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = open_log_no_follow(path)?;
    // Capped in place, as the running session caps it. A rename would strand the inode that a live
    // session (or a `--check` run beside it) still appends to, and would overwrite the `.1` generation.
    let _ = truncate_if_full(path, &file, LOG_ROTATE_BYTES);
    Ok(file)
}

/// Writes one line to the session log and to stderr (which the display manager captures).
pub fn log(component: &str, message: &str) {
    let line = log_line(flamewm_api::clock::unix_seconds(), component, message);
    flamewm_api::diag_eprintln!("{line}");
    if let Some(session_log) = SESSION_LOG.get() {
        let mut file: &File = &session_log.file;
        let _ = writeln!(file, "{line}");
    }
}

/// Caps the live session log while the session runs. Children append to it through duplicated
/// descriptors, so it is capped in place rather than renamed. The supervisor calls this on every
/// pass. A failure is logged once, so a persistent error cannot itself grow the log.
pub fn cap_session_log() {
    static FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);
    let Some(session_log) = SESSION_LOG.get() else {
        return;
    };
    if let Err(error) = truncate_if_full(&session_log.path, &session_log.file, LOG_ROTATE_BYTES)
        && !FAILURE_LOGGED.swap(true, Ordering::Relaxed)
    {
        log(
            "session log",
            &format!("cap failed; the log keeps growing: {error}"),
        );
    }
}

/// Stdout and stderr for a supervised child: both appended to the session log when it is open.
pub fn child_stdio() -> (Stdio, Stdio) {
    let cloned = SESSION_LOG
        .get()
        .and_then(|log| log.file.try_clone().ok())
        .and_then(|out| out.try_clone().ok().map(|err| (out, err)));
    match cloned {
        Some((out, err)) => (Stdio::from(out), Stdio::from(err)),
        None => (Stdio::inherit(), Stdio::inherit()),
    }
}

/// Path of the session log and whether it fell back to `/tmp`.
pub fn log_location() -> Option<(PathBuf, bool)> {
    SESSION_LOG
        .get()
        .map(|log| (log.path.clone(), log.fallback))
}

/// Connects to the X server and asks for every required extension, all inside one worker thread
/// so the caller can enforce `X_PROBE_LIMIT`. The socket is published to `socket` before the
/// handshake, so a timed-out probe can be woken. Returns presence in `X_EXTENSIONS` order.
fn probe_x_extensions(socket: Arc<DeadlineSocket>) -> Result<Vec<bool>, String> {
    let (connection, _) = connect_x_server(&socket)?;
    Ok(X_EXTENSIONS
        .iter()
        .map(|requirement| {
            connection
                .query_extension(requirement.name.as_bytes())
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|reply| reply.present)
        })
        .collect())
}

/// One bounded attempt at the X handshake and the required extensions. A wedged attempt is left
/// behind on its worker thread; the next attempt runs on a fresh one.
fn probe_x_once() -> Result<Vec<bool>, String> {
    match run_with_socket_deadline(X_PROBE_LIMIT, probe_x_extensions) {
        Ok(result) => result,
        Err(error) => Err(format!(
            "X server did not answer within {}s ({error})",
            X_PROBE_LIMIT.as_secs()
        )),
    }
}

pub fn dir_state(path: &Path) -> DirState {
    match fs::metadata(path) {
        Err(_) => DirState::Missing,
        Ok(meta) if !meta.is_dir() => DirState::NotDirectory,
        Ok(_) if access(path, Access::WRITE_OK).is_ok() => DirState::Writable,
        Ok(_) => DirState::NotWritable,
    }
}

/// Existing directory state, or whether a missing directory could be created by its nearest
/// existing ancestor.
fn writable_or_creatable(path: &Path) -> DirState {
    if path.exists() {
        return dir_state(path);
    }
    match path.ancestors().find(|ancestor| ancestor.exists()) {
        Some(ancestor) if dir_state(ancestor) == DirState::Writable => DirState::Writable,
        Some(_) => DirState::NotWritable,
        None => DirState::Missing,
    }
}

/// Probes the X server and the components. Any `Fatal` finding means the session must not start.
pub fn preflight(paths: &SessionPaths, home: &Path) -> Vec<Finding> {
    let mut findings = Vec::new();
    let display = env::var("DISPLAY").ok().filter(|value| !value.is_empty());
    match display.as_deref() {
        None => findings.push(display_finding(None, None)),
        Some(name) => match retry_until_ready(X_READY_BUDGET, X_PROBE_RETRY_PAUSE, probe_x_once) {
            Ok(presence) => {
                findings.push(display_finding(Some(name), None));
                for (requirement, present) in X_EXTENSIONS.iter().zip(presence) {
                    findings.push(extension_finding(requirement, present));
                }
            }
            Err(error) => findings.push(display_finding(Some(name), Some(&error))),
        },
    }

    let wm = paths.flamewm_binary();
    findings.push(component_finding(
        "window manager",
        &wm,
        flamewm_api::paths::is_executable_file(&wm),
        Severity::Fatal,
        "the session cannot start",
    ));
    let desktop = paths.desktop_binary();
    findings.push(component_finding(
        "desktop",
        &desktop,
        flamewm_api::paths::is_executable_file(&desktop),
        Severity::Degraded,
        "a plain background and a notice are shown instead",
    ));
    let shell = paths.shell_binary();
    findings.push(component_finding(
        "shell",
        &shell,
        flamewm_api::paths::is_executable_file(&shell),
        Severity::Degraded,
        "a plain background replaces the panel and launcher",
    ));

    // External programs come from the one inventory shared with the runtime: a missing one is
    // logged once as `FLAMEWM-DEP` and reported here as OK, WARN (degraded) or FAIL (blocking).
    for dependency in INVENTORY {
        if flamewm_wm_x11::dependencies::available(dependency.name) {
            findings.push(Finding::new(
                Severity::Ok,
                format!("dependency {}", dependency.name),
                format!("found; used by {}", dependency.used_by),
            ));
            continue;
        }
        log_missing_once(dependency);
        let severity = match dependency.impact {
            Impact::Degraded => Severity::Degraded,
            Impact::Blocking => Severity::Fatal,
        };
        findings.push(Finding::new(
            severity,
            format!("dependency {}", dependency.name),
            format!(
                "missing: {}; install: {}",
                dependency.effect,
                install_hint(dependency)
            ),
        ));
    }

    let runtime = env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty());
    let runtime_state = runtime
        .as_deref()
        .map_or(DirState::Missing, |value| dir_state(Path::new(value)));
    findings.push(runtime_dir_finding(runtime.as_deref(), runtime_state));

    let config = config_dir_for(
        env::var_os("FLAMEWM_CONFIG_DIR").as_deref(),
        paths.config_dir(),
    );
    findings.push(dir_finding(
        "config",
        &config,
        writable_or_creatable(&config),
        Severity::Degraded,
    ));

    match log_location() {
        Some((path, false)) => findings.push(Finding::new(
            Severity::Ok,
            "session log",
            format!("{} (writable)", path.display()),
        )),
        Some((path, true)) => findings.push(Finding::new(
            Severity::Degraded,
            "session log",
            format!(
                "state directory unusable; logging to {} instead",
                path.display()
            ),
        )),
        None => findings.push(Finding::new(
            Severity::Degraded,
            "session log",
            format!(
                "no writable location; logs go only to stderr (home {})",
                home.display()
            ),
        )),
    }
    findings
}

/// Shows a best-effort message window. `sh` backgrounds `xmessage` so it outlives this process:
/// a direct child would receive the supervisor's parent-death signal when the session exits.
pub fn show_failure_dialog(message: &str) {
    if env::var_os("DISPLAY").is_none() {
        return;
    }
    // The shell exits at once (xmessage is backgrounded), so this wait is bounded only as a guard
    // against a wedged shell; a dialog that cannot be shown is logged by the caller already.
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg("command -v xmessage >/dev/null 2>&1 && xmessage -center \"$1\" >/dev/null 2>&1 &")
        .arg("sh")
        .arg(message)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = spawned {
        let limit = Duration::from_secs(5);
        if !matches!(
            flamewm_wm_x11::startup_safety::wait_bounded(&mut child, limit),
            Ok(Some(_))
        ) {
            flamewm_wm_x11::startup_safety::reap_after_kill(
                &mut child,
                flamewm_wm_x11::startup_safety::KILL_REAP_LIMIT,
            );
        }
    }
}
