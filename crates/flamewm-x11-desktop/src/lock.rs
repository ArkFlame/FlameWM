use super::*;

use flamewm_api::child_wait;
use flamewm_session_core::diagnostics::{BlastRadius, FailureCode, FailureRecord};
use flamewm_session_core::{LOCK_REFUSED_DETAIL, LOCK_REFUSED_SUMMARY, lock_exit_refused};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

pub(super) const LOCK_SCREEN_BINARY: &str = "flamewm-lock";

/// What the Lock session action runs.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LockProgram {
    Screen(PathBuf),
    Loginctl,
}

/// Prefers `flamewm-lock` next to the running executable, then on `PATH`,
/// and falls back to `loginctl lock-session` when no executable is found.
pub(super) fn resolve_lock_program(
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> LockProgram {
    let on_path = path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(LOCK_SCREEN_BINARY));
    exe_dir
        .map(|dir| dir.join(LOCK_SCREEN_BINARY))
        .into_iter()
        .chain(on_path)
        .find(|candidate| is_executable_file(candidate))
        .map_or(LockProgram::Loginctl, LockProgram::Screen)
}

/// A regular file with an execute bit set: what `execvp` needs from a `PATH` entry.
fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Delay before a crashed lock screen is respawned.
pub(super) const LOCK_RESPAWN_DELAY: Duration = Duration::from_millis(500);
/// Respawns allowed inside [`LOCK_RESPAWN_WINDOW`] before the delay grows to
/// [`LOCK_CRASH_LOOP_DELAY`].
pub(super) const LOCK_RESPAWN_CAP: usize = 5;
/// Delay between respawns once the crash-loop cap is reached. Supervision never
/// gives up on a failed lock, so a crash loop cannot leave the session unlocked.
pub(super) const LOCK_CRASH_LOOP_DELAY: Duration = Duration::from_secs(5);
pub(super) const LOCK_RESPAWN_WINDOW: Duration = Duration::from_secs(30);

/// What the lock supervisor does after the lock process exits.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LockSupervision {
    Respawn {
        delay: Duration,
    },
    /// The locker refused before it locked anything: supervision ends, the flag is cleared and the
    /// user is told why.
    Refused,
    Stop,
}

/// A successful exit means the user unlocked, so supervision ends. The pre-lock refusal ends it too,
/// but only on the first launch: a respawned locker that refuses may follow an instance that already
/// locked the session, so it respawns like any other exit. Any other exit (non-zero status or a
/// signal such as SIGKILL, which drops the grabs) respawns the lock; past the crash-loop cap the
/// respawn delay grows instead.
pub(super) fn decide(
    exit_status: ExitStatus,
    recent_restarts: usize,
    first_launch: bool,
) -> LockSupervision {
    if exit_status.success() {
        LockSupervision::Stop
    } else if first_launch && lock_exit_refused(exit_status.code()) {
        LockSupervision::Refused
    } else if recent_restarts >= LOCK_RESPAWN_CAP {
        LockSupervision::Respawn {
            delay: LOCK_CRASH_LOOP_DELAY,
        }
    } else {
        LockSupervision::Respawn {
            delay: LOCK_RESPAWN_DELAY,
        }
    }
}

pub(super) fn spawn_lock_process(program: &Path, args: &[&str]) -> std::io::Result<Child> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
}

/// One typed failure record for a lock-supervision fault. The blast radius is the same on every
/// path: the session, shell and WM keep working while the lock screen is degraded until the client
/// returns. `fallback_taken` records whether supervision took its respawn/loginctl fallback.
fn lock_failure_record(
    stage: &str,
    cause: impl Into<String>,
    fallback_taken: bool,
) -> FailureRecord {
    FailureRecord::at_now(
        stage,
        FailureCode::SubsystemError,
        cause,
        BlastRadius::new(["session", "shell", "wm"], ["lock_screen"]),
        fallback_taken,
    )
}

/// Appends one lock failure record to the shared session log. Mirrors the PAM recorder in
/// `flamewm-lock` so faults from both lock paths land in the same file. Diagnostics only: it never
/// changes a supervision decision.
fn append_lock_failure(record: FailureRecord) {
    use flamewm_session_core::diagnostics::{
        append_record, current_user_fallback_log_path, session_log_path,
    };
    let fallback = current_user_fallback_log_path();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let log = session_log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
    if let Err(error) = append_record(&log, &record) {
        flamewm_api::diag_eprintln!("flamewm: lock failure record write failed: {error}");
    }
}

/// Tells the user the lock did not start, through `notify-send` (the same channel the shell uses for
/// failed actions). Bounded by [`LOCK_HELPER_TIMEOUT`], so a stuck notification daemon cannot hold the
/// supervisor for long.
fn notify_lock_refused() {
    let result = run_bounded(
        Command::new("notify-send")
            .arg("--app-name=FlameWM")
            .arg("--")
            .arg(LOCK_REFUSED_SUMMARY)
            .arg(LOCK_REFUSED_DETAIL)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        LOCK_HELPER_TIMEOUT,
    );
    if let Err(error) = result {
        flamewm_api::diag_eprintln!("flamewm: lock refusal notice unavailable: {error}");
    }
}

