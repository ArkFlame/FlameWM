use super::*;

/// Width of the battery menu progress track: `.battery-track` is `width:260px`
/// in `ui/shell/battery.html`. The fill height is [`crate::projection::BATTERY_PROGRESS_HEIGHT`].
const BATTERY_TRACK_WIDTH: f32 = 260.0;

thread_local! {
    /// Projection-local drag state. `latest` is the single owner of the newest user drag
    /// value, recorded on every pointer write whether the 30 ms gate still holds it in
    /// `audio_drag_pending` or already sent it. `last_reprojected` only deduplicates
    /// ticks within one percent step and never supplies the projected value.
    static DRAG_PROJECTION: std::cell::RefCell<DragProjection> = const {
        std::cell::RefCell::new(DragProjection {
            latest: None,
            last_reprojected: None,
        })
    };
}

#[derive(Clone, Copy)]
struct OptimisticDrag {
    target: flamewm_api::system::AudioTarget,
    percent: u8,
    generation: u64,
    server_generation: u64,
}

struct DragProjection {
    latest: Option<OptimisticDrag>,
    last_reprojected: Option<(flamewm_api::system::AudioTarget, u8)>,
}

/// Records the newest pointer value for the active audio drag. Called on every Press
/// and Motion write, gated or sent, so the optimistic thumb never lags a sent write.
pub(crate) fn record_audio_drag(snapshot: &QuickControlSnapshot, request: &ControlRequest) {
    let Some((target, percent)) = crate::taskbar::status::audio::pending_volume(request) else {
        return;
    };
    let audio = &snapshot.system.audio;
    DRAG_PROJECTION.with(|state| {
        state.borrow_mut().latest = Some(OptimisticDrag {
            target,
            percent,
            generation: audio.generation,
            server_generation: audio.server_generation,
        });
    });
}

/// Drops every drag projection cache. Called on popup close and helper/server generation
/// changes, the same boundaries that invalidate the snapshot drag state.
pub(crate) fn reset_audio_drag_projection() {
    DRAG_PROJECTION.with(|state| {
        let mut state = state.borrow_mut();
        state.latest = None;
        state.last_reprojected = None;
    });
}

fn current_optimistic_drag(
    snapshot: &QuickControlSnapshot,
    state: &DragProjection,
) -> Option<(flamewm_api::system::AudioTarget, u8)> {
    // While the pointer is held the newest user value wins over any late ack.
    snapshot.audio_drag_slot?;
    let latest = state.latest?;
    let audio = &snapshot.system.audio;
    if latest.generation != audio.generation || latest.server_generation != audio.server_generation
    {
        return None;
    }
    Some((latest.target, latest.percent))
}

/// Value to project for the actively dragged row: the newest user value while the pointer
/// is held. Only the dragged target is affected; every other row still reads the confirmed
/// snapshot. After release no optimistic value is returned, so the confirmed snapshot is
/// authoritative as soon as its ack arrives with no permanent override.
fn optimistic_drag(
    snapshot: &QuickControlSnapshot,
) -> Option<(flamewm_api::system::AudioTarget, u8)> {
    DRAG_PROJECTION.with(|state| current_optimistic_drag(snapshot, &state.borrow()))
}

/// True when tick must reproject the audio popup. Motion inside one percent step maps
/// to the same value and does not redraw. A clear is not a reprojection by itself; it
/// reprojects only when the dropped optimistic pixel would otherwise disagree with the
/// confirmed snapshot (for example a late ack already landed while the pointer was held).
pub(crate) fn audio_drag_reprojection_needed(snapshot: &QuickControlSnapshot) -> bool {
    let audio = &snapshot.system.audio;
    DRAG_PROJECTION.with(|state| {
        let mut state = state.borrow_mut();
        let optimistic = current_optimistic_drag(snapshot, &state);
        let previous = state.last_reprojected;
        if previous == optimistic {
            return false;
        }
        state.last_reprojected = optimistic;
        if optimistic.is_some() {
            return true;
        }
        let Some((target, percent)) = previous else {
            return false;
        };
        crate::taskbar::status::audio::target_volume(audio, target) != Some(percent)
    })
}

fn optimistic_audio(snapshot: &QuickControlSnapshot) -> Option<flamewm_api::system::AudioSnapshot> {
    let (target, percent) = optimistic_drag(snapshot)?;
    crate::taskbar::status::audio::optimistic_volume(&snapshot.system.audio, target, percent)
}

