use super::*;

#[test]
fn hotkey_controller_seam_preserves_escape_as_clear_binding() {
    let (requests, mut transport) = recording_transport();
    transport.responses.extend([
        Ok(ControlResponse::Shortcuts(shortcut_snapshot_with(&[(
            "ToggleStartMenu",
            "Super",
        )]))),
        Ok(ControlResponse::CaptureLease(7)),
        Ok(ControlResponse::Unit),
        Ok(ControlResponse::Unit),
        Ok(ControlResponse::Shortcuts(ShortcutSnapshot {
            revision: 2,
            bindings: BTreeMap::new(),
        })),
        Ok(ControlResponse::Settings(SettingsSnapshot::new(3))),
    ]);
    let mut client = SettingsClient::new(transport);
    client
        .refresh_shortcuts()
        .expect("initial shortcut snapshot");
    client
        .begin_hotkey_capture("ToggleStartMenu")
        .expect("begin lease");
    assert!(client.capture_hotkey("Escape"));
    client.commit_hotkey_capture().expect("clear hotkey");
    assert!(matches!(
        requests.borrow().get(1),
        Some(ControlRequest::BeginHotkeyCapture {
            action,
            expected_revision,
        })
            if action == "ToggleStartMenu" && *expected_revision == 7
    ));
    assert!(matches!(
        requests.borrow().get(2),
        Some(ControlRequest::EndHotkeyCapture { lease: 7 })
    ));
    assert!(
        matches!(requests.borrow().get(3), Some(ControlRequest::ClearShortcut { action, .. }) if action == "ToggleStartMenu")
    );
}

#[test]
fn hotkey_rows_expose_capture_none_and_default_actions() {
    let actions = markup_actions();
    for row in &crate::HOTKEY_ROWS {
        for (suffix, operation) in [
            ("", crate::HotkeyOperation::Capture),
            (".clear", crate::HotkeyOperation::Clear),
            (".reset", crate::HotkeyOperation::Reset),
        ] {
            let action = format!("settings.hotkey.{}{suffix}", row.slot);
            assert!(actions.contains(&action.as_str()), "missing {action}");
            let parsed = crate::parse_action(&action).expect("valid hotkey action");
            assert!(
                matches!(parsed, crate::SettingsAction::Hotkey(target, actual)
                if target == row.action && std::mem::discriminant(&actual) == std::mem::discriminant(&operation)),
                "incorrect hotkey action: {action}"
            );
        }
    }
}
