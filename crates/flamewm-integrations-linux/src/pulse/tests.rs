use super::defaults::{RESTORE_REFUSAL_COOLDOWN, RESTORE_REFUSAL_LOG_INTERVAL};
use super::patch::upsert;
use super::*;
use flamewm_integrations_core::pulse::BackoffConfig;
use std::sync::mpsc;
use std::thread;

#[test]
fn only_external_physical_outputs_are_auto_selected() {
    assert!(is_external_output(Some("usb"), "alsa_output.usb-device"));
    assert!(is_external_output(Some("bluetooth"), "device"));
    assert!(is_external_output(None, "bluez_output.device"));
    assert!(is_external_output(None, "bluez_sink.device"));
    assert!(!is_external_output(Some("pci"), "alsa_output.pci-device"));
    assert!(!is_external_output(None, "auto_null"));
}

#[test]
fn only_sink_monitors_are_recorders_not_inputs() {
    assert!(is_monitor_source_name(
        "alsa_output.pci-0000.analog.monitor"
    ));
    assert!(is_monitor_source_name("null-sink.monitor"));
    assert!(!is_monitor_source_name("alsa_input.pci-0000.analog-stereo"));
    assert!(!is_monitor_source_name("monitor-mic"));
}

#[test]
fn stream_identity_maps_proplist_keys_and_sanitizes_text() {
    let mut proplist = pulse::proplist::Proplist::new().expect("proplist must allocate");
    for (key, value) in [
        ("application.name", "  Spotify\t"),
        ("application.id", "com.spotify.Client"),
        ("application.icon_name", "spotify-client"),
        ("application.process.binary", "spotify"),
        ("media.name", "\u{7}\n"),
        ("media.title", "ignored"),
    ] {
        proplist.set_str(key, value).expect("set proplist key");
    }
    let stream = stream_snapshot_from_proplist(4, 9, "Playback".to_owned(), 55, true, |key| {
        proplist.get_str(key)
    });
    assert_eq!(stream.id, 4);
    assert_eq!(stream.endpoint_id, 9);
    assert_eq!(stream.name, "Playback");
    assert_eq!(stream.volume_percent, 55);
    assert!(stream.muted);
    assert_eq!(stream.app_name.as_deref(), Some("Spotify"));
    assert_eq!(stream.app_id.as_deref(), Some("com.spotify.Client"));
    assert_eq!(stream.icon_name.as_deref(), Some("spotify-client"));
    assert_eq!(stream.process_binary.as_deref(), Some("spotify"));
    assert_eq!(
        stream.media_name, None,
        "control-only media.name must drop to None"
    );
}

#[test]
fn stream_identity_absent_keys_are_none_and_long_text_is_bounded() {
    let absent = stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| None);
    assert_eq!(
        absent,
        AudioStreamSnapshot {
            id: 1,
            endpoint_id: 2,
            ..AudioStreamSnapshot::default()
        }
    );
    let long = "é".repeat(STREAM_TEXT_MAX_CHARS + 40);
    let bounded =
        stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| Some(long.clone()));
    let expected: String = "é".repeat(STREAM_TEXT_MAX_CHARS);
    assert_eq!(bounded.app_name.as_deref(), Some(expected.as_str()));
    assert_eq!(bounded.media_name.as_deref(), Some(expected.as_str()));
    let blank =
        stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| Some(" \t\n ".to_owned()));
    assert_eq!(blank.app_name, None);
}

#[test]
fn upsert_keeps_index_order_and_removes_missing_entries() {
    let mut list: Vec<AudioStreamSnapshot> = Vec::new();
    for id in [5_u32, 1, 9] {
        upsert(
            &mut list,
            id,
            Some(AudioStreamSnapshot {
                id,
                ..AudioStreamSnapshot::default()
            }),
            |stream: &AudioStreamSnapshot| stream.id,
        );
    }
    let ids: Vec<u32> = list.iter().map(|stream| stream.id).collect();
    assert_eq!(ids, vec![1, 5, 9]);
    upsert(&mut list, 5, None, |stream: &AudioStreamSnapshot| stream.id);
    upsert(&mut list, 7, None, |stream: &AudioStreamSnapshot| stream.id);
    let ids: Vec<u32> = list.iter().map(|stream| stream.id).collect();
    assert_eq!(ids, vec![1, 9]);
}

