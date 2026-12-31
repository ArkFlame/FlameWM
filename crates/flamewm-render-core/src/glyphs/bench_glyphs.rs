//! Benchmarks for text shaping and glyph mask composition. Run with `scripts/bench-areas`.
//!
#![allow(clippy::type_complexity)] // bench scaffolding

use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SIZE: f32 = 13.0;

fn line(chars: usize) -> String {
    "flamewm terminal $ ls -la AVATAR To. "
        .chars()
        .cycle()
        .take(chars)
        .collect()
}

/// Ways of producing the coverage bytes of an already composed line.
fn mask_variants(reference: &TextMask, chars: usize) {
    let want = &reference.coverage;
    let width = (reference.width as usize).max(1);
    let shared: Arc<[u8]> = want.as_slice().into();
    let mut runs: Vec<(u8, usize)> = Vec::new();
    for &value in want {
        match runs.last_mut() {
            Some((last, length)) if *last == value => *length += 1,
            _ => runs.push((value, 1)),
        }
    }
    let inked: Vec<(usize, u8)> = want
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, value)| value != 0)
        .collect();
    let mut spans: Vec<(usize, &[u8])> = Vec::new();
    for (row, line) in want.chunks(width).enumerate() {
        if let Some(first) = line.iter().position(|&v| v != 0) {
            let last = line.iter().rposition(|&v| v != 0).unwrap_or(first);
            spans.push((row * width + first, &line[first..=last]));
        }
    }
    let memo: std::collections::HashMap<usize, Vec<u8>> =
        std::iter::once((chars, want.clone())).collect();
    let clone_vec = |out: &mut Vec<u8>| *out = want.clone();
    let from_shared = |out: &mut Vec<u8>| {
        out.clear();
        out.extend_from_slice(&Arc::clone(&shared));
    };
    let memo_lookup = |out: &mut Vec<u8>| {
        out.clear();
        if let Some(found) = memo.get(&black_box(chars)) {
            out.extend_from_slice(found);
        }
    };
    let row_copies = |out: &mut Vec<u8>| {
        out.resize(want.len(), 0);
        for (to, from) in out.chunks_mut(width).zip(want.chunks(width)) {
            to.copy_from_slice(from);
        }
    };
    let run_length = |out: &mut Vec<u8>| {
        out.clear();
        for &(value, length) in &runs {
            out.resize(out.len() + length, value);
        }
    };
    let sparse_scatter = |out: &mut Vec<u8>| {
        out.clear();
        out.resize(want.len(), 0);
        for &(at, value) in &inked {
            out[at] = value;
        }
    };
    let row_spans = |out: &mut Vec<u8>| {
        out.clear();
        out.resize(want.len(), 0);
        for &(at, span) in &spans {
            out[at..at + span.len()].copy_from_slice(span);
        }
    };
    let variants: [(&str, &dyn Fn(&mut Vec<u8>)); 7] = [
        ("retained_clone", &clone_vec),
        ("arc_shared_copy", &from_shared),
        ("hash_memo_copy", &memo_lookup),
        ("retained_row_copies", &row_copies),
        ("run_length_decode", &run_length),
        ("sparse_scatter", &sparse_scatter),
        ("inked_row_spans", &row_spans),
    ];
    for (name, variant) in variants {
        let mut out = Vec::new();
        variant(&mut out);
        assert!(&out == want, "{name}");
        harness::bench("text_mask", name, chars, || {
            variant(&mut out);
            black_box(&out);
        });
    }
}