/// Owns the lock child for the lifetime of the lock screen: respawns it per
/// [`decide`] and returns once supervision stops.
pub(super) fn supervise_lock(
    program: PathBuf,
    mut child: Child,
    lock_state: std::sync::Arc<dyn LockStateWriter>,
    active: std::sync::Arc<AtomicBool>,
    mut cover: Option<LockCover>,
) {
    let mut pid = child.id();
    let mut restarts: VecDeque<Instant> = VecDeque::new();
    // Only the child from `start_lock_screen_with` may be a pre-lock refusal; a respawned child can
    // follow an instance that locked the session.
    let mut first_launch = true;
    loop {
        let status = match child.wait() {
            Ok(status) => Some(status),
            Err(error) => {
                // The exit status is lost, so an unlock cannot be told from a crash here. Treat the
                // exit as a crash: wait until the process is gone, then respawn. Only a reported
                // successful exit ends supervision.
                flamewm_api::diag_eprintln!(
                    "flamewm: lock screen wait failed: {error}; respawning once the lock process is gone"
                );
                append_lock_failure(lock_failure_record(
                    "x11-lock-wait",
                    format!("lock screen wait failed: {error}; exit status unknown, respawning"),
                    false,
                ));
                wait_until_lock_gone(pid);
                None
            }
        };
        let now = Instant::now();
        while restarts
            .front()
            .is_some_and(|at| now.duration_since(*at) > LOCK_RESPAWN_WINDOW)
        {
            restarts.pop_front();
        }
        let decision = match status {
            Some(status) => decide(status, restarts.len(), first_launch),
            None => LockSupervision::Respawn {
                delay: LOCK_RESPAWN_DELAY,
            },
        };
        // The locker is gone, or its status is lost, until the next one maps. Keys typed in that gap
        // must reach the cover and no desktop window, and the cover must match the current roots.
        if let Some(cover) = cover.as_ref() {
            cover.fit_to_roots();
            cover.take_focus();
        }
        match decision {
            LockSupervision::Stop => break,
            LockSupervision::Refused => {
                append_lock_failure(lock_failure_record(
                    "x11-lock-refused",
                    "flamewm-lock refused before locking: its PAM service is missing or incomplete; the session stays unlocked",
                    false,
                ));
                // Clear the flag and drop the cover before the notice: the desktop is not held
                // blank while the notice is sent.
                end_supervision(&*lock_state, &active);
                drop(cover.take());
                notify_lock_refused();
                return;
            }
            LockSupervision::Respawn { delay } => {
                if delay == LOCK_CRASH_LOOP_DELAY {
                    let exit = status.map_or_else(|| "status lost".to_owned(), |s| s.to_string());
                    append_lock_failure(lock_failure_record(
                        "x11-lock-crash-loop",
                        format!("lock screen exited ({exit}) in a crash loop"),
                        true,
                    ));
                    flamewm_api::diag_eprintln!(
                        "flamewm: lock screen exited ({exit}) in a crash loop; respawning after {delay:?}"
                    );
                }
                thread::sleep(delay);
                restarts.push_back(Instant::now());
                first_launch = false;
                // Fail closed: with no lock client the desktop would be exposed, so a failed
                // respawn is retried, with a delay that grows to the crash-loop delay, instead of
                // ending supervision. `loginctl lock-session` only signals a client, which is gone,
                // so it is asked once for any other locker that is listening.
                child = respawn_until_started(
                    || spawn_lock_process(&program, &[]),
                    || {
                        let _ = request_loginctl_lock();
                    },
                    thread::sleep,
                    append_lock_failure,
                );
                // A later lost exit status must wait on the child that is running now, not the first one.
                pid = child.id();
            }
        }
    }
    // Only this supervisor clears the root flag: after a reported successful exit, or after a refusal
    // on the first launch (returned above). Crashes and lost exit statuses respawn instead.
    end_supervision(&*lock_state, &active);
    drop(cover.take());
}

/// Attempts made to clear the root flag before the failure is recorded.
pub(super) const LOCK_STATE_CLEAR_ATTEMPTS: u32 = 5;
/// Wait before the first clear retry; each later retry doubles it.
pub(super) const LOCK_STATE_CLEAR_DELAY: Duration = Duration::from_millis(100);
/// Poll interval while a child whose exit status was lost is still running.
const LOCK_GONE_POLL: Duration = Duration::from_millis(250);

/// Whether process `pid` still runs. Reads `/proc/<pid>/stat`: a missing entry, a zombie or a dead
/// state means the lock client has stopped. An unreadable `/proc` also reads as stopped.
fn lock_child_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The command name is in parentheses and may hold spaces or `)`; the state follows the last `)`.
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next())
        .is_some_and(|state| !matches!(state, 'Z' | 'X'))
}

/// Blocks while process `pid` still runs. Without an exit status this is the only signal that the
/// lock client has stopped holding the session.
fn wait_until_lock_gone(pid: u32) {
    while lock_child_alive(pid) {
        thread::sleep(LOCK_GONE_POLL);
    }
}

/// Clears the root flag with bounded retries. A failed write has already reconnected the channel
/// (see [`ReconnectingLockState`]), so each retry runs on a fresh connection. Returns whether the
/// clear landed; on give-up it records a failure and returns `false`.
fn clear_lock_state(
    lock_state: &dyn LockStateWriter,
    mut sleep: impl FnMut(Duration),
    mut record: impl FnMut(FailureRecord),
) -> bool {
    for attempt in 0..LOCK_STATE_CLEAR_ATTEMPTS {
        let Err(error) = lock_state.write(false) else {
            return true;
        };
        flamewm_api::diag_eprintln!(
            "flamewm: session lock state clear failed (attempt {}): {error}",
            attempt + 1
        );
        if attempt + 1 < LOCK_STATE_CLEAR_ATTEMPTS {
            sleep(LOCK_STATE_CLEAR_DELAY * 2u32.pow(attempt));
        }
    }
    record(lock_failure_record(
        "x11-lock-state-clear",
        format!(
            "session lock state stayed set after {LOCK_STATE_CLEAR_ATTEMPTS} clear attempts; the session may show as locked"
        ),
        false,
    ));
    false
}

/// Ends supervision once no lock client can hold the session: clears the root flag, then releases
/// the single-instance slot, so a new lock starts only after the flag is clean.
fn end_supervision(lock_state: &dyn LockStateWriter, active: &AtomicBool) {
    clear_lock_state(lock_state, thread::sleep, append_lock_failure);
    release_lock_session(active);
}

/// [`end_supervision`] for callers that must not block, such as the WM thread. The clear and the
/// slot release run on a detached thread: a broken X channel can take seconds to give up, and the
/// slot stays held until the clear finishes, so a new lock still starts only after the flag is
/// clean. If no thread can start, the work runs inline.
fn end_supervision_detached(
    lock_state: &std::sync::Arc<dyn LockStateWriter>,
    active: &std::sync::Arc<AtomicBool>,
) {
    let worker_state = std::sync::Arc::clone(lock_state);
    let worker_active = std::sync::Arc::clone(active);
    let spawned = thread::Builder::new()
        .name("flamewm-lock-clear".to_owned())
        .spawn(move || end_supervision(&*worker_state, &worker_active));
    if spawned.is_err() {
        end_supervision(&**lock_state, active);
    }
}

/// Delay before retry `attempt` (0-based) of a failed respawn. It starts at [`LOCK_RESPAWN_DELAY`],
/// doubles, and stops at [`LOCK_CRASH_LOOP_DELAY`]: a transient spawn error is retried within about
/// a second, and a persistent one settles at the cap.
pub(super) fn respawn_retry_delay(attempt: u32) -> Duration {
    LOCK_RESPAWN_DELAY
        .saturating_mul(2u32.saturating_pow(attempt))
        .min(LOCK_CRASH_LOOP_DELAY)
}