fn volumes_of(levels: &[u32]) -> ChannelVolumes {
    let mut volumes = ChannelVolumes::default();
    volumes.set_len(levels.len() as u8);
    for (out, level) in volumes.get_mut().iter_mut().zip(levels) {
        *out = Volume(*level);
    }
    volumes
}

fn raw(volumes: &ChannelVolumes) -> Vec<u32> {
    volumes.get().iter().map(|volume| volume.0).collect()
}

#[test]
fn flat_shape_gets_the_target_on_every_channel() {
    for channels in [1_u8, 2, 6, 8] {
        let mut flat = ChannelVolumes::default();
        flat.set(channels, pulse_volume(70));
        let scaled = scaled_volumes(&flat, 40);
        assert_eq!(scaled.len(), channels);
        assert!(
            scaled
                .get()
                .iter()
                .all(|volume| volume.0 == pulse_volume(40).0),
            "every channel of a {channels}-channel flat object gets the target"
        );
    }
}

#[test]
fn scaled_shape_keeps_balance_and_reads_back_at_the_target_average() {
    // Left at 100 %, right at 50 %: average 75 %. Writing 50 % keeps the 2:1 split.
    let shape = volumes_of(&[Volume::NORMAL.0, Volume::NORMAL.0 / 2]);
    let scaled = raw(&scaled_volumes(&shape, 50));
    let target = pulse_volume(50).0;
    // 65536 * 32768 / 49152 = 43690.67 and 32768 * 32768 / 49152 = 21845.33 (rounded to nearest).
    assert_eq!(scaled, vec![43_691, 21_845]);
    let average = u32::midpoint(scaled[0], scaled[1]);
    assert!(
        average.abs_diff(target) <= 1,
        "average {average} must read back as the target {target}"
    );
}

#[test]
fn level_set_from_zero_restores_the_balance_held_before_silence() {
    let hub = test_hub();
    record_volumes(&hub, ObjectKind::Stream, 1, &volumes_of(&[65_536, 32_768]));
    record_volumes(&hub, ObjectKind::Stream, 1, &volumes_of(&[0, 0]));
    let held = lock(&hub.channels)[&(ObjectKind::Stream, 1)];
    // 65536 * 65536 / 49152 = 87381.33 and 32768 * 65536 / 49152 = 43690.67, to nearest.
    assert_eq!(raw(&scaled_volumes(&held, 100)), vec![87_381, 43_691]);
}

#[test]
fn zero_target_silences_every_channel_and_keeps_the_count() {
    let shape = volumes_of(&[Volume::NORMAL.0, Volume::NORMAL.0 / 2, Volume::NORMAL.0 / 4]);
    let scaled = scaled_volumes(&shape, 0);
    assert_eq!(scaled.len(), 3);
    assert_eq!(raw(&scaled), vec![0, 0, 0]);
}

#[test]
fn record_keeps_the_audible_balance_across_a_silent_listing() {
    let hub = test_hub();
    record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[60_000, 30_000]));
    record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[0, 0]));
    assert_eq!(
        raw(&lock(&hub.channels)[&(ObjectKind::Sink, 5)]),
        vec![60_000, 30_000],
        "a silent listing keeps the balance"
    );
    record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[10_000, 5_000]));
    assert_eq!(
        raw(&lock(&hub.channels)[&(ObjectKind::Sink, 5)]),
        vec![10_000, 5_000],
        "an audible listing replaces the balance"
    );
    record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[0, 0, 0, 0]));
    assert_eq!(
        lock(&hub.channels)[&(ObjectKind::Sink, 5)].len(),
        4,
        "a changed channel count is a new layout, even when silent"
    );
}

#[test]
fn record_skips_listings_without_channels() {
    let hub = test_hub();
    record_volumes(&hub, ObjectKind::Stream, 9, &ChannelVolumes::default());
    assert!(lock(&hub.channels).is_empty());
}