fn shell_snapshot(
    system: std::rc::Rc<flamewm_api::system::SystemSnapshot>,
) -> crate::runtime::ShellSnapshot {
    crate::runtime::ShellSnapshot {
        displays: flamewm_api::display::DisplaySnapshot {
            generation: 0,
            outputs: Vec::new(),
            pending: None,
        },
        panels: flamewm_api::panels::PanelsSnapshot {
            revision: 0,
            panels: Vec::new(),
            tasks: Vec::new(),
            pinned_apps: Vec::new(),
        },
        windows: Vec::new(),
        applications: Vec::new(),
        workspaces: None,
        session: flamewm_api::session::SessionCapabilities::default(),
        system,
    }
}

pub(crate) fn project_snapshot(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    snapshot: &QuickControlSnapshot,
    icons: &mut crate::projection::AudioIcons,
    kind: QuickControlKind,
) -> Result<(), String> {
    let shell = shell_snapshot(std::rc::Rc::clone(&snapshot.system));
    runtime
        .with_document(surface, |document| {
            let root = match kind {
                QuickControlKind::Audio => "audio-popup",
                QuickControlKind::Network => "wifi-popup",
                QuickControlKind::Bluetooth => "bluetooth-popup",
                QuickControlKind::Calendar => "clock-popup",
                QuickControlKind::Battery => "battery-popup",
                QuickControlKind::Weather => "weather-popup",
            };
            crate::settings_projection::project_menu_background(
                document,
                &snapshot.settings,
                root,
            )?;
            match kind {
                QuickControlKind::Audio => {
                    // Only the dragged row is optimistic: its audio snapshot carries the
                    // pending percent while every other field stays confirmed.
                    let optimistic_shell = optimistic_audio(snapshot).map(|audio| {
                        shell_snapshot(std::rc::Rc::new(flamewm_api::system::SystemSnapshot {
                            audio,
                            ..Default::default()
                        }))
                    });
                    crate::projection::project_audio_full(
                        document,
                        optimistic_shell.as_ref().unwrap_or(&shell),
                        &snapshot.applications,
                        snapshot.audio_tab,
                        snapshot.audio_settings,
                        snapshot.audio_scroll_offset,
                    )
                    .and_then(|()| {
                        crate::projection::project_audio_icons(
                            document,
                            &shell.system.audio,
                            &snapshot.applications,
                            snapshot.audio_tab,
                            snapshot.audio_scroll_offset,
                            icons,
                            PACKAGED_ROOT.get().map(std::path::PathBuf::as_path),
                        )
                    })
                    .and_then(|()| {
                        crate::projection::project_audio_focus(
                            document,
                            snapshot.audio_focus_slot,
                            audio_row_count(snapshot),
                        )
                    })
                }
                QuickControlKind::Network => {
                    let query = &snapshot.network_query;
                    crate::projection::project_network_full(
                        document,
                        &shell,
                        query,
                        snapshot.network_scroll_offset,
                        snapshot.network_forget_confirmation.as_ref(),
                    )?;
                    crate::projection::project_network_details(
                        document,
                        &shell,
                        query,
                        snapshot.network_scroll_offset,
                        snapshot.network_details_path.as_deref(),
                    )?;
                    crate::projection::project_network_focus(document, snapshot.network_focus)?;
                    crate::projection::project_vpn_rows(document, &snapshot.system.network)?;
                    crate::projection::project_network_status(
                        document,
                        snapshot.network_action_error.as_deref(),
                    )?;
                    crate::projection::project_network_secret(
                        document,
                        &"*".repeat(snapshot.network_secret_masked_len),
                    )?;
                    document.attribute(
                        "network-secret-input",
                        "type",
                        if snapshot.network_secret_visible {
                            "text"
                        } else {
                            "password"
                        },
                    )?;
                    document.text_ref(
                        "network-secret-visibility",
                        if snapshot.network_secret_visible {
                            "Hide"
                        } else {
                            "Show"
                        },
                    )?;
                    document.text_ref(
                        "network-secret-error",
                        if snapshot.network_secret_error {
                            "Could not connect. Check the password and try again."
                        } else {
                            ""
                        },
                    )
                }
                QuickControlKind::Bluetooth => crate::projection::project_bluetooth_popup(
                    document,
                    &snapshot.system.bluetooth,
                    snapshot.bluetooth_forget_confirmation.as_ref(),
                    snapshot.system.revision,
                ),
                QuickControlKind::Calendar => crate::projection::project_calendar(
                    document,
                    &snapshot.calendar,
                    crate::projection::local_date(),
                ),
                QuickControlKind::Battery => {
                    crate::projection::project_battery_menu(
                        document,
                        &snapshot.system.power,
                        BATTERY_TRACK_WIDTH,
                    )?;
                    crate::projection::project_power_profile_row(
                        document,
                        &snapshot.system.power_profiles,
                    )?;
                    crate::projection::project_brightness_row(
                        document,
                        &snapshot.system.brightness,
                    )?;
                    project_power_focus(document, snapshot.power_focus)
                }
                QuickControlKind::Weather => project_weather_popup(
                    document,
                    &snapshot.weather.state,
                    &snapshot.weather.settings,
                    &snapshot.weather_search,
                    crate::settings_projection::surface_background(&snapshot.settings),
                ),
            }
        })
        .map_err(|error| format!("{error:?}"))
}

