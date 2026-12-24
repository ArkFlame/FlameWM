use super::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Set by the compositor from the Performance pref `adaptive_priority`. Off means launches are unchanged.
static APP_SCOPES: AtomicBool = AtomicBool::new(false);
/// Per-process sequence for scope names; the name is unique for this WM process lifetime.
static SCOPE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Result of the one-time `systemd-run --user --scope` probe, cached for the process lifetime.
static SCOPE_PROBE: OnceLock<bool> = OnceLock::new();

/// Enables or disables launching applications inside FlameWM-owned transient scopes.
/// Enabling runs a one-time probe; scopes stay off when the user manager cannot create one.
pub fn set_app_scopes(enabled: bool) {
    let usable = enabled && *SCOPE_PROBE.get_or_init(probe_scopes);
    APP_SCOPES.store(usable, Ordering::Release);
}

/// `systemd-run --user --scope -- /bin/true` exits 0 only when a transient scope can be created.
/// The caller is the compositor, so a user manager that never answers must not hang it: the wait is
/// bounded and a timeout counts as "not usable" (scopes stay off for this process).
fn probe_scopes() -> bool {
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    let Ok(mut child) = std::process::Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--", "/bin/true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let (verdict, answer) = std::sync::mpsc::channel();
    // The waiter owns and reaps the child; after a timeout it simply finishes whenever systemd-run does.
    let waiter = std::thread::Builder::new()
        .name("flamewm-scope-probe".into())
        .spawn(move || {
            let _ = verdict.send(child.wait().is_ok_and(|status| status.success()));
        });
    waiter.is_ok() && answer.recv_timeout(PROBE_TIMEOUT).unwrap_or(false)
}

/// Builds `systemd-run --user --scope` around `command`, so the application is exec'd inside a new
/// `flamewm-app-<pid>-<seq>.scope`. The compositor never moves a PID; systemd-run creates the scope
/// before exec. Returns `None` (launch unchanged) when the pref is off or no user manager is present.
fn scoped_command(command: &Command) -> Option<Command> {
    if !APP_SCOPES.load(Ordering::Acquire) || !user_manager_present() {
        return None;
    }
    let seq = SCOPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut wrapped = Command::new("systemd-run");
    wrapped
        .args(["--user", "--scope", "--collect", "--quiet"])
        .arg("--slice=app.slice")
        .arg(format!("--unit=flamewm-app-{}-{seq}", std::process::id()))
        .args(["-p", "CPUWeight=100", "-p", "Delegate=no", "--"])
        .arg(command.get_program())
        .args(command.get_args());
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => wrapped.env(key, value),
            None => wrapped.env_remove(key),
        };
    }
    if let Some(dir) = command.get_current_dir() {
        wrapped.current_dir(dir);
    }
    Some(wrapped)
}

/// True when systemd is the init and a user manager socket directory exists for this session.
fn user_manager_present() -> bool {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    std::path::Path::new("/run/systemd/system").is_dir()
        && std::path::Path::new(&runtime).join("systemd").is_dir()
}

pub fn launch_argv(argv: &[String], options: &ApplicationLaunchOptions) -> FlameResult<()> {
    let program = argv
        .first()
        .ok_or_else(|| FlameError::invalid("empty application argv"))?;
    let mut command = Command::new(program);
    configure_kde_theme(&mut command, program, None);
    command.args(&argv[1..]).args(&options.extra_args).args(
        options
            .uris
            .iter()
            .map(|uri| guard_uri_arg(uri).into_owned()),
    );
    let icon = std::path::Path::new(program)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(program);
    spawn_with_startup(&mut command, program, icon, "", true, false)
}

/// A plain path starting with `-` would be parsed as an option by the target app;
/// `./` makes it a path. URIs (containing `://`) pass through unchanged.
pub(super) fn guard_uri_arg(uri: &str) -> std::borrow::Cow<'_, str> {
    if uri.starts_with('-') && !uri.contains("://") {
        std::borrow::Cow::Owned(format!("./{uri}"))
    } else {
        std::borrow::Cow::Borrowed(uri)
    }
}

