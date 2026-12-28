use super::*;
use flamewm_wm_x11::startup_safety::{KILL_REAP_LIMIT, wait_bounded};
use rustix::process::{WaitOptions, waitpid};
use std::sync::Mutex;

/// Children that survived SIGKILL and left their slot. Dropping a `std::process::Child` does not
/// reap it, so the pid stays here until [`reap_abandoned`] finds it gone.
static ABANDONED: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

/// Recovery action for one supervisor abort path, paired with the typed failure record that
/// describes it. Keeping both in one value lets the supervisor record and act atomically, and
/// lets fault-injection tests assert stage, cause, blast radius and fallback without a real
/// process tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AbortRecovery {
    pub(super) decision: SupervisorDecision,
    pub(super) record: FailureRecord,
}

/// Build the recovery for a supervisor abort path. `cause` is the injected fault description and
/// `timestamp` is injected so tests stay deterministic; production passes [`unix_seconds_now`].
/// The blast radius names the roles that still work and the role that is degraded, so records from
/// different paths can be compared field by field.
pub(super) fn abort_recovery(
    role: SessionRole,
    cause: &str,
    decision: SupervisorDecision,
    fallback_taken: bool,
    timestamp: u64,
) -> AbortRecovery {
    let still_works: &[&str] = match role {
        SessionRole::WindowManager => &[],
        SessionRole::Desktop => &["window manager", "shell"],
        SessionRole::Shell => &["window manager", "desktop"],
    };
    let degraded: &[&str] = match role {
        SessionRole::WindowManager => &["desktop", "shell"],
        SessionRole::Desktop => &["desktop"],
        SessionRole::Shell => &["shell"],
    };
    let record = FailureRecord::new(
        role_label(role),
        if decision == SupervisorDecision::GiveUp {
            FailureCode::RestartLimit
        } else {
            FailureCode::SubsystemError
        },
        cause,
        BlastRadius::new(still_works.iter().copied(), degraded.iter().copied()),
        fallback_taken,
        timestamp,
    );
    AbortRecovery { decision, record }
}

/// Append a typed failure record to the resolved session log. Best effort: a missing log
/// location must never abort recovery.
pub(super) fn record_failure(record: &FailureRecord) {
    if let Some((path, _)) = session_diagnostics::log_location() {
        let _ = append_record(&path, record);
    }
}

pub(super) struct Running {
    pub(super) plan: ProcessPlan,
    pub(super) child: Child,
    pub(super) supervisor: ProcessSupervisorPolicy,
    /// Set when a desktop or shell replacement exited and its slot was dropped. The exit stays
    /// cached in `child`, so the scan must skip it or the same status repeats on every pass.
    pub(super) retired: bool,
}

/// Spawns a non-critical component (desktop or shell) without waiting out its startup grace. When
/// its binary is missing or cannot be spawned, the fallback is started at once. The returned flag is
/// true when the child still has to pass `settle_optional`.
pub(super) fn launch_optional(plan: &ProcessPlan) -> Result<(Running, bool), String> {
    let label = role_label(plan.role);
    if flamewm_api::paths::is_executable_file(&plan.program) {
        match spawn(plan.clone()) {
            Ok(running) => return Ok((running, true)),
            Err(error) => session_diagnostics::log(label, &error),
        }
    } else {
        session_diagnostics::log(
            label,
            &format!("{} is missing or not executable", plan.program.display()),
        );
    }
    Ok((start_fallback(plan)?, false))
}

/// Waits for a launched component to pass the startup grace window, which the caller shares with
/// its siblings. A child that exits inside the window is replaced in place by the fallback, so the
/// WM and the other components keep running. Supervision errors and parent death still abort; the
/// caller's cleanup stops `child`.
pub(super) fn settle_optional(
    plan: &ProcessPlan,
    child: &mut Running,
    parent: Pid,
    stop_requested: &AtomicBool,
    grace_ends: Instant,
) -> Result<(), String> {
    match startup_grace_until(child, parent, stop_requested, grace_ends)? {
        None => Ok(()),
        Some(exit) => {
            session_diagnostics::log(role_label(plan.role), &exit);
            *child = start_fallback(plan)?;
            Ok(())
        }
    }
}

/// The original plan is left untouched: a fallback only fills the slot, so a later restart or
/// revival still runs the real component.
fn start_fallback(plan: &ProcessPlan) -> Result<Running, String> {
    session_diagnostics::log(
        role_label(plan.role),
        "starting the fallback instead; the session continues",
    );
    fallback_slot(plan, "is missing or failed")
}

/// Starts the fallback that holds `original`'s slot. A window-manager fallback is retired at once:
/// its notice script never exits, so the revival pass is what retries the real WM.
pub(super) fn fallback_slot(original: &ProcessPlan, cause: &str) -> Result<Running, String> {
    let mut child = spawn_replacement(fallback_plan_with_cause(original, &log_path_text(), cause))?;
    child.retired = original.role == SessionRole::WindowManager;
    Ok(child)
}

/// Starts a fallback that takes over a slot. Its restart budget is spent, so its exit is final
/// for the slot and the original plan is never respawned in its place.
pub(super) fn spawn_replacement(plan: ProcessPlan) -> Result<Running, String> {
    let mut child = spawn(plan)?;
    child.supervisor.exhaust();
    Ok(child)
}

/// Records a failed spawn of `plan` and starts its fallback in the same slot. Only a failed
/// fallback spawn returns `Err`, which is the one case where no backend can fill the slot.
fn fallback_after_spawn_error(plan: &ProcessPlan, error: &str) -> Result<Running, String> {
    let recovery = abort_recovery(
        plan.role,
        error,
        SupervisorDecision::GiveUp,
        true,
        unix_seconds_now(),
    );
    record_failure(&recovery.record);
    session_diagnostics::log(
        role_label(plan.role),
        "respawn failed; starting the fallback instead",
    );
    fallback_slot(plan, "could not be started")
}

