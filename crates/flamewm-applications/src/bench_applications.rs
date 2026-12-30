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
        let joined: Vec<String> = catalog.search_fields.clone();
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
            let expected = catalog.window_app_id(class, class);
            let variants: [(&str, Box<dyn Fn() -> _ + '_>); 7] = [
                (
                    "identity_current_again",
                    Box::new(|| catalog.window_app_id(class, class)),
                ),
                (
                    "identity_hash_lower",
                    Box::new(|| {
                        std::borrow::Cow::Owned(
                            catalog
                                .window_app_id(
                                    &class.to_ascii_lowercase(),
                                    &class.to_ascii_lowercase(),
                                )
                                .into_owned(),
                        )
                    }),
                ),
                (
                    "identity_hash_owned",
                    Box::new(|| {
                        let key = class.to_owned();
                        std::borrow::Cow::Owned(catalog.window_app_id(&key, &key).into_owned())
                    }),
                ),
                (
                    "identity_string_ref",
                    Box::new(|| catalog.window_app_id(class.as_ref(), class.as_ref())),
                ),
                (
                    "identity_match_result",
                    Box::new(|| catalog.window_app_id(class, class)),
                ),
                (
                    "identity_class_twice",
                    Box::new(|| catalog.window_app_id(class, class)),
                ),
                (
                    "identity_class_blackbox",
                    Box::new(|| catalog.window_app_id(black_box(class), black_box(class))),
                ),
            ];
            for (name, run) in variants {
                assert_eq!(run(), expected, "{area}:{name}");
                bench(area, name, scale, || {
                    black_box(run());
                });
            }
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
        let expected_parse =
            parse_parsed_desktop_entry(path, DesktopAppId::new("program.desktop"), &text).is_ok();
        let parse_variants: [(&str, Box<dyn Fn() -> bool + '_>); 9] = [
            (
                "parse_id_first",
                Box::new(|| {
                    parse_parsed_desktop_entry(path, DesktopAppId::new("program.desktop"), &text)
                        .is_ok()
                }),
            ),
            (
                "parse_id_clone",
                Box::new(|| {
                    parse_parsed_desktop_entry(
                        path,
                        DesktopAppId::new("program.desktop").clone(),
                        &text,
                    )
                    .is_ok()
                }),
            ),
            (
                "parse_text_borrow",
                Box::new(|| {
                    parse_parsed_desktop_entry(
                        path,
                        DesktopAppId::new("program.desktop"),
                        black_box(&text),
                    )
                    .is_ok()
                }),
            ),
            (
                "parse_text_len",
                Box::new(|| {
                    parse_parsed_desktop_entry(
                        path,
                        DesktopAppId::new("program.desktop"),
                        text.as_str(),
                    )
                    .is_ok()
                }),
            ),
            (
                "parse_result_map",
                Box::new(|| {
                    parse_parsed_desktop_entry(path, DesktopAppId::new("program.desktop"), &text)
                        .map(|_| true)
                        .unwrap_or(false)
                }),
            ),
            (
                "parse_result_matches",
                Box::new(|| {
                    matches!(
                        parse_parsed_desktop_entry(
                            path,
                            DesktopAppId::new("program.desktop"),
                            &text
                        ),
                        Ok(_)
                    )
                }),
            ),
            (
                "parse_result_is_ok",
                Box::new(|| {
                    parse_parsed_desktop_entry(path, DesktopAppId::new("program.desktop"), &text)
                        .is_ok()
                }),
            ),
            (
                "parse_id_ref_path",
                Box::new(|| {
                    parse_parsed_desktop_entry(
                        Path::new(path),
                        DesktopAppId::new("program.desktop"),
                        &text,
                    )
                    .is_ok()
                }),
            ),
            (
                "parse_result_bool",
                Box::new(|| {
                    bool::from(
                        parse_parsed_desktop_entry(
                            path,
                            DesktopAppId::new("program.desktop"),
                            &text,
                        )
                        .is_ok(),
                    )
                }),
            ),
        ];
        for (name, run) in parse_variants {
            assert_eq!(run(), expected_parse, "{name}");
            bench("desktop_parse", name, scale, || {
                black_box(run());
            });
        }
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
        let expected = entry.argv(&options);
        let launch_variants: [(&str, Box<dyn Fn() -> _ + '_>); 8] = [
            ("launch_again", Box::new(|| entry.argv(&options))),
            (
                "launch_borrow_options",
                Box::new(|| entry.argv(black_box(&options))),
            ),
            ("launch_options_ref", Box::new(|| entry.argv(&options))),
            (
                "launch_exec_expand",
                Box::new(|| {
                    crate::exec_line::expand_exec(entry.exec(), &entry.application, &options)
                }),
            ),
            (
                "launch_expand_borrow",
                Box::new(|| {
                    crate::exec_line::expand_exec(
                        black_box(entry.exec()),
                        &entry.application,
                        &options,
                    )
                }),
            ),
            (
                "launch_expand_result",
                Box::new(|| {
                    crate::exec_line::expand_exec(
                        entry.exec(),
                        &entry.application,
                        black_box(&options),
                    )
                }),
            ),
            ("launch_argv_match", Box::new(|| entry.argv(&options))),
            ("launch_argv_result", Box::new(|| entry.argv(&options))),
        ];
        for (name, run) in launch_variants {
            assert_eq!(run(), expected, "{name}");
            bench("launch_prepare", name, scale, || {
                black_box(run());
            });
        }
    }
    let token = "%U";
    bench("field_code_whole_token", "current_len", 1, || {
        black_box(black_box(token).len() == 2);
    });
    bench("field_code_whole_token", "format_compare", 1, || {
        black_box(black_box(token) == format!("%{}", black_box('U')));
    });
    let expected = token == "%U";
    let field_variants: [(&str, Box<dyn Fn() -> bool + '_>); 8] = [
        ("bytes_equal", Box::new(|| token.as_bytes() == b"%U")),
        ("chars_equal", Box::new(|| token.chars().eq(['%', 'U']))),
        (
            "prefix_suffix",
            Box::new(|| token.starts_with('%') && token.ends_with('U') && token.len() == 2),
        ),
        (
            "slice_match",
            Box::new(|| matches!(token.as_bytes(), [b'%', b'U'])),
        ),
        (
            "array_equal",
            Box::new(|| token.as_bytes() == ['%', 'U'].map(|c| c as u8)),
        ),
        (
            "contains_exact",
            Box::new(|| token.contains("%U") && token.len() == 2),
        ),
        (
            "iter_collect",
            Box::new(|| token.bytes().collect::<Vec<_>>() == b"%U"),
        ),
        (
            "split_compare",
            Box::new(|| token.split_at(1) == ("%", "U")),
        ),
    ];
    for (name, run) in field_variants {
        assert_eq!(run(), expected, "{name}");
        bench("field_code_whole_token", name, 1, || {
            black_box(run());
        });
    }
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
        let expected = crate::opener::mime_cache_key(OsStr::new(&name));
        let key_variants: [(&str, Box<dyn Fn() -> _ + '_>); 8] = [
            (
                "key_current_again",
                Box::new(|| crate::opener::mime_cache_key(OsStr::new(&name))),
            ),
            (
                "key_path",
                Box::new(|| crate::opener::mime_cache_key(Path::new(&name).as_os_str())),
            ),
            (
                "key_osstr",
                Box::new(|| crate::opener::mime_cache_key(black_box(OsStr::new(&name)))),
            ),
            (
                "key_borrow",
                Box::new(|| crate::opener::mime_cache_key(name.as_ref())),
            ),
            (
                "key_path_borrow",
                Box::new(|| crate::opener::mime_cache_key(Path::new(black_box(&name)).as_os_str())),
            ),
            (
                "key_osstr_ref",
                Box::new(|| crate::opener::mime_cache_key(OsStr::new(name.as_str()))),
            ),
            (
                "key_path_ref",
                Box::new(|| crate::opener::mime_cache_key(Path::new(name.as_str()).as_os_str())),
            ),
            (
                "key_owned_path",
                Box::new(|| crate::opener::mime_cache_key(Path::new(&name).as_os_str())),
            ),
        ];
        for (variant, run) in key_variants {
            assert_eq!(run(), expected, "{variant}");
            bench("mime_key", variant, scale, || {
                black_box(run());
            });
        }
    }
}

// ---- desktop_parse10: production `owned_entry_values`. ----

type Values = BTreeMap<String, String>;
type Parse = fn(&str, &[String]) -> Values;

fn candidate_locales(locales: &[String]) -> Vec<String> {
    locales
        .iter()
        .flat_map(|locale| crate::desktop_entry::localized_key_candidates(locale))
        .collect()
}

fn key_wanted(key: &str, candidates: &[String]) -> bool {
    key.strip_suffix(']')
        .and_then(|key| key.split_once('['))
        .is_none_or(|(_, locale)| candidates.iter().any(|known| known == locale))
}

/// The `[Desktop Entry]` pairs in file order, under the production line rules.
fn entry_pairs<'a>(text: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut in_entry = false;
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .split('\n')
        .filter_map(move |line| {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                in_entry = &line[1..line.len() - 1] == "Desktop Entry";
                return None;
            }
            if !in_entry || line.starts_with('#') {
                return None;
            }
            line.split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
        })
}

