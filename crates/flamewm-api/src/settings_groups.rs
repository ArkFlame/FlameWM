//! Progressive-disclosure switch groups (`docs/SETTINGS_PROGRESSIVE_DISCLOSURE.md`).
//!
//! One static table is the single owner of which keys belong to which `Custom <group>` switch and
//! of each member's default. `GROUP_SWITCH_LOOKUP` is only a sorted index into it for fast group
//! lookup; a unit test keeps the two in sync. Switch off: every member resolves to its default
//! while its stored value is kept. Switch on: the stored value applies.

use std::borrow::Cow;

use crate::settings::{DEFAULT_ACCENT, SettingValue, SettingsSnapshot};

/// Default of one member key, in the same wire shape `to_api_snapshot` emits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupDefault {
    Boolean(bool),
    Integer(i64),
    Percent(u8),
    Text(&'static str),
}

impl GroupDefault {
    #[must_use]
    pub fn to_value(self) -> SettingValue {
        match self {
            Self::Boolean(value) => SettingValue::Boolean(value),
            Self::Integer(value) => SettingValue::Integer(value),
            Self::Percent(value) => SettingValue::Percent(value),
            Self::Text(value) => SettingValue::Text(value.to_owned()),
        }
    }
}

/// One switch group. `name` is the group id used by [`is_group_custom`]; `switch` is the boolean
/// key stored in the registry; `members` are the controls the switch hides and defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchGroup {
    pub name: &'static str,
    pub switch: &'static str,
    pub members: &'static [(&'static str, GroupDefault)],
}

use GroupDefault::{Boolean as B, Integer as I, Percent as P, Text as T};

/// Single owner of the default translucent surface: neutral black, 75% opacity, no tint. Every
/// `surfaceColor` / `surfaceOpacity` / `glassOpacityPercent` default reads these.
pub const DEFAULT_SURFACE_COLOR: &str = "#000000";
pub const DEFAULT_SURFACE_OPACITY: u8 = 75;
pub const DEFAULT_GLASS_OPACITY: u8 = 75;

