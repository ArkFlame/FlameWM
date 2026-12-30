//! Classifying a burst of downloaded names: runs for every inotify event and startup scan entry.

use std::collections::HashMap;
use std::hint::black_box;

use crate::{
    ARCHIVES, Category, DOCUMENTS, MULTIMEDIA, PACKAGES, TEXT, classify, classify_linear,
    is_candidate_name,
};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [100, 100_000];
const EXTENSIONS: [&str; 8] = ["PDF", "txt", "jpg", "zip", "deb", "iso", "unknown", "part"];

#[test]
#[ignore = "benchmark"]
fn bench_download_classify() {
    let lists = [
        (DOCUMENTS, Category::Documents),
        (TEXT, Category::Text),
        (MULTIMEDIA, Category::Multimedia),
        (ARCHIVES, Category::Archives),
        (PACKAGES, Category::Packages),
    ];
    let table: HashMap<&str, Category> = lists
        .iter()
        .flat_map(|&(list, category)| list.iter().map(move |&ext| (ext, category)))
        .collect();
    let mut sorted: Vec<(&str, Category)> = table.iter().map(|(&e, &c)| (e, c)).collect();
    sorted.sort_unstable_by_key(|&(ext, _)| ext);
    for n in SCALES {
        let names: Vec<String> = (0..n)
            .map(|i| format!("report-{i}.{}", EXTENSIONS[i % EXTENSIONS.len()]))
            .collect();
        harness::bench("download_classify", "current", n, || {
            for name in &names {
                black_box(classify(name));
            }
        });
        assert!(
            names
                .iter()
                .all(|name| classify(name) == classify_linear(name))
        );
        let edge_names = [
            "",
            ".hidden.pdf",
            "~backup.txt",
            "backup.txt~",
            "folder/file.pdf",
            "nul\0name.pdf",
            "archive.PART",
            "photo.JpG",
            "report.pdf",
            "README",
            "multi.part.zip",
            "unknown.é",
            "dot..pdf",
        ];
        let verify = |label: &str, variant: &dyn Fn(&str) -> Option<Category>| {
            for name in names.iter().map(String::as_str).chain(edge_names) {
                assert_eq!(classify(name), variant(name), "{label}: {name:?}");
            }
        };
        let direct_linear = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1;
            for (list, category) in lists {
                if list.iter().any(|known| ext.eq_ignore_ascii_case(known)) {
                    return Some(category);
                }
            }
            None
        };
        verify("direct_linear", &direct_linear);
        harness::bench("download_classify", "direct_linear", n, || {
            for name in &names {
                black_box(direct_linear(name));
            }
        });
        let reverse_linear = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1;
            lists.iter().rev().find_map(|&(list, category)| {
                list.iter()
                    .rev()
                    .any(|known| ext.eq_ignore_ascii_case(known))
                    .then_some(category)
            })
        };
        verify("reverse_linear", &reverse_linear);
        harness::bench("download_classify", "reverse_linear", n, || {
            for name in &names {
                black_box(reverse_linear(name));
            }
        });
        let byte_linear = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1;
            lists.iter().find_map(|&(list, category)| {
                list.iter().find_map(|known| {
                    (ext.len() == known.len()
                        && ext
                            .bytes()
                            .zip(known.bytes())
                            .all(|(a, b)| a.eq_ignore_ascii_case(&b)))
                    .then_some(category)
                })
            })
        };
        verify("byte_linear", &byte_linear);
        harness::bench("download_classify", "byte_linear", n, || {
            for name in &names {
                black_box(byte_linear(name));
            }
        });
        let folded_sorted = {
            let mut entries: Vec<(String, Category)> = lists
                .iter()
                .flat_map(|&(list, category)| {
                    list.iter()
                        .map(move |&ext| (ext.to_ascii_uppercase(), category))
                })
                .collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            entries
        };
        let uppercase_binary = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1.to_ascii_uppercase();
            folded_sorted
                .binary_search_by(|(known, _)| known.cmp(&ext))
                .ok()
                .map(|at| folded_sorted[at].1)
        };
        verify("uppercase_binary", &uppercase_binary);
        harness::bench("download_classify", "uppercase_binary", n, || {
            for name in &names {
                black_box(uppercase_binary(name));
            }
        });
        let lowercase_linear = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
            lists.iter().find_map(|&(list, category)| {
                list.iter().any(|known| *known == ext).then_some(category)
            })
        };
        verify("lowercase_linear", &lowercase_linear);
        harness::bench("download_classify", "lowercase_linear", n, || {
            for name in &names {
                black_box(lowercase_linear(name));
            }
        });
        let last_dot_scan = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let dot = name.char_indices().rev().find(|&(_, c)| c == '.')?.0;
            let ext = &name[dot + 1..];
            lists.iter().find_map(|&(list, category)| {
                list.iter()
                    .any(|known| ext.eq_ignore_ascii_case(known))
                    .then_some(category)
            })
        };
        verify("last_dot_scan", &last_dot_scan);
        harness::bench("download_classify", "last_dot_scan", n, || {
            for name in &names {
                black_box(last_dot_scan(name));
            }
        });
        let chained_lists = |name: &str| {
            if !is_candidate_name(name) {
                return None;
            }
            let ext = name.rsplit_once('.')?.1;
            DOCUMENTS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
                .then_some(Category::Documents)
                .or_else(|| {
                    TEXT.iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                        .then_some(Category::Text)
                })
                .or_else(|| {
                    MULTIMEDIA
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                        .then_some(Category::Multimedia)
                })
                .or_else(|| {
                    ARCHIVES
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                        .then_some(Category::Archives)
                })
                .or_else(|| {
                    PACKAGES
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                        .then_some(Category::Packages)
                })
        };
        verify("chained_lists", &chained_lists);
        harness::bench("download_classify", "chained_lists", n, || {
            for name in &names {
                black_box(chained_lists(name));
            }
        });
        harness::bench("download_classify", "linear_scan", n, || {
            for name in &names {
                black_box(classify_linear(name));
            }
        });
        verify("linear_scan", &classify_linear);
        let lowercase_hashmap = |name: &str| {
            name.rsplit_once('.')
                .filter(|_| is_candidate_name(name))
                .and_then(|(_, ext)| table.get(ext.to_ascii_lowercase().as_str()).copied())
        };
        verify("lowercase_hashmap", &lowercase_hashmap);
        harness::bench("download_classify", "lowercase_hashmap", n, || {
            for name in &names {
                black_box(lowercase_hashmap(name));
            }
        });
        let lowercase_binary_search = |name: &str| {
            name.rsplit_once('.')
                .filter(|_| is_candidate_name(name))
                .and_then(|(_, ext)| {
                    let ext = ext.to_ascii_lowercase();
                    sorted
                        .binary_search_by_key(&ext.as_str(), |&(known, _)| known)
                        .ok()
                        .map(|at| sorted[at].1)
                })
        };
        verify("lowercase_binary_search", &lowercase_binary_search);
        harness::bench("download_classify", "lowercase_binary_search", n, || {
            for name in &names {
                black_box(lowercase_binary_search(name));
            }
        });
    }
}
