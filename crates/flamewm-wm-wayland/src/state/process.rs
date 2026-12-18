use super::*;
use rustix::event::{PollFd, PollFlags};
use std::os::fd::OwnedFd;
use std::sync::OnceLock;
use std::sync::mpsc::{self, SyncSender, TrySendError};

/// Queued signals waiting behind the worker; a full queue drops the newest request.
const SIGNAL_QUEUE_CAP: usize = 16;
/// A signal program that runs longer than this is killed so later signals still run.
const SIGNAL_DEADLINE: Duration = Duration::from_secs(30);
const SIGNAL_POLL: Duration = Duration::from_millis(20);

/// One queued control signal; owned fields keep the worker independent of compositor state.
struct SignalRequest {
    program: String,
    args: Vec<String>,
    display: Option<u32>,
    socket: String,
}

/// Budget left in a `deadline` that started `elapsed` ago; zero once it is spent.
fn remaining_budget(deadline: Duration, elapsed: Duration) -> Duration {
    deadline.saturating_sub(elapsed)
}

/// Waits for `child` up to `deadline`. When a pidfd can be opened the wait blocks on it for the
/// remaining budget, so the exit wakes the thread at once; otherwise it falls back to polling
/// `try_wait` every `poll`. On timeout the child is killed and reaped, so one hung program never
/// blocks the worker's queue.
fn wait_bounded(child: &mut Child, deadline: Duration, poll: Duration) -> std::io::Result<()> {
    let start = Instant::now();
    let pidfd = rustix::process::pidfd_open(
        rustix::process::Pid::from_child(child),
        rustix::process::PidfdFlags::empty(),
    )
    .ok();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        let left = remaining_budget(deadline, start.elapsed());
        if left.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("still running after {deadline:?}; killed"),
            ));
        }
        let blocked = pidfd
            .as_ref()
            .is_some_and(|fd| wait_readable(fd, left).is_ok());
        if !blocked {
            std::thread::sleep(poll.min(left));
        }
    }
}

/// Blocks until `fd` reports readable (a pidfd is readable once its process has exited) or until
/// `budget` runs out. An interrupted poll counts as a wake-up; the caller re-checks the deadline.
fn wait_readable(fd: &OwnedFd, budget: Duration) -> rustix::io::Result<()> {
    let timeout = poll_timeout(budget);
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(_) => Ok(()),
        Err(error) if error == rustix::io::Errno::INTR => Ok(()),
        Err(error) => Err(error),
    }
}

/// Converts a budget into the `Timespec` that `rustix::event::poll` takes.
fn poll_timeout(budget: Duration) -> rustix::time::Timespec {
    rustix::time::Timespec {
        tv_sec: budget.as_secs() as _,
        tv_nsec: budget.subsec_nanos().into(),
    }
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
                    match flamewm_integrations_linux::realtime::spawn_user_program(&mut command) {
                        Ok(mut child) => {
                            if let Err(error) =
                                wait_bounded(&mut child, SIGNAL_DEADLINE, SIGNAL_POLL)
                            {
                                eprintln!("flamewm-wayland: {} {error}", request.program);
                            }
                        }
                        Err(error) => {
                            eprintln!("flamewm-wayland: spawn {} failed: {error}", request.program);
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
                        eprintln!(
                            "flamewm-wayland: {} priority not reset: {error}",
                            request.program
                        );
                    }
                }
            });
        if let Err(error) = started {
            eprintln!("flamewm-wayland: priority worker unavailable: {error}");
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
        Err(TrySendError::Full(dropped)) => eprintln!(
            "flamewm-wayland: priority queue full ({PRIORITY_QUEUE_CAP}); {} priority not reset",
            dropped.program
        ),
        Err(TrySendError::Disconnected(_)) => {
            eprintln!("flamewm-wayland: priority queue unavailable; {program} priority not reset");
        }
    }
}
/// Most children a control-API launch loop may keep live: every one costs a pidfd watch and an entry
/// swept on each spawn.
const MAX_LIVE_CHILDREN: usize = 512;

impl State {
    /// Starts a program. Once `XWayland` runs, children get `DISPLAY` and no `WAYLAND_DISPLAY`,
    /// so toolkits use X11 and reach the compositor through `XWayland`.
    pub fn spawn(&self, program: &str, args: &[&str]) {
        // Sweep children whose pidfd watch failed; they have no wake-up of their own.
        self.reap_children();
        // A loop of control-API launches must not become a process flood: refuse past a generous
        // bound of live children (every one costs a pidfd watch and an entry swept on each spawn).
        if self.children.borrow().len() >= MAX_LIVE_CHILDREN {
            eprintln!(
                "flamewm-wayland: spawn {program} refused: {MAX_LIVE_CHILDREN} children are live"
            );
            return;
        }
        let mut command = Command::new(program);
        command
            .args(args)
            // A launched app never reads the compositor's own stdin.
            .stdin(std::process::Stdio::null())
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
                // No XWayland: a stale inherited DISPLAY must not point children at a dead X server.
                command
                    .env_remove("DISPLAY")
                    .env("WAYLAND_DISPLAY", &self.socket_name);
            }
        }
        match command.spawn() {
            Ok(child) => {
                // Children inherit the shell's nice value and OOM shield; the reset is queued to the
                // priority worker so the `/proc` I/O never delays the shortcut that spawned it.
                queue_priority_reset(program, child.id());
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
        match signal_worker().try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(dropped)) => {
                eprintln!(
                    "flamewm-wayland: signal queue full ({SIGNAL_QUEUE_CAP}); dropped {}",
                    dropped.program
                );
            }
            Err(TrySendError::Disconnected(_)) => {
                eprintln!("flamewm-wayland: signal queue unavailable");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_budget_counts_down_and_stops_at_zero() {
        let deadline = Duration::from_secs(30);
        assert_eq!(
            remaining_budget(deadline, Duration::from_secs(4)),
            Duration::from_secs(26)
        );
        assert_eq!(remaining_budget(deadline, deadline), Duration::ZERO);
        assert_eq!(
            remaining_budget(deadline, Duration::from_secs(31)),
            Duration::ZERO
        );
    }

    #[test]
    fn wait_bounded_kills_a_hung_child_at_the_deadline() {
        let mut child = Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        let started = Instant::now();
        let result = wait_bounded(
            &mut child,
            Duration::from_millis(150),
            Duration::from_millis(5),
        );
        let error = result.expect_err("hung child must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "deadline not honoured"
        );
        assert!(
            child.try_wait().expect("reaped").is_some(),
            "child must be reaped"
        );
    }

    #[test]
    fn wait_bounded_returns_ok_for_a_fast_child() {
        let mut child = Command::new("true").spawn().expect("spawn true");
        assert!(wait_bounded(&mut child, Duration::from_secs(5), Duration::from_millis(5)).is_ok());
    }
}
