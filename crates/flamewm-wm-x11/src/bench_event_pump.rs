//! Benchmarks for event coalescing (`scripts/bench-areas`). Pure in-process.

use std::collections::VecDeque;
use std::hint::black_box;

use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConfigureRequestEvent, MotionNotifyEvent, PropertyNotifyEvent};

use crate::event_pump::WmEventPump;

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
            ("coalesce_property", property_storm(scale)),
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
