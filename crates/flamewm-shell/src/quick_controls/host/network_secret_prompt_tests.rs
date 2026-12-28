use super::*;

#[test]
fn password_dialog_buttons_sit_side_by_side_inside_the_viewport() {
    let mut document = decode_document(WIFI_PASSWORD_ARTIFACT).expect("password dialog");
    let settings = flamewm_api::settings::SettingsSnapshot::new(1);
    crate::settings_projection::project_menu_background(&mut document, &settings, "wifi-dialog")
        .expect("project shared surface");
    document
        .text_ref("wifi-dialog-name", "Example Wi-Fi")
        .unwrap();
    document.text_ref("wifi-dialog-mask", "********").unwrap();
    // A secret prompt hides the hidden-network name field, as the projection does.
    document.visible("wifi-dialog-ssid-field", false).unwrap();
    let viewport = (380.0, 210.0);
    let rect = |id| {
        document
            .layout_box_by_id(id, viewport)
            .expect("dialog element")
    };
    let cancel = rect("wifi-dialog-cancel");
    let ok = rect("wifi-dialog-ok");
    assert_eq!(cancel.1, ok.1);
    assert_eq!(cancel.3, ok.3);
    assert!(cancel.0 + cancel.2 <= ok.0);
    assert!(ok.1 + ok.3 <= viewport.1);
    if let Some(path) = std::env::var_os("FLAMEWM_WIFI_DIALOG_SHOT") {
        let pixels = flamewm_ui_x11::test_support::paint_popup_software(
            document,
            viewport,
            [30, 33, 35, 255],
        );
        std::fs::write(path, pixels).expect("write dialog preview");
    }
}

#[test]
fn empty_password_builds_no_submit_request() {
    assert!(network_secret_submit_request((4, 9), "", 7).is_none());
}

#[test]
fn non_empty_password_builds_submit_for_its_identity() {
    let request =
        network_secret_submit_request((4, 9), "hunter2", 7).expect("non-empty secret submits");
    match request {
        ControlRequest::SystemAction {
            action:
                flamewm_api::system::SystemAction::SubmitNetworkSecret {
                    request_id,
                    generation,
                    secret,
                },
            expected_revision,
        } => {
            assert_eq!((request_id, generation, expected_revision), (4, 9, 7));
            assert_eq!(secret, "hunter2");
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

/// Cancel (button, Escape, or a dialog that cannot open) wipes the typed text and forgets the
/// request identity, so a later request starts empty. The dispatcher is absent here, so the
/// backend action is dropped; only the local state is observable.
#[test]
fn cancel_clears_the_typed_secret_and_its_request_identity() {
    let mut snapshot = QuickControlSnapshot::new(Default::default());
    snapshot.network_secret.push_str("hunter2");
    snapshot.network_secret_masked_len = 7;
    snapshot.network_secret_request = Some((4, 9));
    snapshot.network_secret_error = true;
    snapshot.network_secret_focused = true;
    helper_events::cancel_network_secret(&mut snapshot, None);
    assert!(snapshot.network_secret.is_empty());
    assert_eq!(snapshot.network_secret_masked_len, 0);
    assert_eq!(snapshot.network_secret_request, None);
    assert_eq!(snapshot.network_secret_submit_id, None);
    assert!(!snapshot.network_secret_error);
    assert!(!snapshot.network_secret_focused);

    // With no request open, cancel has nothing to enqueue and leaves the identity empty.
    helper_events::cancel_network_secret(&mut snapshot, None);
    assert_eq!(snapshot.network_secret_request, None);
}
