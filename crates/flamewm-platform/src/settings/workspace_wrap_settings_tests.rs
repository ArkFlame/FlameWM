use super::*;

fn load(text: &str) -> FlameResult<ProductSettings> {
    ConfigStore::default().parse_snapshot(text)
}

// OBSERVABLE: directional workspace shortcuts wrap by default, and the default is not written.
// MUTATION: a default of false, or serializing the default, fails here.
#[test]
fn workspace_wrap_defaults_on_and_is_not_written_at_default() {
    let defaults = ProductSettings::default();
    assert!(defaults.workspace_wrap);
    let text = ConfigStore::serialize(&defaults);
    assert!(
        !text.contains("workspaceWrap"),
        "default must not be written"
    );
}

// OBSERVABLE: an explicit off survives a round trip (the edge-limited mode); an explicit on is
// accepted and dropped because it is the default.
#[test]
fn workspace_wrap_round_trips_off_and_drops_explicit_on() {
    let off = load("revision=2\nworkspaceWrap=false\n").expect("explicit off");
    assert!(!off.workspace_wrap);
    let text = ConfigStore::serialize(&off);
    assert!(text.contains("workspaceWrap=false\n"));
    assert_eq!(load(&text).expect("round trip"), off);

    let on = load("revision=2\nworkspaceWrap=true\n").expect("explicit on");
    assert!(on.workspace_wrap);
    assert!(!ConfigStore::serialize(&on).contains("workspaceWrap"));
}

// OBSERVABLE: only the shared bool spelling is accepted, and the key is a typed row rather than an
// unknown key, so the WMs can read it from the settings snapshot.
#[test]
fn workspace_wrap_rejects_invalid_values_and_is_a_typed_row() {
    for bad in ["maybe", "on", ""] {
        assert!(
            load(&format!("revision=2\nworkspaceWrap={bad}\n")).is_err(),
            "workspaceWrap={bad:?} must be rejected"
        );
    }
    let parsed = load("revision=2\nworkspaceWrap=false\n").expect("valid");
    assert!(
        parsed.unknown_keys.is_empty(),
        "must not fall into unknown_keys"
    );
    let stable = super::stable_setting("workspaceWrap").expect("typed workspace wrap row");
    assert_eq!(
        (stable.get)(&ProductSettings::default()),
        flamewm_api::settings::SettingValue::Boolean(true)
    );
}
