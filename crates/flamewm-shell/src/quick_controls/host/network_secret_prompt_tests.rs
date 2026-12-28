use super::*;

/// The credential surface has its own document, a sized field, and distinct
/// actions. The renderer receives only the mask.
#[test]
fn password_dialog_has_field_and_actions() {
    let html = include_str!("../../../../../ui/shell/wifi-password.html");
    assert!(html.contains("role=\"dialog\""));
    assert!(html.contains("Enter Password"));
    assert!(html.contains("role=\"textbox\""));
    assert!(html.contains("data-action=\"wifi.password.cancel\""));
    assert!(html.contains("data-action=\"wifi.password.submit\""));
    let field = html.split_once(".wifi-field {").expect("field style").1;
    assert!(field
        .split_once('}')
        .expect("field rule")
        .0
        .contains("height:38px"));
    let source = include_str!("wifi_password.rs");
    assert!(source.contains("authentication_retry"));
    assert!(source.contains("Wrong Password"));
    assert!(source.contains("repeat(snapshot.network_secret_masked_len)"));
    assert!(!source.contains("&snapshot.network_secret,"));
}

#[test]
fn password_dialog_uses_surface_theme_and_centers_button_content() {
    let html = include_str!("../../../../../ui/shell/wifi-password.html");
    let button = html
        .split_once(".wifi-button {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    assert!(button.contains("display:flex"));
    assert!(button.contains("align-items:center"));
    assert!(button.contains("justify-content:center"));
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
fn password_dialog_edits_and_failed_submits_request_reprojection() {
    let events = include_str!("helper_events.rs");
    let route = events
        .split_once("fn route_password_event(")
        .expect("dialog input route")
        .1;
    // Each edit's arm must end by requesting a repaint: the backspace block closes at its `}`,
    // the typed-text arm (which may append nothing once the cap is full) at its `_ =>` fallback.
    for (edit, arm_end) in [
        ("snapshot.network_secret.pop();", "}"),
        ("snapshot.network_secret.push_within_limit(text)", "_ =>"),
    ] {
        let after = route.split_once(edit).expect("edit exists").1;
        assert!(after
            .split_once(arm_end)
            .expect("edit block")
            .0
            .contains("*reprojection = true;"));
    }
    let source = include_str!("run.rs");
    let outcome = source
        .split_once("take_network_secret_outcomes();")
        .expect("outcome drain")
        .1;
    assert!(outcome.contains("network_secret_error = true;"));
    assert!(outcome.contains("system_reprojection_pending = true;"));
}

/// Network and Bluetooth rows put a name, a status and an action in one
/// fixed-height flex row. The text column must be able to shrink below its
/// longest word, and names must ellipsize on one line; otherwise a long SSID or
/// device name pushes Connect/Forget out of the popup and wraps into the row below.
/// The renderer only shrinks flex items whose main-axis overflow is not `visible`,
/// so `min-width:0` alone is not enough: the text column also needs `overflow:hidden`.
#[test]
fn network_row_names_shrink_and_ellipsize_without_pushing_actions() {
    for (sheet, _html) in [
        (
            "network",
            include_str!("../../../../../ui/shell/network.html"),
        ),
        (
            "bluetooth-popup",
            include_str!("../../../../../ui/shell/bluetooth-popup.html"),
        ),
    ] {
        let shared = include_str!("../../../../../ui/shell/flamewm.css");
        let text_rule = css_rule(shared, ".network-text");
        assert!(
            text_rule.contains("min-width:0") && text_rule.contains("overflow:hidden"),
            "{sheet}: row text column must be shrinkable: {text_rule}"
        );
        for selector in [".network-name", ".network-status"] {
            let rule = css_rule(shared, selector);
            assert!(
                rule.contains("white-space:nowrap")
                    && rule.contains("overflow:hidden")
                    && rule.contains("text-overflow:ellipsis"),
                "{sheet}: {selector} must ellipsize on one line: {rule}"
            );
        }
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

/// A request whose dialog cannot open is dismissed and cancelled through the same path as the
/// Cancel button, once: NetworkManager must be answered, and the dismissal stops a retry per tick.
#[test]
fn dialog_that_cannot_open_dismisses_and_cancels_the_request() {
    let source = include_str!("wifi_password.rs");
    let branch = source
        .split_once("if !show_password_dialog(runtime, surfaces, snapshot, id) {")
        .expect("show failure branch")
        .1
        .split_once("} else if let Some(popup)")
        .expect("branch end")
        .0;
    assert!(branch.contains("surfaces.password_dismissed = Some(id);"));
    assert!(branch.contains("helper_events::cancel_network_secret(snapshot, dispatcher);"));
}

fn css_rule<'a>(html: &'a str, selector: &str) -> &'a str {
    let start = html.split_once(selector).expect("CSS selector").1;
    start.split_once('}').expect("CSS rule").0
}

#[test]
fn every_bluetooth_slot_declares_every_device_glyph() {
    let html = include_str!("../../../../../ui/shell/bluetooth-popup.html");
    for slot in 1..=6 {
        for kind in [
            "generic", "audio", "keyboard", "computer", "phone", "mouse", "gamepad",
        ] {
            let id = format!("id=\"network-bluetooth-device-{slot}-{kind}\"");
            assert!(html.contains(&id), "missing {id}");
        }
    }
}