/// Selects the audio tab named by a released tab action and resets the list
/// window. Returns true when the projected tab or window changed, so the open
/// popup must be reprojected to show the new selection.
pub(crate) fn select_audio_tab(snapshot: &mut QuickControlSnapshot, action: &str) -> bool {
    let tab = match action {
        "audio.tab.devices" => AudioTab::Devices,
        "audio.tab.apps" => AudioTab::Applications,
        _ => return false,
    };
    let changed = snapshot.audio_tab != tab || snapshot.audio_scroll_offset != 0;
    snapshot.audio_tab = tab;
    snapshot.audio_scroll_offset = 0;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::system::{
        AudioEndpointKind, AudioEndpointSnapshot, AudioSnapshot, AudioTarget, AudioVolumeAction,
        SystemAction, SystemSnapshot,
    };

    const TARGET: AudioTarget = AudioTarget::Endpoint {
        id: 7,
        kind: AudioEndpointKind::Sink,
    };

    fn drag_snapshot(confirmed: u8) -> QuickControlSnapshot {
        let system = SystemSnapshot {
            audio: AudioSnapshot {
                generation: 1,
                server_generation: 2,
                endpoints: vec![AudioEndpointSnapshot {
                    id: 7,
                    kind: AudioEndpointKind::Sink,
                    name: "sink".to_owned(),
                    description: String::new(),
                    volume_percent: confirmed,
                    muted: false,
                    is_default: true,
                }],
                ..AudioSnapshot::default()
            },
            ..SystemSnapshot::default()
        };
        let mut snapshot = QuickControlSnapshot::new(system);
        snapshot.audio_drag_slot = Some(0);
        snapshot
    }

    fn drag_request(percent: u8) -> ControlRequest {
        ControlRequest::SystemAction {
            action: SystemAction::SetVolume(AudioVolumeAction {
                target: TARGET,
                percent,
                generation: 1,
                server_generation: 2,
            }),
            expected_revision: 0,
        }
    }

    #[test]
    fn sent_audio_drag_write_stays_optimistic_without_redrawing_same_percent() {
        reset_audio_drag_projection();
        let snapshot = drag_snapshot(50);
        record_audio_drag(&snapshot, &drag_request(80));
        // A due write cleared `audio_drag_pending`; the sent value still projects.
        assert!(audio_drag_reprojection_needed(&snapshot));
        assert_eq!(optimistic_drag(&snapshot), Some((TARGET, 80)));
        assert!(!audio_drag_reprojection_needed(&snapshot));
        reset_audio_drag_projection();
    }

    #[test]
    fn release_drops_optimistic_override_only_when_confirmed_differs() {
        reset_audio_drag_projection();
        let mut snapshot = drag_snapshot(50);
        record_audio_drag(&snapshot, &drag_request(80));
        assert!(audio_drag_reprojection_needed(&snapshot));
        snapshot.audio_drag_slot = None;
        assert_eq!(optimistic_drag(&snapshot), None);
        // Confirmed still differs from the last projected optimistic pixel.
        assert!(audio_drag_reprojection_needed(&snapshot));
        assert!(!audio_drag_reprojection_needed(&snapshot));
        reset_audio_drag_projection();

        // When the ack already matched the optimistic value, release needs no redraw.
        let mut snapshot = drag_snapshot(80);
        record_audio_drag(&snapshot, &drag_request(80));
        assert!(audio_drag_reprojection_needed(&snapshot));
        snapshot.audio_drag_slot = None;
        assert!(!audio_drag_reprojection_needed(&snapshot));
        reset_audio_drag_projection();
    }

    #[test]
    fn reset_reprojects_the_same_drag_value_after_close_or_generation_change() {
        reset_audio_drag_projection();
        let snapshot = drag_snapshot(50);
        record_audio_drag(&snapshot, &drag_request(80));
        assert!(audio_drag_reprojection_needed(&snapshot));
        reset_audio_drag_projection();
        let snapshot = drag_snapshot(50);
        record_audio_drag(&snapshot, &drag_request(80));
        assert!(audio_drag_reprojection_needed(&snapshot));
        reset_audio_drag_projection();
    }
}
