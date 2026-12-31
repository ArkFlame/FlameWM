//! `Service` lifecycle: bus connection, one bus turn per loop wake, and the post-dispatch hooks.

use super::settings::{output_scale_to_apply, scale_or_default, valid_shell_scales_at};
use super::*;
use flamewm_api::clipboard::ClipboardRequest;
use flamewm_api::resource_status::StatusPublisher;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

/// Upper bound on `on_ready` passes per bus turn. Each pass already visits at most
/// `MAX_DISPATCH_PER_TURN` messages.
const MAX_BUS_PASSES_PER_TURN: usize = 8;
/// Wall-clock budget for one bus turn, so the compositor thread returns to rendering and input.
const BUS_TURN_BUDGET: Duration = Duration::from_millis(4);
/// How often `after_dispatch` may stat the settings file for a saved output scale. Pointer motion
/// dispatches many times per second; a saved scale still lands within this window.
const SCALE_CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// Bound on audio snapshots queued between drains. Each entry is a complete snapshot, so the
/// newest supersedes the older ones; the cap keeps a stalled drain from growing the queue.
const AUDIO_QUEUE_CAP: usize = 32;
/// Reconnect backoff after the bus closes the compositor's connection: starts at the minimum,
/// doubles on each failed attempt and stops at the cap.
const BUS_RETRY_MIN_MS: u64 = 250;
const BUS_RETRY_MAX_MS: u64 = 5_000;

/// The delay after a failed reconnect attempt, given the delay that just failed.
#[must_use]
fn next_bus_backoff_ms(current_ms: u64) -> u64 {
    current_ms
        .saturating_mul(2)
        .clamp(BUS_RETRY_MIN_MS, BUS_RETRY_MAX_MS)
}

/// Output-scale parse shared with its worker. `done` keeps the newest finished parse with the
/// settings stamp it read, so repeated checks of an unchanged file reuse it instead of re-parsing.
#[derive(Default)]
pub(super) struct ScaleParse {
    busy: Option<std::time::SystemTime>,
    done: Option<(std::time::SystemTime, Option<BTreeMap<String, u16>>)>,
}

/// Runs `pass` until it reports no traffic, or until `max_passes` or `budget` is spent. Returns
/// `(busy, capped)`; `capped` means work may remain and the caller must rely on its wake source.
fn drain_bus_passes(
    mut pass: impl FnMut() -> usize,
    elapsed: impl Fn() -> Duration,
    max_passes: usize,
    budget: Duration,
) -> (bool, bool) {
    let mut busy = false;
    for _ in 0..max_passes {
        if pass() == 0 {
            return (busy, false);
        }
        busy = true;
        if elapsed() >= budget {
            return (busy, true);
        }
    }
    (busy, true)
}

/// Wakes the compositor loop when the runner stores a status change. `install` inserts the source; its
/// callback does nothing because `after_dispatch` runs after every wake and performs the sync.
pub(super) fn status_wake(
    publisher: &StatusPublisher,
) -> Option<smithay::reexports::calloop::ping::PingSource> {
    match smithay::reexports::calloop::ping::make_ping() {
        Ok((ping, source)) => {
            publisher.set_waker(move || ping.ping());
            Some(source)
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: resource status wake unavailable: {error:?}"
            );
            None
        }
    }
}

/// Identity of a bus watch: its fd, the events it waits for, and the connection generation.
pub(super) type BusWatchKey = (i32, FdEvents, u64);

/// Keeps one loop source on a bus watch. The source is swapped when the bus drops (its fd is released
/// and the dormant stand-in takes over), when it reconnects (a reused fd number is told apart by the
/// generation), or when its writability changes. `drain` runs on every readiness wake of that source.
pub(super) fn refresh_bus_source(
    state: &State,
    slot: &std::cell::Cell<Option<(BusWatchKey, RegistrationToken)>>,
    key: BusWatchKey,
    drain: fn(&Service),
    label: &str,
) {
    let registered = slot.get();
    if registered.is_some_and(|(current, _)| current == key) {
        return;
    }
    if let Some((_, token)) = registered {
        state.loop_handle.remove(token);
        slot.set(None);
    }
    let (fd, events, _) = key;
    let interest = match (
        events.contains(FdEvents::READABLE),
        events.contains(FdEvents::WRITABLE),
    ) {
        (true, true) => Interest::BOTH,
        (false, true) => Interest::WRITE,
        _ => Interest::READ,
    };
    let source = Generic::new(flamewm_reactor::BorrowedRawFd(fd), interest, Mode::Level);
    match state.loop_handle.insert_source(source, move |_, _, state| {
        if let Some(service) = state.control.clone() {
            drain(&service);
        }
        Ok(PostAction::Continue)
    }) {
        Ok(token) => slot.set(Some((key, token))),
        Err(error) => flamewm_api::diag_eprintln!("flamewm-wayland: {label} failed: {error}"),
    }
}

