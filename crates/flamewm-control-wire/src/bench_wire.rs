//! In-process benchmarks of control IPC decode and encode.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::fmt::Debug;
use std::hint::black_box;
use std::sync::Arc;

use flamewm_api::DesktopAppId;
use flamewm_api::applications::{ApplicationLaunchOptions, DesktopApplication};
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_control_core::{ControlRequest, IFACE_APPLICATIONS, IFACE_ROOT, IFACE_WORKSPACES};

use crate::encode::{application_wire_value, setting_wire_value, settings_dict_shared};
use crate::{WireCall, WireDict, WireValue, decode_call, settings_dict};

type Variants<'a, R> = Vec<(&'a str, Box<dyn FnMut() -> R + 'a>)>;

/// Asserts that every variant answers like the first one, then times each.
fn race<R: PartialEq + Debug>(area: &str, scale: usize, mut variants: Variants<'_, R>) {
    let want = (variants[0].1)();
    for (name, run) in &mut variants {
        assert_eq!(run(), want, "{area}/{name}");
        bench(area, name, scale, || {
            black_box(run());
        });
    }
}

fn is_ping(call: &WireCall) -> bool {
    call.interface == IFACE_ROOT && call.member == "Ping" && call.args.is_empty()
}

fn ping_variants(ping: &WireCall) -> Variants<'_, Option<ControlRequest>> {
    vec![
        ("ping", Box::new(move || decode_call(black_box(ping)).ok())),
        (
            "ping_if_chain",
            Box::new(move || is_ping(black_box(ping)).then_some(ControlRequest::Ping)),
        ),
        (
            "ping_member_first",
            Box::new(move || {
                let call = black_box(ping);
                match (call.member.as_str(), call.interface.as_str()) {
                    ("Ping", IFACE_ROOT) if call.args.is_empty() => Some(ControlRequest::Ping),
                    _ => None,
                }
            }),
        ),
        (
            "ping_bytes",
            Box::new(move || {
                let call = black_box(ping);
                (call.interface.as_bytes() == IFACE_ROOT.as_bytes()
                    && call.member.as_bytes() == b"Ping"
                    && call.args.is_empty())
                .then_some(ControlRequest::Ping)
            }),
        ),
        (
            "ping_slice_pattern",
            Box::new(move || {
                let call = black_box(ping);
                match (
                    call.interface.as_str(),
                    call.member.as_str(),
                    &call.args[..],
                ) {
                    (IFACE_ROOT, "Ping", []) => Some(ControlRequest::Ping),
                    _ => None,
                }
            }),
        ),
        (
            "ping_static_table",
            Box::new(move || {
                let call = black_box(ping);
                [(IFACE_ROOT, "Ping", 0, ControlRequest::Ping)]
                    .into_iter()
                    .find(|row| {
                        row.0 == call.interface && row.1 == call.member && row.2 == call.args.len()
                    })
                    .map(|row| row.3)
            }),
        ),
        (
            "ping_length_prefilter",
            Box::new(move || {
                let call = black_box(ping);
                (call.args.is_empty()
                    && call.member.len() == 4
                    && call.interface.len() == IFACE_ROOT.len()
                    && is_ping(call))
                .then_some(ControlRequest::Ping)
            }),
        ),
        (
            "ping_nested_match",
            Box::new(move || {
                let call = black_box(ping);
                match call.interface.as_str() {
                    IFACE_ROOT => match call.member.as_str() {
                        "Ping" => call.args.is_empty().then_some(ControlRequest::Ping),
                        _ => None,
                    },
                    _ => None,
                }
            }),
        ),
        (
            "ping_strip_prefix",
            Box::new(move || {
                let call = black_box(ping);
                (call.interface.strip_prefix(IFACE_ROOT) == Some("")
                    && call.member.strip_prefix("Ping") == Some("")
                    && call.args.is_empty())
                .then_some(ControlRequest::Ping)
            }),
        ),
    ]
}

fn launch_request(extra_args: Vec<String>, uris: Vec<String>) -> Option<ControlRequest> {
    Some(ControlRequest::LaunchApplication {
        app: DesktopAppId::new("editor.desktop".to_owned()),
        options: ApplicationLaunchOptions { extra_args, uris },
    })
}