fn test_hub() -> Hub {
    let on_snapshot: Arc<Mutex<Box<SnapshotCallback>>> = Arc::new(Mutex::new(Box::new(|_| {})));
    Hub {
        context: Weak::new(),
        controller: Arc::new(Mutex::new(PulseController::default())),
        on_snapshot,
        steam: None,
        timer: Weak::new(),
        coalesce: Weak::new(),
        dirty: Arc::new(Mutex::new(Dirty::default())),
        channels: Arc::default(),
        restore_refusals: Arc::default(),
    }
}

#[test]
fn refused_restore_entry_is_held_back_only_for_its_target_and_cooldown() {
    let now = Instant::now();
    let mut refusals = RestoreRefusals::default();
    assert!(!refusals.is_cooling("sink-input-by-app", "speakers", now));
    assert_eq!(
        refusals.refuse(&["sink-input-by-app".to_owned()], "speakers", now),
        Some(0)
    );
    assert!(refusals.is_cooling("sink-input-by-app", "speakers", now));
    assert!(!refusals.is_cooling("sink-input-by-app", "headset", now));
    assert!(!refusals.is_cooling("sink-input-by-other", "speakers", now));
    assert!(!refusals.is_cooling(
        "sink-input-by-app",
        "speakers",
        now + RESTORE_REFUSAL_COOLDOWN
    ));
}

#[test]
fn missing_restore_extension_stops_reads_for_this_connection_only() {
    let mut refusals = RestoreRefusals::default();
    assert!(refusals.reads_allowed());
    refusals.note_extension_missing();
    assert!(!refusals.reads_allowed());
    // A reconnect installs a fresh default (`install_context_locked`), so the probe is sent again.
    assert!(RestoreRefusals::default().reads_allowed());
}

#[test]
fn restore_refusal_log_is_rate_limited_and_counts_what_it_skipped() {
    let now = Instant::now();
    let mut refusals = RestoreRefusals::default();
    let names = ["sink-input-by-app".to_owned()];
    assert_eq!(refusals.refuse(&names, "speakers", now), Some(0));
    assert_eq!(
        refusals.refuse(&names, "speakers", now + Duration::from_secs(1)),
        None
    );
    assert_eq!(
        refusals.refuse(&names, "speakers", now + Duration::from_secs(2)),
        None
    );
    assert_eq!(
        refusals.refuse(&names, "speakers", now + RESTORE_REFUSAL_LOG_INTERVAL),
        Some(2),
        "the next logged line reports the two refusals it stands in for"
    );
    assert_eq!(
        refusals.refuse(
            &names,
            "speakers",
            now + RESTORE_REFUSAL_LOG_INTERVAL + Duration::from_secs(1)
        ),
        None,
        "the interval restarts at the logged line"
    );
}

#[test]
fn prune_drops_counts_of_objects_no_longer_listed() {
    let hub = test_hub();
    record_volumes(&hub, ObjectKind::Sink, 3, &volumes_of(&[65_536]));
    record_volumes(
        &hub,
        ObjectKind::Stream,
        7,
        &volumes_of(&[1, 2, 3, 4, 5, 6]),
    );
    record_volumes(&hub, ObjectKind::Stream, 8, &ChannelVolumes::default());
    assert_eq!(
        lock(&hub.channels).len(),
        2,
        "listings without channels are not kept"
    );
    let cache = ListCache {
        sinks: vec![AudioEndpointSnapshot {
            id: 3,
            kind: AudioEndpointKind::Sink,
            name: String::new(),
            description: String::new(),
            volume_percent: 0,
            muted: false,
            is_default: false,
        }],
        ..ListCache::default()
    };
    prune_channels(&hub, &cache);
    assert_eq!(
        lock(&hub.channels)
            .get(&(ObjectKind::Sink, 3))
            .map(ChannelVolumes::len),
        Some(1)
    );
    assert!(lock(&hub.channels).get(&(ObjectKind::Stream, 7)).is_none());
}

#[test]
fn failed_pass_retry_doubles_from_the_window_and_caps() {
    assert_eq!(retry_delay(0), COALESCE_WINDOW);
    assert_eq!(retry_delay(1), COALESCE_WINDOW);
    assert_eq!(retry_delay(2), COALESCE_WINDOW * 2);
    assert_eq!(retry_delay(3), COALESCE_WINDOW * 4);
    assert_eq!(retry_delay(8), Duration::from_millis(2_560));
    assert_eq!(retry_delay(9), RETRY_BACKOFF_MAX);
    assert_eq!(retry_delay(u32::MAX), RETRY_BACKOFF_MAX);
}

