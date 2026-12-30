//! Launcher calculator, evaluated on every keystroke.

use std::hint::black_box;

use crate::evaluate;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_calculator_keystroke() {
    let long = "1+".repeat(127) + "1";
    for (input, scale) in [("12*(3+4)/7", 10), (long.as_str(), 255)] {
        harness::bench("calculator", "current", scale, || {
            black_box(evaluate(black_box(input))).ok();
        });
        harness::bench("calculator", "current_typed_prefixes", scale, || {
            for end in 1..=input.len().min(32) {
                black_box(evaluate(black_box(&input[..end]))).ok();
            }
        });
    }
}
