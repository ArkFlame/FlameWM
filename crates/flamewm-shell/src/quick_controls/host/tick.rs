use super::*;

/// Sends any audio drag value held by the write gate before the popup state it belongs to ends.
fn flush_audio_drag(state: &std::rc::Rc<std::cell::RefCell<HostState>>) {
    let mut guard = state.borrow_mut();
    let guard = &mut *guard;
    audio_drag_flush(&mut guard.snapshot, guard.dispatcher.as_ref());
    guard.snapshot.audio_drag_slot = None;
    reset_audio_drag_projection();
}

/// Stops Bluetooth discovery before the popup state that started it ends, so a
/// tick-initiated close cannot leave a discovery session running headless.
fn stop_bt_discovery(state: &std::rc::Rc<std::cell::RefCell<HostState>>) {
    let mut guard = state.borrow_mut();
    let guard = &mut *guard;
    stop_bluetooth_discovery(&mut guard.snapshot, guard.dispatcher.as_ref());
}

/// Cancel a live credential request when its owning popup is dismissed.
fn cancel_open_password(state: &std::rc::Rc<std::cell::RefCell<HostState>>) {
    let mut guard = state.borrow_mut();
    let guard = &mut *guard;
    if guard.surfaces.open == Some(QuickControlKind::Network) {
        sync_network_secret(&mut guard.snapshot);
        if guard.snapshot.network_secret_request.is_some()
            && guard.snapshot.network_secret_submit_id.is_none()
        {
            guard.surfaces.password_dismissed = guard.snapshot.network_secret_request;
            helper_events::cancel_network_secret(&mut guard.snapshot, guard.dispatcher.as_ref());
        }
    }
}