impl Service {
    /// Connects to the session bus, owns `com.arkflame.FlameWM1` and starts the platform host.
    pub fn connect(
        state: &State,
        status_publisher: Option<StatusPublisher>,
    ) -> Result<Self, Box<dyn Error>> {
        let server = ControlServer::connect_session().map_err(|error| format!("{error}"))?;
        let server = match status_publisher {
            Some(publisher) => server.with_resource_status(publisher),
            None => server,
        };
        let commands = Rc::new(RefCell::new(Vec::new()));
        let discovered = match flamewm_applications::ApplicationCatalog::discover() {
            Ok(catalog) => Some(catalog),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: application catalog unavailable: {error}"
                );
                None
            }
        };
        // Window app ids canonicalise against the catalog the launcher pins from; an unavailable
        // catalog leaves every id as its class, lowercased, as X11 does without a match.
        let catalog = discovered.clone().unwrap_or_default();
        let mirror = Rc::new(RefCell::new(build_mirror(state, &catalog, 1, Vec::new())));
        let engine = WaylandDesktop {
            mirror: Rc::clone(&mirror),
            commands: Rc::clone(&commands),
            staged_shortcuts: RefCell::new(None),
            pending_arrangement: RefCell::new(None),
            next_display_transaction: Cell::new(1),
        };
        // Read the panel backlight before the host starts so the shell bootstrap already carries
        // the current level: its first OSD observation is a baseline, not a card.
        let backlight = Rc::new(RefCell::new(BacklightProvider::connect()));
        let output_brightness_writes: Rc<
            RefCell<Vec<flamewm_api::system::OutputBrightnessAction>>,
        > = Rc::default();
        // Same owner the X11 runtime uses. A missing bus is an `Unavailable` slot, not an error.
        let network = Rc::new(RefCell::new(
            NetworkManagerSlot::connect().map_err(|error| format!("{error}"))?,
        ));
        network
            .borrow_mut()
            .start()
            .map_err(|error| format!("NetworkManager start failed: {error}"))?;
        // Same shared facade the X11 runtime drives; an absent bus hides the row, never fabricates devices.
        let bluetooth = Rc::new(RefCell::new(
            BluetoothDeviceControl::connect().map_err(|error| format!("{error}"))?,
        ));
        // `UPower` on the system bus, started as the X11 runtime starts it. Its battery and lid state
        // join the sysfs battery through `merge_power`; an absent bus degrades inside the provider.
        let mut power = PowerProvider::connect().map_err(|error| format!("{error}"))?;
        power.start();
        let audio_updates = Arc::new(Mutex::new(Vec::new()));
        let audio_link = match smithay::reexports::calloop::ping::make_ping() {
            Ok((ping, source)) => {
                let queue = Arc::clone(&audio_updates);
                let wake = ping.clone();
                match AudioHelper::connect(move |snapshot| {
                    if let Ok(mut pending) = queue.lock() {
                        if pending.len() >= AUDIO_QUEUE_CAP {
                            // Drop the oldest full snapshots; the newest state is what matters.
                            let excess = pending.len() - AUDIO_QUEUE_CAP;
                            pending.drain(..=excess);
                        }
                        pending.push(snapshot);
                    }
                    // Wake the compositor's loop; no polling thread and no busy turn.
                    wake.ping();
                }) {
                    Ok(helper) => Some((Rc::new(helper), ping, source)),
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: audio helper unavailable: {error}"
                        );
                        None
                    }
                }
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: audio wake source unavailable: {error:?}"
                );
                None
            }
        };
        // Greeter mode (`--greeter`) starts no user settings work: the host keeps product defaults.
        let mut host = PlatformHost::new(engine, settings_path())
            .with_greeter_mode(crate::greeter::is_active());
        if let Some(discovered) = &discovered {
            let _ = host.replace_applications(discovered.all());
        }
        host.system_mut()
            .update_brightness(backlight.borrow_mut().snapshot());
        // Audio that cannot be reached is published as `Unavailable`, so the shell shows the
        // absence instead of an empty device list that looks like a working system.
        match &audio_link {
            Some((helper, _, _)) => {
                // Best effort: one eager request so the first volume key steps from a real snapshot.
                if let Err(error) = helper.request_snapshot() {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: audio snapshot request failed: {error}"
                    );
                    mark_audio_unavailable(&mut host);
                }
            }
            None => mark_audio_unavailable(&mut host),
        }
        let backlight_for_actions = Rc::clone(&backlight);
        let output_brightness_for_actions = Rc::clone(&output_brightness_writes);
        let network_for_actions = Rc::clone(&network);
        let bluetooth_for_actions = Rc::clone(&bluetooth);
        let audio_for_actions = audio_link.as_ref().map(|(helper, _, _)| Rc::clone(helper));
        host.set_system_action_handler(Box::new(move |action, snapshot| match action {
            // The level lives in `State`: queue it, and `turn` applies it with the compositor.
            SystemAction::SetOutputBrightness(action) => {
                output_brightness_for_actions.borrow_mut().push(action);
                Ok(())
            }
            // Queued like the media keys: a blocking logind call here stalled the loop for its timeout.
            SystemAction::SetBrightness(action) => backlight_for_actions
                .borrow_mut()
                .set_percent_queued(action.percent, action.generation),
            SystemAction::SetVolume(action) => audio_for_actions.as_ref().map_or_else(
                || {
                    Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "audio helper is unavailable",
                    ))
                },
                |pulse| pulse.set_volume(action),
            ),
            SystemAction::SetMute(action) => audio_for_actions.as_ref().map_or_else(
                || {
                    Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "audio helper is unavailable",
                    ))
                },
                |pulse| pulse.set_mute(action),
            ),
            SystemAction::SetDefaultOutput(action) => audio_for_actions.as_ref().map_or_else(
                || {
                    Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "audio helper is unavailable",
                    ))
                },
                |pulse| pulse.set_default_output(action),
            ),
            SystemAction::SetDefaultInput(action) => audio_for_actions.as_ref().map_or_else(
                || {
                    Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "audio helper is unavailable",
                    ))
                },
                |pulse| pulse.set_default_input(action),
            ),
            SystemAction::SetWifiEnabled(_)
            | SystemAction::ConnectKnown { .. }
            | SystemAction::ConnectWifi { .. }
            | SystemAction::JoinHiddenWifi { .. }
            | SystemAction::SubmitNetworkSecret { .. }
            | SystemAction::CancelNetworkSecret { .. }
            | SystemAction::Disconnect
            | SystemAction::Scan
            | SystemAction::VpnConnection(_)
            | SystemAction::ForgetWifiProfile { .. }
            | SystemAction::SetWifiProfileAutoconnect { .. } => {
                network_action(&network_for_actions, action, &snapshot)
            }
            SystemAction::BluetoothDevice(action) => {
                bluetooth_for_actions.borrow().perform_action(&action)
            }
            SystemAction::SetBluetoothPowered { powered } => {
                bluetooth_for_actions.borrow().set_powered(powered)
            }
            SystemAction::SetBluetoothDiscovering { discovering } => bluetooth_for_actions
                .borrow()
                .set_discovering(discovering)
                .map(|_| ()),
            _ => Err(FlameError::unsupported(
                "the Wayland compositor does not integrate media providers yet",
            )),
        }));
        // The compositor draws the desktop rubber band itself; advertised as desktop.marquee-overlay.
        host.set_marquee_overlay(crate::marquee::enabled());
        host.start()
            .map_err(|error| format!("platform host start failed: {error}"))?;
        // Without this the compositor keeps its compiled-in defaults, so a hotkey rebind saved in
        // Settings would be lost on the next start. X11 commits the same set from its runtime.
        match host.commit_startup_shortcuts() {
            Ok(()) => {}
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: startup shortcuts were not applied: {error}"
            ),
        }
        // The helper's snapshots wake the loop through this source. Losing it only delays audio
        // updates to the next bus turn; startup never depends on the helper being installed.
        let audio_ping = audio_link.as_ref().map(|(_, ping, _)| ping.clone());
        if let Some((_, _, source)) = audio_link {
            let inserted = state.loop_handle.insert_source(source, |(), (), state| {
                if let Some(service) = state.control.clone() {
                    service.drain_audio();
                }
            });
            if let Err(error) = inserted {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: audio wake source was not installed: {error}"
                );
            }
        }
        // Reconnect attempts run on a worker and wake the loop through this source. Without it a lost
        // bus could never be re-adopted, so a failure here fails the service start instead.
        let (bus_ping, bus_wake) = smithay::reexports::calloop::ping::make_ping()
            .map_err(|error| format!("control bus wake unavailable: {error}"))?;
        state
            .loop_handle
            .insert_source(bus_wake, |(), (), state| {
                if let Some(service) = state.control.clone() {
                    service.finish_bus_reconnect(state);
                }
            })
            .map_err(|error| format!("control bus wake source not installed: {error}"))?;
        Ok(Self {
            server,
            host: RefCell::new(host),
            mirror,
            catalog,
            commands,
            published: RefCell::new(Vec::new()),
            published_workspaces: RefCell::new(None),
            published_system: RefCell::new(None),
            published_panels: RefCell::new(None),
            audio_updates,
            _audio_ping: audio_ping,
            bus_ping,
            bus_pending: RefCell::new(None),
            backlight,
            output_brightness_writes,
            network,
            expiry_wake: std::cell::Cell::new(None),
            bluetooth,
            bluetooth_published_revision: std::cell::Cell::new(None),
            bluetooth_source: std::cell::Cell::new(None),
            power: RefCell::new(power),
            power_source: std::cell::Cell::new(None),
            power_sysfs: RefCell::new(flamewm_integrations_linux::SysfsPower::new(
                flamewm_integrations_linux::power_sysfs::POWER_SUPPLY_ROOT,
            )),
            workspace_revision: std::cell::Cell::new(1),
            popup_focus: RefCell::new(None),
            switcher: RefCell::new(None),
            scale_stamp: std::cell::Cell::new(None),
            workspace_count_cache: std::cell::Cell::new(None),
            workspace_count_path: flamewm_platform::services::workspaces::count_store_path(
                &settings_path(),
            ),
            workspace_count_checked_at: std::cell::Cell::new(None),
            workspace_count_wake: std::cell::Cell::new(None),
            network_published_key: std::cell::Cell::new(None),
            power_published_revision: std::cell::Cell::new(None),
            scale_checked_at: std::cell::Cell::new(None),
            scale_parse: std::sync::Arc::default(),
            thumbs: RefCell::new(ThumbCache::default()),
            preview_wanted: Default::default(),
            started: Instant::now(),
            publish_pending: std::cell::Cell::new(false),
            mirror_generation: std::cell::Cell::new(0),
            published_windows_generation: std::cell::Cell::new(None),
            windows_emitted_at: std::cell::Cell::new(None),
            windows_held: std::cell::Cell::new(false),
            system_emitted_at: std::cell::Cell::new(None),
            system_held: std::cell::Cell::new(false),
            windows_flush_armed: std::cell::Cell::new(false),
            published_workspaces_generation: std::cell::Cell::new(None),
            published_panels_key: std::cell::Cell::new(None),
            display_engine_revision: std::cell::Cell::new(None),
            display_timer: std::cell::Cell::new(false),
            published_display_revision: std::cell::Cell::new(None),
            clipboard_sent: std::cell::Cell::new(None),
            write_watch: std::cell::Cell::new(None),
            bus_source: std::cell::Cell::new(None),
            bus_retry: std::cell::Cell::new(None),
            bus_backoff_ms: std::cell::Cell::new(BUS_RETRY_MIN_MS),
            settings_sync_key: std::cell::Cell::new(None),
            resource_settings_generation: std::cell::Cell::new(None),
            blue_light_config: std::cell::Cell::new(None),
            blue_light_wake: std::cell::Cell::new(None),
        })
    }

    /// Applies an output scale Settings saved since the last look. A scale write leaves the
    /// settings revision alone, so the settings file's mtime is the change signal. The stat is
    /// bounded to one per 250 ms, so a saved scale still lands within that window while pointer
    /// motion (many dispatches per second) no longer pays one stat per turn. Called from
    /// `after_dispatch`, so the next loop turn (any input event or bus wake) applies it.
    pub(super) fn sync_output_scale(&self, state: &mut State) {
        // Bound the settings stat: `after_dispatch` runs on every loop turn, and pointer motion is
        // many turns per second. A saved scale still applies within this window, while an idle or
        // moving pointer no longer pays one `metadata` syscall per turn.
        let now = Instant::now();
        if self
            .scale_checked_at
            .get()
            .is_some_and(|last| now.duration_since(last) < SCALE_CHECK_INTERVAL)
        {
            return;
        }
        // Greeter mode applies no saved output scales, so it never stats or parses the settings file.
        if crate::greeter::is_active() {
            return;
        }
        self.scale_checked_at.set(Some(now));
        // One path resolution for both the stat and the parse it may trigger.
        let path = settings_path();
        let stamp = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        let last = self.scale_stamp.get();
        // Parsed once per change, on a worker: the secondaries and the primary share one file.
        let scales = if stamp == last {
            None
        } else if let Some(stamp) = stamp {
            match self.parsed_scales(stamp, &path) {
                Some(scales) => scales,
                // Still parsing: the next bounded check applies the result, and the stamp stays unset.
                None => return,
            }
        } else {
            // No stamp means no readable file; that read fails at once, so it stays inline.
            valid_shell_scales_at(&path)
        };
        if let Some(scales) = &scales {
            Self::apply_secondary_scales(state, scales);
        }
        let applied = (state.output_scale() * 100.0).round() as u16;
        let Some(percent) = output_scale_to_apply(stamp, last, applied, || {
            let key = if state.drm_layout_initialized {
                crate::output_layout::connector_output_key(&state.primary_name)
            } else {
                super::OUTPUT_NAME.to_owned()
            };
            scales.as_ref().map(|scales| scale_or_default(scales, &key))
        }) else {
            self.scale_stamp.set(stamp);
            return;
        };
        // Nothing to scale yet: keep the old stamp so the next bounded check retries the saved
        // scale instead of losing it until the settings file changes again.
        if !state.apply_output_percent(percent) {
            return;
        }
        self.scale_stamp.set(stamp);
    }

    #[allow(clippy::option_option)]
    /// The settings file parsed for `stamp`. Returns the finished parse when it matches `stamp`;
    /// otherwise starts one on a worker and returns `None`, so the loop never reads and parses it.
    fn parsed_scales(
        &self,
        stamp: std::time::SystemTime,
        path: &std::path::Path,
    ) -> Option<Option<BTreeMap<String, u16>>> {
        let mut slot = self
            .scale_parse
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((done, scales)) = &slot.done
            && *done == stamp
        {
            return Some(scales.clone());
        }
        if slot.busy == Some(stamp) {
            return None;
        }
        slot.busy = Some(stamp);
        drop(slot);
        let shared = std::sync::Arc::clone(&self.scale_parse);
        let owned = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("flamewm-scale-parse".to_owned())
            .spawn(move || {
                let scales = valid_shell_scales_at(&owned);
                let mut slot = shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Clear only this parse's flag: a newer stamp may have claimed the slot while this one
                // ran, and its busy flag must stay set until that parse finishes.
                if slot.busy == Some(stamp) {
                    slot.busy = None;
                }
                slot.done = Some((stamp, scales));
            });
        if spawned.is_ok() {
            return None;
        }
        // No thread could start: parse inline so the saved scale still applies.
        self.scale_parse
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .busy = None;
        Some(valid_shell_scales_at(path))
    }

    /// Applies saved scales to secondary outputs using their connector names. The primary is
    /// handled by `sync_output_scale`. A changed scale reflows the DRM layout on the next
    /// paint (`drm::outputs::layout_scales_stale`).
    fn apply_secondary_scales(state: &mut State, scales: &BTreeMap<String, u16>) {
        // Decide first: the scale snapshot is a deep copy of the layout, and most settings saves
        // leave every secondary where it is. The copy is taken only when a change is about to land.
        let pending: Vec<(smithay::output::Output, u16)> = state
            .output_handles
            .iter()
            .filter_map(|handle| {
                secondary_scale_change(handle, &state.primary_name, scales)
                    .map(|percent| (handle.clone(), percent))
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        let before = crate::presentation_scale::scale_snapshot(state);
        for (handle, percent) in &pending {
            handle.change_current_state(
                None,
                None,
                Some(crate::presentation_scale::output_scale(*percent)),
                None,
            );
        }
        state.bump_stamp_generation();
        // The XWayland client scale is the largest output scale, so a secondary's change can move it.
        state.sync_xwayland_client_scale();
        crate::presentation_scale::notify_scale_change(state, &before);
        state.request_redraw();
    }

    pub(super) fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Makes the shell's pointer-output view current before a request that depends on it. The mirror
    /// takes the pointer only in a sync, and plain pointer motion requests none, so this runs the sync
    /// and publish that `turn` ends with, ahead of the request on the same bus connection.
    pub(crate) fn publish_pointer_output(&self, state: &mut State) {
        self.sync(state);
        self.publish_changes();
        self.publish_system();
    }

    /// Dispatches pending bus traffic, applies the queued commands and keeps signals current.
    /// Runs one bus turn. Returns whether anything happened (a message was dispatched or a command
    /// applied), which drives the idle back-off in `install`.
    pub fn turn(&self, state: &mut State) -> bool {
        let _span = crate::profile::control();
        self.sync(state);
        // The host keeps the last list it was given, so an unchanged history (same revision and
        // visibility) needs no rebuild or resend. The first turn always sends.
        let clipboard_stamp = state.clipboard_history_revision();
        if self.clipboard_sent.get() != Some(clipboard_stamp) {
            self.host
                .borrow_mut()
                .set_clipboard_history(state.clipboard_history());
            self.clipboard_sent.set(Some(clipboard_stamp));
        }
        // Bounded: a same-uid peer that keeps the bus busy would otherwise pin this thread. When the
        // cap or budget stops us, the bus fd is level-triggered and `on_ready` re-arms a backlog
        // wake after a full pass, so the next loop iteration re-polls without waiting for traffic.
        let started = Instant::now();
        let mut applied_commands = false;
        let (mut busy, _capped) = drain_bus_passes(
            || {
                // A closed connection has no traffic left; `bus_lost` below tears its source down.
                if !self.server.is_connected() {
                    return 0;
                }
                let visited = match self
                    .server
                    .on_ready(&mut *self.host.borrow_mut(), self.now_ms())
                {
                    Ok(visited) => visited,
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: control dispatch failed: {error}"
                        );
                        0
                    }
                };
                // A reply can let a client immediately send Keep for an arrangement. Apply
                // this pass's native commands before dispatching the next bus pass so Keep
                // cannot observe the arrangement still queued.
                applied_commands |= self.apply_queued_commands(state);
                visited
            },
            || started.elapsed(),
            MAX_BUS_PASSES_PER_TURN,
            BUS_TURN_BUDGET,
        );
        busy |= applied_commands;
        if !self.server.is_connected() {
            self.bus_lost(state);
        }
        // Clipboard requests from this turn's bus traffic; applied on the compositor, never on the bus.
        // Each take is its own statement so the host borrow ends before the compositor applies it.
        loop {
            let clipboard = self.host.borrow_mut().take_clipboard_request();
            let Some(request) = clipboard else {
                break;
            };
            busy = true;
            match request {
                ClipboardRequest::Select(id) => {
                    state.select_clipboard_history(id);
                }
                ClipboardRequest::Remove(id) => {
                    state.remove_clipboard_history(id);
                }
                ClipboardRequest::Clear => state.clear_clipboard_history(),
            }
        }
        // Output brightness levels from this turn's bus traffic. The store lives in `State`, so the
        // handler only queues them. `take` leaves the queue's buffer in place when it is empty.
        let writes = std::mem::take(&mut *self.output_brightness_writes.borrow_mut());
        for write in writes {
            busy = true;
            state.set_output_brightness(&write.connector, write.percent);
        }
        // Desktop rubber band from this turn's bus traffic: only the latest state matters, so the
        // host keeps one slot and this applies it once. The band is a RING ONLY, with no fill, the
        // same as the snap preview. Do not re-add one; see the top of `crate::marquee`.
        if let Some(change) = self.host.borrow_mut().take_desktop_marquee() {
            busy = true;
            let output = crate::marquee::layout_rect(state);
            let desktop = crate::marquee::desktop_origin(state);
            let was_shown = state.desktop_marquee.is_visible();
            if crate::marquee::trace_on() {
                flamewm_api::diag_eprintln!(
                    "flamewm: marquee-trace compositor taken_us={} shown={} was_shown={}",
                    crate::marquee::wall_us(),
                    change.is_some(),
                    was_shown
                );
            }
            let damage = match change {
                Some(marquee) => {
                    // The X11 desktop sends device pixels; the band is drawn in logical space.
                    let factor = state.xwayland_client_scale();
                    let logical = |px: i32| (f64::from(px) / factor).round() as i32;
                    let source = marquee.rect;
                    let (x, y) = (logical(source.x), logical(source.y));
                    let rect = crate::model::Rect {
                        x,
                        y,
                        w: logical(source.x.saturating_add(source.width)) - x,
                        h: logical(source.y.saturating_add(source.height)) - y,
                    };
                    state.desktop_marquee.show_in(rect, desktop, output)
                }
                None => state.desktop_marquee.hide_in(desktop, output),
            };
            // Show, move, resize and hide all run through the shared stroke damage. A known old
            // outline scopes the paint to each changed outline piece; an unknown one (first frame,
            // output or desktop-origin change) keeps the whole-ring cursor repaint. The band lives in
            // the cursor slice, so no `mirror_dirty` is owed: it is not part of the shell snapshot.
            // A hidden band keeps its slot in the cached scene (`render::ring_plan`), so the first show
            // splices like any later change and needs no full scene build.
            match marquee_repaint(damage) {
                MarqueeRepaint::None => {}
                MarqueeRepaint::Cursor => state.request_cursor_paint(),
                MarqueeRepaint::Scoped(pieces) => state.request_paint_in_rects(&pieces),
            }
        }
        busy |= self.apply_queued_commands(state);
        self.arm_display_deadline(state);
        // Settings transactions land in the host above, so the model's copies are refreshed here:
        // this is the Wayland equivalent of the X11 settings sync point. It costs one map lookup on
        // an unchanged snapshot.
        let chrome_changed = self.sync_chrome_settings(state);
        // Helper snapshots normally arrive through their own wake source; draining here too means a
        // missed or unavailable wake source only delays audio by one bus turn.
        self.drain_audio();
        // The closing sync reconciles mirror writes made this turn: the bus ports reserve the count and
        // revision in the mirror, and the chrome sync moves the count and geometry. `busy` covers every
        // other writer in this turn (bus dispatch, queued commands, brightness, clipboard, marquee).
        // An idle turn wrote nothing, and the opening sync already matched the mirror to the state.
        if busy || chrome_changed {
            self.sync(state);
        }
        self.publish_changes();
        self.publish_system();
        busy
    }

    /// Applies every queued command. Returns whether there was any.
    fn apply_queued_commands(&self, state: &mut State) -> bool {
        // Drain in place: collecting the queue into a fresh `Vec` allocated on every bus turn
        // only to iterate it once. `apply_command` never queues new commands, so the borrow can
        // stay for the loop.
        let mut commands = self.commands.borrow_mut();
        let had_commands = !commands.is_empty();
        if commands
            .iter()
            .any(|command| matches!(command, Command::Logout))
        {
            // The method reply was queued by on_ready. Give it a bounded
            // chance to reach the caller before the loop and bus close.
            self.server.flush_before_logout();
        }
        let mut rejected_plan = false;
        let mut processed_plan = false;
        for command in commands.drain(..) {
            if let Command::ApplyWorkspacePlan(plan) = &command {
                processed_plan = true;
                // The live model can differ from the snapshot used to construct a queued
                // plan. Fence each plan against the result of preceding commands.
                if rejected_plan
                    || plan.validate().is_err()
                    || plan.expected_revision != self.workspace_revision.get()
                    || plan.old_count != state.model.workspace_count()
                {
                    rejected_plan = true;
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: rejected stale queued workspace plan"
                    );
                    continue;
                }
                self.workspace_revision.set(plan.new_revision);
            }
            apply_command(state, command);
        }
        if rejected_plan {
            // The host persisted the projected count before queueing. Restore the live
            // count before the settings watcher can apply the rejected projection.
            if let Err(error) = self
                .host
                .borrow()
                .restore_workspace_count(state.model.workspace_count())
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: workspace count recovery failed: {error}"
                );
            }
            // Invalidate every projected revision, even if the final count happens to match.
            let projected = self.mirror.borrow().workspace_revision;
            self.workspace_revision.set(
                self.workspace_revision
                    .get()
                    .max(projected)
                    .wrapping_add(1)
                    .max(1),
            );
        }
        // The port reserves count/revision in the mirror before queuing a
        // plan. Once applied, that mirror can already match the live model,
        // so sync alone cannot detect that clients still need a snapshot.
        // Also invalidate after rejection to reconcile any reservation.
        if processed_plan {
            invalidate_mirror_generation(&self.mirror_generation, &self.publish_pending);
        }
        had_commands
    }

    /// Arms the calloop timer for the pending display transaction's confirm deadline. It is armed
    /// once per pending transaction; without it nothing wakes the loop when Settings never answers.
    fn arm_display_deadline(&self, state: &State) {
        if self.display_timer.get() {
            return;
        }
        let Some(delay) = self.display_deadline_delay() else {
            return;
        };
        self.display_timer.set(true);
        let inserted =
            state
                .loop_handle
                .insert_source(Timer::from_duration(delay), |_, (), state| {
                    let Some(service) = state.control.clone() else {
                        return TimeoutAction::Drop;
                    };
                    if let Some(next) = service.tick_display(state) {
                        TimeoutAction::ToDuration(next)
                    } else {
                        service.display_timer.set(false);
                        TimeoutAction::Drop
                    }
                });
        if let Err(error) = inserted {
            self.display_timer.set(false);
            flamewm_api::diag_eprintln!("flamewm-wayland: display deadline timer failed: {error}");
        }
    }

    /// Runs the display confirm deadline and applies the revert it queues. Returns how long until
    /// the next deadline, or `None` when no transaction is pending.
    fn tick_display(&self, state: &mut State) -> Option<Duration> {
        let now = self.now_ms();
        if let Err(error) = self.host.borrow_mut().tick_display_transactions(now) {
            flamewm_api::diag_eprintln!("flamewm-wayland: display transaction: {error}");
        }
        self.apply_queued_commands(state);
        self.sync(state);
        self.publish_changes();
        self.display_deadline_delay()
    }

    fn display_deadline_delay(&self) -> Option<Duration> {
        let deadline = self.host.borrow().display_transaction_deadline_ms()?;
        Some(Duration::from_millis(
            deadline.saturating_sub(self.now_ms()).max(1),
        ))
    }

    /// Called after every loop dispatch: emits `WindowsSnapshotChanged` when the windows moved.
    ///
    /// The caller (`main`'s post-dispatch hook) owns the `wmwayland.dispatch.control` span; do not
    /// start a second one here, which double-counted every turn and made control look like the
    /// largest subsystem in the composition dump.
    pub fn after_dispatch(&self, state: &mut State) {
        // Pointer motion repaints without touching the mirror: rebuilding it on every loop turn
        // was per-motion work on the input path. Mirror changes mark `mirror_dirty`, either through
        // a full redraw or a metadata-only sync request.
        if state.take_mirror_dirty() {
            let _step = crate::loop_turn::timed("mirror_sync");
            self.sync(state);
        }
        // Snapshots held back while the bus refused bytes go out once it accepts them again.
        if let Err(error) = self.server.flush_held_publishes() {
            flamewm_api::diag_eprintln!("flamewm-wayland: held snapshot publish failed: {error}");
        }
        if self.publish_pending.replace(false) {
            let _step = crate::loop_turn::timed("publish");
            self.publish_changes();
            // A software brightness key moves only system state: without this the overlay never
            // hears of it until unrelated bus traffic arrives. Unchanged state returns early.
            self.publish_system();
        }
        // A windows change held back by the send interval needs a timer at the interval end: an idle
        // loop has no other wake. Cheap when nothing is held.
        self.arm_windows_flush(state);
        // Any dispatch can queue a NetworkManager or Bluetooth object-list request (bus command,
        // keybinding, reply), and a lost reply sends no event, so the expiry timer is re-armed after
        // every dispatch. Cheap when unchanged.
        self.arm_expiry_wake(state);
        self.refresh_bluetooth_source(state);
        self.refresh_power_source(state);
        self.sync_resource_status();
        self.focus_new_popup(state);
        if std::mem::take(&mut state.shell_dismiss_pending)
            && let Err(error) = self
                .server
                .emit_signal_owned(flamewm_control_wire::ControlSignal::TransientDismissRequested)
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: shell dismiss signal failed: {error}");
        }
        self.finish_switcher_if_released(state);
        // Runs on every loop dispatch, input included: the bus wake alone never fires for a settings
        // file write, and an idle compositor has no timer.
        crate::debug_outputs::poll_removal(state);
        {
            let _step = crate::loop_turn::timed("output_scale");
            self.sync_output_scale(state);
        }
        self.sync_write_watch(state);
    }

    /// Returns the committed settings snapshot only when its generation advances.
    pub(crate) fn resource_settings_update(
        &self,
    ) -> Option<flamewm_api::settings::SettingsSnapshot> {
        let host = self.host.borrow();
        let generation = host.settings_generation();
        if self.resource_settings_generation.get() == Some(generation) {
            return None;
        }
        let snapshot = host.settings_snapshot();
        self.resource_settings_generation.set(Some(generation));
        Some(snapshot)
    }

    /// Registers the bus fd with the loop for the current connection. The source is stamped with the
    /// pump generation, and its callback drops itself once a newer registration has replaced it.
    pub(super) fn arm_bus_source(&self, state: &mut State) -> Result<(), Box<dyn Error>> {
        let watch = self.server.watch();
        let generation = watch.generation;
        let source = Generic::new(
            flamewm_reactor::BorrowedRawFd(watch.fd),
            Interest::READ,
            Mode::Level,
        );
        let token = state
            .loop_handle
            .insert_source(source, move |_, _, state| {
                if let Some(service) = state.control.clone() {
                    if !service.bus_source_is(generation) {
                        return Ok(PostAction::Remove);
                    }
                    let _step = crate::loop_turn::timed("control_bus");
                    service.turn(state);
                }
                Ok(PostAction::Continue)
            })?;
        self.bus_source.set(Some((token, generation)));
        Ok(())
    }

    /// Whether `generation` is the bus source currently registered with the loop.
    fn bus_source_is(&self, generation: u64) -> bool {
        self.bus_source
            .get()
            .is_some_and(|(_, current)| current == generation)
    }

    /// The bus closed our connection. Its fd is released and its number may be reused, so the source
    /// is removed at once and a reconnect is scheduled, unless one already is pending.
    fn bus_lost(&self, state: &mut State) {
        if let Some((token, _)) = self.bus_source.take() {
            state.loop_handle.remove(token);
        }
        if self.bus_retry.get().is_none() {
            self.schedule_bus_retry(state);
        }
    }

    /// Arms the reconnect timer with the current backoff, then doubles the backoff for the next try.
    fn schedule_bus_retry(&self, state: &mut State) {
        let delay_ms = self.bus_backoff_ms.get();
        self.bus_backoff_ms.set(next_bus_backoff_ms(delay_ms));
        let timer = Timer::from_duration(Duration::from_millis(delay_ms));
        match state.loop_handle.insert_source(timer, |_, (), state| {
            if let Some(service) = state.control.clone() {
                service.bus_retry.set(None);
                service.reconnect_bus(state);
            }
            TimeoutAction::Drop
        }) {
            Ok(token) => self.bus_retry.set(Some(token)),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: bus reconnect timer failed: {error}");
            }
        }
    }

    /// Starts one reconnect attempt on a worker thread, so the socket open (which libdbus bounds
    /// only by its own ~25 s default) never holds the compositor loop. The worker wakes the loop when
    /// it finishes and `finish_bus_reconnect` adopts the result. At most one attempt is in flight.
    fn reconnect_bus(&self, state: &mut State) {
        if self.bus_pending.borrow().is_some() {
            return;
        }
        let wake = self.bus_ping.clone();
        match PendingSession::start(RECONNECT_NAME_TIMEOUT, move || wake.ping()) {
            Ok(session) => *self.bus_pending.borrow_mut() = Some(session),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: control bus reconnect could not start: {error}"
                );
                self.schedule_bus_retry(state);
            }
        }
    }

    /// Adopts a finished reconnect attempt: the fd source is re-armed for the new connection and every
    /// snapshot is sent again. A failed attempt schedules the next one with a longer delay. A wake
    /// that arrives before the worker has finished leaves the attempt in place.
    fn finish_bus_reconnect(&self, state: &mut State) {
        let outcome = match self.bus_pending.borrow().as_ref() {
            Some(session) => session.take(),
            None => return,
        };
        let Some(outcome) = outcome else { return };
        *self.bus_pending.borrow_mut() = None;
        match outcome {
            Ok(fresh) => {
                self.server.replace_connection(fresh);
                self.bus_backoff_ms.set(BUS_RETRY_MIN_MS);
                self.reset_bus_publications();
                if let Err(error) = self.arm_bus_source(state) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: bus source re-arm failed: {error}"
                    );
                    self.schedule_bus_retry(state);
                }
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: control bus reconnect failed: {error}"
                );
                self.schedule_bus_retry(state);
            }
        }
    }

    /// Forgets what the previous connection was sent, so the next publish sends every snapshot to the
    /// new peers. Host-side gates (settings sync, clipboard, display engine) are not bus state and stay.
    fn reset_bus_publications(&self) {
        self.published.borrow_mut().clear();
        *self.published_workspaces.borrow_mut() = None;
        *self.published_system.borrow_mut() = None;
        *self.published_panels.borrow_mut() = None;
        self.published_windows_generation.set(None);
        self.published_workspaces_generation.set(None);
        self.published_panels_key.set(None);
        self.published_display_revision.set(None);
        self.network_published_key.set(None);
        self.power_published_revision.set(None);
        self.bluetooth_published_revision.set(None);
        self.publish_pending.set(true);
    }

    /// Arms write-readiness on the bus only while libdbus holds bytes it could not send, so an idle
    /// bus costs no wakeups. Called after every dispatch; a fired source removes itself and the next
    /// call re-arms it if the outbound queue is still not empty. A closed bus never arms: the dbus
    /// crate drops the watch on disconnect but keeps the last WRITE bit it cached, and that bit
    /// alone would re-arm a closed (or reused) descriptor on every dispatch.
    pub(super) fn sync_write_watch(&self, state: &State) {
        // One watch read per call: it locks the bus pump, and the arming branch used it twice.
        let watch = self.server.watch();
        let wants = watch.events.contains(FdEvents::WRITABLE) && self.server.is_connected();
        match (wants, self.write_watch.get()) {
            (true, None) => {
                let fd = watch.fd;
                let source = Generic::new(
                    flamewm_reactor::BorrowedRawFd(fd),
                    Interest::WRITE,
                    Mode::Level,
                );
                match state.loop_handle.insert_source(source, |_, _, state| {
                    if let Some(service) = state.control.clone() {
                        service.write_watch.set(None);
                        service.turn(state);
                    }
                    Ok(PostAction::Remove)
                }) {
                    Ok(token) => self.write_watch.set(Some(token)),
                    Err(error) => flamewm_api::diag_eprintln!(
                        "flamewm-wayland: bus write watch failed: {error}"
                    ),
                }
            }
            (false, Some(token)) => {
                state.loop_handle.remove(token);
                self.write_watch.set(None);
            }
            _ => {}
        }
    }

    /// Keeps the loop's Bluetooth source on the watch the facade reports now. The source is swapped
    /// when the bus drops (its fd is released and the dormant stand-in takes over), when it reconnects
    /// (a reused fd number is told apart by the generation), or when its writability changes. Runs
    /// after every dispatch, outside any source callback, so a source is never removed inside itself.
    pub(super) fn refresh_bluetooth_source(&self, state: &State) {
        let watch = self.bluetooth.borrow().watch();
        refresh_bus_source(
            state,
            &self.bluetooth_source,
            (watch.fd, watch.events, watch.generation),
            Self::drain_bluetooth,
            "bluetooth bus watch",
        );
    }

    /// The `UPower` counterpart of `refresh_bluetooth_source`: the same watch-swap rules, drained by
    /// `drain_power_bus`.
    pub(super) fn refresh_power_source(&self, state: &State) {
        let watch = self.power.borrow().watch();
        refresh_bus_source(
            state,
            &self.power_source,
            (watch.fd, watch.events, watch.generation),
            Self::drain_power_bus,
            "UPower bus watch",
        );
    }
}

