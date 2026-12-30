//! Selection overlay repaint: runs on every pointer motion while dragging.

use std::hint::black_box;
use std::time::Instant;

use super::{Scratch, render};
use crate::capture::{Image, Rect};
use crate::outputs::Grid;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_selection_render() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let image = Image {
            width: w,
            height: h,
            rgba: vec![0x5a; w as usize * h as usize * 4],
            captured_at: Instant::now(),
        };
        let full = Rect { x: 0, y: 0, w, h };
        let grid = Grid {
            rect: full,
            px: (w, h),
        };
        let selected = Some(Rect {
            x: 100,
            y: 100,
            w: w / 2,
            h: h / 2,
        });
        let motion = Rect {
            x: 90,
            y: 90,
            w: 320,
            h: 240,
        };
        let scale = (w * h) as usize;
        let mut scratch = Scratch::default();
        for (name, area) in [("current_full", full), ("current_motion_damage", motion)] {
            harness::bench("selection_render", name, scale, || {
                black_box(render(
                    black_box(&image),
                    grid,
                    full,
                    (w, h),
                    selected,
                    area,
                    &mut scratch,
                ))
                .ok();
            });
        }
        // 1:1 alternatives: swap to ARGB order and halve, without the per-pixel column mapping.
        let mut out = vec![0u8; scale * 4];
        harness::bench("selection_render", "dim_all_per_channel", scale, || {
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(black_box(&image.rgba).as_chunks::<4>().0)
            {
                *dst = [src[2] / 2, src[1] / 2, src[0] / 2, 255];
            }
            black_box(&mut out);
        });
        harness::bench("selection_render", "dim_all_swar_u32", scale, || {
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(black_box(&image.rgba).as_chunks::<4>().0)
            {
                let word = (u32::from_le_bytes(*src) >> 1) & 0x007f_7f7f;
                *dst = ((word.swap_bytes() >> 8) | 0xff00_0000).to_le_bytes();
            }
            black_box(&mut out);
        });
        let prepared = image.rgba.clone();
        harness::bench("selection_render", "copy_prepared_layer", scale, || {
            out.copy_from_slice(black_box(&prepared));
            black_box(&mut out);
        });
    }
}
