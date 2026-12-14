use super::*;

/// Minimum spacing between repeated Bluetooth discovery starts for one outstanding
/// request. The requested flag alone used to suppress every repeat, which also hid a
/// genuinely stale request; retrying at most once per window keeps the bounded mutation
/// queue protected without permanent suppression.
const BLUETOOTH_START_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

std::thread_local! {
    /// Snapshot identity and when its last discovery start was accepted by the queue.
    /// Module-local because the snapshot carries no general-purpose enqueue timestamp;
    /// keying on the snapshot address keeps separate helper instances independent.
    static BLUETOOTH_START_ENQUEUED: std::cell::Cell<Option<(usize, std::time::Instant)>> =
        const { std::cell::Cell::new(None) };
}

fn bluetooth_snapshot_identity(snapshot: &QuickControlSnapshot) -> usize {
    std::ptr::from_ref(snapshot) as usize
}

fn bluetooth_start_recently_enqueued(snapshot: &QuickControlSnapshot) -> bool {
    let identity = bluetooth_snapshot_identity(snapshot);
    BLUETOOTH_START_ENQUEUED.with(|cell| {
        cell.get().is_some_and(|(enqueued_for, at)| {
            enqueued_for == identity && at.elapsed() < BLUETOOTH_START_RETRY_WINDOW
        })
    })
}

fn record_bluetooth_start_enqueued(snapshot: &QuickControlSnapshot) {
    let identity = bluetooth_snapshot_identity(snapshot);
    BLUETOOTH_START_ENQUEUED.with(|cell| cell.set(Some((identity, std::time::Instant::now()))));
}

fn clear_bluetooth_start_fence(snapshot: &QuickControlSnapshot) {
    let identity = bluetooth_snapshot_identity(snapshot);
    BLUETOOTH_START_ENQUEUED.with(|cell| {
        if cell
            .get()
            .is_some_and(|(enqueued_for, _)| enqueued_for == identity)
        {
            cell.set(None);
        }
    });
}

fn cancel_network_secret(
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
/// [`BLUETOOTH_START_RETRY_WINDOW`] so the bounded queue is protected but a stale
/// request still retries. The backend dedups a repeated start or stop as a second
/// line of defence; the requested flag is cleared when a snapshot confirms discovery.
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
        if snapshot.bluetooth_discovery_requested && bluetooth_start_recently_enqueued(snapshot) {
            return;
        }
    } else {
        // Nothing to stop: not discovering per snapshot and no start in flight.
        if !snapshot.system.bluetooth.discovering && !snapshot.bluetooth_discovery_requested {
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
        if queued {
            record_bluetooth_start_enqueued(snapshot);
        } else {
            clear_bluetooth_start_fence(snapshot);
        }
    } else {
        // Stop not queued -> still requested, so the next stop event retries.
        snapshot.bluetooth_discovery_requested = !queued;
        clear_bluetooth_start_fence(snapshot);
    }
}

