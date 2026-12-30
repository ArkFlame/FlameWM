//! In-process benchmarks of catalog search, window identity, entry parsing, launch and MIME paths.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::hint::black_box;
use std::path::Path;

use crate::app_catalog::ApplicationCatalog;
use crate::desktop_entry::{
    DesktopEntry, desktop_entry_group, desktop_sections, locale_preference_from_env,
    owned_entry_values, parse_parsed_desktop_entry,
};
use flamewm_api::DesktopAppId;
use flamewm_api::applications::ApplicationLaunchOptions;

fn entry_text(index: usize, translations: usize) -> String {
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName=Application {index}\nGenericName=Editor\n\
         Comment=Edit documents and images\nKeywords=text;code;write;\nCategories=Utility;Development;\n\
         Exec=/usr/bin/program{index} --new-window %U\nIcon=program{index}\nStartupWMClass=Program{index}\n"
    );
    for locale in 0..translations {
        text.push_str(&format!(
            "Name[x{locale}]=Translated name\nComment[x{locale}]=Translated comment\n"
        ));
    }
    text
}

fn catalog(count: usize) -> ApplicationCatalog {
    let applications = (0..count)
        .map(|index| {
            let path = format!("/bench/applications/org.bench.program{index}.desktop");
            DesktopEntry::from_text(Path::new(&path), &entry_text(index, 0))
                .expect("parse")
                .expect("visible")
        })
        .collect();
    let mut catalog = ApplicationCatalog {
        applications,
        ..ApplicationCatalog::default()
    };
    catalog.rebuild_indexes();
    catalog
}

