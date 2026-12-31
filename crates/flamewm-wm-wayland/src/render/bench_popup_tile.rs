//! Hover popup backdrop tile: the CPU work of one cache miss, per rounding and packing variant.
#![allow(clippy::chunks_exact_to_as_chunks)] // test and bench scaffolding

use std::hint::black_box;

use super::round_popup_rgba;
use crate::render::titlebar::{opaque_argb_bytes, premultiplied_argb_bytes};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// The former whole-tile pass, kept as the baseline and the pixel reference.
fn round_full_scan(rgba: &mut [u8], width: usize, height: usize, radius: u32) {
    let (w, h) = (width as f32, height as f32);
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    if radius == 0 {
        return;
    }
    for (index, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (lx, ly) = ((index % width) as f32 + 0.5, (index / width) as f32 + 0.5);
        let (cx, cy) = (lx.clamp(r, w - r), ly.clamp(r, h - r));
        let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
        let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
        if coverage < 1.0 {
            px[3] = (f32::from(px[3]) * coverage).round() as u8;
        }
    }
}

fn tile(width: usize, height: usize) -> Vec<u8> {
    (0..width * height)
        .flat_map(|i| [(i % 251) as u8, (i % 241) as u8, (i % 239) as u8, 255])
        .collect()
}

#[test]
fn corner_rounding_matches_the_full_scan() {
    for (w, h) in [(1, 1), (2, 1), (7, 3), (9, 9), (31, 16), (375, 38)] {
        for radius in [0, 1, 4, 8, 13, 200] {
            let (mut got, mut want) = (tile(w, h), tile(w, h));
            round_popup_rgba(&mut got, w, h, radius);
            round_full_scan(&mut want, w, h, radius);
            assert_eq!(got, want, "{w}x{h} r{radius}");
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_popup_tile() {
    // Taskbar tip and an eight-card dock preview, both at 125%.
    for (name, w, h, radius) in [("tip", 375, 38, 10_u32), ("preview", 400, 530, 10)] {
        let source = tile(w, h);
        let area = format!("popup_tile_{name}");
        miss_variants(&area, &source, w, h, radius);
    }
}

type Miss<'a> = Box<dyn FnMut() -> Vec<u8> + 'a>;

/// Indices of the pixels in the four `n` x `n` corner squares.
fn corners(w: usize, h: usize, n: usize) -> impl Iterator<Item = usize> {
    (0..n.min(h))
        .chain(h.saturating_sub(n).max(n)..h)
        .flat_map(move |y| {
            (0..n.min(w))
                .chain(w.saturating_sub(n).max(n)..w)
                .map(move |x| y * w + x)
        })
}

fn coverage(index: usize, w: usize, h: usize, radius: u32) -> f32 {
    let (fw, fh) = (w as f32, h as f32);
    let r = (radius as f32).min(fw / 2.0).min(fh / 2.0);
    let (lx, ly) = ((index % w) as f32 + 0.5, (index / w) as f32 + 0.5);
    let (cx, cy) = (lx.clamp(r, fw - r), ly.clamp(r, fh - r));
    let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
    (r + 0.5 - dist).clamp(0.0, 1.0)
}

fn premultiply(px: &[u8], alpha: u8) -> [u8; 4] {
    let scale = |c: u8| ((u32::from(c) * u32::from(alpha) + 127) / 255) as u8;
    [scale(px[2]), scale(px[1]), scale(px[0]), alpha]
}

fn rounded_alpha(alpha: u8, coverage: f32) -> u8 {
    (f32::from(alpha) * coverage).round() as u8
}

/// One cache miss (round the corners, premultiply to ARGB) in every variant. The source tile is
/// opaque, as the desktop capture is.
fn miss_variants(area: &str, source: &[u8], w: usize, h: usize, radius: u32) {
    let n = radius as usize;
    let table: Vec<(usize, f32)> = corners(w, h, n)
        .map(|i| (i, coverage(i, w, h, radius)))
        .filter(|&(_, c)| c < 1.0)
        .collect();
    let table = &table;
    let lut: Vec<u8> = (0..=u16::MAX)
        .map(|i| ((u32::from(i >> 8) * u32::from(i & 255) + 127) / 255).min(255) as u8)
        .collect();
    let lut = &lut;
    // Corner pixels of an already swizzled opaque buffer, redone with their coverage.
    let patch = move |out: &mut [u8]| {
        for &(i, c) in table {
            let at = i * 4;
            let px = &source[at..at + 4];
            out[at..at + 4].copy_from_slice(&premultiply(px, rounded_alpha(px[3], c)));
        }
    };
    let mut variants: Vec<(&str, Miss<'_>)> = vec![
        ("current", {
            let mut work = source.to_vec();
            Box::new(move || {
                work.copy_from_slice(source);
                round_popup_rgba(&mut work, w, h, radius);
                premultiplied_argb_bytes(&work)
            })
        }),
        ("full_scan_round", {
            let mut work = source.to_vec();
            Box::new(move || {
                work.copy_from_slice(source);
                round_full_scan(&mut work, w, h, radius);
                premultiplied_argb_bytes(&work)
            })
        }),
        ("flat_map_premultiply", {
            let mut work = source.to_vec();
            Box::new(move || {
                work.copy_from_slice(source);
                round_popup_rgba(&mut work, w, h, radius);
                work.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|px| premultiply(px, px[3]))
                    .collect::<Vec<u8>>()
            })
        }),
        ("lookup_table_premultiply", {
            let mut work = source.to_vec();
            Box::new(move || {
                work.copy_from_slice(source);
                round_popup_rgba(&mut work, w, h, radius);
                let mut out = Vec::with_capacity(work.len());
                for px in work.as_chunks::<4>().0 {
                    let a = usize::from(px[3]) << 8;
                    out.extend_from_slice(&[
                        lut[a | usize::from(px[2])],
                        lut[a | usize::from(px[1])],
                        lut[a | usize::from(px[0])],
                        px[3],
                    ]);
                }
                out
            })
        }),
        (
            "swizzle_then_corner_table",
            Box::new(move || {
                let mut out = opaque_argb_bytes(source);
                patch(&mut out);
                out
            }),
        ),
        (
            "u32_swizzle_then_corner_table",
            Box::new(move || {
                let mut out = Vec::with_capacity(source.len());
                for px in source.as_chunks::<4>().0 {
                    let v = u32::from_le_bytes(*px);
                    let swapped =
                        0xFF00_0000 | (v & 0x0000_FF00) | ((v & 0xFF) << 16) | ((v >> 16) & 0xFF);
                    out.extend_from_slice(&swapped.to_le_bytes());
                }
                patch(&mut out);
                out
            }),
        ),
        (
            "copy_swap_then_corner_table",
            Box::new(move || {
                let mut out = source.to_vec();
                for px in out.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                    px[3] = 255;
                }
                patch(&mut out);
                out
            }),
        ),
        ("recycled_buffer", {
            let mut buffer = source.to_vec();
            Box::new(move || {
                for (dst, px) in buffer
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.chunks_exact(4))
                {
                    dst.copy_from_slice(&[px[2], px[1], px[0], 255]);
                }
                patch(&mut buffer);
                buffer.clone()
            })
        }),
        (
            "corner_coverage_uncached",
            Box::new(move || {
                let mut out = opaque_argb_bytes(source);
                for i in corners(w, h, n) {
                    let c = coverage(i, w, h, radius);
                    if c < 1.0 {
                        let px = &source[i * 4..i * 4 + 4];
                        let pixel = premultiply(px, rounded_alpha(px[3], c));
                        out[i * 4..i * 4 + 4].copy_from_slice(&pixel);
                    }
                }
                out
            }),
        ),
        (
            "single_pass_rows",
            Box::new(move || {
                let mut out = Vec::with_capacity(source.len());
                for (y, row) in source.chunks_exact(w * 4).enumerate() {
                    let cornered = y < n || y + n >= h;
                    for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                        let alpha = if cornered && (x < n || x + n >= w) {
                            rounded_alpha(px[3], coverage(y * w + x, w, h, radius))
                        } else {
                            px[3]
                        };
                        out.extend_from_slice(&premultiply(px, alpha));
                    }
                }
                out
            }),
        ),
        (
            "two_scoped_threads",
            Box::new(move || {
                let mut out = vec![0_u8; source.len()];
                let half = (h / 2) * w * 4;
                let (top, low) = out.split_at_mut(half);
                let (a, b) = source.split_at(half);
                let swizzle = |dst: &mut [u8], src: &[u8]| {
                    for (dst, px) in dst
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(src.chunks_exact(4))
                    {
                        dst.copy_from_slice(&[px[2], px[1], px[0], 255]);
                    }
                };
                std::thread::scope(|scope| {
                    scope.spawn(move || swizzle(top, a));
                    swizzle(low, b);
                });
                patch(&mut out);
                out
            }),
        ),
    ];
    let want = (variants[0].1)();
    for (name, run) in &mut variants {
        assert_eq!(run(), want, "{area} {name}");
    }
    for (name, run) in &mut variants {
        harness::bench(area, name, w * h, || {
            black_box(run());
        });
    }
}
