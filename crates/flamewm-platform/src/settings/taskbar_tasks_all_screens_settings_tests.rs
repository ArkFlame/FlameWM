use super::*;

fn load(text: &str) -> FlameResult<ProductSettings> {
    ConfigStore::default().parse_snapshot(text)
}

// OBSERVABLE: the taskbar lists the windows of every output only when the setting is on; the
// default is off and is not written.
// MUTATION: a default of true, or serializing the default, fails here.
#[test]
fn taskbar_tasks_all_screens_defaults_off_and_is_not_written_at_default() {
    let defaults = ProductSettings::default();
    assert!(!defaults.taskbar_tasks_all_screens);
    let text = ConfigStore::serialize(&defaults);
    assert!(
        !text.contains("taskbarTasksAllScreens"),
        "default must not be written"
    );
}

// OBSERVABLE: an explicit on survives a round trip; an explicit off is accepted and dropped.
#[test]
fn taskbar_tasks_all_screens_round_trips_on_and_drops_explicit_off() {
    let on = load("revision=2\ntaskbarTasksAllScreens=true\n").expect("explicit on");
    assert!(on.taskbar_tasks_all_screens);
    let text = ConfigStore::serialize(&on);
    assert!(text.contains("taskbarTasksAllScreens=true\n"));
    assert_eq!(load(&text).expect("round trip"), on);

    let off = load("revision=2\ntaskbarTasksAllScreens=false\n").expect("explicit off");
    assert!(!off.taskbar_tasks_all_screens);
    assert!(!ConfigStore::serialize(&off).contains("taskbarTasksAllScreens"));
}

// OBSERVABLE: values follow the shared bool convention; anything else is rejected, not coerced,
// and the key is a typed row rather than an unknown key.
#[test]
fn taskbar_tasks_all_screens_rejects_invalid_values_and_is_a_typed_row() {
    for bad in ["maybe", "on", ""] {
        assert!(
            load(&format!("revision=2\ntaskbarTasksAllScreens={bad}\n")).is_err(),
            "taskbarTasksAllScreens={bad:?} must be rejected"
        );
    }
    let parsed = load("revision=2\ntaskbarTasksAllScreens=true\n").expect("valid");
    assert!(
        parsed.unknown_keys.is_empty(),
        "must not fall into unknown_keys"
    );
    let stable = super::stable_setting("taskbarTasksAllScreens").expect("typed taskbar row");
    assert_eq!(
        (stable.get)(&ProductSettings::default()),
        flamewm_api::settings::SettingValue::Boolean(false)
    );
}
