use super::gpu_select::{Failure, RenderApi};
use super::*;
use std::os::fd::RawFd;
use std::os::unix::process::CommandExt;

/// The error type is `Box<dyn Error>` because this crate has no `anyhow` dependency; `main` only
/// needs `Display` for its stage line.
pub fn init(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
) -> Result<DrmHandle, Box<dyn Error>> {
    let mut timing = StartupTiming::default();
    match init_backend(state, handle, &mut timing) {
        Ok(drm) => Ok(drm),
        Err(error) => {
            timing.emit();
            Err(error)
        }
    }
}

/// The body of [`init`]; `timing` is filled in step by step so a failure can still report it.
pub(super) fn init_backend(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
    timing: &mut StartupTiming,
) -> Result<DrmHandle, Box<dyn Error>> {
    // 1. logind session: open, activate, wait for `Active`.
    let step = Instant::now();
    let (session, seat_backend) = match LogindSession::open_seat() {
        Ok(session) => session,
        Err(error) => {
            stage_line(
                Stage::Seat,
                StageStatus::Fail,
                &crate::seat_failure_detail(&error),
            );
            return Err(error.into());
        }
    };
    timing.session_ms = step.elapsed().as_millis();
    stage_line(
        Stage::Seat,
        StageStatus::Ok,
        &format!("{seat_backend}_control elapsed_{}ms", timing.session_ms),
    );
    // Taking DRM master on an inactive session blanks a VT that belongs to the greeter, so no GPU is
    // opened until the session is active. The session is ours (`LogindSession::new` refuses foreign
    // sessions while inactive), and activation reaches us as a logind signal, so the wait is bounded and
    // pumps the bus. The events drained while waiting are kept and replayed once the bus source exists.
    let mut early_events = Vec::new();
    if activation_wait_needed(session.is_active()) {
        stage_line(Stage::Seat, StageStatus::Ok, "waiting_for_active");
        if !await_active(&session, &mut early_events) {
            stage_line(Stage::Seat, StageStatus::Fail, "inactive_after_wait");
            return Err(
                "logind session is still not active after waiting; refusing to take DRM master"
                    .into(),
            );
        }
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: logind session detail=waited_for_active_at_init"
        );
    }
    let seat = session.seat();

    // 2. GPU: logind `TakeDevice` plus DRM master on the card that can drive the panel.
    let step = Instant::now();
    let (gpu, gpu_detail) = device::open_scanout_gpu(&session, &seat)?;
    timing.gpu_ms = step.elapsed().as_millis();
    let device::OpenedGpu {
        name: gpu_name,
        dev: primary_dev,
        device,
        fd: gpu_fd,
        notifier: drm_notifier,
    } = gpu;
    stage_line(
        Stage::Drm,
        StageStatus::Ok,
        &format!("{gpu_name} master {gpu_detail} elapsed_{}ms", timing.gpu_ms),
    );

    // 3. GBM device for buffer allocation.
    let step = Instant::now();
    let gbm = GbmDevice::new(gpu_fd)?;
    timing.gbm_ms = step.elapsed().as_millis();
    stage_line(
        Stage::Drm,
        StageStatus::Ok,
        &format!("gbm elapsed_{}ms", timing.gbm_ms),
    );

    // 4. EGL display and context on that GBM device.
    let step = Instant::now();
    flamewm_api::diag_eprintln!("flamewm-wayland: init phase=egl_display");
    // SAFETY: the EGL display is created on the GBM device owned by this compositor and lives as
    // long as the renderer in `Drm`, which is the only user of the context.
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    flamewm_api::diag_eprintln!("flamewm-wayland: init phase=egl_context");
    let context = EGLContext::new(&egl)?;
    timing.egl_ms = step.elapsed().as_millis();
    stage_line(
        Stage::Drm,
        StageStatus::Ok,
        &format!("egl_display_context elapsed_{}ms", timing.egl_ms),
    );

    // Multi-GPU capability discovery and role selection. This is stat-only: the chosen card is
    // still the one opened above, and the single-GPU renderer below is unchanged. The typed pool
    // in `render::multi_gpu` is the consumer of this decision once the primary owner stores it.
    let output_probe = GpuProbe {
        internal: gpu_detail == "detail=panel",
        connected: gpu_detail != "detail=none-connected",
    };
    let caps = device::enumerate_gpu_caps(&seat, primary_dev, output_probe, Some(&egl));
    #[cfg(feature = "multi-gpu")]
    let (mut gpu_runtime, mut render_nodes) =
        (crate::render::multi_gpu::GpuRuntime::default(), Vec::new());
    // The render plan is made once here (card, API, routes) and logged as a single `render_plan` line.
    // It is kept so a runtime failure can re-plan through the recovery ladder in `device.rs`.
    #[cfg_attr(not(feature = "multi-gpu"), allow(unused_mut))]
    let mut decision = device::startup_decision(
        &caps,
        primary_dev,
        device::preferred_render_device(),
        device::render_api_preference(),
    );
    match decision.as_ref() {
        Some(decision) => flamewm_api::diag_eprintln!("{}", decision.log_line()),
        None => flamewm_api::diag_eprintln!(
            "flamewm-wayland: render_plan none output_card_not_scanning"
        ),
    }
    let selection = decision
        .as_ref()
        .map(|decision| decision.selection(primary_dev));
    if let Some(selection) = selection
        && let device::RenderGpuSelection::Offload { .. } = selection
    {
        // S8 allocator ownership: the output card's GBM allocates every scanout buffer, and the
        // render card only renders. `renderer_split=owed` marks that the startup renderer is still
        // built on the output card (see docs/fusion/hunks/s8-multigpu.md); frames use the pool.
        let plan = allocator::AllocatorPlan::for_selection(selection);
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: gpu_role allocator={} render={} display_only={} renderer_split=owed",
            plan.allocator,
            plan.render,
            plan.display_only(&caps)
        );
        #[cfg(feature = "multi-gpu")]
        if device::has_pool_candidates(&caps, selection) {
            match crate::render::multi_gpu::GpuRuntime::build(
                &session,
                &seat,
                primary_dev,
                &gbm,
                &caps,
                selection,
            ) {
                Ok((built, taken)) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: multi_gpu pool built generation={}",
                        built.generation()
                    );
                    gpu_runtime = built;
                    render_nodes = taken;
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: multi_gpu pool unavailable: {error}"
                    );
                    if let Some(decision) = decision.as_mut() {
                        device::recover_render(decision, Failure::Card(plan.render));
                    }
                }
            }
        }
    }

    // 5. GLES renderer: the step that loads the GL entry points and is slow on real hardware.
    let step = Instant::now();
    flamewm_api::diag_eprintln!("flamewm-wayland: init phase=renderer");
    // SAFETY: the context is current only on this thread, the single compositor thread.
    let mut renderer = match unsafe { GlowRenderer::new(context) } {
        Ok(renderer) => renderer,
        Err(error) => {
            // Ladder: GLES on the output card failed. Re-plan (no CPU rung exists) and log the result.
            if let Some(decision) = decision.as_mut() {
                device::recover_render(
                    decision,
                    Failure::Api {
                        card: primary_dev,
                        api: RenderApi::Gles,
                    },
                );
            }
            return Err(error.into());
        }
    };
    crate::render::log_gl_renderer(&mut renderer, "drm");
    crate::dmabuf::init(state, &mut renderer);
    let formats: Vec<Format> = renderer.dmabuf_formats().into_iter().collect();
    timing.renderer_ms = step.elapsed().as_millis();
    stage_line(
        Stage::Drm,
        StageStatus::Ok,
        &format!("renderer elapsed_{}ms", timing.renderer_ms),
    );

    let udev_backend = UdevBackend::new(&seat)?;

    let drm = Rc::new(RefCell::new(Drm {
        session,
        device,
        gbm,
        renderer,
        formats,
        // Deliberately not opened yet: see the module docs on input.
        libinput: None,
        input_thread: None,
        seat,
        keyboards: Vec::new(),
        pointers: Vec::new(),
        pointer_controls: None,
        leds: smithay::input::keyboard::LedState::default(),
        gpu_name,
        primary_dev,
        surfaces: Vec::new(),
        surface_generation: 0,
        drm_event_token: None,
        drm_error_epoch: 0,
        error_quiesced: false,
        rebuild_attempted_epoch: None,
        retry_token: None,
        kept_fd_token: None,
        paused: false,
        gate: None,
        retry_scheduled: false,
        rescan_owed: false,
        scene: None,
        cursor_output: None,
        occluded: None,
        fullscreen_cost: Default::default(),
        vblank_sequence: None,
        first_frame: FirstFrameGate::new(),
        first_frame_deadline: None,
        timing: *timing,
        sync_defer_logged: false,
        sync_fail_logged: false,
        input_failures: 0,
        motion: Default::default(),
        handle: handle.clone(),
        #[cfg(feature = "multi-gpu")]
        gpu: gpu_runtime,
        #[cfg(feature = "multi-gpu")]
        render_nodes,
        #[cfg(feature = "multi-gpu")]
        surface_signature: 0,
        #[cfg(feature = "multi-gpu")]
        render_decision: decision,
        #[cfg(feature = "multi-gpu")]
        cross_failure_streaks: Default::default(),
        #[cfg(feature = "multi-gpu")]
        cross_failure_generation: 0,
    }));
    {
        // 6. Connectors: the first frame can only be rendered once these exist.
        let step = Instant::now();
        let mut d = drm.borrow_mut();
        // Only a device-level failure is fatal here: a single connector that cannot be set up is
        // logged and skipped, like anvil does.
        if let Err(error) = scan_connectors(&mut d, state) {
            if error.is::<LegacyRetryRequired>() {
                drop(d);
                let retry = retry_on_legacy_interface(&drm, error);
                stage_line(Stage::Outputs, StageStatus::Fail, &format!("{retry}"));
                return Err(retry);
            }
            stage_line(Stage::Outputs, StageStatus::Fail, &format!("{error}"));
            return Err(error);
        }
        d.timing.scan_ms = step.elapsed().as_millis();
        timing.scan_ms = d.timing.scan_ms;
        if scan_failed(d.surfaces.len()) {
            stage_line(Stage::Outputs, StageStatus::Fail, "no_connector");
            return Err("no connected connector with a usable mode".into());
        }
    }
    let outputs = drm.borrow().surfaces.len();
    stage_line(
        Stage::Outputs,
        StageStatus::Ok,
        &format!(
            "{outputs} out {}x{} elapsed_{}ms",
            state.output_size.w, state.output_size.h, timing.scan_ms
        ),
    );

    let drm_events = Rc::clone(&drm);
    let token = handle.insert_source(drm_notifier, move |event, metadata, state| {
        on_drm_event(state, &drm_events, event, metadata.take());
    })?;
    drm.borrow_mut().set_drm_event_token(token);

    // logind signals (VT pause and resume) arrive on the system bus. The bus fd wakes the loop only
    // when logind has data, so an idle session costs no wakeups. The events are queued by the
    // session and dispatched here, outside the session borrow.
    let (session_fd, session_generation) = {
        let d = drm.borrow();
        let fd = d.session.bus_fd().ok_or("logind bus has no descriptor")?;
        (fd, d.session.reconnect_generation())
    };
    // The watch is reinstalled after a reconnect, so its shared state lives in `shared`.
    let shared = LogindWatchShared::from_env();
    // The lock shortcut launches through the same tracked supervisor as logind, so a locker started
    // by hand is relaunched when it exits while the session stays locked.
    install_lock_shortcut_supervisor(handle, &shared)?;
    install_logind_bus_watch(handle, &drm, session_fd, session_generation, &shared)?;
    // Pauses and resumes drained while waiting for activation are answered now, in delivery order. An
    // activation is not replayed: `is_active` already reflects it and the device is live.
    for event in early_events {
        if !matches!(event, LogindEvent::ActivateSession) {
            on_logind_event(state, &drm, event);
        }
    }

    // A hotplug is a burst of uevents: the first one arms a single settle timer, and the rescan
    // runs once when the burst has been quiet for `HOTPLUG_SETTLE`. Events inside the burst cost
    // nothing beyond the flag.
    let udev_drm = Rc::clone(&drm);
    let udev_handle = handle.clone();
    let burst = Rc::new(RefCell::new(hotplug::HotplugDebounce::default()));
    // Set by an Added or Changed pool event; the next settle callback drops the GPU pool once.
    let pool_dirty = Rc::new(std::cell::Cell::new(false));
    handle.insert_source(udev_backend, move |event, (), _state| {
        // Only the primary card matters here: a change, add or removal of any other device is not ours.
        let (device_id, kind) = match event {
            UdevEvent::Added { device_id, .. } => (device_id, hotplug::UdevKind::Added),
            UdevEvent::Changed { device_id } => (device_id, hotplug::UdevKind::Changed),
            UdevEvent::Removed { device_id } => (device_id, hotplug::UdevKind::Removed),
        };
        let primary = udev_drm.borrow().primary_dev;
        // An ignored event arms no settle timer, so nothing else would consume `pool_dirty`.
        let ignored =
            hotplug::primary_action(kind, device_id == primary) == hotplug::PrimaryAction::Ignore;
        #[cfg(feature = "multi-gpu")]
        {
            let is_render = match &event {
                UdevEvent::Added { path, .. } => {
                    smithay::backend::drm::DrmNode::from_path(path).is_ok()
                }
                _ => udev_drm
                    .borrow()
                    .render_nodes
                    .iter()
                    .any(|node| node.opened.as_ref().is_some_and(|gpu| gpu.dev == device_id)),
            };
            if device::pool_event_affects(kind, device_id == primary, is_render) {
                if matches!(kind, hotplug::UdevKind::Removed) {
                    // A removed node must leave the pool now, before any paint can open it.
                    if let Ok(mut d) = udev_drm.try_borrow_mut() {
                        d.gpu.invalidate();
                        d.render_nodes.clear();
                    } else {
                        // The Drm is busy: the settle timer below applies the removal instead.
                        pool_dirty.set(true);
                    }
                } else if ignored {
                    // No settle timer is armed for this event: apply the pool change now, as before.
                    if let Ok(mut d) = udev_drm.try_borrow_mut() {
                        d.gpu.invalidate();
                        d.render_nodes.clear();
                    } else {
                        // The Drm is busy: the next armed settle consumes the flag instead.
                        pool_dirty.set(true);
                    }
                } else {
                    // Added and changed nodes are applied by the settle callback, which owns the Drm borrow.
                    pool_dirty.set(true);
                }
            }
        }
        if ignored {
            return;
        }
        // A removal marks the burst as lost and a re-add inside the same burst clears it again, so only a
        // card that is still gone when the settle window closes stops the session.
        match kind {
            hotplug::UdevKind::Added => burst.borrow_mut().restored(),
            hotplug::UdevKind::Removed => burst.borrow_mut().lost(),
            hotplug::UdevKind::Changed => {}
        }
        if !burst.borrow_mut().event() {
            return;
        }
        let settle_burst = Rc::clone(&burst);
        let settle_drm = Rc::clone(&udev_drm);
        let settle_pool_dirty = Rc::clone(&pool_dirty);
        let armed = udev_handle.insert_source(
            Timer::from_duration(hotplug::HOTPLUG_SETTLE),
            move |_, (), state| {
                let lost = settle_burst.borrow_mut().take_lost();
                if lost {
                    settle_burst.borrow_mut().fire();
                    on_primary_lost(state, &settle_drm);
                    return TimeoutAction::Drop;
                }
                // The Drm is busy (a paint or event holds it): the rescan this burst owes must not be
                // dropped. The burst stays armed, so new events do not add a second timer, and the
                // settle window runs again (V16-063 item 10).
                let scanned = match settle_drm.try_borrow_mut() {
                    Ok(mut d) => {
                        if d.paused || !d.session.is_active() {
                            // The seat is away, so the CRTCs may belong to another session. The rescan is
                            // owed to the next kept-fd resume or rebuild; the pool change stays pending too.
                            d.rescan_owed = true;
                            settle_burst.borrow_mut().fire();
                            return TimeoutAction::Drop;
                        }
                        #[cfg(feature = "multi-gpu")]
                        if settle_pool_dirty.replace(false) {
                            d.gpu.invalidate();
                            d.render_nodes.clear();
                        }
                        #[cfg(not(feature = "multi-gpu"))]
                        let _ = settle_pool_dirty.replace(false);
                        scan_connectors(&mut d, state)
                    }
                    Err(_) => return TimeoutAction::ToDuration(hotplug::HOTPLUG_SETTLE),
                };
                settle_burst.borrow_mut().fire();
                if let Err(error) = scanned {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: connector rescan failed: {error}"
                    );
                }
                // An unplugged or resized output changes the usable area: pull windows that
                // now sit off-screen back in, the same way a nested host resize does.
                state.reflow_if_work_area_changed();
                state.request_full_redraw();
                render_all(state, &settle_drm);
                TimeoutAction::Drop
            },
        );
        if let Err(error) = armed {
            flamewm_api::diag_eprintln!("flamewm-wayland: hotplug settle timer failed: {error}");
            burst.borrow_mut().fire();
        }
    })?;

    // The wake pipe: `State::request_full_redraw` pings it from anywhere (input, protocol
    // handlers, timers). The paint is deferred to an idle callback, which calloop runs only after
    // every source ready in this dispatch has been handled, so pointer and key events that arrived
    // together are applied before the frame that shows them.
    let (ping, ping_source) = make_ping()?;
    let waker_drm = Rc::clone(&drm);
    let idle = handle.clone();
    let paint_queued = Rc::new(std::cell::Cell::new(false));
    handle.insert_source(ping_source, move |(), (), state| {
        // Clear the coalescing flag before anything else in this dispatch. A ping raised from here
        // on writes the pipe again, so no wake is lost to a flag that was still set.
        state.clear_drm_ping();
        if !paint_queued.replace(true) {
            let queued = Rc::clone(&paint_queued);
            let drm_idle = Rc::clone(&waker_drm);
            idle.insert_idle(move |state| {
                queued.set(false);
                render_all(state, &drm_idle);
            });
        }
    })?;
    state.set_drm_waker(ping);

    // The bounded deadline for the first *presented* frame. It is armed here, before anything is
    // painted, and only a completed flip removes it: a queue must never disarm it, because the
    // symptom this guards against is a flip that was queued and never came back.
    {
        let drm_handle = Rc::clone(&drm);
        let mut d = drm.borrow_mut();
        d.arm_first_frame_deadline(&drm_handle);
    }

    // 7. Input before the first frame, like anvil: `TakeControl` already switched the VT keyboard
    // to K_OFF, so without libinput nothing — not even Ctrl+Alt+Fn — reaches anyone.
    {
        let input_drm = Rc::clone(&drm);
        drm.borrow_mut()
            .start_input(&input_drm, state.pointer_controls);
    }

    // 8. The first frame.
    state.request_full_redraw();
    render_all(state, &drm);
    Ok(DrmHandle(drm))
}