/// What a desktop rubber-band change owes the paint. A change whose old outline is known scopes the
/// repaint to each changed outline piece (`request_paint_in_rects`); an unknown old outline (first
/// frame, output or desktop-origin change) keeps the whole-ring cursor-slice repaint. A repeat changes
/// nothing. Nothing here touches the shell mirror.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MarqueeRepaint {
    None,
    Cursor,
    Scoped(Vec<(i32, i32, i32, i32)>),
}

/// The percent a secondary output should run at when its saved scale differs from the one it has
/// now. The primary is handled by `sync_output_scale`, so it never reports a change here.
fn secondary_scale_change(
    handle: &smithay::output::Output,
    primary: &str,
    scales: &BTreeMap<String, u16>,
) -> Option<u16> {
    if handle.name() == primary {
        return None;
    }
    let key = crate::output_layout::connector_output_key(&handle.name());
    let percent = scale_or_default(scales, &key).clamp(100, 200);
    let applied = (handle.current_scale().fractional_scale() * 100.0).round() as u16;
    (percent != applied).then_some(percent)
}

fn marquee_repaint(damage: crate::marquee::MarqueeDamage) -> MarqueeRepaint {
    match damage {
        crate::marquee::MarqueeDamage::None => MarqueeRepaint::None,
        crate::marquee::MarqueeDamage::Whole => MarqueeRepaint::Cursor,
        crate::marquee::MarqueeDamage::Edges(pieces) if pieces.is_empty() => MarqueeRepaint::None,
        // The caller drops the damage after this, so the edge list moves instead of being cloned.
        crate::marquee::MarqueeDamage::Edges(pieces) => MarqueeRepaint::Scoped(pieces),
    }
}

