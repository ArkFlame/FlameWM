use std::cell::RefCell;
use std::rc::Rc;

use flamewm_api::system::{AudioEndpointSnapshot, AudioStreamSnapshot, ServiceAvailability};

use super::*;

fn sink(id: u32, is_default: bool, volume: u8, muted: bool) -> AudioEndpointSnapshot {
    AudioEndpointSnapshot {
        id,
        kind: AudioEndpointKind::Sink,
        name: format!("sink{id}"),
        description: String::new(),
        volume_percent: volume,
        muted,
        is_default,
    }
}

fn source(id: u32, is_default: bool, volume: u8, muted: bool) -> AudioEndpointSnapshot {
    AudioEndpointSnapshot {
        id,
        kind: AudioEndpointKind::Source,
        name: format!("source{id}"),
        description: String::new(),
        volume_percent: volume,
        muted,
        is_default,
    }
}

fn service_with(
    endpoints: Vec<AudioEndpointSnapshot>,
) -> (SystemService, Rc<RefCell<Vec<SystemAction>>>) {
    service_with_raise(endpoints, false)
}

fn service_with_raise(
    endpoints: Vec<AudioEndpointSnapshot>,
    raise: bool,
) -> (SystemService, Rc<RefCell<Vec<SystemAction>>>) {
    let mut service = SystemService::default();
    service.set_raise_maximum_volume(raise);
    let update = AudioSnapshot {
        availability: ServiceAvailability::Available,
        generation: 4,
        server_generation: 9,
        endpoints,
        ..AudioSnapshot::default()
    };
    assert!(service.update_audio(update));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _snapshot| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    (service, seen)
}

#[test]
fn same_value_volume_and_mute_requests_are_not_dispatched() {
    let (mut service, seen) = service_with(vec![sink(2, true, 40, false)]);
    let target = AudioTarget::Endpoint {
        id: 2,
        kind: AudioEndpointKind::Sink,
    };
    let volume = |percent| {
        SystemAction::SetVolume(AudioVolumeAction {
            target,
            percent,
            generation: 4,
            server_generation: 9,
        })
    };
    service.perform_action(volume(40), 0).expect("noop is ok");
    assert!(
        seen.borrow().is_empty(),
        "same volume must not reach the provider"
    );
    service
        .perform_action(volume(41), 0)
        .expect("change dispatches");
    assert_eq!(seen.borrow().len(), 1);
    let mute = |muted| {
        SystemAction::SetMute(AudioMuteAction {
            target,
            muted,
            generation: 4,
            server_generation: 9,
        })
    };
    service.perform_action(mute(false), 0).expect("noop is ok");
    assert_eq!(
        seen.borrow().len(),
        1,
        "same mute must not reach the provider"
    );
    service
        .perform_action(mute(true), 0)
        .expect("change dispatches");
    assert_eq!(seen.borrow().len(), 2);
}

#[test]
fn step_moves_five_percent_and_clamps_to_0_through_150() {
    assert_eq!(stepped_volume(40, true, 150), 45);
    assert_eq!(stepped_volume(40, false, 150), 35);
    assert_eq!(stepped_volume(148, true, 150), 150);
    assert_eq!(stepped_volume(150, true, 150), 150);
    assert_eq!(stepped_volume(3, false, 150), 0);
    assert_eq!(stepped_volume(0, false, 150), 0);
}

#[test]
fn up_above_the_cap_is_a_no_op_and_down_steps_from_the_current_level() {
    assert_eq!(stepped_volume(120, true, 100), 120);
    assert_eq!(stepped_volume(101, true, 100), 101);
    assert_eq!(stepped_volume(100, true, 100), 100);
    assert_eq!(stepped_volume(120, false, 100), 100);
    assert_eq!(stepped_volume(60, false, 100), 55);
}

#[test]
fn stepping_up_never_lowers_and_stepping_down_never_raises_for_any_level_and_cap() {
    for cap in 0..=MAX_VOLUME_PERCENT {
        for current in 0..=u8::MAX {
            let up = stepped_volume(current, true, cap);
            assert!(up >= current, "up lowered {current} with cap {cap} to {up}");
            assert!(
                up <= cap.max(current),
                "up overshot {current}/{cap} to {up}"
            );
            let down = stepped_volume(current, false, cap);
            assert!(
                down <= current,
                "down raised {current} with cap {cap} to {down}"
            );
            assert!(down <= cap, "down left {down} above cap {cap}");
        }
    }
}