/// Releases the session: input and scanout are stopped, then logind gets control back. Idempotent
/// and borrow-safe, so it can run from `Drop` on a normal exit, an error path or a panic.
pub fn finish(handle: &DrmHandle) {
    let Ok(mut d) = handle.0.try_borrow_mut() else {
        // Nothing can be released from here; log it so a skipped seat hand-back is visible.
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: DRM state busy at shutdown; scanout and logind control not released"
        );
        return;
    };
    // While still DRM master: a night-light table left behind tints the TTY and the greeter.
    d.reset_blue_light();
    d.quiesce();
    if let Err(error) = d.session.release_control() {
        flamewm_api::diag_eprintln!("flamewm-wayland: logind ReleaseControl failed: {error}");
    }
}

/// How long init waits for an inactive own session before it refuses to take DRM master. The logind
/// validation has already waited for its property reads by the time this runs, so this only covers
/// the window in which the activation signal is still on its way.
const ACTIVE_WAIT: Duration = Duration::from_secs(2);
/// Pause between two bus pumps while waiting for activation. Only slept while still inactive.
const ACTIVE_POLL: Duration = Duration::from_millis(50);

/// Whether init must wait for activation at all. An already-active session skips the wait, so the
/// common case pays no pump and no sleep.
pub(super) fn activation_wait_needed(active: bool) -> bool {
    !active
}

