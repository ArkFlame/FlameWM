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
        harness::bench("download_classify", "linear_scan", n, || {
            for name in &names {
                black_box(classify_linear(name));
            }
        });
        harness::bench("download_classify", "lowercase_hashmap", n, || {
            for name in &names {
                let found = name
                    .rsplit_once('.')
                    .filter(|_| is_candidate_name(name))
                    .and_then(|(_, ext)| table.get(ext.to_ascii_lowercase().as_str()));
                black_box(found);
            }
        });
        harness::bench("download_classify", "lowercase_binary_search", n, || {
            for name in &names {
                let found = name
                    .rsplit_once('.')
                    .filter(|_| is_candidate_name(name))
                    .and_then(|(_, ext)| {
                        let ext = ext.to_ascii_lowercase();
                        sorted
                            .binary_search_by_key(&ext.as_str(), |&(known, _)| known)
                            .ok()
                            .map(|at| sorted[at].1)
                    });
                black_box(found);
            }
        });
    }
}
