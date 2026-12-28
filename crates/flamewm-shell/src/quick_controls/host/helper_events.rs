use super::equalizer;
use super::*;

/// Minimum spacing between repeated Bluetooth discovery requests (start or stop) for one
/// outstanding request. The requested flag alone used to suppress every repeat, which also
/// hid a genuinely stale request; retrying at most once per window keeps the bounded
/// mutation queue protected without permanent suppression.
const BLUETOOTH_REQUEST_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

/// True while a request stamped at `at` is still inside the retry window.
fn recently_enqueued(at: Option<std::time::Instant>) -> bool {
    at.is_some_and(|at| at.elapsed() < BLUETOOTH_REQUEST_RETRY_WINDOW)
}

fn record_bluetooth_start_enqueued(snapshot: &mut QuickControlSnapshot) {
    snapshot.bluetooth_start_enqueued_at = Some(std::time::Instant::now());
}

fn clear_bluetooth_start_fence(snapshot: &mut QuickControlSnapshot) {
    snapshot.bluetooth_start_enqueued_at = None;
}

pub(super) fn cancel_network_secret(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    if let Some((request_id, generation)) = snapshot.network_secret_request {
        let request = ControlRequest::SystemAction {
            action: flamewm_api::system::SystemAction::CancelNetworkSecret {
                request_id,
                generation,
            },
            expected_revision: snapshot.system.revision,
        };
        crate::control_actions::enqueue_action(dispatcher, request);
    }
    clear_network_secret(snapshot);
}

/// Flips raise-maximum and sends the settings change; shared by the switch click and the keyboard
/// stop so both paths apply the same transaction once per activation.
fn toggle_audio_raise(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    snapshot.audio_settings.raise_maximum = !snapshot.audio_settings.raise_maximum;
    if let Some(dispatcher) = dispatcher {
        let request = ControlRequest::ApplySettings(flamewm_api::settings::SettingsTransaction {
            expected_revision: snapshot.settings.revision,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: AudioSettings::SETTINGS_KEY.to_owned(),
                value: Some(SettingValue::Boolean(snapshot.audio_settings.raise_maximum)),
            }],
            reset_section: None,
        });
        crate::control_actions::enqueue_action(Some(dispatcher), request);
    }
}

/// Bluetooth discovery for a visible-tab episode: start once the Bluetooth tab is
/// showing (skipped while the snapshot already reports discovering), stop when the
/// episode ends. While a start is outstanding (`bluetooth_discovery_requested` and
/// the snapshot still inactive), repeats are fenced to one per
/// [`BLUETOOTH_REQUEST_RETRY_WINDOW`] so the bounded queue is protected but a stale
/// request still retries. A stop that was queued but not yet confirmed by the snapshot
/// is fenced the same way, so repeated closes do not resend it. The backend dedups a
/// repeated start or stop as a second line of defence; the requested flag is cleared
/// when a snapshot confirms discovery.
fn set_bluetooth_discovery(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    discovering: bool,
) {
    if discovering {
        if !snapshot.system.bluetooth.available
            || !snapshot.system.bluetooth.powered
            || snapshot.system.bluetooth.blocked
            || snapshot.system.bluetooth.discovering
        {
            // Active (or unusable): the outstanding start, if any, is settled.
            clear_bluetooth_start_fence(snapshot);
            return;
        }
        if snapshot.bluetooth_discovery_requested
            && recently_enqueued(snapshot.bluetooth_start_enqueued_at)
        {
            return;
        }
    } else {
        // Nothing to stop: not discovering per snapshot and no start in flight.
        if !snapshot.system.bluetooth.discovering && !snapshot.bluetooth_discovery_requested {
            return;
        }
        // A stop is already queued and the snapshot has not caught up yet. A failed stop
        // leaves the requested flag set, so it is never fenced and always retries.
        if !snapshot.bluetooth_discovery_requested
            && recently_enqueued(snapshot.bluetooth_stop_enqueued_at)
        {
            return;
        }
    }
    let request = ControlRequest::SystemAction {
        action: flamewm_api::system::SystemAction::SetBluetoothDiscovering { discovering },
        expected_revision: snapshot.system.revision,
    };
    // The requested flag must only reflect a request the queue accepted:
    // a full/closed queue drops it (counted in enqueue_action), and a stale
    // true flag would then suppress the stop path's retry logic.
    let queued = crate::control_actions::enqueue_action(dispatcher, request).is_some();
    if discovering {
        snapshot.bluetooth_discovery_requested = queued;
        // A start supersedes any stop still in flight, so that stop must not fence this one.
        snapshot.bluetooth_stop_enqueued_at = None;
        if queued {
            record_bluetooth_start_enqueued(snapshot);
        } else {
            clear_bluetooth_start_fence(snapshot);
        }
    } else {
        // Stop not queued -> still requested, so the next stop event retries.
        snapshot.bluetooth_discovery_requested = !queued;
        snapshot.bluetooth_stop_enqueued_at = queued.then(std::time::Instant::now);
        clear_bluetooth_start_fence(snapshot);
    }
}