/// Tick: drain queued parent commands; OPEN closes the current helper
/// popup then projects/fits/shows/grabs; CLOSE closes; SHUTDOWN stops.
pub(crate) fn tick_host(
    runtime: &mut SurfaceRuntime,
    state: &std::rc::Rc<std::cell::RefCell<HostState>>,
) -> Result<(), flamewm_ui_x11::UiBackendError> {
    // OPEN coalesces to the newest before the drain.
    {
        let mut guard = state.borrow_mut();
        let mut pending = core::mem::take(&mut guard.queue);
        guard.queue = coalesce_commands(&mut pending);
    }
    loop {
        let command = state.borrow_mut().queue.pop_front();
        let Some(command) = command else {
            break;
        };
        let open_before = state.borrow().surfaces.open;
        match command {
            Command::Shutdown => {
                cancel_open_password(state);
                // Leave the open surface for the owning shutdown transaction
                // below so close/ungrab/unmap/flush failures are observable.
                flush_audio_drag(state);
                stop_bt_discovery(state);
                state.borrow_mut().shutdown = true;
            }
            Command::Close => {
                cancel_open_password(state);
                flush_audio_drag(state);
                stop_bt_discovery(state);
                let mut guard = state.borrow_mut();
                guard.surfaces.close(runtime);
                guard.active_sequence = None;
            }
            Command::CloseSession(sequence) => {
                let matches = close_matches_active(state.borrow().active_sequence, sequence);
                if matches {
                    cancel_open_password(state);
                    flush_audio_drag(state);
                    stop_bt_discovery(state);
                    let mut guard = state.borrow_mut();
                    guard.surfaces.close(runtime);
                    guard.active_sequence = None;
                }
            }
            Command::Weather(feed) => {
                let mut guard = state.borrow_mut();
                guard.snapshot.apply_weather_feed(feed);
                if guard.surfaces.open == Some(QuickControlKind::Weather) {
                    guard.system_reprojection_pending = true;
                }
            }
            Command::Open(request) => {
                {
                    let mut guard = state.borrow_mut();
                    if !accept_scoped_open(&mut guard.latest_sequence, request.scope.as_ref()) {
                        send_open_result(scoped_result(request.scope.as_ref(), false, false));
                        continue;
                    }
                }
                // Live settings arrive on the signal FD as full snapshot payloads; opening
                // consumes the already-applied snapshot and never waits on a control call.
                let settings_refresh = Duration::ZERO;
                // The previous popup's held drag value goes out before it closes.
                cancel_open_password(state);
                flush_audio_drag(state);
                let mut guard = state.borrow_mut();
                let guard = &mut *guard;
                // One helper popup at a time: close the current one first,
                // timing the real close turn for the slow-open line.
                stop_bluetooth_discovery(&mut guard.snapshot, guard.dispatcher.as_ref());
                let close_start = std::time::Instant::now();
                guard.surfaces.close(runtime);
                let close_elapsed = close_start.elapsed();
                // The calendar opens on today's month, as the reference clock view rebuilds it
                // on each open. The state outlives the popup, so a browsed month must not carry.
                if request.kind == QuickControlKind::Calendar {
                    guard.snapshot.calendar =
                        crate::calendar::CalendarState::for_today(crate::projection::local_date());
                }
                if let Err(error) = open_request(
                    runtime,
                    &mut guard.surfaces,
                    &mut guard.snapshot,
                    &mut guard.audio_icons,
                    &request,
                    close_elapsed,
                    settings_refresh,
                ) {
                    flamewm_api::diag_eprintln!("flamewm-quick-control: open refused: {error}");
                    send_open_result(scoped_result(
                        request.scope.as_ref(),
                        false,
                        error.rolled_back,
                    ));
                } else {
                    if request.kind == QuickControlKind::Network {
                        guard.surfaces.network_work_area = Some(request.work_area);
                    }
                    guard.active_sequence = request.scope.as_ref().map(|scope| scope.sequence);
                    send_open_result(scoped_result(request.scope.as_ref(), true, false));
                    // OPEN already projected the current snapshot; consume a
                    // signal queued before this turn without a second pass.
                    guard.system_reprojection_pending = false;
                }
            }
        }
        let guard = state.borrow();
        battery_menu_edge(
            open_before,
            guard.surfaces.open,
            &guard.snapshot,
            guard.dispatcher.as_ref(),
        );
    }
    {
        let mut guard = state.borrow_mut();
        let changed = guard.snapshot.weather_search.poll();
        if changed && guard.surfaces.open == Some(QuickControlKind::Weather) {
            guard.system_reprojection_pending = true;
        }
    }
    // A drag value is not in the confirmed snapshot yet: reproject when the pending
    // percent changes so the thumb follows the pointer instead of the backend ack.
    {
        let guard = state.borrow();
        if guard.surfaces.open == Some(QuickControlKind::Audio)
            && audio_drag_reprojection_needed(&guard.snapshot)
        {
            drop(guard);
            state.borrow_mut().system_reprojection_pending = true;
        }
    }
    {
        let mut guard = state.borrow_mut();
        let guard = &mut *guard;
        sync_network_secret(&mut guard.snapshot);
        sync_password_dialog(
            runtime,
            &mut guard.surfaces,
            &guard.snapshot,
            guard.system_reprojection_pending,
        );
    }
    // Wi-Fi Tab/Up/Down, power Tab and audio focus moves change only a focus ring: repaint those
    // outlines. A pending full reprojection below already draws the ring, so it takes the flag.
    let focus_only = {
        let mut guard = state.borrow_mut();
        let pending = std::mem::take(&mut guard.focus_pending_flag);
        match guard.surfaces.open {
            Some(
                kind @ (QuickControlKind::Network
                | QuickControlKind::Battery
                | QuickControlKind::Audio),
            ) if pending && !guard.system_reprojection_pending => {
                guard.surfaces.handle(kind).map(|surface| {
                    let focus = match kind {
                        QuickControlKind::Network => guard.snapshot.network_focus,
                        QuickControlKind::Battery => guard.snapshot.power_focus,
                        _ => guard.snapshot.audio_focus_slot,
                    };
                    let rows = if kind == QuickControlKind::Audio {
                        audio_row_count(&guard.snapshot)
                    } else {
                        0
                    };
                    (surface, kind, focus, rows)
                })
            }
            _ => None,
        }
    };
    if let Some((surface, kind, focus, audio_rows)) = focus_only {
        runtime.with_document(surface, |document| match kind {
            QuickControlKind::Network => crate::projection::project_network_focus(document, focus),
            QuickControlKind::Battery => project_power_focus(document, focus),
            _ => crate::projection::project_audio_focus(document, focus, audio_rows),
        })?;
        runtime.redraw(surface)?;
    }
    let pending = {
        let mut guard = state.borrow_mut();
        if guard.system_reprojection_pending {
            guard.system_reprojection_pending = false;
            guard
                .surfaces
                .open
                .and_then(|kind| guard.surfaces.handle(kind).map(|surface| (surface, kind)))
        } else {
            None
        }
    };
    if let Some((surface, kind)) = pending {
        let probe_start = std::time::Instant::now();
        // Project from the live snapshot: a reprojection needs no copy of the whole
        // quick-control state, and the borrow ends before the redraw.
        {
            let mut guard = state.borrow_mut();
            let guard = &mut *guard;
            project_snapshot(
                runtime,
                surface,
                &guard.snapshot,
                &mut guard.audio_icons,
                kind,
            )
            .map_err(UiBackendError::Document)?;
        }
        let projected = probe_start.elapsed();
        runtime.redraw(surface)?;
        if host_debug_enabled() {
            let ingress = R2_INGRESS.with(std::cell::Cell::take);
            flamewm_api::diag_eprintln!(
                "r2 present t_us={} project_us={} redraw_us={} ingress_to_present_us={}",
                r2_now_us(),
                projected.as_micros(),
                probe_start.elapsed().saturating_sub(projected).as_micros(),
                ingress.map_or(-1, |t| t.elapsed().as_micros() as i128),
            );
        }
    }
    Ok(())
}