/// One decision of the activation wait.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ActiveStep {
    /// The session is active: open the devices.
    Ready,
    /// Not yet active inside the budget: pump the bus again after this pause.
    Poll(Duration),
    /// Still inactive when the budget is spent: refuse, fail closed.
    GiveUp,
}

/// The activation wait decision. Pure, so the budget is tested without a bus.
pub(super) fn active_wait_step(active: bool, elapsed: Duration) -> ActiveStep {
    if active {
        ActiveStep::Ready
    } else if elapsed >= ACTIVE_WAIT {
        ActiveStep::GiveUp
    } else {
        // `elapsed < ACTIVE_WAIT` here, so the saturating form equals the exact remainder without a panic path.
        ActiveStep::Poll(ACTIVE_POLL.min(ACTIVE_WAIT.saturating_sub(elapsed)))
    }
}

/// Waits, bounded, for an inactive own session to become active. Every drained logind event is kept in
/// `early` (activation included, as it flips `is_active`), so nothing a pause needs is lost.
fn await_active(session: &LogindSession, early: &mut Vec<LogindEvent>) -> bool {
    let started = Instant::now();
    loop {
        session.pump();
        early.extend(session.take_events());
        match active_wait_step(session.is_active(), started.elapsed()) {
            ActiveStep::Ready => return true,
            ActiveStep::GiveUp => return false,
            ActiveStep::Poll(pause) => std::thread::sleep(pause),
        }
    }
}

