use super::*;
use flamewm_applications::launch_feedback::{MessageKind, StartupMessage};
use flamewm_platform::subprocess::{KILL_REAP_LIMIT, reap_after_kill, wait_bounded};
use std::process::ExitStatus;
use std::sync::OnceLock;
use std::sync::mpsc::{self, SyncSender, TrySendError};

/// Queued signals waiting behind the worker; a full queue drops the newest request.
const SIGNAL_QUEUE_CAP: usize = 16;
/// A signal program that runs longer than this is killed so later signals still run.
const SIGNAL_DEADLINE: Duration = Duration::from_secs(30);

/// One queued control signal; owned fields keep the worker independent of compositor state.
struct SignalRequest {
    program: String,
    args: Vec<String>,
    display: Option<u32>,
    socket: String,
}

/// Names the compositor's Wayland socket for every child, even one that runs on `XWayland` and so
/// has `WAYLAND_DISPLAY` removed. `flamewm-screenshot` reads it to capture through screencopy
/// instead of the black `XWayland` root; it checks the socket is live before use.
pub(crate) fn export_wayland_socket(command: &mut Command, socket: &str) {
    command.env(flamewm_session_core::WAYLAND_SOCKET_HINT_ENV, socket);
}

/// One lazily started worker drains signals sequentially, so a key never pays for fork/exec or
/// the child's `/proc` priority reset. No per-signal thread is created.
fn signal_worker() -> &'static SyncSender<SignalRequest> {
    static WORKER: OnceLock<SyncSender<SignalRequest>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<SignalRequest>(SIGNAL_QUEUE_CAP);
        let started = std::thread::Builder::new()
            .name("flamewm-signal".to_owned())
            .spawn(move || {
                for request in receiver {
                    let mut command = Command::new(&request.program);
                    command
                        .args(&request.args)
                        .env_remove("FLAMEWM_SESSION_LOGOUT_MARKER");
                    match request.display {
                        Some(display) => {
                            command
                                .env("DISPLAY", format!(":{display}"))
                                .env_remove("WAYLAND_DISPLAY")
                                .env("GDK_BACKEND", "x11")
                                .env("QT_QPA_PLATFORM", "xcb")
                                .env("SDL_VIDEODRIVER", "x11")
                                .env("MOZ_ENABLE_WAYLAND", "0");
                        }
                        None => {
                            // No XWayland: a stale inherited DISPLAY must not point children at a dead X server.
                            command
                                .env_remove("DISPLAY")
                                .env("WAYLAND_DISPLAY", &request.socket);
                        }
                    }
                    export_wayland_socket(&mut command, &request.socket);
                    match flamewm_integrations_linux::realtime::spawn_user_program(&mut command) {
                        Ok(mut child) => {
                            match wait_bounded(&mut child, SIGNAL_DEADLINE) {
                                Ok(Some(_)) => {}
                                Ok(None) => {
                                    let reaped = reap_after_kill(&mut child, KILL_REAP_LIMIT);
                                    flamewm_api::diag_eprintln!(
                                        "flamewm-wayland: {} still running after {SIGNAL_DEADLINE:?}; {}",
                                        request.program,
                                        if reaped { "killed" } else { "abandoned" }
                                    );
                                }
                                Err(error) => {
                                    flamewm_api::diag_eprintln!("flamewm-wayland: {} {error}", request.program);
                                }
                            }
                        }
                        Err(error) => {
                            flamewm_api::diag_eprintln!("flamewm-wayland: spawn {} failed: {error}", request.program);
                        }
                    }
                }
            });
        if let Err(error) = started {
            flamewm_api::diag_eprintln!("flamewm-wayland: signal worker unavailable: {error}");
        }
        sender
    })
}

/// Queued default-priority resets for spawned children; a full queue drops the newest request.
const PRIORITY_QUEUE_CAP: usize = 64;

/// One child whose inherited nice value and OOM shield must be put back to default.
struct PriorityRequest {
    program: String,
    pid: u32,
}

/// One lazily started worker applies the resets in order, so the `/proc` writes of
/// `reset_child_priority` never run on the compositor thread that spawned the child.
fn priority_worker() -> &'static SyncSender<PriorityRequest> {
    static WORKER: OnceLock<SyncSender<PriorityRequest>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<PriorityRequest>(PRIORITY_QUEUE_CAP);
        let started = std::thread::Builder::new()
            .name("flamewm-priority".to_owned())
            .spawn(move || {
                for request in receiver {
                    if let Err(error) =
                        flamewm_integrations_linux::realtime::reset_child_priority(request.pid)
                    {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: {} priority not reset: {error}",
                            request.program
                        );
                    }
                }
            });
        if let Err(error) = started {
            flamewm_api::diag_eprintln!("flamewm-wayland: priority worker unavailable: {error}");
        }
        sender
    })
}

