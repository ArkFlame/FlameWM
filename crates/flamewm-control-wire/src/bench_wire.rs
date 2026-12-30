//! In-process benchmarks of control IPC decode and encode.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::hint::black_box;
use std::sync::Arc;

use flamewm_api::DesktopAppId;
use flamewm_api::applications::DesktopApplication;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_control_core::{IFACE_APPLICATIONS, IFACE_ROOT, IFACE_WORKSPACES};

use crate::encode::{application_wire_value, setting_wire_value, settings_dict_shared};
use crate::{WireCall, WireDict, WireValue, decode_call, settings_dict};

#[test]
#[ignore = "benchmark"]
fn bench_control_decode() {
    let ping = WireCall::new(IFACE_ROOT, "Ping", Vec::new());
    bench("control_decode", "ping", 0, || {
        black_box(decode_call(black_box(&ping)).is_ok());
    });
    let activate = WireCall::new(
        IFACE_WORKSPACES,
        "Activate",
        vec![WireValue::U32(1), WireValue::U64(2)],
    );
    bench("control_decode", "workspace_activate", 0, || {
        black_box(decode_call(black_box(&activate)).is_ok());
    });
    for scale in [1, 1000] {
        let uris: Vec<String> = (0..scale).map(|i| format!("file:///tmp/{i}")).collect();
        let launch = WireCall::new(
            IFACE_APPLICATIONS,
            "LaunchApplication",
            vec![
                WireValue::String("editor.desktop".to_owned()),
                WireValue::StringArray(Vec::new()),
                WireValue::StringArray(uris.clone()),
            ],
        );
        bench("control_decode_launch", "current", scale, || {
            black_box(decode_call(black_box(&launch)).is_ok());
        });
        bench("control_decode_launch", "array_copy_only", scale, || {
            black_box(black_box(&uris).to_vec());
        });
    }
}

fn application(index: usize) -> DesktopApplication {
    DesktopApplication {
        id: DesktopAppId::new(format!("org.bench.app{index}.desktop")),
        name: format!("Application {index}"),
        generic_name: "Editor".to_owned(),
        comment: "Edit documents and images".to_owned(),
        startup_wm_class: format!("App{index}"),
        argv: vec!["/usr/bin/app".to_owned(), "%U".to_owned()],
        keywords: vec!["text".to_owned(), "code".to_owned()],
        icon_name: format!("app{index}"),
        categories: vec!["Utility".to_owned()],
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_control_encode_applications() {
    for scale in [50, 1000] {
        let applications: Vec<_> = (0..scale).map(application).collect();
        let encoded: Arc<Vec<WireValue>> =
            Arc::new(applications.iter().map(application_wire_value).collect());
        bench("encode_applications", "current", scale, || {
            black_box(
                black_box(&applications)
                    .iter()
                    .map(application_wire_value)
                    .collect::<Vec<_>>(),
            );
        });
        bench("encode_applications", "cached_deep_clone", scale, || {
            black_box(black_box(encoded.as_ref()).clone());
        });
        bench("encode_applications", "cached_arc", scale, || {
            black_box(Arc::clone(black_box(&encoded)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_settings_dict() {
    for scale in [200, 2000] {
        let mut snapshot = SettingsSnapshot::new(1);
        for index in 0..scale {
            snapshot.values.insert(
                format!("section.setting{index}"),
                SettingValue::Text(format!("value {index}")),
            );
        }
        bench("settings_dict", "current_shared_hit", scale, || {
            black_box(settings_dict_shared(black_box(&snapshot)));
        });
        bench("settings_dict", "owned_copy", scale, || {
            black_box(settings_dict(black_box(&snapshot)));
        });
        bench("settings_dict", "uncached_build", scale, || {
            black_box(
                black_box(&snapshot)
                    .values
                    .iter()
                    .map(|(key, value)| (key.clone(), setting_wire_value(value)))
                    .collect::<WireDict>(),
            );
        });
        let cached = (snapshot.revision, settings_dict_shared(&snapshot));
        bench("settings_dict", "revision_key_only", scale, || {
            black_box((cached.0 == black_box(snapshot.revision)).then(|| Arc::clone(&cached.1)));
        });
    }
}