/// Hands the process over to a fresh one that drives the same card through the legacy KMS interface.
///
/// The session is released first, so the replacement can take DRM master and control on its own. The
/// replacement starts with `SMITHAY_USE_LEGACY=1`, which smithay reads in `DrmDevice::new`; the legacy
/// process never asks for this again. Only returns when the exec itself failed, in which case the
/// error names both causes.
fn retry_on_legacy_interface(drm: &Rc<RefCell<Drm>>, cause: Box<dyn Error>) -> Box<dyn Error> {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return format!("{cause}; legacy retry needs the executable path: {error}").into();
        }
    };
    {
        let mut d = drm.borrow_mut();
        d.quiesce();
        if let Err(error) = d.session.release_control() {
            flamewm_api::diag_eprintln!("flamewm-wayland: logind ReleaseControl failed: {error}");
        }
    }
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: init detail=legacy_modeset_retry cause=\"{cause}\" re-exec with SMITHAY_USE_LEGACY=1"
    );
    let error = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env("SMITHAY_USE_LEGACY", "1")
        .exec();
    format!("{cause}; legacy retry exec failed: {error}").into()
}

/// Logind watch state that outlives one bus connection. A reconnect reinstalls the watch on the new
/// descriptor, and the reinstalled watch must keep the same sleep generation, lock spawn suppression
/// and log-once flag, so every mutable piece is a shared cell.
#[derive(Clone)]
struct LogindWatchShared {
    sleep_quiesced: Rc<std::cell::Cell<bool>>,
    sleep_gen: Rc<std::cell::Cell<u64>>,
    lock_spawn_pending: Rc<std::cell::Cell<Option<Instant>>>,
    lock_ignored_logged: Rc<std::cell::Cell<bool>>,
    relaunch_state: Rc<RefCell<LockRelaunch>>,
    lock_on_sleep: bool,
    lock_policy: crate::session_lock::LockPolicy,
    lock_env_client: Option<String>,
    lock_default_client: Option<String>,
}

impl LogindWatchShared {
    /// Reads the lock configuration once, at startup, exactly as the watch always did.
    fn from_env() -> Self {
        // The Settings switch (`lockOnSleep`) or the per-launch env flag enables it; neither is on by default.
        let env_flag = std::env::var("FLAMEWM_LOCK_ON_SLEEP").ok();
        let lock_on_sleep = parse_lock_on_sleep(env_flag.as_deref())
            || crate::control::startup_settings()
                .is_some_and(|settings| settings.effective().lock_on_sleep);
        Self {
            sleep_quiesced: Rc::new(std::cell::Cell::new(false)),
            sleep_gen: Rc::new(std::cell::Cell::new(0_u64)),
            lock_spawn_pending: Rc::new(std::cell::Cell::new(None)),
            lock_ignored_logged: Rc::new(std::cell::Cell::new(false)),
            relaunch_state: Rc::new(RefCell::new(LockRelaunch::default())),
            lock_on_sleep,
            lock_policy: crate::session_lock::LockPolicy {
                lock_on_sleep,
                honour_logind_lock: parse_lock_on_sleep(
                    std::env::var("FLAMEWM_LOCK_ON_LOGIND").ok().as_deref(),
                ),
            },
            lock_env_client: std::env::var(crate::session_lock::LOCK_CLIENT_ENV).ok(),
            lock_default_client: crate::session_lock::default_lock_client(),
        }
    }
}

/// Poll period for a reconnecting bus when logind gives no wait.
const BUS_RECONNECT_TICK: Duration = Duration::from_millis(250);

/// Where the bus watch stands after a dispatch.
enum BusWatchState {
    /// Healthy on the descriptor the watch is installed on.
    Live,
    /// Gone for good; the reason is logged by the caller.
    Terminal(String),
    /// Reconnecting, or the live descriptor changed: reinstall after this wait (zero for a changed one).
    Reinstall(Duration),
}

/// Compares the live bus with the watch's install identity. The generation is part of the
/// identity: a reconnect can reuse the old descriptor number, so the fd alone proves nothing.
fn logind_bus_watch_state(
    drm: &Rc<RefCell<Drm>>,
    installed_fd: RawFd,
    installed_generation: u64,
) -> BusWatchState {
    let session = drm.borrow().session.clone();
    if let Some(error) = session.bus_error() {
        return BusWatchState::Terminal(error);
    }
    match session.bus_fd() {
        Some(fd)
            if fd == installed_fd && session.reconnect_generation() == installed_generation =>
        {
            BusWatchState::Live
        }
        Some(_) => BusWatchState::Reinstall(Duration::ZERO),
        None => match session.next_reconnect_wait() {
            Some(wait) => BusWatchState::Reinstall(wait),
            None => BusWatchState::Terminal("logind bus has no descriptor".to_owned()),
        },
    }
}

/// Installs the level-triggered watch on the logind bus descriptor `session_fd`, taken from the bus
/// generation `session_generation`. Called again after a reconnect: everything it shares lives in
/// `shared`.
fn install_logind_bus_watch(
    handle: &LoopHandle<'static, State>,
    session_drm: &Rc<RefCell<Drm>>,
    session_fd: RawFd,
    session_generation: u64,
    shared: &LogindWatchShared,
) -> Result<(), Box<dyn Error>> {
    let watch_handle = handle.clone();
    let watch_drm = Rc::clone(session_drm);
    let watch_shared = shared.clone();
    handle.insert_source(
        Generic::new(
            BorrowedRawFd(session_fd),
            Interest::READ,
            smithay::reexports::calloop::Mode::Level,
        ),
        move |_, _, state| {
            dispatch_logind_bus(state, &watch_drm, &watch_handle, &watch_shared);
            match logind_bus_watch_state(&watch_drm, session_fd, session_generation) {
                BusWatchState::Live => Ok(PostAction::Continue),
                BusWatchState::Terminal(error) => {
                    flamewm_api::diag_eprintln!("flamewm-wayland: logind bus lost: {error}");
                    Ok(PostAction::Remove)
                }
                BusWatchState::Reinstall(wait) => {
                    // The dead descriptor is level-triggered, so this source is removed rather than
                    // spun on. The timer reinstalls it on the live descriptor.
                    arm_logind_bus_timer(&watch_handle, &watch_drm, &watch_shared, wait)
                        .map_err(|error| std::io::Error::other(error.to_string()))?;
                    Ok(PostAction::Remove)
                }
            }
        },
    )?;
    Ok(())
}

/// One-shot timer that drives a reconnecting bus: it dispatches (which runs a due reconnect attempt)
/// and reinstalls the watch once a live descriptor is back. Its failure is fatal, because without a
/// timer and a watch nothing would pump the bus.
fn arm_logind_bus_timer(
    handle: &LoopHandle<'static, State>,
    session_drm: &Rc<RefCell<Drm>>,
    shared: &LogindWatchShared,
    wait: Duration,
) -> Result<(), Box<dyn Error>> {
    let timer_handle = handle.clone();
    let timer_drm = Rc::clone(session_drm);
    let timer_shared = shared.clone();
    handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(wait),
        move |_, (), state| {
            dispatch_logind_bus(state, &timer_drm, &timer_handle, &timer_shared);
            let session = timer_drm.borrow().session.clone();
            if let Some(error) = session.bus_error() {
                flamewm_api::diag_eprintln!("flamewm-wayland: logind bus watch removed detail=bus_terminal {error}");
                return smithay::reexports::calloop::timer::TimeoutAction::Drop;
            }
            match session.bus_fd() {
                Some(fd) => {
                    let generation = session.reconnect_generation();
                    match install_logind_bus_watch(
                        &timer_handle,
                        &timer_drm,
                        fd,
                        generation,
                        &timer_shared,
                    ) {
                        Ok(()) => {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: logind bus watch reinstalled detail=bus_reconnected"
                            );
                            smithay::reexports::calloop::timer::TimeoutAction::Drop
                        }
                        Err(error) => {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: logind bus watch reinstall failed: {error} detail=reinstall_retry"
                            );
                            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(
                                BUS_RECONNECT_TICK,
                            )
                        }
                    }
                }
                None => {
                    if let Some(wait) = session.next_reconnect_wait() {
                        smithay::reexports::calloop::timer::TimeoutAction::ToDuration(wait)
                    } else {
                        flamewm_api::diag_eprintln!("flamewm-wayland: logind bus watch removed detail=bus_no_descriptor");
                        smithay::reexports::calloop::timer::TimeoutAction::Drop
                    }
                }
            }
        },
    )?;
    Ok(())
}