pub(super) fn launch_argv_for_app(
    argv: &[String],
    app: &DesktopApplication,
    startup_notify: Option<bool>,
    working_dir: Option<&Path>,
    expects_window: bool,
) -> FlameResult<()> {
    let program = argv
        .first()
        .ok_or_else(|| FlameError::invalid("empty application argv"))?;
    let mut command = Command::new(program);
    configure_kde_theme(&mut command, program, Some(&app.id));
    command.args(&argv[1..]);
    // Same rule as `launch_command`: honor `Path=` when present; an invalid
    // directory surfaces as the spawn error rather than being silently ignored.
    if let Some(working_dir) = working_dir {
        command.current_dir(working_dir);
    }
    let icon = if app.icon_name.is_empty() {
        &app.startup_wm_class
    } else {
        &app.icon_name
    };
    spawn_with_startup(
        &mut command,
        &app.name,
        icon,
        &app.startup_wm_class,
        startup_notify != Some(false),
        expects_window,
    )
}

/// Variables for a launched application that needs the KDE platform theme. Dolphin gets the theme
/// KIO uses when it is opened through KIO, scoped to Dolphin so `FlameWM` does not start KDE session
/// services. Every other application gets none.
pub(super) fn kde_theme_env(
    program: &str,
    app_id: Option<&DesktopAppId>,
) -> &'static [(&'static str, &'static str)] {
    if is_dolphin_application(program, app_id) {
        &[
            ("XDG_CURRENT_DESKTOP", "KDE"),
            ("KDE_FULL_SESSION", "true"),
            ("KDE_SESSION_VERSION", "6"),
            ("QT_QPA_PLATFORMTHEME", "KDE"),
        ]
    } else {
        &[]
    }
}

pub(super) fn configure_kde_theme(
    command: &mut Command,
    program: &str,
    app_id: Option<&DesktopAppId>,
) {
    command.envs(kde_theme_env(program, app_id).iter().copied());
}

/// A launch the compositor starts itself. It carries what [`launch_argv_for_app`] gives an X11
/// child: the working directory and the desktop-environment variables. `startup_id` is already
/// announced to the feedback service; whoever spawns the child cancels it when the spawn fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationSpawn {
    pub argv: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub env: Vec<(&'static str, &'static str)>,
    pub startup_id: Option<String>,
    /// A GUI launch: a clean exit without an adopted window is reported as a failed launch.
    pub expects_window: bool,
}

/// Announces a launch to the startup-feedback service. Returns the ID the child must carry in
/// `DESKTOP_STARTUP_ID`, or `None` when feedback is off or the service did not take the message.
pub(super) fn begin_startup_feedback(
    name: &str,
    icon: &str,
    wm_class: &str,
    enabled: bool,
) -> Option<String> {
    let id = enabled.then(launch_feedback::new_id)?;
    launch_feedback::broadcast(launch_feedback::MessageKind::New, &id, name, icon, wm_class)
        .then_some(id)
}

/// Withdraws a launch announced by [`begin_startup_feedback`] whose child never started.
pub fn cancel_startup_feedback(id: &str) {
    let _ = launch_feedback::broadcast(launch_feedback::MessageKind::Remove, id, "", "", "");
}

pub(super) fn is_dolphin_application(program: &str, app_id: Option<&DesktopAppId>) -> bool {
    std::path::Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("dolphin"))
        || app_id.is_some_and(|id| id.as_str().eq_ignore_ascii_case("org.kde.dolphin.desktop"))
}

/// Preserve the command intent working directory while reporting desktop utility launches.
pub fn launch_command(program: &str, args: &[String], cwd: Option<&Path>) -> FlameResult<()> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let icon = std::path::Path::new(program)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(program);
    spawn_with_startup(&mut command, program, icon, "", true, false)
}

pub(super) fn spawn_with_startup(
    command: &mut Command,
    name: &str,
    icon: &str,
    wm_class: &str,
    enabled: bool,
    expects_window: bool,
) -> FlameResult<()> {
    let startup_id = begin_startup_feedback(name, icon, wm_class, enabled);
    flamewm_session_core::apply_app_identity(command);
    // Never pass a stale launch ID from the parent shell to an unrelated child.
    command.env_remove("DESKTOP_STARTUP_ID");
    if let Some(id) = &startup_id {
        command.env("DESKTOP_STARTUP_ID", id);
    }
    let window_watch = expects_window.then_some(name);
    // Fallback only when the systemd-run wrapper itself fails to spawn (binary missing); the
    // application is then launched unscoped. A systemd-run that starts and exits non-zero (scope
    // refused) is not retried, so the probe in `set_app_scopes` is what keeps that case rare.
    let spawned = match scoped_command(command) {
        Some(mut scoped) => spawn_reaped_with_id(&mut scoped, startup_id.clone(), window_watch)
            .or_else(|_| spawn_reaped_with_id(command, startup_id.clone(), window_watch)),
        None => spawn_reaped_with_id(command, startup_id.clone(), window_watch),
    };
    match spawned {
        Ok(_) => Ok(()),
        Err(error) => {
            if let Some(id) = &startup_id {
                cancel_startup_feedback(id);
            }
            Err(error)
        }
    }
}