/// Ends a Bluetooth discovery episode. Idempotent: a session with nothing
/// outstanding returns without a request, so every close path can call it.
pub(crate) fn stop_bluetooth_discovery(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    set_bluetooth_discovery(snapshot, dispatcher, false);
}

/// Audio drag write gate: sends the pointer value when the last write is at least
/// [`AUDIO_DRAG_WRITE_INTERVAL`] old, otherwise holds it as the newest pending value. The
/// mutation queue never sees more than one drag write per interval.
fn audio_drag_write(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    request: Option<ControlRequest>,
) {
    let Some(request) = request else {
        return;
    };
    // Record before the write gate can clear `audio_drag_pending`, so the optimistic
    // thumb follows both held and just-sent values.
    record_audio_drag(snapshot, &request);
    let due = snapshot
        .audio_drag_sent_at
        .is_none_or(|sent| sent.elapsed() >= AUDIO_DRAG_WRITE_INTERVAL);
    if due {
        snapshot.audio_drag_pending = None;
        snapshot.audio_drag_sent_at = Some(std::time::Instant::now());
        crate::control_actions::enqueue_action(dispatcher, request);
    } else {
        snapshot.audio_drag_pending = Some(request);
    }
}

/// Slider write for the row in `slot`: a volume request on a muted row unmutes it first, so the
/// slide is audible. Other requests (mute toggles, defaults) pass through untouched.
fn audio_volume_write(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    slot: usize,
    request: Option<ControlRequest>,
) {
    let volume_write = request
        .as_ref()
        .is_some_and(|request| crate::taskbar::status::audio::pending_volume(request).is_some());
    let unmute = if volume_write {
        unmute_before_volume(snapshot, slot)
    } else {
        None
    };
    if let Some(unmute) = unmute {
        crate::control_actions::enqueue_action(dispatcher, unmute);
    }
    audio_drag_write(snapshot, dispatcher, request);
}

/// Sends the held drag value, if any. Runs on release, on every path that ends the drag or
/// closes the audio popup, so the final pointer value always reaches the backend.
pub(crate) fn audio_drag_flush(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    if let Some(request) = snapshot.audio_drag_pending.take() {
        snapshot.audio_drag_sent_at = Some(std::time::Instant::now());
        crate::control_actions::enqueue_action(dispatcher, request);
    }
}

