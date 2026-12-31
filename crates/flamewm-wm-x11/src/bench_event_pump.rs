//! Benchmarks for event coalescing (`scripts/bench-areas`). Pure in-process.
//!
#![allow(clippy::suspicious_map, irrefutable_let_patterns)] // bench scaffolding

use std::collections::VecDeque;
use std::hint::black_box;

use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConfigureRequestEvent, MotionNotifyEvent, PropertyNotifyEvent};

use crate::event_pump::{WmEventPump, collapse_motions_result, property_run_absorbs};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn motion_flood(n: usize) -> Vec<Event> {
    (0..n)
        .map(|i| {
            Event::MotionNotify(MotionNotifyEvent {
                event: 1,
                child: 2,
                root_x: (i % 2000) as i16,
                ..Default::default()
            })
        })
        .collect()
}

fn configure_storm(n: usize) -> Vec<Event> {
    (0..n)
        .map(|i| {
            Event::ConfigureRequest(ConfigureRequestEvent {
                window: 1 + (i / 8) as u32,
                width: i as u16,
                ..Default::default()
            })
        })
        .collect()
}

fn property_storm(n: usize) -> Vec<Event> {
    (0..n)
        .map(|i| {
            Event::PropertyNotify(PropertyNotifyEvent {
                window: 1 + (i % 4) as u32,
                atom: 10,
                ..Default::default()
            })
        })
        .collect()
}

fn drain_current(events: &[Event]) -> usize {
    let mut source = events.iter().cloned();
    let mut pump = WmEventPump::new();
    let mut emitted = 0;
    while let Some(pumped) = pump.pump_next(|| source.next()) {
        black_box(&pumped);
        emitted += 1;
    }
    emitted
}

/// Baseline: every event is dispatched, nothing is collapsed.
fn drain_uncoalesced(events: &[Event]) -> usize {
    events.iter().cloned().map(black_box).count()
}

/// Alternative: drain the whole socket into a queue first, then keep the last event of each
/// contiguous same-key run.
fn drain_queue_then_dedup(events: &[Event]) -> usize {
    let mut queue: VecDeque<Event> = events.iter().cloned().collect();
    let mut emitted = 0;
    while let Some(event) = queue.pop_front() {
        let absorbed = match (&event, queue.front()) {
            (Event::MotionNotify(a), Some(Event::MotionNotify(b))) => {
                a.event == b.event && a.child == b.child
            }
            (Event::ConfigureRequest(a), Some(Event::ConfigureRequest(b))) => a.window == b.window,
            (Event::PropertyNotify(a), Some(Event::PropertyNotify(b))) => {
                a.window == b.window && a.atom == b.atom
            }
            _ => false,
        };
        if !absorbed {
            black_box(&event);
            emitted += 1;
        }
    }
    emitted
}

#[test]
#[ignore = "benchmark"]
fn bench_event_coalescing() {
    for scale in [16, 1024] {
        for (area, events) in [
            ("coalesce_motion", motion_flood(scale)),
            ("coalesce_configure", configure_storm(scale)),
        ] {
            harness::bench(area, "current", scale, || {
                black_box(drain_current(black_box(&events)));
            });
            harness::bench(area, "uncoalesced", scale, || {
                black_box(drain_uncoalesced(black_box(&events)));
            });
            harness::bench(area, "queue_then_dedup", scale, || {
                black_box(drain_queue_then_dedup(black_box(&events)));
            });
        }
    }
}

type Count = fn(&[Event]) -> usize;

fn property_key(event: &Event) -> Option<(u32, u32)> {
    match event {
        Event::PropertyNotify(e) => Some((e.window, e.atom)),
        _ => None,
    }
}

fn same_run(a: &Event, b: &Event) -> bool {
    property_key(a).is_some() && property_key(a) == property_key(b)
}

fn count_peekable(events: &[Event]) -> usize {
    let mut source = events.iter().cloned().peekable();
    let mut emitted = 0;
    while let Some(event) = source.next() {
        while source.next_if(|next| same_run(&event, next)).is_some() {}
        black_box(&event);
        emitted += 1;
    }
    emitted
}

fn count_last_key(events: &[Event]) -> usize {
    let mut last = None;
    let mut emitted = 0;
    for event in events.iter().cloned() {
        let key = property_key(&event);
        emitted += usize::from(key.is_none() || key != last);
        last = key;
        black_box(event);
    }
    emitted
}

fn count_chunk_by(events: &[Event]) -> usize {
    events
        .chunk_by(same_run)
        .map(|run| black_box(run.last().cloned()))
        .count()
}

fn count_windows(events: &[Event]) -> usize {
    usize::from(!events.is_empty())
        + events
            .windows(2)
            .filter(|pair| !same_run(&pair[0], &pair[1]))
            .count()
}

fn count_vec_dedup(events: &[Event]) -> usize {
    let mut kept = events.to_vec();
    kept.dedup_by(|next, previous| same_run(previous, next));
    black_box(kept).len()
}

