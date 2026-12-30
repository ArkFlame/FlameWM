//! Clock tick benchmarks: the only periodic panel work while the desktop is idle.

use std::fmt::Write as _;
use std::hint::black_box;

use chrono::format::{Item, StrftimeItems};
use chrono::{Local, Timelike as _};

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

type Tick = fn(ClockDisplay, DateTime<Local>) -> String;

fn fields(display: ClockDisplay, now: DateTime<Local>) -> ([u32; 3], usize) {
    let count = if display.show_seconds { 3 } else { 2 };
    ([now.hour(), now.minute(), now.second()], count)
}

fn write_display(display: ClockDisplay, now: DateTime<Local>) -> String {
    let mut text = String::with_capacity(8);
    write!(text, "{}", now.format(time_pattern(display))).ok();
    text
}

fn parsed_items(display: ClockDisplay, now: DateTime<Local>) -> String {
    let items: Vec<Item<'static>> = StrftimeItems::new(time_pattern(display)).collect();
    now.format_with_items(items.iter()).to_string()
}

fn naive_time(display: ClockDisplay, now: DateTime<Local>) -> String {
    now.time().format(time_pattern(display)).to_string()
}

fn padded_integers(display: ClockDisplay, now: DateTime<Local>) -> String {
    let ([hour, minute, second], count) = fields(display, now);
    if count == 3 {
        format!("{hour:02}:{minute:02}:{second:02}")
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

fn byte_array(display: ClockDisplay, now: DateTime<Local>) -> String {
    let (values, count) = fields(display, now);
    let mut bytes = *b"00:00:00";
    for (index, value) in values.into_iter().enumerate() {
        bytes[index * 3] += (value / 10) as u8;
        bytes[index * 3 + 1] += (value % 10) as u8;
    }
    String::from_utf8_lossy(&bytes[..count * 3 - 1]).into_owned()
}

fn digit_table(display: ClockDisplay, now: DateTime<Local>) -> String {
    const PAIRS: &str = "000102030405060708091011121314151617181920212223242526272829\
                         303132333435363738394041424344454647484950515253545556575859";
    let (values, count) = fields(display, now);
    values[..count]
        .iter()
        .map(|&value| &PAIRS[value as usize * 2..value as usize * 2 + 2])
        .collect::<Vec<_>>()
        .join(":")
}

#[test]
#[ignore = "benchmark"]
fn bench_clock_tick() {
    let now = Local::now();
    let variants: [(&str, Tick); 6] = [
        ("write_display", write_display),
        ("parsed_items", parsed_items),
        ("naive_time", naive_time),
        ("padded_integers", padded_integers),
        ("byte_array", byte_array),
        ("digit_table", digit_table),
    ];
    for (scale, show_seconds) in [(60, false), (1, true)] {
        let display = ClockDisplay {
            format: ClockFormat::TwentyFour,
            show_seconds,
            ..ClockDisplay::default()
        };
        let expected = clock_time_text(display, now);
        harness::bench("clock_tick", "current_time_only", scale, || {
            black_box(clock_time_text(display, black_box(now)));
        });
        for (name, tick) in variants {
            assert_eq!(tick(display, now), expected, "{name}");
            harness::bench("clock_tick", name, scale, || {
                black_box(tick(display, black_box(now)));
            });
        }
        harness::bench("clock_tick", "cached_texts", scale, || {
            with_clock_texts(black_box(now), display, |texts| {
                black_box(texts.time.len());
            });
        });
        harness::bench("clock_tick", "format_all_texts", scale, || {
            black_box(ClockTexts::format(black_box(now), display).time);
        });
        harness::bench("clock_tick", "manual_digits", scale, || {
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
