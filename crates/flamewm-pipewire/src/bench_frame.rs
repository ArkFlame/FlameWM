//! Native protocol message framing.

use std::hint::black_box;

use crate::frame::{Header, encode_message, encode_message_into};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_pipewire_frame() {
    for size in [64usize, 65_536] {
        let body = vec![0x5a_u8; size];
        harness::bench("pipewire_frame", "fresh_vec", size, || {
            black_box(encode_message(3, 1, 9, black_box(&body), 0)).ok();
        });
        let mut out = Vec::new();
        harness::bench("pipewire_frame", "reused_vec", size, || {
            black_box(encode_message_into(&mut out, 3, 1, 9, black_box(&body), 0)).ok();
        });
        harness::bench("pipewire_frame", "decode_header", size, || {
            black_box(Header::decode(black_box(&out))).ok();
        });
    }
}
