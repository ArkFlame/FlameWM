//! Clock tick benchmarks: the only periodic panel work while the desktop is idle.

use std::hint::black_box;

use chrono::Local;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_clock_tick() {
    let now = Local::now();
    for (scale, show_seconds) in [(60, false), (1, true)] {
        let display = ClockDisplay {
            show_seconds,
            ..ClockDisplay::default()
        };
        harness::bench("clock_tick", "current_time_only", scale, || {
            black_box(clock_time_text(display, black_box(now)));
        });
        harness::bench("clock_tick", "cached_texts", scale, || {
            with_clock_texts(black_box(now), display, |texts| {
                black_box(texts.time.len());
            });
        });
        harness::bench("clock_tick", "format_all_texts", scale, || {
            black_box(ClockTexts::format(black_box(now), display).time);
        });
        harness::bench("clock_tick", "manual_digits", scale, || {
            use chrono::Timelike as _;
            let now = black_box(now);
            let mut text = String::with_capacity(8);
            for value in [now.hour(), now.minute()] {
                if !text.is_empty() {
                    text.push(':');
                }
                text.push(char::from(b'0' + (value / 10) as u8));
                text.push(char::from(b'0' + (value % 10) as u8));
            }
            black_box(text);
        });
        harness::bench("clock_tick", "local_now", scale, || {
            black_box(Local::now());
        });
    }
}
