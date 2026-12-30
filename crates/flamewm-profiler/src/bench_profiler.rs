//! Benchmarks of the instrumentation that sits on every hot path, and of the memory report parser.

use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{CounterPoint, ProfilePoint, parse_smaps_text, record_elapsed, record_phase, start};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

/// Run without `FLAMEWM_PROFILE`, so these are the costs every user pays.
#[test]
#[ignore = "benchmark"]
fn bench_disabled_spans() {
    bench("prof_span", "current_start", 1, || {
        black_box(start(black_box("bench_span")));
    });
    let point = ProfilePoint::new("bench_point");
    bench("prof_span", "current_bound_point", 1, || {
        black_box(point.start());
    });
    bench("prof_span", "record_elapsed", 1, || {
        record_elapsed("bench_elapsed", black_box(Duration::from_micros(3)));
    });
    bench("prof_span", "record_phase", 1, || {
        record_phase("input_dispatch", black_box(3_000));
    });
    bench("prof_span", "instant_now_pair", 1, || {
        black_box(Instant::now().elapsed());
    });
    let counter = CounterPoint::new("bench_counter");
    bench("prof_counter", "current", 1, || counter.increment());
    let atomic = AtomicU64::new(0);
    bench("prof_counter", "bare_atomic", 1, || {
        black_box(atomic.fetch_add(1, Ordering::Relaxed));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_smaps() {
    let rollup = "Rss: 41234 kB\nPss: 22000 kB\nShared_Clean: 100 kB\nShared_Dirty: 4 kB\n\
                  Private_Clean: 500 kB\nPrivate_Dirty: 9000 kB\nSwap: 0 kB\n";
    for repeat in [1, 500] {
        let text = rollup.repeat(repeat);
        bench("prof_smaps", "current", repeat, || {
            black_box(parse_smaps_text(black_box(&text)));
        });
    }
}
