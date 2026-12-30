//! Hover popup backdrop tile: the CPU work of one cache miss, per rounding and packing variant.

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
        let mut work = source.clone();
        let area = format!("popup_tile_{name}");
        let n = radius as usize;
        println!("PIXELS,{area},full_scan,{}", w * h);
        println!("PIXELS,{area},corners,{}", 4 * n * n);
        println!("PIXELS,{area},cached_hit,0");
        harness::bench(&area, "round_full_scan", w * h, || {
            round_full_scan(black_box(&mut work), w, h, radius);
        });
        harness::bench(&area, "round_corners", w * h, || {
            round_popup_rgba(black_box(&mut work), w, h, radius);
        });
        harness::bench(&area, "miss_full_scan_premultiply", w * h, || {
            work.copy_from_slice(&source);
            round_full_scan(&mut work, w, h, radius);
            black_box(premultiplied_argb_bytes(&work));
        });
        harness::bench(&area, "miss_corners_premultiply", w * h, || {
            work.copy_from_slice(&source);
            round_popup_rgba(&mut work, w, h, radius);
            black_box(premultiplied_argb_bytes(&work));
        });
        harness::bench(&area, "miss_square_opaque", w * h, || {
            work.copy_from_slice(&source);
            black_box(opaque_argb_bytes(&work));
        });
    }
}
