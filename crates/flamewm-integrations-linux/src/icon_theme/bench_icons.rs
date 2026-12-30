//! In-process benchmarks of themed icon lookup and `index.theme` parsing.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::hint::black_box;
use std::path::{Path, PathBuf};

use super::file_index::IconFileBuilder;
use super::{IconLookupIndex, IconThemeIndex};

const SIZES: [u32; 6] = [16, 22, 32, 48, 64, 128];

fn theme_text(extra_dirs: usize) -> String {
    let names: Vec<String> = SIZES
        .iter()
        .map(|size| format!("{size}x{size}/apps"))
        .chain((0..extra_dirs).map(|index| format!("extra{index}/apps")))
        .collect();
    let mut text = format!(
        "[Icon Theme]\nName=Bench\nDirectories={}\n",
        names.join(",")
    );
    for (index, name) in names.iter().enumerate() {
        let size = SIZES[index % SIZES.len()];
        text.push_str(&format!("[{name}]\nSize={size}\nType=Threshold\n"));
    }
    text
}

fn lookup_index(icons: usize) -> IconLookupIndex {
    let theme = IconThemeIndex::parse("Bench", &theme_text(0));
    let mut files = IconFileBuilder::default();
    for (rank, size) in SIZES.iter().enumerate() {
        let rel = format!("{size}x{size}/apps");
        let dir = PathBuf::from("/bench/icons/Bench").join(&rel);
        for icon in 0..icons {
            let name = format!("icon-{icon}.png");
            files.push(0, rank, Path::new(&rel), &dir, OsStr::new(&name));
        }
    }
    IconLookupIndex::new_full(
        Vec::new(),
        vec!["Bench".to_owned(), "hicolor".to_owned()],
        HashMap::from([("Bench".to_owned(), Some(theme))]),
        HashMap::new(),
        files.finish(),
        HashMap::new(),
        Vec::new(),
        Vec::new(),
        0,
    )
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_lookup() {
    for scale in [200, 5000] {
        let index = lookup_index(scale);
        let name = format!("icon-{}", scale / 2);
        let explicit = format!("{name}.png");
        bench("icon_lookup", "current_memo_hit", scale, || {
            black_box(index.candidates(black_box(&name), 48));
        });
        bench("icon_lookup", "unmemoized", scale, || {
            black_box(index.lookup(black_box(&name), 48));
        });
        bench("icon_lookup", "unmemoized_extension", scale, || {
            black_box(index.lookup(black_box(&explicit), 48));
        });
        bench("icon_lookup", "miss", scale, || {
            black_box(index.lookup(black_box("no-such-icon"), 48));
        });
        let names: Vec<String> = (0..scale).map(|icon| format!("icon-{icon}")).collect();
        let mut next = 0;
        bench("icon_lookup", "rotating_names", scale, || {
            next = (next + 1) % names.len();
            black_box(index.candidates(&names[next], 48));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_theme_index_parse() {
    for scale in [20, 600] {
        let text = theme_text(scale);
        bench("theme_index_parse", "current_full", scale, || {
            black_box(IconThemeIndex::parse("Bench", black_box(&text)));
        });
        bench("theme_index_parse", "inherits_only", scale, || {
            black_box(IconThemeIndex::parse_inherits(
                "Bench",
                black_box(text.as_bytes()),
            ));
        });
    }
}
