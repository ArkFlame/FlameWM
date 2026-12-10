use super::gpu_select::{Failure, RenderApi};
use super::*;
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
    let session = match LogindSession::new() {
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
        &format!("logind_control elapsed_{}ms", timing.session_ms),
    );
    // Taking DRM master on an inactive session blanks a VT that belongs to the greeter, so no GPU is
    // opened until the session is active. The session is ours (`LogindSession::new` refuses foreign
    // sessions while inactive), and activation reaches us as a logind signal, so the wait is bounded and
    // pumps the bus. The events drained while waiting are kept and replayed once the bus source exists.
    let mut early_events = Vec::new();
    if !session.is_active() {
        stage_line(Stage::Seat, StageStatus::Ok, "waiting_for_active");
        if !await_active(&session, &mut early_events) {
            stage_line(Stage::Seat, StageStatus::Fail, "inactive_after_wait");
            return Err(
                "logind session is still not active after waiting; refusing to take DRM master"
                    .into(),
            );
        }
        eprintln!("flamewm-wayland: logind session detail=waited_for_active_at_init");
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
    eprintln!("flamewm-wayland: init phase=egl_display");
    // SAFETY: the EGL display is created on the GBM device owned by this compositor and lives as
    // long as the renderer in `Drm`, which is the only user of the context.
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    eprintln!("flamewm-wayland: init phase=egl_context");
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
    let mut decision = device::startup_decision(
        &caps,
        primary_dev,
        device::preferred_render_device(),
        device::render_api_preference(),
    );
    match decision.as_ref() {
        Some(decision) => eprintln!("{}", decision.log_line()),
        None => eprintln!("flamewm-wayland: render_plan none output_card_not_scanning"),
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
        eprintln!(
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
                    eprintln!(
                        "flamewm-wayland: multi_gpu pool built generation={}",
                        built.generation()
                    );
                    gpu_runtime = built;
                    render_nodes = taken;
                }
                Err(error) => {
                    eprintln!("flamewm-wayland: multi_gpu pool unavailable: {error}");
                    if let Some(decision) = decision.as_mut() {
                        device::recover_render(decision, Failure::Card(plan.render));
                    }
                }
            }
        }
    }

    // 5. GLES renderer: the step that loads the GL entry points and is slow on real hardware.
    let step = Instant::now();
    eprintln!("flamewm-wayland: init phase=renderer");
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
        seat,
        keyboards: Vec::new(),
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
        paused: false,
        gate: None,
        retry_scheduled: false,
        scene: None,
        cursor_output: None,
        occluded: None,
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
    let session_fd = drm
        .borrow()
        .session
        .bus_fd()
        .ok_or("logind bus has no descriptor")?;
    let session_drm = Rc::clone(&drm);
    // Set by a `Prepare` that quiesced scanout, consumed by the matching `Resumed`.
    let mut sleep_quiesced = false;
    handle.insert_source(
        Generic::new(
            BorrowedRawFd(session_fd),
            Interest::READ,
            smithay::reexports::calloop::Mode::Level,
        ),
        move |_, _, state| {
            let events = {
                let d = session_drm.borrow();
                d.session.pump();
                d.session.take_events()
            };
            for event in events {
                on_logind_event(state, &session_drm, event);
            }
            // Sleep: while the delay inhibitor is held logind waits for us. Scanout is quiesced, then the
            // inhibitor is released so the suspend proceeds. Resume re-takes it and reuses the kept-fd
            // resume path. Quiesce only happens while the inhibitor is held, so logind is always waiting
            // on us and the resume that follows is guaranteed; without it, suspend runs as before.
            let sleeps = session_drm.borrow().session.take_sleep_events();
            for sleep in sleeps {
                match sleep {
                    crate::logind::SleepEvent::Prepare => {
                        let held = session_drm.borrow().session.holds_sleep_inhibitor();
                        if held {
                            let started = Instant::now();
                            session_drm.borrow_mut().quiesce();
                            sleep_quiesced = true;
                            let flush = started.elapsed();
                            eprintln!(
                                "flamewm-wayland: logind PrepareForSleep quiesced flush_ms={} detail=sleep_quiesce",
                                flush.as_millis()
                            );
                            session_drm.borrow().session.release_sleep_inhibitor();
                        } else {
                            eprintln!(
                                "flamewm-wayland: logind PrepareForSleep detail=no_inhibitor_no_quiesce"
                            );
                        }
                    }
                    crate::logind::SleepEvent::Resumed => {
                        session_drm.borrow().session.retake_sleep_inhibitor();
                        eprintln!("flamewm-wayland: logind resumed from sleep detail=sleep_resume");
                        if std::mem::take(&mut sleep_quiesced) {
                            on_logind_event(state, &session_drm, LogindEvent::ActivateSession);
                        }
                    }
                }
            }
            // A dead bus is reported once and the watch dropped, never spun on (level-triggered).
            if let Some(error) = session_drm.borrow().session.bus_error() {
                eprintln!("flamewm-wayland: logind bus lost: {error}");
                return Ok(PostAction::Remove);
            }
            Ok(PostAction::Continue)
        },
    )?;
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
    handle.insert_source(udev_backend, move |event, (), _state| {
        // Only the primary card matters here: a change, add or removal of any other device is not ours.
        let (device_id, kind) = match event {
            UdevEvent::Added { device_id, .. } => (device_id, hotplug::UdevKind::Added),
            UdevEvent::Changed { device_id } => (device_id, hotplug::UdevKind::Changed),
            UdevEvent::Removed { device_id } => (device_id, hotplug::UdevKind::Removed),
        };
        let primary = udev_drm.borrow().primary_dev;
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
            if device::pool_event_affects(kind, device_id == primary, is_render)
                && let Ok(mut d) = udev_drm.try_borrow_mut()
            {
                d.gpu.invalidate();
                d.render_nodes.clear();
            }
        }
        if hotplug::primary_action(kind, device_id == primary) == hotplug::PrimaryAction::Ignore {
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
        let armed = udev_handle.insert_source(
            Timer::from_duration(hotplug::HOTPLUG_SETTLE),
            move |_, (), state| {
                let lost = settle_burst.borrow_mut().take_lost();
                settle_burst.borrow_mut().fire();
                if lost {
                    on_primary_lost(state, &settle_drm);
                    return TimeoutAction::Drop;
                }
                if let Ok(mut d) = settle_drm.try_borrow_mut()
                    && let Err(error) = scan_connectors(&mut d, state)
                {
                    eprintln!("flamewm-wayland: connector rescan failed: {error}");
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
            eprintln!("flamewm-wayland: hotplug settle timer failed: {error}");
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
        drm.borrow_mut().start_input(&input_drm);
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
        return;
    };
    d.quiesce();
    if let Err(error) = d.session.release_control() {
        eprintln!("flamewm-wayland: logind ReleaseControl failed: {error}");
    }
}

/// How long init waits for an inactive own session before it refuses to take DRM master. The logind
/// validation has already waited about five seconds by the time this runs, so this only covers the
/// window in which the activation signal is still on its way.
const ACTIVE_WAIT: Duration = Duration::from_secs(3);
/// Pause between two bus pumps while waiting for activation.
const ACTIVE_POLL: Duration = Duration::from_millis(50);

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
        ActiveStep::Poll(ACTIVE_POLL.min(ACTIVE_WAIT - elapsed))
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
            eprintln!("flamewm-wayland: logind ReleaseControl failed: {error}");
        }
    }
    eprintln!(
        "flamewm-wayland: init detail=legacy_modeset_retry cause=\"{cause}\" re-exec with SMITHAY_USE_LEGACY=1"
    );
    let error = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env("SMITHAY_USE_LEGACY", "1")
        .exec();
    format!("{cause}; legacy retry exec failed: {error}").into()
}

#[cfg(test)]
mod active_wait_tests {
    use super::{ACTIVE_POLL, ACTIVE_WAIT, ActiveStep, active_wait_step};
    use std::time::Duration;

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
        let near_end = ACTIVE_WAIT - Duration::from_millis(10);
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
