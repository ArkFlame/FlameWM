//! Benchmarks for the blend and backdrop kernels. Run with `scripts/bench-areas`.

use super::*;
use crate::soft::SoftPixels;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// Coverage shaped like text: long empty runs, solid cores and antialiased edges.
fn glyph_mask(pixels: usize) -> Vec<u8> {
    (0..pixels)
        .map(|i| match i % 11 {
            0..=5 => 0,
            6 => 80,
            7 | 8 => 255,
            9 => 170,
            _ => 0,
        })
        .collect()
}

/// Premultiplied source with `translucent` in every four pixels, the rest opaque.
fn image_source(pixels: usize, translucent: usize) -> Vec<u8> {
    (0..pixels)
        .flat_map(|i| {
            if i % 4 < translucent {
                [40, 50, 60, 128]
            } else {
                [120, 130, 140, 255]
            }
        })
        .collect()
}

fn mask_float(dst: &mut [u8], mask: &[u8], color: [u8; 4]) {
    for (pixel, &coverage) in dst.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
        let a = f32::from(color[3]) * f32::from(coverage) / 65025.0;
        for c in 0..3 {
            pixel[c] = (f32::from(color[c]) * a + f32::from(pixel[c]) * (1.0 - a)).round() as u8;
        }
        pixel[3] = (a * 255.0 + f32::from(pixel[3]) * (1.0 - a)).round() as u8;
    }
}

fn mask_skip_zero_words(dst: &mut [u8], mask: &[u8], color: [u8; 4], lut: &[u8; 256]) {
    let (words, rest) = mask.as_chunks::<8>();
    for (index, word) in words.iter().enumerate() {
        if u64::from_ne_bytes(*word) != 0 {
            let at = index * 32;
            blend_mask_span_with(&mut dst[at..at + 32], word, color, Some(lut));
        }
    }
    let at = words.len() * 32;
    blend_mask_span_with(&mut dst[at..], rest, color, Some(lut));
}

