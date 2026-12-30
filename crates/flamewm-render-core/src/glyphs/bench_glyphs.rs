//! Benchmarks for text shaping and glyph mask composition. Run with `scripts/bench-areas`.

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
    }
}