#[test]
fn step_clamps_to_the_live_cap_when_raise_maximum_is_off() {
    let cap = volume_cap_percent(false);
    assert_eq!(stepped_volume(98, true, cap), 100);
    assert_eq!(stepped_volume(100, true, cap), 100);
    // Up never lowers a level already above the cap.
    assert_eq!(stepped_volume(120, true, cap), 120);
    assert_eq!(stepped_volume(120, false, cap), 100);
    assert_eq!(stepped_volume(60, false, cap), 55);
}

#[test]
fn volume_cap_follows_the_shared_raise_maximum_value() {
    assert_eq!(AUDIO_RAISE_MAXIMUM_KEY, "audioRaiseMaximum");
    assert_eq!(volume_cap_percent(false), 100);
    assert_eq!(volume_cap_percent(true), 150);
}

#[test]
fn volume_up_is_capped_at_100_without_raise_maximum() {
    let (mut service, seen) = service_with(vec![sink(2, true, 98, false)]);
    service
        .media_audio_key(MediaAudioKey::VolumeUp, volume_cap_percent(false))
        .expect("dispatch");
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetVolume(AudioVolumeAction {
            percent: 100,
            ..
        })]
    ));
}

#[test]
fn set_volume_above_the_cap_is_clamped_by_perform_action() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let revision = service.snapshot().revision;
    let write = |service: &SystemService, percent: u8| {
        SystemAction::SetVolume(AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 2,
                kind: AudioEndpointKind::Sink,
            },
            percent,
            generation: service.snapshot().audio.generation,
            server_generation: service.snapshot().audio.server_generation,
        })
    };
    // Setting off (the default): 130 lands at the 100 cap.
    let action = write(&service, 130);
    service
        .perform_action(action, revision)
        .expect("clamped write");
    assert!(matches!(
        seen.borrow().last(),
        Some(SystemAction::SetVolume(AudioVolumeAction {
            percent: 100,
            ..
        }))
    ));
    // Setting on: the same 130 is allowed, and 151 is still rejected outright.
    service.set_raise_maximum_volume(true);
    assert_eq!(service.volume_cap(), 150);
    let action = write(&service, 130);
    service
        .perform_action(action, revision)
        .expect("write up to 150");
    assert!(matches!(
        seen.borrow().last(),
        Some(SystemAction::SetVolume(AudioVolumeAction {
            percent: 130,
            ..
        }))
    ));
    let action = write(&service, 151);
    assert!(service.perform_action(action, revision).is_err());
}

#[test]
fn volume_up_reaches_150_with_raise_maximum() {
    let (mut service, seen) = service_with_raise(vec![sink(2, true, 148, false)], true);
    service
        .media_audio_key(MediaAudioKey::VolumeUp, volume_cap_percent(true))
        .expect("dispatch");
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetVolume(AudioVolumeAction {
            percent: 150,
            ..
        })]
    ));
}

#[test]
fn lowering_the_cap_clamps_over_cap_levels_once_and_the_snapshot_never_exceeds_it() {
    let (mut service, seen) = service_with_raise(vec![sink(2, true, 130, false)], true);
    service.set_raise_maximum_volume(false);
    let write = SystemAction::SetVolume(AudioVolumeAction {
        target: AudioTarget::Endpoint {
            id: 2,
            kind: AudioEndpointKind::Sink,
        },
        percent: 100,
        generation: 4,
        server_generation: 9,
    });
    assert_eq!(seen.borrow().as_slice(), std::slice::from_ref(&write));
    assert_eq!(service.snapshot().audio.endpoints[0].volume_percent, 100);
    // Idempotent: a repeated commit with the same cap writes nothing more.
    service.set_raise_maximum_volume(false);
    assert_eq!(seen.borrow().len(), 1);
}

#[test]
fn provider_level_above_the_cap_is_clamped_for_the_ui_and_written_back_once() {
    let (mut service, seen) = service_with(vec![sink(2, true, 40, false)]);
    let report = AudioSnapshot {
        availability: ServiceAvailability::Available,
        generation: 4,
        server_generation: 9,
        streams: vec![AudioStreamSnapshot {
            id: 7,
            volume_percent: 140,
            ..AudioStreamSnapshot::default()
        }],
        ..AudioSnapshot::default()
    };
    assert!(service.update_audio(report));
    assert_eq!(service.snapshot().audio.streams[0].volume_percent, 100);
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetVolume(AudioVolumeAction {
            target: AudioTarget::Stream { id: 7 },
            percent: 100,
            ..
        })]
    ));
}

