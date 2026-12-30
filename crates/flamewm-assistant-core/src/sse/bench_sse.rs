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

fn assert_equivalent(chunks: &[&[u8]]) {
    let mut expected_parser = SseParser::default();
    let mut expected = Vec::new();
    for chunk in chunks {
        expected_parser.feed(chunk, &mut expected);
    }
    expected_parser.finish(&mut expected);

    for variant in (0..10).filter(|v| *v != 7) {
        let actual = alternate(chunks, variant);
        assert_eq!(actual, expected, "alternate variant {variant}");
    }
}

fn alternate(chunks: &[&[u8]], variant: usize) -> Vec<String> {
    let mut parser = SseParser::default();
    let mut out = Vec::new();
    match variant {
        0 => {
            for chunk in chunks {
                parser.feed(chunk, &mut out);
            }
        }
        1 => {
            for chunk in chunks {
                for byte in *chunk {
                    parser.feed(std::slice::from_ref(byte), &mut out);
                }
            }
        }
        2 => {
            for chunk in chunks {
                for part in chunk.chunks(2) {
                    parser.feed(part, &mut out);
                }
            }
        }
        3 => {
            for chunk in chunks {
                for part in chunk.chunks(8) {
                    parser.feed(part, &mut out);
                }
            }
        }
        4 => {
            for chunk in chunks {
                for part in chunk.chunks(64) {
                    parser.feed(part, &mut out);
                }
            }
        }
        5 => {
            for chunk in chunks {
                for part in chunk.chunks(512) {
                    parser.feed(part, &mut out);
                }
            }
        }
        6 => {
            let stream: Vec<u8> = chunks
                .iter()
                .flat_map(|chunk| chunk.iter().copied())
                .collect();
            parser.feed(&stream, &mut out);
        }
        7 => {
            for chunk in chunks {
                for part in chunk.split(|&byte| byte == b'\n') {
                    parser.feed(part, &mut out);
                    parser.feed(b"\n", &mut out);
                }
            }
        }
        8 => {
            for chunk in chunks {
                for part in chunk.chunks(3) {
                    parser.feed(part, &mut out);
                }
            }
        }
        9 => {
            for chunk in chunks {
                for part in chunk.chunks(32) {
                    parser.feed(part, &mut out);
                }
            }
        }
        _ => unreachable!("validated by assert_equivalent"),
    }
    parser.finish(&mut out);
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_sse_feed() {
    for (events, token) in [(64usize, 40usize), (2048, 400)] {
        let stream = format!("data: {}\n\n", "x".repeat(token))
            .repeat(events)
            .into_bytes();
        let chunks: Vec<&[u8]> = stream.chunks(1400).collect();
        let edge = [b"data: ".as_slice(), b"tail", b"\r\n\r\n"];
        assert_equivalent(&chunks);
        assert_equivalent(&edge);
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
        for variant in (0..10).filter(|v| *v != 7) {
            harness::bench(
                "sse_feed",
                &format!("alternate_{variant}"),
                stream.len(),
                || {
                    black_box(alternate(black_box(&chunks), variant));
                },
            );
        }
    }
}
