use super::*;

/// Reclaims the DRM device we already hold. Cheap path: the descriptor logind hands back belongs to
/// the same card (`dev_t` matched by the caller), so the existing device, GBM device, EGL stack and
/// compositors are kept and only master and scanout state are re-established.
///
/// Master is re-taken through the device we hold: this smithay version exposes no
/// `ControlDevice::set_master` on `DrmDevice` (E0599), so `activate` on the existing fd is the
/// operation that fails on a revoked descriptor — and that failure is what routes the resume to
/// the rebuild path instead of pretending the device works.
pub(super) fn kept_fd_resume(
    d: &mut Drm,
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
) -> Result<(), Box<dyn Error>> {
    d.device.activate(false)?;
    d.resume_input();
    // Power writes are allowed again: one redraw drains any DPMS wake queued while the seat was away.
    state.request_redraw();
    // A held frame rendered before the session was taken is stale after the compositor reset below.
    d.cancel_all_fence_watches();
    super::commit_errno::reset_refusal_runs();
    super::commit_errno::reset_fence_policy();
    let mut reset_failures = 0u32;
    for out in &mut d.surfaces {
        out.frames.wake(&mut out.flips);
        out.retry_attempts = 0;
        // The CRTC table may have been reset while the session was away: rewrite it on the next paint,
        // and give a previously failed output a fresh attempt.
        out.blue_light = super::gamma::BlueLightLut::default();
        // A client's ramp is rewritten on the next paint too, for an output that is still held.
        out.external_applied = false;
        if let Err(error) = out.compositor.reset_state() {
            reset_failures += 1;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: reset failed on {}: {error}",
                out.output.name()
            );
        }
        // reset_state re-reads the CRTC into the surface's current state but leaves the pending VRR flag
        // as it was, so `compositor.vrr_enabled()` can report a value the hardware does not hold (V16-063
        // item 7). Force VRR off; the next paint re-requests it through the normal decision.
        match out.compositor.use_vrr(false) {
            Ok(()) => {
                out.vrr_enabled = false;
                out.vrr_candidate = false;
                out.vrr_exit_left = 0;
            }
            Err(error) => {
                out.vrr_exit_left = 0;
                out.vrr_enabled = out.compositor.vrr_enabled();
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: vrr reset failed on {}: {error}",
                    out.output.name()
                );
            }
        }
    }
    // A surface whose compositor failed to reset still holds stale state. Leave `paused` set and report it,
    // so the caller takes the full rebuild instead of painting on that state.
    if reset_failures > 0 {
        return Err(format!("{reset_failures} compositor reset(s) failed").into());
    }
    d.paused = false;
    // A hotplug rescan owed while the seat was away runs now that the outputs are ours again.
    if std::mem::take(&mut d.rescan_owed)
        && let Err(error) = scan_connectors(d, state)
    {
        flamewm_api::diag_eprintln!("flamewm-wayland: owed connector rescan failed: {error}");
    }
    // quiesce() clears `retry_scheduled` without removing the timer: a pre-pause retry would fire
    // after resume, clear the flag of a newer timer and spend budget. Remove it here.
    if let Some(token) = d.retry_token.take() {
        d.handle.remove(token);
    }
    d.retry_scheduled = false;
    // A pending kept-fd retry is superseded by this resume: left armed, it would run a second attempt
    // against the device that is now live.
    if let Some(token) = d.kept_fd_token.take() {
        d.handle.remove(token);
    }
    // The session was taken away, so any flip that was in flight is gone and the deadline it
    // consumed says nothing about this one: a resumed startup that never presents gets a fresh,
    // equally bounded one.
    d.first_frame.resume();
    d.arm_first_frame_deadline(drm);
    state.request_full_redraw();
    Ok(())
}

/// Whether a logind `PauseDevice` for `major:minor` is about the scanout GPU this backend drives.
/// Pauses of any other device (input nodes, other cards) leave the outputs alone.
pub(super) fn pauses_scanout(primary_dev: u64, major: u32, minor: u32) -> bool {
    smithay::reexports::rustix::fs::makedev(major, minor) == primary_dev
}

