use super::*;

#[test]
fn display_mode_slots_show_one_label_per_mode_with_distinct_ids() {
    let mut transport = RecordingTransport::default();
    transport
        .responses
        .push_back(Ok(ControlResponse::Displays(two_mode_display_snapshot())));
    let mut application = displays_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.display.select.0"), &mut document)
        .expect("display select");

    assert_eq!(document.visible.get("display-mode-slot-0"), Some(&true));
    assert_eq!(document.visible.get("display-mode-slot-1"), Some(&true));
    assert_eq!(document.visible.get("display-mode-slot-2"), Some(&false));
    let first = document
        .texts
        .get("display-mode-slot-0")
        .expect("slot 0 label");
    let second = document
        .texts
        .get("display-mode-slot-1")
        .expect("slot 1 label");
    assert!(first.contains("1920 x 1080"), "slot 0 label: {first}");
    assert!(second.contains("1280 x 720"), "slot 1 label: {second}");
    assert_ne!(first, second);
}

#[test]
fn display_mode_slot_action_begins_the_mapped_mode() {
    let (requests, mut transport) = recording_transport();
    transport
        .responses
        .push_back(Ok(ControlResponse::Displays(two_mode_display_snapshot())));
    transport
        .responses
        .push_back(Ok(ControlResponse::Transaction(
            flamewm_api::TransactionId(11),
        )));
    let mut application = displays_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.display.select.0"), &mut document)
        .expect("display select");
    application
        .handle_action(&release("settings.display.slot.1"), &mut document)
        .expect("mode slot begin");

    let begun = requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            ControlRequest::BeginDisplayMode { mode, .. } => Some(*mode),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(begun, vec![ModeId(8)]);
}

#[test]
fn display_mode_slots_and_actions_follow_the_selected_output() {
    let (requests, mut transport) = recording_transport();
    transport.responses.extend([
        Ok(ControlResponse::Displays(two_output_display_snapshot())),
        Ok(ControlResponse::Transaction(flamewm_api::TransactionId(12))),
    ]);
    let mut application = displays_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.display.select.1"), &mut document)
        .expect("select DP-1");
    assert!(document.texts["display-mode-slot-0"].contains("1920 x 1080"));
    application
        .handle_action(&release("settings.display.slot.1"), &mut document)
        .expect("begin DP-1 mode");
    assert!(
        matches!(requests.borrow().last(), Some(ControlRequest::BeginDisplayMode { output, mode: ModeId(8), .. }) if output == &OutputId::new("DP-1"))
    );
}

#[test]
fn display_confirmation_keep_revert_and_errors_track_pending_state() {
    for (action, response, expected_pending) in [
        ("settings.display.keep", Ok(ControlResponse::Unit), false),
        ("settings.display.revert", Ok(ControlResponse::Unit), false),
        (
            "settings.display.keep",
            Err(flamewm_control_core::ControlError {
                name: "com.arkflame.FlameWM1.Error.StaleRevision",
                code: flamewm_api::ErrorCode::StaleRevision,
                message: "stale transaction".to_owned(),
            }),
            true,
        ),
    ] {
        let (requests, mut transport) = recording_transport();
        let mut pending = two_mode_display_snapshot();
        pending.pending = Some(flamewm_api::display::PendingModeChange {
            transaction: flamewm_api::TransactionId(21),
            output: OutputId::new("HDMI-1"),
            mode: ModeId(8),
            deadline_ms: 5000,
        });
        transport
            .responses
            .push_back(Ok(ControlResponse::Displays(pending.clone())));
        // Confirmation re-reads the authoritative transaction before resolving it.
        transport
            .responses
            .push_back(Ok(ControlResponse::Displays(pending)));
        if expected_pending {
            transport.responses.push_back(response);
        } else {
            let mut settled = two_mode_display_snapshot();
            settled.outputs[0].current_mode = if action.ends_with("keep") {
                ModeId(8)
            } else {
                ModeId(7)
            };
            transport.responses.push_back(response);
            transport
                .responses
                .push_back(Ok(ControlResponse::Displays(settled)));
        }
        let mut application = displays_application(transport);
        let mut document = ProbeDocument::default();
        let before = crate::monotonic_now_ms();
        let result = application.handle_action(&release(action), &mut document);
        let after = crate::monotonic_now_ms();
        assert_eq!(result.is_err(), expected_pending);
        assert_eq!(
            application
                .client()
                .ui()
                .pending_display_transaction
                .is_some(),
            expected_pending
        );
        assert!(
            matches!(requests.borrow().get(2), Some(ControlRequest::KeepDisplayMode { transaction: flamewm_api::TransactionId(21), now_ms }) if action.ends_with("keep") && *now_ms >= before && *now_ms <= after)
                || matches!(requests.borrow().get(2), Some(ControlRequest::RevertDisplayMode { transaction: flamewm_api::TransactionId(21) }) if action.ends_with("revert"))
        );
    }
}

#[test]
fn stale_parent_confirmation_does_not_resolve_a_newer_display_change() {
    for action in ["settings.display.keep", "settings.display.revert"] {
        let (requests, mut transport) = recording_transport();
        let mut initial = two_mode_display_snapshot();
        initial.pending = Some(flamewm_api::display::PendingModeChange {
            transaction: flamewm_api::TransactionId(21),
            output: OutputId::new("HDMI-1"),
            mode: ModeId(8),
            deadline_ms: 5_000,
        });
        let mut newer = initial.clone();
        newer.pending.as_mut().unwrap().transaction = flamewm_api::TransactionId(22);
        transport.responses.extend([
            Ok(ControlResponse::Displays(initial)),
            Ok(ControlResponse::Displays(newer)),
        ]);
        let mut application = displays_application(transport);
        let mut document = ProbeDocument::default();
        assert!(
            application
                .handle_action(&release(action), &mut document)
                .is_err()
        );
        assert!(requests.borrow().iter().all(|request| !matches!(
            request,
            ControlRequest::KeepDisplayMode { .. } | ControlRequest::RevertDisplayMode { .. }
        )));
        assert_eq!(
            application.client().ui().pending_display_transaction,
            Some(flamewm_api::TransactionId(22))
        );
    }
}