#[test]
fn volume_up_dispatches_set_volume_with_generation_fence_on_default_sink() {
    let (mut service, seen) =
        service_with(vec![sink(1, false, 10, false), sink(2, true, 40, false)]);
    service
        .media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT)
        .expect("dispatch");
    assert_eq!(
        seen.borrow().as_slice(),
        [SystemAction::SetVolume(AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 2,
                kind: AudioEndpointKind::Sink
            },
            percent: 45,
            generation: 4,
            server_generation: 9,
        })]
    );
}

#[test]
fn volume_down_at_zero_is_a_no_op_not_an_underflow() {
    // Already at 0: stepping down asks for 0 again, which changes nothing and is not written.
    let (mut service, seen) = service_with(vec![sink(2, true, 0, false)]);
    service
        .media_audio_key(MediaAudioKey::VolumeDown, MAX_VOLUME_PERCENT)
        .expect("no-op is ok");
    assert_eq!(seen.borrow().len(), 0);
}

#[test]
fn mute_key_toggles_the_current_default_sink_state() {
    let (mut service, seen) = service_with(vec![sink(2, true, 40, true)]);
    service
        .media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT)
        .expect("dispatch");
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetMute(AudioMuteAction {
            muted: false,
            generation: 4,
            server_generation: 9,
            ..
        })]
    ));
}

#[test]
fn mic_mute_key_toggles_the_default_source_and_leaves_the_sink_alone() {
    let (mut service, seen) = service_with(vec![
        sink(2, true, 40, false),
        source(5, true, 70, false),
    ]);
    service
        .media_audio_key(MediaAudioKey::MicMute, MAX_VOLUME_PERCENT)
        .expect("dispatch");
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetMute(AudioMuteAction {
            target: AudioTarget::Endpoint {
                id: 5,
                kind: AudioEndpointKind::Source,
            },
            muted: true,
            generation: 4,
            server_generation: 9,
        })]
    ));
}

#[test]
fn mic_mute_key_unmutes_a_muted_default_source() {
    let (mut service, seen) = service_with(vec![
        sink(2, true, 40, false),
        source(5, true, 70, true),
    ]);
    service
        .media_audio_key(MediaAudioKey::MicMute, MAX_VOLUME_PERCENT)
        .expect("dispatch");
    assert!(matches!(
        seen.borrow().as_slice(),
        [SystemAction::SetMute(AudioMuteAction {
            muted: false,
            ..
        })]
    ));
}

#[test]
fn mic_mute_key_without_a_default_source_is_an_error_without_handler_call() {
    // The default sink is present, but no input source is default: the key must not fall back to it.
    let (mut service, seen) = service_with(vec![
        sink(2, true, 40, false),
        source(5, false, 70, false),
    ]);
    let mic = service.media_audio_key(MediaAudioKey::MicMute, MAX_VOLUME_PERCENT);
    assert_eq!(
        mic.expect_err("no default source").code,
        ErrorCode::Unavailable
    );
    assert_eq!(seen.borrow().len(), 0);
}

#[test]
fn backend_rejection_reaches_the_caller_as_an_error() {
    let (mut service, _seen) = service_with(vec![sink(2, true, 40, false)]);
    service.set_action_handler(Box::new(|_, _| {
        Err(FlameError::new(
            ErrorCode::IoFailure,
            "helper rejected write",
        ))
    }));
    let up = service.media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT);
    let mute = service.media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT);
    assert_eq!(up.expect_err("up").code, ErrorCode::IoFailure);
    assert_eq!(mute.expect_err("mute").code, ErrorCode::IoFailure);
}

#[test]
fn no_default_sink_is_an_error_without_handler_call() {
    let (mut service, seen) = service_with(vec![sink(1, false, 40, false)]);
    let up = service.media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT);
    let mute = service.media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT);
    assert_eq!(
        up.expect_err("no default sink").code,
        ErrorCode::Unavailable
    );
    assert!(mute.is_err());
    assert_eq!(seen.borrow().len(), 0);
}

/// Volume percents of every volume write the handler received, in order.
fn volumes(seen: &Rc<RefCell<Vec<SystemAction>>>) -> Vec<u8> {
    seen.borrow()
        .iter()
        .filter_map(|action| match action {
            SystemAction::SetVolume(volume) => Some(volume.percent),
            _ => None,
        })
        .collect()
}

