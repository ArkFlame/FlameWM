use super::*;
use flamewm_wm_x11::startup_safety::{KILL_REAP_LIMIT, wait_bounded};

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
pub(super) fn launch_optional(plan: &mut ProcessPlan) -> Result<(Running, bool), String> {
    let label = role_label(plan.role);
    if session_diagnostics::is_runnable(&plan.program) {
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
    plan: &mut ProcessPlan,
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

fn start_fallback(plan: &mut ProcessPlan) -> Result<Running, String> {
    session_diagnostics::log(
        role_label(plan.role),
        "starting the fallback instead; the session continues",
    );
    *plan = fallback_plan(plan, &log_path_text());
    spawn_replacement(plan.clone())
}

/// Starts a fallback that takes over a slot. Its restart budget is spent, so its exit is final
/// for the slot and the original plan is never respawned in its place.
pub(super) fn spawn_replacement(plan: ProcessPlan) -> Result<Running, String> {
    let mut child = spawn(plan)?;
    child.supervisor.exhaust();
    Ok(child)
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
        if !session_diagnostics::is_runnable(&plan.program) {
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
    loop {
        check_parent(parent, stop_requested)?;
        if let Some(requests) = reload_requests {
            while let Ok(request) = requests.try_recv() {
                use flamewm_session_core::component_reload::Operation;
                let result = match request.operation {
                    Operation::Check => check_components(children, role_plans),
                    Operation::Reload => reload_components(children, role_plans),
                };
                let _ = request.reply.send(result);
            }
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
            if children[index].supervisor.gave_up() {
                // A replacement never restarts the plan it replaced. The WM fallback is the last
                // resort, so its exit ends the session. A desktop or shell fallback drops only its
                // own slot: the WM and the other roles keep running.
                if index == 0 {
                    session_diagnostics::log(
                        role_label(SessionRole::WindowManager),
                        "fallback exited; ending the session",
                    );
                    children[0].supervisor.request_stop();
                    return Ok(());
                }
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
                    children[index] = spawn_replacement(fallback_plan_with_cause(
                        &role_plans[index],
                        &log_path_text(),
                        "kept crashing and exhausted the restart budget",
                    ))?;
                }
                SupervisorDecision::RestartAfter(delay) => {
                    // Resume/new-owner transition: dependents respawned below must
                    // reprobe instead of reusing pre-restart probe decisions.
                    flamewm_session_core::invalidate_session_probes();
                    if index == 0 {
                        stop_dependents(children)?;
                    } else if index == 1 && children.len() > 2 {
                        stop_role(&mut children[2])?;
                        children.truncate(2);
                    }
                    wait_backoff(delay, parent, stop_requested)?;
                    let plan = role_plans[index].clone();
                    let supervisor = children[index].supervisor.clone();
                    check_stop(stop_requested)?;
                    children[index] = match spawn(plan.clone()) {
                        Ok(mut child) => {
                            child.supervisor = supervisor;
                            child
                        }
                        Err(error) => {
                            let recovery = abort_recovery(
                                plan.role,
                                &error,
                                SupervisorDecision::GiveUp,
                                true,
                                unix_seconds_now(),
                            );
                            record_failure(&recovery.record);
                            session_diagnostics::log(
                                role_label(plan.role),
                                "respawn failed; starting the fallback instead",
                            );
                            spawn_replacement(fallback_plan(&plan, &log_path_text()))?
                        }
                    };
                    if index == 0 {
                        if let Err(error) = wait_ready(&mut children[0], parent, stop_requested) {
                            // Teardown during WM restart is not a WM failure: no record, no
                            // fallback, no dependents. A stop request and a vanished parent both
                            // come back from `check_parent`, so it is asked again here instead of
                            // comparing error text. The caller's cleanup stops every child.
                            check_parent(parent, stop_requested)?;
                            let recovery = abort_recovery(
                                SessionRole::WindowManager,
                                &error,
                                SupervisorDecision::GiveUp,
                                true,
                                unix_seconds_now(),
                            );
                            record_failure(&recovery.record);
                            let _ = stop_role(&mut children[0]);
                            check_stop(stop_requested)?;
                            children[0] =
                                spawn_replacement(fallback_plan(&role_plans[0], &log_path_text()))?;
                        }
                        // Dependents reuse the original launch plans, strictly after WM readiness.
                        for plan in role_plans.iter().skip(1) {
                            check_stop(stop_requested)?;
                            children.push(spawn(plan.clone())?);
                            let child = children.last_mut().ok_or_else(|| {
                                "supervisor invariant violated: spawned dependent is missing after WM restart".to_owned()
                            })?;
                            // An exit inside the grace window stays in `children`; the next scan
                            // supervises it like any other exit.
                            if let Some(exit) = startup_grace(child, parent, stop_requested)? {
                                session_diagnostics::log(role_label(plan.role), &exit);
                            }
                        }
                    } else if let Some(exit) =
                        startup_grace(&mut children[index], parent, stop_requested)?
                    {
                        // Left pending for the next scan, which restarts it. No shell is started
                        // beside a desktop that just exited.
                        session_diagnostics::log(role_label(plan.role), &exit);
                    } else if index == 1 && children.len() == 2 {
                        check_stop(stop_requested)?;
                        children.push(spawn(role_plans[2].clone())?);
                        let child = children.last_mut().ok_or_else(|| {
                            "supervisor invariant violated: spawned shell is missing after desktop restart".to_owned()
                        })?;
                        if let Some(exit) = startup_grace(child, parent, stop_requested)? {
                            session_diagnostics::log(role_label(SessionRole::Shell), &exit);
                        }
                    }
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
        if let Some(mut child) = children.pop()
            && let Err(error) = stop_role(&mut child)
        {
            failures.push(error);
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