/// Ends a Bluetooth-tab visibility episode with a discovery stop.
pub(crate) fn stop_bluetooth_discovery(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    if snapshot.network_tab == NetworkTab::Bluetooth {
        set_bluetooth_discovery(snapshot, dispatcher, false);
    }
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
) -> bool {
    sync_network_secret(snapshot);
    if surfaces.open != Some(QuickControlKind::Audio) {
        snapshot.audio_focus_slot = None;
        snapshot.audio_key_base = None;
        audio_drag_flush(snapshot, dispatcher);
    }
    if surfaces.open != Some(QuickControlKind::Battery) {
        snapshot.power_focus = None;
    }
    if surfaces.open != Some(QuickControlKind::Network) {
        snapshot.network_focus = None;
    }
    // The Bluetooth tab is visible: discovery runs for this visibility episode.
    // A popup opened straight onto the tab reaches this sync on its first event;
    // tab switches below start it on the switch event itself.
    if surfaces.open == Some(QuickControlKind::Network)
        && snapshot.network_tab == NetworkTab::Bluetooth
    {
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
            // The row ring addresses the visible Wi-Fi list only: on the Bluetooth tab those
            // rows are hidden, so Enter would otherwise act on an invisible target.
            if surfaces.open == Some(QuickControlKind::Network)
                && snapshot.network_tab == NetworkTab::Wifi
                && !network_typing
            {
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
                snapshot.network_secret.push_str(text);
                snapshot.network_secret_masked_len = snapshot.network_secret.chars().count();
                snapshot.network_secret_error = false;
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
        cancel_network_secret(snapshot, dispatcher);
        stop_bluetooth_discovery(snapshot, dispatcher);
        surfaces.close(runtime);
        return true;
    }
    if surfaces.open.is_none() {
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
            scroll_audio_rows(snapshot, dy);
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
                *reprojection = true;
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
            if let Some((_, key)) = flamewm_shell::launcher::parse_typed_key(payload) {
                let next = match (snapshot.network_tab, key) {
                    (NetworkTab::Wifi, "Right") => Some(NetworkTab::Bluetooth),
                    (NetworkTab::Bluetooth, "Left") => Some(NetworkTab::Wifi),
                    _ => None,
                };
                if let Some(next) = next {
                    cancel_network_secret(snapshot, dispatcher);
                    snapshot.network_tab = next;
                    snapshot.network_focus = None;
                    set_bluetooth_discovery(snapshot, dispatcher, next == NetworkTab::Bluetooth);
                    *reprojection = true;
                    return true;
                }
            }
            // The row ring exists only on the Wi-Fi tab; Left/Right above switch tabs.
            if snapshot.network_tab == NetworkTab::Wifi {
                let rows = network_row_count(snapshot);
                if let Some(next) = network_focus_after_key(payload, snapshot.network_focus, rows) {
                    snapshot.network_focus = Some(next);
                    *reprojection = true;
                    return true;
                }
            }
        }
    }
    if action == "__flamewm.ui.key"
        && event.action.phase == ActionPhase::Press
        && surfaces.open == Some(QuickControlKind::Audio)
    {
        if let Some(payload) = event.action.text.as_deref() {
            if let Some(request) = audio_key_request(snapshot, payload) {
                crate::control_actions::enqueue_action(dispatcher, request);
            }
            *reprojection = true;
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
                audio_drag_write(snapshot, dispatcher, request);
            }
        }
        ActionPhase::Motion => {
            if let Some(slot) = snapshot.audio_drag_slot {
                let request = audio_pointer_request(snapshot, slot, event.action.x);
                audio_drag_write(snapshot, dispatcher, request);
            }
        }
        ActionPhase::Release => {
            audio_drag_flush(snapshot, dispatcher);
            snapshot.audio_drag_slot = None;
        }
        ActionPhase::Hover => {}
    }
    if event.action.phase == ActionPhase::Release && event.action.inside {
        match action {
            "network.tab.wifi" | "network.tab.bluetooth" => {
                if select_network_tab(snapshot, action) {
                    set_bluetooth_discovery(
                        snapshot,
                        dispatcher,
                        snapshot.network_tab == NetworkTab::Bluetooth,
                    );
                    *reprojection = true;
                }
            }
            "audio.back" => {
                cancel_network_secret(snapshot, dispatcher);
                surfaces.close(runtime);
            }
            "audio.tab.devices" | "audio.tab.apps" => {
                if select_audio_tab(snapshot, action) {
                    *reprojection = true;
                }
            }
            "audio.raise.toggle" => toggle_audio_raise(snapshot, dispatcher),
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
            "network.disconnect" => {
                // Cancel the pending secret prompt, then fall through to the shared
                // labelled network-action dispatch below so a refused enqueue still
                // yields one visible terminal outcome instead of being dropped.
                cancel_network_secret(snapshot, dispatcher);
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
                    .ok()
                    .and_then(|slot| slot.checked_sub(1))
                    .filter(|slot| *slot < 5);
                if let Some(device) = slot
                    .filter(|_| {
                        snapshot.system.bluetooth.available && snapshot.system.bluetooth.powered
                    })
                    .and_then(|slot| {
                        snapshot
                            .system
                            .bluetooth
                            .devices
                            .iter()
                            .filter(|device| device.paired)
                            .nth(slot)
                    })
                {
                    let identity = (device.address.clone(), snapshot.system.revision);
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
            "network.secret.visibility" => {
                snapshot.network_secret_visible = !snapshot.network_secret_visible;
                *reprojection = true;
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
                let before = snapshot.calendar;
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
        Some("Scan")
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