#[cfg(test)]
mod marquee_repaint_tests {
    use super::*;
    use crate::marquee::MarqueeDamage;

    /// The band never sets `mirror_dirty`: a known outline scopes the paint, an unknown one keeps
    /// the cursor-slice paint, and a repeat is nothing.
    #[test]
    fn marquee_changes_pick_the_narrowest_repaint() {
        assert_eq!(marquee_repaint(MarqueeDamage::None), MarqueeRepaint::None);
        assert_eq!(
            marquee_repaint(MarqueeDamage::Whole),
            MarqueeRepaint::Cursor,
            "first show/move/resize/hide with no old outline"
        );
        assert_eq!(
            marquee_repaint(MarqueeDamage::Edges(vec![(1, 2, 3, 4), (5, 6, 7, 8)])),
            MarqueeRepaint::Scoped(vec![(1, 2, 3, 4), (5, 6, 7, 8)]),
            "each exact edge piece is its own damage"
        );
        assert_eq!(
            marquee_repaint(MarqueeDamage::Edges(Vec::new())),
            MarqueeRepaint::None,
            "no edges left to paint"
        );
    }
}

#[cfg(test)]
mod bus_turn_bound_tests {
    use super::*;

    #[test]
    fn flooded_bus_stops_at_pass_cap() {
        let mut passes = 0;
        let (busy, capped) = drain_bus_passes(
            || {
                passes += 1;
                32
            },
            || Duration::ZERO,
            MAX_BUS_PASSES_PER_TURN,
            BUS_TURN_BUDGET,
        );
        assert_eq!(passes, MAX_BUS_PASSES_PER_TURN);
        assert!(busy && capped);
    }

