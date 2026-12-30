//! Name checks run per row when a menu opens and per entry when an archive is listed or extracted.

use std::hint::black_box;
use std::path::{Component, Path, PathBuf};

use crate::{Format, sanitize};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [100, 100_000];
const NAMES: [&str; 5] = [
    "Photos.ZIP",
    "src.tar.gz",
    "disk.iso",
    "notes.txt",
    "backup.7z",
];

#[test]
#[ignore = "benchmark"]
fn bench_archive_detect() {
    for n in SCALES {
        let paths: Vec<PathBuf> = (0..n)
            .map(|i| {
                PathBuf::from(format!(
                    "/home/user/Downloads/{i}-{}",
                    NAMES[i % NAMES.len()]
                ))
            })
            .collect();
        harness::bench("archive_detect", "current", n, || {
            for path in &paths {
                black_box(Format::detect(path).ok());
            }
        });
        harness::bench("archive_detect", "old_lowercase_copy", n, || {
            for path in &paths {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                black_box(
                    [
                        ".7z", ".tar.zst", ".tzst", ".tar.gz", ".tgz", ".tar.xz", ".txz",
                        ".tar.bz2", ".tbz2", ".tbz", ".tar", ".zip",
                    ]
                    .iter()
                    .position(|suffix| name.ends_with(suffix)),
                );
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_archive_sanitize() {
    for n in SCALES {
        let names: Vec<String> = (0..n)
            .map(|i| format!("project/src/module_{}/file_{i}.rs", i % 100))
            .collect();
        harness::bench("archive_sanitize", "current", n, || {
            for name in &names {
                black_box(sanitize(Path::new(name)).ok());
            }
        });
        harness::bench("archive_sanitize", "check_then_copy_once", n, || {
            for name in &names {
                let path = Path::new(name);
                let safe = path.components().all(|part| {
                    matches!(part, Component::Normal(part) if part.len() <= 255
                        && !part.as_encoded_bytes().contains(&0))
                });
                black_box(safe.then(|| path.to_path_buf()));
            }
        });
    }
}