/// Decodes the launch call, copying both string arrays with `copy`.
fn launch_with<'a>(
    launch: &'a WireCall,
    mut copy: impl FnMut(&[String]) -> Vec<String> + 'a,
) -> Box<dyn FnMut() -> Option<ControlRequest> + 'a> {
    Box::new(move || {
        let call = black_box(launch);
        match &call.args[..] {
            [
                WireValue::String(app),
                WireValue::StringArray(extra),
                WireValue::StringArray(uris),
            ] => Some(ControlRequest::LaunchApplication {
                app: DesktopAppId::new(app.clone()),
                options: ApplicationLaunchOptions {
                    extra_args: copy(extra),
                    uris: copy(uris),
                },
            }),
            _ => None,
        }
    })
}

fn launch_variants<'a>(
    launch: &'a WireCall,
    uris: &'a [String],
) -> Variants<'a, Option<ControlRequest>> {
    vec![
        (
            "current",
            Box::new(move || decode_call(black_box(launch)).ok()),
        ),
        (
            "slice_to_vec",
            launch_with(launch, <[std::string::String]>::to_vec),
        ),
        (
            "iter_cloned",
            launch_with(launch, <[std::string::String]>::to_vec),
        ),
        (
            "push_loop",
            launch_with(launch, |s| {
                let mut out = Vec::with_capacity(s.len());
                for item in s {
                    out.push(item.clone());
                }
                out
            }),
        ),
        (
            "extend_from_slice",
            launch_with(launch, |s| {
                let mut out = Vec::new();
                out.extend_from_slice(s);
                out
            }),
        ),
        (
            "map_to_owned",
            launch_with(launch, |s| {
                s.iter().map(|v| v.as_str().to_owned()).collect()
            }),
        ),
        (
            "boxed_slice",
            launch_with(launch, |s| Box::<[String]>::from(s).into_vec()),
        ),
        (
            "reverse_twice",
            launch_with(launch, |s| {
                let mut out: Vec<String> = s.iter().rev().cloned().collect();
                out.reverse();
                out
            }),
        ),
        (
            "concat_chunks",
            launch_with(launch, |s| s.chunks(32).collect::<Vec<_>>().concat()),
        ),
        (
            "prebuilt_extra",
            Box::new(move || launch_request(Vec::new(), black_box(uris).to_vec())),
        ),
    ]
}

