use super::*;

#[test]
fn stale_audio_callback_from_old_server_generation_is_ignored() {
    let mut service = SystemService::default();
    let _ = service.pulse_disconnected();
    let accepted = service.update_audio(AudioSnapshot {
        availability: ServiceAvailability::Available,
        generation: 0,
        server_generation: 0,
        volume_percent: 90,
        ..AudioSnapshot::default()
    });
    assert!(!accepted);
}

#[test]
fn backend_absent_report_clears_stale_muted_state_from_a_new_helper() {
    let mut service = SystemService::default();
    assert!(service.update_audio(AudioSnapshot {
        availability: ServiceAvailability::Available,
        generation: 4,
        server_generation: 4,
        muted: true,
        volume_percent: 60,
        ..AudioSnapshot::default()
    }));
    // A restarted helper reports Unavailable with generations starting over at one.
    assert!(service.update_audio(AudioSnapshot {
        availability: ServiceAvailability::Unavailable,
        generation: 1,
        server_generation: 1,
        ..AudioSnapshot::default()
    }));
    assert_eq!(
        service.snapshot().audio.availability,
        ServiceAvailability::Unavailable
    );
    assert!(!service.snapshot().audio.muted);
    assert_eq!(service.snapshot().audio.generation, 4);
    assert!(!service.update_audio(AudioSnapshot {
        availability: ServiceAvailability::Unavailable,
        generation: 2,
        server_generation: 2,
        ..AudioSnapshot::default()
    }));
}

#[test]
fn failed_pulse_retries_do_not_republish_the_audio_snapshot() {
    let mut service = SystemService::default();
    let unavailable = |generation, server_generation| AudioSnapshot {
        availability: ServiceAvailability::Unavailable,
        generation,
        server_generation,
        ..AudioSnapshot::default()
    };
    assert!(service.update_audio(unavailable(1, 1)));
    let revision = service.snapshot.revision;
    assert!(!service.update_audio(unavailable(2, 2)));
    assert_eq!(service.snapshot.revision, revision);
    assert!(service.update_audio(AudioSnapshot {
        availability: ServiceAvailability::Available,
        generation: 3,
        server_generation: 3,
        volume_percent: 40,
        ..AudioSnapshot::default()
    }));
}

#[test]
fn volume_and_mute_bypass_revision_fence_but_other_actions_do_not() {
    let volume = SystemAction::SetVolume(flamewm_api::system::AudioVolumeAction {
        target: flamewm_api::system::AudioTarget::Stream { id: 1 },
        percent: 40,
        generation: 0,
        server_generation: 0,
    });
    let mute = SystemAction::SetMute(flamewm_api::system::AudioMuteAction {
        target: flamewm_api::system::AudioTarget::Stream { id: 1 },
        muted: true,
        generation: 0,
        server_generation: 0,
    });
    assert!(bypasses_revision_fence(&volume));
    assert!(bypasses_revision_fence(&mute));
    assert!(!bypasses_revision_fence(&SystemAction::SetWifiEnabled(
        true
    )));
}

// REGRESSION: a Scan issued from a popup whose revision is stale must reach the
// provider instead of failing with "stale system snapshot revision".
// MUTATION: removing Scan from bypasses_revision_fence fails this test.
#[test]
fn scan_and_connect_bypass_revision_fence_and_reach_handler() {
    let mut service = SystemService::default();
    let calls = std::rc::Rc::new(std::cell::RefCell::new(0_u32));
    let seen = std::rc::Rc::clone(&calls);
    service.set_action_handler(Box::new(move |action, _| {
        assert!(matches!(action, SystemAction::Scan));
        *seen.borrow_mut() += 1;
        Ok(())
    }));
    let stale = service.snapshot().revision.wrapping_add(7);
    service
        .perform_action(SystemAction::Scan, stale)
        .expect("scan is not revision-fenced");
    assert_eq!(*calls.borrow(), 1);
}

// FAILURE PATH: a revision-fenced action (SetWifiEnabled) still rejects a stale revision
// and never reaches the provider, so the fence itself is not removed.
#[test]
fn wifi_toggle_stays_revision_fenced() {
    let mut service = SystemService::default();
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = std::rc::Rc::clone(&reached);
    service.set_action_handler(Box::new(move |_, _| {
        flag.set(true);
        Ok(())
    }));
    let stale = service.snapshot().revision.wrapping_add(7);
    let error = service
        .perform_action(SystemAction::SetWifiEnabled(true), stale)
        .expect_err("stale wifi toggle must fail");
    assert_eq!(error.code, ErrorCode::StaleRevision);
    assert!(!reached.get());
}

