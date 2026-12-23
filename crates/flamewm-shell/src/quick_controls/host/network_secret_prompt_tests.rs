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
    assert!(
        field
            .split_once('}')
            .expect("field rule")
            .0
            .contains("height:38px")
    );
    let source = include_str!("wifi_password.rs");
    assert!(source.contains("authentication_retry"));
    assert!(source.contains("Wrong Password"));
    assert!(source.contains("repeat(snapshot.network_secret_masked_len)"));
    assert!(!source.contains("&snapshot.network_secret,"));
}

#[test]
fn password_dialog_edits_and_failed_submits_request_reprojection() {
    let events = include_str!("helper_events.rs");
    let route = events
        .split_once("fn route_password_event(")
        .expect("dialog input route")
        .1;
    for edit in [
        "snapshot.network_secret.pop();",
        "snapshot.network_secret.push_str(text);",
    ] {
        let after = route.split_once(edit).expect("edit exists").1;
        assert!(
            after
                .split_once('}')
                .expect("edit block")
                .0
                .contains("*reprojection = true;")
        );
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
    for (sheet, html) in [
        (
            "network",
            include_str!("../../../../../ui/shell/network.html"),
        ),
        (
            "bluetooth-popup",
            include_str!("../../../../../ui/shell/bluetooth-popup.html"),
        ),
    ] {
        let text_rule = css_rule(html, ".network-text");
        assert!(
            text_rule.contains("min-width:0") && text_rule.contains("overflow:hidden"),
            "{sheet}: row text column must be shrinkable: {text_rule}"
        );
        for selector in [".network-name", ".network-status"] {
            let rule = css_rule(html, selector);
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

fn css_rule<'a>(html: &'a str, selector: &str) -> &'a str {
    let start = html.split_once(selector).expect("CSS selector").1;
    start.split_once('}').expect("CSS rule").0
}
