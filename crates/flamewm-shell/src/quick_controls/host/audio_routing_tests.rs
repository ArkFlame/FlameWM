use super::*;
use flamewm_api::system::{
    AudioEndpointKind, AudioEndpointSnapshot, AudioStreamSnapshot, AudioTarget,
    ServiceAvailability, SystemAction,
};

// Fake provider: one default output at 50%, one app stream at 30%.
struct AcceptingShortcuts;

impl flamewm_api::ports::ShortcutPort for AcceptingShortcuts {
    fn prepare_shortcuts(
        &mut self,
        _desired: &std::collections::BTreeMap<String, flamewm_api::shortcuts::KeyBinding>,
    ) -> flamewm_api::FlameResult<()> {
        Ok(())
    }

    fn commit_shortcuts(&mut self) -> flamewm_api::FlameResult<()> {
        Ok(())
    }

    fn rollback_shortcuts(&mut self) {}
}

/// Pick -> transaction fenced on the store revision -> accepted by the real settings service
/// (not a fake) -> the popup feed reads the enabled location. The store has advanced past
/// its initial revision, so a transaction fenced on any other revision would be stale.
#[test]
fn weather_pick_is_accepted_by_real_settings_store_and_enables_feed() {
    use flamewm_api::settings::{SettingValue, SettingsChange, SettingsTransaction};
    use flamewm_platform::services::settings::SettingsService;

    // Unique per run: a pid-only name collides with a leftover dir from an earlier process that
    // reused the pid, and the debounced settings writer can write into it after cleanup.
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = TempDir(std::env::temp_dir().join(format!(
        "flamewm-weather-pick-{}-{nanos}",
        std::process::id()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut service = SettingsService::new(dir.0.join("settings.conf"));
    let initial = service.snapshot().revision;
    service
        .apply(
            &mut AcceptingShortcuts,
            &SettingsTransaction {
                expected_revision: initial,
                changes: vec![SettingsChange {
                    // Must differ from the default (clock is on): a same-value write keeps the
                    // revision (2edc4db8d), so the store would not advance past `initial`.
                    key: "taskbarShowClock".to_owned(),
                    value: Some(SettingValue::Boolean(false)),
                }],
                reset_section: None,
            },
        )
        .expect("unrelated change");
    let store_revision = service.snapshot().revision;
    assert_eq!(store_revision, initial + 1);

    let mut snapshot = quick(AudioTab::Devices, false);
    snapshot.settings = service.snapshot();
    snapshot.weather.settings.enabled = true;
    snapshot.weather_search.results = vec![flamewm_weather::weather::WeatherLocation::new(
        "Berlin",
        52.52,
        13.405,
        Some("Germany"),
    )
    .unwrap()];
    let pick = weather_pick_for(&snapshot, 0).expect("pick");
    let ControlRequest::ApplySettings(transaction) = &pick.request else {
        panic!("pick must be a settings transaction");
    };
    assert_eq!(transaction.expected_revision, store_revision);
    let applied = service
        .apply(&mut AcceptingShortcuts, transaction)
        .expect("real store accepts the pick");
    // Let the debounced writer finish before the guard removes the directory.
    service.flush().expect("settings flush");

    let feed = flamewm_weather::weather::WeatherSettings::from_snapshot(&applied);
    assert!(feed.enabled);
    assert_eq!(
        feed.location.as_ref().map(|l| l.name.as_str()),
        Some("Berlin")
    );
    assert_eq!(
        applied.values.get(crate::weather_auto::AUTO_LOCATION_KEY),
        Some(&SettingValue::Boolean(false)),
        "a manual pick turns automatic location off"
    );
}

/// Volume percent a pointer at `x` on the Devices slider requests, if any.
fn audio_slider_percent(raise: bool, x: f32) -> Option<u8> {
    match audio_pointer_request(&quick(AudioTab::Devices, raise), 0, x) {
        Some(ControlRequest::SystemAction {
            action: SystemAction::SetVolume(volume),
            ..
        }) => Some(volume.percent),
        _ => None,
    }
}

fn quick(tab: AudioTab, raise_maximum: bool) -> QuickControlSnapshot {
    let mut system = flamewm_api::system::SystemSnapshot {
        revision: 4,
        ..flamewm_api::system::SystemSnapshot::default()
    };
    system.audio.availability = ServiceAvailability::Available;
    system.audio.endpoints = vec![AudioEndpointSnapshot {
        id: 1,
        kind: AudioEndpointKind::Sink,
        name: "speakers".to_owned(),
        description: "Built-in Speakers".to_owned(),
        volume_percent: 50,
        muted: false,
        is_default: true,
    }];
    system.audio.streams = vec![AudioStreamSnapshot {
        id: 10,
        endpoint_id: 1,
        name: "Firefox".to_owned(),
        volume_percent: 30,
        muted: false,
        ..Default::default()
    }];
    QuickControlSnapshot {
        system: std::rc::Rc::new(system),
        audio_tab: tab,
        audio_settings: AudioSettings { raise_maximum },
        ..super::tests::blank_snapshot()
    }
}

#[test]
fn wheel_scroll_moves_audio_rows_by_whole_rows_and_clamps_to_the_model() {
    let mut quick = quick(AudioTab::Devices, false);
    for id in 2..=6 {
        std::rc::Rc::make_mut(&mut quick.system)
            .audio
            .endpoints
            .push(AudioEndpointSnapshot {
                id,
                kind: AudioEndpointKind::Sink,
                name: format!("sink{id}"),
                description: format!("Sink {id}"),
                volume_percent: 10,
                muted: false,
                is_default: false,
            });
    }
    // Six device rows in a four-row viewport: two rows of scroll room. One row
    // pitch is 104px: a 96px group plus its 8px CSS bottom margin.
    scroll_audio_rows(&mut quick, 48.0);
    assert_eq!(quick.audio_scroll_offset, 104);
    scroll_audio_rows(&mut quick, 48.0);
    assert_eq!(quick.audio_scroll_offset, 208);
    scroll_audio_rows(&mut quick, 48.0);
    assert_eq!(quick.audio_scroll_offset, 208);
    scroll_audio_rows(&mut quick, -48.0);
    assert_eq!(quick.audio_scroll_offset, 104);
    // The projected window and the routed slot both start at the scrolled row.
    let rows = crate::taskbar::status::audio::visible_rows(
        &quick.system.audio,
        &quick.applications,
        quick.audio_tab,
        quick.audio_scroll_offset,
    );
    assert_eq!(rows[0].stable_id(), "endpoint:sink:2");
    let request = helper_control_request("audio.slot.1.mute", &quick);
    assert_eq!(
        target_of(request),
        Some(AudioTarget::Endpoint {
            id: 2,
            kind: AudioEndpointKind::Sink
        })
    );
}

// RED before the fix: a released tab action must both select the tab and
// request a reprojection, or the popup keeps showing the old tab.
#[test]
fn audio_tab_release_selects_tab_and_requests_reprojection() {
    let mut snapshot = quick(AudioTab::Devices, false);
    snapshot.audio_scroll_offset = 40;
    assert!(select_audio_tab(&mut snapshot, "audio.tab.apps"));
    assert_eq!(snapshot.audio_tab, AudioTab::Applications);
    assert_eq!(snapshot.audio_scroll_offset, 0);
    // Re-selecting the shown tab with its window at the top changes nothing.
    assert!(!select_audio_tab(&mut snapshot, "audio.tab.apps"));
    assert!(select_audio_tab(&mut snapshot, "audio.tab.devices"));
    assert_eq!(snapshot.audio_tab, AudioTab::Devices);
    assert!(!select_audio_tab(&mut snapshot, "audio.raise.toggle"));
    assert_eq!(snapshot.audio_tab, AudioTab::Devices);
}

fn target_of(request: Option<ControlRequest>) -> Option<AudioTarget> {
    match request? {
        ControlRequest::SystemAction {
            action: SystemAction::SetMute(mute),
            ..
        } => Some(mute.target),
        ControlRequest::SystemAction {
            action: SystemAction::SetVolume(volume),
            ..
        } => Some(volume.target),
        _ => None,
    }
}

// Slot numbers follow the projected tab, not the raw provider order.
#[test]
fn row_mute_routes_to_the_projected_tab_row() {
    let devices = quick(AudioTab::Devices, false);
    assert_eq!(
        target_of(helper_control_request("audio.slot.1.mute", &devices)),
        Some(AudioTarget::Endpoint {
            id: 1,
            kind: AudioEndpointKind::Sink
        })
    );
    let apps = quick(AudioTab::Applications, false);
    assert_eq!(
        target_of(helper_control_request("audio.slot.1.mute", &apps)),
        Some(AudioTarget::Stream { id: 10 })
    );
}

// The battery popup's microphone row routes to the default source, not the default sink.
#[test]
fn input_row_mute_and_step_target_the_default_source() {
    let mut quick = quick(AudioTab::Devices, false);
    std::rc::Rc::make_mut(&mut quick.system)
        .audio
        .endpoints
        .push(AudioEndpointSnapshot {
            id: 7,
            kind: AudioEndpointKind::Source,
            name: "mic".to_owned(),
            description: "Microphone".to_owned(),
            volume_percent: 40,
            muted: false,
            is_default: true,
        });
    assert_eq!(
        target_of(helper_control_request("input.mute", &quick)),
        Some(AudioTarget::Endpoint {
            id: 7,
            kind: AudioEndpointKind::Source
        })
    );
    let Some(ControlRequest::SystemAction {
        action: SystemAction::SetVolume(volume),
        ..
    }) = helper_control_request("input.up", &quick)
    else {
        panic!("input.up must set the microphone volume");
    };
    assert_eq!(
        volume.target,
        AudioTarget::Endpoint {
            id: 7,
            kind: AudioEndpointKind::Source
        }
    );
    assert_eq!(volume.percent, 45);
}

#[test]
fn pointer_on_thumb_centre_reads_back_its_value_and_drag_clamps_at_both_ends() {
    use crate::taskbar::status::audio::{AUDIO_THUMB_SIZE, AUDIO_TRACK_WIDTH, AUDIO_TRACK_X};
    let percent = audio_slider_percent;
    // Knob centre for fraction f is X + d/2 + f * (W - d); a pointer there reads f back.
    let knob_centre = |f: f32| {
        AUDIO_TRACK_X + AUDIO_THUMB_SIZE / 2.0 + (AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE) * f
    };
    assert_eq!(percent(true, knob_centre(120.0 / 150.0)), Some(120));
    assert_eq!(percent(false, knob_centre(0.5)), Some(50));
    // Drag past either end clamps to 0 and to the active cap.
    assert_eq!(percent(false, AUDIO_TRACK_X - 500.0), Some(0));
    assert_eq!(
        percent(false, AUDIO_TRACK_X + AUDIO_TRACK_WIDTH + 500.0),
        Some(100)
    );
    assert_eq!(
        percent(true, AUDIO_TRACK_X + AUDIO_TRACK_WIDTH + 500.0),
        Some(150)
    );
}

#[test]
fn pointer_drag_to_track_end_is_capped_at_100_or_150() {
    use crate::taskbar::status::audio::{AUDIO_THUMB_SIZE, AUDIO_TRACK_WIDTH, AUDIO_TRACK_X};
    let end = AUDIO_TRACK_X + AUDIO_TRACK_WIDTH;
    let percent = audio_slider_percent;
    // The knob's right edge is flush with the track end at max, so its centre reads the cap.
    assert_eq!(percent(false, end - AUDIO_THUMB_SIZE / 2.0), Some(100));
    assert_eq!(percent(true, end - AUDIO_THUMB_SIZE / 2.0), Some(150));
    assert_eq!(percent(false, end), Some(100));
    assert_eq!(percent(true, end), Some(150));
    // The knob's left edge is flush with the track start at 0%.
    assert_eq!(
        percent(false, AUDIO_TRACK_X + AUDIO_THUMB_SIZE / 2.0),
        Some(0)
    );
    assert_eq!(percent(false, AUDIO_TRACK_X), Some(0));
    assert_eq!(
        percent(
            true,
            AUDIO_TRACK_X + AUDIO_THUMB_SIZE / 2.0 + (AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE) / 2.0
        ),
        Some(75)
    );
}

#[test]
fn slider_move_on_a_muted_row_unmutes_once_per_interval() {
    let mut snapshot = quick(AudioTab::Devices, false);
    std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints[0].muted = true;
    let unmute = unmute_before_volume(&mut snapshot, 0);
    assert!(matches!(
        unmute,
        Some(ControlRequest::SystemAction {
            action: SystemAction::SetMute(flamewm_api::system::AudioMuteAction {
                muted: false,
                ..
            }),
            ..
        })
    ));
    // Further drag writes before the row reports unmuted send no storm of unmutes.
    assert!(unmute_before_volume(&mut snapshot, 0).is_none());
    std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints[0].muted = false;
    assert!(unmute_before_volume(&mut snapshot, 0).is_none());
    assert!(snapshot.audio_unmute_sent.is_none());
}

#[test]
fn unmute_gate_claims_each_row_once_within_retry_window() {
    let mut sent = None;
    assert!(unmute_gate_open(&mut sent, "endpoint:sink:1"));
    // A repeat for the same row inside the window is refused (no unmute storm)...
    assert!(!unmute_gate_open(&mut sent, "endpoint:sink:1"));
    // ...but a different row is claimed independently and replaces the record.
    assert!(unmute_gate_open(&mut sent, "endpoint:sink:2"));
    assert!(matches!(&sent, Some((id, _)) if id == "endpoint:sink:2"));
}