/// Spawns a dependent or restart without letting a spawn failure end the session.
fn spawn_or_fallback(plan: &ProcessPlan) -> Result<Running, String> {
    match spawn(plan.clone()) {
        Ok(child) => Ok(child),
        Err(error) => fallback_after_spawn_error(plan, &error),
    }
}

/// True when a desktop that just came up has no shell beside it. The shell is slot 2, so it is
/// missing exactly when the desktop is the last slot. Only the desktop slot restores a shell.
pub(super) fn shell_restore_due(index: usize, children_len: usize) -> bool {
    index == 1 && children_len == 2
}

/// Runs after a desktop or shell slot was replaced, whether by a supervised restart or by a
/// revival. A replacement that exits inside its grace window stays pending for the next scan. A
/// surviving desktop brings back a missing shell, so the shell never stays out of a session whose
/// desktop is running.
fn settle_replaced_slot(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    index: usize,
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<(), String> {
    if let Some(exit) = startup_grace(&mut children[index], parent, stop_requested)? {
        session_diagnostics::log(role_label(role_plans[index].role), &exit);
    } else if shell_restore_due(index, children.len()) {
        check_stop(stop_requested)?;
        children.push(spawn_or_fallback(&role_plans[2])?);
        let child = children.last_mut().ok_or_else(|| {
            "supervisor invariant violated: spawned shell is missing after desktop restart"
                .to_owned()
        })?;
        if let Some(exit) = startup_grace(child, parent, stop_requested)? {
            session_diagnostics::log(role_label(SessionRole::Shell), &exit);
        }
    }
    Ok(())
}

/// Drops a child that has left its slot. A child still alive after `stop_role` gives up is
/// remembered by pid, so it is reaped once it exits instead of lingering as a zombie.
fn retire_child(mut child: Running) {
    if let Ok(None) = child.child.try_wait()
        && let Some(pid) = Pid::from_raw(child.child.id() as i32)
        && let Ok(mut abandoned) = ABANDONED.lock()
    {
        abandoned.push(pid);
    }
}

/// Reaps abandoned children that have exited since the last pass. Runs on every supervisor pass,
/// and a child's exit wakes the supervisor through SIGCHLD.
fn reap_abandoned() {
    if let Ok(mut abandoned) = ABANDONED.lock() {
        abandoned.retain(|&pid| matches!(waitpid(Some(pid), WaitOptions::NOHANG), Ok(None)));
    }
}

/// Quiet period before a retired desktop or shell slot is tried again. Long on purpose: a fallback
/// that also died points at a broken state, and a retry must never turn into a crash loop.
pub(super) const REVIVE_QUIET: Duration = Duration::from_secs(300);

/// Gap between window-manager retries, and the quiet period before a retired WM slot is tried
/// again. Short because a missing WM leaves the user on a bare background until the retry lands.
/// The attempt cap still applies: a WM that keeps failing ends the session instead of looping.
pub(super) const WM_RETRY_DELAY_MS: u64 = 5_000;
pub(super) const WM_REVIVE_QUIET: Duration = Duration::from_millis(WM_RETRY_DELAY_MS);

/// The quiet period for a slot. Index 0 is the window manager.
pub(super) fn revive_quiet(index: usize) -> Duration {
    if index == 0 {
        WM_REVIVE_QUIET
    } else {
        REVIVE_QUIET
    }
}

/// Revival attempts per episode. A revived child that outlives [`REVIVE_QUIET`] starts a new one.
pub(super) const REVIVE_ATTEMPTS: u8 = 3;

/// Restarts one window-manager episode may spend: an immediate first restart, then
/// `REVIVE_ATTEMPTS` retries each `WM_RETRY_DELAY_MS` apart. Once spent, the session ends.
pub(super) const WM_RESTARTS_PER_EPISODE: u8 = 1 + REVIVE_ATTEMPTS;

/// A window manager that stays up this long ends its episode, so a crash hours after the last one
/// restarts immediately instead of counting against old failures.
pub(super) const WM_EPISODE_RESET: Duration = Duration::from_secs(600);

/// Revival bookkeeping for one slot. `supervise` keeps one per slot; a manual reload resets it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Revival {
    attempts: u8,
    /// When the next attempt may run. Armed on the first pass that sees the slot retired.
    due: Option<Instant>,
    /// When the last revived child was started. Its survival past the quiet period ends the episode.
    revived_at: Option<Instant>,
    exhausted_logged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RevivalStep {
    Idle,
    /// The slot was retired, or an attempt failed; the next attempt will be number `attempt`.
    Scheduled {
        attempt: u8,
    },
    /// Spawn the original plan into the slot now; this is attempt number `attempt`.
    Attempt {
        attempt: u8,
    },
    /// The budget is spent. Reported once; the slot stays down until a manual reload.
    Exhausted,
}

/// Decides what one slot needs on this pass, without spawning or logging. At most
/// `REVIVE_ATTEMPTS` `Attempt` steps happen per episode, each at least `quiet` after the
/// previous one, and `Scheduled` and `Exhausted` are reported once per transition.
pub(super) fn revival_step(
    state: &mut Revival,
    retired: bool,
    now: Instant,
    quiet: Duration,
) -> RevivalStep {
    if !retired {
        // A slot that is live and has outlived the quiet period since its revival is healthy again.
        if state
            .revived_at
            .is_none_or(|started| now.saturating_duration_since(started) >= quiet)
        {
            *state = Revival::default();
        }
        return RevivalStep::Idle;
    }
    // The first retired pass after a revival: a child that lived the quiet period starts a new
    // episode. A child that died inside it keeps counting. The start time is consumed by the first
    // retired pass that sees it, so a later pass cannot mistake the stale start for a healthy child.
    if let Some(started) = state.revived_at.take() {
        if now.saturating_duration_since(started) >= quiet {
            *state = Revival::default();
        }
    }
    if state.attempts >= REVIVE_ATTEMPTS {
        return if std::mem::replace(&mut state.exhausted_logged, true) {
            RevivalStep::Idle
        } else {
            RevivalStep::Exhausted
        };
    }
    match state.due {
        None => {
            state.due = Some(now + quiet);
            RevivalStep::Scheduled {
                attempt: state.attempts + 1,
            }
        }
        Some(due) if now < due => RevivalStep::Idle,
        Some(_) => {
            state.due = None;
            state.attempts += 1;
            state.revived_at = None;
            RevivalStep::Attempt {
                attempt: state.attempts,
            }
        }
    }
}

/// What the supervisor does about a window-manager exit or a failed restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WmRestart {
    /// The first restart of an episode: no delay.
    Now,
    /// A later restart, after this many milliseconds.
    After(u64),
    /// The episode is spent: the session ends.
    GiveUp,
}