/// Retries `spawn` until it yields a child. Each failure writes a typed failure record through
/// `record`, calls `ask_loginctl` once for the whole retry run (also recorded), then waits
/// [`respawn_retry_delay`] through `sleep` before the next attempt.
pub(super) fn respawn_until_started<T>(
    mut spawn: impl FnMut() -> std::io::Result<T>,
    mut ask_loginctl: impl FnMut(),
    mut sleep: impl FnMut(Duration),
    mut record: impl FnMut(FailureRecord),
) -> T {
    let mut asked_loginctl = false;
    let mut attempt = 0;
    loop {
        match spawn() {
            Ok(child) => return child,
            Err(error) => {
                let delay = respawn_retry_delay(attempt);
                attempt = attempt.saturating_add(1);
                record(lock_failure_record(
                    "x11-lock-respawn",
                    format!(
                        "lock screen respawn failed: {error}; retrying in {delay:?}; the desktop may be unlocked until the lock client starts"
                    ),
                    true,
                ));
                flamewm_api::diag_eprintln!(
                    "flamewm: lock screen respawn failed: {error}; retrying in {delay:?}; blast_radius=works:session|degraded:lock-screen (the desktop may be unlocked until the lock client starts)"
                );
                if !asked_loginctl {
                    asked_loginctl = true;
                    ask_loginctl();
                    record(lock_failure_record(
                        "x11-lock-loginctl",
                        "no lock client; asked loginctl lock-session for another locker",
                        true,
                    ));
                }
                sleep(delay);
            }
        }
    }
}

/// Session-root writer that reopens its X connection when a write fails. A dead connection (X
/// restart, broken socket) is replaced instead of failing every later write, so the clear is not
/// lost to one stale channel.
pub(super) struct ReconnectingLockState {
    channel: Mutex<Option<SessionLockChannel>>,
}

impl ReconnectingLockState {
    pub(super) fn new(channel: SessionLockChannel) -> Self {
        Self {
            channel: Mutex::new(Some(channel)),
        }
    }
}

impl LockStateWriter for ReconnectingLockState {
    fn write(&self, locked: bool) -> FlameResult<()> {
        let mut slot = self.channel.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(channel) = slot.take() {
            match channel.write(locked) {
                Ok(()) => {
                    *slot = Some(channel);
                    return Ok(());
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm: session lock state write failed; reconnecting: {error}"
                    );
                }
            }
        }
        let channel = connect_lock_channel(LOCK_HELPER_TIMEOUT)?;
        let result = channel.write(locked);
        *slot = Some(channel);
        result
    }
}

/// Shared handle the supervisor thread uses to take ownership of the lock child.
type SupervisorSlot = std::sync::Arc<Mutex<Option<Child>>>;

/// Process-wide single-instance slot. Injectable so tests use an isolated flag.
fn active_lock_flag() -> std::sync::Arc<AtomicBool> {
    static ACTIVE: std::sync::OnceLock<std::sync::Arc<AtomicBool>> = std::sync::OnceLock::new();
    ACTIVE
        .get_or_init(|| std::sync::Arc::new(AtomicBool::new(false)))
        .clone()
}

/// Whether a lock session is running: a lock client was started and its supervisor has not released it.
#[must_use]
pub fn lock_session_active() -> bool {
    active_lock_flag().load(std::sync::atomic::Ordering::Acquire)
}

fn acquire_lock_session(active: &AtomicBool) -> FlameResult<()> {
    active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| FlameError::new(ErrorCode::Unavailable, "a lock session is already active"))
}

fn release_lock_session(active: &AtomicBool) {
    active.store(false, Ordering::Release);
}

/// Upper bound for the helper work that can wait on another service: opening the lock channel and
/// the `loginctl` request. It bounds how long the WM event loop can be held, and a helper that
/// misses it fails the lock action instead of being reported as locked.
pub(super) const LOCK_HELPER_TIMEOUT: Duration = Duration::from_secs(3);

/// Opens the lock channel on a helper thread and waits at most `timeout` for it. After a timeout
/// the helper finishes on its own and drops the unused connection.
fn connect_lock_channel(timeout: Duration) -> FlameResult<SessionLockChannel> {
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("flamewm-lock-connect".to_owned())
        .spawn(move || {
            let _ = sender.send(SessionLockChannel::connect());
        })
        .map_err(FlameError::io)?;
    receiver.recv_timeout(timeout).unwrap_or_else(|error| {
        Err(FlameError::unavailable(format!(
            "lock channel did not open: {error}"
        )))
    })
}

/// Reaps a child that was just killed. A process stuck in uninterruptible sleep can survive SIGKILL,
/// and a `wait` on the caller's thread would block the lock request or the WM without a bound. The
/// wait runs on a detached thread instead.
fn reap_detached(child: Child) {
    // If no thread can start, the child is dropped unreaped, as before.
    let _ = child_wait::reap_on_thread(child, "flamewm-lock-reap".into());
}

/// Runs `command` and waits at most `timeout`. A child still running at the deadline is killed and
/// reaped, and the call returns `TimedOut`.
fn run_bounded(command: &mut Command, timeout: Duration) -> std::io::Result<ExitStatus> {
    let mut child = command.spawn()?;
    let poll = Duration::from_millis(10);
    let outcome = match child_wait::wait_until(&mut child, timeout, poll, poll) {
        Ok(Some(status)) => Ok(status),
        Ok(None) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "command did not finish in time",
        )),
        Err(error) => Err(error),
    };
    if outcome.is_err() {
        let _ = child.kill();
        reap_detached(child);
    }
    outcome
}

/// Asks logind for a lock through `loginctl lock-session`, bounded by [`LOCK_HELPER_TIMEOUT`].
fn request_loginctl_lock() -> std::io::Result<ExitStatus> {
    run_bounded(
        Command::new("loginctl").arg("lock-session"),
        LOCK_HELPER_TIMEOUT,
    )
}

/// Opaque black cover on every X root for as long as the session is locked. It is mapped before the
/// first locker, so each locker window stacks above it, and it stays mapped through respawns. It
/// shows only where no locker window is: a locker that died, or the gap before a respawned one maps.
///
/// The cover has its own connection. The X server destroys a connection's windows when it closes,
/// so the cover never outlives the lock even if the supervisor thread unwinds.
pub(super) struct LockCover {
    conn: RustConnection,
    windows: Vec<Window>,
}

