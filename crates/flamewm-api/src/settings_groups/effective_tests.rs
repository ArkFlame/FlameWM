use std::borrow::Cow;

use super::{
    dock_effective_snapshot, dock_effective_snapshot_cow, effective_value, is_group_custom,
    member_default, SWITCH_GROUPS,
};
use crate::settings::{SettingValue, SettingsSnapshot};

#[test]
fn dock_effective_snapshot_borrows_unless_an_override_is_stored_while_custom() {
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot
        .values
        .insert("surfaceColor".into(), SettingValue::Text("#112233".into()));
    // Switch off, no override: borrowed.
    assert!(matches!(
        dock_effective_snapshot_cow(&snapshot),
        Cow::Borrowed(_)
    ));
    // Switch on but no dock.* key stored: the global values already are the effective ones.
    snapshot
        .values
        .insert("dock.surfaceCustom".into(), SettingValue::Boolean(true));
    assert!(matches!(
        dock_effective_snapshot_cow(&snapshot),
        Cow::Borrowed(_)
    ));
}

#[test]
fn dock_effective_snapshot_applies_overrides_only_while_custom() {
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot
        .values
        .insert("surfaceOpacity".into(), SettingValue::Percent(40));
    snapshot
        .values
        .insert("dock.surfaceOpacity".into(), SettingValue::Percent(90));
    let off = dock_effective_snapshot_cow(&snapshot);
    assert!(matches!(off, Cow::Borrowed(_)));
    assert_eq!(
        off.values.get("surfaceOpacity"),
        Some(&SettingValue::Percent(40))
    );
    snapshot
        .values
        .insert("dock.surfaceCustom".into(), SettingValue::Boolean(true));
    let on = dock_effective_snapshot_cow(&snapshot);
    assert!(matches!(on, Cow::Owned(_)));
    assert_eq!(
        on.values.get("surfaceOpacity"),
        Some(&SettingValue::Percent(90))
    );
    assert_eq!(dock_effective_snapshot(&snapshot), on.into_owned());
    // The source snapshot is never mutated.
    assert_eq!(
        snapshot.values.get("surfaceOpacity"),
        Some(&SettingValue::Percent(40))
    );
}

/// A value of the same wire shape as `default` that differs from it.
fn stored_value(default: &SettingValue) -> SettingValue {
    match default {
        SettingValue::Boolean(value) => SettingValue::Boolean(!value),
        SettingValue::Integer(value) => SettingValue::Integer(value + 1),
        SettingValue::Percent(value) => SettingValue::Percent(value.wrapping_add(1)),
        SettingValue::Text(value) => SettingValue::Text(format!("{value}-stored")),
        other @ SettingValue::Rgb(_) => other.clone(),
    }
}

#[test]
fn every_group_resolves_members_to_default_off_and_stored_on() {
    for group in SWITCH_GROUPS {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert(group.switch.into(), SettingValue::Boolean(false));
        for (member, _) in group.members {
            let default = member_default(member).expect("member has a default");
            snapshot
                .values
                .insert((*member).into(), stored_value(&default));
        }
        assert!(!is_group_custom(&snapshot, group.name), "{}", group.name);
        for (member, _) in group.members {
            assert_eq!(
                effective_value(&snapshot, member),
                member_default(member),
                "{member} off"
            );
        }

        snapshot
            .values
            .insert(group.switch.into(), SettingValue::Boolean(true));
        assert!(is_group_custom(&snapshot, group.name), "{}", group.name);
        for (member, _) in group.members {
            let stored = snapshot.values.get(*member).cloned();
            assert_eq!(effective_value(&snapshot, member), stored, "{member} on");
        }
    }
}

#[test]
fn effective_value_is_idempotent_on_an_effective_snapshot() {
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot
        .values
        .insert("fontsCustom".into(), SettingValue::Boolean(false));
    snapshot
        .values
        .insert("fontBold".into(), SettingValue::Boolean(true));
    let once = effective_value(&snapshot, "fontBold");
    let mut resolved = snapshot.clone();
    resolved
        .values
        .insert("fontBold".into(), once.clone().expect("resolved"));
    assert_eq!(effective_value(&resolved, "fontBold"), once);
}

#[test]
fn dock_effective_snapshot_borrows_while_stored_overrides_equal_the_globals() {
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot
        .values
        .insert("surfaceOpacity".into(), SettingValue::Percent(40));
    snapshot
        .values
        .insert("dock.surfaceOpacity".into(), SettingValue::Percent(40));
    snapshot
        .values
        .insert("dock.surfaceCustom".into(), SettingValue::Boolean(true));
    assert!(matches!(
        dock_effective_snapshot_cow(&snapshot),
        Cow::Borrowed(_)
    ));
    snapshot
        .values
        .insert("dock.surfaceOpacity".into(), SettingValue::Percent(90));
    assert!(matches!(
        dock_effective_snapshot_cow(&snapshot),
        Cow::Owned(_)
    ));
}