/// Restart bookkeeping for the window manager. `up_since` is set only while a WM is known to be
/// ready, so a long uptime resets the count only for a crash of a WM that was healthy. Failed
/// restarts never clear the count, so they stay bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WmEpisode {
    restarts: u8,
    up_since: Option<Instant>,
}

impl WmEpisode {
    pub(super) const fn new(ready_at: Instant) -> Self {
        Self {
            restarts: 0,
            up_since: Some(ready_at),
        }
    }

    /// Records that a restarted window manager passed readiness.
    pub(super) fn ready(&mut self, now: Instant) {
        self.up_since = Some(now);
    }

    /// Decides the next restart for a window manager that just went down or failed to start.
    pub(super) fn next_restart(&mut self, now: Instant) -> WmRestart {
        if self
            .up_since
            .is_some_and(|up| now.saturating_duration_since(up) >= WM_EPISODE_RESET)
        {
            self.restarts = 0;
        }
        // The WM is down until `ready` is called again.
        self.up_since = None;
        if self.restarts >= WM_RESTARTS_PER_EPISODE {
            return WmRestart::GiveUp;
        }
        let decision = if self.restarts == 0 {
            WmRestart::Now
        } else {
            WmRestart::After(WM_RETRY_DELAY_MS)
        };
        self.restarts += 1;
        decision
    }
}

