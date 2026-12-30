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