/// Queues the priority reset of a freshly spawned child. A full or unavailable queue is logged and the
/// child keeps its inherited priority; the spawn itself never waits for the worker.
fn queue_priority_reset(program: &str, pid: u32) {
    let request = PriorityRequest {
        program: program.to_owned(),
        pid,
    };
    match priority_worker().try_send(request) {
        Ok(()) => {}
        Err(TrySendError::Full(dropped)) => flamewm_api::diag_eprintln!(
            "flamewm-wayland: priority queue full ({PRIORITY_QUEUE_CAP}); {} priority not reset",
            dropped.program
        ),
        Err(TrySendError::Disconnected(_)) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: priority queue unavailable; {program} priority not reset"
            );
        }
    }
}
/// Most children a control-API launch loop may keep live: every one costs a pidfd watch and an entry
/// swept on each spawn.
const MAX_LIVE_CHILDREN: usize = 512;

/// A child that exits non-zero within this long of its launch is a failed launch, shown to the user.
pub(super) const EARLY_EXIT_WINDOW: Duration = Duration::from_secs(5);

/// The log line for a child the compositor reaped, or `None` for a clean exit. A failed launch
/// otherwise leaves no trace, so the line names the program and how long it lived.
pub(super) fn exit_report(program: &str, status: ExitStatus, lived: Duration) -> Option<String> {
    if status.success() {
        return None;
    }
    Some(format!(
        "{program} exited {status} after {}ms",
        lived.as_millis()
    ))
}

impl State {
    /// Withdraws a startup-feedback launch whose child never started or never opened a window, and
    /// its on-screen badge. A plain spawn has no ID, so it has nothing to withdraw.
    pub(super) fn withdraw_feedback(&self, startup_id: Option<&str>) {
        if let Some(id) = startup_id {
            flamewm_applications::cancel_startup_feedback(id);
            self.launch_badge.borrow_mut().finish(id);
            self.request_cursor_paint();
        }
    }

    /// Shows the launch badge for a launch that now has a startup ID. Reduced motion is read from the
    /// startup settings, so a change to it takes effect on the next start of the compositor.
    fn show_launch_badge(&self, id: &str, icon: &str) {
        let still =
            crate::control::startup_settings().is_some_and(|settings| settings.reduced_motion);
        self.launch_badge.borrow_mut().start(
            id,
            icon,
            self.cursors.size(),
            self.output_scale(),
            still,
        );
        self.request_cursor_paint();
    }

    /// Shows or withdraws the badge for a startup-notification message from the `XWayland` root.
    /// Desktop, explorer and other X11 launchers announce their launches there and the compositor
    /// never spawns them. A launch the compositor spawned already has its badge, and `start`
    /// ignores a repeated ID.
    pub(crate) fn apply_startup_message(&self, launch: &StartupMessage) {
        let Some(id) = launch.values.get("ID") else {
            return;
        };
        match launch.kind {
            MessageKind::New => {
                if launch
                    .values
                    .get("SILENT")
                    .is_some_and(|silent| silent == "1")
                {
                    return;
                }
                let icon = launch
                    .values
                    .get("ICON")
                    .filter(|icon| !icon.is_empty())
                    .or_else(|| launch.values.get("WMCLASS"))
                    .map_or("", String::as_str);
                self.show_launch_badge(id, icon);
            }
            MessageKind::Remove => {
                self.launch_badge.borrow_mut().finish(id);
                self.request_cursor_paint();
            }
            MessageKind::Change => {}
        }
    }

    /// Starts a program. Once `XWayland` runs, children get `DISPLAY` and no `WAYLAND_DISPLAY`,
    /// so toolkits use X11 and reach the compositor through `XWayland`.
    pub fn spawn(&self, program: &str, args: &[&str]) {
        let mut command = Command::new(program);
        command.args(args);
        self.start_child(&mut command, program, None, false);
    }

    /// Starts a desktop entry with the settings the X11 launcher applies: its `Path=` working
    /// directory, its desktop-environment variables and its startup-feedback ID.
    pub fn spawn_application(&self, launch: &flamewm_applications::ApplicationSpawn) {
        let Some((program, args)) = launch.argv.split_first() else {
            return;
        };
        let mut command = Command::new(program);
        command.args(args).envs(launch.env.iter().copied());
        if let Some(dir) = &launch.working_dir {
            command.current_dir(dir);
        }
        // Never pass a stale launch ID from the compositor's environment to an unrelated child.
        command.env_remove("DESKTOP_STARTUP_ID");
        if let Some(id) = &launch.startup_id {
            command.env("DESKTOP_STARTUP_ID", id);
            self.show_launch_badge(id, &launch.feedback_icon);
        }
        self.start_child(
            &mut command,
            program,
            launch.startup_id.as_deref(),
            launch.expects_window,
        );
    }