/// Measured widths served from the live shaper and from several cache shapes.
fn measure_variants(style: &TextStyle, text: &str, chars: usize) {
    let want = style.advance_width(text);
    let caret_last = || {
        style
            .caret_positions(black_box(text))
            .and_then(|carets| carets.last().copied())
    };
    let shape_direct = || {
        with_run(style, |run| match run.shape(black_box(text)) {
            Some(shaped) => shaped.origins.last().copied().unwrap_or_default(),
            None => walk_origins(text, run, |_, _| {}),
        })
    };
    let hash: std::collections::HashMap<&str, Option<f32>> =
        std::iter::once((text, want)).collect();
    let tree: std::collections::BTreeMap<&str, Option<f32>> =
        std::iter::once((text, want)).collect();
    let hash_memo = || hash.get(black_box(text)).copied().flatten();
    let tree_memo = || tree.get(black_box(text)).copied().flatten();
    let last = std::cell::RefCell::new((String::new(), None));
    let last_entry = || {
        let mut slot = last.borrow_mut();
        if slot.0 != black_box(text) {
            *slot = (text.to_owned(), style.advance_width(text));
        }
        slot.1
    };
    let mutex = std::sync::Mutex::new(std::collections::HashMap::<String, Option<f32>>::new());
    let mutex_memo = || -> Option<f32> {
        let mut map = mutex.lock().ok()?;
        if let Some(&found) = map.get(black_box(text)) {
            return found;
        }
        let width = style.advance_width(text);
        map.insert(text.to_owned(), width);
        width
    };
    let once = std::sync::OnceLock::new();
    let once_lock = || *once.get_or_init(|| style.advance_width(text));
    let variants: [(&str, &dyn Fn() -> Option<f32>); 7] = [
        ("caret_positions_last", &caret_last),
        ("shape_direct", &shape_direct),
        ("hash_memo", &hash_memo),
        ("btree_memo", &tree_memo),
        ("last_entry_cache", &last_entry),
        ("mutex_memo", &mutex_memo),
        ("once_lock", &once_lock),
    ];
    for (name, variant) in variants {
        assert_eq!(variant(), want, "{name}");
        harness::bench("text_measure", name, chars, || {
            black_box(variant());
        });
    }
}

