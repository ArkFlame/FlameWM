//! Benchmarks for the CPU stages around the backdrop blur: downscale, upscale, word packing.

use std::hint::black_box;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// A taskbar-sized strip, a start-menu-sized panel and a full 1440p surface.
const SIZES: [(u32, u32); 3] = [(1920, 48), (640, 720), (2560, 1440)];

fn image(width: u32, height: u32) -> Vec<u8> {
    (0..width as usize * height as usize * 4)
        .map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8)
        .collect()
}

/// The previous downscale: four divisions per output pixel.
fn downscale_divide(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; sw * sh * 4];
    for (sy, out_row) in out.chunks_exact_mut(sw * 4).enumerate() {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        for (sx, dst) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x0, x1) = (sx * f, ((sx + 1) * f).min(w));
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                for px in rgba[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                    for (total, value) in sum.iter_mut().zip(px) {
                        *total += u32::from(*value);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            for (out_px, total) in dst.iter_mut().zip(sum) {
                *out_px = (total / count) as u8;
            }
        }
    }
    out
}

/// Sums each source row into one accumulator line, then divides once per output row.
fn downscale_row_accumulate(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; sw * sh * 4];
    let mut sums = vec![0u32; sw * 4];
    for (sy, out_row) in out.chunks_exact_mut(sw * 4).enumerate() {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        sums.fill(0);
        for row in rgba[y0 * w * 4..y1 * w * 4].chunks_exact(w * 4) {
            for (slot, block) in sums
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.chunks(f * 4))
            {
                for px in block.as_chunks::<4>().0 {
                    for (total, value) in slot.iter_mut().zip(px) {
                        *total += u32::from(*value);
                    }
                }
            }
        }
        for (sx, (dst, slot)) in out_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(sums.as_chunks::<4>().0)
            .enumerate()
        {
            let count = ((y1 - y0) * (((sx + 1) * f).min(w) - sx * f)) as u32;
            for (out_px, total) in dst.iter_mut().zip(slot) {
                *out_px = (total / count) as u8;
            }
        }
    }
    out
}

/// Upscale with no retained lines: every output pixel blends its four source pixels.
fn upscale_per_pixel(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let stride = sw as usize * 4;
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        let top = &small[r0 * stride..(r0 + 1) * stride];
        let bottom = &small[r1 * stride..(r1 + 1) * stride];
        words.extend(cols.iter().map(|&(a, b, wx)| {
            let blend = |channel: usize| {
                let t = u32::from(top[a * 4 + channel]) * (256 - wx)
                    + u32::from(top[b * 4 + channel]) * wx;
                let u = u32::from(bottom[a * 4 + channel]) * (256 - wx)
                    + u32::from(bottom[b * 4 + channel]) * wx;
                (t * (256 - wy) + u * wy + (1 << 15)) >> 16
            };
            0xff00_0000 | (blend(0) << 16) | (blend(1) << 8) | blend(2)
        }));
    }
    words
}

/// The previous word packing: push into a pre-sized buffer.
fn words_push(rgba: &[u8]) -> Vec<u32> {
    let mut words = Vec::with_capacity(rgba.len() / 4);
    for p in rgba.as_chunks::<4>().0 {
        words
            .push(0xff00_0000 | (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]));
    }
    words
}

fn words_from_be(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| 0xff00_0000 | (u32::from_be_bytes(*p) >> 8))
        .collect()
}

type Downscale = fn(&[u8], usize, usize, usize) -> Vec<u8>;

/// Walks the output blocks; `average` produces the four channels of one block.
fn downscale_blocks(
    w: usize,
    h: usize,
    f: usize,
    mut average: impl FnMut(usize, usize, usize, usize) -> [u8; 4],
) -> Vec<u8> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; sw * sh * 4];
    for (i, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x0, y0) = (i % sw * f, i / sw * f);
        *dst = average(x0, (x0 + f).min(w), y0, (y0 + f).min(h));
    }
    out
}