/// Route one helper surface event: Escape/outside closes the helper popup,
/// typed audio/network actions forward via the existing dispatcher
/// contract. Events inside the active popup or its submodules are kept;
/// a release outside the active popup closes it on the same turn.
/// Returns true when the loop should keep running.
pub fn route_helper_event(
    event: &flamewm_ui_x11::SurfaceEvent,
    runtime: &mut SurfaceRuntime,
    surfaces: &mut HelperSurfaces,
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    reprojection: &mut bool,
    focus_pending: &mut bool,
) -> bool {
    sync_network_secret(snapshot);
    if surfaces.password_identity.is_some() {
        return route_password_event(event, surfaces, snapshot, dispatcher, reprojection);
    }
    if surfaces.open != Some(QuickControlKind::Audio) {
        snapshot.audio_focus_slot = None;
        snapshot.audio_key_base = None;
        audio_drag_flush(snapshot, dispatcher);
        snapshot.audio_drag_slot = None;
        reset_audio_drag_projection();
    }
    if surfaces.open != Some(QuickControlKind::Battery) {
        snapshot.power_focus = None;
    }
    if surfaces.open != Some(QuickControlKind::Network) {
        snapshot.network_focus = None;
    }
    // The Bluetooth card is visible: discovery runs for this visibility episode.
    if surfaces.open == Some(QuickControlKind::Bluetooth) {
        set_bluetooth_discovery(snapshot, dispatcher, true);
    }
    let action = event.action.action.as_str();
    if action == "network.secret.focus" {
        snapshot.network_secret_focused = true;
        snapshot.network_filter_focused = false;
        snapshot.weather_search.focused = false;
    }
    if action == "network.filter.focus" {
        snapshot.network_filter_focused = true;
        snapshot.network_secret_focused = false;
        snapshot.weather_search.focused = false;
    }
    if action == "weather.location.focus" {
        snapshot.weather_search.focused = true;
        snapshot.network_filter_focused = false;
        snapshot.network_secret_focused = false;
    }
    if action == "keyboard.input" && event.action.phase == ActionPhase::Release {
        if let Some(text) = event.action.text.as_deref() {
            if text == "\u{1b}" {
                // Escape ends the popup mid-drag too: send the held value now, not on some later event.
                audio_drag_flush(snapshot, dispatcher);
                snapshot.audio_drag_slot = None;
                reset_audio_drag_projection();
                cancel_network_secret(snapshot, dispatcher);
                stop_bluetooth_discovery(snapshot, dispatcher);
                surfaces.close(runtime);
                return true;
            }
            if surfaces.open == Some(QuickControlKind::Audio)
                && audio_raise_activation(
                    Some(text),
                    snapshot.audio_focus_slot,
                    audio_row_count(snapshot),
                )
            {
                toggle_audio_raise(snapshot, dispatcher);
                *reprojection = true;
                return true;
            }
            let network_typing = snapshot.network_secret_focused || snapshot.network_filter_focused;
            // The row ring addresses the visible Wi-Fi list only.
            if surfaces.open == Some(QuickControlKind::Network) && !network_typing {
                let rows = network_row_count(snapshot);
                if let Some(index) =
                    network_row_activation(Some(text), snapshot.network_focus, rows)
                {
                    let action = network_row_action(index);
                    if let Some(request) = helper_control_request(&action, snapshot) {
                        snapshot.network_action_error = None;
                        crate::control_actions::enqueue_network_action(
                            dispatcher, "Connect", request,
                        );
                    } else {
                        snapshot.network_action_error =
                            Some("Connect unavailable: network is not ready".to_owned());
                    }
                    *reprojection = true;
                    return true;
                }
            }
            if surfaces.open == Some(QuickControlKind::Battery) {
                if let Some(power_action) = power_activation(Some(text), snapshot.power_focus) {
                    if let Some(request) = helper_control_request(power_action, snapshot) {
                        crate::control_actions::enqueue_action(dispatcher, request);
                    }
                    *reprojection = true;
                    return true;
                }
            }
            if snapshot.weather_search.focused {
                match text {
                    "\u{8}" | "\u{7f}" => {
                        snapshot.weather_search.query.pop();
                    }
                    "\r" | "\n" => {
                        let wake = snapshot.weather_search.wake.clone();
                        snapshot
                            .weather_search
                            .submit(move |query| spawn_location_search(query, wake));
                    }
                    other => snapshot.weather_search.query.push_str(other),
                }
                *reprojection = true;
            }
            if text == "\u{8}" || text == "\u{7f}" {
                if snapshot.network_secret_focused {
                    snapshot.network_secret.pop();
                    snapshot.network_secret_masked_len = snapshot.network_secret.chars().count();
                    *reprojection = true;
                } else if snapshot.network_filter_focused {
                    snapshot.network_query.filter.pop();
                    snapshot.network_scroll_offset = 0;
                    *reprojection = true;
                }
            } else if text == "\r" || text == "\n" {
                if snapshot.network_secret_focused {
                    *reprojection = true;
                    return submit_network_secret(snapshot, dispatcher);
                }
            } else if snapshot.network_secret_focused {
                if snapshot.network_secret.push_within_limit(text) {
                    snapshot.network_secret_masked_len = snapshot.network_secret.chars().count();
                    snapshot.network_secret_error = false;
                }
                *reprojection = true;
            } else if snapshot.network_filter_focused {
                snapshot.network_query.filter.push_str(text);
                snapshot.network_scroll_offset = 0;
                *reprojection = true;
            }
        }
    }
    let open_surface = surfaces.open.and_then(|kind| surfaces.handle(kind));
    let inside_active = match open_surface {
        Some(handle) => event.surface == handle || event.action.inside,
        None => event.action.inside,
    };
    let outside = event.action.phase == ActionPhase::Release
        && (action == OUTSIDE_RELEASE_ACTION || (surfaces.open.is_some() && !inside_active));
    if outside {
        audio_drag_flush(snapshot, dispatcher);
        snapshot.audio_drag_slot = None;
        reset_audio_drag_projection();
        cancel_network_secret(snapshot, dispatcher);
        stop_bluetooth_discovery(snapshot, dispatcher);
        surfaces.close(runtime);
        return true;
    }
    if surfaces.open.is_none() {
        return true;
    }
    if action == "scroll"
        && matches!(
            surfaces.open,
            Some(QuickControlKind::Network | QuickControlKind::Bluetooth)
        )
    {
        if let Some(dy) = event
            .action
            .text
            .as_deref()
            .and_then(|text| text.split_once(','))
            .and_then(|(_, dy)| dy.parse::<f32>().ok())
        {
            if surfaces.open == Some(QuickControlKind::Bluetooth) {
                if snapshot
                    .bluetooth_page
                    .scroll(&snapshot.system.bluetooth, dy)
                {
                    snapshot.bluetooth_forget_confirmation = None;
                    *reprojection = true;
                }
            } else {
                scroll_network_rows(snapshot, dy);
                *reprojection = true;
            }
        }
        return true;
    }
    if action == "scroll" && surfaces.open == Some(QuickControlKind::Audio) {
        if let Some(dy) = event
            .action
            .text
            .as_deref()
            .and_then(|text| text.split_once(','))
            .and_then(|(_, dy)| dy.parse::<f32>().ok())
        {
            if snapshot.equalizer.picker_is_open() {
                if snapshot.equalizer.scroll_picker(dy) {
                    *reprojection = true;
                }
            } else {
                scroll_audio_rows(snapshot, dy);
            }
        }
        return true;
    }
    // Typed keys drive the audio focus model only; the keyboard.input text copy of a
    // key is not applied here, so each press is delivered once.
    // Power card: Tab walks the six stops; Enter or Space on the focused stop activates it
    // (keyboard.input Release below). Escape closes through that same keyboard.input path.
    if action == "__flamewm.ui.key"
        && event.action.phase == ActionPhase::Press
        && surfaces.open == Some(QuickControlKind::Battery)
    {
        if let Some(payload) = event.action.text.as_deref() {
            if let Some(next) = power_key_action(payload, snapshot.power_focus) {
                snapshot.power_focus = Some(next);
                *focus_pending = true;
            }
        }
        return true;
    }
    // Wi-Fi card: Tab, Shift+Tab, Up and Down walk the rows unless the filter or secret field has focus.
    if action == "__flamewm.ui.key"
        && event.action.phase == ActionPhase::Press
        && surfaces.open == Some(QuickControlKind::Network)
        && !snapshot.network_secret_focused
        && !snapshot.network_filter_focused
    {
        if let Some(payload) = event.action.text.as_deref() {
            let rows = network_row_count(snapshot);
            if let Some(next) = network_focus_after_key(payload, snapshot.network_focus, rows) {
                snapshot.network_focus = Some(next);
                *focus_pending = true;
                return true;
            }
        }
    }
    if action == "__flamewm.ui.key"
        && event.action.phase == ActionPhase::Press
        && surfaces.open == Some(QuickControlKind::Audio)
    {
        if let Some(payload) = event.action.text.as_deref() {
            let focus_before = snapshot.audio_focus_slot;
            if let Some(request) = audio_key_request(snapshot, payload) {
                let volume_write =
                    crate::taskbar::status::audio::pending_volume(&request).is_some();
                let unmute = focus_before
                    .filter(|_| volume_write)
                    .and_then(|slot| unmute_before_volume(snapshot, slot));
                if let Some(unmute) = unmute {
                    crate::control_actions::enqueue_action(dispatcher, unmute);
                }
                crate::control_actions::enqueue_action(dispatcher, request);
            }
            // Slider and mute keys change nothing projected until the backend ack (which sets
            // the full flag); only a moved focus stop needs a repaint, and only of the ring.
            if snapshot.audio_focus_slot != focus_before {
                *focus_pending = true;
            }
        }
        return true;
    }
    if action == "__flamewm.ui.key"
        && event.action.phase == ActionPhase::Press
        && surfaces.open == Some(QuickControlKind::Calendar)
    {
        if let Some(payload) = event.action.text.as_deref() {
            if let Some((_, key)) = flamewm_shell::launcher::parse_typed_key(payload) {
                let calendar_action = match key {
                    "PageUp" => Some("calendar.prev"),
                    "PageDown" => Some("calendar.next"),
                    "Home" => Some("calendar.today"),
                    _ => None,
                };
                if let Some(calendar_action) = calendar_action {
                    snapshot
                        .calendar
                        .apply(calendar_action, crate::projection::local_date());
                    *reprojection = true;
                    return true;
                }
            }
        }
    }
    // A drag owns the pointer until release: motion keeps routing to the grabbed
    // slot even when the pointer leaves its track; release or close ends it.
    match event.action.phase {
        ActionPhase::Press => {
            if let Some((slot, "set")) = audio_slot_command(action) {
                snapshot.audio_drag_slot = Some(slot);
                let request = audio_pointer_request(snapshot, slot, event.action.x);
                audio_volume_write(snapshot, dispatcher, slot, request);
            } else if let Some(band) = equalizer::band_command(action) {
                snapshot.equalizer.begin_drag(band, event.action.y);
                *reprojection = true;
            }
        }
        ActionPhase::Motion => {
            if let Some(slot) = snapshot.audio_drag_slot {
                let request = audio_pointer_request(snapshot, slot, event.action.x);
                audio_volume_write(snapshot, dispatcher, slot, request);
            }
            if snapshot.equalizer.drag_to(event.action.y) {
                *reprojection = true;
            }
        }
        ActionPhase::Release => {
            audio_drag_flush(snapshot, dispatcher);
            snapshot.audio_drag_slot = None;
            snapshot.equalizer.end_drag();
        }
        ActionPhase::Hover => {}
    }
    if event.action.phase == ActionPhase::Release && event.action.inside {
        match action {
            "audio.tab.devices" | "audio.tab.apps" => {
                if select_audio_tab(snapshot, action) {
                    *reprojection = true;
                }
            }
            "audio.raise.toggle" => toggle_audio_raise(snapshot, dispatcher),
            "audio.eq.open" | "audio.eq.back" | "eq.toggle" | "eq.picker.toggle"
            | "eq.preset.prev" | "eq.preset.next" | "eq.save" | "eq.delete" => {
                snapshot.equalizer.apply_action(action);
                *reprojection = true;
            }
            value if value.starts_with("eq.pick.") => {
                snapshot.equalizer.apply_action(value);
                *reprojection = true;
            }
            "network.filter.clear" => snapshot.network_query.filter.clear(),
            "network.filter.focus" | "network.secret.focus" | "weather.location.focus" => {}
            value if value.starts_with("weather.location.pick.") => {
                if let Ok(index) = value["weather.location.pick.".len()..].parse::<usize>() {
                    pick_weather_location(snapshot, index, dispatcher);
                }
                *reprojection = true;
            }
            "network.secret.cancel" => {
                cancel_network_secret(snapshot, dispatcher);
                return true;
            }
            "network.hidden.open" => {
                open_hidden_join(snapshot);
                *reprojection = true;
                return true;
            }
            "network.portal.open" => {
                open_captive_portal(snapshot);
                *reprojection = true;
                return true;
            }
            "network.disconnect" => {
                // Cancel the pending secret prompt, then fall through to the shared
                // labelled network-action dispatch below so a refused enqueue still
                // yields one visible terminal outcome instead of being dropped.
                cancel_network_secret(snapshot, dispatcher);
            }
            value
                if value.starts_with("network.row.forget.")
                    || value == "network.connected.forget" =>
            {
                handle_network_row_forget(value, snapshot, dispatcher);
                *reprojection = true;
                return true;
            }
            value if value.starts_with("network.saved.forget.") => {
                let slot = value["network.saved.forget.".len()..]
                    .parse::<usize>()
                    .ok()
                    .and_then(|slot| slot.checked_sub(1));
                if let Some(profile) =
                    slot.and_then(|slot| snapshot.system.network.wifi_profiles.get(slot))
                {
                    if profile.active {
                        snapshot.network_action_error = Some("Disconnect first".to_owned());
                    } else {
                        let identity = (profile.path.clone(), snapshot.system.network.generation);
                        if snapshot.network_forget_confirmation.as_ref() == Some(&identity) {
                            if let Some(request) = helper_control_request(action, snapshot) {
                                crate::control_actions::enqueue_network_action(
                                    dispatcher, "Forget", request,
                                );
                            }
                            snapshot.network_forget_confirmation = None;
                        } else {
                            snapshot.network_forget_confirmation = Some(identity);
                        }
                    }
                }
                *reprojection = true;
                return true;
            }
            value if value.starts_with("bluetooth.device.forget.") => {
                let slot = value["bluetooth.device.forget.".len()..]
                    .parse::<usize>()
                    .ok();
                if let Some(device) = slot
                    .and_then(|slot| {
                        snapshot
                            .bluetooth_page
                            .device(&snapshot.system.bluetooth, slot)
                    })
                    .filter(|device| device.paired)
                {
                    let identity = (device.path.clone(), snapshot.system.revision);
                    if snapshot.bluetooth_forget_confirmation.as_ref() == Some(&identity) {
                        if let Some(request) = helper_control_request(action, snapshot) {
                            crate::control_actions::enqueue_action(dispatcher, request);
                        }
                        snapshot.bluetooth_forget_confirmation = None;
                    } else {
                        snapshot.bluetooth_forget_confirmation = Some(identity);
                    }
                }
                *reprojection = true;
                return true;
            }
            "network.secret.submit" => {
                *reprojection = true;
                return submit_network_secret(snapshot, dispatcher);
            }
            value if value.starts_with("network.filter.") => {
                value["network.filter.".len()..].clone_into(&mut snapshot.network_query.filter);
                snapshot.network_scroll_offset = 0;
            }
            value if value.starts_with("network.details.") => {
                // ">" toggles the expanded row by AP path; the list itself is unchanged.
                if let Ok(slot) = value["network.details.".len()..].parse::<usize>() {
                    let path = slot.checked_sub(1).and_then(|slot| {
                        crate::taskbar::status::network::project_visible_rows(
                            &snapshot.system,
                            &snapshot.network_query,
                            snapshot.network_scroll_offset,
                        )
                        .get(slot)
                        .map(|row| row.path.clone())
                    });
                    if let Some(path) = path {
                        snapshot.network_details_path =
                            if snapshot.network_details_path.as_ref() == Some(&path) {
                                None
                            } else {
                                Some(path)
                            };
                    }
                }
                *reprojection = true;
            }
            value if value.starts_with("calendar.") => {
                let before = snapshot.calendar.clone();
                snapshot
                    .calendar
                    .apply(value, crate::projection::local_date());
                if snapshot.calendar != before {
                    *reprojection = true;
                }
            }
            _ => {}
        }
        if let Some(request) = helper_control_request(action, snapshot) {
            // Volume hotkeys write the default sink: unmute a muted sink first (slider rule).
            if matches!(action, "volume.up" | "volume.down") {
                if let Some(unmute) =
                    default_sink_unmute(&snapshot.system, &mut snapshot.audio_unmute_sent)
                {
                    crate::control_actions::enqueue_action(dispatcher, unmute);
                }
            }
            if let Some(label) = network_action_label(action) {
                snapshot.network_action_error = None;
                crate::control_actions::enqueue_network_action(dispatcher, label, request);
            } else {
                crate::control_actions::enqueue_action(dispatcher, request);
            }
        } else if network_action_label(action).is_some() {
            // Unresolvable target (stale row, offline adapter): say so instead of doing nothing.
            snapshot.network_action_error = Some(format!(
                "{} unavailable: network is not ready",
                network_action_label(action).unwrap_or("Network")
            ));
            *reprojection = true;
        }
    }
    true
}

