//! Benchmarks of clipboard payload encoding, parsing and the keeper history.

use std::hint::black_box;
use std::path::PathBuf;

use crate::FileOp;
use crate::codec;
use crate::history::{ClipHistory, Item};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

fn paths(count: usize) -> Vec<PathBuf> {
    (0..count)
        .map(|i| PathBuf::from(format!("/data/My Documents/report #{i} (final).pdf")))
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_text_copy() {
    for bytes in [64, 4 << 20] {
        let text = "clipboard text\n".repeat(bytes / 15 + 1);
        bench("clip_text_payloads", "current_shared", bytes, || {
            black_box(codec::text_payloads(black_box(&text)));
        });
        bench("clip_text_payloads", "copy_per_target", bytes, || {
            let copies: Vec<Vec<u8>> = (0..5).map(|_| text.as_bytes().to_vec()).collect();
            black_box(copies);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_file_copy() {
    for count in [1, 5_000] {
        let files = paths(count);
        bench("clip_file_encode", "current_all_targets", count, || {
            black_box(codec::payloads(black_box(&files), FileOp::Copy));
        });
        bench("clip_file_encode", "uri_list_only", count, || {
            black_box(codec::uri_list(black_box(&files)));
        });
        bench("clip_file_encode", "gnome_only", count, || {
            black_box(codec::gnome_files(FileOp::Copy, black_box(&files)));
        });
        let list = codec::uri_list(&files);
        bench("clip_file_parse", "current_uri_list", count, || {
            black_box(codec::parse_uri_list(black_box(&list)));
        });
        let gnome = codec::gnome_files(FileOp::Cut, &files);
        bench("clip_file_parse", "current_gnome", count, || {
            black_box(codec::parse_gnome_files(black_box(&gnome)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_history() {
    for bytes in [64, 1 << 20] {
        let texts = ["a".repeat(bytes), "b".repeat(bytes)];
        let mut history = ClipHistory::new();
        let mut turn = 0;
        bench("clip_history_push", "current", bytes, || {
            turn ^= 1;
            black_box(history.push(Item::Text(texts[turn].clone())));
        });
        bench("clip_history_push", "clone_only", bytes, || {
            turn ^= 1;
            black_box(texts[turn].clone());
        });
        bench("clip_history_list", "current", bytes, || {
            black_box(history.listing());
        });
        bench("clip_history_list", "revision_check", bytes, || {
            black_box(history.revision());
        });
    }
}