fn block_rows(
    rgba: &[u8],
    w: usize,
    x: (usize, usize),
    y: (usize, usize),
) -> impl Iterator<Item = &[u8; 4]> {
    (y.0..y.1).flat_map(move |row| {
        rgba[(row * w + x.0) * 4..(row * w + x.1) * 4]
            .as_chunks::<4>()
            .0
            .iter()
    })
}

fn downscale_reciprocal(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let mut sum = [0u32; 4];
        for px in block_rows(rgba, w, (x0, x1), (y0, y1)) {
            for c in 0..4 {
                sum[c] += u32::from(px[c]);
            }
        }
        let recip = (1_u64 << 32).div_ceil(((x1 - x0) * (y1 - y0)) as u64);
        sum.map(|total| ((u64::from(total) * recip) >> 32) as u8)
    })
}

/// Four 16-bit lanes in one `u64`; good while `255 * f * f` fits 16 bits.
fn downscale_swar_u64(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let mut sum = 0_u64;
        for px in block_rows(rgba, w, (x0, x1), (y0, y1)) {
            let v = u64::from(u32::from_le_bytes(*px));
            sum += (v & 0xff)
                | ((v & 0xff00) << 8)
                | ((v & 0x00ff_0000) << 16)
                | ((v & 0xff00_0000) << 24);
        }
        let count = ((x1 - x0) * (y1 - y0)) as u64;
        std::array::from_fn(|c| (((sum >> (16 * c)) & 0xffff) / count) as u8)
    })
}

/// Even and odd channels in two `u32` accumulators.
fn downscale_swar_pair(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let (mut even, mut odd) = (0_u32, 0_u32);
        for px in block_rows(rgba, w, (x0, x1), (y0, y1)) {
            let v = u32::from_le_bytes(*px);
            even += v & 0x00ff_00ff;
            odd += (v >> 8) & 0x00ff_00ff;
        }
        let count = ((x1 - x0) * (y1 - y0)) as u32;
        [even & 0xffff, odd & 0xffff, even >> 16, odd >> 16].map(|total| (total / count) as u8)
    })
}

fn downscale_fold(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let sum = block_rows(rgba, w, (x0, x1), (y0, y1)).fold([0u32; 4], |sum, px| {
            std::array::from_fn(|c| sum[c] + u32::from(px[c]))
        });
        let count = ((x1 - x0) * (y1 - y0)) as u32;
        sum.map(|total| (total / count) as u8)
    })
}

/// One channel at a time over the whole block.
fn downscale_per_channel(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let count = ((x1 - x0) * (y1 - y0)) as u32;
        std::array::from_fn(|c| {
            let total: u32 = block_rows(rgba, w, (x0, x1), (y0, y1))
                .map(|px| u32::from(px[c]))
                .sum();
            (total / count) as u8
        })
    })
}

/// Summed-area table; a full 1440p surface still fits `u32`.
fn downscale_integral(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let stride = w + 1;
    let mut table = vec![[0u32; 4]; stride * (h + 1)];
    for y in 0..h {
        let mut line = [0u32; 4];
        for x in 0..w {
            for c in 0..4 {
                line[c] += u32::from(rgba[(y * w + x) * 4 + c]);
                table[(y + 1) * stride + x + 1][c] = table[y * stride + x + 1][c] + line[c];
            }
        }
    }
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let count = ((x1 - x0) * (y1 - y0)) as u32;
        std::array::from_fn(|c| {
            let total = table[y1 * stride + x1][c] + table[y0 * stride + x0][c]
                - table[y0 * stride + x1][c]
                - table[y1 * stride + x0][c];
            (total / count) as u8
        })
    })
}