/// Drains the logind bus into the compositor: pump, then queued events, lock requests and sleep
/// requests, in arrival order. Shared by the bus watch and its reconnect timer.
fn dispatch_logind_bus(
    state: &mut State,
    session_drm: &Rc<RefCell<Drm>>,
    handle: &LoopHandle<'static, State>,
    shared: &LogindWatchShared,
) {
    let events = {
        let d = session_drm.borrow();
        d.session.pump();
        d.session.take_events()
    };
    for event in events {
        on_logind_event(state, session_drm, event);
    }
    // Sleep: while the delay inhibitor is held logind waits for us. Scanout is quiesced, then the
    // inhibitor is released so the suspend proceeds. Resume re-takes it and reuses the kept-fd
    // resume path. Quiesce only happens while the inhibitor is held, so logind is always waiting
    // on us and the resume that follows is guaranteed; without it, suspend runs as before.
    // Session.Lock / Session.Unlock. Unlock is client-driven (the lock client unlocks itself), so it
    // is not acted on here. Lock needs a lock client: with none able to paint, it is logged once
    // and ignored, so the compositor never enters a locked state it cannot leave.
    let locks = session_drm.borrow().session.take_session_lock_events();
    for lock in locks {
        match lock {
            crate::logind::SessionLockEvent::Lock => {
                let now = Instant::now();
                let live = state.lock_surface().is_some();
                let suppressed = spawn_suppressed(shared.lock_spawn_pending.get(), now);
                // Spawn only when a lock client resolves and launches; never while one already paints
                // or was spawned moments ago.
                let plan = if live || suppressed {
                    None
                } else {
                    crate::session_lock::lock_launch_plan(
                        crate::session_lock::LockTrigger::LogindLock,
                        shared.lock_policy,
                        shared.lock_env_client.as_deref(),
                        shared.lock_default_client.as_deref(),
                        crate::session_lock::program_is_launchable,
                    )
                };
                if let Some(command) = plan {
                    spawn_tracked_lock(shared, command, now, &state.socket_name);
                } else if !suppressed
                    && !crate::session_lock::lock_client_available(live)
                    && !shared.lock_ignored_logged.get()
                {
                    shared.lock_ignored_logged.set(true);
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: logind Session.Lock ignored detail=no_lock_client"
                    );
                }
            }
            crate::logind::SessionLockEvent::Unlock => {}
        }
    }
    let sleeps = session_drm.borrow().session.take_sleep_events();
    for sleep in sleeps {
        match sleep {
            crate::logind::SleepEvent::Prepare => {
                let generation = shared.sleep_gen.get().wrapping_add(1);
                shared.sleep_gen.set(generation);
                let now = Instant::now();
                let live = state.lock_surface().is_some();
                let suppressed = spawn_suppressed(shared.lock_spawn_pending.get(), now);
                let plan = if live || suppressed {
                    None
                } else {
                    crate::session_lock::lock_launch_plan(
                        crate::session_lock::LockTrigger::Sleep,
                        shared.lock_policy,
                        shared.lock_env_client.as_deref(),
                        shared.lock_default_client.as_deref(),
                        crate::session_lock::program_is_launchable,
                    )
                };
                let lock_config = SleepLockConfig {
                    lock_on_sleep: shared.lock_on_sleep,
                    lock_client_available: live || suppressed || plan.is_some(),
                };
                // When a locker was spawned (now or by a recent Lock), the inhibitor is held until it paints.
                let mut locker_spawned_at = None;
                if sleep_lock_policy(true, lock_config) == SleepLockAction::LockBeforeSuspend {
                    match plan {
                        Some(command) => {
                            spawn_tracked_lock(shared, command, now, &state.socket_name);
                            locker_spawned_at = Some(now);
                        }
                        None if suppressed => locker_spawned_at = shared.lock_spawn_pending.get(),
                        // A lock client already holds the session: wait for its covered frame if it has not
                        // reached the screen yet. A presented lock makes the hold zero-length.
                        None if live => locker_spawned_at = Some(now),
                        // Unreachable when a lock client is available: nothing to request.
                        None => flamewm_api::diag_eprintln!(
                            "flamewm-wayland: logind PrepareForSleep detail=lock_client_already_painting"
                        ),
                    }
                }
                let held = session_drm.borrow().session.holds_sleep_inhibitor();
                if held {
                    let hold_for_locker = locker_spawned_at.filter(|at| {
                        hold_inhibitor(*at, Instant::now(), state.lock_frame_presented())
                    });
                    match hold_for_locker {
                        Some(spawned_at) => {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: logind PrepareForSleep hold_for_locker detail=sleep_wait_lock_paint"
                            );
                            let (drm_t, quiesced_t, gen_t) = (
                                Rc::clone(session_drm),
                                Rc::clone(&shared.sleep_quiesced),
                                Rc::clone(&shared.sleep_gen),
                            );
                            let inserted = handle.insert_source(
                                smithay::reexports::calloop::timer::Timer::from_duration(SLEEP_LOCK_POLL),
                                move |_, (), state| {
                                    // A Resumed (or a newer Prepare) since arming makes this hold stale: drop it.
                                    if !sleep_generation_current(generation, gen_t.get()) {
                                        return smithay::reexports::calloop::timer::TimeoutAction::Drop;
                                    }
                                    if hold_inhibitor(spawned_at, Instant::now(), state.lock_frame_presented()) {
                                        smithay::reexports::calloop::timer::TimeoutAction::ToDuration(SLEEP_LOCK_POLL)
                                    } else {
                                        finish_sleep_quiesce(&drm_t, &quiesced_t);
                                        smithay::reexports::calloop::timer::TimeoutAction::Drop
                                    }
                                },
                            );
                            // If the timer cannot be registered, suspend must not wait on it: finish now.
                            if let Err(error) = inserted {
                                flamewm_api::diag_eprintln!(
                                    "flamewm-wayland: sleep lock hold timer failed: {error}"
                                );
                                finish_sleep_quiesce(session_drm, &shared.sleep_quiesced);
                            }
                        }
                        None => finish_sleep_quiesce(session_drm, &shared.sleep_quiesced),
                    }
                } else {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: logind PrepareForSleep detail=no_inhibitor_no_quiesce"
                    );
                }
            }
            crate::logind::SleepEvent::Resumed => {
                // Invalidate any held-sleep timer still pending from the Prepare being resumed.
                shared.sleep_gen.set(shared.sleep_gen.get().wrapping_add(1));
                session_drm.borrow().session.retake_sleep_inhibitor();
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind resumed from sleep detail=sleep_resume"
                );
                if shared.sleep_quiesced.replace(false) {
                    on_logind_event(state, session_drm, LogindEvent::ActivateSession);
                }
            }
        }
    }
    // Lifecycle edges queued by the lock/sleep drains above, emitted once each after lock handling
    // so a signal failure can never delay or block it. Drained unconditionally: the control service
    // is installed once before the logind watch starts and never retried, so retaining signals
    // while it is absent would only replay stale edges; they are dropped fail-open instead.
    let lifecycle = session_drm
        .borrow()
        .session
        .take_pending_lifecycle_signals();
    if let Some(service) = state.control.clone() {
        for signal in lifecycle {
            if let Err(error) = service.emit_control_signal(signal) {
                flamewm_api::diag_eprintln!("flamewm-wayland: lifecycle signal failed: {error}");
            }
        }
    }
}

