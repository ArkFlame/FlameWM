//! Benchmarks for the per-frame animation timeline (`scripts/bench-areas`).

use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::{Duration, Instant};

use crate::timeline::{Easing, MAX_ACTIVE, Timeline};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_timeline() {
    for n in [1, MAX_ACTIVE] {
        let now = Instant::now();
        let mut timeline = Timeline::<u8>::new();
        let mut map = BTreeMap::new();
        for id in 0..n as u64 {
            timeline.start(id, 0, now, 200, Easing::EaseOutCubic);
            map.insert(id, (now, Duration::from_millis(200)));
        }
        let later = now + Duration::from_millis(50);
        harness::bench("timeline_frame", "current_vec", n, || {
            for id in 0..n as u64 {
                black_box(timeline.progress(black_box(id), black_box(later)));
            }
            black_box(timeline.next_deadline(later));
        });
        harness::bench("timeline_frame", "btreemap", n, || {
            for id in 0..n as u64 {
                black_box(map.get(&black_box(id)).map(|&(start, duration)| {
                    let t = later.saturating_duration_since(start).as_secs_f32()
                        / duration.as_secs_f32();
                    let inv = 1.0 - t;
                    1.0 - inv * inv * inv
                }));
            }
            black_box(
                map.values()
                    .map(|&(start, duration)| {
                        duration.saturating_sub(later.saturating_duration_since(start))
                    })
                    .min(),
            );
        });
    }
}