/// Horizontal sums for every source row first, vertical sums second.
fn downscale_separable(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let sw = w.div_ceil(f);
    let mut rows = Vec::with_capacity(sw * h);
    for row in rgba.chunks_exact(w * 4) {
        rows.extend(row.chunks(f * 4).map(|block| {
            block.as_chunks::<4>().0.iter().fold([0u16; 4], |sum, px| {
                std::array::from_fn(|c| sum[c] + u16::from(px[c]))
            })
        }));
    }
    downscale_blocks(w, h, f, |x0, x1, y0, y1| {
        let mut sum = [0u32; 4];
        for y in y0..y1 {
            for c in 0..4 {
                sum[c] += u32::from(rows[y * sw + x0 / f][c]);
            }
        }
        let count = ((x1 - x0) * (y1 - y0)) as u32;
        sum.map(|total| (total / count) as u8)
    })
}

type Upscale = fn(&[u8], u32, u32, u32, u32) -> Vec<u32>;

fn pack(channel: impl Fn(usize) -> u32) -> u32 {
    0xff00_0000 | (channel(0) << 16) | (channel(1) << 8) | channel(2)
}

fn upscale_all_lines(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let line = width as usize * 3;
    let mut lines = vec![0u32; line * sh as usize];
    for (row, out) in small
        .chunks_exact(sw as usize * 4)
        .zip(lines.chunks_exact_mut(line))
    {
        horizontal_line(row, &cols, out);
    }
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        let top = lines[r0 * line..][..line].as_chunks::<3>().0;
        let bottom = lines[r1 * line..][..line].as_chunks::<3>().0;
        words.extend(
            top.iter()
                .zip(bottom)
                .map(|(t, b)| pack(|c| (t[c] * (256 - wy) + b[c] * wy + (1 << 15)) >> 16)),
        );
    }
    words
}

/// Red and blue share one `u64` in 32-bit lanes; green goes alone.
fn upscale_swar_rb(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let stride = sw as usize * 4;
    let rb = |at: usize| (u64::from(small[at]) << 32) | u64::from(small[at + 2]);
    let g = |at: usize| u32::from(small[at + 1]);
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        words.extend(cols.iter().map(|&(a, b, wx)| {
            let (ta, tb) = (r0 * stride + a * 4, r0 * stride + b * 4);
            let (ba, bb) = (r1 * stride + a * 4, r1 * stride + b * 4);
            let (wl, wr) = (u64::from(256 - wx), u64::from(wx));
            let mixed = (rb(ta) * wl + rb(tb) * wr) * u64::from(256 - wy)
                + (rb(ba) * wl + rb(bb) * wr) * u64::from(wy)
                + ((1 << 47) | (1 << 15));
            let green = ((g(ta) * (256 - wx) + g(tb) * wx) * (256 - wy)
                + (g(ba) * (256 - wx) + g(bb) * wx) * wy
                + (1 << 15))
                >> 16;
            let red = ((mixed >> 48) & 0xff) as u32;
            let blue = ((mixed >> 16) & 0xff) as u32;
            0xff00_0000 | (red << 16) | (green << 8) | blue
        }));
    }
    words
}

/// Vertical blend into one source-width line, then horizontal.
fn upscale_vertical_first(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let stride = sw as usize * 4;
    let mut line = vec![0u32; stride];
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        let (top, bottom) = (
            &small[r0 * stride..][..stride],
            &small[r1 * stride..][..stride],
        );
        for ((out, &t), &b) in line.iter_mut().zip(top).zip(bottom) {
            *out = u32::from(t) * (256 - wy) + u32::from(b) * wy;
        }
        words.extend(cols.iter().map(|&(a, b, wx)| {
            pack(|c| (line[a * 4 + c] * (256 - wx) + line[b * 4 + c] * wx + (1 << 15)) >> 16)
        }));
    }
    words
}

fn upscale_word(small: &[u8], sw: u32, x: (usize, usize, u32), y: (usize, usize, u32)) -> u32 {
    let stride = sw as usize * 4;
    let ((a, b, wx), (r0, r1, wy)) = (x, y);
    pack(|c| {
        let at = |row: usize, col: usize| u32::from(small[row * stride + col * 4 + c]);
        let top = at(r0, a) * (256 - wx) + at(r0, b) * wx;
        let bottom = at(r1, a) * (256 - wx) + at(r1, b) * wx;
        (top * (256 - wy) + bottom * wy + (1 << 15)) >> 16
    })
}