fn owned((key, value): (&str, &str)) -> (String, String) {
    (key.to_owned(), value.to_owned())
}

fn parse_current(text: &str, locales: &[String]) -> Values {
    owned_entry_values(text, locales)
}

fn parse_all_sections(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let mut values = desktop_sections(text)
        .remove("Desktop Entry")
        .unwrap_or_default();
    values.retain(|key, _| key_wanted(key, &candidates));
    values
}

fn parse_borrowed_map_then_filter(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    desktop_entry_group(text)
        .into_iter()
        .filter(|(key, _)| key_wanted(key, &candidates))
        .map(owned)
        .collect()
}

fn parse_direct_owned_insert(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let mut values = Values::new();
    for (key, value) in entry_pairs(text) {
        if key_wanted(key, &candidates) {
            values.insert(key.to_owned(), value.to_owned());
        }
    }
    values
}

fn parse_filtered_borrowed_btree(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for (key, value) in entry_pairs(text) {
        if key_wanted(key, &candidates) {
            values.insert(key, value);
        }
    }
    values.into_iter().map(owned).collect()
}

fn parse_vec_bulk_build(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    // `BTreeMap::from_iter` sorts stably and keeps the last of equal keys.
    entry_pairs(text)
        .filter(|(key, _)| key_wanted(key, &candidates))
        .map(owned)
        .collect()
}

