use super::*;

pub(crate) fn clear_network_secret(snapshot: &mut QuickControlSnapshot) {
    snapshot.network_secret.clear();
    snapshot.network_secret_masked_len = 0;
    snapshot.network_secret_request = None;
    snapshot.network_secret_submit_id = None;
    snapshot.network_secret_error = false;
    snapshot.network_secret_focused = false;
}

/// Persists the chosen location, enables weather, and turns automatic location off so
/// the IP lookup cannot overwrite the manual pick. The popup shows Loading only after
/// the settings transaction is accepted (see [`finish_weather_pick`]).
pub(crate) fn pick_weather_location(
    snapshot: &mut QuickControlSnapshot,
    index: usize,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    let Some(pick) = weather_pick_for(snapshot, index) else {
        return;
    };
    snapshot.weather_search.reset();
    if crate::control_actions::enqueue_weather_pick(dispatcher, pick).is_none() {
        snapshot.weather_search.status = SearchStatus::SaveFailed;
    }
}

/// The settings transaction for picking result `index`, fenced on the settings revision
/// (the store's revision), not the system snapshot revision.
pub(crate) fn weather_pick_for(
    snapshot: &QuickControlSnapshot,
    index: usize,
) -> Option<crate::control_actions::WeatherPick> {
    let location = snapshot.weather_search.results.get(index).cloned()?;
    let mut settings = snapshot.weather.settings.clone();
    settings.location = Some(location);
    settings.enabled = true;
    Some(weather_pick(settings, snapshot.settings.revision, 0))
}

pub(crate) fn weather_pick(
    settings: flamewm_weather::weather::WeatherSettings,
    revision: u64,
    attempt: u8,
) -> crate::control_actions::WeatherPick {
    let mut changes = settings.to_changes();
    changes.push(flamewm_api::settings::SettingsChange {
        key: crate::weather_auto::AUTO_LOCATION_KEY.to_owned(),
        value: Some(SettingValue::Boolean(false)),
    });
    crate::control_actions::WeatherPick {
        request: ControlRequest::ApplySettings(flamewm_api::settings::SettingsTransaction {
            expected_revision: revision,
            changes,
            reset_section: None,
        }),
        settings,
        attempt,
    }
}

/// Revision a stale pick may retry against. Only a strictly newer, already-delivered snapshot
/// can resolve a stale revision: with no newer payload there is no bus read to perform and the
/// pick fails visibly instead.
pub(crate) fn weather_retry_revision(
    request: &ControlRequest,
    delivered_revision: u64,
) -> Option<u64> {
    let ControlRequest::ApplySettings(transaction) = request else {
        return None;
    };
    (delivered_revision > transaction.expected_revision).then_some(delivered_revision)
}

/// Applies one settled weather pick. A stale revision is resubmitted once against the
/// already-delivered settings revision; any other failure is shown in the picker.
pub(crate) fn finish_weather_pick(
    state: &mut HostState,
    outcome: crate::control_actions::WeatherPickOutcome,
) {
    match outcome.result {
        Ok(applied) => {
            if let Some(settings) = applied {
                state.snapshot.store_settings(settings);
            }
            state.snapshot.weather.settings = outcome.pick.settings.clone();
            state.snapshot.weather.state = if outcome.pick.settings.enabled {
                flamewm_weather::weather::WeatherState::Loading
            } else {
                flamewm_weather::weather::WeatherState::Disabled
            };
            if let Some(location) = outcome.pick.settings.location.clone() {
                // Drop pre-pick feeds still queued in the supervisor until the picked
                // location's authoritative feed arrives.
                state.snapshot.await_weather_location(location);
            }
            state.system_reprojection_pending = true;
        }
        Err(flamewm_api::error::ErrorCode::StaleRevision) if outcome.pick.attempt == 0 => {
            // The wake FD drains control signals before outcomes, so this revision is the
            // freshest delivered one. No connect/refetch happens on this callback.
            let Some(revision) =
                weather_retry_revision(&outcome.pick.request, state.snapshot.settings.revision)
            else {
                state.snapshot.weather_search.status = SearchStatus::SaveFailed;
                state.system_reprojection_pending = true;
                return;
            };
            let retry = weather_pick(outcome.pick.settings, revision, 1);
            let retried =
                crate::control_actions::enqueue_weather_pick(state.dispatcher.as_ref(), retry);
            if retried.is_none() {
                state.snapshot.weather_search.status = SearchStatus::SaveFailed;
                state.system_reprojection_pending = true;
            }
        }
        Err(_) => {
            state.snapshot.weather_search.status = SearchStatus::SaveFailed;
            state.system_reprojection_pending = true;
        }
    }
}

