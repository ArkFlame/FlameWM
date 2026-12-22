use super::*;

use flamewm_session_core::diagnostics::{BlastRadius, FailureCode, FailureRecord};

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
    Respawn { delay: Duration },
    Stop,
}

/// A successful exit means the user unlocked, so supervision ends. Any other
/// exit (non-zero status or a signal such as SIGKILL, which drops the grabs)
/// respawns the lock; past the crash-loop cap the respawn delay grows instead.
pub(super) fn decide(exit_status: ExitStatus, recent_restarts: usize) -> LockSupervision {
    if exit_status.success() {
        LockSupervision::Stop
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
    use flamewm_session_core::diagnostics::{append_record, session_log_path};
    let fallback = PathBuf::from("/tmp/flamewm-session.log");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let log = session_log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
    if let Err(error) = append_record(&log, &record) {
        eprintln!("flamewm: lock failure record write failed: {error}");
    }
}

/// Owns the lock child for the lifetime of the lock screen: respawns it per
/// [`decide`] and returns once supervision stops.
pub(super) fn supervise_lock(
    program: PathBuf,
    mut child: Child,
    lock_state: std::sync::Arc<dyn LockStateWriter>,
    active: std::sync::Arc<AtomicBool>,
) {
    let mut restarts: VecDeque<Instant> = VecDeque::new();
    loop {
        let status = match child.wait() {
            Ok(status) => status,
            Err(error) => {
                eprintln!("flamewm: lock screen wait failed: {error}");
                release_lock_session(&active);
                return;
            }
        };
        let now = Instant::now();
        while restarts
            .front()
            .is_some_and(|at| now.duration_since(*at) > LOCK_RESPAWN_WINDOW)
        {
            restarts.pop_front();
        }
        match decide(status, restarts.len()) {
            LockSupervision::Stop => {
                // Only this supervisor clears the root property, and only after a
                // successful child exit; crashes leave the session marked locked.
                if let Err(error) = lock_state.write(false) {
                    eprintln!("flamewm: session lock state clear failed: {error}");
                }
                // Last (single-instance) supervisor exits: release the slot only
                // after the property is cleared, never before.
                release_lock_session(&active);
                return;
            }
            LockSupervision::Respawn { delay } => {
                if delay == LOCK_CRASH_LOOP_DELAY {
                    append_lock_failure(lock_failure_record(
                        "x11-lock-crash-loop",
                        format!("lock screen exited ({status}) in a crash loop"),
                        true,
                    ));
                    eprintln!(
                        "flamewm: lock screen exited ({status}) in a crash loop; respawning after {delay:?}"
                    );
                }
                thread::sleep(delay);
                restarts.push_back(Instant::now());
                // Fail closed: with no lock client the desktop would be exposed, so a failed
                // respawn is retried at the crash-loop delay instead of ending supervision.
                // `loginctl lock-session` only signals a client, which is gone, so it is asked
                // once for any other locker that is listening.
                child = respawn_until_started(
                    || spawn_lock_process(&program, &[]),
                    || {
                        let _ = Command::new("loginctl").arg("lock-session").status();
                    },
                    thread::sleep,
                    append_lock_failure,
                );
            }
        }
    }
}

/// Retries `spawn` until it yields a child. Each failure writes a typed failure record through
/// `record`, calls `ask_loginctl` once for the whole retry run (also recorded), then waits
/// [`LOCK_CRASH_LOOP_DELAY`] through `sleep` before the next attempt.
pub(super) fn respawn_until_started<T>(
    mut spawn: impl FnMut() -> std::io::Result<T>,
    mut ask_loginctl: impl FnMut(),
    mut sleep: impl FnMut(Duration),
    mut record: impl FnMut(FailureRecord),
) -> T {
    let mut asked_loginctl = false;
    loop {
        match spawn() {
            Ok(child) => return child,
            Err(error) => {
                record(lock_failure_record(
                    "x11-lock-respawn",
                    format!(
                        "lock screen respawn failed: {error}; retrying in {LOCK_CRASH_LOOP_DELAY:?}; the desktop may be unlocked until the lock client starts"
                    ),
                    true,
                ));
                eprintln!(
                    "flamewm: lock screen respawn failed: {error}; retrying in {LOCK_CRASH_LOOP_DELAY:?}; blast_radius=works:session|degraded:lock-screen (the desktop may be unlocked until the lock client starts)"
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
                sleep(LOCK_CRASH_LOOP_DELAY);
            }
        }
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

fn acquire_lock_session(active: &AtomicBool) -> FlameResult<()> {
    active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| FlameError::new(ErrorCode::Unavailable, "a lock session is already active"))
}

fn release_lock_session(active: &AtomicBool) {
    active.store(false, Ordering::Release);
}

/// Starts the lock screen. The lock binary is spawned detached; a supervisor
/// thread respawns it if it crashes so the screen cannot silently unlock.
pub fn start_lock_screen() -> FlameResult<()> {
    match current_lock_program() {
        LockProgram::Screen(program) => {
            let channel = std::sync::Arc::new(SessionLockChannel::connect()?);
            start_lock_screen_with(
                program,
                spawn_supervisor_thread,
                channel,
                active_lock_flag(),
            )
        }
        LockProgram::Loginctl => run_loginctl_lock(
            || Command::new("loginctl").arg("lock-session").status(),
            None,
        ),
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
) -> std::io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let child = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .expect("lock child handed to supervisor");
            supervise_lock(program, child, lock_state, active);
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
    ) -> std::io::Result<()>,
    lock_state: std::sync::Arc<dyn LockStateWriter>,
    active: std::sync::Arc<AtomicBool>,
) -> FlameResult<()> {
    acquire_lock_session(&active)?;
    // Mark the session locked before the child exists: no reader can then see a
    // live lock client with an unlocked root property. A failed supervisor start
    // leaves the property set rather than exposing the session.
    if let Err(error) = lock_state.write(true) {
        release_lock_session(&active);
        return Err(error);
    }
    let child = match spawn_lock_process(&program, &[]) {
        Ok(child) => child,
        Err(error) => {
            release_lock_session(&active);
            return Err(FlameError::io(error));
        }
    };
    let slot = SupervisorSlot::new(Mutex::new(Some(child)));
    let started = spawn_supervisor(
        program,
        "flamewm-lock-supervisor",
        SupervisorSlot::clone(&slot),
        lock_state,
        active.clone(),
    );
    if let Err(error) = started {
        if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        release_lock_session(&active);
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
            // Unknown status: kill and reap so the replaced child is not left as a zombie.
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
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

    #[test]
    fn successful_exit_unlocks_and_ends_supervision() {
        assert_eq!(decide(exited(0), 0), LockSupervision::Stop);
        assert_eq!(
            decide(exited(0), LOCK_RESPAWN_CAP - 1),
            LockSupervision::Stop
        );
    }

    #[test]
    fn nonzero_exit_and_sigkill_respawn_after_backoff() {
        let respawn = LockSupervision::Respawn {
            delay: Duration::from_millis(500),
        };
        assert_eq!(decide(exited(1), 0), respawn);
        assert_eq!(decide(killed(9), 0), respawn);
        assert_eq!(decide(killed(9), LOCK_RESPAWN_CAP - 1), respawn);
    }

    #[test]
    fn crash_loop_keeps_respawning_after_longer_delay() {
        let backoff = LockSupervision::Respawn {
            delay: LOCK_CRASH_LOOP_DELAY,
        };
        assert_eq!(decide(killed(9), LOCK_RESPAWN_CAP), backoff);
        assert_eq!(decide(exited(1), LOCK_RESPAWN_CAP + 3), backoff);
    }

    /// Three failed spawns then success: the child comes back after exactly three sleeps of the
    /// crash-loop delay, loginctl is asked once, and every retry plus the loginctl fallback emits
    /// a typed failure record. No real sleeping, processes or log writes: the spawn result is a
    /// token and the sleep, loginctl and record hooks only capture calls.
    #[test]
    fn failed_respawns_retry_at_crash_loop_delay_and_ask_loginctl_once() {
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
        assert_eq!(sleeps, vec![LOCK_CRASH_LOOP_DELAY; 3]);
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
            |_, _, slot, _, _| {
                *observed_seam.lock().unwrap_or_else(PoisonError::into_inner) = slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .map(Child::id);
                Err(std::io::Error::other("forced thread spawn failure"))
            },
            lock_state,
            std::sync::Arc::clone(&active),
        );
        assert!(result.is_err());
        assert_eq!(
            *writes.lock().unwrap_or_else(PoisonError::into_inner),
            vec![true],
            "session must be marked locked before the child spawns"
        );
        assert!(!active.load(Ordering::Acquire));
        let pid = observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("lock child was spawned");
        assert!(
            !pid_alive(pid),
            "lock child {pid} survived a failed supervisor spawn"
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
            move |program, _, slot, _, _| {
                let child = slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .expect("lock child handed to supervisor");
                supervise_lock(program, child, supervisor_state, supervisor_active);
                Ok(())
            },
            lock_state,
            std::sync::Arc::clone(&active),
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
            |_, _, _, _, _| Ok(()),
            lock_state,
            active,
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