/// Battery menu open/close edges send the typed `BatteryMenuOpened`/`Closed`
/// action through the existing dispatcher; those bound the CPU sampling.
pub(crate) fn battery_menu_edge(
    before: Option<QuickControlKind>,
    after: Option<QuickControlKind>,
    snapshot: &QuickControlSnapshot,
    dispatcher: Option<&Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    let was_open = before == Some(QuickControlKind::Battery);
    let is_open = after == Some(QuickControlKind::Battery);
    if was_open != is_open {
        let request = crate::taskbar::status::battery::menu_action(&snapshot.system, is_open);
        crate::control_actions::enqueue_action(dispatcher, request);
    }
}

/// True only when the open popup reads a domain that actually differs between the two
/// snapshots. Callers compare before overwriting the cached snapshot: a battery sample or a
/// network signal must not reproject an open audio popup, and the calendar/weather popups read
/// nothing from the system snapshot, so they never reproject on a system signal. The deep
/// compares of the audio/network vectors cost one pass per signal only while that popup is open,
/// which is far cheaper than a full project plus X redraw of the popup document.
pub(crate) fn system_reprojection_needed(
    kind: QuickControlKind,
    before: &flamewm_api::system::SystemSnapshot,
    after: &flamewm_api::system::SystemSnapshot,
) -> bool {
    match kind {
        QuickControlKind::Audio => before.audio != after.audio,
        QuickControlKind::Network => before.network != after.network,
        QuickControlKind::Bluetooth => before.bluetooth != after.bluetooth,
        // The battery menu embeds the power-profile and brightness rows, so all three
        // domains are projected there.
        QuickControlKind::Battery => {
            before.power != after.power
                || before.power_profiles != after.power_profiles
                || before.brightness != after.brightness
        }
        QuickControlKind::Calendar | QuickControlKind::Weather => false,
    }
}

pub(crate) fn apply_system_snapshot(
    snapshot: &mut QuickControlSnapshot,
    system: flamewm_api::system::SystemSnapshot,
) -> bool {
    // A bump of the provider revision already says the content changed: skip the deep compare
    // of every audio/network/media field. Only an unbumped push pays for the equality check.
    if snapshot.system.revision != system.revision {
        if snapshot.system.network.generation != system.network.generation {
            snapshot.network_forget_confirmation = None;
        }
        snapshot.bluetooth_forget_confirmation = None;
        // A held audio drag value is keyed by the helper/server identity, not by the
        // volume it writes: an ack of an earlier drag write shares the identity and
        // must keep the newest held value, or the final pointer position is lost.
        // Only a restarted helper or server invalidates the pending target.
        if snapshot.system.audio.generation != system.audio.generation
            || snapshot.system.audio.server_generation != system.audio.server_generation
        {
            snapshot.audio_drag_pending = None;
            snapshot.audio_drag_slot = None;
            reset_audio_drag_projection();
        }
        if system.bluetooth.discovering {
            snapshot.bluetooth_discovery_requested = false;
        }
        snapshot.system = std::rc::Rc::new(system);
        return true;
    }
    if *snapshot.system == system {
        return false;
    }
    if snapshot.system.network.generation != system.network.generation {
        snapshot.network_forget_confirmation = None;
    }
    snapshot.bluetooth_forget_confirmation = None;
    if snapshot.system.audio.generation != system.audio.generation
        || snapshot.system.audio.server_generation != system.audio.server_generation
    {
        snapshot.audio_drag_pending = None;
        snapshot.audio_drag_slot = None;
        reset_audio_drag_projection();
    }
    if system.bluetooth.discovering {
        snapshot.bluetooth_discovery_requested = false;
    }
    snapshot.system = std::rc::Rc::new(system);
    true
}
