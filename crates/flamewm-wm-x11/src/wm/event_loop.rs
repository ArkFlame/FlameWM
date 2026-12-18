//! Wm event pump drain, wait timeout, and the run loop with hook.
use super::*;

/// Wait timeout for the reactor: `None` (block until an event) when no display
/// transaction is pending, otherwise the time left until its revert deadline.
pub(crate) fn next_wait_timeout(
    now_ms: u64,
    deadline_ms: Option<u64>,
) -> Option<std::time::Duration> {
    deadline_ms.map(|deadline| std::time::Duration::from_millis(deadline.saturating_sub(now_ms)))
}

/// Drains buffered X events through the coalescing pump, dispatching each one,
/// then records the batch size. Native resize commits are counted by the
/// configure pacer in `effects.rs`, not by the number of dispatched events.
pub(super) fn drain_pumped_events(
    wm: &mut Wm<'_, RustConnection>,
    pump: &mut WmEventPump,
    conn: &RustConnection,
) -> Result<usize, AnyError> {
    let mut batch: usize = 0;
    while let Some(pumped) = pump.next(conn).map_err(any_conn_err)? {
        resize_counters().record_received(pumped.received as u64);
        resize_counters().record_coalesced(pumped.coalesced as u64);
        batch += 1;
        {
            let _guard = flamewm_profiler::start("wm.resize.motion.drain");
            wm.probe_event_dispatch(&pumped.event, pumped.received);
            wm.handle_event(pumped.event)?;
        }
    }
    if batch > resize_counters().max_batch() {
        resize_counters().set_max_batch(batch);
    }
    // One client-list publish per batch: manage/unmanage only mark it dirty, so a mass
    // teardown pays a single root QueryTree instead of one per destroyed window.
    wm.flush_client_list_publish()?;
    Ok(batch)
}