/// Settings that decide whether the session locks before logind suspends it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct SleepLockConfig {
    /// The user asked for a lock before sleep. Off unless configured.
    pub(super) lock_on_sleep: bool,
    /// A lock client is available to paint the lock screen (`ext-session-lock` is advertised).
    pub(super) lock_client_available: bool,
}

/// What to do for one `PrepareForSleep` notice.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) enum SleepLockAction {
    /// Do nothing extra: quiesce and release the inhibitor as before.
    None,
    /// Request the session lock and let it paint before scanout is quiesced and the inhibitor released.
    LockBeforeSuspend,
}

/// How long a sleep waits for a spawned lock client to paint before suspend proceeds anyway.
pub(super) const SLEEP_LOCK_HOLD: Duration = Duration::from_secs(2);
/// How often the held sleep inhibitor is re-checked while the lock client paints.
pub(super) const SLEEP_LOCK_POLL: Duration = Duration::from_millis(50);
/// A lock client spawned this recently is not spawned again, even before it has painted.
pub(super) const LOCK_SPAWN_SUPPRESS: Duration = Duration::from_secs(5);

/// Whether a lock client spawned at `pending` is still inside its suppression window. Pure.
#[must_use]
pub(super) fn spawn_suppressed(pending: Option<Instant>, now: Instant) -> bool {
    pending.is_some_and(|at| now.saturating_duration_since(at) < LOCK_SPAWN_SUPPRESS)
}

/// Whether a suspend must keep waiting on the sleep inhibitor for a locker spawned at `spawned_at`:
/// true while its covered frame is not yet presented (see `State::lock_frame_presented`) and less than
/// [`SLEEP_LOCK_HOLD`] has passed. The cap is the fail-open bound: logind suspends regardless after
/// its own inhibit delay. Pure.
#[must_use]
pub(super) fn hold_inhibitor(spawned_at: Instant, now: Instant, frame_presented: bool) -> bool {
    !frame_presented && now.saturating_duration_since(spawned_at) < SLEEP_LOCK_HOLD
}

/// Whether a held-sleep timer armed at generation `armed` is still for the current sleep cycle. Pure.
#[must_use]
pub(super) fn sleep_generation_current(armed: u64, current: u64) -> bool {
    armed == current
}

/// Quiesces scanout, then releases the sleep inhibitor so logind proceeds with the suspend.
fn finish_sleep_quiesce(session_drm: &Rc<RefCell<Drm>>, sleep_quiesced: &std::cell::Cell<bool>) {
    let started = Instant::now();
    session_drm.borrow_mut().quiesce();
    sleep_quiesced.set(true);
    let flush = started.elapsed();
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: logind PrepareForSleep quiesced flush_ms={} detail=sleep_quiesce",
        flush.as_millis()
    );
    session_drm.borrow().session.release_sleep_inhibitor();
}

/// A tracked lock client: its exit flag, the plan to relaunch it, and launch instants. The reaper
/// pings the event loop on exit, so this is read on wake and never polled.
/// `exit_latched` keeps an exit seen once, because `take_exited` clears the reaper flag on read.
/// `retry_armed` is set while one retry timer is pending, so a crash loop never stacks timers.
#[derive(Default)]
struct LockRelaunch {
    handle: Option<crate::session_lock::LockSpawnHandle>,
    command: Option<crate::session_lock::LockCommand>,
    history: Vec<Instant>,
    exit_latched: bool,
    retry_armed: bool,
}

/// What one supervisor pass does. Pure so the decision is tested without a Wayland state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockPollDecision {
    /// Nothing to do until the next wake: client still running, or exited while its surface is not
    /// yet torn down (the client-dispatch wake re-checks that).
    Wait,
    /// Client exited, session still locked, no lock surface left, and the limit allows another launch.
    Relaunch,
    /// Client exited, session still locked, no lock surface left, but the limit is reached. Keep the
    /// handle and re-check after `RELAUNCH_RETRY_DELAY`: a locked session is never left without a client.
    Retry,
    /// Drop the handle: the session is unlocked.
    Stop,
}

/// Decides one supervisor pass. Unlock always stops. An exit is only acted on once the lock surface is
/// gone, because Wayland tears the dead client's surface down after the reaper reports the exit.
/// While locked, a surface-less exit is relaunched or retried, never dropped.
fn lock_poll_decision(
    exit_latched: bool,
    session_locked: bool,
    lock_surface_present: bool,
    relaunch_allowed: bool,
) -> LockPollDecision {
    if !session_locked {
        return LockPollDecision::Stop;
    }
    if !exit_latched || lock_surface_present {
        return LockPollDecision::Wait;
    }
    if relaunch_allowed {
        LockPollDecision::Relaunch
    } else {
        LockPollDecision::Retry
    }
}

/// Spawns `command` through the tracked supervisor and records the launch so an immediate second
/// request is suppressed. Every lock launch in this module goes through here.
fn spawn_tracked_lock(
    shared: &LogindWatchShared,
    command: crate::session_lock::LockCommand,
    now: Instant,
    socket: &str,
) {
    spawn_tracked_into(
        &mut shared.relaunch_state.borrow_mut(),
        command,
        now,
        socket,
    );
    shared.lock_spawn_pending.set(Some(now));
}

/// Routes the lock shortcut through the same tracked supervisor as the logind launches, so a locker
/// requested by hand is relaunched by [`poll_lock_relaunch`] if it exits while the session is locked.
/// Also installs the supervisor's wake, so the supervisor runs only when pinged.
fn install_lock_shortcut_supervisor(
    handle: &LoopHandle<'static, State>,
    shared: &LogindWatchShared,
) -> Result<(), Box<dyn Error>> {
    install_lock_supervisor(handle, &shared.relaunch_state)?;
    let hook_shared = shared.clone();
    crate::session_lock::install_tracked_lock_launch(Rc::new(
        move |state: &State, command: crate::session_lock::LockCommand| {
            let now = Instant::now();
            // A live locker owns the session: a second client would only fight it for the lock. A dead
            // locker's surface is not alive, so its exit still reaches the supervisor and is relaunched.
            if state.lock_surface().is_some() {
                return;
            }
            if spawn_suppressed(hook_shared.lock_spawn_pending.get(), now) {
                return;
            }
            spawn_tracked_lock(&hook_shared, command, now, &state.socket_name);
        },
    ));
    Ok(())
}

