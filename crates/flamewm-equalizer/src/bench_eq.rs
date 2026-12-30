//! Equalizer graph maths, rebuilt on every slider drag.

use std::hint::black_box;

use crate::BAND_COUNT;
use crate::dsp::band_biquads;
use crate::graph::filter_chain_params;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_equalizer_params() {
    let bands: [i8; BAND_COUNT] = [6, 4, 2, 0, -2, -4, 0, 3, 5, 7];
    for updates in [1usize, 60] {
        harness::bench("equalizer_params", "current", updates, || {
            for _ in 0..updates {
                black_box(filter_chain_params(black_box(&bands), -3, 48_000.0));
            }
        });
        harness::bench("equalizer_params", "coefficients_only", updates, || {
            for _ in 0..updates {
                for rate in [48_000.0, 44_100.0, 96_000.0] {
                    black_box(band_biquads(black_box(rate)));
                }
            }
        });
    }
}