#[test]
#[ignore = "benchmark"]
fn bench_catalog_search() {
    for scale in [100, 2000] {
        let catalog = catalog(scale);
        let joined: Vec<String> = catalog
            .search_fields
            .iter()
            .map(|fields| fields.join("\0"))
            .collect();
        // A late, a common and a missing query: the three shapes a Start keystroke produces.
        for query in ["program9", "e", "zzzz"] {
            let area = format!("catalog_search_{query}");
            bench(&area, "current", scale, || {
                black_box(catalog.search(black_box(query)));
            });
            bench(&area, "joined_haystack", scale, || {
                let needle = black_box(query);
                black_box(
                    catalog
                        .entries()
                        .iter()
                        .zip(&joined)
                        .filter(|(_, haystack)| haystack.contains(needle))
                        .map(|(entry, _)| entry.application.clone())
                        .collect::<Vec<_>>(),
                );
            });
            bench(&area, "joined_indices_only", scale, || {
                let needle = black_box(query);
                black_box(
                    joined
                        .iter()
                        .enumerate()
                        .filter(|(_, haystack)| haystack.contains(needle))
                        .map(|(index, _)| index)
                        .collect::<Vec<_>>(),
                );
            });
            bench(&area, "lowercase_per_query", scale, || {
                let needle = black_box(query);
                black_box(
                    catalog
                        .entries()
                        .iter()
                        .filter(|entry| {
                            let app = &entry.application;
                            [&app.name, &app.generic_name, &app.comment]
                                .into_iter()
                                .chain(&app.keywords)
                                .chain(&app.categories)
                                .any(|field| field.to_lowercase().contains(needle))
                        })
                        .map(|entry| entry.application.clone())
                        .collect::<Vec<_>>(),
                );
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_window_identity() {
    for scale in [100, 2000] {
        let catalog = catalog(scale);
        let class = format!("Program{}", scale - 1);
        let hashed: HashMap<String, usize> = catalog
            .entries()
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                (
                    entry.application.startup_wm_class.to_ascii_lowercase(),
                    index,
                )
            })
            .collect();
        for (area, class) in [
            ("window_identity_hit", class.as_str()),
            ("window_identity_miss", "NoSuchClass"),
        ] {
            bench(area, "current", scale, || {
                black_box(catalog.window_app_id(black_box(class), black_box(class)));
            });
            bench(area, "hash_map", scale, || {
                black_box(hashed.get(&black_box(class).to_ascii_lowercase()));
            });
            bench(area, "linear_scan", scale, || {
                let class = black_box(class);
                black_box(catalog.entries().iter().find(|entry| {
                    entry
                        .application
                        .startup_wm_class
                        .eq_ignore_ascii_case(class)
                }));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_desktop_parse() {
    let env = |name: &str| (name == "LANG").then(|| "de_DE.UTF-8".to_owned());
    let locales = locale_preference_from_env(&env);
    for scale in [0, 100] {
        let text = entry_text(1, scale);
        let path = Path::new("/bench/applications/program.desktop");
        bench("desktop_parse", "current_full_parse", scale, || {
            let id = DesktopAppId::new("program.desktop");
            black_box(parse_parsed_desktop_entry(path, id, black_box(&text)).is_ok());
        });
        bench("desktop_values", "current_filtered", scale, || {
            black_box(owned_entry_values(black_box(&text), &locales));
        });
        bench("desktop_values", "owned_all", scale, || {
            black_box(
                desktop_entry_group(black_box(&text))
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect::<BTreeMap<String, String>>(),
            );
        });
        bench("desktop_values", "borrowed", scale, || {
            black_box(desktop_entry_group(black_box(&text)));
        });
        bench("desktop_values", "all_sections", scale, || {
            black_box(desktop_sections(black_box(&text)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_launch_prepare() {
    let path = Path::new("/bench/applications/program.desktop");
    let entry = DesktopEntry::from_text(path, &entry_text(1, 0))
        .expect("parse")
        .expect("visible");
    for scale in [1, 500] {
        let options = ApplicationLaunchOptions {
            extra_args: Vec::new(),
            uris: (0..scale)
                .map(|index| format!("file:///home/user/document%20{index}.txt"))
                .collect(),
        };
        bench("launch_prepare", "current_tokens", scale, || {
            black_box(entry.argv(black_box(&options)).is_ok());
        });
        bench("launch_prepare", "retokenize", scale, || {
            black_box(crate::exec_line::expand_exec(
                black_box(entry.exec()),
                &entry.application,
                &options,
            ))
            .ok();
        });
    }
    let token = "%U";
    bench("field_code_whole_token", "current_len", 1, || {
        black_box(black_box(token).len() == 2);
    });
    bench("field_code_whole_token", "format_compare", 1, || {
        black_box(black_box(token) == format!("%{}", black_box('U')));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_mime_default() {
    for scale in [20, 2000] {
        let mut text = String::from("[Default Applications]\n");
        for index in 0..scale {
            text.push_str(&format!("application/x-type{index}=app{index}.desktop;\n"));
        }
        let mime = format!("application/x-type{}", scale - 1);
        let parsed: HashMap<&str, &str> = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        bench("mime_default", "current_scan", scale, || {
            black_box(crate::directory_open::default_in_mimeapps(
                black_box(&text),
                black_box(&mime),
            ));
        });
        bench("mime_default", "preparsed_hash", scale, || {
            black_box(parsed.get(black_box(mime.as_str())));
        });
        bench("mime_default", "parse_then_lookup", scale, || {
            let map: HashMap<&str, &str> = black_box(&text)
                .lines()
                .filter_map(|line| line.split_once('='))
                .collect();
            black_box(map.get(mime.as_str()).map(|ids| (*ids).to_owned()));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_mime_key() {
    for scale in [16, 200] {
        let name = format!("/home/user/{}.TAR.GZ", "a".repeat(scale));
        bench("mime_key", "current", scale, || {
            black_box(crate::opener::mime_cache_key(OsStr::new(black_box(&name))));
        });
        bench("mime_key", "extension_only", scale, || {
            black_box(
                Path::new(black_box(&name))
                    .extension()
                    .map(|extension| extension.to_ascii_lowercase()),
            );
        });
    }
}
