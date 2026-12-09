use super::*;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};

/// One queued control signal; owned fields keep the worker independent of compositor state.
struct SignalRequest {
    program: String,
    args: Vec<String>,
    display: Option<u32>,
    socket: String,
}

/// One lazily started worker drains signals sequentially, so a key never pays for fork/exec or
/// the child's `/proc` priority reset. No per-signal thread is created.
fn signal_worker() -> &'static Sender<SignalRequest> {
    static WORKER: OnceLock<Sender<SignalRequest>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<SignalRequest>();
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
                            command.env("WAYLAND_DISPLAY", &request.socket);
                        }
                    }
                    match flamewm_integrations_linux::realtime::spawn_user_program(&mut command) {
                        Ok(mut child) => {
                            let _ = child.wait();
                        }
                        Err(error) => {
                            eprintln!("flamewm-wayland: spawn {} failed: {error}", request.program)
                        }
                    }
                }
            });
        if let Err(error) = started {
            eprintln!("flamewm-wayland: signal worker unavailable: {error}");
        }
        sender
    })
}

impl State {
    /// Starts a program. Once `XWayland` runs, children get `DISPLAY` and no `WAYLAND_DISPLAY`,
    /// so toolkits use X11 and reach the compositor through `XWayland`.
    pub fn spawn(&self, program: &str, args: &[&str]) {
        // Sweep children whose pidfd watch failed; they have no wake-up of their own.
        self.reap_children();
        let mut command = Command::new(program);
        command
            .args(args)
            // Only the compositor records a deliberate logout; a launched app must never be able
            // to consume or overwrite the session's marker.
            .env_remove("FLAMEWM_SESSION_LOGOUT_MARKER");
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
                command.env("WAYLAND_DISPLAY", &self.socket_name);
            }
        }
        match command.spawn() {
            Ok(child) => {
                // Children inherit the shell's nice value and OOM shield; put them back to default.
                if let Err(error) =
                    flamewm_integrations_linux::realtime::reset_child_priority(child.id())
                {
                    eprintln!("flamewm-wayland: {program} priority not reset: {error}");
                }
                self.watch_exit(&child);
                self.children.borrow_mut().push(child);
            }
            Err(error) => eprintln!("flamewm-wayland: spawn {program} failed: {error}"),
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
            eprintln!("flamewm-wayland: child {pid:?} exit is not watched: {error}");
            // No pidfd wake-up will fire for this child; reap the ones already gone now, and
            // the next spawn sweeps the rest.
            self.reap_children();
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
        if let Err(error) = signal_worker().send(request) {
            eprintln!("flamewm-wayland: signal queue unavailable: {error}");
        }
    }
}