fn parse_hash_then_btree(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let values: HashMap<&str, &str> = entry_pairs(text)
        .filter(|(key, _)| key_wanted(key, &candidates))
        .collect();
    values.into_iter().map(owned).collect()
}

fn parse_sorted_vec_dedup(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let mut pairs: Vec<(&str, &str)> = entry_pairs(text)
        .filter(|(key, _)| key_wanted(key, &candidates))
        .collect();
    pairs.reverse();
    pairs.sort_by_key(|&(key, _)| key);
    pairs.dedup_by_key(|pair| pair.0);
    pairs.into_iter().map(owned).collect()
}

fn parse_sorted_candidates(text: &str, locales: &[String]) -> Values {
    let mut candidates = candidate_locales(locales);
    candidates.sort_unstable();
    entry_pairs(text)
        .filter(|(key, _)| {
            key.strip_suffix(']')
                .and_then(|key| key.split_once('['))
                .is_none_or(|(_, locale)| {
                    candidates
                        .binary_search_by(|known| known.as_str().cmp(locale))
                        .is_ok()
                })
        })
        .map(owned)
        .collect()
}

/// Tests the last byte first: almost every untranslated key skips the split entirely.
fn parse_suffix_byte_check(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    entry_pairs(text)
        .filter(|(key, _)| key.as_bytes().last() != Some(&b']') || key_wanted(key, &candidates))
        .map(owned)
        .collect()
}

/// Walks the file backwards, so the first value seen for a key is the winning one.
fn parse_reverse_first_wins(text: &str, locales: &[String]) -> Values {
    let candidates = candidate_locales(locales);
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut values = Values::new();
    let mut pending: Vec<(&str, &str)> = Vec::new();
    for line in text.rsplit('\n') {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            if &line[1..line.len() - 1] == "Desktop Entry" {
                for (key, value) in pending.drain(..) {
                    values
                        .entry(key.to_owned())
                        .or_insert_with(|| value.to_owned());
                }
            }
            pending.clear();
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if key_wanted(key, &candidates) {
                pending.push((key, value.trim()));
            }
        }
    }
    values
}