fn upscale_no_tap_tables(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height {
        let row = bilinear_tap(sh, height, y);
        words.extend((0..width).map(|x| upscale_word(small, sw, bilinear_tap(sw, width, x), row)));
    }
    words
}

fn upscale_zeroed_rows(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let mut words = vec![0u32; width as usize * height as usize];
    for (out, row) in words
        .chunks_exact_mut(width as usize)
        .zip(bilinear_taps(sh, height))
    {
        for (word, &col) in out.iter_mut().zip(&cols) {
            *word = upscale_word(small, sw, col, row);
        }
    }
    words
}

fn upscale_column_major(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let rows = bilinear_taps(sh, height);
    let mut words = vec![0u32; width as usize * height as usize];
    for (x, col) in bilinear_taps(sw, width).into_iter().enumerate() {
        for (y, &row) in rows.iter().enumerate() {
            words[y * width as usize + x] = upscale_word(small, sw, col, row);
        }
    }
    words
}

fn upscale_flat_map(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    bilinear_taps(sh, height)
        .into_iter()
        .flat_map(|row| {
            cols.iter()
                .map(move |&col| upscale_word(small, sw, col, row))
        })
        .collect()
}

/// Both source rows of an output row blended horizontally again, into reused buffers.
fn upscale_uncached_lines(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let stride = sw as usize * 4;
    let mut top = vec![0u32; width as usize * 3];
    let mut bottom = vec![0u32; width as usize * 3];
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        horizontal_line(&small[r0 * stride..][..stride], &cols, &mut top);
        horizontal_line(&small[r1 * stride..][..stride], &cols, &mut bottom);
        words.extend(
            top.as_chunks::<3>()
                .0
                .iter()
                .zip(bottom.as_chunks::<3>().0)
                .map(|(t, b)| pack(|c| (t[c] * (256 - wy) + b[c] * wy + (1 << 15)) >> 16)),
        );
    }
    words
}

type Words = fn(&[u8]) -> Vec<u32>;

fn word(p: [u8; 4]) -> u32 {
    0xff00_0000 | (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2])
}

fn words_indexed(rgba: &[u8]) -> Vec<u32> {
    let mut words = Vec::with_capacity(rgba.len() / 4);
    for i in 0..rgba.len() / 4 {
        words.push(word([rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2], 0]));
    }
    words
}

fn words_zeroed_zip(rgba: &[u8]) -> Vec<u32> {
    let mut words = vec![0u32; rgba.len() / 4];
    for (out, p) in words.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *out = word(*p);
    }
    words
}

fn words_swap_bytes(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| 0xff00_0000 | (u32::from_le_bytes(*p).swap_bytes() >> 8))
        .collect()
}

fn words_chunks_exact(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| word([p[0], p[1], p[2], p[3]]))
        .collect()
}

fn words_u64_pairs(rgba: &[u8]) -> Vec<u32> {
    let mut words = Vec::with_capacity(rgba.len() / 4);
    let (pairs, rest) = rgba.as_chunks::<8>();
    for pair in pairs {
        let v = u64::from_le_bytes(*pair);
        for half in [v as u32, (v >> 32) as u32] {
            words.push(0xff00_0000 | (half.swap_bytes() >> 8));
        }
    }
    words.extend(rest.as_chunks::<4>().0.iter().map(|p| word(*p)));
    words
}

fn words_blocks_of_eight(rgba: &[u8]) -> Vec<u32> {
    let mut words = Vec::with_capacity(rgba.len() / 4);
    let (blocks, rest) = rgba.as_chunks::<32>();
    for block in blocks {
        let px = block.as_chunks::<4>().0;
        let out: [u32; 8] = std::array::from_fn(|i| word(px[i]));
        words.extend_from_slice(&out);
    }
    words.extend(rest.as_chunks::<4>().0.iter().map(|p| word(*p)));
    words
}

