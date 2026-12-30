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

/// A 1:1 frame and a non-empty selection that lies inside it.
#[derive(Clone, Copy)]
struct Frame<'a> {
    rgba: &'a [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

fn dim(p: &[u8]) -> [u8; 4] {
    [p[2] / 2, p[1] / 2, p[0] / 2, 255]
}

fn lit(p: &[u8]) -> [u8; 4] {
    [p[2], p[1], p[0], 255]
}

fn dim_swar(p: [u8; 4]) -> [u8; 4] {
    let word = (u32::from_le_bytes(p) >> 1) & 0x007f_7f7f;
    ((word.swap_bytes() >> 8) | 0xff00_0000).to_le_bytes()
}

fn pixel_at(f: Frame<'_>, x: usize, y: usize) -> [u8; 4] {
    let p = &f.rgba[(y * f.w + x) * 4..][..4];
    if x < f.x0 || x >= f.x1 || y < f.y0 || y >= f.y1 {
        dim(p)
    } else if x == f.x0 || x == f.x1 - 1 || y == f.y0 || y == f.y1 - 1 {
        [255; 4]
    } else {
        lit(p)
    }
}

/// One output row, split into dimmed margins, border and copied interior.
fn spans(f: Frame<'_>, y: usize, out: &mut [u8], dimmed: fn([u8; 4]) -> [u8; 4]) {
    let src = f.rgba[y * f.w * 4..][..f.w * 4].as_chunks::<4>().0;
    let out = out.as_chunks_mut::<4>().0;
    let shade = |out: &mut [[u8; 4]], src: &[[u8; 4]]| {
        for (dst, src) in out.iter_mut().zip(src) {
            *dst = dimmed(*src);
        }
    };
    if y < f.y0 || y >= f.y1 {
        shade(out, src);
        return;
    }
    shade(&mut out[..f.x0], &src[..f.x0]);
    shade(&mut out[f.x1..], &src[f.x1..]);
    if y == f.y0 || y == f.y1 - 1 {
        out[f.x0..f.x1].fill([255; 4]);
        return;
    }
    for (dst, src) in out[f.x0..f.x1].iter_mut().zip(&src[f.x0..f.x1]) {
        *dst = lit(src);
    }
    out[f.x0] = [255; 4];
    out[f.x1 - 1] = [255; 4];
}

fn per_pixel(f: Frame<'_>, out: &mut [u8]) {
    for (at, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *dst = pixel_at(f, at % f.w, at / f.w);
    }
}

fn nested_xy(f: Frame<'_>, out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        for (x, dst) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *dst = pixel_at(f, x, y);
        }
    }
}

fn row_spans(f: Frame<'_>, out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        spans(f, y, row, |p| dim(&p));
    }
}

fn row_spans_swar(f: Frame<'_>, out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        spans(f, y, row, dim_swar);
    }
}

fn row_spans_lut(f: Frame<'_>, out: &mut [u8]) {
    static HALF: [u8; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = (i / 2) as u8;
            i += 1;
        }
        table
    };
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        spans(f, y, row, |p| {
            [
                HALF[usize::from(p[2])],
                HALF[usize::from(p[1])],
                HALF[usize::from(p[0])],
                255,
            ]
        });
    }
}

fn overdraw_selection(f: Frame<'_>, out: &mut [u8]) {
    for (dst, src) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(f.rgba.as_chunks::<4>().0)
    {
        *dst = dim(src);
    }
    for y in f.y0..f.y1 {
        for x in f.x0..f.x1 {
            let at = (y * f.w + x) * 4;
            out[at..at + 4].copy_from_slice(&pixel_at(f, x, y));
        }
    }
}

fn swizzle_then_halve(f: Frame<'_>, out: &mut [u8]) {
    for (dst, src) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(f.rgba.as_chunks::<4>().0)
    {
        *dst = lit(src);
    }
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        let row = row.as_chunks_mut::<4>().0;
        for (x, pixel) in row.iter_mut().enumerate() {
            if x < f.x0 || x >= f.x1 || y < f.y0 || y >= f.y1 {
                *pixel = [pixel[0] / 2, pixel[1] / 2, pixel[2] / 2, 255];
            } else if x == f.x0 || x == f.x1 - 1 || y == f.y0 || y == f.y1 - 1 {
                *pixel = [255; 4];
            }
        }
    }
}

fn row_templates(f: Frame<'_>, out: &mut [u8]) {
    let mut line = vec![0u8; f.w * 4];
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate() {
        spans(f, y, &mut line, |p| dim(&p));
        row.copy_from_slice(&line);
    }
}

fn threaded_bands(f: Frame<'_>, out: &mut [u8]) {
    let band = f.h.div_ceil(4);
    std::thread::scope(|scope| {
        for (index, chunk) in out.chunks_mut(band * f.w * 4).enumerate() {
            scope.spawn(move || {
                for (y, row) in chunk.chunks_exact_mut(f.w * 4).enumerate() {
                    spans(f, index * band + y, row, |p| dim(&p));
                }
            });
        }
    });
}

fn bottom_up_rows(f: Frame<'_>, out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(f.w * 4).enumerate().rev() {
        spans(f, y, row, |p| dim(&p));
    }
}

type Paint = for<'a> fn(Frame<'a>, &mut [u8]);

const PAINTS: [(&str, Paint); 10] = [
    ("per_pixel", per_pixel),
    ("nested_xy", nested_xy),
    ("row_spans", row_spans),
    ("row_spans_swar", row_spans_swar),
    ("row_spans_lut", row_spans_lut),
    ("overdraw_selection", overdraw_selection),
    ("swizzle_then_halve", swizzle_then_halve),
    ("row_templates", row_templates),
    ("threaded_bands", threaded_bands),
    ("bottom_up_rows", bottom_up_rows),
];

#[test]
#[ignore = "benchmark"]
fn bench_selection_render() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let image = Image {
            width: w,
            height: h,
            rgba: (0..w as usize * h as usize * 4)
                .map(|i| (i % 251) as u8)
                .collect(),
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
        let frame = Frame {
            rgba: &image.rgba,
            w: w as usize,
            h: h as usize,
            x0: 100,
            y0: 100,
            x1: 100 + w as usize / 2,
            y1: 100 + h as usize / 2,
        };
        let scale = (w * h) as usize;
        let mut scratch = Scratch::default();
        let mut out = vec![0u8; scale * 4];
        assert!(render(&image, grid, full, (w, h), selected, full, &mut scratch).is_ok());
        for (name, paint) in PAINTS {
            out.fill(7);
            paint(frame, &mut out);
            assert!(out == scratch.pixels, "{name}");
        }
        for (name, area) in [("current", full), ("current_motion_damage", motion)] {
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
        for (name, paint) in PAINTS {
            harness::bench("selection_render", name, scale, || {
                paint(black_box(frame), &mut out);
                black_box(&mut out);
            });
        }
    }
}