impl LockCover {
    /// Maps one cover window per root, sized by the server to that root.
    pub(super) fn open() -> FlameResult<Self> {
        let (conn, _) = x11rb::connect(None).map_err(FlameError::io)?;
        let mut windows = Vec::new();
        for screen in &conn.setup().roots {
            let window = conn.generate_id().map_err(FlameError::io)?;
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                screen.root,
                0,
                0,
                screen.width_in_pixels,
                screen.height_in_pixels,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .override_redirect(1)
                    .background_pixel(screen.black_pixel)
                    .border_pixel(0)
                    // Selecting key events keeps keys that reach the cover from propagating to the
                    // root and the desktop; the cover discards them.
                    .event_mask(EventMask::KEY_PRESS | EventMask::KEY_RELEASE),
            )
            .map_err(FlameError::io)?
            .check()
            .map_err(FlameError::io)?;
            windows.push(window);
            conn.map_window(window)
                .map_err(FlameError::io)?
                .check()
                .map_err(FlameError::io)?;
        }
        let cover = Self { conn, windows };
        cover.take_focus();
        Ok(cover)
    }

    /// Sizes each cover window to the current geometry of its root. The root sizes in the connection
    /// setup are fixed at connect time, so a display change needs a fresh query. A window whose query
    /// fails keeps its old size and still blocks the desktop. Relies on `windows` following the order of
    /// `setup().roots`, which `open` guarantees.
    fn fit_to_roots(&self) {
        for (&window, screen) in self.windows.iter().zip(self.conn.setup().roots.iter()) {
            let Ok(cookie) = self.conn.get_geometry(screen.root) else {
                continue;
            };
            let Ok(geometry) = cookie.reply() else {
                continue;
            };
            if geometry.width == 0 || geometry.height == 0 {
                continue;
            }
            let size = ConfigureWindowAux::new()
                .width(u32::from(geometry.width))
                .height(u32::from(geometry.height));
            let _ = self.conn.configure_window(window, &size);
        }
        let _ = self.conn.flush();
    }

    /// Gives keyboard focus to the first cover window, so keys typed while no locker holds the keyboard
    /// reach the cover and no desktop window. A failed request is ignored: the cover still blocks the
    /// desktop without focus.
    fn take_focus(&self) {
        let Some(&window) = self.windows.first() else {
            return;
        };
        let _ = self
            .conn
            .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME);
        let _ = self.conn.flush();
    }
}

impl Drop for LockCover {
    fn drop(&mut self) {
        for &window in &self.windows {
            // A failed request is still removed when the connection closes just after this.
            let _ = self.conn.destroy_window(window);
        }
        let _ = self.conn.flush();
    }
}

/// Opens the cover for a new lock. A failure is recorded and the lock starts without a cover, as it
/// did before the cover existed.
fn open_lock_cover() -> Option<LockCover> {
    match LockCover::open() {
        Ok(cover) => Some(cover),
        Err(error) => {
            append_lock_failure(lock_failure_record(
                "x11-lock-cover",
                format!(
                    "lock cover unavailable: {error}; the desktop may show while the lock client starts"
                ),
                true,
            ));
            None
        }
    }
}

/// Starts the lock screen. The lock binary is spawned detached; a supervisor
/// thread respawns it if it crashes so the screen cannot silently unlock.
/// The channel and `loginctl` steps run on the caller's thread with a bound of
/// [`LOCK_HELPER_TIMEOUT`] each.
pub fn start_lock_screen() -> FlameResult<()> {
    match current_lock_program() {
        LockProgram::Screen(program) => {
            let channel = std::sync::Arc::new(ReconnectingLockState::new(connect_lock_channel(
                LOCK_HELPER_TIMEOUT,
            )?));
            start_lock_screen_with(
                program,
                spawn_supervisor_thread,
                channel,
                active_lock_flag(),
                open_lock_cover,
            )
        }
        LockProgram::Loginctl => run_loginctl_lock(request_loginctl_lock, None),
    }
}

/// Third-party locker path: there is no first-party child whose exit can signal
/// an unlock, so the root property must stay untouched here. `property` exists
/// only as a test seam; production never opens a channel on this path.
fn run_loginctl_lock(
    run: impl FnOnce() -> std::io::Result<ExitStatus>,
    _property: Option<&dyn LockStateWriter>,
) -> FlameResult<()> {
    match run() {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(FlameError::new(
            ErrorCode::PermissionDenied,
            "session action command failed",
        )),
        Err(error) => Err(FlameError::io(error)),
    }
}

/// Spawns the supervisor thread; the thread takes the lock child from `slot`.
/// Returns `Err` without taking the child if the thread cannot be spawned.
fn spawn_supervisor_thread(
    program: PathBuf,
    name: &str,
    slot: SupervisorSlot,
    lock_state: std::sync::Arc<dyn LockStateWriter>,
    active: std::sync::Arc<AtomicBool>,
    cover: Option<LockCover>,
) -> std::io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let child = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .expect("lock child handed to supervisor");
            supervise_lock(program, child, lock_state, active, cover);
        })
        .map(|_| ())
}

/// Spawns the lock child and starts its supervisor. If supervision cannot start,
/// the just-spawned child is killed and reaped before returning `Err` so a failed
/// start never leaves an unsupervised lock process running.
fn start_lock_screen_with(
    program: PathBuf,
    spawn_supervisor: impl FnOnce(
        PathBuf,
        &str,
        SupervisorSlot,
        std::sync::Arc<dyn LockStateWriter>,
        std::sync::Arc<AtomicBool>,
        Option<LockCover>,
    ) -> std::io::Result<()>,
    lock_state: std::sync::Arc<dyn LockStateWriter>,
    active: std::sync::Arc<AtomicBool>,
    open_cover: impl FnOnce() -> Option<LockCover>,
) -> FlameResult<()> {
    acquire_lock_session(&active)?;
    // Mark the session locked before the child exists: no reader can then see a
    // live lock client with an unlocked root property.
    if let Err(error) = lock_state.write(true) {
        release_lock_session(&active);
        return Err(error);
    }
    // The cover maps before the locker, so the locker's windows stack above it.
    let cover = open_cover();
    let child = match spawn_lock_process(&program, &[]) {
        Ok(child) => child,
        Err(error) => {
            // No lock client was started, so nothing holds the session: clear the flag.
            end_supervision_detached(&lock_state, &active);
            return Err(FlameError::io(error));
        }
    };
    let slot = SupervisorSlot::new(Mutex::new(Some(child)));
    let started = spawn_supervisor(
        program,
        "flamewm-lock-supervisor",
        SupervisorSlot::clone(&slot),
        std::sync::Arc::clone(&lock_state),
        active.clone(),
        cover,
    );
    if let Err(error) = started {
        if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = child.kill();
            reap_detached(child);
        }
        // The child was killed above, so no lock client holds the session: clear the flag.
        end_supervision_detached(&lock_state, &active);
        return Err(FlameError::io(error));
    }
    Ok(())
}

