//! In-process benchmarks of XSETTINGS publication and blob encoding.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;

use crate::XSettingsValue;
use crate::blob::{PublishedSetting, PublishedState, encode_blob, next_publication};

#[test]
#[ignore = "benchmark"]
fn bench_xsettings_publish() {
    for scale in [40, 1000] {
        let desired: BTreeMap<String, XSettingsValue> = (0..scale)
            .map(|index| {
                (
                    format!("Net/Setting{index}"),
                    XSettingsValue::Text(format!("value-{index}")),
                )
            })
            .collect();
        let state = next_publication(&PublishedState::default(), &desired).expect("first");
        let mut changed = desired.clone();
        changed.insert("Net/Setting0".to_owned(), XSettingsValue::Integer(1));
        bench("xsettings_publish", "unchanged", scale, || {
            black_box(next_publication(&state, black_box(&desired)));
        });
        bench("xsettings_publish", "one_change_rebuild", scale, || {
            black_box(next_publication(&state, black_box(&changed)));
        });
        bench("xsettings_publish", "one_change_clone_patch", scale, || {
            let mut next = black_box(&state).clone();
            if let Some(setting) = next.settings.get_mut("Net/Setting0") {
                setting.value = XSettingsValue::Integer(1);
                setting.last_change_serial = next.serial + 1;
            }
            next.serial += 1;
            black_box(next);
        });
        bench("xsettings_publish", "encode_blob", scale, || {
            black_box(encode_blob(black_box(&state)).is_ok());
        });
    }
}

type Desired = BTreeMap<String, XSettingsValue>;
type Publish = fn(&PublishedState, &Desired) -> Option<PublishedState>;

fn unchanged(previous: &PublishedState, desired: &Desired) -> bool {
    desired.len() == previous.settings.len()
        && desired
            .iter()
            .all(|(k, v)| previous.settings.get(k).is_some_and(|s| &s.value == v))
}

fn setting(
    old: Option<&PublishedSetting>,
    value: &XSettingsValue,
    serial: u32,
) -> PublishedSetting {
    PublishedSetting {
        value: value.clone(),
        last_change_serial: match old {
            Some(old) if &old.value == value => old.last_change_serial,
            _ => serial,
        },
    }
}

fn publish_insert_loop(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    if unchanged(previous, desired) {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let mut settings = BTreeMap::new();
    for (name, value) in desired {
        let next = setting(previous.settings.get(name), value, serial);
        settings.insert(name.clone(), next);
    }
    Some(PublishedState { serial, settings })
}

/// Both maps iterate in key order, so one merge pass replaces the lookups.
fn publish_merge(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    if desired.len() == previous.settings.len()
        && desired
            .iter()
            .zip(&previous.settings)
            .all(|((k, v), (name, s))| k == name && v == &s.value)
    {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let mut old = previous.settings.iter().peekable();
    let settings = desired
        .iter()
        .map(|(name, value)| {
            while old.next_if(|(k, _)| *k < name).is_some() {}
            let found = old.next_if(|(k, _)| *k == name).map(|(_, s)| s);
            (name.clone(), setting(found, value, serial))
        })
        .collect();
    Some(PublishedState { serial, settings })
}

fn publish_hash_lookup(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    if unchanged(previous, desired) {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let old: HashMap<&str, &PublishedSetting> = previous
        .settings
        .iter()
        .map(|(k, s)| (k.as_str(), s))
        .collect();
    let settings = desired
        .iter()
        .map(|(name, value)| {
            let found = old.get(name.as_str()).copied();
            (name.clone(), setting(found, value, serial))
        })
        .collect();
    Some(PublishedState { serial, settings })
}

fn publish_clone_entry(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    if unchanged(previous, desired) {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let mut settings = previous.settings.clone();
    settings.retain(|name, _| desired.contains_key(name));
    for (name, value) in desired {
        match settings.get_mut(name) {
            Some(old) if &old.value == value => {}
            Some(old) => *old = setting(None, value, serial),
            None => {
                settings.insert(name.clone(), setting(None, value, serial));
            }
        }
    }
    Some(PublishedState { serial, settings })
}

fn publish_diff_patch(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    let changed: Vec<(&String, &XSettingsValue)> = desired
        .iter()
        .filter(|(k, v)| previous.settings.get(*k).is_none_or(|s| &s.value != *v))
        .collect();
    if changed.is_empty() && desired.len() == previous.settings.len() {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let mut next = previous.clone();
    next.serial = serial;
    next.settings.retain(|name, _| desired.contains_key(name));
    for (name, value) in changed {
        next.settings
            .insert(name.clone(), setting(None, value, serial));
    }
    Some(next)
}

fn publish_vec_collect(previous: &PublishedState, desired: &Desired) -> Option<PublishedState> {
    if unchanged(previous, desired) {
        return None;
    }
    let serial = previous.serial.wrapping_add(1);
    let mut entries = Vec::with_capacity(desired.len());
    for (name, value) in desired {
        entries.push((
            name.clone(),
            setting(previous.settings.get(name), value, serial),
        ));
    }
    Some(PublishedState {
        serial,
        settings: BTreeMap::from_iter(entries),
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_xsettings_publish_variants() {
    let variants: [(&str, Publish); 6] = [
        ("insert_loop", publish_insert_loop),
        ("sorted_merge", publish_merge),
        ("hash_lookup", publish_hash_lookup),
        ("clone_entry", publish_clone_entry),
        ("diff_patch", publish_diff_patch),
        ("vec_collect", publish_vec_collect),
    ];
    for scale in [40, 1000] {
        let desired: Desired = (0..scale)
            .map(|index| {
                (
                    format!("Net/Setting{index}"),
                    XSettingsValue::Text(format!("value-{index}")),
                )
            })
            .collect();
        let state = next_publication(&PublishedState::default(), &desired).expect("first");
        let mut changed = desired.clone();
        changed.insert("Net/Setting0".to_owned(), XSettingsValue::Integer(1));
        let expected = next_publication(&state, &changed);
        for (name, publish) in variants {
            assert_eq!(publish(&state, &changed), expected, "{name} {scale}");
            assert_eq!(publish(&state, &desired), None, "{name} {scale}");
            bench("xsettings_publish", name, scale, || {
                black_box(publish(&state, black_box(&changed)));
            });
        }
    }
}