#[test]
fn power_update_bumps_revision_only_on_change() {
    let mut service = SystemService::default();
    let update = PowerSnapshot {
        available: ServiceAvailability::Available,
        present: true,
        percent: 87,
        ..PowerSnapshot::default()
    };
    assert!(service.update_power(update));
    assert_eq!(service.snapshot().revision, 1);
    assert!(!service.update_power(update));
    assert_eq!(service.snapshot().revision, 1);
}

#[test]
fn power_profile_action_requires_an_offered_profile_and_bypasses_revision_fence() {
    use flamewm_api::system::{PowerProfile, PowerProfilesSnapshot};
    let mut service = SystemService::default();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    let stale = service.snapshot().revision.wrapping_add(7);
    // Service absent: no profile is offered, so the action is refused before the handler.
    assert!(
        service
            .perform_action(SystemAction::SetPowerProfile(PowerProfile::Balanced), stale)
            .is_err()
    );
    assert_eq!(seen.borrow().len(), 0);

    let _ = service.update_power_profiles(PowerProfilesSnapshot {
        available: true,
        active: Some(PowerProfile::Balanced),
        profiles: vec![PowerProfile::PowerSaver, PowerProfile::Balanced],
    });
    let stale = service.snapshot().revision.wrapping_add(7);
    assert!(
        service
            .perform_action(
                SystemAction::SetPowerProfile(PowerProfile::Performance),
                stale
            )
            .is_err()
    );
    service
        .perform_action(
            SystemAction::SetPowerProfile(PowerProfile::PowerSaver),
            stale,
        )
        .expect("offered profile is not revision-fenced");
    assert_eq!(
        seen.borrow().as_slice(),
        [SystemAction::SetPowerProfile(PowerProfile::PowerSaver)]
    );
}

#[test]
fn bluetooth_device_action_bypasses_revision_fence_and_reaches_handler() {
    use flamewm_api::system::{BluetoothDeviceAction, BluetoothDeviceOp};
    let mut service = SystemService::default();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    let action = SystemAction::BluetoothDevice(
        BluetoothDeviceAction::new(BluetoothDeviceOp::Pair, "AA:BB:CC:DD:EE:FF")
            .expect("valid address"),
    );
    let stale = service.snapshot().revision.wrapping_add(7);
    service
        .perform_action(action.clone(), stale)
        .expect("bluetooth write is not revision-fenced");
    assert_eq!(seen.borrow().as_slice(), [action]);
}

#[test]
fn vpn_connection_is_revision_fenced_and_reaches_handler_when_current() {
    let mut service = SystemService::default();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    let action = SystemAction::VpnConnection(flamewm_api::system::VpnConnectionAction {
        op: flamewm_api::system::VpnConnectionOp::Activate,
        uuid: flamewm_api::system::VpnConnectionUuid::new("3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f")
            .expect("valid uuid"),
    });
    let stale = service.snapshot().revision.wrapping_add(7);
    assert!(service.perform_action(action.clone(), stale).is_err());
    assert_eq!(seen.borrow().len(), 0);
    let current = service.snapshot().revision;
    service
        .perform_action(action.clone(), current)
        .expect("current revision reaches handler");
    assert_eq!(seen.borrow().as_slice(), [action]);
}

#[test]
fn battery_menu_actions_bypass_revision_fence_but_still_reach_handler() {
    let mut service = SystemService::default();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    let _ = service.update_power(PowerSnapshot {
        percent: 50,
        ..PowerSnapshot::default()
    });
    let stale = service.snapshot().revision.wrapping_add(7);
    service
        .perform_action(SystemAction::BatteryMenuOpened, stale)
        .expect("menu open is not revision-fenced");
    assert_eq!(seen.borrow().as_slice(), [SystemAction::BatteryMenuOpened]);
}

#[test]
fn reconnect_backoff_is_bounded() {
    let mut backoff = ReconnectBackoff::default();
    let mut last = 0;
    for _ in 0..32 {
        last = backoff.next_delay_ms();
    }
    assert_eq!(last, 30_000);
}

#[test]
fn revision_changes_only_for_logical_snapshot_changes() {
    let mut service = SystemService::default();
    let update = NetworkSnapshot {
        generation: 1,
        ..NetworkSnapshot::default()
    };
    assert!(service.update_network(update.clone()));
    assert_eq!(service.snapshot().revision, 1);
    assert!(!service.update_network(update));
    assert_eq!(service.snapshot().revision, 1);
}

