use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Set by the compositor from the Performance pref `adaptive_priority`. Off means launches are unchanged.
static APP_SCOPES: AtomicBool = AtomicBool::new(false);
/// Per-process sequence for scope names; the name is unique for this WM process lifetime.
static SCOPE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Enables or disables launching applications inside FlameWM-owned transient scopes.
/// Enabling runs a one-time probe (shared with the session components); scopes stay off when the
/// user manager cannot create one.
pub fn set_app_scopes(enabled: bool) {
    let usable = enabled && flamewm_session_core::session_scope::user_scopes_usable();
    APP_SCOPES.store(usable, Ordering::Release);
}

/// Builds `systemd-run --user --scope` around `command`, so the application is exec'd inside a new
/// `flamewm-app-<pid>-<seq>.scope`. The compositor never moves a PID; systemd-run creates the scope
/// before exec. Returns `None` (launch unchanged) when the pref is off or no user manager is present.
fn scoped_command(command: &Command) -> Option<Command> {
    if !APP_SCOPES.load(Ordering::Acquire)
        || !flamewm_session_core::session_scope::user_manager_present()
    {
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
    launch_argv_reporting(argv, app, startup_notify, working_dir, expects_window, None)
}

/// [`launch_argv_for_app`] for a file the user opened with this application: an early non-zero exit is
/// reported under `failure_subject` (the file name) in the failure notice.
pub(super) fn launch_argv_reporting(
    argv: &[String],
    app: &DesktopApplication,
    startup_notify: Option<bool>,
    working_dir: Option<&Path>,
    expects_window: bool,
    failure_subject: Option<&str>,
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
    spawn_with_startup_reporting(
        &mut command,
        &app.name,
        icon,
        &app.startup_wm_class,
        startup_notify != Some(false),
        expects_window,
        failure_subject,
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
    /// Icon name the feedback badge shows for `startup_id`; empty when there is no feedback.
    pub feedback_icon: String,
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
    spawn_with_startup_reporting(command, name, icon, wm_class, enabled, expects_window, None)
}

/// [`spawn_with_startup`] for a file the user asked to open: an early non-zero exit is reported
/// under `failure_subject` even though no window is watched.
pub(super) fn spawn_with_startup_reporting(
    command: &mut Command,
    name: &str,
    icon: &str,
    wm_class: &str,
    enabled: bool,
    expects_window: bool,
    failure_subject: Option<&str>,
) -> FlameResult<()> {
    let startup_id = begin_startup_feedback(name, icon, wm_class, enabled);
    flamewm_session_core::apply_app_identity(command);
    // Never pass a stale launch ID from the parent shell to an unrelated child.
    command.env_remove("DESKTOP_STARTUP_ID");
    if let Some(id) = &startup_id {
        command.env("DESKTOP_STARTUP_ID", id);
    }
    // Only a window manager adopts windows; a launch from the explorer or another client is not
    // judged by a count that never moves in that process.
    let window_watch = (expects_window && launch_watch::observes_windows()).then_some(name);
    // The scope wrap and its unscoped fallback live in `spawn_reaped_reporting`, the one spawn point.
    let spawned =
        spawn_reaped_reporting(command, startup_id.clone(), window_watch, failure_subject);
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

/// [`spawn_reaped`] for an application the user opened, so it gets the same launch feedback as a
/// desktop entry: a startup ID is announced and the badge follows the pointer until a window opens.
pub fn spawn_reaped_with_feedback(command: &mut Command) -> FlameResult<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let icon = std::path::Path::new(&program)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(&program)
        .to_owned();
    spawn_with_startup(command, &program, &icon, "", true, false)
}

/// [`spawn_reaped_with_feedback`] for a file the user ran: the startup badge is named after the file,
/// and an early non-zero exit is reported in the failure notice under that name.
pub fn spawn_file_with_feedback(command: &mut Command, file_name: &str) -> FlameResult<()> {
    spawn_with_startup_reporting(
        command,
        file_name,
        "application-x-executable",
        "",
        true,
        false,
        Some(file_name),
    )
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
/// `window_watch` names a GUI launch: when the child exits cleanly within
/// [`launch_watch::WINDOW_GRACE`] of its start and no window is adopted within that grace after the
/// exit, the launch failed as far as the user can tell. A single-instance application that forwards
/// to a copy running elsewhere does exactly that. Callers pass a watch only from a window manager
/// (see [`launch_watch::observes_windows`]); elsewhere the count never moves and every launch would
/// fail. When no waiter thread can start, nothing is spawned and the error is returned.
pub(super) fn spawn_reaped_with_id(
    command: &mut Command,
    startup_id: Option<String>,
    window_watch: Option<&str>,
) -> FlameResult<u32> {
    spawn_reaped_reporting(command, startup_id, window_watch, None)
}

/// [`spawn_reaped_with_id`] that also reports an early non-zero exit under `failure_subject` when no
/// window is watched: a file the user asked to open that its handler rejects at once.
pub(super) fn spawn_reaped_reporting(
    command: &mut Command,
    startup_id: Option<String>,
    window_watch: Option<&str>,
    failure_subject: Option<&str>,
) -> FlameResult<u32> {
    // Read before the spawn: a window opened during the spawn still belongs to this launch.
    let watch = window_watch.map(|name| (name.to_owned(), launch_watch::OPENED_WINDOWS.count()));
    let subject = failure_subject.map(str::to_owned);
    // The waiter thread starts before the application and receives the child over a channel.
    // When no thread can start, nothing has been spawned, so no unreaped child is left behind.
    let (child_sender, child_receiver) =
        std::sync::mpsc::channel::<(std::process::Child, std::time::Instant)>();
    std::thread::Builder::new()
        .name("flamewm-reap".into())
        .spawn(move || {
            // The sender is dropped without a value when the spawn fails: nothing to reap.
            let Ok((mut child, started)) = child_receiver.recv() else {
                return;
            };
            let pid = child.id();
            let status = match child.wait() {
                Ok(status) => status,
                Err(error) => {
                    // The exit is unknown, so the startup badge is withdrawn now instead of timing out.
                    eprintln!("flamewm: waiting for launched application {pid} failed: {error}");
                    if let Some(id) = &startup_id {
                        cancel_startup_feedback(id);
                    }
                    return;
                }
            };
            let windowless = if status.success() {
                // Only a GUI launch is judged by its window, and only when it exited quickly: a
                // child that ran a session (and may have opened and closed its window) did not fail.
                match watch {
                    Some((name, baseline))
                        if launch_watch::is_quick_clean_exit(started.elapsed())
                            && !launch_watch::OPENED_WINDOWS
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
                    // A GUI launch, or a file open, that dies at once is a failure the user should hear about.
                    let detail = match status.code() {
                        Some(code) => format!("It exited with status {code}."),
                        None => "It was stopped by a signal.".to_owned(),
                    };
                    match (&watch, subject.as_deref()) {
                        (Some((name, _)), _) => launch_watch::notify_launch_failure(name, &detail),
                        (None, Some(target)) => launch_watch::notify_open_failure(target, &detail),
                        (None, None) => {}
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
        })
        .map_err(|error| {
            FlameError::new(
                ErrorCode::IoFailure,
                format!("start application waiter: {error}"),
            )
        })?;
    let child = spawn_in_app_scope(command).map_err(|error| {
        FlameError::new(ErrorCode::IoFailure, format!("launch application: {error}"))
    })?;
    let pid = child.id();
    if let Err(std::sync::mpsc::SendError((mut child, _))) =
        child_sender.send((child, std::time::Instant::now()))
    {
        // The waiter ended before it received the child: stop the child, do not leave it unreaped.
        let _ = child.kill();
        let _ = child.wait();
        return Err(FlameError::new(
            ErrorCode::IoFailure,
            format!("waiter for application {pid} stopped"),
        ));
    }
    Ok(pid)
}

/// Starts `command` in its own transient app scope when scopes are on, so the application and
/// everything it spawns leave the launcher's unit (an Explorer launch, a terminal, a build inside it)
/// and count against `app.slice` instead. Falls back to a plain spawn only when the `systemd-run`
/// wrapper itself cannot start; a wrapper that starts and exits non-zero is not retried.
fn spawn_in_app_scope(command: &mut Command) -> std::io::Result<std::process::Child> {
    if let Some(mut scoped) = scoped_command(command) {
        match session_teardown::spawn_in_own_group(&mut scoped) {
            Ok(child) => return Ok(child),
            Err(error) => eprintln!(
                "flamewm: systemd-run launch failed, starting {} unscoped: {error}",
                command.get_program().to_string_lossy()
            ),
        }
    }
    session_teardown::spawn_in_own_group(command)
}

/// An application that exits non-zero within this long of its launch is logged as a failed start.
const EARLY_EXIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