#[test]
#[ignore = "benchmark"]
fn bench_control_decode() {
    let ping = WireCall::new(IFACE_ROOT, "Ping", Vec::new());
    race("control_decode", 0, ping_variants(&ping));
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
        race(
            "control_decode_launch",
            scale,
            launch_variants(&launch, &uris),
        );
        bench("control_decode_launch", "array_copy_only", scale, || {
            black_box(black_box(&uris).clone());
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

fn app_entries(a: &DesktopApplication) -> [(&'static str, WireValue); 9] {
    [
        ("id", WireValue::String(a.id.as_str().to_owned())),
        ("name", WireValue::String(a.name.clone())),
        ("genericName", WireValue::String(a.generic_name.clone())),
        ("comment", WireValue::String(a.comment.clone())),
        (
            "startupWmClass",
            WireValue::String(a.startup_wm_class.clone()),
        ),
        ("argv", WireValue::StringArray(a.argv.clone())),
        ("keywords", WireValue::StringArray(a.keywords.clone())),
        ("iconName", WireValue::String(a.icon_name.clone())),
        ("categories", WireValue::StringArray(a.categories.clone())),
    ]
}

fn owned((key, value): (&str, WireValue)) -> (String, WireValue) {
    (key.to_owned(), value)
}

fn each_app<'a>(
    apps: &'a [DesktopApplication],
    mut one: impl FnMut(&DesktopApplication) -> WireValue + 'a,
) -> Box<dyn FnMut() -> Vec<WireValue> + 'a> {
    Box::new(move || black_box(apps).iter().map(&mut one).collect())
}

#[test]
#[ignore = "benchmark"]
fn bench_control_encode_applications() {
    for scale in [50, 1000] {
        let applications: Vec<_> = (0..scale).map(application).collect();
        let apps = &applications[..];
        let encoded: Arc<Vec<WireValue>> =
            Arc::new(applications.iter().map(application_wire_value).collect());
        let cached = &encoded;
        let variants: Variants<'_, Vec<WireValue>> = vec![
            ("current", each_app(apps, application_wire_value)),
            (
                "cached_deep_clone",
                Box::new(move || black_box(cached.as_ref()).clone()),
            ),
            (
                "btree_insert",
                each_app(apps, |a| {
                    let mut dict = WireDict::new();
                    for (key, value) in app_entries(a) {
                        dict.insert(key.to_owned(), value);
                    }
                    WireValue::Dict(dict)
                }),
            ),
            (
                "map_collect",
                each_app(apps, |a| {
                    WireValue::Dict(app_entries(a).into_iter().map(owned).collect())
                }),
            ),
            (
                "btree_from_array",
                each_app(apps, |a| {
                    WireValue::Dict(WireDict::from(app_entries(a).map(owned)))
                }),
            ),
            (
                "btree_extend",
                each_app(apps, |a| {
                    let mut dict = WireDict::new();
                    dict.extend(app_entries(a).map(owned));
                    WireValue::Dict(dict)
                }),
            ),
            (
                "sorted_vec_collect",
                each_app(apps, |a| {
                    let mut rows: Vec<(String, WireValue)> =
                        app_entries(a).into_iter().map(owned).collect();
                    rows.sort_unstable_by(|x, y| x.0.cmp(&y.0));
                    WireValue::Dict(rows.into_iter().collect())
                }),
            ),
            (
                "for_loop_outer",
                Box::new(move || {
                    let apps = black_box(apps);
                    let mut out = Vec::with_capacity(apps.len());
                    for a in apps {
                        out.push(application_wire_value(a));
                    }
                    out
                }),
            ),
            (
                "fold_outer",
                Box::new(move || {
                    black_box(apps).iter().fold(Vec::new(), |mut out, a| {
                        out.push(application_wire_value(a));
                        out
                    })
                }),
            ),
        ];
        race("encode_applications", scale, variants);
        bench("encode_applications", "cached_arc", scale, || {
            black_box(Arc::clone(black_box(&encoded)));
        });
    }
}

fn setting_row((key, value): (&String, &SettingValue)) -> (String, WireValue) {
    (key.clone(), setting_wire_value(value))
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
        let s = &snapshot;
        let variants: Variants<'_, WireDict> = vec![
            (
                "owned_copy",
                Box::new(move || {
                    let mut out = settings_dict(black_box(s));
                    out.remove("revision");
                    out
                }),
            ),
            (
                "insert_loop",
                Box::new(move || {
                    let mut out = WireDict::new();
                    for (key, value) in &black_box(s).values {
                        out.insert(key.clone(), setting_wire_value(value));
                    }
                    out
                }),
            ),
            (
                "fold_insert",
                Box::new(move || {
                    black_box(s)
                        .values
                        .iter()
                        .fold(WireDict::new(), |mut out, (key, value)| {
                            out.insert(key.clone(), setting_wire_value(value));
                            out
                        })
                }),
            ),
            (
                "extend",
                Box::new(move || {
                    let mut out = WireDict::new();
                    out.extend(black_box(s).values.iter().map(setting_row));
                    out
                }),
            ),
            (
                "vec_then_collect",
                Box::new(move || {
                    let rows: Vec<_> = black_box(s).values.iter().map(setting_row).collect();
                    rows.into_iter().collect()
                }),
            ),
            (
                "reverse_insert",
                Box::new(move || {
                    let mut out = WireDict::new();
                    for row in black_box(s).values.iter().rev() {
                        let (key, value) = setting_row(row);
                        out.insert(key, value);
                    }
                    out
                }),
            ),
            (
                "append_chunks",
                Box::new(move || {
                    let mut out = WireDict::new();
                    let mut rows = black_box(s).values.iter().map(setting_row).peekable();
                    while rows.peek().is_some() {
                        let mut chunk: WireDict = rows.by_ref().take(64).collect();
                        out.append(&mut chunk);
                    }
                    out
                }),
            ),
        ];
        race("settings_dict", scale, variants);
        bench("settings_dict", "current_shared_hit", scale, || {
            black_box(settings_dict_shared(black_box(&snapshot)));
        });
        let cached = (snapshot.revision, settings_dict_shared(&snapshot));
        bench("settings_dict", "revision_key_only", scale, || {
            black_box((cached.0 == black_box(snapshot.revision)).then(|| Arc::clone(&cached.1)));
        });
    }
}
