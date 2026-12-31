//! Benchmarks for the per-frame animation timeline (`scripts/bench-areas`).
//!
#![allow(clippy::type_complexity)] // bench scaffolding

use std::collections::{BTreeMap, HashMap, VecDeque};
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

type Frame = (f32, Option<Duration>);

fn ease(start: Instant, duration: Duration, now: Instant) -> f32 {
    let t = now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32();
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

fn left(start: Instant, duration: Duration, now: Instant) -> Duration {
    duration.saturating_sub(now.saturating_duration_since(start))
}

fn frame_of<'a>(
    ids: u64,
    now: Instant,
    find: impl Fn(u64) -> Option<&'a (Instant, Duration)>,
    all: impl Iterator<Item = &'a (Instant, Duration)>,
) -> Frame {
    let mut sum = 0.0;
    for id in 0..ids {
        if let Some(&(start, duration)) = find(black_box(id)) {
            sum += ease(start, duration, now);
        }
    }
    (sum, all.map(|&(s, d)| left(s, d, now)).min())
}

#[test]
#[ignore = "benchmark"]
fn bench_timeline_variants() {
    for n in [1, MAX_ACTIVE] {
        let now = Instant::now();
        let ids = n as u64;
        let span = Duration::from_millis(200);
        let mut timeline = Timeline::<u8>::new();
        for id in 0..ids {
            timeline.start(id, 0, now, 200, Easing::EaseOutCubic);
        }
        let later = now + Duration::from_millis(50);
        let dense: Vec<(Instant, Duration)> = (0..ids).map(|_| (now, span)).collect();
        let pairs: Vec<(u64, (Instant, Duration))> = (0..ids).map(|id| (id, (now, span))).collect();
        let hash: HashMap<u64, (Instant, Duration)> = pairs.iter().copied().collect();
        let deque: VecDeque<(u64, (Instant, Duration))> = pairs.iter().copied().collect();
        let keys: Vec<u64> = (0..ids).collect();
        let ends: Vec<Instant> = dense.iter().map(|&(s, d)| s + d).collect();
        let mut slots: [Option<(Instant, Duration)>; MAX_ACTIVE] = [None; MAX_ACTIVE];
        for (slot, &value) in slots.iter_mut().zip(&dense) {
            *slot = Some(value);
        }
        let mut expected: Frame = (0.0, timeline.next_deadline(later));
        for id in 0..ids {
            expected.0 += timeline.progress(id, later).unwrap_or(0.0);
        }
        let mut variants: Vec<(&str, Box<dyn Fn(Instant) -> Frame + '_>)> = Vec::new();
        variants.push((
            "hashmap",
            Box::new(|at: Instant| frame_of(ids, at, |id| hash.get(&id), hash.values())),
        ));
        variants.push((
            "dense_index",
            Box::new(|at: Instant| frame_of(ids, at, |id| dense.get(id as usize), dense.iter())),
        ));
        variants.push((
            "linear_pairs",
            Box::new(|at: Instant| {
                frame_of(
                    ids,
                    at,
                    |id| pairs.iter().find(|p| p.0 == id).map(|p| &p.1),
                    pairs.iter().map(|p| &p.1),
                )
            }),
        ));
        variants.push((
            "binary_search",
            Box::new(|at: Instant| {
                frame_of(
                    ids,
                    at,
                    |id| {
                        pairs
                            .binary_search_by_key(&id, |p| p.0)
                            .ok()
                            .map(|i| &pairs[i].1)
                    },
                    pairs.iter().map(|p| &p.1),
                )
            }),
        ));
        variants.push((
            "vecdeque",
            Box::new(|at: Instant| {
                frame_of(
                    ids,
                    at,
                    |id| deque.iter().find(|p| p.0 == id).map(|p| &p.1),
                    deque.iter().map(|p| &p.1),
                )
            }),
        ));
        variants.push((
            "split_keys",
            Box::new(|at: Instant| {
                frame_of(
                    ids,
                    at,
                    |id| keys.iter().position(|&k| k == id).map(|i| &dense[i]),
                    dense.iter(),
                )
            }),
        ));
        variants.push((
            "fixed_slots",
            Box::new(|at: Instant| {
                frame_of(
                    ids,
                    at,
                    |id| slots.get(id as usize).and_then(Option::as_ref),
                    slots.iter().flatten(),
                )
            }),
        ));
        variants.push((
            "end_instants",
            Box::new(|at: Instant| {
                let mut sum = 0.0;
                let mut next: Option<Duration> = None;
                for &end in black_box(&ends) {
                    let remaining = end.saturating_duration_since(at);
                    let t = (span - remaining).as_secs_f32() / span.as_secs_f32();
                    let inv = 1.0 - t;
                    sum += 1.0 - inv * inv * inv;
                    next = Some(next.map_or(remaining, |n| n.min(remaining)));
                }
                (sum, next)
            }),
        ));
        for (name, run) in variants {
            assert_eq!(run(later), expected, "{name} {n}");
            harness::bench("timeline_frame", name, n, || {
                black_box(run(black_box(later)));
            });
        }
    }
}