/// Spawns `command` for a caller that keeps no `Child` handle, reaping it when it exits.
/// Use this for every WM-side and explorer spawn; a dropped `Child` otherwise stays a zombie until
/// the WM exits. Applications started here get the Plasma identity like every other launch; the
/// identity is a no-op for `FlameWM`'s own binaries.
pub fn spawn_reaped(command: &mut Command) -> FlameResult<u32> {
    flamewm_session_core::apply_app_identity(command);
    spawn_reaped_with_id(command, None, None)
}

/// Spawns `command` and gives the child to a detached waiter thread that calls
/// `wait()`, so the child is reaped when it exits. Returns the child pid.
///
/// Why this shape: every caller drops the launched handle, and dropping a
/// `Child` does not reap it, so the WM would accumulate zombies. Returning the
/// handle does not help because callers discard it. `SIGCHLD = SIG_IGN` would
/// reap globally and disturb the WM's own children. One blocked-in-`waitpid`
/// thread per launched application exits as soon as that application exits.
///
/// `window_watch` names a GUI launch: when the child exits cleanly and no window is adopted within
/// [`launch_watch::WINDOW_GRACE`], the launch failed as far as the user can tell. A single-instance
/// application that forwards to a copy running elsewhere does exactly that.
pub(super) fn spawn_reaped_with_id(
    command: &mut Command,
    startup_id: Option<String>,
    window_watch: Option<&str>,
) -> FlameResult<u32> {
    // Read before the spawn: a window opened during the spawn still belongs to this launch.
    let watch = window_watch.map(|name| (name.to_owned(), launch_watch::OPENED_WINDOWS.count()));
    let mut child = session_teardown::spawn_in_own_group(command).map_err(|error| {
        FlameError::new(ErrorCode::IoFailure, format!("launch application: {error}"))
    })?;
    let pid = child.id();
    // If the OS refuses the thread, the closure (and the child handle) is dropped
    // and this child stays unreaped. The application itself did launch.
    let started = std::time::Instant::now();
    let _ = std::thread::Builder::new()
        .name(format!("flamewm-reap-{pid}"))
        .spawn(move || {
            let Ok(status) = child.wait() else {
                return;
            };
            let windowless = if status.success() {
                // Only a GUI launch is judged by its window; a clean exit otherwise means nothing.
                match watch {
                    Some((name, baseline))
                        if !launch_watch::OPENED_WINDOWS
                            .opened_since(baseline, launch_watch::WINDOW_GRACE) =>
                    {
                        eprintln!("flamewm: {name} exited without opening a window");
                        launch_watch::notify_launch_failure(&name, launch_watch::WINDOWLESS_DETAIL);
                        true
                    }
                    _ => false,
                }
            } else {
                // An application that dies within seconds of launch (missing library, broken
                // script) otherwise vanishes without a trace when it has no startup id.
                if started.elapsed() < EARLY_EXIT_WINDOW {
                    eprintln!("flamewm: launched application {pid} exited early: {status}");
                    // A GUI launch that dies at once is a failed launch the user should hear about.
                    if let Some((name, _)) = &watch {
                        let detail = match status.code() {
                            Some(code) => format!("It exited with status {code}."),
                            None => "It was stopped by a signal.".to_owned(),
                        };
                        launch_watch::notify_launch_failure(name, &detail);
                    }
                }
                true
            };
            if windowless && let Some(id) = startup_id {
                let _ = launch_feedback::broadcast(
                    launch_feedback::MessageKind::Remove,
                    &id,
                    "",
                    "",
                    "",
                );
            }
        });
    Ok(pid)
}

/// An application that exits non-zero within this long of its launch is logged as a failed start.
const EARLY_EXIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