pub(super) fn current_lock_program() -> LockProgram {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let path_var = std::env::var_os("PATH");
    resolve_lock_program(exe_dir.as_deref(), path_var.as_deref())
}

/// Whether the Lock action can run at all, for the session capabilities. A `flamewm-lock` client
/// is enough on its own; otherwise the `loginctl` fallback must be on `PATH`. Gating on
/// `/usr/bin/loginctl` alone hid Lock on hosts without that binary (sysvinit, runit, antiX) even
/// though the client was installed and `start_lock_screen` would run it.
#[must_use]
pub fn lock_action_available() -> bool {
    let path_var = std::env::var_os("PATH");
    lock_action_available_with(&current_lock_program(), path_var.as_deref())
}

fn lock_action_available_with(program: &LockProgram, path_var: Option<&OsStr>) -> bool {
    match program {
        LockProgram::Screen(_) => true,
        // `Command::new("loginctl")` resolves through `PATH` and needs an executable there,
        // so the probe does the same.
        LockProgram::Loginctl => path_var.is_some_and(|path| {
            std::env::split_paths(path).any(|dir| is_executable_file(&dir.join("loginctl")))
        }),
    }
}

/// Argument vector for the preview lock: it takes no grabs and exits on any input.
pub(super) const LOCK_PREVIEW_ARGS: &[&str] = &["--preview"];

/// Argument vector for the screensaver preview: ribbons only, no grabs, no PAM, exits on input.
pub(super) const SCREENSAVER_PREVIEW_ARGS: &[&str] = &["--preview-screensaver"];

/// The single live lock preview child. Reaped with `try_wait` before each spawn decision.
pub(super) static LOCK_PREVIEW: Mutex<Option<Child>> = Mutex::new(None);

/// The single live screensaver preview child, tracked separately from the lock preview.
pub(super) static SCREENSAVER_PREVIEW: Mutex<Option<Child>> = Mutex::new(None);

/// Spawns a preview unless `slot` still holds a running child. An exited child is reaped first.
pub(super) fn spawn_preview_once(
    slot: &mut Option<Child>,
    program: &Path,
    args: &[&str],
) -> std::io::Result<()> {
    if let Some(child) = slot.as_mut() {
        match child.try_wait() {
            Ok(None) => return Ok(()),
            Ok(Some(_)) => {}
            // Unknown status: kill, then reap off-thread so no zombie is left behind.
            Err(_) => {
                let _ = child.kill();
                if let Some(stuck) = slot.take() {
                    reap_detached(stuck);
                }
            }
        }
    }
    *slot = Some(spawn_lock_process(program, args)?);
    Ok(())
}

/// Starts one preview of `slot`'s kind. At most one preview of each kind runs at a time.
pub(super) fn start_preview(slot: &Mutex<Option<Child>>, args: &[&str]) -> FlameResult<()> {
    match current_lock_program() {
        LockProgram::Screen(program) => {
            let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
            spawn_preview_once(&mut slot, &program, args).map_err(FlameError::io)
        }
        LockProgram::Loginctl => Err(FlameError::new(
            ErrorCode::NotFound,
            "flamewm-lock binary not found; lock preview unavailable",
        )),
    }
}

/// Starts the lock screen in preview mode. At most one preview runs at a time.
pub fn start_lock_preview() -> FlameResult<()> {
    start_preview(&LOCK_PREVIEW, LOCK_PREVIEW_ARGS)
}

/// Starts the screensaver preview. At most one preview runs at a time.
pub fn start_screensaver_preview() -> FlameResult<()> {
    start_preview(&SCREENSAVER_PREVIEW, SCREENSAVER_PREVIEW_ARGS)
}

#[cfg(test)]
pub(super) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flamewm-lock-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[cfg(test)]
mod lock_preview_tests {
    use super::*;

