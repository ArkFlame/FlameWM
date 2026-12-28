use super::*;

fn load(text: &str) -> FlameResult<ProductSettings> {
    ConfigStore::default().parse_snapshot(text)
}

// OBSERVABLE: the Alt+Tab all-workspaces list is off by default and the default is not written.
// MUTATION: a default of true, or serializing the default, fails here.
#[test]
fn switcher_all_workspaces_defaults_off_and_is_not_written_at_default() {
    let defaults = ProductSettings::default();
    assert!(!defaults.switcher_all_workspaces);
    let text = ConfigStore::serialize(&defaults);
    assert!(
        !text.contains("switcherAllWorkspaces"),
        "default must not be written"
    );
}

// OBSERVABLE: an explicit on survives a round trip; an explicit off is accepted and dropped.
#[test]
fn switcher_all_workspaces_round_trips_on_and_drops_explicit_off() {
    let on = load("revision=2\nswitcherAllWorkspaces=true\n").expect("explicit on");
    assert!(on.switcher_all_workspaces);
    let text = ConfigStore::serialize(&on);
    assert!(text.contains("switcherAllWorkspaces=true\n"));
    assert_eq!(load(&text).expect("round trip"), on);

    let off = load("revision=2\nswitcherAllWorkspaces=false\n").expect("explicit off");
    assert!(!off.switcher_all_workspaces);
    assert!(!ConfigStore::serialize(&off).contains("switcherAllWorkspaces"));
}

// OBSERVABLE: values follow the shared bool convention; anything else is rejected, not coerced,
// and the key is a typed row rather than an unknown key.
#[test]
fn switcher_all_workspaces_rejects_invalid_values_and_is_a_typed_row() {
    for bad in ["maybe", "on", ""] {
        assert!(
            load(&format!("revision=2\nswitcherAllWorkspaces={bad}\n")).is_err(),
            "switcherAllWorkspaces={bad:?} must be rejected"
        );
    }
    let parsed = load("revision=2\nswitcherAllWorkspaces=true\n").expect("valid");
    assert!(
        parsed.unknown_keys.is_empty(),
        "must not fall into unknown_keys"
    );
    let stable = super::stable_setting("switcherAllWorkspaces").expect("typed switcher row");
    assert_eq!(
        (stable.get)(&ProductSettings::default()),
        flamewm_api::settings::SettingValue::Boolean(false)
    );
}

// OBSERVABLE: the key is in no progressive-disclosure group, so `windowsCustom` off does not
// silently reset it to default: the setting applies whenever it is set.
#[test]
fn switcher_all_workspaces_is_not_gated_by_a_custom_group() {
    assert!(
        flamewm_api::settings_groups::SWITCH_GROUPS
            .iter()
            .all(|group| group
                .members
                .iter()
                .all(|(member, _)| *member != "switcherAllWorkspaces")),
        "switcherAllWorkspaces must stay outside every switch group"
    );
}
