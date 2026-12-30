//! Equalizer graph maths, rebuilt on every slider drag.

use std::fmt::Write as _;
use std::hint::black_box;

use crate::BAND_COUNT;
use crate::dsp::{DRY_GAIN, band_biquads, band_gain, preamp_gain};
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

/// One `Props` control: mixer node, 1-based input, gain.
type Row = (&'static str, usize, f64);
type Render = fn(&[Row]) -> String;

fn rows(bands: &[i8; BAND_COUNT], preamp_db: i8) -> Vec<Row> {
    let gains = bands.map(band_gain);
    let flat = preamp_db == 0 && bands.iter().all(|&db| db == 0);
    let dry = if flat { 1.0 } else { DRY_GAIN };
    let mut rows = vec![("pre", 1, preamp_gain(preamp_db))];
    rows.extend((0..8).map(|i| ("s1_sum_0", i + 1, gains[i])));
    rows.extend([
        ("s1_sum_1", 1, 1.0),
        ("s1_sum_1", 2, gains[8]),
        ("s1_sum_1", 3, gains[9]),
        ("s2_sum_0", 1, 1.0),
    ]);
    rows.extend((0..7).map(|i| ("s2_sum_0", i + 2, gains[i])));
    rows.push(("s2_sum_1", 1, 1.0));
    rows.extend((7..10).map(|i| ("s2_sum_1", i - 5, gains[i])));
    rows.extend([("out_0", 1, 1.0), ("out_0", 2, dry)]);
    rows
}

fn control(&(name, input, gain): &Row) -> String {
    format!("\"{name}:Gain {input}\" {gain:.12}")
}

fn wrap(body: &str) -> String {
    format!("{{ params = [ {body} ] }}")
}

fn render_collect_join(rows: &[Row]) -> String {
    wrap(&rows.iter().map(control).collect::<Vec<_>>().join(" "))
}

fn render_write(rows: &[Row]) -> String {
    let mut out = String::from("{ params = [");
    for (name, input, gain) in rows {
        let _ = write!(out, " \"{name}:Gain {input}\" {gain:.12}");
    }
    out.push_str(" ] }");
    out
}

fn render_presized(rows: &[Row]) -> String {
    let mut out = String::with_capacity(32 * rows.len() + 20);
    out.push_str("{ params = [ ");
    for (at, (name, input, gain)) in rows.iter().enumerate() {
        if at > 0 {
            out.push(' ');
        }
        let _ = write!(out, "\"{name}:Gain {input}\" {gain:.12}");
    }
    out.push_str(" ] }");
    out
}

fn render_fold(rows: &[Row]) -> String {
    let body = rows.iter().fold(String::new(), |mut body, row| {
        if !body.is_empty() {
            body.push(' ');
        }
        body + &control(row)
    });
    wrap(&body)
}

fn render_display(rows: &[Row]) -> String {
    struct Params<'a>(&'a [Row]);
    impl std::fmt::Display for Params<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("{ params = [")?;
            for (name, input, gain) in self.0 {
                write!(f, " \"{name}:Gain {input}\" {gain:.12}")?;
            }
            f.write_str(" ] }")
        }
    }
    Params(rows).to_string()
}

fn render_cached_numbers(rows: &[Row]) -> String {
    let mut cache: Vec<(u64, String)> = Vec::new();
    let mut out = String::from("{ params = [");
    for &(name, input, gain) in rows {
        let bits = gain.to_bits();
        let at = cache
            .iter()
            .position(|(seen, _)| *seen == bits)
            .unwrap_or_else(|| {
                cache.push((bits, format!("{gain:.12}")));
                cache.len() - 1
            });
        let _ = write!(out, " \"{name}:Gain {input}\" {}", cache[at].1);
    }
    out.push_str(" ] }");
    out
}

fn render_push_parts(rows: &[Row]) -> String {
    const DIGITS: [&str; 9] = ["0", "1", "2", "3", "4", "5", "6", "7", "8"];
    let mut out = String::from("{ params = [");
    for &(name, input, gain) in rows {
        out.push_str(" \"");
        out.push_str(name);
        out.push_str(":Gain ");
        out.push_str(DIGITS[input]);
        out.push_str("\" ");
        let _ = write!(out, "{gain:.12}");
    }
    out.push_str(" ] }");
    out
}

fn render_concat(rows: &[Row]) -> String {
    let mut parts = vec!["{ params = [".to_owned()];
    parts.extend(rows.iter().map(|row| format!(" {}", control(row))));
    parts.push(" ] }".to_owned());
    parts.concat()
}

fn render_reverse(rows: &[Row]) -> String {
    let mut parts: Vec<String> = rows.iter().rev().map(control).collect();
    parts.reverse();
    wrap(&parts.join(" "))
}

fn render_bytes(rows: &[Row]) -> String {
    use std::io::Write as _;
    let mut out = b"{ params = [".to_vec();
    for (name, input, gain) in rows {
        let _ = write!(out, " \"{name}:Gain {input}\" {gain:.12}");
    }
    out.extend_from_slice(b" ] }");
    String::from_utf8(out).unwrap_or_default()
}

const RENDERS: [(&str, Render); 10] = [
    ("collect_join", render_collect_join),
    ("write", render_write),
    ("presized", render_presized),
    ("fold", render_fold),
    ("display", render_display),
    ("cached_numbers", render_cached_numbers),
    ("push_parts", render_push_parts),
    ("concat", render_concat),
    ("reverse", render_reverse),
    ("bytes", render_bytes),
];

#[test]
#[ignore = "benchmark"]
fn bench_equalizer_params_variants() {
    let cases: [([i8; BAND_COUNT], i8); 4] = [
        ([6, 4, 2, 0, -2, -4, 0, 3, 5, 7], -3),
        ([0; BAND_COUNT], 0),
        ([0; BAND_COUNT], 5),
        ([20, -20, 20, -20, 1, -1, 0, 0, 9, -9], 20),
    ];
    for (bands, preamp) in cases {
        let current = filter_chain_params(&bands, preamp, 48_000.0);
        for (name, render) in RENDERS {
            assert_eq!(render(&rows(&bands, preamp)), current, "{name}");
        }
    }
    let (bands, preamp) = cases[0];
    for (name, render) in RENDERS {
        harness::bench("equalizer_params", name, 1, || {
            black_box(render(&rows(black_box(&bands), preamp)));
        });
    }
}