    /// Fake lock binary: logs its argv once per launch, then runs until killed.
    fn fake_lock(dir: &Path) -> PathBuf {
        let program = dir.join(LOCK_SCREEN_BINARY);
        let body = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nexec sleep 30\n",
            dir.join("launches.log").display()
        );
        std::fs::write(&program, body).expect("write fake lock");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake lock");
        program
    }

    fn launches(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("launches.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn wait_for_launches(dir: &Path, count: usize) {
        // 10 s: the fake lock is a shell script and the workspace suite runs under heavy load.
        for _ in 0..1000 {
            if launches(dir).len() >= count {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("expected {count} launches, saw {:?}", launches(dir));
    }

    /// Spawns the preview, retrying `ETXTBSY`: exec of a just-written script races with a fork
    /// in a parallel test thread that still holds the write fd.
    fn spawn_retrying(slot: &mut Option<Child>, program: &Path) -> std::io::Result<()> {
        spawn_retrying_with(slot, program, LOCK_PREVIEW_ARGS)
    }

    fn spawn_retrying_with(
        slot: &mut Option<Child>,
        program: &Path,
        args: &[&str],
    ) -> std::io::Result<()> {
        let mut last = None;
        for _ in 0..100 {
            match spawn_preview_once(slot, program, args) {
                Err(error) if error.raw_os_error() == Some(26) => {
                    last = Some(error);
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => return other,
            }
        }
        Err(last.expect("retried at least once"))
    }

    #[test]
    fn preview_argument_vector_is_exactly_preview_flag() {
        assert_eq!(LOCK_PREVIEW_ARGS, ["--preview"]);
    }

    #[test]
    fn screensaver_preview_argument_vector_is_exactly_its_flag() {
        assert_eq!(SCREENSAVER_PREVIEW_ARGS, ["--preview-screensaver"]);
    }

    #[test]
    fn screensaver_preview_spawns_once_with_only_its_flag() {
        let dir = temp_dir("screensaver-argv");
        let program = fake_lock(&dir);
        let mut slot = None;
        spawn_retrying_with(&mut slot, &program, SCREENSAVER_PREVIEW_ARGS).expect("spawn");
        spawn_preview_once(&mut slot, &program, SCREENSAVER_PREVIEW_ARGS).expect("second spawn");
        wait_for_launches(&dir, 1);
        assert_eq!(launches(&dir), ["--preview-screensaver"]);
        let _ = slot.expect("child tracked").kill();
    }

    #[test]
    fn preview_spawns_fake_lock_with_only_the_preview_flag() {
        let dir = temp_dir("argv");
        let program = fake_lock(&dir);
        let mut slot = None;
        spawn_retrying(&mut slot, &program).expect("spawn preview");
        wait_for_launches(&dir, 1);
        assert_eq!(launches(&dir), ["--preview"]);
        let _ = slot.expect("child tracked").kill();
    }

    #[test]
    fn second_preview_is_refused_while_first_is_running() {
        let dir = temp_dir("single");
        let program = fake_lock(&dir);
        let mut slot = None;
        spawn_retrying(&mut slot, &program).expect("first preview");
        spawn_retrying(&mut slot, &program).expect("second call is a no-op");
        wait_for_launches(&dir, 1);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            launches(&dir).len(),
            1,
            "a second preview spawned while one runs"
        );
        let _ = slot.expect("child tracked").kill();
    }

    #[test]
    fn exited_preview_is_reaped_and_a_new_one_starts() {
        let dir = temp_dir("reap");
        let program = fake_lock(&dir);
        let mut slot = None;
        spawn_retrying(&mut slot, &program).expect("first preview");
        wait_for_launches(&dir, 1);
        let child = slot.as_mut().expect("child tracked");
        child.kill().expect("kill preview");
        child.wait().expect("reap preview");
        spawn_retrying(&mut slot, &program).expect("preview after exit");
        wait_for_launches(&dir, 2);
        let _ = slot.expect("child tracked").kill();
    }
}

#[cfg(test)]
mod lock_resolution_tests {
    use super::*;

    fn write_binary(dir: &Path, mode: u32) {
        let path = dir.join(LOCK_SCREEN_BINARY);
        std::fs::write(&path, b"#!/bin/sh\n").expect("write binary");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .expect("chmod binary");
    }

    #[test]
    fn falls_back_to_loginctl_when_binary_absent() {
        let exe = temp_dir("absent-exe");
        let path = temp_dir("absent-path");
        let path_var = std::env::join_paths([&path]).expect("join");
        assert_eq!(
            resolve_lock_program(Some(&exe), Some(&path_var)),
            LockProgram::Loginctl
        );
        assert_eq!(resolve_lock_program(None, None), LockProgram::Loginctl);
    }

    #[test]
    fn prefers_sibling_of_current_executable() {
        let exe = temp_dir("sibling-exe");
        let path = temp_dir("sibling-path");
        write_binary(&exe, 0o755);
        write_binary(&path, 0o755);
        let path_var = std::env::join_paths([&path]).expect("join");
        assert_eq!(
            resolve_lock_program(Some(&exe), Some(&path_var)),
            LockProgram::Screen(exe.join(LOCK_SCREEN_BINARY))
        );
    }

    #[test]
    fn finds_binary_on_path_when_not_beside_executable() {
        let exe = temp_dir("path-exe");
        let path = temp_dir("path-dir");
        write_binary(&path, 0o755);
        let path_var = std::env::join_paths([&exe, &path]).expect("join");
        assert_eq!(
            resolve_lock_program(Some(&exe), Some(&path_var)),
            LockProgram::Screen(path.join(LOCK_SCREEN_BINARY))
        );
    }

    #[test]
    fn ignores_non_executable_binary() {
        let exe = temp_dir("noexec-exe");
        write_binary(&exe, 0o644);
        assert_eq!(
            resolve_lock_program(Some(&exe), None),
            LockProgram::Loginctl
        );
    }

    #[test]
    fn lock_is_available_with_a_client_or_an_executable_loginctl_on_path() {
        let client_only = temp_dir("avail-client");
        let with_loginctl = temp_dir("avail-loginctl");
        let not_executable = temp_dir("avail-noexec");
        std::fs::write(with_loginctl.join("loginctl"), b"#!/bin/sh\n").expect("write loginctl");
        std::fs::set_permissions(
            with_loginctl.join("loginctl"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("chmod loginctl");
        std::fs::write(not_executable.join("loginctl"), b"#!/bin/sh\n").expect("write loginctl");
        let bare_path = std::env::join_paths([&client_only]).expect("join");
        let loginctl_path = std::env::join_paths([&client_only, &with_loginctl]).expect("join");
        let noexec_path = std::env::join_paths([&client_only, &not_executable]).expect("join");
        let client = LockProgram::Screen(client_only.join(LOCK_SCREEN_BINARY));

        assert!(!lock_action_available_with(
            &LockProgram::Loginctl,
            Some(&bare_path)
        ));
        assert!(!lock_action_available_with(&LockProgram::Loginctl, None));
        assert!(!lock_action_available_with(
            &LockProgram::Loginctl,
            Some(&noexec_path)
        ));
        assert!(lock_action_available_with(
            &LockProgram::Loginctl,
            Some(&loginctl_path)
        ));
        assert!(lock_action_available_with(&client, Some(&bare_path)));
        assert!(lock_action_available_with(&client, None));
    }
}
#[cfg(test)]
mod lock_supervision_tests {
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    /// Raw wait status: exit code lives in bits 8..16, a signal in bits 0..7.
    fn exited(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    fn killed(signal: i32) -> ExitStatus {
        ExitStatus::from_raw(signal)
    }

    fn refusal() -> ExitStatus {
        exited(i32::from(flamewm_session_core::LOCK_REFUSED_EXIT_CODE))
    }

    #[test]
    fn successful_exit_unlocks_and_ends_supervision() {
        assert_eq!(decide(exited(0), 0, true), LockSupervision::Stop);
        assert_eq!(
            decide(exited(0), LOCK_RESPAWN_CAP - 1, false),
            LockSupervision::Stop
        );
    }

    #[test]
    fn nonzero_exit_and_sigkill_respawn_after_backoff() {
        let respawn = LockSupervision::Respawn {
            delay: Duration::from_millis(500),
        };
        assert_eq!(decide(exited(1), 0, true), respawn);
        assert_eq!(decide(killed(9), 0, true), respawn);
        assert_eq!(decide(killed(9), LOCK_RESPAWN_CAP - 1, false), respawn);
    }

    #[test]
    fn crash_loop_keeps_respawning_after_longer_delay() {
        let backoff = LockSupervision::Respawn {
            delay: LOCK_CRASH_LOOP_DELAY,
        };
        assert_eq!(decide(killed(9), LOCK_RESPAWN_CAP, false), backoff);
        assert_eq!(decide(exited(1), LOCK_RESPAWN_CAP + 3, false), backoff);
    }

    #[test]
    fn refusal_on_first_launch_ends_supervision_without_respawn() {
        assert_eq!(decide(refusal(), 0, true), LockSupervision::Refused);
        assert_eq!(
            decide(refusal(), LOCK_RESPAWN_CAP + 3, true),
            LockSupervision::Refused
        );
    }

    #[test]
    fn refusal_from_a_respawned_locker_still_respawns() {
        // A respawned locker can refuse while an earlier instance already locked the session, so
        // ending here would clear the flag over a live lock. It keeps respawning instead.
        let respawn = LockSupervision::Respawn {
            delay: LOCK_RESPAWN_DELAY,
        };
        assert_eq!(decide(refusal(), 0, false), respawn);
    }

    #[test]
    fn refusal_code_from_a_signal_is_not_a_refusal() {
        // Raw 78 is signal 78, not exit status 78: `code()` is `None`.
        let respawn = LockSupervision::Respawn {
            delay: LOCK_RESPAWN_DELAY,
        };
        assert_eq!(decide(killed(78), 0, true), respawn);
    }

    #[test]
    fn respawn_retry_delay_doubles_from_the_respawn_delay_and_caps() {
        assert_eq!(respawn_retry_delay(0), LOCK_RESPAWN_DELAY);
        assert_eq!(respawn_retry_delay(1), Duration::from_millis(1000));
        assert_eq!(respawn_retry_delay(2), Duration::from_millis(2000));
        assert_eq!(respawn_retry_delay(3), Duration::from_millis(4000));
        assert_eq!(respawn_retry_delay(4), LOCK_CRASH_LOOP_DELAY);
        assert_eq!(respawn_retry_delay(u32::MAX), LOCK_CRASH_LOOP_DELAY);
    }

    /// Three failed spawns then success: the child comes back after three sleeps that back off
    /// from the respawn delay, loginctl is asked once, and every retry plus the loginctl fallback
    /// emits a typed failure record. No real sleeping, processes or log writes: the spawn result is
    /// a token and the sleep, loginctl and record hooks only capture calls.
    #[test]
    fn failed_respawns_back_off_and_ask_loginctl_once() {
        let mut attempts = 0;
        let mut sleeps = Vec::new();
        let mut loginctl_calls = 0;
        let mut records = Vec::new();
        let started = respawn_until_started(
            || {
                attempts += 1;
                if attempts <= 3 {
                    Err(std::io::Error::other("spawn failed"))
                } else {
                    Ok(attempts)
                }
            },
            || loginctl_calls += 1,
            |delay| sleeps.push(delay),
            |record| records.push(record),
        );
        assert_eq!(started, 4);
        assert_eq!(
            sleeps,
            [
                Duration::from_millis(500),
                Duration::from_millis(1000),
                Duration::from_millis(2000)
            ]
        );
        assert_eq!(loginctl_calls, 1);
        assert_eq!(
            records.iter().map(|r| r.stage.as_str()).collect::<Vec<_>>(),
            [
                "x11-lock-respawn",
                "x11-lock-loginctl",
                "x11-lock-respawn",
                "x11-lock-respawn"
            ]
        );
        for record in &records {
            assert_eq!(record.code, FailureCode::SubsystemError);
            assert!(record.fallback_taken);
            assert_eq!(record.blast_radius.still_works, ["session", "shell", "wm"]);
            assert_eq!(record.blast_radius.degraded, ["lock_screen"]);
        }
        assert!(records[0].cause.contains("spawn failed"));
        assert!(records[1].cause.contains("loginctl"));
    }

    #[test]
    fn immediate_respawn_skips_sleep_loginctl_and_records() {
        let mut sleeps = 0;
        let mut loginctl_calls = 0;
        let mut records = Vec::new();
        let started = respawn_until_started(
            || Ok("child"),
            || loginctl_calls += 1,
            |_| sleeps += 1,
            |record| records.push(record),
        );
        assert_eq!(started, "child");
        assert_eq!(sleeps, 0);
        assert_eq!(loginctl_calls, 0);
        assert_eq!(records.len(), 0);
    }

    #[test]
    fn lock_failure_record_carries_stage_cause_blast_radius_and_fallback() {
        let record = lock_failure_record("x11-lock-crash-loop", "lock screen died", true);
        assert_eq!(record.stage, "x11-lock-crash-loop");
        assert_eq!(record.cause, "lock screen died");
        assert_eq!(record.code, FailureCode::SubsystemError);
        assert_eq!(
            record.blast_radius,
            BlastRadius::new(["session", "shell", "wm"], ["lock_screen"])
        );
        assert!(record.fallback_taken);
        let line = record.to_log_line();
        assert!(line.contains("stage=\"x11-lock-crash-loop\""));
        assert!(line.contains("code=subsystem_error"));
        assert!(line.contains("degraded=\"lock_screen\""));
    }
}

#[cfg(test)]
mod lock_start_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn isolated_flag() -> std::sync::Arc<AtomicBool> {
        std::sync::Arc::new(AtomicBool::new(false))
    }

    struct RecordingLockState(std::sync::Arc<Mutex<Vec<bool>>>);

    impl LockStateWriter for RecordingLockState {
        fn write(&self, locked: bool) -> FlameResult<()> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(locked);
            Ok(())
        }
    }

    fn recording_writer() -> (
        std::sync::Arc<dyn LockStateWriter>,
        std::sync::Arc<Mutex<Vec<bool>>>,
    ) {
        let writes = std::sync::Arc::new(Mutex::new(Vec::new()));
        (
            std::sync::Arc::new(RecordingLockState(std::sync::Arc::clone(&writes))),
            writes,
        )
    }

    /// Fails its first `failures` writes, then accepts them, and logs every attempt.
    struct FlakyLockState {
        failures: Mutex<u32>,
        writes: std::sync::Arc<Mutex<Vec<bool>>>,
    }

    impl LockStateWriter for FlakyLockState {
        fn write(&self, locked: bool) -> FlameResult<()> {
            self.writes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(locked);
            let mut failures = self.failures.lock().unwrap_or_else(PoisonError::into_inner);
            if *failures > 0 {
                *failures -= 1;
                return Err(FlameError::io("connection lost"));
            }
            Ok(())
        }
    }

    #[test]
    fn clear_retries_with_doubling_delay_until_it_lands() {
        let writes = std::sync::Arc::new(Mutex::new(Vec::new()));
        let state = FlakyLockState {
            failures: Mutex::new(2),
            writes: std::sync::Arc::clone(&writes),
        };
        let mut delays = Vec::new();
        let mut records = Vec::new();
        assert!(clear_lock_state(
            &state,
            |delay| delays.push(delay),
            |record| records.push(record),
        ));
        assert_eq!(
            *writes.lock().unwrap_or_else(PoisonError::into_inner),
            vec![false, false, false]
        );
        assert_eq!(
            delays,
            vec![LOCK_STATE_CLEAR_DELAY, LOCK_STATE_CLEAR_DELAY * 2]
        );
        assert_eq!(
            records,
            [] as [flamewm_api::failure_record::FailureRecord; 0]
        );
    }

    #[test]
    fn clear_gives_up_after_bounded_attempts_and_records_the_failure() {
        let writes = std::sync::Arc::new(Mutex::new(Vec::new()));
        let state = FlakyLockState {
            failures: Mutex::new(u32::MAX),
            writes: std::sync::Arc::clone(&writes),
        };
        let mut delays = Vec::new();
        let mut records = Vec::new();
        assert!(!clear_lock_state(
            &state,
            |delay| delays.push(delay),
            |record| records.push(record),
        ));
        assert_eq!(
            writes.lock().unwrap_or_else(PoisonError::into_inner).len(),
            LOCK_STATE_CLEAR_ATTEMPTS as usize
        );
        assert_eq!(delays.len(), LOCK_STATE_CLEAR_ATTEMPTS as usize - 1);
        assert_eq!(records.len(), 1);
    }

    /// Writes an executable `sh` script and proves it is exec-ready before returning. Exec of a
    /// just-written script races with a fork in a parallel test thread that still holds the write
    /// fd and fails with `ETXTBSY` (26). A successful exec shows no such fork remains, and the
    /// write fd is closed, so no later fork can hold it: the caller's own spawn cannot hit it.
    fn write_executable_script(path: &Path, body: &str) {
        std::fs::write(path, body).expect("write fake lock");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake lock");
        for _ in 0..100 {
            match spawn_lock_process(path, &[]) {
                Ok(mut probe) => {
                    let _ = probe.kill();
                    let _ = probe.wait();
                    return;
                }
                Err(error) if error.raw_os_error() == Some(26) => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => panic!("probe {}: {error}", path.display()),
            }
        }
        panic!("{} stayed ETXTBSY", path.display());
    }

    /// Fake lock binary that stays alive until killed.
    fn long_running_lock(dir: &Path) -> PathBuf {
        let program = dir.join(LOCK_SCREEN_BINARY);
        write_executable_script(&program, "#!/bin/sh\nexec sleep 30\n");
        program
    }

    fn pid_alive(pid: u32) -> bool {
        Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn failed_supervisor_spawn_kills_and_reaps_the_lock_child() {
        let dir = temp_dir("supervisor-spawn-failure");
        let program = long_running_lock(&dir);
        let observed = std::sync::Arc::new(Mutex::new(None));
        let observed_seam = std::sync::Arc::clone(&observed);
        let (lock_state, writes) = recording_writer();
        let active = isolated_flag();
        let result = start_lock_screen_with(
            program,
            |_, _, slot, _, _, _| {
                *observed_seam.lock().unwrap_or_else(PoisonError::into_inner) = slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .map(Child::id);
                Err(std::io::Error::other("forced thread spawn failure"))
            },
            lock_state,
            std::sync::Arc::clone(&active),
            || None,
        );
        assert!(result.is_err());
        // The clear runs on a detached thread, so wait for it before checking the flag.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while active.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            *writes.lock().unwrap_or_else(PoisonError::into_inner),
            vec![true, false],
            "session must be marked locked before the child spawns, and cleared once it is reaped"
        );
        assert!(!active.load(Ordering::Acquire));
        let pid = observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("lock child was spawned");
        // The child is killed and reaped on a detached thread, so poll: `kill -0` also succeeds for a
        // killed child that is not yet reaped.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pid_alive(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !pid_alive(pid),
            "lock child {pid} survived a failed supervisor spawn"
        );
    }

    /// A clear that stalls (a slow or broken X channel) must not hold the caller, and the slot stays
    /// held until the clear finishes.
    #[test]
    fn detached_clear_does_not_block_the_caller() {
        /// Stalls its write, then succeeds. A failing write would reach `append_lock_failure` after
        /// five attempts and write to the real session log from the test run.
        struct StalledLockState;
        impl LockStateWriter for StalledLockState {
            fn write(&self, _locked: bool) -> FlameResult<()> {
                thread::sleep(std::time::Duration::from_millis(800));
                Ok(())
            }
        }
        let lock_state: std::sync::Arc<dyn LockStateWriter> = std::sync::Arc::new(StalledLockState);
        let active = isolated_flag();
        active.store(true, Ordering::Release);
        let started = std::time::Instant::now();
        end_supervision_detached(&lock_state, &active);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(400),
            "the caller waited for the stuck clear"
        );
        assert!(
            active.load(Ordering::Acquire),
            "the slot was released before the clear finished"
        );
    }

    #[test]
    fn clean_unlock_clears_state_only_after_successful_exit() {
        let dir = temp_dir("lock-state-lifecycle");
        let program = dir.join(LOCK_SCREEN_BINARY);
        write_executable_script(&program, "#!/bin/sh\nexit 0\n");
        let (lock_state, writes) = recording_writer();
        let supervisor_state = std::sync::Arc::clone(&lock_state);
        let active = isolated_flag();
        let supervisor_active = std::sync::Arc::clone(&active);
        start_lock_screen_with(
            program,
            move |program, _, slot, _, _, _| {
                let child = slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .expect("lock child handed to supervisor");
                supervise_lock(program, child, supervisor_state, supervisor_active, None);
                Ok(())
            },
            lock_state,
            std::sync::Arc::clone(&active),
            || None,
        )
        .expect("lock start");
        assert_eq!(
            *writes.lock().unwrap_or_else(PoisonError::into_inner),
            vec![true, false]
        );
        assert!(!active.load(Ordering::Acquire));
    }

    #[test]
    fn duplicate_lock_start_is_rejected_without_publishing() {
        let dir = temp_dir("duplicate-lock-start");
        let (lock_state, writes) = recording_writer();
        let active = isolated_flag();
        active.store(true, Ordering::Release);
        let result = start_lock_screen_with(
            dir.join(LOCK_SCREEN_BINARY),
            |_, _, _, _, _, _| Ok(()),
            lock_state,
            active,
            || None,
        );
        assert!(result.is_err());
        assert!(
            writes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }

    #[test]
    fn loginctl_path_leaves_lock_property_untouched() {
        let (lock_state, writes) = recording_writer();
        run_loginctl_lock(|| Ok(ExitStatus::from_raw(0)), Some(lock_state.as_ref()))
            .expect("loginctl lock");
        let result = run_loginctl_lock(
            || Err(std::io::Error::other("loginctl failed")),
            Some(lock_state.as_ref()),
        );
        assert!(result.is_err());
        assert!(
            writes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "unsupervised third-party lock must not publish root state"
        );
    }
}
