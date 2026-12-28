use super::*;

fn load(text: &str) -> FlameResult<ProductSettings> {
    ConfigStore::default().parse_snapshot(text)
}

// OBSERVABLE: the default middle-click action is a new instance (Plasma's default) and is not
// written to the settings file.
// MUTATION: a different default, or serializing the default, fails here.
#[test]
fn taskbar_middle_click_defaults_to_new_instance_and_is_not_written_at_default() {
    let defaults = ProductSettings::default();
    assert_eq!(
        defaults.taskbar_middle_click_action,
        MiddleClickAction::NewInstance
    );
    let text = ConfigStore::serialize(&defaults);
    assert!(
        !text.contains("taskbarMiddleClickAction"),
        "default must not be written"
    );
}

// OBSERVABLE: every wire value parses to its variant and survives a round trip; a non-default
// value is written back.
#[test]
fn taskbar_middle_click_round_trips_every_wire_value() {
    for (wire, action) in [
        ("none", MiddleClickAction::None),
        ("close", MiddleClickAction::Close),
        ("newInstance", MiddleClickAction::NewInstance),
        ("toggleMinimized", MiddleClickAction::ToggleMinimized),
    ] {
        let text = format!("revision=2\ntaskbarMiddleClickAction={wire}\n");
        let parsed = load(&text).expect("valid wire value");
        assert_eq!(parsed.taskbar_middle_click_action, action, "{wire}");
        assert!(parsed.unknown_keys.is_empty(), "{wire} is a typed row");
        let written = ConfigStore::serialize(&parsed);
        assert_eq!(load(&written).expect("round trip"), parsed, "{wire}");
    }
}

// OBSERVABLE: an unknown value is rejected, not coerced to the default.
#[test]
fn taskbar_middle_click_rejects_unknown_values() {
    for bad in ["", "Close", "minimize", "true"] {
        assert!(
            load(&format!("revision=2\ntaskbarMiddleClickAction={bad}\n")).is_err(),
            "taskbarMiddleClickAction={bad:?} must be rejected"
        );
    }
}

// OBSERVABLE: the typed row reads the default from the product settings.
#[test]
fn taskbar_middle_click_row_reads_the_product_default() {
    let stable = super::stable_setting("taskbarMiddleClickAction").expect("typed taskbar row");
    assert_eq!(
        (stable.get)(&ProductSettings::default()),
        flamewm_api::settings::SettingValue::Text("newInstance".to_owned())
    );
}