fn words_fold(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .fold(Vec::with_capacity(rgba.len() / 4), |mut words, p| {
            words.push(word(*p));
            words
        })
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_downscale() {
    let variants: [(&str, Downscale); 10] = [
        ("divide", downscale_divide),
        ("row_accumulate", downscale_row_accumulate),
        ("reciprocal_multiply", downscale_reciprocal),
        ("swar_u64", downscale_swar_u64),
        ("swar_u32_pair", downscale_swar_pair),
        ("fold_array", downscale_fold),
        ("per_channel", downscale_per_channel),
        ("integral_image", downscale_integral),
        ("separable", downscale_separable),
        ("block_divide", |rgba, w, h, f| {
            downscale_blocks(w, h, f, |x0, x1, y0, y1| {
                let mut sum = [0u32; 4];
                for px in block_rows(rgba, w, (x0, x1), (y0, y1)) {
                    for (total, value) in sum.iter_mut().zip(px) {
                        *total += u32::from(*value);
                    }
                }
                let count = ((x1 - x0) * (y1 - y0)) as u32;
                sum.map(|total| (total / count) as u8)
            })
        }),
    ];
    let f = BLUR_DOWNSCALE as usize;
    for (w, h) in SIZES {
        let rgba = image(w, h);
        let (wu, hu) = (w as usize, h as usize);
        let scale = wu * hu;
        let (expected, ..) = box_downscale(&rgba, w, h, BLUR_DOWNSCALE);
        harness::bench("blur_downscale", "current", scale, || {
            black_box(box_downscale(black_box(&rgba), w, h, BLUR_DOWNSCALE));
        });
        for (name, variant) in variants {
            assert_eq!(variant(&rgba, wu, hu, f), expected, "{name} {w}x{h}");
            harness::bench("blur_downscale", name, scale, || {
                black_box(variant(black_box(&rgba), wu, hu, f));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_upscale() {
    let variants: [(&str, Upscale); 9] = [
        ("per_pixel", upscale_per_pixel),
        ("all_lines_precomputed", upscale_all_lines),
        ("swar_red_blue", upscale_swar_rb),
        ("vertical_first", upscale_vertical_first),
        ("no_tap_tables", upscale_no_tap_tables),
        ("zeroed_rows", upscale_zeroed_rows),
        ("column_major", upscale_column_major),
        ("flat_map_collect", upscale_flat_map),
        ("uncached_lines", upscale_uncached_lines),
    ];
    for (w, h) in SIZES {
        let (small, sw, sh) = box_downscale(&image(w, h), w, h, BLUR_DOWNSCALE);
        let scale = w as usize * h as usize;
        let expected = bilinear_argb_words(&small, sw, sh, w, h);
        harness::bench("blur_upscale", "current", scale, || {
            black_box(bilinear_argb_words(black_box(&small), sw, sh, w, h));
        });
        for (name, variant) in variants {
            assert_eq!(variant(&small, sw, sh, w, h), expected, "{name} {w}x{h}");
            harness::bench("blur_upscale", name, scale, || {
                black_box(variant(black_box(&small), sw, sh, w, h));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_words() {
    let variants: [(&str, Words); 9] = [
        ("push", words_push),
        ("from_be_bytes", words_from_be),
        ("indexed", words_indexed),
        ("zeroed_zip", words_zeroed_zip),
        ("le_swap_bytes", words_swap_bytes),
        ("chunks_exact", words_chunks_exact),
        ("u64_pairs", words_u64_pairs),
        ("blocks_of_eight", words_blocks_of_eight),
        ("fold_push", words_fold),
    ];
    for (w, h) in SIZES {
        let rgba = image(w, h);
        let scale = w as usize * h as usize;
        let expected = opaque_argb_words(&rgba);
        harness::bench("blur_words", "current", scale, || {
            black_box(opaque_argb_words(black_box(&rgba)));
        });
        for (name, variant) in variants {
            assert_eq!(variant(&rgba), expected, "{name} {w}x{h}");
            harness::bench("blur_words", name, scale, || {
                black_box(variant(black_box(&rgba)));
            });
        }
    }
}