/// Two channels per 32-bit word, the `R_B` / `G_A` split used by software compositors.
fn mask_swar(dst: &mut [u8], mask: &[u8], color: [u8; 4]) {
    let src = u32::from_le_bytes([color[0], color[1], color[2], 255]);
    for (pixel, &coverage) in dst.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
        let a = div255(u32::from(color[3]) * u32::from(coverage));
        if a == 0 {
            continue;
        }
        let d = u32::from_le_bytes(*pixel);
        let lane = |s: u32, d: u32| {
            let t = (s & 0x00ff_00ff) * a + (d & 0x00ff_00ff) * (255 - a) + 0x0080_0080;
            ((t + ((t >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
        };
        *pixel = (lane(src, d) | (lane(src >> 8, d >> 8) << 8)).to_le_bytes();
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blend_mask() {
    let color = [230, 235, 240, 255];
    let lut = mask_alpha_lut(color);
    for pixels in [192_usize, 800 * 20, 1920 * 1080] {
        let mask = glyph_mask(pixels);
        let mut dst = vec![40u8; pixels * 4];
        harness::bench("blend_mask", "current_lut", pixels, || {
            blend_mask_span_with(&mut dst, black_box(&mask), color, Some(&lut));
        });
        harness::bench("blend_mask", "inline_div255", pixels, || {
            blend_mask_span_with(&mut dst, black_box(&mask), color, None);
        });
        harness::bench("blend_mask", "float", pixels, || {
            mask_float(&mut dst, black_box(&mask), color);
        });
        harness::bench("blend_mask", "skip_zero_words", pixels, || {
            mask_skip_zero_words(&mut dst, black_box(&mask), color, &lut);
        });
        harness::bench("blend_mask", "swar", pixels, || {
            mask_swar(&mut dst, black_box(&mask), color);
        });
        black_box(&dst);
    }
}

fn image_opaque_runs(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst.chunks_mut(64).zip(src.chunks(64)) {
        if s.iter().skip(3).step_by(4).all(|&a| a == 255) {
            d.copy_from_slice(s);
        } else {
            blend_image_span(d, s);
        }
    }
}

fn image_swar(dst: &mut [u8], src: &[u8]) {
    for (pixel, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let inverse = 255 - u32::from(s[3]);
        let d = u32::from_le_bytes(*pixel);
        let lane = |d: u32| {
            let t = (d & 0x00ff_00ff) * inverse + 0x0080_0080;
            ((t + ((t >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
        };
        let under = lane(d) | (lane(d >> 8) << 8);
        *pixel = under.wrapping_add(u32::from_le_bytes(*s)).to_le_bytes();
    }
}

type Blend = fn(&mut [u8], &[u8]);

/// Exact `round(value / 255)` for `value <= 255 * 255`.
fn round255(value: u32) -> u32 {
    let t = value + 128;
    (t + (t >> 8)) >> 8
}

fn image_scalar(dst: &mut [u8], src: &[u8]) {
    for (pixel, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let inverse = 255 - u32::from(s[3]);
        for c in 0..4 {
            pixel[c] = s[c] + round255(u32::from(pixel[c]) * inverse) as u8;
        }
    }
}

fn image_float(dst: &mut [u8], src: &[u8]) {
    for (pixel, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let inverse = f32::from(255 - s[3]);
        for c in 0..4 {
            pixel[c] = s[c] + (f32::from(pixel[c]) * inverse / 255.0).round() as u8;
        }
    }
}

fn image_lut(dst: &mut [u8], src: &[u8]) {
    static TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        (0..=255_u32)
            .flat_map(|inverse| (0..=255_u32).map(move |d| round255(d * inverse) as u8))
            .collect()
    });
    let table: &[u8] = &TABLE;
    for (pixel, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let row = &table[usize::from(255 - s[3]) * 256..][..256];
        for c in 0..4 {
            pixel[c] = s[c] + row[usize::from(pixel[c])];
        }
    }
}

/// All four channels of one pixel in the 16-bit lanes of one `u64`.
fn image_u64_lanes(dst: &mut [u8], src: &[u8]) {
    const LANES: u64 = 0x00ff_00ff_00ff_00ff;
    for (pixel, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let d = u64::from(u32::from_le_bytes(*pixel));
        let spread = (d | (d << 24)) & LANES;
        let t = spread * u64::from(255 - s[3]) + 0x0080_0080_0080_0080;
        let t = ((t + ((t >> 8) & LANES)) >> 8) & LANES;
        let under = (t | (t >> 24)) as u32;
        *pixel = under.wrapping_add(u32::from_le_bytes(*s)).to_le_bytes();
    }
}

fn image_alpha_branches(dst: &mut [u8], src: &[u8]) {
    for (pixel, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        match s[3] {
            0 => {}
            255 => *pixel = *s,
            _ => blend_image_span(pixel, s),
        }
    }
}

/// Whole runs of transparent, opaque or translucent pixels.
fn image_alpha_runs(dst: &mut [u8], src: &[u8]) {
    let class = |alpha: u8| match alpha {
        0 => 0_u8,
        255 => 2,
        _ => 1,
    };
    let pixels = src.as_chunks::<4>().0;
    let mut start = 0;
    while start < pixels.len() {
        let kind = class(pixels[start][3]);
        let end = pixels[start..]
            .iter()
            .position(|p| class(p[3]) != kind)
            .map_or(pixels.len(), |n| start + n);
        let (from, to) = (start * 4, end * 4);
        match kind {
            0 => {}
            2 => dst[from..to].copy_from_slice(&src[from..to]),
            _ => blend_image_span(&mut dst[from..to], &src[from..to]),
        }
        start = end;
    }
}

/// Eight pixels at a time with the inverse alpha widened first, for the auto-vectorizer.
fn image_chunk32(dst: &mut [u8], src: &[u8]) {
    let (blocks, rest) = dst.as_chunks_mut::<32>();
    let (source, source_rest) = src.as_chunks::<32>();
    for (out, s) in blocks.iter_mut().zip(source) {
        let inverse: [u16; 32] = std::array::from_fn(|i| u16::from(255 - s[i | 3]));
        for i in 0..32 {
            let t = u16::from(out[i]) * inverse[i] + 128;
            out[i] = s[i] + ((t + (t >> 8)) >> 8) as u8;
        }
    }
    blend_image_span(rest, source_rest);
}

fn image_threads4(dst: &mut [u8], src: &[u8]) {
    let part = (dst.len() / 4).div_ceil(4).max(1) * 4;
    std::thread::scope(|scope| {
        for (out, s) in dst.chunks_mut(part).zip(src.chunks(part)) {
            scope.spawn(move || blend_image_span(out, s));
        }
    });
}

/// Valid premultiplied pixels with every alpha class, for checking the variants.
fn premultiplied_noise(pixels: usize) -> Vec<u8> {
    (0..pixels)
        .flat_map(|i| {
            let a = match i % 13 {
                0..=2 => 0,
                3..=6 => 255,
                _ => (i * 37 % 256) as u8,
            };
            let channel = |k: usize| (i * k % (usize::from(a) + 1)) as u8;
            [channel(7), channel(11), channel(29), a]
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_blend_image() {
    let variants: [(&str, Blend); 12] = [
        ("current", blend_image_span),
        ("per_pixel_lanes", blend_image_pixels),
        ("scalar_round255", image_scalar),
        ("float", image_float),
        ("lut64k", image_lut),
        ("swar", image_swar),
        ("u64_lanes", image_u64_lanes),
        ("alpha_branches", image_alpha_branches),
        ("alpha_runs", image_alpha_runs),
        ("opaque_runs", image_opaque_runs),
        ("chunk32_autovec", image_chunk32),
        ("threads4", image_threads4),
    ];
    let check = premultiplied_noise(1027);
    let below: Vec<u8> = (0..check.len()).map(|i| (i * 31 % 256) as u8).collect();
    let mut expected = below.clone();
    blend_image_span(&mut expected, &check);
    for (name, blend) in variants {
        let mut got = below.clone();
        blend(&mut got, &check);
        assert_eq!(got, expected, "{name}");
    }
    for pixels in [64 * 64_usize, 640 * 480, 1920 * 1080] {
        for (mix, translucent) in [("opaque", 0), ("mixed", 1), ("translucent", 4)] {
            let src = image_source(pixels, translucent);
            let mut dst = vec![40u8; pixels * 4];
            let area = format!("blend_image_{mix}");
            for (name, blend) in variants {
                harness::bench(&area, name, pixels, || {
                    blend(&mut dst, black_box(&src));
                    black_box(&mut dst);
                });
            }
            if translucent == 0 {
                harness::bench(&area, "memcpy_bound", pixels, || {
                    dst.copy_from_slice(black_box(&src));
                });
            }
            black_box(&dst);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_write_back() {
    for side in [128_u32, 600, 1400] {
        let node = (0, 0, side, side);
        let region = vec![90u8; (side * side * 4) as usize];
        let mut frame = vec![10u8; region.len()];
        let stride = side as usize * 4;
        harness::bench("backdrop_write", "current_row_span", side as usize, || {
            for row in 0..side as i32 {
                let Some((first, last)) = node_row_span(0, row, side, node, 16) else {
                    continue;
                };
                let from = row as usize * stride + first as usize * 4;
                let to = row as usize * stride + last as usize * 4;
                frame[from..to].copy_from_slice(&region[from..to]);
                for alpha in frame[from + 3..to].iter_mut().step_by(4) {
                    *alpha = 255;
                }
            }
        });
        harness::bench("backdrop_write", "per_pixel_test", side as usize, || {
            for row in 0..side as i32 {
                for col in 0..side as i32 {
                    if inside_node_shape(col, row, black_box(node), 16) {
                        let at = row as usize * stride + col as usize * 4;
                        frame[at..at + 3].copy_from_slice(&region[at..at + 3]);
                        frame[at + 3] = 255;
                    }
                }
            }
        });
        black_box(&frame);
    }
}

/// A menu-like frame: a panel, one row highlight per 32 px and one glyph-run mask per row.
#[test]
#[ignore = "benchmark"]
fn bench_paint_batch() {
    let mask = glyph_mask(160 * 16);
    for (width, height) in [(640_u32, 480_u32), (1920, 1080)] {
        let rect = |x, y, width, height, radius| RoundedRect {
            x,
            y,
            width,
            height,
            radius,
        };
        let mut ops = vec![PixelOp::FillRoundedRect {
            outer: rect(8, 8, 320, height - 16, 12),
            hole: None,
            color: [30, 30, 34, 220],
        }];
        for row in 0..(height - 32) / 32 {
            let y = 16 + row as i32 * 32;
            ops.push(PixelOp::FillRoundedRect {
                outer: rect(16, y, 304, 28, 6),
                hole: None,
                color: [255, 255, 255, 24],
            });
            ops.push(PixelOp::BlendMask {
                x: 48,
                y: y + 6,
                width: 160,
                height: 16,
                mask: &mask,
                color: [240, 240, 240, 255],
            });
        }
        let mut backend = SoftPixels::new();
        let mut frame = vec![50u8; (width * height * 4) as usize];
        let scale = width as usize * height as usize;
        harness::bench("paint_batch", "current_in_place", scale, || {
            let _ = backend.paint(&mut frame, width, height, black_box(&ops));
        });
        let (mut copy, mut region) = (Vec::new(), Vec::new());
        harness::bench("paint_batch", "copied_bounds", scale, || {
            let _ = apply_ops_copied(
                &mut backend,
                &mut frame,
                &mut copy,
                &mut region,
                width,
                height,
                black_box(&ops),
            );
        });
        harness::bench("paint_batch", "full_frame_scratch", scale, || {
            copy.clear();
            copy.extend_from_slice(&frame);
            let _ = apply_ops_to_scratch(
                &mut backend,
                &mut copy,
                &mut region,
                width,
                height,
                black_box(&ops),
            );
            frame.copy_from_slice(&copy);
        });
        black_box(&frame);
    }
}