    #[test]
    fn flooded_bus_stops_at_time_budget() {
        let mut passes = 0;
        let (busy, capped) = drain_bus_passes(
            || {
                passes += 1;
                1
            },
            || Duration::from_millis(5),
            MAX_BUS_PASSES_PER_TURN,
            BUS_TURN_BUDGET,
        );
        assert_eq!(passes, 1);
        assert!(busy && capped);
    }

    #[test]
    fn normal_traffic_drains_in_one_turn() {
        let mut script = vec![3, 0].into_iter();
        let (busy, capped) = drain_bus_passes(
            || script.next().unwrap_or(0),
            || Duration::ZERO,
            MAX_BUS_PASSES_PER_TURN,
            BUS_TURN_BUDGET,
        );
        assert!(busy && !capped);
        assert_eq!(script.len(), 0);
    }

    #[test]
    fn idle_bus_reports_not_busy() {
        let (busy, capped) = drain_bus_passes(
            || 0,
            || Duration::ZERO,
            MAX_BUS_PASSES_PER_TURN,
            BUS_TURN_BUDGET,
        );
        assert!(!busy && !capped);
    }
}

#[cfg(test)]
mod bus_reconnect_tests {
    use super::*;

    #[test]
    fn backoff_starts_at_the_minimum_and_doubles_to_the_cap() {
        let mut delay = BUS_RETRY_MIN_MS;
        let mut schedule = vec![delay];
        for _ in 0..8 {
            delay = next_bus_backoff_ms(delay);
            schedule.push(delay);
        }
        assert_eq!(
            schedule,
            vec![250, 500, 1_000, 2_000, 4_000, 5_000, 5_000, 5_000, 5_000]
        );
    }

    #[test]
    fn backoff_never_drops_below_the_minimum() {
        assert_eq!(next_bus_backoff_ms(0), BUS_RETRY_MIN_MS);
        assert_eq!(next_bus_backoff_ms(u64::MAX), BUS_RETRY_MAX_MS);
    }
}