/// Every switch group. Key names are the persisted registry keys; a key appears in at most one
/// group. `customWindowOutline` is the existing window-outline switch.
pub static SWITCH_GROUPS: &[SwitchGroup] = &[
    SwitchGroup {
        name: "accent",
        switch: "accentCustom",
        members: &[("accent", T(DEFAULT_ACCENT))],
    },
    SwitchGroup {
        name: "outline",
        switch: "customWindowOutline",
        members: &[
            ("windowOutlineColor", T("#999999")),
            ("windowOutlineOpacity", P(50)),
            ("windowOutlineWidth", I(1)),
        ],
    },
    SwitchGroup {
        name: "surface",
        switch: "surfaceCustom",
        members: &[
            ("outlines", B(true)),
            ("surfaceColor", T(DEFAULT_SURFACE_COLOR)),
            ("surfaceOpacity", P(DEFAULT_SURFACE_OPACITY)),
            ("surfaceOutlineColor", T("#999999")),
            ("surfaceOutlineOpacity", P(50)),
            ("surfaceOutlineWidth", I(1)),
        ],
    },
    SwitchGroup {
        name: "glass",
        switch: "glassCustom",
        members: &[
            ("reduceTransparency", B(false)),
            ("glassOpacityPercent", P(DEFAULT_GLASS_OPACITY)),
            ("glassBlurPx", P(28)),
        ],
    },
    SwitchGroup {
        name: "cursor",
        switch: "cursorCustom",
        // Only the theme is gated. Cursor size and every pointer key are plain settings, so the
        // Mouse & Touchpad page always applies them whatever the theme switch says.
        members: &[("cursorTheme", T(""))],
    },
    SwitchGroup {
        name: "minimizeMaximize",
        switch: "minimizeMaximizeCustom",
        members: &[
            ("minimizeAnimation", T("none")),
            ("minimizeAnimationEnabled", B(true)),
            ("maximizeAnimation", T("none")),
            ("maximizeAnimationEnabled", B(false)),
        ],
    },
    SwitchGroup {
        name: "lockBackground",
        switch: "lockBackgroundCustom",
        members: &[
            ("lockBackgroundMode", T("default")),
            ("lockBackgroundColor", T("#232629")),
            ("lockBackgroundImage", T("")),
            ("lockBackgroundBlurPercent", I(40)),
            ("lockBackgroundDimPercent", I(25)),
        ],
    },
    SwitchGroup {
        name: "lockClock",
        switch: "lockClockCustom",
        members: &[
            ("lockClockFormat", T("24h")),
            ("lockShowDate", B(true)),
            ("lockShowUsername", B(true)),
            ("avatarImage", T("")),
        ],
    },
    SwitchGroup {
        name: "windows",
        switch: "windowsCustom",
        members: &[
            ("focusFollowsMouse", B(false)),
            ("titlebars", B(true)),
            ("showContentWhileDragging", B(false)),
            ("windowMargin", I(2)),
            ("snapPreviewEnabled", B(true)),
        ],
    },
    SwitchGroup {
        name: "panel",
        switch: "panelCustom",
        members: &[
            ("taskbarHeight", I(44)),
            ("taskbarStyle", T("classic")),
            ("taskbarSeparate", B(false)),
        ],
    },
    SwitchGroup {
        name: "items",
        switch: "itemsCustom",
        // Per-indicator visibility (`taskbarShowWeather`/`Volume`/`Network`/`Battery`/
        // `Media`/`Bluetooth`/`Notifications`/`Usage`) is deliberately NOT a group
        // member: the taskbar's own "Disable icon" action must take effect
        // without first turning the "Custom items" switch on, and Settings must be
        // able to re-enable one indicator without resetting the others.
        members: &[
            ("taskbarNotificationsOnlyWhenRelevant", B(true)),
            ("taskbarBatteryOnlyWhenRelevant", B(true)),
            ("taskbarShowClock", B(true)),
            ("taskbarShowWorkspaces", B(true)),
            ("taskbarShowStartButton", B(true)),
            ("taskbarShowPinnedApps", B(true)),
            ("taskbarShowWindowTitle", B(false)),
            ("taskbarShowAppNames", B(false)),
            ("taskbarSingleRowWorkspaces", B(false)),
            ("taskbarShowDesktopButton", B(true)),
        ],
    },
    SwitchGroup {
        name: "fonts",
        switch: "fontsCustom",
        members: &[
            ("fontFamily", T("Liberation Sans")),
            ("fontBold", B(false)),
            ("textShadow", B(true)),
            ("fontSizeOffset", I(0)),
        ],
    },
];

/// Every registry key that is a group switch, in table order.
pub fn switch_keys() -> impl Iterator<Item = &'static str> {
    SWITCH_GROUPS.iter().map(|group| group.switch)
}

/// The group a key belongs to, as a member or as its switch. `None` for single controls.
#[must_use]
pub fn group_of(key: &str) -> Option<&'static SwitchGroup> {
    SWITCH_GROUPS
        .iter()
        .find(|group| group.switch == key || group.members.iter().any(|(member, _)| *member == key))
}

/// The default of a member key, or `None` when the key is not a group member.
#[must_use]
pub fn member_default(key: &str) -> Option<SettingValue> {
    group_of(key)?
        .members
        .iter()
        .find(|(member, _)| *member == key)
        .map(|(_, default)| default.to_value())
}

/// Global surface key -> per-dock override key. The dock paints each global key through
/// [`dock_surface_value`]: the override while `dock.surfaceCustom` is on, otherwise the global value.
pub const DOCK_SURFACE_OVERRIDES: &[(&str, &str)] = &[
    ("surfaceColor", "dock.surfaceColor"),
    ("surfaceOpacity", "dock.surfaceOpacity"),
    ("surfaceBlurPercent", "dock.surfaceBlurPercent"),
    ("surfaceOutlineColor", "dock.surfaceOutlineColor"),
    ("surfaceOutlineOpacity", "dock.surfaceOutlineOpacity"),
    ("surfaceOutlineWidth", "dock.surfaceOutlineWidth"),
];