/// Inserts the supervisor's one ping source and installs its wake. The source runs
/// [`poll_lock_relaunch`] only when pinged: by a tracked client's reaper on exit, by unlock, and by
/// client dispatch while a dead locker's surface is pending. A relaunch held back by the limit is
/// retried by a single timer (see [`arm_lock_retry`]). An idle lock therefore wakes nothing.
fn install_lock_supervisor(
    handle: &LoopHandle<'static, State>,
    relaunch: &Rc<RefCell<LockRelaunch>>,
) -> Result<(), Box<dyn Error>> {
    let (ping, ping_source) = make_ping()?;
    let shared = Rc::clone(relaunch);
    let loop_handle = handle.clone();
    handle.insert_source(ping_source, move |(), (), state| {
        poll_lock_relaunch(&shared, &loop_handle, state);
    })?;
    crate::session_lock::install_lock_supervisor_wake(ping);
    Ok(())
}

/// Spawns `command` tracked and records it as the current client. The reaper pings the supervisor on
/// exit, so no timer is armed here.
fn spawn_tracked_into(
    r: &mut LockRelaunch,
    command: crate::session_lock::LockCommand,
    now: Instant,
    socket: &str,
) {
    r.handle = Some(crate::session_lock::spawn_lock_client_tracked(
        command.clone(),
        socket,
        crate::session_lock::lock_supervisor_ping(),
    ));
    r.command = Some(command);
    r.history.push(now);
    r.exit_latched = false;
    crate::session_lock::set_lock_teardown_pending(false);
}

/// One supervisor pass, run when the loop is pinged (locker exit, unlock, or client dispatch while a
/// dead locker's surface is pending). Latches the client's exit, then applies [`lock_poll_decision`].
/// Relaunches the same plan only once the lock surface is gone and the limit allows it; otherwise a
/// retry timer re-runs this pass. Never unlocks.
fn poll_lock_relaunch(
    relaunch: &Rc<RefCell<LockRelaunch>>,
    loop_handle: &LoopHandle<'static, State>,
    state: &mut State,
) {
    let mut r = relaunch.borrow_mut();
    // No handle: already stopped, or this is a stale ping from a client that was dropped.
    let Some(exited_now) = r
        .handle
        .as_ref()
        .map(crate::session_lock::LockSpawnHandle::take_exited)
    else {
        return;
    };
    r.exit_latched |= exited_now;
    let now = Instant::now();
    r.history
        .retain(|at| now.saturating_duration_since(*at) < crate::session_lock::RELAUNCH_WINDOW);
    let allowed = crate::session_lock::relaunch_allowed(&r.history, now);
    let surface_present = state.lock_surface().is_some();
    let decision = lock_poll_decision(
        r.exit_latched,
        state.session_locked,
        surface_present,
        allowed,
    );
    match decision {
        LockPollDecision::Wait => {
            // An exit latched while the dead client's surface is alive: its removal is re-checked after
            // client dispatch. A healthy client has nothing pending, so no wake is requested for it.
            crate::session_lock::set_lock_teardown_pending(r.exit_latched);
        }
        LockPollDecision::Relaunch => match r.command.clone() {
            Some(command) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: lock client exited while locked detail=relaunch attempt={}",
                    r.history.len() + 1
                );
                spawn_tracked_into(&mut r, command, now, &state.socket_name);
            }
            None => stop_lock_relaunch(&mut r),
        },
        LockPollDecision::Retry => {
            crate::session_lock::set_lock_teardown_pending(false);
            arm_lock_retry(&mut r, relaunch, loop_handle);
        }
        LockPollDecision::Stop => stop_lock_relaunch(&mut r),
    }
}

/// Arms the one retry timer that re-runs [`poll_lock_relaunch`] after `RELAUNCH_RETRY_DELAY`. A timer
/// already pending is kept, so pings during a crash loop never stack timers. The timer drops itself
/// once it has run; the pass it runs re-arms it only while the limit still holds.
fn arm_lock_retry(
    r: &mut LockRelaunch,
    relaunch: &Rc<RefCell<LockRelaunch>>,
    loop_handle: &LoopHandle<'static, State>,
) {
    if r.retry_armed {
        return;
    }
    let shared = Rc::clone(relaunch);
    let retry_handle = loop_handle.clone();
    let inserted = loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(
            crate::session_lock::RELAUNCH_RETRY_DELAY,
        ),
        move |_, (), state| {
            shared.borrow_mut().retry_armed = false;
            poll_lock_relaunch(&shared, &retry_handle, state);
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        },
    );
    match inserted {
        Ok(_) => {
            r.retry_armed = true;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: lock client exited while locked detail=relaunch_limit retry_ms={}",
                crate::session_lock::RELAUNCH_RETRY_DELAY.as_millis()
            );
        }
        // Not armed: the next supervisor ping retries. The loop is alive here, so this is not expected.
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: lock relaunch retry not armed: {error}");
        }
    }
}

/// Drops the tracked handle and plan. The client itself is not killed. The wake stays installed.
fn stop_lock_relaunch(r: &mut LockRelaunch) {
    r.handle = None;
    r.command = None;
    r.exit_latched = false;
    crate::session_lock::set_lock_teardown_pending(false);
}

/// Parses `FLAMEWM_LOCK_ON_SLEEP`. Only an explicit affirmative enables it; anything else, including
/// unset, keeps the lock-before-suspend policy off. Pure, so the parsing is tested without the env.
#[must_use]
pub(super) fn parse_lock_on_sleep(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// Lock-before-suspend decision. Pure, so the policy is tested without a bus.
///
/// Conservative: a lock is requested only for a suspend (`prepare_for_sleep == true`), only when the
/// user enabled `lock_on_sleep`, and only when a lock client can actually paint. Resume never locks.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn sleep_lock_policy(
    prepare_for_sleep: bool,
    config: SleepLockConfig,
) -> SleepLockAction {
    if prepare_for_sleep && config.lock_on_sleep && config.lock_client_available {
        SleepLockAction::LockBeforeSuspend
    } else {
        SleepLockAction::None
    }
}

#[cfg(test)]
mod sleep_hold_tests {
    use super::{LOCK_SPAWN_SUPPRESS, SLEEP_LOCK_HOLD, hold_inhibitor, spawn_suppressed};
    use std::time::{Duration, Instant};

    #[test]
    fn no_pending_spawn_is_not_suppressed() {
        assert!(!spawn_suppressed(None, Instant::now()));
    }

    #[test]
    fn second_spawn_is_suppressed_inside_window_only() {
        let t0 = Instant::now();
        assert!(spawn_suppressed(Some(t0), t0 + Duration::from_secs(1)));
        assert!(spawn_suppressed(
            Some(t0),
            (t0 + LOCK_SPAWN_SUPPRESS)
                .checked_sub(Duration::from_millis(1))
                .unwrap()
        ));
        assert!(!spawn_suppressed(Some(t0), t0 + LOCK_SPAWN_SUPPRESS));
    }

    #[test]
    fn inhibitor_held_until_surface_paints_or_deadline() {
        let t0 = Instant::now();
        // Locker spawned, nothing painted yet: keep the suspend waiting.
        assert!(hold_inhibitor(t0, t0 + Duration::from_millis(100), false));
        // Surface paints: release at once, even well inside the deadline.
        assert!(!hold_inhibitor(t0, t0 + Duration::from_millis(100), true));
        // Deadline reached without a surface: give up waiting so the suspend proceeds.
        assert!(!hold_inhibitor(t0, t0 + SLEEP_LOCK_HOLD, false));
        assert!(hold_inhibitor(
            t0,
            (t0 + SLEEP_LOCK_HOLD)
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
            false
        ));
    }
}