#[test]
fn unavailable_retry_timer_returns_from_pulse_callback_thread() {
    let mut initial_mainloop = Mainloop::new().expect("Pulse mainloop must be constructible");
    initial_mainloop
        .start()
        .expect("Pulse mainloop must start for the callback probe");
    let mainloop = Rc::new(RefCell::new(initial_mainloop));
    let context = Rc::new(RefCell::new(None));
    let timer = Rc::new(RefCell::new(None));
    let on_snapshot: Arc<Mutex<Box<SnapshotCallback>>> = Arc::new(Mutex::new(Box::new(|_| {})));
    let hub = Hub {
        context: Rc::downgrade(&context),
        controller: Arc::new(Mutex::new(PulseController::default())),
        on_snapshot,
        steam: None,
        timer: Rc::downgrade(&timer),
        coalesce: Weak::new(),
        dirty: Arc::new(Mutex::new(Dirty::default())),
        channels: Arc::default(),
        restore_refusals: Arc::default(),
    };
    let callback_mainloop = Rc::clone(&mainloop);
    let retry_mainloop = Rc::clone(&mainloop);
    let callback_hub = hub.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (completed_tx, completed_rx) = mpsc::channel();

    let timer_callback = Box::new(move |_| {
        let callback_thread = thread::current().id();
        let in_pulse_thread = callback_mainloop.borrow().in_thread();
        entered_tx
            .send((callback_thread, in_pulse_thread))
            .expect("callback probe receiver must remain available");
        retry_connection(&retry_mainloop, &callback_hub);
        completed_tx
            .send(())
            .expect("callback probe receiver must remain available");
    });

    let timer_event = {
        let mut mainloop_ref = mainloop.borrow_mut();
        mainloop_ref.lock();
        let event = mainloop_ref.new_timer_event_rt(
            MonotonicTs::now() + Duration::from_millis(BackoffConfig::default().initial_ms + 50),
            timer_callback,
        );
        mainloop_ref.unlock();
        event
    };
    let Some(timer_event) = timer_event else {
        mainloop.borrow_mut().stop();
        panic!("Pulse callback probe timer must be created");
    };
    *timer.borrow_mut() = Some(timer_event);

    let wait = Duration::from_millis(BackoffConfig::default().initial_ms + 1_000);
    let entered = entered_rx.recv_timeout(wait);
    let completed = if entered.is_ok() {
        completed_rx.recv_timeout(wait)
    } else {
        Err(mpsc::RecvTimeoutError::Disconnected)
    };
    mainloop.borrow_mut().stop();

    let (callback_thread, in_pulse_thread) =
        entered.expect("unavailable retry timer must execute its callback");
    assert_ne!(
        callback_thread,
        thread::current().id(),
        "retry callback must run on the Pulse threaded-mainloop thread"
    );
    assert!(
        in_pulse_thread,
        "retry callback must report Pulse threaded-mainloop affinity"
    );
    assert!(
        completed.is_ok(),
        "unavailable retry callback must return without calling Mainloop::lock from the callback thread"
    );
}

/// Needs a running PulseAudio-compatible server (`PulseAudio` or `pipewire-pulse`):
/// `cargo test -p flamewm-integrations-linux --features pulse-audio -- --ignored live_server`.
#[test]
#[ignore = "needs a live PulseAudio-compatible server"]
fn live_server_reports_a_sink_and_volume() {
    let adapter = PulseAdapter::connect(|_| {}).expect("connect to the live server");
    let mut snapshot = adapter.snapshot();
    for _ in 0..50 {
        if !snapshot.sink_name.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        snapshot = adapter.snapshot();
    }
    eprintln!(
        "LIVE_PULSE sink={} volume={} muted={} endpoints={} streams={}",
        snapshot.sink_name,
        snapshot.volume_percent,
        snapshot.muted,
        snapshot.endpoints.len(),
        snapshot.streams.len()
    );
    assert!(!snapshot.sink_name.is_empty(), "no default sink reported");
}