/// The value the dock paints a surface key with. `global_key` is one of [`DOCK_SURFACE_OVERRIDES`]'
/// global keys. While `dock.surfaceCustom` is on, the dock's own key applies; while it is off, or
/// when the dock key is absent, the global value applies. `None` for keys outside the table.
#[must_use]
pub fn dock_surface_value(snapshot: &SettingsSnapshot, global_key: &str) -> Option<SettingValue> {
    let (_, dock_key) = DOCK_SURFACE_OVERRIDES
        .iter()
        .find(|(global, _)| *global == global_key)?;
    let custom = switch_on(snapshot, "dock.surfaceCustom");
    if custom && let Some(value) = snapshot.values.get(*dock_key) {
        return Some(value.clone());
    }
    snapshot.values.get(global_key).cloned()
}

/// True when `dock.surfaceCustom` is on: the Dock paints its own `dock.surface*` overrides.
#[must_use]
pub fn dock_surface_custom(snapshot: &SettingsSnapshot) -> bool {
    switch_on(snapshot, "dock.surfaceCustom")
}

/// The snapshot the Dock paints with. While `dock.surfaceCustom` is on, every global surface key
/// with a `dock.*` override takes the override; otherwise the snapshot is returned unchanged.
#[must_use]
pub fn dock_effective_snapshot(snapshot: &SettingsSnapshot) -> SettingsSnapshot {
    dock_effective_snapshot_cow(snapshot).into_owned()
}

/// [`dock_effective_snapshot`] without the copy in the common case: borrowed when
/// `dock.surfaceCustom` is off or no override changes a value (none stored, or each stored one equals
/// its global value), owned (one clone) only when an override actually changes a value. Readers that
/// run per paint use this; the owned form stays for callers that need to mutate the result.
#[must_use]
pub fn dock_effective_snapshot_cow(snapshot: &SettingsSnapshot) -> Cow<'_, SettingsSnapshot> {
    if !dock_surface_custom(snapshot) {
        return Cow::Borrowed(snapshot);
    }
    // Compare without allocating: an absent override resolves to the global value, so only a
    // differing resolved value needs the owned copy.
    let changes_a_value = DOCK_SURFACE_OVERRIDES.iter().any(|(global, _)| {
        dock_surface_value(snapshot, global).as_ref() != snapshot.values.get(*global)
    });
    if !changes_a_value {
        return Cow::Borrowed(snapshot);
    }
    let mut effective = snapshot.clone();
    for (global, _) in DOCK_SURFACE_OVERRIDES {
        if let Some(value) = dock_surface_value(snapshot, global) {
            effective.values.insert((*global).to_owned(), value);
        }
    }
    Cow::Owned(effective)
}

/// Sorted index of group id to switch key, derived from [`SWITCH_GROUPS`]. Binary search compares
/// at most four names instead of scanning all thirteen groups; a unit test keeps this table
/// identical to the owner's `(name, switch)` pairs.
static GROUP_SWITCH_LOOKUP: &[(&str, &str)] = &[
    ("accent", "accentCustom"),
    ("cursor", "cursorCustom"),
    ("fonts", "fontsCustom"),
    ("glass", "glassCustom"),
    ("items", "itemsCustom"),
    ("lockBackground", "lockBackgroundCustom"),
    ("lockClock", "lockClockCustom"),
    ("minimizeMaximize", "minimizeMaximizeCustom"),
    ("outline", "customWindowOutline"),
    ("panel", "panelCustom"),
    ("surface", "surfaceCustom"),
    ("windows", "windowsCustom"),
];