pub(crate) fn run_with_hook<F>(
    config: WmConfig,
    catalog: &std::sync::Arc<flamewm_applications::ApplicationCatalog>,
    reactor: &Rc<RefCell<flamewm_reactor::Reactor>>,
    icon_service: Rc<RefCell<flamewm_integrations_linux::icon_service::IconService>>,
    mut hook: F,
) -> Result<(), AnyError>
where
    F: FnMut(
        &mut Wm<'_, RustConnection>,
        &Rc<RustConnection>,
        usize,
        WmChangeSet,
    ) -> Result<Option<std::time::Duration>, AnyError>,
{
    use std::os::fd::AsRawFd;
    let (conn, screen_num) = x11rb::connect(None).map_err(|error| {
        crate::startup_failure::startup_stage(
            "connect",
            crate::startup_failure::connect_cause(&error.to_string()),
        )
    })?;
    let conn = Rc::new(conn);
    crate::startup_failure::mark_startup_stage("connect");
    // Dropped on every return from this function (exit, `?` error, unwind): restores identity.
    // Resolve the server-reported screen once with checked lookup: a malformed
    // screen number must become a typed startup error, not an indexing panic.
    let setup = conn.setup();
    let Some(screen) = setup.roots.get(screen_num) else {
        return Err(crate::startup_failure::startup_stage(
            "connect",
            format!("X server reported no screen {screen_num}"),
        ));
    };
    let root = screen.root;
    let _zoom_reset = crate::zoom_transform::ResetOnExit::new(Rc::clone(&conn), root);
    let _gamma_reset = crate::blue_light::GammaResetOnExit::new(Rc::clone(&conn), root);
    become_wm(conn.as_ref(), screen)
        .map_err(|error| crate::startup_failure::startup_stage("become-wm", error))?;
    if let Err(error) = flamewm_clipboard::spawn_keeper(None) {
        eprintln!("flamewm: clipboard keeper unavailable: {error}");
    }

    let mut wm = Wm::new(
        conn.as_ref(),
        screen_num,
        config,
        std::sync::Arc::clone(catalog),
        icon_service,
    )
    .map_err(|error| crate::startup_failure::startup_stage("become-wm", error))?;
    crate::startup_failure::mark_startup_stage("become-wm");
    wm.publish_desktop_state()?;
    wm.scan_existing()
        .map_err(|error| crate::startup_failure::startup_stage("scan", error))?;
    crate::startup_failure::mark_startup_stage("scan");
    if let Err(error) = wm.select_raw_keys() {
        eprintln!("flamewm: raw escape-key feed unavailable: {error}");
    }
    conn.flush()?;

    // X fd source: borrowed fd wakes dispatch; buffered drain happens below.
    // The connection outlives the registration; calloop never owns the fd.
    let x_fd = conn.stream().as_raw_fd();
    let _x_token = reactor.borrow_mut().register_raw_fd_with_action(
        x_fd,
        calloop::Interest::READ,
        |_, _| flamewm_reactor::FdAction::Continue,
    )?;
    if let Err(error) = crate::window_config::watch_rules(reactor, Rc::clone(&wm.window_config)) {
        eprintln!("flamewm: window rules hot reload unavailable: {error}");
    }
    loop {
        // Buffered drain before block: one pump collapses contiguous
        // same event+child MotionNotify; order vs Button/Key/Configure/
        // Property/Enter/Leave/ClientMessage/Expose is preserved.
        let mut pump = WmEventPump::new();
        drain_pumped_events(&mut wm, &mut pump, conn.as_ref())?;
        // Batch boundary: a bare-Super tap completes only after its autorepeat
        // partner (same timestamp) had the chance to cancel it.
        wm.commit_super_tap();
        let edge_sample = wm.tick_edge_drag(None, 0)?;
        wm.tick_hot_corner()?;
        wm.tick_shake_locate();
        // Drain once per reactor turn: semantic owners marked facets above;
        // the hook flushes them to snapshots/signals exactly once.
        // One clock read serves the whole post-drain block.
        let turn_now = std::time::Instant::now();
        wm.expire_pings(turn_now);
        let changes = wm.take_changes();
        wm.pump_transitions(turn_now)?;
        wm.flush_deferred_chrome(turn_now)?;
        wm.flush_deferred_resize(turn_now)?;
        wm.window_config.borrow_mut().flush_due(turn_now);
        // INTERNAL: dev-only live outline tuning; remove or keep behind the env gate.
        wm.poll_outline_tune()?;
        // XRes answers are accepted here so the hook's resource emit sees them this turn. The emit
        // diffs its content on every hook call, so no separate dirty bit exists to set.
        wm.xres.drain();
        let wait = hook(&mut wm, &conn, screen_num, changes)?;
        let drained = drain_pumped_events(&mut wm, &mut pump, conn.as_ref())?;
        wm.commit_super_tap();
        wm.tick_edge_drag(edge_sample, drained)?;
        // After the drain: an effect begun by a drained event (e.g. try_start_open) must cap the wait.
        let wait = wm.transition_wait(wait);
        let wait = wm.deferred_chrome_wait(wait);
        let wait = wm.resize_deferred_wait(wait);
        // One clock read for every deadline cap below instead of one per owner.
        let now = std::time::Instant::now();
        let wait = hot_corner::hot_corner_wait(wm.hot_corner.deadline, now, wait);
        let wait = hot_corner::hot_corner_wait(wm.shake_locate.deadline(), now, wait);
        let wait = drag_edge_wait(wm.edge_drag, wm.mouse_workspace_cooldowns, now, wait);
        let wait = wm.window_config.borrow().cap_wait(now, wait);
        let wait = wm.xres.cap_wait(wait);
        emit_resize_summary();
        emit_move_summary();
        // A deferred client-list publish requested after the last drain (edge-drag or workspace
        // ticks) must reach the root before this turn blocks, so nothing is stale across the wait.
        wm.flush_client_list_publish()?;
        // Flush once per reactor turn.
        conn.flush()?;
        // Blocking wait: woken by X, provider, audio, or profiler sources.
        reactor.borrow_mut().dispatch(wait)?;
        // The control reply is sent by the reactor callback before it returns.
        // Exit successfully on the following turn so the session supervisor
        // can stop and reap its managed dependents. request_session_logout()
        // already recorded the deliberate-logout marker for the session wrapper.
        if flamewm_x11_desktop::take_session_logout_request() {
            wm.window_config.borrow_mut().flush_now();
            return Ok(());
        }
        wm.drain_catalog_icon_results();
        wm.refresh_titlebar_backdrop()?;
    }
}
