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
        layout_memo_variants(&text, words);
    }
}

/// Retention strategies for a wrapped layout, each equal to [`layout_text`].
fn layout_memo_variants(text: &str, words: usize) {
    let make = || layout_text(text, 13.0, 320.0, TextWrap::Wrap, false);
    let want = make();
    let hash: std::collections::HashMap<&str, _> = std::iter::once((text, make())).collect();
    let tree: std::collections::BTreeMap<&str, _> = std::iter::once((text, make())).collect();
    let linear = [(text.to_owned(), make())];
    let last = std::cell::RefCell::new(None);
    let shared = std::sync::Arc::new((*want).clone());
    let hash_memo = || (*hash[black_box(text)]).clone();
    let tree_memo = || (*tree[black_box(text)]).clone();
    let linear_memo = || {
        linear
            .iter()
            .find(|entry| entry.0 == black_box(text))
            .map_or_else(|| (*make()).clone(), |entry| (*entry.1).clone())
    };
    let last_entry = || (**last.borrow_mut().get_or_insert_with(make)).clone();
    let arc_copy = || (*std::sync::Arc::clone(&shared)).clone();
    let variants: [(&str, &dyn Fn() -> TextLayout); 5] = [
        ("hash_memo_deep", &hash_memo),
        ("btree_memo_deep", &tree_memo),
        ("linear_memo_deep", &linear_memo),
        ("last_entry_deep", &last_entry),
        ("arc_retained_deep", &arc_copy),
    ];
    for (name, variant) in variants {
        assert_eq!(variant(), *want, "{name}");
        harness::bench("text_layout", name, words, || {
            black_box(variant());
        });
    }
}