/// A resume logind delivered with a descriptor. Only the primary scanout device is ours; input
/// devices are reopened by libinput through the session's `TakeDevice`.
pub(super) fn resume_device(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    major: u32,
    minor: u32,
    fd: OwnedFd,
) {
    let rdev = match device::device_rdev(&fd) {
        Ok(rdev) => rdev,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: resume {major}:{minor} detail=fstat-failed: {error}"
            );
            // The descriptor cannot be matched to our card, so no rebuild from it. The seat is still
            // paused and nothing else resumes it: schedule the kept-fd resume, which needs no descriptor.
            arm_kept_fd_retry(drm, 1);
            return;
        }
    };
    if rdev != drm.borrow().primary_dev {
        // Not leaked and not dropped silently: logind resumed a device this backend does not own,
        // so the descriptor is simply released here.
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: resume {major}:{minor} detail=not-primary-device released"
        );
        return;
    }
    let kept = {
        let mut d = drm.borrow_mut();
        match kept_fd_resume(&mut d, state, drm) {
            Ok(()) => true,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: resume detail=kept-fd-failed: {error}"
                );
                false
            }
        }
    };
    if kept {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: resume {major}:{minor} detail=kept-fd duplicate-fd-closed"
        );
        stage_line(Stage::Drm, StageStatus::Ok, "resume kept-fd");
        render_all(state, drm);
        return;
    }
    match rebuild(state, drm, fd) {
        Ok(()) => {
            stage_line(Stage::Drm, StageStatus::Ok, "resume rebuilt");
            render_all(state, drm);
        }
        Err(error) => {
            stage_line(Stage::Drm, StageStatus::Fail, "resume rebuilt");
            flamewm_api::diag_eprintln!("flamewm-wayland: device rebuild failed: {error}");
        }
    }
}

/// Builds device, GBM, EGL, renderer and outputs again from the descriptor logind handed back.
///
/// Ordering invariant: the replacement notifier is registered first. The old notifier token is
/// removed, the new one stored and `paused` cleared only after the connector scan succeeds. The
/// device, GBM, renderer and outputs are torn down and swapped before the scan, so a scan failure
/// leaves them rebuilt but empty with `paused` still set (nothing reads them while paused), the
/// old notifier registered, and a retry scheduled that rebuilds everything again from
/// a duplicate of the same descriptor (see `arm_rebuild_retry`).
pub(super) fn rebuild(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    fd: OwnedFd,
) -> Result<(), Box<dyn Error>> {
    match rebuild_attempt(state, drm, &fd) {
        Ok(()) => Ok(()),
        Err(error) => {
            arm_rebuild_retry(drm, fd, 1);
            Err(error)
        }
    }
}

/// One rebuild from `fd`, following the ordering invariant documented on [`rebuild`].
fn rebuild_attempt(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    fd: &OwnedFd,
) -> Result<(), Box<dyn Error>> {
    let fd = DrmDeviceFd::new(DeviceFd::from(fd.try_clone()?));
    let (device, notifier) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd)?;
    // SAFETY: the EGL display is created on the new GBM device and only used by the replacement
    // renderer, which lives exactly as long as the `Drm` that owns it.
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let context = EGLContext::new(&egl)?;
    // SAFETY: single compositor thread; the context is current only here.
    let mut renderer = unsafe { GlowRenderer::new(context)? };
    crate::render::log_gl_renderer(&mut renderer, "drm");
    let formats: Vec<Format> = renderer.dmabuf_formats().into_iter().collect();
    // Clients keep the global, but its default feedback names the old render node and formats.
    crate::dmabuf::refresh_feedback(state, &renderer);

    let mut d = drm.borrow_mut();
    // The notifier is registered before any teardown. The old token is removed only once the scan
    // has succeeded; the outputs and device are swapped earlier and stay empty while `paused`.
    let handle = d.handle.clone();
    let again = Rc::clone(drm);
    let token = handle.insert_source(notifier, move |event, metadata, state| {
        on_drm_event(state, &again, event, metadata.take());
    })?;
    // Teardown order on a device replacement (S8): the offload pool and its render nodes hold GBM clones
    // and logind descriptors of the old device, so they go first. Before this, a rebuild left them alive
    // and the next paint could render through a pool whose cards logind had already revoked.
    // `refresh` in the next active paint rebuilds them from the new device (the signature is reset).
    #[cfg(feature = "multi-gpu")]
    {
        let generation = d.gpu.invalidate();
        d.render_nodes.clear();
        d.surface_signature = 0;
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: multi_gpu teardown detail=device-rebuild generation={generation}"
        );
    }
    // Scanout buffers of the old device have to go before the old GBM device does.
    drop_outputs(&mut d, state);
    d.device = device;
    d.gbm = gbm;
    d.renderer = renderer;
    // The cached offscreen and composite textures belong to the replaced context: drop them.
    crate::colour_pass::drop_cached_targets();
    crate::render::drop_offscreen_cache();
    d.formats = formats;
    if let Err(error) = scan_connectors(&mut d, state) {
        // The replacement notifier goes; the old one keeps its device registered and `paused` stays set.
        handle.remove(token);
        return Err(error);
    }
    // The scan above covers any rescan owed while the seat was away.
    d.rescan_owed = false;
    // The old notifier owns the old device descriptor: it goes only once the replacement holds.
    if let Some(old) = d.drm_event_token.take() {
        handle.remove(old);
    }
    d.set_drm_event_token(token);
    d.paused = false;
    if let Some(pending) = d.retry_token.take() {
        handle.remove(pending);
    }
    d.retry_scheduled = false;
    if let Some(pending) = d.kept_fd_token.take() {
        handle.remove(pending);
    }
    d.resume_input();
    // Power writes are allowed again: one redraw drains any DPMS wake queued while the seat was away.
    state.request_redraw();
    // Leave fullscreen only on outputs that did not come back in the rebuilt set (scan_connectors
    // already does this; the call stays as the rebuild's own contract).
    let live_names: Vec<String> = d.surfaces.iter().map(|out| out.output.name()).collect();
    // Outputs that did not come back are forgotten. The ones that did keep the client's desired power,
    // and the fresh modeset's On is reconciled with it (a client-off output is turned off again).
    // An output missing from the rebuilt set may only have failed this scan (skip_connector), so its
    // power record is kept: forgetting it would light a client-off panel when it returns. A record for
    // a truly unplugged output is harmless (register keeps it, hardware_reset only visits live names).
    for name in &live_names {
        if let Some(apply) = state.output_power.hardware_reset(name) {
            state.output_power.enqueue(vec![apply]);
        }
    }
    reset_fullscreen_on_gone_outputs(state, &live_names);
    // `refresh_feedback` above cleared the stale snapshot and bumped the epoch; now that the new
    // output rung and renderer formats are known, publish the Scanout preference once more.
    refresh_scanout_feedback(&d);
    // Same rule as the kept-fd resume: the session is ours again, so the startup deadline starts over.
    d.first_frame.resume();
    d.arm_first_frame_deadline(drm);
    state.request_full_redraw();
    Ok(())
}