    /// `XCURSOR_SIZE` for a child. An `XWayland` client draws in X pixels, which are device pixels
    /// while `XWayland` runs at the client scale (sharp mode), so its theme is scaled by that scale;
    /// with sharp mode off the client scale is 1 and this is the nominal size. A native Wayland client
    /// scales its own buffers, so it keeps the nominal size and is not scaled twice.
    fn child_cursor_size(&self) -> u32 {
        let nominal = self.nominal_cursor_size();
        if self.display_number.is_some() {
            crate::cursor::device_cursor_size(nominal, self.xwayland_scale().get())
        } else {
            nominal
        }
    }

    /// Spawns a prepared command with the compositor's display overrides and tracks the child.
    /// A launch that never starts cancels its startup-feedback ID.
    fn start_child(
        &self,
        command: &mut Command,
        program: &str,
        startup_id: Option<&str>,
        expects_window: bool,
    ) {
        // Sweep children whose pidfd watch failed; they have no wake-up of their own.
        self.reap_children();
        // A loop of control-API launches must not become a process flood: refuse past a generous
        // bound of live children (every one costs a pidfd watch and an entry swept on each spawn).
        if self.children.borrow().len() >= MAX_LIVE_CHILDREN {
            let detail = format!("{MAX_LIVE_CHILDREN} programs are already running");
            flamewm_api::diag_eprintln!("flamewm-wayland: spawn {program} refused: {detail}");
            self.notify_launch_failure(program, &detail);
            self.withdraw_feedback(startup_id);
            return;
        }
        command
            // A launched app never reads the compositor's own stdin.
            .stdin(std::process::Stdio::null())
            // Only the compositor records a deliberate logout; a launched app must never be able
            // to consume or overwrite the session's marker.
            .env_remove("FLAMEWM_SESSION_LOGOUT_MARKER");
        // New clients must see the live cursor settings, including after a theme
        // change. Preserve explicit desktop-entry environment overrides.
        if !command.get_envs().any(|(key, _)| key == "XCURSOR_THEME") {
            command.env("XCURSOR_THEME", self.cursors.theme_name());
        }
        if !command.get_envs().any(|(key, _)| key == "XCURSOR_SIZE") {
            command.env("XCURSOR_SIZE", self.child_cursor_size().to_string());
        }
        match self.display_number {
            Some(display) => {
                command
                    .env("DISPLAY", format!(":{display}"))
                    .env_remove("WAYLAND_DISPLAY")
                    .env("GDK_BACKEND", "x11")
                    .env("QT_QPA_PLATFORM", "xcb")
                    .env("SDL_VIDEODRIVER", "x11")
                    .env("MOZ_ENABLE_WAYLAND", "0");
            }
            None => {
                // No XWayland: a stale inherited DISPLAY must not point children at a dead X server.
                command
                    .env_remove("DISPLAY")
                    .env("WAYLAND_DISPLAY", &self.socket_name);
            }
        }
        // After the display overrides: the app sees the identity a Plasma session would give it.
        flamewm_session_core::apply_app_identity(command);
        export_wayland_socket(command, &self.socket_name);
        // Read before the spawn: a window opened during the spawn still belongs to this launch.
        let window_baseline =
            expects_window.then(|| flamewm_applications::launch_watch::OPENED_WINDOWS.count());
        match flamewm_applications::session_teardown::spawn_in_own_group_unreset(command) {
            Ok(child) => {
                // Children inherit the shell's nice value and OOM shield; the reset is queued to the
                // priority worker so the `/proc` I/O never delays the shortcut that spawned it.
                queue_priority_reset(program, child.id());
                self.watch_exit(&child);
                self.children.borrow_mut().push(LiveChild {
                    child,
                    program: program.to_owned(),
                    startup_id: startup_id.map(str::to_owned),
                    started: Instant::now(),
                    window_baseline,
                });
            }
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: spawn {program} failed: {error}");
                self.notify_launch_failure(program, &error.to_string());
                self.withdraw_feedback(startup_id);
            }
        }
    }

    /// Wakes the loop once when `child` exits so it is reaped then; nothing polls for exits.
    fn watch_exit(&self, child: &Child) {
        let pid = rustix::process::Pid::from_child(child);
        let watched = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())
            .map_err(|error| error.to_string())
            .and_then(|pidfd| {
                self.loop_handle
                    .insert_source(
                        Generic::new(pidfd, Interest::READ, CalloopMode::Level),
                        |_, _, state| {
                            state.reap_children();
                            Ok(PostAction::Remove)
                        },
                    )
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = watched {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: child {pid:?} exit is not watched: {error}"
            );
            // No pidfd wake-up will fire for this child; reap the ones already gone now, and
            // the next spawn sweeps the rest.
            self.reap_children();
        }
    }

    /// Shows a launch that failed as a desktop notification. The shell hosts
    /// `org.freedesktop.Notifications`; the call goes to the signal worker so the loop never waits
    /// on the bus. Arguments are separate argv entries, so no shell parses the program or detail.
    pub(super) fn notify_launch_failure(&self, program: &str, detail: &str) {
        let request = SignalRequest {
            program: "dbus-send".to_owned(),
            args: flamewm_applications::launch_watch::failure_notification_args(program, detail),
            display: self.display_number,
            socket: self.socket_name.clone(),
        };
        if let Err(error) = signal_worker().try_send(request) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: launch failure for {program} not shown: {error}"
            );
        }
    }

    /// Watches a GUI launch whose child exited cleanly. A single-instance application that hands
    /// its request to a copy running elsewhere exits 0 with no window here, so the clean exit is not
    /// success. No window within the grace after `baseline` is reported and the feedback withdrawn.
    /// The check is a one-shot loop timer; nothing polls.
    pub(super) fn await_launch_window(
        &self,
        program: &str,
        baseline: u64,
        startup_id: Option<String>,
    ) {
        if flamewm_applications::launch_watch::OPENED_WINDOWS.count() > baseline {
            return;
        }
        let program = program.to_owned();
        let watched = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(
                flamewm_applications::launch_watch::WINDOW_GRACE,
            ),
            move |_, (), state: &mut State| {
                if flamewm_applications::launch_watch::OPENED_WINDOWS.count() <= baseline {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: {program} exited without opening a window"
                    );
                    state.notify_launch_failure(
                        &program,
                        flamewm_applications::launch_watch::WINDOWLESS_DETAIL,
                    );
                    state.withdraw_feedback(startup_id.as_deref());
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if let Err(error) = watched {
            flamewm_api::diag_eprintln!("flamewm-wayland: launch window not watched: {error}");
        }
    }

    /// Emits a `com.arkflame.FlameWM1` signal on the session bus, the same signal the X11 WM sends.
    /// Queued to one reused worker: fork/exec and the child's `/proc` priority reset never delay
    /// the keyboard shortcut that requested the signal.
    pub fn emit_control_signal(&self, member: &str) {
        let request = SignalRequest {
            program: "dbus-send".to_owned(),
            args: vec![
                "--session".to_owned(),
                "--type=signal".to_owned(),
                "/com/arkflame/FlameWM1".to_owned(),
                format!("com.arkflame.FlameWM1.{member}"),
            ],
            display: self.display_number,
            socket: self.socket_name.clone(),
        };
        match signal_worker().try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(dropped)) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: signal queue full ({SIGNAL_QUEUE_CAP}); dropped {}",
                    dropped.program
                );
            }
            Err(TrySendError::Disconnected(_)) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: signal queue unavailable");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn a_child_on_xwayland_still_learns_the_wayland_socket() {
        // XWayland children have WAYLAND_DISPLAY removed; the hint is what carries the socket.
        let mut command = Command::new("true");
        command.env_remove("WAYLAND_DISPLAY");
        export_wayland_socket(&mut command, "wayland-flame");
        let hint = command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(flamewm_session_core::WAYLAND_SOCKET_HINT_ENV))
            .and_then(|(_, value)| value);
        assert_eq!(hint, Some(OsStr::new("wayland-flame")));
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == OsStr::new("WAYLAND_DISPLAY") && value.is_none())
        );
    }

    #[test]
    fn clean_exit_is_not_reported() {
        let status = ExitStatus::from_raw(0);
        assert_eq!(
            exit_report("helium", status, Duration::from_millis(40)),
            None
        );
    }

    #[test]
    fn failed_exit_names_the_program_and_how_long_it_lived() {
        // A wait status of `1 << 8` is exit code 1: `nice` refusing a priority, for example.
        let status = ExitStatus::from_raw(1 << 8);
        let report = exit_report("nice", status, Duration::from_millis(40))
            .expect("a failed exit is reported");
        assert!(report.starts_with("nice exited"), "{report}");
        assert!(report.ends_with("after 40ms"), "{report}");
    }
}