/// The service's endpoint-2 audio state with the given level and revision, as a helper report.
fn helper_report(service: &SystemService, volume: u8, revision: u64) -> AudioSnapshot {
    let mut audio = service.snapshot().audio.clone();
    audio.endpoints[0].volume_percent = volume;
    audio.revision = revision;
    audio
}

// REGRESSION: a helper report that moves its revision while the first write is still in flight
// shows the old level. The next held-key step must start from the pending target, or the step
// is lost (50 -> 55 -> 55 instead of 55 -> 60).
#[test]
fn held_volume_steps_survive_a_helper_revision_bump_in_flight() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let start = Instant::now();
    service
        .media_audio_key_at(MediaAudioKey::VolumeUp, 100, start)
        .expect("first step");
    let unrelated = helper_report(&service, 50, 2);
    assert!(service.update_audio(unrelated));
    service
        .media_audio_key_at(
            MediaAudioKey::VolumeUp,
            100,
            start + Duration::from_millis(40),
        )
        .expect("second step");
    assert_eq!(volumes(&seen), [55, 60]);
}

// A report that confirms the pending target ends it, so a later level set outside the keys is
// the base of the next step.
#[test]
fn a_confirmed_target_ends_and_the_next_step_starts_from_the_published_level() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let start = Instant::now();
    service
        .media_audio_key_at(MediaAudioKey::VolumeUp, 100, start)
        .expect("first step");
    let confirmed = helper_report(&service, 55, 2);
    assert!(service.update_audio(confirmed));
    let external = helper_report(&service, 20, 3);
    assert!(service.update_audio(external));
    service
        .media_audio_key_at(
            MediaAudioKey::VolumeUp,
            100,
            start + Duration::from_millis(40),
        )
        .expect("second step");
    assert_eq!(volumes(&seen), [55, 25]);
}

// A new backend generation means the old write can never be confirmed: the next step starts
// from the level the restarted backend reports.
#[test]
fn a_new_backend_generation_drops_the_pending_target() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let start = Instant::now();
    service
        .media_audio_key_at(MediaAudioKey::VolumeUp, 100, start)
        .expect("first step");
    let mut restarted = helper_report(&service, 50, 1);
    restarted.generation = 5;
    assert!(service.update_audio(restarted));
    service
        .media_audio_key_at(
            MediaAudioKey::VolumeUp,
            100,
            start + Duration::from_millis(40),
        )
        .expect("second step");
    assert_eq!(volumes(&seen), [55, 55]);
}

// A slider write is an endpoint write like a key: the next key steps from its value.
#[test]
fn a_slider_write_is_the_target_the_next_key_steps_from() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let revision = service.snapshot().revision;
    let slider = SystemAction::SetVolume(AudioVolumeAction {
        target: AudioTarget::Endpoint {
            id: 2,
            kind: AudioEndpointKind::Sink,
        },
        percent: 30,
        generation: 4,
        server_generation: 9,
    });
    service
        .perform_action(slider, revision)
        .expect("slider write");
    service
        .media_audio_key_at(MediaAudioKey::VolumeUp, 100, Instant::now())
        .expect("key step");
    assert_eq!(volumes(&seen), [30, 35]);
}

// A repeat of the in-flight target is not sent again. Past the window the published level is
// the base again, so the next key writes from it.
#[test]
fn a_repeat_of_the_pending_target_is_not_resent_and_the_window_expires() {
    let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
    let start = Instant::now();
    service
        .media_audio_key_at(MediaAudioKey::VolumeUp, 100, start)
        .expect("first step");
    let revision = service.snapshot().revision;
    let repeat = SystemAction::SetVolume(AudioVolumeAction {
        target: AudioTarget::Endpoint {
            id: 2,
            kind: AudioEndpointKind::Sink,
        },
        percent: 55,
        generation: 4,
        server_generation: 9,
    });
    service
        .perform_action_at(repeat, revision, start + Duration::from_millis(10))
        .expect("repeat is ok");
    assert_eq!(
        volumes(&seen),
        [55],
        "a repeat of the in-flight target is skipped"
    );
    service
        .media_audio_key_at(
            MediaAudioKey::VolumeUp,
            100,
            start + MEDIA_AUDIO_PENDING_TTL + Duration::from_millis(100),
        )
        .expect("step after the window");
    assert_eq!(volumes(&seen), [55, 55]);
}
