//! Benchmarks for line breaking and its cache. Run with `scripts/bench-areas`.

use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_text_layout() {
    for words in [3_usize, 40, 600] {
        let text = "window manager settings "
            .split_whitespace()
            .cycle()
            .take(words)
            .collect::<Vec<_>>()
            .join(" ");
        let run = |wrap| layout_text(black_box(&text), 13.0, 320.0, wrap, false);
        harness::bench("text_layout", "current_cached_wrap", words, || {
            black_box(run(TextWrap::Wrap));
        });
        harness::bench("text_layout", "uncached_wrap", words, || {
            black_box(layout_styled_uncached(
                None,
                black_box(&text),
                13.0,
                REGULAR_WEIGHT,
                320.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            ));
        });
        harness::bench("text_layout", "uncached_break_anywhere", words, || {
            black_box(layout_styled_uncached(
                None,
                black_box(&text),
                13.0,
                REGULAR_WEIGHT,
                320.0,
                TextWrap::Wrap,
                true,
                TextOverflow::Clip,
            ));
        });
        harness::bench("text_layout", "uncached_ellipsis", words, || {
            black_box(layout_styled_uncached(
                None,
                black_box(&text),
                13.0,
                REGULAR_WEIGHT,
                320.0,
                TextWrap::NoWrap,
                false,
                TextOverflow::Ellipsis,
            ));
        });
        let fixed =
            |text: &str, _: Option<&str>, size: f32, _: u16| text.len() as f32 * size * 0.55;
        harness::bench("text_layout", "uncached_fixed_advance", words, || {
            with_measure(&fixed, || {
                black_box(layout_styled_uncached(
                    None,
                    black_box(&text),
                    13.0,
                    REGULAR_WEIGHT,
                    320.0,
                    TextWrap::Wrap,
                    false,
                    TextOverflow::Clip,
                ));
            });
        });
    }
}