/// Schedules the next rebuild after `failed` failed attempts, on the same delays as the kept-fd resume.
/// The descriptor travels with the timer so the retry rebuilds from it again. Past the bounded schedule
/// the retry keeps the idle delay while the session is active, so the display does not stay paused until
/// a VT switch. If the timer cannot be armed the descriptor is released and the chain ends: the next
/// logind event retries (`ActivateSession` runs the kept-fd resume, a Resume brings a new descriptor).
fn arm_rebuild_retry(drm: &Rc<RefCell<Drm>>, fd: OwnedFd, failed: u32) {
    let handle = {
        let mut d = drm.borrow_mut();
        d.retry_scheduled = false;
        if let Some(token) = d.retry_token.take() {
            d.handle.remove(token);
        }
        d.handle.clone()
    };
    if failed == KEPT_FD_RESUME_ATTEMPTS {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: ERROR device rebuild failed {failed} times; retrying every \
             {KEPT_FD_IDLE_RETRY_MS}ms while the session is active"
        );
        stage_line(Stage::Drm, StageStatus::Fail, "rebuild_exhausted");
    }
    let (delay, failed) = next_retry_step(failed);
    let mut held = Some(fd);
    let again = Rc::clone(drm);
    match handle.insert_source(Timer::from_duration(delay), move |_, (), state| {
        if let Some(fd) = held.take() {
            on_rebuild_retry(state, &again, fd, failed);
        }
        TimeoutAction::Drop
    }) {
        Ok(token) => {
            let mut d = drm.borrow_mut();
            d.retry_token = Some(token);
            d.retry_scheduled = true;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: device rebuild retry in {}ms detail=attempt={}",
                delay.as_millis(),
                failed + 1
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: device rebuild retry could not be armed: {error}; \
                 the next logind event retries"
            );
            stage_line(Stage::Drm, StageStatus::Fail, "rebuild_retry_unarmed");
        }
    }
}

/// One scheduled rebuild. It acts only while the device is still paused and our session is active:
/// a `ResumeDevice` that already rebuilt is left alone, and a session logind took away is not touched.
fn on_rebuild_retry(state: &mut State, drm: &Rc<RefCell<Drm>>, fd: OwnedFd, failed: u32) {
    let attempt = failed + 1;
    {
        let mut d = drm.borrow_mut();
        d.retry_scheduled = false;
        d.retry_token = None;
        if !d.paused {
            return;
        }
        if !d.session.is_active() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: device rebuild retry attempt={attempt} skipped: session not active"
            );
            return;
        }
    }
    match rebuild_attempt(state, drm, &fd) {
        Ok(()) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: resume rebuilt detail=retry attempt={attempt}"
            );
            stage_line(Stage::Drm, StageStatus::Ok, "resume rebuilt");
            render_all(state, drm);
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: device rebuild retry attempt={attempt} failed: {error}"
            );
            arm_rebuild_retry(drm, fd, attempt);
        }
    }
}