#[cfg(test)]
mod lock_on_sleep_env_tests {
    use super::parse_lock_on_sleep;

    #[test]
    fn unset_or_unknown_values_keep_lock_on_sleep_off() {
        assert!(!parse_lock_on_sleep(None));
        assert!(!parse_lock_on_sleep(Some("")));
        assert!(!parse_lock_on_sleep(Some("0")));
        assert!(!parse_lock_on_sleep(Some("maybe")));
    }

    #[test]
    fn affirmative_values_enable_lock_on_sleep() {
        assert!(parse_lock_on_sleep(Some("1")));
        assert!(parse_lock_on_sleep(Some(" TRUE ")));
        assert!(parse_lock_on_sleep(Some("on")));
    }
}

#[cfg(test)]
mod sleep_lock_policy_tests {
    use super::{SleepLockAction, SleepLockConfig, sleep_lock_policy};

    const ON: SleepLockConfig = SleepLockConfig {
        lock_on_sleep: true,
        lock_client_available: true,
    };

    /// No setting and no client is the default: suspend proceeds without a lock.
    #[test]
    fn default_config_never_locks() {
        assert_eq!(
            sleep_lock_policy(true, SleepLockConfig::default()),
            SleepLockAction::None
        );
    }

    /// The setting alone is not enough: without a lock client there is nothing to paint.
    #[test]
    fn setting_without_a_lock_client_does_not_lock() {
        let config = SleepLockConfig {
            lock_on_sleep: true,
            lock_client_available: false,
        };
        assert_eq!(sleep_lock_policy(true, config), SleepLockAction::None);
    }

    /// A client without the setting does not lock on its own.
    #[test]
    fn client_without_the_setting_does_not_lock() {
        let config = SleepLockConfig {
            lock_on_sleep: false,
            lock_client_available: true,
        };
        assert_eq!(sleep_lock_policy(true, config), SleepLockAction::None);
    }

    /// Both enabled: lock before suspend.
    #[test]
    fn enabled_setting_with_a_client_locks_before_suspend() {
        assert_eq!(
            sleep_lock_policy(true, ON),
            SleepLockAction::LockBeforeSuspend
        );
    }

    /// Resume (`prepare_for_sleep == false`) never requests a lock, even when enabled.
    #[test]
    fn resume_never_locks() {
        assert_eq!(sleep_lock_policy(false, ON), SleepLockAction::None);
    }
}

#[cfg(test)]
mod lock_relaunch_decision_tests {
    use super::{LockPollDecision, lock_poll_decision};

    #[test]
    fn exit_with_surface_still_present_waits() {
        // Reaper reported the exit before Wayland tore down the dead client's surface.
        assert_eq!(
            lock_poll_decision(true, true, true, true),
            LockPollDecision::Wait
        );
        assert_eq!(
            lock_poll_decision(true, true, true, false),
            LockPollDecision::Wait
        );
    }

    #[test]
    fn running_client_waits_while_locked() {
        assert_eq!(
            lock_poll_decision(false, true, false, true),
            LockPollDecision::Wait
        );
        assert_eq!(
            lock_poll_decision(false, true, true, true),
            LockPollDecision::Wait
        );
    }

    #[test]
    fn surface_gone_after_exit_and_allowed_relaunches() {
        assert_eq!(
            lock_poll_decision(true, true, false, true),
            LockPollDecision::Relaunch
        );
    }

    #[test]
    fn surface_gone_after_exit_at_limit_retries_while_locked() {
        // Locked with no client: the limit pauses the relaunch, it never ends supervision.
        assert_eq!(
            lock_poll_decision(true, true, false, false),
            LockPollDecision::Retry
        );
    }

    #[test]
    fn unlocked_always_stops() {
        assert_eq!(
            lock_poll_decision(false, false, false, true),
            LockPollDecision::Stop
        );
        assert_eq!(
            lock_poll_decision(true, false, false, true),
            LockPollDecision::Stop
        );
        assert_eq!(
            lock_poll_decision(true, false, true, true),
            LockPollDecision::Stop
        );
    }

    /// Pins every row of the table, so a later edit cannot stop while the session is still locked.
    /// Only an unlock stops supervision; a surface-less exit is relaunched or retried.
    #[test]
    fn every_row_matches_the_documented_table() {
        for exit_latched in [false, true] {
            for session_locked in [false, true] {
                for surface in [false, true] {
                    for allowed in [false, true] {
                        let want = if !session_locked {
                            LockPollDecision::Stop
                        } else if !exit_latched || surface {
                            LockPollDecision::Wait
                        } else if allowed {
                            LockPollDecision::Relaunch
                        } else {
                            LockPollDecision::Retry
                        };
                        assert_eq!(
                            lock_poll_decision(exit_latched, session_locked, surface, allowed),
                            want,
                            "exit={exit_latched} locked={session_locked} surface={surface} allowed={allowed}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod active_wait_tests {
    use super::{ACTIVE_POLL, ACTIVE_WAIT, ActiveStep, activation_wait_needed, active_wait_step};
    use std::time::Duration;

    /// An already-active session never enters the wait; an inactive one must.
    #[test]
    fn an_already_active_session_skips_the_wait() {
        assert!(!activation_wait_needed(true));
        assert!(activation_wait_needed(false));
    }

    /// The first probe of an already-active session is a ready answer with no pause at all.
    #[test]
    fn an_already_active_probe_has_no_pause() {
        assert_eq!(active_wait_step(true, Duration::ZERO), ActiveStep::Ready);
    }

    /// The case the refusal used to kill: the session becomes active after one poll, and the wait ends
    /// at once, before any device is opened.
    #[test]
    fn an_activation_seen_on_the_first_poll_is_ready() {
        assert_eq!(active_wait_step(true, Duration::ZERO), ActiveStep::Ready);
        assert_eq!(
            active_wait_step(true, ACTIVE_WAIT),
            ActiveStep::Ready,
            "activation wins even at the budget"
        );
    }

    /// While inactive inside the budget the wait keeps polling, in steps no longer than the poll.
    #[test]
    fn inactive_inside_the_budget_polls() {
        assert_eq!(
            active_wait_step(false, Duration::ZERO),
            ActiveStep::Poll(ACTIVE_POLL)
        );
        let near_end = ACTIVE_WAIT.checked_sub(Duration::from_millis(10)).unwrap();
        assert_eq!(
            active_wait_step(false, near_end),
            ActiveStep::Poll(Duration::from_millis(10)),
            "the last pause never overshoots the budget"
        );
    }

    /// Still inactive when the budget is spent: refuse, fail closed, never open the devices.
    #[test]
    fn inactive_at_the_budget_gives_up() {
        assert_eq!(active_wait_step(false, ACTIVE_WAIT), ActiveStep::GiveUp);
        assert_eq!(active_wait_step(false, ACTIVE_WAIT * 2), ActiveStep::GiveUp);
    }
}

#[cfg(test)]
mod sleep_generation_tests {
    use super::sleep_generation_current;

    /// A hold armed in the current cycle stays valid.
    #[test]
    fn armed_generation_is_current() {
        assert!(sleep_generation_current(3, 3));
    }

    /// A Resumed or a newer Prepare bumps the generation, so the older hold is stale.
    #[test]
    fn resume_or_new_sleep_invalidates_pending_hold() {
        assert!(!sleep_generation_current(3, 4));
        assert!(!sleep_generation_current(3, 2));
    }
}