/// Nearest-caret searches over prebuilt carets; the first of equally near carets wins.
fn caret_variants(style: &TextStyle, text: &str, carets: &[f32], end: f32, chars: usize) {
    let fold_best = |x: f32| {
        carets
            .iter()
            .enumerate()
            .fold((0, f32::INFINITY), |best, (index, &pen)| {
                let distance = (pen - x).abs();
                if distance < best.1 {
                    (index, distance)
                } else {
                    best
                }
            })
            .0
    };
    let reverse_scan = |x: f32| {
        let mut best = (0, f32::INFINITY);
        for (index, &pen) in carets.iter().enumerate().rev() {
            let distance = (pen - x).abs();
            if distance <= best.1 {
                best = (index, distance);
            }
        }
        best.0
    };
    let bits_key = |x: f32| {
        (0..carets.len())
            .min_by_key(|&index| (carets[index] - x).abs().to_bits())
            .unwrap_or(0)
    };
    let two_pass = |x: f32| {
        let nearest = carets
            .iter()
            .map(|&pen| (pen - x).abs())
            .fold(f32::INFINITY, f32::min);
        carets
            .iter()
            .position(|&pen| (pen - x).abs() == nearest)
            .unwrap_or(0)
    };
    let chunked = |x: f32| {
        carets
            .chunks(16)
            .enumerate()
            .filter_map(|(chunk, part)| {
                part.iter()
                    .enumerate()
                    .map(|(at, &pen)| (chunk * 16 + at, (pen - x).abs()))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |found| found.0)
    };
    let monotone = carets.windows(2).all(|pair| pair[0] <= pair[1]);
    let bisect = |x: f32| {
        if !monotone {
            return fold_best(x);
        }
        let after = carets.partition_point(|&pen| pen < x);
        if after == 0 {
            return 0;
        }
        let below = carets[after - 1];
        if after < carets.len() && (carets[after] - x).abs() < (below - x).abs() {
            after
        } else {
            carets.partition_point(|&pen| pen < below)
        }
    };
    let distance_table = |x: f32| {
        let distances: Vec<f32> = carets.iter().map(|&pen| (pen - x).abs()).collect();
        let mut best = 0;
        for index in 1..distances.len() {
            if distances[index] < distances[best] {
                best = index;
            }
        }
        best
    };
    let variants: [(&str, &dyn Fn(f32) -> usize); 7] = [
        ("fold_prebuilt", &fold_best),
        ("reverse_scan", &reverse_scan),
        ("min_by_bits", &bits_key),
        ("two_pass", &two_pass),
        ("chunked_min", &chunked),
        ("monotone_bisect", &bisect),
        ("distance_table", &distance_table),
    ];
    for (name, variant) in variants {
        for x in [-5.0, 0.0, 3.0, end * 0.5, end, end * 4.0] {
            assert_eq!(Some(variant(x)), style.char_index_at(text, x), "{name} {x}");
        }
        harness::bench("caret_hit", name, chars, || {
            black_box(variant(black_box(end)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_text_mask() {
    let Some(style) = TextStyle::new(SIZE, 1.0, None) else {
        return;
    };
    for chars in [8_usize, 80, 400] {
        let text = line(chars);
        // No usable font on this host: nothing to measure.
        if style.text_mask(&text, 0.0, 20.0).is_none() {
            return;
        }
        harness::bench("text_mask", "current_cached", chars, || {
            if let Some(mask) = style.text_mask(black_box(&text), 0.0, 20.0) {
                reclaim_coverage(mask.coverage);
            }
        });
        let mut coverage = Vec::new();
        harness::bench("text_mask", "compose_from_glyph_cache", chars, || {
            with_run(&style, |run| {
                let shaped = run.shape(&text);
                let origins = shaped.as_ref().map(|shaped| shaped.origins.as_slice());
                black_box(compose_mask(&mut coverage, &text, origins, run));
            });
        });
        harness::bench("text_mask", "compose_one_glyph_pass", chars, || {
            with_run(&style, |run| {
                let Some(shaped) = run.shape(&text) else {
                    return;
                };
                let glyphs: Vec<(i32, Arc<GlyphMask>)> = text
                    .chars()
                    .zip(shaped.origins.iter())
                    .filter(|(c, _)| !c.is_whitespace())
                    .map(|(c, &origin)| (origin.round() as i32, run.glyph(c)))
                    .collect();
                let left = glyphs.iter().map(|(o, g)| o + g.left).min().unwrap_or(0);
                let right = glyphs
                    .iter()
                    .map(|(o, g)| o + g.left + g.width as i32)
                    .max()
                    .unwrap_or(0);
                let top = glyphs.iter().map(|(_, g)| -g.top).min().unwrap_or(0);
                let bottom = glyphs
                    .iter()
                    .map(|(_, g)| g.height as i32 - g.top)
                    .max()
                    .unwrap_or(0);
                let width = (right - left).max(0) as usize;
                coverage.clear();
                coverage.resize(width * (bottom - top).max(0) as usize, 0);
                for (origin, glyph) in &glyphs {
                    if glyph.width == 0 {
                        continue;
                    }
                    let x = (origin + glyph.left - left) as usize;
                    let y = (-glyph.top - top) as usize;
                    for (row, src) in glyph.coverage.chunks_exact(glyph.width).enumerate() {
                        let at = (y + row) * width + x;
                        coverage[at..at + glyph.width].copy_from_slice(src);
                    }
                }
                black_box(&coverage);
            });
        });
        let Some(reference) = style.text_mask(&text, 0.0, 20.0) else {
            return;
        };
        mask_variants(&reference, chars);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_text_measure() {
    let Some(style) = TextStyle::new(SIZE, 1.0, None) else {
        return;
    };
    for chars in [8_usize, 80, 2000] {
        let text = line(chars);
        if style.advance_width(&text).is_none() {
            return;
        }
        harness::bench("text_measure", "current_shape_cache", chars, || {
            black_box(style.advance_width(black_box(&text)));
        });
        harness::bench("text_measure", "walk_advance_cache", chars, || {
            with_run(&style, |run| {
                black_box(walk_origins(black_box(&text), run, |_, _| {}));
            });
        });
        harness::bench("text_measure", "walk_no_kerning", chars, || {
            with_run(&style, |run| {
                black_box(text.chars().map(|c| run.advance(c)).sum::<f32>());
            });
        });
        let end = (chars as f32) * 4.0;
        harness::bench("caret_hit", "current_linear", chars, || {
            black_box(style.char_index_at(&text, black_box(end)));
        });
        let Some(carets) = style.caret_positions(&text) else {
            return;
        };
        harness::bench("caret_hit", "binary_search_prebuilt", chars, || {
            black_box(carets.partition_point(|&pen| pen < black_box(end)));
        });
        harness::bench("caret_hit", "linear_prebuilt", chars, || {
            let x = black_box(end);
            black_box(
                carets
                    .iter()
                    .enumerate()
                    .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())),
            );
        });
        measure_variants(&style, &text, chars);
        caret_variants(&style, &text, &carets, end, chars);
    }
}