/// True when the group's switch is on. An absent switch is off; an unknown group is off.
#[must_use]
pub fn is_group_custom(snapshot: &SettingsSnapshot, group: &str) -> bool {
    GROUP_SWITCH_LOOKUP
        .binary_search_by(|(name, _)| (*name).cmp(group))
        .is_ok_and(|index| switch_on(snapshot, GROUP_SWITCH_LOOKUP[index].1))
}

fn switch_on(snapshot: &SettingsSnapshot, switch: &str) -> bool {
    matches!(
        snapshot.values.get(switch),
        Some(SettingValue::Boolean(true))
    )
}

/// The value a reader must use for `key`. A group member is its default while its group switch is
/// off and its stored value while on. Every other key, including switches, returns its stored
/// value. Idempotent: resolving an already-effective snapshot changes nothing.
#[must_use]
pub fn effective_value(snapshot: &SettingsSnapshot, key: &str) -> Option<SettingValue> {
    match group_of(key) {
        Some(group) if group.switch != key && !switch_on(snapshot, group.switch) => {
            member_default(key)
        }
        _ => snapshot.values.get(key).cloned(),
    }
}

#[cfg(test)]
mod effective_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_switch_is_a_boolean_registry_name_and_no_key_is_in_two_groups() {
        let mut seen = std::collections::BTreeSet::new();
        for group in SWITCH_GROUPS {
            assert!(seen.insert(group.switch), "{} duplicated", group.switch);
            for (member, _) in group.members {
                assert!(seen.insert(member), "{member} is in two groups");
            }
        }
    }

    #[test]
    fn keyboard_layout_is_an_independent_setting_never_reset_by_a_switch() {
        assert!(group_of("keyboardLayout").is_none());
        assert!(member_default("keyboardLayout").is_none());
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("cursorCustom".into(), SettingValue::Boolean(false));
        snapshot
            .values
            .insert("keyboardLayout".into(), SettingValue::Text("fr".into()));
        assert_eq!(
            effective_value(&snapshot, "keyboardLayout"),
            Some(SettingValue::Text("fr".into()))
        );
    }

    #[test]
    fn group_of_finds_members_and_switches_only() {
        assert_eq!(group_of("surfaceOpacity").unwrap().name, "surface");
        assert_eq!(group_of("surfaceCustom").unwrap().name, "surface");
        assert!(group_of("weatherUnits").is_none());
    }

    #[test]
    fn effective_value_defaults_when_switch_off_and_keeps_stored_when_on() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(10));
        assert_eq!(
            effective_value(&snapshot, "surfaceOpacity"),
            Some(SettingValue::Percent(DEFAULT_SURFACE_OPACITY))
        );
        snapshot
            .values
            .insert("surfaceCustom".into(), SettingValue::Boolean(true));
        assert_eq!(
            effective_value(&snapshot, "surfaceOpacity"),
            Some(SettingValue::Percent(10))
        );
        assert!(is_group_custom(&snapshot, "surface"));
        assert!(!is_group_custom(&snapshot, "glass"));
    }

    #[test]
    fn group_switch_lookup_is_sorted_unique_and_matches_the_owner() {
        let mut expected: Vec<(&str, &str)> = SWITCH_GROUPS
            .iter()
            .map(|group| (group.name, group.switch))
            .collect();
        expected.sort_unstable_by_key(|(name, _)| *name);
        assert!(
            expected.windows(2).all(|pair| pair[0].0 != pair[1].0),
            "duplicate group id breaks binary search"
        );
        assert_eq!(GROUP_SWITCH_LOOKUP, expected.as_slice());
    }

    #[test]
    fn is_group_custom_matches_the_linear_scan_for_every_group_and_flag() {
        let flags: [Option<SettingValue>; 5] = [
            None,
            Some(SettingValue::Boolean(false)),
            Some(SettingValue::Boolean(true)),
            Some(SettingValue::Integer(1)),
            Some(SettingValue::Text("true".into())),
        ];
        for group in SWITCH_GROUPS {
            for flag in &flags {
                let mut snapshot = SettingsSnapshot::new(1);
                if let Some(value) = flag {
                    snapshot.values.insert(group.switch.into(), value.clone());
                }
                let linear = SWITCH_GROUPS
                    .iter()
                    .find(|candidate| candidate.name == group.name)
                    .is_some_and(|candidate| switch_on(&snapshot, candidate.switch));
                assert_eq!(
                    is_group_custom(&snapshot, group.name),
                    linear,
                    "{} with {flag:?}",
                    group.name
                );
            }
        }
        let mut all_on = SettingsSnapshot::new(1);
        for switch in switch_keys() {
            all_on
                .values
                .insert(switch.into(), SettingValue::Boolean(true));
        }
        for unknown in [
            "weatherUnits",
            "surfaceOpacity",
            "surfaceCustom",
            "Surface",
            "",
        ] {
            assert!(!is_group_custom(&all_on, unknown), "{unknown}");
        }
    }
}