/// User-facing name of a popup network action that talks to the provider, or `None` for
/// presentation-only actions (filter, details, secret entry).
fn network_action_label(action: &str) -> Option<&'static str> {
    if action == "network.scan" {
        Some("Refresh")
    } else if action == "network.disconnect" {
        Some("Disconnect")
    } else if action == "network.wifi.toggle" {
        Some("Wi-Fi change")
    } else if action.starts_with("network.connect.") {
        Some("Connect")
    } else if action.starts_with("network.saved.autoconnect.") {
        Some("Autoconnect change")
    } else {
        None
    }
}

/// Opens the validated sign-in URL with the desktop's handler. A failed spawn is reported on the
/// popup's action line; a missing or unsafe URL does nothing.
fn open_captive_portal(snapshot: &mut QuickControlSnapshot) {
    let Some(url) = crate::projection::captive_portal_url(&snapshot.system.network) else {
        return;
    };
    if let Err(error) = flamewm_applications::open_target(std::ffi::OsStr::new(url)) {
        snapshot.network_action_error = Some(format!(
            "Could not open the sign-in page: {}",
            error.message
        ));
    }
}

/// The password surface owns input until it closes. Key text never enters the
/// document or logs, and a cancelled identity cannot immediately reopen.
fn route_password_event(
    event: &flamewm_ui_x11::SurfaceEvent,
    surfaces: &mut HelperSurfaces,
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    reprojection: &mut bool,
) -> bool {
    let action = event.action.action.as_str();
    let release = event.action.phase == ActionPhase::Release;
    // The dialog's mode and the stop under focus decide where keys and clicks go.
    let hidden = hidden_join_active(snapshot);
    let focus_stop = password_stop(hidden, surfaces.password_focus);
    let mut cancel = release
        && (action == OUTSIDE_RELEASE_ACTION
            || (action != "keyboard.input"
                && Some(event.surface) == surfaces.password_dialog
                && !event.action.inside));
    let mut submit = false;
    if action == "__flamewm.ui.key" && event.action.phase == ActionPhase::Press {
        if let Some(payload) = event.action.text.as_deref() {
            if let Some(next) = flamewm_shell::focus_keys::tab_focus_after(
                payload,
                Some(surfaces.password_focus),
                password_stops(hidden).len(),
            ) {
                surfaces.password_focus = next;
                *reprojection = true;
            }
        }
        return true;
    }
    if action == "keyboard.input" && release {
        if let Some(text) = event.action.text.as_deref() {
            let printable = !text.chars().any(char::is_control);
            match text {
                "\u{1b}" => cancel = true,
                "\r" | "\n" => {
                    if focus_stop == PasswordStop::Cancel {
                        cancel = true;
                    } else {
                        submit = true;
                    }
                }
                "\u{8}" | "\u{7f}" if focus_stop == PasswordStop::Ssid => {
                    snapshot.network_hidden_ssid.pop();
                    *reprojection = true;
                }
                "\u{8}" | "\u{7f}" if focus_stop == PasswordStop::Secret => {
                    snapshot.network_secret.pop();
                    snapshot.network_secret_masked_len = snapshot.network_secret.chars().count();
                    *reprojection = true;
                }
                " " if focus_stop == PasswordStop::Cancel => cancel = true,
                " " if focus_stop == PasswordStop::Submit => submit = true,
                text if printable && focus_stop == PasswordStop::Ssid => {
                    if push_hidden_ssid(snapshot, text) {
                        snapshot.network_secret_error = false;
                    }
                    *reprojection = true;
                }
                text if printable && focus_stop == PasswordStop::Secret => {
                    if snapshot.network_secret.push_within_limit(text) {
                        snapshot.network_secret_masked_len =
                            snapshot.network_secret.chars().count();
                        snapshot.network_secret_error = false;
                    }
                    *reprojection = true;
                }
                _ => {}
            }
        }
    }
    if release && Some(event.surface) == surfaces.password_dialog && event.action.inside {
        match action {
            "wifi.password.focus" => {
                surfaces.password_focus = password_stop_index(hidden, PasswordStop::Secret);
                *reprojection = true;
            }
            "wifi.ssid.focus" => {
                surfaces.password_focus = password_stop_index(hidden, PasswordStop::Ssid);
                *reprojection = true;
            }
            "wifi.password.cancel" => cancel = true,
            "wifi.password.submit" => submit = true,
            _ => {}
        }
    }
    if cancel {
        surfaces.password_dismissed = surfaces.password_identity;
        if hidden {
            close_hidden_join(snapshot);
        } else {
            cancel_network_secret(snapshot, dispatcher);
        }
        *reprojection = true;
    } else if submit {
        if hidden {
            submit_hidden_join(snapshot, dispatcher);
        } else {
            submit_network_secret(snapshot, dispatcher);
        }
        *reprojection = true;
    }
    true
}