/// Runs [`revival_step`] for every retired slot and performs the spawn it asks for. A failed attempt
/// is logged and counted, so the slot waits another quiet period before it is tried. Returns
/// `Ok(true)` once the window manager cannot be recovered: the caller ends the session, so the
/// display manager starts a new one instead of the user keeping a bare background.
fn revive_retired_slots(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    revivals: &mut [Revival; 3],
    now: Instant,
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<bool, String> {
    for index in 0..3 {
        let Some(retired) = children.get(index).map(|slot| slot.retired) else {
            continue;
        };
        let label = role_label(role_plans[index].role);
        let quiet = revive_quiet(index);
        match revival_step(&mut revivals[index], retired, now, quiet) {
            RevivalStep::Idle => {}
            RevivalStep::Scheduled { attempt } => session_diagnostics::log(
                label,
                &format!(
                    "slot is down; retry {attempt} of {REVIVE_ATTEMPTS} in {} s",
                    quiet.as_secs()
                ),
            ),
            RevivalStep::Exhausted if index == 0 => {
                session_diagnostics::log(
                    label,
                    &format!(
                        "{REVIVE_ATTEMPTS} retries failed; ending the session so the display manager can start a new one"
                    ),
                );
                let recovery = abort_recovery(
                    SessionRole::WindowManager,
                    "window manager could not be restarted; ending the session",
                    SupervisorDecision::GiveUp,
                    false,
                    unix_seconds_now(),
                );
                record_failure(&recovery.record);
                return Ok(true);
            }
            RevivalStep::Exhausted => session_diagnostics::log(
                label,
                &format!(
                    "{REVIVE_ATTEMPTS} retries failed; the slot stays down until a manual reload"
                ),
            ),
            RevivalStep::Attempt { attempt } => {
                session_diagnostics::log(
                    label,
                    &format!(
                        "retrying {} (attempt {attempt} of {REVIVE_ATTEMPTS})",
                        role_plans[index].program.display()
                    ),
                );
                // A revived slot is a new owner, like a supervised restart.
                flamewm_session_core::invalidate_session_probes();
                let revived = if index == 0 {
                    revive_wm(children, role_plans, parent, stop_requested)?
                } else {
                    revive_slot(children, role_plans, index, parent, stop_requested)?
                };
                if revived {
                    revivals[index].revived_at = Some(now);
                }
            }
        }
    }
    Ok(false)
}

/// Starts the original desktop or shell in a retired slot. A started child settles like any
/// replacement, so a revived desktop brings its shell back. `Ok(false)` means the spawn failed.
fn revive_slot(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    index: usize,
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<bool, String> {
    let label = role_label(role_plans[index].role);
    match spawn(role_plans[index].clone()) {
        Ok(child) => {
            retire_child(std::mem::replace(&mut children[index], child));
            session_diagnostics::log(label, "restarted; the session continues with it");
            settle_replaced_slot(children, role_plans, index, parent, stop_requested)?;
            Ok(true)
        }
        Err(error) => {
            session_diagnostics::log(label, &format!("retry failed: {error}"));
            Ok(false)
        }
    }
}

/// Puts the real window manager back into the retired WM slot. It must pass readiness before the
/// dependents restart beside it, as on any WM restart. A failure puts a fresh placeholder back in
/// the slot and leaves the dependents alone until the next attempt. `Ok(true)` means the WM is up.
fn revive_wm(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<bool, String> {
    let label = role_label(SessionRole::WindowManager);
    // The placeholder is still alive: stop it so the slot is free for the real WM.
    if let Err(error) = stop_role(&mut children[0]) {
        session_diagnostics::log(label, &format!("placeholder did not stop cleanly: {error}"));
    }
    let wm = match spawn(role_plans[0].clone()) {
        Ok(wm) => wm,
        Err(error) => {
            session_diagnostics::log(label, &format!("retry failed: {error}"));
            let placeholder = fallback_slot(&role_plans[0], "could not be started again")?;
            retire_child(std::mem::replace(&mut children[0], placeholder));
            return Ok(false);
        }
    };
    retire_child(std::mem::replace(&mut children[0], wm));
    if let Err(error) = wait_ready(&mut children[0], parent, stop_requested) {
        // A stop or a vanished parent is teardown, not a failed retry: the caller's cleanup stops
        // the child in slot 0.
        check_parent(parent, stop_requested)?;
        session_diagnostics::log(label, &format!("retry failed: {error}"));
        let _ = stop_role(&mut children[0]);
        check_stop(stop_requested)?;
        let placeholder = fallback_slot(&role_plans[0], "could not be made ready")?;
        retire_child(std::mem::replace(&mut children[0], placeholder));
        return Ok(false);
    }
    // The dependents still run beside the placeholder, so they are stopped before they follow the
    // new window manager.
    if let Err(error) = stop_dependents(children) {
        session_diagnostics::log(
            label,
            &format!("stop of dependents failed; continuing: {error}"),
        );
    }
    respawn_dependents(children, role_plans, parent, stop_requested)?;
    Ok(true)
}

/// Restarts the window manager in slot 0 after it went down, following its episode: the first
/// restart is immediate and each later one waits `WM_RETRY_DELAY_MS`. Each attempt stops the
/// dependents first, and they start again only once the new WM is ready, so they follow it.
/// `Ok(true)` means the WM is back; `Ok(false)` means the episode is spent and the caller ends the
/// session, so the display manager can start a new one instead of leaving a bare background.
fn recover_wm(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    episode: &mut WmEpisode,
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<bool, String> {
    let label = role_label(SessionRole::WindowManager);
    loop {
        let decision = episode.next_restart(Instant::now());
        // The dependents stop as soon as the WM is known to be down, not after the retry delay.
        // Failed stops are logged, not fatal: an abandoned dependent is reaped later, and the
        // respawn below starts fresh ones.
        if let Err(error) = stop_dependents(children) {
            session_diagnostics::log(
                label,
                &format!("stop of dependents failed; continuing: {error}"),
            );
        }
        match decision {
            WmRestart::GiveUp => {
                session_diagnostics::log(
                    label,
                    &format!(
                        "{WM_RESTARTS_PER_EPISODE} restarts failed; ending the session so the display manager can start a new one"
                    ),
                );
                let recovery = abort_recovery(
                    SessionRole::WindowManager,
                    "window manager could not be restarted; ending the session",
                    SupervisorDecision::GiveUp,
                    false,
                    unix_seconds_now(),
                );
                record_failure(&recovery.record);
                return Ok(false);
            }
            WmRestart::Now => {}
            WmRestart::After(delay_ms) => {
                session_diagnostics::log(label, &format!("restarting in {} s", delay_ms / 1_000));
                wait_backoff(delay_ms, parent, stop_requested)?;
            }
        }
        check_stop(stop_requested)?;
        // New-owner transition: the restarted WM must not reuse probe decisions cached for the
        // crashed one.
        flamewm_session_core::invalidate_session_probes();
        let wm = match spawn(role_plans[0].clone()) {
            Ok(wm) => wm,
            Err(error) => {
                session_diagnostics::log(label, &format!("restart failed: {error}"));
                continue;
            }
        };
        retire_child(std::mem::replace(&mut children[0], wm));
        if let Err(error) = wait_ready(&mut children[0], parent, stop_requested) {
            // Teardown during a restart is not a failed attempt: a stop request or a vanished
            // parent comes back from `check_parent`, so it is asked again instead of comparing text.
            check_parent(parent, stop_requested)?;
            session_diagnostics::log(label, &format!("restart failed: {error}"));
            let _ = stop_role(&mut children[0]);
            check_stop(stop_requested)?;
            continue;
        }
        episode.ready(Instant::now());
        respawn_dependents(children, role_plans, parent, stop_requested)?;
        return Ok(true);
    }
}

/// Starts desktop and shell beside the window manager in slot 0, strictly after it was launched.
/// An exit inside a dependent's startup grace stays in `children` for the next scan.
fn respawn_dependents(
    children: &mut Vec<Running>,
    role_plans: &[ProcessPlan],
    parent: Pid,
    stop_requested: &AtomicBool,
) -> Result<(), String> {
    for plan in role_plans.iter().skip(1) {
        check_stop(stop_requested)?;
        children.push(spawn_or_fallback(plan)?);
        let child = children.last_mut().ok_or_else(|| {
            "supervisor invariant violated: spawned dependent is missing after WM restart"
                .to_owned()
        })?;
        if let Some(exit) = startup_grace(child, parent, stop_requested)? {
            session_diagnostics::log(role_label(plan.role), &exit);
        }
    }
    Ok(())
}

pub(super) fn role_label(role: SessionRole) -> &'static str {
    match role {
        SessionRole::WindowManager => "window manager",
        SessionRole::Desktop => "desktop",
        SessionRole::Shell => "shell",
    }
}

pub(super) fn spawn(plan: ProcessPlan) -> Result<Running, String> {
    spawn_with_readiness(plan, None)
}

fn spawn_with_readiness(
    plan: ProcessPlan,
    readiness: Option<&flamewm_session_core::component_reload::Readiness>,
) -> Result<Running, String> {
    // The compositor keeps its login session scope: logind finds its session by cgroup before it
    // takes the DRM device. Desktop and shell join `session.slice` (see `session_scope`).
    let mut command = if plan.role == SessionRole::WindowManager {
        Command::new(&plan.program)
    } else {
        flamewm_session_core::session_scope::component_command(plan.program.as_os_str())
    };
    let (stdout, stderr) = session_diagnostics::child_stdio();
    command
        .args(&plan.arguments)
        .env(
            "FLAMEWM_SESSION_SUPERVISOR_PID",
            std::process::id().to_string(),
        )
        .env_remove("FLAMEWM_SESSION_LOGOUT_OWNER")
        .stdout(stdout)
        .stderr(stderr);
    apply_session_environment(&mut command, &plan.environment);
    // HOME was unset: the session resolved it from passwd, so children get it too instead of
    // each guessing a different home.
    if env::var_os("HOME").is_none_or(|home| home.is_empty())
        && !plan.environment.contains_key("HOME")
        && let Ok(resolved) = super::resolve_home(
            None,
            std::path::Path::new(super::PASSWD_PATH),
            std::path::Path::new(super::PROC_STATUS_PATH),
        )
    {
        command.env("HOME", resolved.path);
    }
    if plan.role == SessionRole::WindowManager {
        command.env("FLAMEWM_SESSION_LOGOUT_OWNER", "1");
    } else {
        // Only the WM records a deliberate logout; a shell or desktop must never consume or
        // overwrite the session's marker.
        command.env_remove("FLAMEWM_SESSION_LOGOUT_MARKER");
    }
    for (key, value) in allocator_tuning_defaults(|key| {
        env::var_os(key).is_some() || plan.environment.contains_key(key)
    }) {
        command.env(key, value);
    }
    // Never forward a readiness endpoint from a parent component.
    command.env_remove("FLAMEWM_COMPONENT_READY_SOCKET");
    if let Some(readiness) = readiness {
        readiness.configure(&mut command);
    }
    let child = command.spawn().map_err(|error| {
        format!(
            "spawn {:?} at {}: {error}",
            plan.role,
            plan.program.display()
        )
    })?;
    Ok(Running {
        plan,
        child,
        supervisor: ProcessSupervisorPolicy::default(),
        retired: false,
    })
}

// A stopped or retired desktop or shell is not a reason to refuse: the reload relaunches it.
fn check_components(children: &[Running], plans: &[ProcessPlan]) -> Result<(), String> {
    if children.len() != 3
        || plans.len() != 3
        || children[1].plan.role != SessionRole::Desktop
        || children[2].plan.role != SessionRole::Shell
        || plans[1].role != SessionRole::Desktop
        || plans[2].role != SessionRole::Shell
    {
        return Err("the session does not own both desktop and shell".into());
    }
    for plan in &plans[1..] {
        if !flamewm_api::paths::is_executable_file(&plan.program) {
            return Err(format!("{} is not executable", plan.program.display()));
        }
    }
    Ok(())
}

/// A failed stop must leave the slot eligible for normal supervision too.
pub(super) fn stop_for_reload(
    child: &mut Running,
    stop: impl FnOnce(&mut Running) -> Result<(), String>,
) -> Result<(), String> {
    let result = stop(child);
    child.supervisor = ProcessSupervisorPolicy::default();
    result
}

fn reload_components(children: &mut [Running], plans: &[ProcessPlan]) -> Result<(), String> {
    check_components(children, plans)?;
    // Allocate all acknowledgements before stopping anything.
    let ready = [
        flamewm_session_core::component_reload::Readiness::new()?,
        flamewm_session_core::component_reload::Readiness::new()?,
    ];
    let mut errors = Vec::new();
    for index in [2, 1] {
        if let Err(error) = stop_for_reload(&mut children[index], stop_role) {
            errors.push(error);
        }
    }
    // Successful stops are recovered by the normal supervisor if another
    // stop failed. Never spawn replacements while an old child may be alive.
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    // New-owner transition: the replacements reprobe, as the supervisor's own restarts do.
    flamewm_session_core::invalidate_session_probes();
    for index in [1, 2] {
        match spawn_with_readiness(plans[index].clone(), Some(&ready[index - 1])) {
            Ok(child) => {
                children[index] = child;
                if let Err(error) =
                    ready[index - 1].wait(&children[index].child, Duration::from_secs(20))
                {
                    errors.push(format!("{}: {error}", role_label(plans[index].role)));
                }
            }
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub(super) fn clean_wm_exit(index: usize, status: ExitStatus) -> bool {
    index == 0 && status.success()
}

/// Polls every child without early exit and returns exits in descending index order, so a
/// single pass sees all simultaneous exits before the supervisor decides to block.
pub(super) fn scan_exits<T>(
    count: usize,
    mut poll: impl FnMut(usize) -> Result<Option<T>, String>,
) -> Result<Vec<(usize, T)>, String> {
    let mut exits = Vec::new();
    for index in (0..count).rev() {
        if let Some(status) = poll(index)? {
            exits.push((index, status));
        }
    }
    Ok(exits)
}

/// The exit a supervision pass acts on. A clean WM exit is a deliberate logout and wins over any
/// dependent exit in the same pass, so that dependent is not restarted into a closing session.
/// Other exits keep scan order; their statuses stay cached in `Child` for the next pass.
pub(super) fn next_handled_exit(exits: &[(usize, ExitStatus)]) -> Option<(usize, ExitStatus)> {
    exits
        .iter()
        .copied()
        .find(|&(index, status)| clean_wm_exit(index, status))
        .or_else(|| exits.first().copied())
}

pub(super) fn supervise(
    children: &mut Vec<Running>,
    parent: rustix::process::Pid,
    role_plans: &[ProcessPlan],
    stop_requested: &AtomicBool,
    reload_requests: Option<
        &std::sync::mpsc::Receiver<flamewm_session_core::component_reload::Request>,
    >,
) -> Result<(), String> {
    let mut revivals = [Revival::default(); 3];
    let mut wm_episode = WmEpisode::new(Instant::now());
    loop {
        check_parent(parent, stop_requested)?;
        reap_abandoned();
        session_diagnostics::cap_session_log();
        if let Some(requests) = reload_requests {
            while let Ok(request) = requests.try_recv() {
                use flamewm_session_core::component_reload::Operation;
                let result = match request.operation {
                    Operation::Check => check_components(children, role_plans),
                    Operation::Reload => {
                        // A manual reload is a fresh start: every slot gets its full retry budget.
                        revivals = [Revival::default(); 3];
                        reload_components(children, role_plans)
                    }
                };
                let _ = request.reply.send(result);
            }
        }
        if revive_retired_slots(
            children,
            role_plans,
            &mut revivals,
            Instant::now(),
            parent,
            stop_requested,
        )? {
            return Ok(());
        }
        let exits = scan_exits(children.len(), |index| {
            if children[index].retired {
                return Ok(None);
            }
            children[index]
                .child
                .try_wait()
                .map_err(|error| child_error(&children[index], "supervise", error))
        })?;
        if let Some((index, status)) = next_handled_exit(&exits) {
            let exit = status_to_exit(status);
            session_diagnostics::log(
                role_label(children[index].plan.role),
                &format!(
                    "{} {}",
                    children[index].plan.program.display(),
                    describe_exit(exit)
                ),
            );
            if clean_wm_exit(index, status) {
                children[0].supervisor.request_stop();
                return Ok(());
            }
            if index == 0 {
                // The window manager follows its own episode: an immediate first restart, then
                // retries WM_RETRY_DELAY_MS apart. A spent episode ends the session.
                if recover_wm(
                    children,
                    role_plans,
                    &mut wm_episode,
                    parent,
                    stop_requested,
                )? {
                    continue;
                }
                return Ok(());
            }
            if children[index].supervisor.gave_up() {
                // A replacement never restarts the plan it replaced. Its exit drops only its own
                // slot: the WM and the other roles keep running, and the revival pass retries the
                // original plan later.
                session_diagnostics::log(
                    role_label(children[index].plan.role),
                    "fallback exited; its slot is dropped and the session continues without it",
                );
                children[index].retired = true;
                continue;
            }
            match children[index].supervisor.child_exited(exit) {
                SupervisorDecision::GiveUp => {
                    let role = children[index].plan.role;
                    let recovery = abort_recovery(
                        role,
                        "restart budget exhausted; starting the fallback instead",
                        SupervisorDecision::GiveUp,
                        true,
                        unix_seconds_now(),
                    );
                    record_failure(&recovery.record);
                    // New-owner transition: a replacement role must not reuse probe
                    // decisions cached for the crashed owner.
                    flamewm_session_core::invalidate_session_probes();
                    session_diagnostics::log(
                        role_label(role),
                        "restart budget exhausted; starting the fallback instead",
                    );
                    children[index] = fallback_slot(
                        &role_plans[index],
                        "kept crashing and exhausted the restart budget",
                    )?;
                    if index > 0 {
                        settle_replaced_slot(children, role_plans, index, parent, stop_requested)?;
                    }
                }
                SupervisorDecision::RestartAfter(delay) => {
                    // Resume/new-owner transition: dependents respawned below must
                    // reprobe instead of reusing pre-restart probe decisions.
                    flamewm_session_core::invalidate_session_probes();
                    if index == 1 && children.len() > 2 {
                        // A shell that cannot be stopped must not end the session. Its slot is
                        // dropped (its child is abandoned, as in `stop_role`), and the respawn
                        // below restarts the shell beside the new desktop.
                        if let Err(error) = stop_role(&mut children[2]) {
                            session_diagnostics::log(
                                role_label(SessionRole::Shell),
                                &format!(
                                    "stop before desktop restart failed; slot dropped: {error}"
                                ),
                            );
                        }
                        while children.len() > 2 {
                            if let Some(shell) = children.pop() {
                                retire_child(shell);
                            }
                        }
                    }
                    wait_backoff(delay, parent, stop_requested)?;
                    let supervisor = children[index].supervisor.clone();
                    check_stop(stop_requested)?;
                    children[index] = match spawn(role_plans[index].clone()) {
                        Ok(mut child) => {
                            child.supervisor = supervisor;
                            child
                        }
                        Err(error) => fallback_after_spawn_error(&role_plans[index], &error)?,
                    };
                    // A desktop that exits inside its grace window stays pending for the next
                    // scan. No shell is started beside it until it survives.
                    settle_replaced_slot(children, role_plans, index, parent, stop_requested)?;
                }
                SupervisorDecision::StopCleanly => return Ok(()),
                SupervisorDecision::SpawnNow => {
                    return Err(format!(
                        "supervisor invariant violated: {:?} at {} requested immediate spawn after exit",
                        children[index].plan.role,
                        children[index].plan.program.display()
                    ));
                }
            }
        } else {
            // No exit pending: block until SIGCHLD/stop or the safety timeout. A handled exit
            // skips this block and re-scans, so no second simultaneous exit is left as a zombie.
            wait_for_wakeup(Some(SUPERVISOR_SAFETY_TIMEOUT))?;
        }
    }
}

pub(super) fn wait_backoff(
    delay_ms: u64,
    parent: rustix::process::Pid,
    stop_requested: &AtomicBool,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    while Instant::now() < deadline {
        check_parent(parent, stop_requested)?;
        wait_for_wakeup(Some(deadline.saturating_duration_since(Instant::now())))?;
    }
    check_parent(parent, stop_requested)
}

pub(super) fn stop_dependents(children: &mut Vec<Running>) -> Result<(), String> {
    let mut failures = Vec::new();
    while children.len() > 1 {
        if let Some(mut child) = children.pop() {
            if let Err(error) = stop_role(&mut child) {
                failures.push(error);
            }
            retire_child(child);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(super) fn stop_all(children: &mut Vec<Running>) -> Result<(), String> {
    // Logout/teardown transition: retire cached probe decisions before any
    // child is stopped, so nothing in teardown can reuse them for a successor.
    flamewm_session_core::invalidate_session_probes();
    let mut failures = Vec::new();
    while let Some(mut child) = children.pop() {
        child.supervisor.request_stop();
        if let Err(error) = stop_role(&mut child) {
            failures.push(error);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(super) fn stop_role(child: &mut Running) -> Result<(), String> {
    child.supervisor.request_stop();
    let mut failures = Vec::new();
    let mut exited = match child.child.try_wait() {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(error) => {
            failures.push(child_error(child, "check before graceful stop", error));
            true
        }
    };
    if !exited
        && let Some(pid) = Pid::from_raw(child.child.id() as i32)
        && let Err(error) = kill_process(pid, Signal::TERM)
        && error != rustix::io::Errno::SRCH
    {
        failures.push(format!("terminate {:?}: {error}", child.plan.role));
    }
    let deadline = Instant::now() + Duration::from_millis(child.supervisor.graceful_stop_ms());
    loop {
        if exited {
            break;
        }
        match child.child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                if let Err(error) =
                    wait_for_wakeup(Some(deadline.saturating_duration_since(Instant::now())))
                {
                    failures.push(error);
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                failures.push(child_error(child, "check during graceful stop", error));
                break;
            }
        }
    }
    if !exited
        && let Err(error) = child.child.kill()
        && error.kind() != std::io::ErrorKind::NotFound
    {
        failures.push(format!("force-kill {:?}: {error}", child.plan.role));
    }
    // Bounded reap. A child stuck in uninterruptible sleep (a wedged GPU or filesystem call) would
    // otherwise hold logout forever. It is logged and abandoned instead.
    match wait_bounded(&mut child.child, KILL_REAP_LIMIT) {
        Ok(Some(_)) => {}
        Ok(None) => failures.push(format!(
            "reap {:?} pid {}: still alive {}ms after SIGKILL; abandoned",
            child.plan.role,
            child.child.id(),
            KILL_REAP_LIMIT.as_millis()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => failures.push(format!("reap {:?}: {error}", child.plan.role)),
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(super) fn status_to_exit(status: ExitStatus) -> ChildExit {
    if status.success() {
        ChildExit::Success
    } else if let Some(code) = status.code() {
        ChildExit::ExitCode(code)
    } else if let Some(signal) = status.signal() {
        ChildExit::Signal(signal)
    } else {
        ChildExit::ExitCode(-1)
    }
}

pub(super) fn child_error(child: &Running, action: &str, error: std::io::Error) -> String {
    format!(
        "{action} {:?} at {}: {error}",
        child.plan.role,
        child.plan.program.display()
    )
}

/// Terminates the supervisor's direct children when the supervisor panics. The release profile is
/// `panic = "abort"`, so `stop_all` never runs after a panic, and the window manager, desktop and
/// shell would outlive the supervisor that owns them. The panic hook still runs first. Chained after
/// the logging hooks, so the failure is recorded before the children are signalled.
pub(super) fn install_child_teardown_on_panic() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        signal_direct_children(Signal::TERM);
        previous(info);
    }));
}

/// Sends `signal` to every direct child of this process. `/proc/self/task/<tid>/children` lists the
/// children of each thread, so the walk needs no bookkeeping of spawned pids. It runs inside the
/// panic hook and never panics: an unreadable entry is skipped.
fn signal_direct_children(signal: Signal) {
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    for task in tasks.flatten() {
        let Ok(text) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        for pid in text
            .split_whitespace()
            .filter_map(|field| field.parse::<i32>().ok())
            .filter_map(Pid::from_raw)
        {
            let _ = kill_process(pid, signal);
        }
    }
}

#[cfg(test)]
mod revival_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The desktop and shell quiet period, the default the original tests were written against.
    fn step(state: &mut Revival, retired: bool, now: Instant) -> RevivalStep {
        revival_step(state, retired, now, REVIVE_QUIET)
    }

    #[test]
    fn wm_restart_is_immediate_then_retries_are_five_seconds_apart_then_give_up() {
        assert_eq!(WM_REVIVE_QUIET, Duration::from_secs(5));
        let start = Instant::now();
        let mut episode = WmEpisode::new(start);
        assert_eq!(episode.next_restart(start), WmRestart::Now);
        // Every restart fails, so the WM never becomes ready again.
        for _ in 1..WM_RESTARTS_PER_EPISODE {
            assert_eq!(episode.next_restart(start), WmRestart::After(5_000));
        }
        assert_eq!(episode.next_restart(start), WmRestart::GiveUp);
        assert_eq!(WM_RESTARTS_PER_EPISODE, 4);
    }

    #[test]
    fn wm_crash_loop_ends_after_one_episode_however_fast_it_crashes() {
        let start = Instant::now();
        let mut episode = WmEpisode::new(start);
        let mut now = start;
        let mut restarts = 0;
        // Every restarted WM becomes ready, then crashes two seconds later.
        loop {
            match episode.next_restart(now) {
                WmRestart::GiveUp => break,
                WmRestart::Now | WmRestart::After(_) => restarts += 1,
            }
            now += Duration::from_secs(2);
            episode.ready(now);
            now += Duration::from_secs(2);
        }
        assert_eq!(restarts, WM_RESTARTS_PER_EPISODE);
    }

    #[test]
    fn wm_that_stayed_up_for_the_reset_period_restarts_immediately_again() {
        let start = Instant::now();
        let mut episode = WmEpisode::new(start);
        assert_eq!(episode.next_restart(start), WmRestart::Now);
        let ready = start + Duration::from_secs(1);
        episode.ready(ready);
        // A crash after a short run is part of the same episode, so it waits for the retry delay.
        assert_eq!(
            episode.next_restart(ready + Duration::from_secs(60)),
            WmRestart::After(WM_RETRY_DELAY_MS)
        );
        let ready_again = ready + Duration::from_secs(120);
        episode.ready(ready_again);
        // An unrelated crash hours later begins a new episode with an immediate restart.
        let hours_later = ready_again + Duration::from_secs(3 * 3_600);
        assert_eq!(episode.next_restart(hours_later), WmRestart::Now);
        assert_eq!(
            episode.next_restart(hours_later),
            WmRestart::After(WM_RETRY_DELAY_MS)
        );
    }

    #[test]
    fn wm_failed_restarts_never_reset_the_episode_however_long_they_take() {
        let start = Instant::now();
        let mut episode = WmEpisode::new(start);
        assert_eq!(episode.next_restart(start), WmRestart::Now);
        // The first restart attempt fails only after the reset period has passed: the failure
        // is not a healthy uptime, so the next retry still counts against the episode.
        let late = start + WM_EPISODE_RESET;
        assert_eq!(
            episode.next_restart(late),
            WmRestart::After(WM_RETRY_DELAY_MS)
        );
        assert_eq!(
            episode.next_restart(late + Duration::from_secs(5)),
            WmRestart::After(WM_RETRY_DELAY_MS)
        );
    }

    #[test]
    fn window_manager_slot_uses_its_own_shorter_quiet_period() {
        assert_eq!(revive_quiet(0), WM_REVIVE_QUIET);
        assert_eq!(revive_quiet(1), REVIVE_QUIET);
        assert_eq!(revive_quiet(2), REVIVE_QUIET);
        assert!(WM_REVIVE_QUIET < REVIVE_QUIET);
    }

    #[test]
    fn window_manager_slot_retries_then_reports_exhaustion_once() {
        let start = Instant::now();
        let mut state = Revival::default();
        let quiet = revive_quiet(0);
        let (mut attempts, mut exhausted) = (0, 0);
        // One pass per second for two hours, every retry failing: three attempts, one report.
        for second in 0..=7_200 {
            match revival_step(&mut state, true, start + Duration::from_secs(second), quiet) {
                RevivalStep::Attempt { .. } => attempts += 1,
                RevivalStep::Exhausted => exhausted += 1,
                RevivalStep::Idle | RevivalStep::Scheduled { .. } => {}
            }
        }
        assert_eq!((attempts, exhausted), (3, 1));
    }

    #[test]
    fn retired_slot_waits_one_quiet_period_before_its_first_attempt() {
        let start = Instant::now();
        let mut state = Revival::default();
        assert_eq!(
            step(&mut state, true, start),
            RevivalStep::Scheduled { attempt: 1 }
        );
        let almost = (start + REVIVE_QUIET)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(step(&mut state, true, almost), RevivalStep::Idle);
        assert_eq!(
            step(&mut state, true, start + REVIVE_QUIET),
            RevivalStep::Attempt { attempt: 1 }
        );
    }

    #[test]
    fn failed_attempts_are_bounded_and_reported_once_over_two_hours() {
        let start = Instant::now();
        let mut state = Revival::default();
        let (mut attempts, mut scheduled, mut exhausted) = (0, 0, 0);
        // One pass per second for two hours, with every spawn failing so the slot stays retired.
        for second in 0..=7_200 {
            match step(&mut state, true, start + Duration::from_secs(second)) {
                RevivalStep::Attempt { .. } => attempts += 1,
                RevivalStep::Scheduled { .. } => scheduled += 1,
                RevivalStep::Exhausted => exhausted += 1,
                RevivalStep::Idle => {}
            }
        }
        assert_eq!((attempts, scheduled, exhausted), (3, 3, 1));
    }

    #[test]
    fn revived_child_that_survives_the_quiet_period_gets_a_fresh_budget() {
        let start = Instant::now();
        let mut state = Revival::default();
        assert_eq!(
            step(&mut state, true, start),
            RevivalStep::Scheduled { attempt: 1 }
        );
        let revived = start + REVIVE_QUIET;
        assert_eq!(
            step(&mut state, true, revived),
            RevivalStep::Attempt { attempt: 1 }
        );
        // The spawn succeeded: the caller records the revival and the slot is live again.
        state.revived_at = Some(revived);
        assert_eq!(
            step(&mut state, false, revived + Duration::from_secs(10)),
            RevivalStep::Idle
        );
        assert_eq!(
            state.attempts, 1,
            "inside the quiet period the episode is kept"
        );
        assert_eq!(
            step(&mut state, false, revived + REVIVE_QUIET),
            RevivalStep::Idle
        );
        assert_eq!(
            state,
            Revival::default(),
            "a child that lived the quiet period resets the episode"
        );
        let later_crash = revived + REVIVE_QUIET + Duration::from_secs(60);
        assert_eq!(
            step(&mut state, true, later_crash),
            RevivalStep::Scheduled { attempt: 1 }
        );
    }

    #[test]
    fn revived_child_that_dies_quickly_keeps_counting_against_the_budget() {
        let start = Instant::now();
        let mut state = Revival::default();
        let _ = step(&mut state, true, start);
        let first = start + REVIVE_QUIET;
        assert_eq!(
            step(&mut state, true, first),
            RevivalStep::Attempt { attempt: 1 }
        );
        state.revived_at = Some(first);
        let died = first + Duration::from_secs(5);
        assert_eq!(
            step(&mut state, true, died),
            RevivalStep::Scheduled { attempt: 2 }
        );
        // The second attempt keeps its number: the quick death did not earn a fresh budget.
        assert_eq!(
            step(&mut state, true, died + REVIVE_QUIET),
            RevivalStep::Attempt { attempt: 2 }
        );
    }

    // REGRESSION: a revived child that lived the quiet period and then gave up, with no live pass in
    // between, must still start a new episode instead of spending the old budget.
    #[test]
    fn revived_child_that_outlives_the_quiet_period_then_retires_gets_a_fresh_budget() {
        let start = Instant::now();
        let mut state = Revival::default();
        let _ = step(&mut state, true, start);
        let revived = start + REVIVE_QUIET;
        assert_eq!(
            step(&mut state, true, revived),
            RevivalStep::Attempt { attempt: 1 }
        );
        state.revived_at = Some(revived);
        let gave_up = revived + REVIVE_QUIET + Duration::from_secs(1);
        assert_eq!(
            step(&mut state, true, gave_up),
            RevivalStep::Scheduled { attempt: 1 }
        );
    }

    #[test]
    fn live_slot_that_was_never_revived_is_left_alone() {
        let start = Instant::now();
        let mut state = Revival::default();
        assert_eq!(step(&mut state, false, start), RevivalStep::Idle);
        assert_eq!(state, Revival::default());
    }

    #[test]
    fn revived_desktop_restores_the_shell_only_when_the_shell_slot_is_missing() {
        // Two slots: window manager and desktop, shell dropped. The revived desktop brings it back.
        assert!(shell_restore_due(1, 2));
        // Three slots: the shell is still there, nothing to restore.
        assert!(!shell_restore_due(1, 3));
        // The shell slot itself never restores a shell, and the window manager never does.
        assert!(!shell_restore_due(2, 2));
        assert!(!shell_restore_due(0, 2));
    }
}