#[test]
fn action_rejects_stale_revision_before_missing_provider() {
    let mut service = SystemService::default();
    let error = service
        .perform_action(SystemAction::SetWifiEnabled(true), 1)
        .expect_err("stale action must fail");
    assert_eq!(error.code, ErrorCode::StaleRevision);
}

#[test]
fn brightness_step_moves_five_percent_and_clamps_to_0_through_100() {
    assert_eq!(stepped_brightness(0, false), 0);
    assert_eq!(stepped_brightness(3, false), 0);
    assert_eq!(stepped_brightness(40, true), 45);
    assert_eq!(stepped_brightness(40, false), 35);
    assert_eq!(stepped_brightness(98, true), 100);
    assert_eq!(stepped_brightness(100, true), 100);
    assert_eq!(stepped_brightness(250, true), 100);
    assert_eq!(stepped_brightness(250, false), 95);
}

fn service_with_brightness(
    percent: u8,
    availability: ServiceAvailability,
    generation: u64,
) -> (
    SystemService,
    std::rc::Rc<std::cell::RefCell<Vec<SystemAction>>>,
) {
    let mut service = SystemService::default();
    assert!(service.update_brightness(BrightnessSnapshot {
        availability,
        generation,
        percent,
    }));
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&seen);
    service.set_action_handler(Box::new(move |action, _| {
        sink.borrow_mut().push(action);
        Ok(())
    }));
    (service, seen)
}

#[test]
fn brightness_key_dispatches_the_stepped_percent_with_the_current_generation() {
    let (mut service, seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
    service
        .media_brightness_key(MediaBrightnessKey::Up)
        .expect("dispatch");
    assert_eq!(
        seen.borrow().as_slice(),
        [SystemAction::SetBrightness(BrightnessAction {
            percent: 45,
            generation: 6,
        })]
    );
}

#[test]
fn two_brightness_presses_step_twice_from_the_predicted_level() {
    // The write is only queued, so the device still reads 40 after the first press. The second
    // press must step from the 45 the platform already holds, and each press must move the revision.
    let (mut service, seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
    let before = service.snapshot().revision;
    service
        .media_brightness_key(MediaBrightnessKey::Up)
        .expect("first press");
    let after_first = service.snapshot().revision;
    assert_ne!(
        after_first, before,
        "the first press must publish its level"
    );
    service
        .media_brightness_key(MediaBrightnessKey::Up)
        .expect("second press");
    assert_ne!(service.snapshot().revision, after_first);
    assert_eq!(service.snapshot().brightness.percent, 50);
    assert_eq!(
        seen.borrow().as_slice(),
        [
            SystemAction::SetBrightness(BrightnessAction {
                percent: 45,
                generation: 6,
            }),
            SystemAction::SetBrightness(BrightnessAction {
                percent: 50,
                generation: 6,
            }),
        ]
    );
}

#[test]
fn brightness_key_without_a_device_is_unavailable_and_dispatches_nothing() {
    let (mut service, seen) = service_with_brightness(40, ServiceAvailability::Unavailable, 0);
    let error = service
        .media_brightness_key(MediaBrightnessKey::Down)
        .expect_err("no backlight");
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(seen.borrow().len(), 0);
}

#[test]
fn brightness_generation_fence_rejects_a_stale_action() {
    let (mut service, _seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
    let stale = SystemAction::SetBrightness(BrightnessAction {
        percent: 45,
        generation: 5,
    });
    let error = service
        .perform_action(stale, service.snapshot().revision)
        .expect_err("stale generation must fail");
    assert_eq!(error.code, ErrorCode::StaleRevision);
}

#[test]
fn brightness_action_rejects_percent_above_100() {
    let (mut service, _seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
    let error = service
        .perform_action(
            SystemAction::SetBrightness(BrightnessAction {
                percent: 101,
                generation: 6,
            }),
            service.snapshot().revision,
        )
        .expect_err("out-of-range percent must fail");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
}

#[test]
fn brightness_update_is_ignored_from_an_older_generation() {
    let mut service = SystemService::default();
    assert!(service.update_brightness(BrightnessSnapshot {
        availability: ServiceAvailability::Available,
        generation: 3,
        percent: 70,
    }));
    assert!(!service.update_brightness(BrightnessSnapshot {
        availability: ServiceAvailability::Available,
        generation: 2,
        percent: 10,
    }));
    assert_eq!(service.snapshot().brightness.percent, 70);
}