pub(crate) fn submit_network_secret(
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) -> bool {
    if snapshot.network_secret_submit_id.is_some() {
        return true;
    }
    let Some(identity) = snapshot.network_secret_request else {
        return true;
    };
    let pending_identity = snapshot
        .system
        .network
        .pending_secret
        .as_ref()
        .map(|pending| (pending.request_id, snapshot.system.network.generation));
    if pending_identity != Some(identity) {
        // The dialog's identity no longer matches the shown request: never send its secret
        // to a different network.
        snapshot.network_secret.clear();
        snapshot.network_secret_masked_len = 0;
        snapshot.network_secret_error = true;
        return true;
    }
    let Some(request) = network_secret_submit_request(
        identity,
        snapshot.network_secret.as_str(),
        snapshot.system.revision,
    ) else {
        // Empty secret: keep the prompt and report it; never submit.
        snapshot.network_secret_error = true;
        return true;
    };
    snapshot.network_secret_submit_id =
        crate::control_actions::enqueue_network_secret(dispatcher, identity, request);
    snapshot.network_secret.clear();
    snapshot.network_secret_masked_len = 0;
    if snapshot.network_secret_submit_id.is_none() {
        snapshot.network_secret_error = true;
    }
    true
}

/// Builds the `SecretAgent` submit for the pending identity. An empty password is
/// never a valid secured-AP credential, so it yields no request.
pub(crate) fn network_secret_submit_request(
    identity: (u64, u64),
    secret: &str,
    expected_revision: u64,
) -> Option<ControlRequest> {
    if secret.is_empty() {
        return None;
    }
    let (request_id, generation) = identity;
    Some(ControlRequest::SystemAction {
        action: flamewm_api::system::SystemAction::SubmitNetworkSecret {
            request_id,
            generation,
            secret: secret.to_owned(),
        },
        expected_revision,
    })
}

