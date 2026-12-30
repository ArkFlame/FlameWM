//! In-process benchmarks of XSETTINGS publication and blob encoding.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::BTreeMap;
use std::hint::black_box;

use crate::XSettingsValue;
use crate::blob::{PublishedState, encode_blob, next_publication};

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