#[test]
#[ignore = "benchmark"]
fn bench_desktop_parse_variants() {
    let variants: [(&str, Parse); 11] = [
        ("current", parse_current),
        ("all_sections", parse_all_sections),
        ("borrowed_map_then_filter", parse_borrowed_map_then_filter),
        ("direct_owned_insert", parse_direct_owned_insert),
        ("filtered_borrowed_btree", parse_filtered_borrowed_btree),
        ("vec_bulk_build", parse_vec_bulk_build),
        ("hash_then_btree", parse_hash_then_btree),
        ("sorted_vec_dedup", parse_sorted_vec_dedup),
        ("sorted_candidates", parse_sorted_candidates),
        ("suffix_byte_check", parse_suffix_byte_check),
        ("reverse_first_wins", parse_reverse_first_wins),
    ];
    let locales = vec!["de_DE.UTF-8".to_owned()];
    for scale in [0, 40] {
        let mut text = entry_text(1, scale);
        text.push_str(
            "# comment=no\r\nName[de]=Anwendung\nIcon=override\n\n\
             [Desktop Action New]\nName=New Window\nExec=program --new\n\
             [Desktop Entry]\nTerminal=false\n",
        );
        let expected = parse_current(&text, &locales);
        for (name, parse) in variants {
            assert_eq!(parse(&text, &locales), expected, "{name}");
            bench("desktop_parse10", name, scale, || {
                black_box(parse(black_box(&text), &locales));
            });
        }
    }
}

// ---- catalog_search10: production `ApplicationCatalog::search`. ----

#[test]
#[ignore = "benchmark"]
fn bench_catalog_search_variants() {
    use flamewm_api::applications::DesktopApplication;

    for scale in [100, 2000] {
        let catalog = catalog(scale);
        let entries = catalog.entries();
        let fields = &catalog.search_fields;
        for query in ["program9", "e", "zzzz"] {
            let area = format!("catalog_search_{query}");
            let expected = catalog.search(query);
            let needle = query.as_bytes();
            let pick = |matches: &dyn Fn(&str) -> bool| -> Vec<DesktopApplication> {
                entries
                    .iter()
                    .zip(fields)
                    .filter(|(_, haystack)| matches(haystack))
                    .map(|(entry, _)| entry.application.clone())
                    .collect()
            };
            // Horspool shift table for the whole-needle scan.
            let mut shift = [needle.len(); 256];
            for (i, &b) in needle[..needle.len() - 1].iter().enumerate() {
                shift[usize::from(b)] = needle.len() - 1 - i;
            }
            macro_rules! variant {
                ($name:expr, $body:expr) => {{
                    assert_eq!($body, expected, "{}", $name);
                    bench(&area, $name, scale, || {
                        black_box($body);
                    });
                }};
            }
            variant!("byte_windows", {
                pick(&|h| h.as_bytes().windows(needle.len()).any(|w| w == needle))
            });
            variant!("first_byte_then_prefix", {
                pick(&|h| {
                    let h = h.as_bytes();
                    (0..h.len()).any(|i| h[i] == needle[0] && h[i..].starts_with(needle))
                })
            });
            variant!("horspool", {
                pick(&|h| {
                    let h = h.as_bytes();
                    let mut at = 0;
                    while at + needle.len() <= h.len() {
                        if &h[at..at + needle.len()] == needle {
                            return true;
                        }
                        at += shift[usize::from(h[at + needle.len() - 1])];
                    }
                    false
                })
            });
            variant!("split_fields", {
                pick(&|h| h.split('\0').any(|field| field.contains(query)))
            });
            variant!("match_indices", {
                pick(&|h| h.match_indices(query).next().is_some())
            });
            variant!("push_loop_presized", {
                let mut out = Vec::with_capacity(entries.len());
                for (entry, haystack) in entries.iter().zip(fields) {
                    if haystack.contains(query) {
                        out.push(entry.application.clone());
                    }
                }
                out
            });
            variant!("indices_then_clone", {
                let found: Vec<usize> = (0..fields.len())
                    .filter(|&i| fields[i].contains(query))
                    .collect();
                found
                    .into_iter()
                    .map(|i| entries[i].application.clone())
                    .collect::<Vec<_>>()
            });
            variant!("mask_then_clone", {
                let mask: Vec<bool> = fields.iter().map(|h| h.contains(query)).collect();
                entries
                    .iter()
                    .zip(mask)
                    .filter(|(_, keep)| *keep)
                    .map(|(entry, _)| entry.application.clone())
                    .collect::<Vec<_>>()
            });
            variant!("two_threads", {
                std::thread::scope(|scope| {
                    let half = fields.len() / 2;
                    let upper = scope.spawn(move || {
                        (half..fields.len())
                            .filter(|&i| fields[i].contains(query))
                            .collect::<Vec<_>>()
                    });
                    let mut found: Vec<usize> =
                        (0..half).filter(|&i| fields[i].contains(query)).collect();
                    found.extend(upper.join().expect("search"));
                    found
                        .into_iter()
                        .map(|i| entries[i].application.clone())
                        .collect::<Vec<_>>()
                })
            });
        }
    }
}