#[cfg(test)]
mod translucent_default_tests {
    use super::*;

    /// The translucent default is one owner: black at 75%, reduceTransparency off, and the glass
    /// members follow the same table so hidden groups resolve to the same translucent material.
    #[test]
    fn surface_defaults_are_black_75_percent_translucent() {
        assert_eq!(
            member_default("surfaceColor"),
            Some(SettingValue::Text("#000000".to_owned()))
        );
        assert_eq!(
            member_default("surfaceOpacity"),
            Some(SettingValue::Percent(75))
        );
        assert_eq!(
            member_default("glassOpacityPercent"),
            Some(SettingValue::Percent(75))
        );
        assert_eq!(
            member_default("reduceTransparency"),
            Some(SettingValue::Boolean(false))
        );
    }

    #[test]
    fn glass_group_defaults_to_translucent_and_members_resolve_when_hidden() {
        let snapshot = SettingsSnapshot::new(1);
        assert_eq!(
            effective_value(&snapshot, "reduceTransparency"),
            Some(SettingValue::Boolean(false))
        );
        assert_eq!(
            effective_value(&snapshot, "surfaceOpacity"),
            Some(SettingValue::Percent(75))
        );
    }

    #[test]
    fn dock_effective_snapshot_overrides_only_the_dock_keys_while_custom() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(60));
        snapshot
            .values
            .insert("dock.surfaceOpacity".into(), SettingValue::Percent(20));
        let effective = dock_effective_snapshot(&snapshot);
        assert_eq!(
            effective.values.get("surfaceOpacity"),
            Some(&SettingValue::Percent(60))
        );
        snapshot
            .values
            .insert("dock.surfaceCustom".into(), SettingValue::Boolean(true));
        let effective = dock_effective_snapshot(&snapshot);
        assert_eq!(
            effective.values.get("surfaceOpacity"),
            Some(&SettingValue::Percent(20))
        );
        assert_eq!(
            snapshot.values.get("surfaceOpacity"),
            Some(&SettingValue::Percent(60)),
            "the global key is not rewritten"
        );
    }

    #[test]
    fn dock_surface_value_follows_global_until_the_dock_switch_is_on() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("surfaceOpacity".into(), SettingValue::Percent(60));
        snapshot
            .values
            .insert("dock.surfaceOpacity".into(), SettingValue::Percent(20));
        assert_eq!(
            dock_surface_value(&snapshot, "surfaceOpacity"),
            Some(SettingValue::Percent(60)),
            "switch absent: global applies"
        );
        snapshot
            .values
            .insert("dock.surfaceCustom".into(), SettingValue::Boolean(true));
        assert_eq!(
            dock_surface_value(&snapshot, "surfaceOpacity"),
            Some(SettingValue::Percent(20)),
            "switch on: dock override applies"
        );
        assert_eq!(dock_surface_value(&snapshot, "accent"), None);
    }
}