fn count_pump_result(events: &[Event]) -> usize {
    let mut source = events.iter().cloned();
    let mut pump = WmEventPump::new();
    let mut fetch = || Ok::<_, std::convert::Infallible>(source.next());
    let mut emitted = 0;
    while let Ok(Some(pumped)) = pump.pump_next_result(&mut fetch) {
        black_box(&pumped);
        emitted += 1;
    }
    emitted
}

fn count_collapse_direct(events: &[Event]) -> usize {
    let mut source = events.iter().cloned();
    let mut fetch = || Ok::<_, std::convert::Infallible>(source.next());
    let mut pending = None;
    let mut emitted = 0;
    while let Some(first) = pending.take().or_else(|| fetch().unwrap_or_default()) {
        if let Ok(pumped) = collapse_motions_result(first, &mut fetch, &mut pending) {
            black_box(&pumped);
            emitted += 1;
        }
    }
    emitted
}

fn count_absorbs(events: &[Event]) -> usize {
    let mut at = 0;
    let mut emitted = 0;
    while at < events.len() {
        let mut end = at + 1;
        if let Event::PropertyNotify(seed) = &events[at] {
            while let Some(Event::PropertyNotify(next)) = events.get(end) {
                if !property_run_absorbs(seed, next) {
                    break;
                }
                end += 1;
            }
        }
        black_box(events[end - 1].clone());
        emitted += 1;
        at = end;
    }
    emitted
}

#[test]
#[ignore = "benchmark"]
fn bench_property_coalescing() {
    let variants: [(&str, Count); 10] = [
        ("queue_then_dedup", drain_queue_then_dedup),
        ("uncoalesced", drain_uncoalesced),
        ("peekable", count_peekable),
        ("last_key", count_last_key),
        ("chunk_by", count_chunk_by),
        ("windows", count_windows),
        ("vec_dedup_by", count_vec_dedup),
        ("pump_next_result", count_pump_result),
        ("collapse_direct", count_collapse_direct),
        ("property_run_absorbs", count_absorbs),
    ];
    for scale in [16, 1024] {
        let events = property_storm(scale);
        let expected = drain_current(&events);
        harness::bench("coalesce_property", "current", scale, || {
            black_box(drain_current(black_box(&events)));
        });
        for (name, count) in variants {
            assert_eq!(count(&events), expected, "{name} {scale}");
            harness::bench("coalesce_property", name, scale, || {
                black_box(count(black_box(&events)));
            });
        }
    }
}

fn run_key(event: &Event) -> Option<(u8, u32, u32)> {
    match event {
        Event::MotionNotify(e) => Some((0, e.event, e.child)),
        Event::ConfigureRequest(e) => Some((1, e.window, 0)),
        _ => None,
    }
}

fn same_key(a: &Event, b: &Event) -> bool {
    run_key(a).is_some() && run_key(a) == run_key(b)
}

fn key_peekable(events: &[Event]) -> usize {
    let mut source = events.iter().cloned().peekable();
    let mut emitted = 0;
    while let Some(event) = source.next() {
        while source.next_if(|next| same_key(&event, next)).is_some() {}
        black_box(&event);
        emitted += 1;
    }
    emitted
}

fn key_last(events: &[Event]) -> usize {
    let mut last = None;
    let mut emitted = 0;
    for event in events.iter().cloned() {
        let key = run_key(&event);
        emitted += usize::from(key.is_none() || key != last);
        last = key;
        black_box(event);
    }
    emitted
}

fn key_chunk_by(events: &[Event]) -> usize {
    events
        .chunk_by(same_key)
        .map(|run| black_box(run.last().cloned()))
        .count()
}

fn key_windows(events: &[Event]) -> usize {
    usize::from(!events.is_empty())
        + events
            .windows(2)
            .filter(|pair| !same_key(&pair[0], &pair[1]))
            .count()
}

fn key_vec_dedup(events: &[Event]) -> usize {
    let mut kept = events.to_vec();
    kept.dedup_by(|next, previous| same_key(previous, next));
    black_box(kept).len()
}

#[test]
#[ignore = "benchmark"]
fn bench_event_coalescing_variants() {
    let variants: [(&str, Count); 7] = [
        ("peekable", key_peekable),
        ("last_key", key_last),
        ("chunk_by", key_chunk_by),
        ("windows", key_windows),
        ("vec_dedup_by", key_vec_dedup),
        ("pump_next_result", count_pump_result),
        ("collapse_direct", count_collapse_direct),
    ];
    for scale in [16, 1024] {
        for (area, events) in [
            ("coalesce_motion", motion_flood(scale)),
            ("coalesce_configure", configure_storm(scale)),
        ] {
            let expected = drain_current(&events);
            for (name, count) in variants {
                assert_eq!(count(&events), expected, "{area} {name} {scale}");
                harness::bench(area, name, scale, || {
                    black_box(count(black_box(&events)));
                });
            }
        }
    }
}
