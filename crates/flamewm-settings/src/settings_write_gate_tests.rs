//! The unread-value gate in `execute`: a control whose value the settings snapshot does not hold
//! must not write, and a control whose value it does hold must not be gated.

use std::cell::RefCell;
use std::rc::Rc;

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_control_core::ControlResponse;

use super::actions::SettingsAction;
use super::test_transport::ScriptedTransport;
use super::*;

fn snapshot_with(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(1);
    for (key, value) in entries {
        snapshot.values.insert((*key).to_owned(), value.clone());
    }
    snapshot
}

#[test]
fn control_with_an_absent_value_is_gated_and_sends_nothing() {
    let mut transport = ScriptedTransport::default();
    let requests = Rc::new(RefCell::new(Vec::new()));
    transport.requests = requests.clone();
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(snapshot_with(&[]))));
    let mut app = SettingsApplication::new(transport);
    app.client.refresh_settings().expect("settings snapshot");
    let sent_before = requests.borrow().len();

    assert!(app.writes_unread_value(&SettingsAction::Toggle("reduceTransparency")));
    assert_eq!(
        app.execute(SettingsAction::Toggle("reduceTransparency")),
        Ok(())
    );
    assert_eq!(requests.borrow().len(), sent_before);
}

#[test]
fn control_with_a_held_value_is_not_gated() {
    let mut transport = ScriptedTransport::default();
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(snapshot_with(&[
            ("reduceTransparency", SettingValue::Boolean(false)),
            ("surfaceOpacity", SettingValue::Percent(80)),
        ]))));
    let mut app = SettingsApplication::new(transport);
    app.client.refresh_settings().expect("settings snapshot");

    assert!(!app.writes_unread_value(&SettingsAction::Toggle("reduceTransparency")));
    assert!(!app.writes_unread_value(&SettingsAction::PercentStep("surfaceOpacity", 5)));
}

#[test]
fn every_control_is_gated_while_no_snapshot_has_arrived() {
    let app = SettingsApplication::new(ScriptedTransport::default());

    assert!(app.writes_unread_value(&SettingsAction::Toggle("reduceTransparency")));
    assert!(app.writes_unread_value(&SettingsAction::PercentStep("surfaceOpacity", -5)));
    // Actions that carry no stored value are never gated.
    assert!(!app.writes_unread_value(&SettingsAction::AppearanceTab(AppearanceTab::Animations)));
}
