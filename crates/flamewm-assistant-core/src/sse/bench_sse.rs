//! Streaming reply framing: every network chunk of an assistant answer passes through here.

use std::hint::black_box;

use super::SseParser;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// The line splitting before runs were copied whole: one push per byte, a new line buffer per line.
fn old_per_byte_lines(chunks: &[&[u8]], line: &mut Vec<u8>) -> usize {
    let mut lines = 0;
    for chunk in chunks {
        for &b in *chunk {
            if b == b'\n' {
                let done = std::mem::take(line);
                black_box(String::from_utf8_lossy(&done));
                lines += 1;
            } else if line.len() < 256 * 1024 {
                line.push(b);
            }
        }
    }
    lines
}

#[test]
#[ignore = "benchmark"]
fn bench_sse_feed() {
    for (events, token) in [(64usize, 40usize), (2048, 400)] {
        let stream = format!("data: {}\n\n", "x".repeat(token))
            .repeat(events)
            .into_bytes();
        let chunks: Vec<&[u8]> = stream.chunks(1400).collect();
        harness::bench("sse_feed", "current", stream.len(), || {
            let mut parser = SseParser::default();
            let mut out = Vec::new();
            for chunk in &chunks {
                parser.feed(black_box(chunk), &mut out);
            }
            black_box(out);
        });
        harness::bench("sse_feed", "old_per_byte_split_only", stream.len(), || {
            black_box(old_per_byte_lines(black_box(&chunks), &mut Vec::new()));
        });
    }
}
