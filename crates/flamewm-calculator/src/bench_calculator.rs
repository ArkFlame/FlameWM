//! Launcher calculator, evaluated on every keystroke.
//!
#![allow(clippy::useless_format)] // bench scaffolding

use std::hint::black_box;

use crate::evaluate;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_calculator_keystroke() {
    let long = "1+".repeat(127) + "1";
    for (input, scale) in [("12*(3+4)/7", 10), (long.as_str(), 255)] {
        let expected = evaluate(input);
        assert_eq!(evaluate(input.to_owned().as_str()), expected);
        harness::bench("calculator", "current", scale, || {
            black_box(evaluate(black_box(input))).ok();
        });
        assert_eq!(evaluate(format!("{input}").as_str()), expected);
        harness::bench("calculator", "formatted_input", scale, || {
            black_box(evaluate(black_box(format!("{input}").as_str()))).ok();
        });
        let bytes = input.as_bytes();
        let validated = std::str::from_utf8(bytes).expect("str bytes are valid UTF-8");
        assert_eq!(evaluate(validated), expected);
        harness::bench("calculator", "validated_utf8", scale, || {
            let text = std::str::from_utf8(black_box(bytes)).expect("str bytes are valid UTF-8");
            black_box(evaluate(black_box(text))).ok();
        });

        let prefix_count = input.len().min(32);
        let expected_prefixes = (1..=prefix_count)
            .map(|end| evaluate(&input[..end]))
            .collect::<Vec<_>>();
        assert_eq!(
            (1..=prefix_count)
                .map(|end| evaluate(input[..end].to_owned().as_str()))
                .collect::<Vec<_>>(),
            expected_prefixes
        );
        harness::bench("calculator", "current_typed_prefixes", scale, || {
            for end in 1..=input.len().min(32) {
                black_box(evaluate(black_box(&input[..end]))).ok();
            }
        });
        harness::bench("calculator", "owned_prefixes", scale, || {
            for end in 1..=input.len().min(32) {
                black_box(evaluate(black_box(input[..end].to_owned().as_str()))).ok();
            }
        });

        let char_prefixes = input
            .char_indices()
            .map(|(index, ch)| index + ch.len_utf8())
            .take(32);
        assert_eq!(
            char_prefixes
                .clone()
                .map(|end| evaluate(&input[..end]))
                .collect::<Vec<_>>(),
            expected_prefixes
        );
        harness::bench("calculator", "char_index_prefixes", scale, || {
            for end in input
                .char_indices()
                .map(|(index, ch)| index + ch.len_utf8())
                .take(32)
            {
                black_box(evaluate(black_box(&input[..end]))).ok();
            }
        });

        let char_prefixes = input
            .char_indices()
            .map(|(index, ch)| index + ch.len_utf8())
            .take(32);
        assert_eq!(
            char_prefixes
                .clone()
                .map(|end| evaluate(input[..end].to_owned().as_str()))
                .collect::<Vec<_>>(),
            expected_prefixes
        );
        harness::bench("calculator", "owned_char_prefixes", scale, || {
            for end in input
                .char_indices()
                .map(|(index, ch)| index + ch.len_utf8())
                .take(32)
            {
                black_box(evaluate(black_box(input[..end].to_owned().as_str()))).ok();
            }
        });

        let char_prefixes = input
            .chars()
            .scan(0, |end, ch| {
                *end += ch.len_utf8();
                Some(*end)
            })
            .take(32);
        assert_eq!(
            char_prefixes
                .clone()
                .map(|end| evaluate(&input[..end]))
                .collect::<Vec<_>>(),
            expected_prefixes
        );
        harness::bench("calculator", "scanned_prefixes", scale, || {
            for end in input
                .chars()
                .scan(0, |end, ch| {
                    *end += ch.len_utf8();
                    Some(*end)
                })
                .take(32)
            {
                black_box(evaluate(black_box(&input[..end]))).ok();
            }
        });

        let prefix_bytes = input.as_bytes();
        let byte_prefix_ends = input
            .char_indices()
            .map(|(index, ch)| index + ch.len_utf8())
            .take(prefix_count);
        assert_eq!(
            byte_prefix_ends
                .clone()
                .map(|end| evaluate(std::str::from_utf8(&prefix_bytes[..end]).unwrap()))
                .collect::<Vec<_>>(),
            expected_prefixes
        );
        harness::bench("calculator", "validated_byte_prefixes", scale, || {
            for end in input
                .char_indices()
                .map(|(index, ch)| index + ch.len_utf8())
                .take(prefix_count)
            {
                let prefix = std::str::from_utf8(black_box(&prefix_bytes[..end]))
                    .expect("char boundary is valid UTF-8");
                black_box(evaluate(black_box(prefix))).ok();
            }
        });

        let mut prefixes = Vec::with_capacity(prefix_count);
        for end in input
            .char_indices()
            .map(|(index, ch)| index + ch.len_utf8())
            .take(prefix_count)
        {
            prefixes.push(evaluate(&input[..end]));
        }
        assert_eq!(prefixes, expected_prefixes);
        harness::bench("calculator", "collected_prefixes", scale, || {
            let results = input
                .char_indices()
                .map(|(index, ch)| index + ch.len_utf8())
                .take(prefix_count)
                .map(|end| evaluate(black_box(&input[..end])))
                .collect::<Vec<_>>();
            black_box(results);
        });
    }
}