pub(crate) fn sync_network_secret(snapshot: &mut QuickControlSnapshot) {
    let key = snapshot
        .system
        .network
        .pending_secret
        .as_ref()
        .map(|pending| (pending.request_id, snapshot.system.network.generation));
    // The backend can clear pending_secret before the submit reply arrives.
    // Keep the identity until that reply settles so it cannot be mistaken for a stale result.
    if key.is_none() && snapshot.network_secret_submit_id.is_some() {
        return;
    }
    if snapshot.network_secret_request != key {
        clear_network_secret(snapshot);
        snapshot.network_secret_focused = false;
        snapshot.network_filter_focused = false;
        snapshot.network_secret_request = key;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_pick_retries_only_with_a_delivered_newer_revision() {
        // A slow or missing service supplies no newer snapshot: no retry, hence no blocking
        // GetSettings from the wake FD. A delivered bump is enough to retry off-thread.
        let pick = weather_pick(Default::default(), 7, 0);
        assert_eq!(weather_retry_revision(&pick.request, 7), None);
        assert_eq!(weather_retry_revision(&pick.request, 6), None);
        assert_eq!(weather_retry_revision(&pick.request, 8), Some(8));
    }
}

/// Resolve the visible row to the provider's saved profile identity. Never use
/// the displayed SSID or a positional saved-profile index for deletion.
fn network_row_profile(snapshot: &QuickControlSnapshot, action: &str) -> Option<String> {
    use crate::taskbar::status::network::{connected_row, project_visible_rows};
    let row = if action == "network.connected.forget" {
        connected_row(&snapshot.system)
    } else {
        let slot = action
            .strip_prefix("network.row.forget.")?
            .parse::<usize>()
            .ok()?
            .checked_sub(1)?;
        project_visible_rows(
            &snapshot.system,
            &snapshot.network_query,
            snapshot.network_scroll_offset,
        )
        .into_iter()
        .nth(slot)
    }?;
    if row.profile_path.is_empty() {
        return None;
    }
    snapshot
        .system
        .network
        .wifi_profiles
        .iter()
        .find(|profile| profile.path == row.profile_path)
        .map(|profile| profile.path.clone())
}

/// The second activation confirms the same profile in the same NM generation.
/// `NetworkManager` deletes an active profile as well, disconnecting it if needed.
pub(crate) fn handle_network_row_forget(
    action: &str,
    snapshot: &mut QuickControlSnapshot,
    dispatcher: Option<&std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
) {
    let Some(path) = network_row_profile(snapshot, action) else {
        snapshot.network_forget_confirmation = None;
        return;
    };
    let generation = snapshot.system.network.generation;
    if snapshot.network_forget_confirmation.as_ref() == Some(&(path.clone(), generation)) {
        let request = ControlRequest::SystemAction {
            action: flamewm_api::system::SystemAction::ForgetWifiProfile {
                profile_path: path,
                generation,
            },
            expected_revision: snapshot.system.revision,
        };
        crate::control_actions::enqueue_network_action(dispatcher, "Forget", request);
        snapshot.network_forget_confirmation = None;
    } else {
        snapshot.network_forget_confirmation = Some((path, generation));
    }
}

/// Scroll by whole rows, clamping to the filtered list and the current card size.
pub(crate) fn scroll_network_rows(snapshot: &mut QuickControlSnapshot, dy: f32) {
    use crate::taskbar::status::network::{
        filtered_network_count, network_viewport_height, NETWORK_ROW_PITCH,
    };
    use flamewm_ui_core::virtual_list::VirtualListModel;
    if dy == 0.0 {
        return;
    }
    let network = &snapshot.system.network;
    // The projection's pixel model sets the limit: the last row can scroll fully into view
    // and no further, even when the card is not a whole number of rows tall.
    let model = VirtualListModel {
        row_count: filtered_network_count(network, &snapshot.network_query),
        row_height: NETWORK_ROW_PITCH,
        viewport_height: network_viewport_height(network),
        scroll_offset: snapshot.network_scroll_offset,
    };
    let max_offset = VirtualListModel {
        scroll_offset: u32::MAX,
        ..model
    }
    .clamped_offset();
    // A rescan can shrink the list under a stored offset past its end. Step from the offset the
    // user sees, so the first notch moves the list instead of being spent on the stale position.
    let row = (model.clamped_offset() / NETWORK_ROW_PITCH) as usize;
    let next = if dy > 0.0 {
        row.saturating_add(1)
    } else {
        row.saturating_sub(1)
    };
    snapshot.network_scroll_offset = (next as u32)
        .saturating_mul(NETWORK_ROW_PITCH)
        .min(max_offset);
}

#[cfg(test)]
mod row_tests {
    use super::*;

    #[test]
    fn forget_targets_the_matched_profile_not_the_ssid_or_list_position() {
        let mut snapshot = QuickControlSnapshot::new(Default::default());
        let network = &mut std::rc::Rc::make_mut(&mut snapshot.system).network;
        network.generation = 3;
        network.access_points = vec![flamewm_api::system::NetworkAccessPointSnapshot {
            path: "/ap/1".into(),
            ssid: "Home".into(),
            profile_path: "/settings/42".into(),
            known: true,
            ..Default::default()
        }];
        network.wifi_profiles = vec![
            flamewm_api::system::WifiProfileSnapshot {
                path: "/settings/7".into(),
                id: "Home".into(),
                ..Default::default()
            },
            flamewm_api::system::WifiProfileSnapshot {
                path: "/settings/42".into(),
                id: "Custom name".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            network_row_profile(&snapshot, "network.row.forget.1").as_deref(),
            Some("/settings/42")
        );
        handle_network_row_forget("network.row.forget.1", &mut snapshot, None);
        assert_eq!(
            snapshot.network_forget_confirmation,
            Some(("/settings/42".to_owned(), 3))
        );
        assert_eq!(network_row_profile(&snapshot, "network.row.forget.2"), None);
    }

    #[test]
    fn scrolling_reaches_the_last_filtered_network_and_clamps() {
        let mut snapshot = QuickControlSnapshot::new(Default::default());
        let network = &mut std::rc::Rc::make_mut(&mut snapshot.system).network;
        network.access_points = (0..12)
            .map(|i| flamewm_api::system::NetworkAccessPointSnapshot {
                path: format!("/ap/{i}"),
                ssid: format!("Network {i}"),
                ..Default::default()
            })
            .collect();
        for _ in 0..20 {
            scroll_network_rows(&mut snapshot, 1.0);
        }
        // 12 rows are 600px of content. The disconnected card list is 336px (286px plus one
        // row), so scrolling stops at 264px, which brings the last row (ending at 598px) into view.
        assert_eq!(snapshot.network_scroll_offset, 264);
        for _ in 0..20 {
            scroll_network_rows(&mut snapshot, -1.0);
        }
        assert_eq!(snapshot.network_scroll_offset, 0);
    }

    #[test]
    fn first_notch_after_a_rescan_shrinks_the_list_moves_the_visible_rows() {
        let mut snapshot = QuickControlSnapshot::new(Default::default());
        let network = &mut std::rc::Rc::make_mut(&mut snapshot.system).network;
        network.access_points = (0..9)
            .map(|i| flamewm_api::system::NetworkAccessPointSnapshot {
                path: format!("/ap/{i}"),
                ssid: format!("Network {i}"),
                ..Default::default()
            })
            .collect();
        // 9 rows are 450px; the 336px card clamps the offset to 114. The stored 264 is stale.
        snapshot.network_scroll_offset = 264;
        scroll_network_rows(&mut snapshot, -1.0);
        assert_eq!(snapshot.network_scroll_offset, 50);
    }
}