#[test]
fn focused_scale_slider_arrow_key_applies_one_five_percent_step() {
    for (initial_scale, expected_scale) in [(100, 105), (110, 115)] {
        let (requests, mut transport) = recording_transport();
        let mut initial = display_snapshot();
        initial.outputs[0].shell_scale_percent = initial_scale;
        let mut updated = display_snapshot();
        updated.outputs[0].shell_scale_percent = expected_scale;
        transport.responses.extend([
            Ok(ControlResponse::Displays(initial)),
            Ok(ControlResponse::Unit),
            Ok(ControlResponse::Displays(updated)),
        ]);
        let mut application = displays_application(transport);
        let mut document = ProbeDocument::default();
        application
            .handle_action(
                &UiActionEvent {
                    phase: UiActionPhase::Press,
                    ..release(crate::DISPLAY_SCALE_SLIDER)
                },
                &mut document,
            )
            .expect("focus scale slider");
        application
            .handle_key_event(
                &flamewm_ui_x11::UiKeyEvent {
                    phase: flamewm_ui_x11::UiKeyPhase::Release,
                    key: "Right".to_owned(),
                    modifiers: Vec::new(),
                    text: None,
                },
                &mut document,
            )
            .expect("step display scale");
        assert!(requests.borrow().iter().any(|request| matches!(
            request,
            ControlRequest::SetShellScale { percent, .. } if *percent == expected_scale
        )));
    }
}

#[test]
fn arrow_keys_step_the_focused_slider_without_a_press() {
    // WAI-ARIA slider: arrows change the value of the slider that has focus; no pointer press or
    // Return activation arms it first.
    let (requests, mut transport) = recording_transport();
    let mut initial = display_snapshot();
    initial.outputs[0].shell_scale_percent = 100;
    let mut updated = display_snapshot();
    updated.outputs[0].shell_scale_percent = 105;
    transport.responses.extend([
        Ok(ControlResponse::Displays(initial)),
        Ok(ControlResponse::Unit),
        Ok(ControlResponse::Displays(updated)),
    ]);
    let mut application = displays_application(transport);
    let mut document = ProbeDocument {
        focused: Some(crate::DISPLAY_SCALE_SLIDER.to_owned()),
        ..ProbeDocument::default()
    };
    application
        .handle_key_event(
            &flamewm_ui_x11::UiKeyEvent {
                phase: flamewm_ui_x11::UiKeyPhase::Release,
                key: "Right".to_owned(),
                modifiers: Vec::new(),
                text: None,
            },
            &mut document,
        )
        .expect("step focused display scale");
    assert!(requests.borrow().iter().any(|request| matches!(
        request,
        ControlRequest::SetShellScale { percent, .. } if *percent == 105
    )));
}

#[test]
fn arrow_keys_on_an_unfocused_slider_do_nothing() {
    let (requests, mut transport) = recording_transport();
    transport
        .responses
        .push_back(Ok(ControlResponse::Displays(display_snapshot())));
    let mut application = displays_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_key_event(
            &flamewm_ui_x11::UiKeyEvent {
                phase: flamewm_ui_x11::UiKeyPhase::Release,
                key: "Right".to_owned(),
                modifiers: Vec::new(),
                text: None,
            },
            &mut document,
        )
        .expect("arrow without focus");
    assert!(
        !requests
            .borrow()
            .iter()
            .any(|request| matches!(request, ControlRequest::SetShellScale { .. }))
    );
}

#[test]
fn display_steppers_begin_the_neighbouring_mode_and_hide_dead_arrows() {
    let (requests, mut transport) = recording_transport();
    let mut snapshot = two_mode_display_snapshot();
    // A second refresh rate at 1920x1080, so the refresh stepper has a neighbour above 60 Hz.
    snapshot.outputs[0].modes.push(DisplayMode {
        id: ModeId(9),
        resolution: Size::new(1920, 1080),
        refresh_millihz: 144_000,
        preferred: false,
    });
    transport.responses.extend([
        Ok(ControlResponse::Displays(snapshot)),
        Ok(ControlResponse::Transaction(flamewm_api::TransactionId(21))),
    ]);
    let mut application = displays_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.display.select.0"), &mut document)
        .expect("display select");

    // At the lowest refresh rate and the largest resolution, the matching arrows are hidden.
    assert_eq!(
        document.visible.get("display-refresh-prev-off"),
        Some(&true)
    );
    assert_eq!(
        document.visible.get("display-refresh-next-off"),
        Some(&false)
    );
    assert_eq!(
        document.visible.get("display-resolution-prev-off"),
        Some(&true)
    );
    assert_eq!(
        document.visible.get("display-resolution-next-off"),
        Some(&false)
    );
    assert!(document.texts["display-selected-resolution"].contains("1920 x 1080"));

    // The dead arrow sends nothing; the live arrow begins the 144 Hz mode.
    application
        .handle_action(&release("settings.display.refresh.prev"), &mut document)
        .expect("dead refresh arrow is a no-op");
    application
        .handle_action(&release("settings.display.refresh.next"), &mut document)
        .expect("refresh step begin");
    let begun = requests
        .borrow()
        .iter()
        .filter_map(|request| match request {
            ControlRequest::BeginDisplayMode { mode, .. } => Some(*mode),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(begun, vec![ModeId(9)]);
}
