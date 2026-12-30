use std::hint::black_box;
use std::path::PathBuf;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_name() {
    for count in [128_usize, 4096] {
        let paths = (0..count)
            .map(|index| PathBuf::from(format!("/home/user/Desktop/photo-{index}.JPEG")))
            .collect::<Vec<_>>();
        harness::bench("icon-name", "current-stack-lowercase", count, || {
            for path in black_box(&paths) {
                black_box(file_icon_name(path));
            }
        });
        harness::bench("icon-name", "heap-lowercase", count, || {
            for path in black_box(&paths) {
                black_box(
                    path.extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase),
                );
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_name_cache_variants() {
    use std::collections::{BTreeMap, HashMap};
    for count in [128_usize, 4096] {
        let extensions = ["JPEG", "png", "Txt", "svgz", "tif", "bin", "GIF", "avif"];
        let paths = (0..count)
            .map(|index| {
                PathBuf::from(format!(
                    "/home/user/Desktop/photo-{index}.{}",
                    extensions[index % extensions.len()]
                ))
            })
            .collect::<Vec<_>>();
        let expected: Vec<&'static str> = paths.iter().map(|p| file_icon_name(p)).collect();
        let by_path: HashMap<&PathBuf, &'static str> =
            paths.iter().zip(expected.iter().copied()).collect();
        let tree: BTreeMap<&PathBuf, &'static str> =
            paths.iter().zip(expected.iter().copied()).collect();
        let mut sorted: Vec<(&PathBuf, &'static str)> =
            paths.iter().zip(expected.iter().copied()).collect();
        sorted.sort_unstable();
        let extension = |path: &PathBuf| {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_owned()
        };
        let by_extension: HashMap<String, &'static str> = paths
            .iter()
            .map(|p| (extension(p), file_icon_name(p)))
            .collect();
        let table: Vec<(String, &'static str)> = by_extension
            .iter()
            .map(|(key, name)| (key.clone(), *name))
            .collect();
        macro_rules! names {
            ($name:expr, $lookup:expr) => {{
                let lookup = $lookup;
                let run = || {
                    black_box(&paths)
                        .iter()
                        .enumerate()
                        .map(|(index, path)| lookup(index, path))
                        .collect::<Vec<&'static str>>()
                };
                assert_eq!(run(), expected, "{}", $name);
                harness::bench("icon-name", $name, count, || {
                    black_box(run());
                });
            }};
        }
        names!("precomputed-by-index", |index: usize, _: &PathBuf| expected
            [index]);
        names!("hashmap-by-path", |_: usize, path: &PathBuf| by_path[path]);
        names!("btreemap-by-path", |_: usize, path: &PathBuf| tree[path]);
        names!("binary-search-by-path", |_: usize, path: &PathBuf| {
            let at = sorted
                .binary_search_by(|entry| entry.0.cmp(path))
                .expect("cached");
            sorted[at].1
        });
        names!("hashmap-by-extension", |_: usize, path: &PathBuf| {
            by_extension[path.extension().and_then(|e| e.to_str()).unwrap_or("")]
        });
        names!("linear-by-extension", |_: usize, path: &PathBuf| {
            let wanted = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            table
                .iter()
                .find(|entry| entry.0 == wanted)
                .expect("known")
                .1
        });
        names!("rsplit-extension", |_: usize, path: &PathBuf| {
            let wanted = path
                .to_str()
                .and_then(|text| text.rsplit_once('.'))
                .map_or("", |parts| parts.1);
            by_extension[wanted]
        });
        names!("length-then-extension", |_: usize, path: &PathBuf| {
            let wanted = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            table
                .iter()
                .find(|entry| entry.0.len() == wanted.len() && entry.0 == wanted)
                .expect("known")
                .1
        });
    }
}
