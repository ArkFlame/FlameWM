//! X11 overlay pixel paths: fit resample, upload packing and pixelation.

use std::hint::black_box;
use std::time::Instant;

use super::{block_average, fit, pack_rows};
use crate::capture::Image;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn image(width: u32, height: u32) -> Image {
    Image {
        width,
        height,
        rgba: vec![0x5a; width as usize * height as usize * 4],
        captured_at: Instant::now(),
    }
}

/// Non-uniform pixels, so a wrong sample or channel order cannot pass the equality checks.
fn patterned(width: u32, height: u32) -> Image {
    let mut image = image(width, height);
    for (i, byte) in image.rgba.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }
    image
}

/// Source and destination geometry of a resample.
#[derive(Clone, Copy)]
struct Size {
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
}

type Fit = fn(&[u8], Size) -> Vec<u8>;

fn columns(s: Size) -> Vec<usize> {
    (0..s.dw).map(|x| x * s.sw / s.dw).collect()
}

fn fit_u32_extend(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let pixels = src.as_chunks::<4>().0;
    let mut out: Vec<u32> = Vec::with_capacity(s.dw * s.dh);
    for y in 0..s.dh {
        let row = &pixels[(y * s.sh / s.dh) * s.sw..][..s.sw];
        out.extend(columns.iter().map(|&x| u32::from_le_bytes(row[x])));
    }
    out.into_iter().flat_map(u32::to_le_bytes).collect()
}

fn fit_byte_push(src: &[u8], s: Size) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.dw * s.dh * 4);
    for y in 0..s.dh {
        for x in 0..s.dw {
            let at = ((y * s.sh / s.dh) * s.sw + x * s.sw / s.dw) * 4;
            for c in 0..4 {
                out.push(src[at + c]);
            }
        }
    }
    out
}

fn fit_slice_extend(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let mut out = Vec::with_capacity(s.dw * s.dh * 4);
    for y in 0..s.dh {
        let row = &src[(y * s.sh / s.dh) * s.sw * 4..][..s.sw * 4];
        for &x in &columns {
            out.extend_from_slice(&row[x * 4..x * 4 + 4]);
        }
    }
    out
}

fn fit_zeroed_zip(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let pixels = src.as_chunks::<4>().0;
    let mut out = vec![0u8; s.dw * s.dh * 4];
    for (y, line) in out.chunks_exact_mut(s.dw * 4).enumerate() {
        let row = &pixels[(y * s.sh / s.dh) * s.sw..][..s.sw];
        for (dst, &x) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            *dst = row[x];
        }
    }
    out
}

fn fit_reuse_rows(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let pixels = src.as_chunks::<4>().0;
    let mut out: Vec<[u8; 4]> = Vec::with_capacity(s.dw * s.dh);
    let mut previous = usize::MAX;
    for y in 0..s.dh {
        let sy = y * s.sh / s.dh;
        if sy == previous {
            out.extend_from_within(out.len() - s.dw..);
        } else {
            let row = &pixels[sy * s.sw..][..s.sw];
            out.extend(columns.iter().map(|&x| row[x]));
            previous = sy;
        }
    }
    out.into_flattened()
}

fn fit_stepping(src: &[u8], s: Size) -> Vec<u8> {
    let pixels = src.as_chunks::<4>().0;
    let mut out: Vec<[u8; 4]> = Vec::with_capacity(s.dw * s.dh);
    for y in 0..s.dh {
        let row = &pixels[(y * s.sh / s.dh) * s.sw..][..s.sw];
        let (mut x, mut rest) = (0, 0);
        for _ in 0..s.dw {
            out.push(row[x]);
            rest += s.sw;
            while rest >= s.dw {
                rest -= s.dw;
                x += 1;
            }
        }
    }
    out.into_flattened()
}

fn fit_flat_map(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let pixels = src.as_chunks::<4>().0;
    (0..s.dh)
        .flat_map(|y| {
            let row = &pixels[(y * s.sh / s.dh) * s.sw..][..s.sw];
            columns.iter().flat_map(move |&x| row[x])
        })
        .collect()
}

fn fit_offset_table(src: &[u8], s: Size) -> Vec<u8> {
    let offsets: Vec<usize> = (0..s.dh)
        .flat_map(|y| (0..s.dw).map(move |x| (y * s.sh / s.dh) * s.sw + x * s.sw / s.dw))
        .collect();
    let pixels = src.as_chunks::<4>().0;
    let out: Vec<[u8; 4]> = offsets.iter().map(|&at| pixels[at]).collect();
    out.into_flattened()
}

fn fit_threads(src: &[u8], s: Size) -> Vec<u8> {
    let columns = columns(s);
    let pixels = src.as_chunks::<4>().0;
    let mut out = vec![[0u8; 4]; s.dw * s.dh];
    let band = s.dh.div_ceil(4);
    std::thread::scope(|scope| {
        for (index, chunk) in out.chunks_mut(band * s.dw).enumerate() {
            let columns = &columns;
            scope.spawn(move || {
                for (y, line) in chunk.chunks_exact_mut(s.dw).enumerate() {
                    let row = &pixels[((index * band + y) * s.sh / s.dh) * s.sw..][..s.sw];
                    for (dst, &x) in line.iter_mut().zip(columns) {
                        *dst = row[x];
                    }
                }
            });
        }
    });
    out.into_flattened()
}

const FITS: [(&str, Fit); 9] = [
    ("u32_gather_extend", fit_u32_extend),
    ("byte_push", fit_byte_push),
    ("slice_extend", fit_slice_extend),
    ("zeroed_zip", fit_zeroed_zip),
    ("reuse_rows", fit_reuse_rows),
    ("stepping", fit_stepping),
    ("flat_map", fit_flat_map),
    ("offset_table", fit_offset_table),
    ("threaded_bands", fit_threads),
];

#[test]
#[ignore = "benchmark"]
fn bench_overlay_fit() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let source = patterned(w, h);
        let (dw, dh) = (w * 3 / 4, h * 3 / 4);
        let scale = (dw * dh) as usize;
        let size = Size {
            sw: w as usize,
            sh: h as usize,
            dw: dw as usize,
            dh: dh as usize,
        };
        let Some(current) = fit(&source, dw, dh) else {
            panic!("fit declined");
        };
        for (name, resample) in FITS {
            assert!(resample(&source.rgba, size) == current.rgba, "{name}");
        }
        harness::bench("overlay_fit", "current", scale, || {
            black_box(fit(black_box(&source), dw, dh));
        });
        for (name, resample) in FITS {
            harness::bench("overlay_fit", name, scale, || {
                black_box(resample(black_box(&source.rgba), size));
            });
        }
    }
}

/// Packs RGBA pixels as BGR0, the little-endian XRGB8888 server layout.
type Pack = fn(&[u8], &mut [u8]);

fn pairs<'a>(
    src: &'a [u8],
    dst: &'a mut [u8],
) -> impl Iterator<Item = (&'a mut [u8; 4], &'a [u8; 4])> {
    dst.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
}

fn pack_array(src: &[u8], dst: &mut [u8]) {
    for (dst, src) in pairs(src, dst) {
        *dst = [src[2], src[1], src[0], 0];
    }
}

fn pack_u32_shifts(src: &[u8], dst: &mut [u8]) {
    for (dst, src) in pairs(src, dst) {
        let v = u32::from_le_bytes(*src);
        *dst = (((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff)).to_le_bytes();
    }
}

fn pack_swap_bytes(src: &[u8], dst: &mut [u8]) {
    for (dst, src) in pairs(src, dst) {
        *dst = (u32::from_le_bytes(*src).swap_bytes() >> 8).to_le_bytes();
    }
}

fn pack_rotate(src: &[u8], dst: &mut [u8]) {
    for (dst, src) in pairs(src, dst) {
        let v = u32::from_le_bytes(*src) & 0x00ff_ffff;
        *dst = ((v & 0x0000_ff00) | (v.rotate_left(16) & 0x00ff_00ff)).to_le_bytes();
    }
}

fn pack_u64_pairs(src: &[u8], dst: &mut [u8]) {
    let (out, out_rest) = dst.as_chunks_mut::<8>();
    let (input, in_rest) = src.as_chunks::<8>();
    for (dst, src) in out.iter_mut().zip(input) {
        let v = u64::from_le_bytes(*src);
        let green = v & 0x0000_ff00_0000_ff00;
        let red = (v & 0x0000_00ff_0000_00ff) << 16;
        let blue = (v >> 16) & 0x0000_00ff_0000_00ff;
        *dst = (green | red | blue).to_le_bytes();
    }
    pack_array(in_rest, out_rest);
}

fn pack_copy_then_swap(src: &[u8], dst: &mut [u8]) {
    dst.copy_from_slice(src);
    for pixel in dst.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 0;
    }
}

fn pack_blocks(src: &[u8], dst: &mut [u8]) {
    let (out, out_rest) = dst.as_chunks_mut::<64>();
    let (input, in_rest) = src.as_chunks::<64>();
    for (dst, src) in out.iter_mut().zip(input) {
        for i in (0..64).step_by(4) {
            dst[i] = src[i + 2];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i];
            dst[i + 3] = 0;
        }
    }
    pack_array(in_rest, out_rest);
}

fn pack_indexed(src: &[u8], dst: &mut [u8]) {
    for i in 0..dst.len() {
        dst[i] = match i % 4 {
            0 => src[i + 2],
            1 => src[i],
            2 => src[i - 2],
            _ => 0,
        };
    }
}

fn pack_channel_passes(src: &[u8], dst: &mut [u8]) {
    for (to, from) in [(0, 2), (1, 1), (2, 0)] {
        for (dst, src) in pairs(src, dst) {
            dst[to] = src[from];
        }
    }
    for pixel in dst.as_chunks_mut::<4>().0 {
        pixel[3] = 0;
    }
}

fn pack_threads(src: &[u8], dst: &mut [u8]) {
    let band = (dst.len() / 4).div_ceil(2) * 4;
    std::thread::scope(|scope| {
        for (dst, src) in dst.chunks_mut(band).zip(src.chunks(band)) {
            scope.spawn(move || pack_array(src, dst));
        }
    });
}

const PACKS: [(&str, Pack); 10] = [
    ("direct_bgr_swizzle", pack_array),
    ("u32_shifts", pack_u32_shifts),
    ("u32_swap_bytes", pack_swap_bytes),
    ("u32_rotate", pack_rotate),
    ("u64_pairs", pack_u64_pairs),
    ("copy_then_swap", pack_copy_then_swap),
    ("blocks_64", pack_blocks),
    ("indexed", pack_indexed),
    ("channel_passes", pack_channel_passes),
    ("two_threads", pack_threads),
];

#[test]
#[ignore = "benchmark"]
fn bench_overlay_upload() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let source = patterned(w, h);
        let scale = (w * h) as usize;
        let stride = w as usize * 4;
        // The 64 KiB staging batch `put_image` uses.
        let rows = (65_536 / stride).max(1);
        let mut buffer = vec![0u8; stride * rows];
        let current = |buffer: &mut [u8], start: usize, dim: bool| {
            pack_rows(
                &source,
                buffer,
                start,
                rows,
                stride,
                32,
                [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                true,
                dim,
            )
        };
        let mut other = vec![0u8; stride * rows];
        for (chunk_at, chunk) in source.rgba.chunks_exact(stride * rows).enumerate() {
            assert!(current(&mut buffer, chunk_at * rows, false).is_ok());
            for (name, pack) in PACKS {
                pack(chunk, &mut other);
                assert!(other == buffer, "{name}");
            }
        }
        for (name, dim) in [("current", false), ("current_dim", true)] {
            harness::bench("overlay_upload", name, scale, || {
                for start in (0..h as usize - rows + 1).step_by(rows) {
                    black_box(current(&mut buffer, start, dim)).ok();
                }
            });
        }
        for (name, pack) in PACKS {
            harness::bench("overlay_upload", name, scale, || {
                for chunk in black_box(&source.rgba).chunks_exact(stride * rows) {
                    pack(chunk, &mut buffer);
                    black_box(&mut buffer);
                }
            });
        }
    }
}

/// The `u64`-sum average production used before.
fn block_average_u64(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let mut sums = vec![[0u64; 4]; width.div_ceil(block)];
    for by in (0..height).step_by(block) {
        let ey = (by + block).min(height);
        sums.fill([0; 4]);
        for row in rgba[by * width * 4..ey * width * 4].chunks_exact(width * 4) {
            for (sum, cell) in sums.iter_mut().zip(row.chunks(block * 4)) {
                for pixel in cell.as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += u64::from(pixel[c]);
                    }
                }
            }
        }
        let band = &mut rgba[by * width * 4..ey * width * 4];
        for row in band.chunks_exact_mut(width * 4) {
            for (sum, cell) in sums.iter().zip(row.chunks_mut(block * 4)) {
                let count = (cell.len() / 4 * (ey - by)) as u64;
                let mean = sum.map(|total| (total / count) as u8);
                cell.as_chunks_mut::<4>().0.fill(mean);
            }
        }
    }
}

fn block_average_column_sums(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let mut sums = vec![[0u32; 4]; width.div_ceil(block)];
    for by in (0..height).step_by(block) {
        let ey = (by + block).min(height);
        sums.fill([0; 4]);
        for row in rgba[by * width * 4..ey * width * 4].chunks_exact(width * 4) {
            for (sum, cell) in sums.iter_mut().zip(row.chunks(block * 4)) {
                for pixel in cell.as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += u32::from(pixel[c]);
                    }
                }
            }
        }
        let band = &mut rgba[by * width * 4..ey * width * 4];
        for row in band.chunks_exact_mut(width * 4) {
            for (sum, cell) in sums.iter().zip(row.chunks_mut(block * 4)) {
                let count = (cell.len() / 4 * (ey - by)) as u32;
                let mean = sum.map(|total| (total / count) as u8);
                for pixel in cell.as_chunks_mut::<4>().0 {
                    *pixel = mean;
                }
            }
        }
    }
}

/// The production kernel before the first row of each band was copied down: every row filled per cell.
fn block_average_fill_rows(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let mut sums = vec![[0u32; 4]; width.div_ceil(block)];
    let cell_bytes = block.min(width) * 4;
    for by in (0..height).step_by(block) {
        let ey = (by + block).min(height);
        let band = &mut rgba[by * width * 4..ey * width * 4];
        sums.fill([0; 4]);
        for row in band.chunks_exact(width * 4) {
            for (sum, cell) in sums.iter_mut().zip(row.chunks(cell_bytes)) {
                for pixel in cell.as_chunks::<4>().0 {
                    for (total, &channel) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(channel);
                    }
                }
            }
        }
        for row in band.chunks_exact_mut(width * 4) {
            for (sum, cell) in sums.iter().zip(row.chunks_mut(cell_bytes)) {
                let count = (cell.len() / 4 * (ey - by)) as u32;
                let mean = sum.map(|total| (total / count) as u8);
                cell.as_chunks_mut::<4>().0.fill(mean);
            }
        }
    }
}

type Pixelate = fn(&mut [u8], usize, usize, usize);

/// Calls `visit` with every cell as `(x, y, width, height)`.
fn cells(
    width: usize,
    height: usize,
    block: usize,
    mut visit: impl FnMut(usize, usize, usize, usize),
) {
    for y in (0..height).step_by(block) {
        for x in (0..width).step_by(block) {
            visit(x, y, block.min(width - x), block.min(height - y));
        }
    }
}

fn fill(rgba: &mut [u8], width: usize, x: usize, y: usize, w: usize, h: usize, mean: [u8; 4]) {
    for row in y..y + h {
        rgba[(row * width + x) * 4..][..w * 4]
            .as_chunks_mut::<4>()
            .0
            .fill(mean);
    }
}

fn pixelate_per_cell(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    cells(width, height, block, |x, y, w, h| {
        let mut sum = [0u32; 4];
        for row in y..y + h {
            for pixel in rgba[(row * width + x) * 4..][..w * 4].as_chunks::<4>().0 {
                for c in 0..4 {
                    sum[c] += u32::from(pixel[c]);
                }
            }
        }
        let mean = sum.map(|total| (total / (w * h) as u32) as u8);
        fill(rgba, width, x, y, w, h, mean);
    });
}

fn pixelate_planar(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    cells(width, height, block, |x, y, w, h| {
        let mean = std::array::from_fn(|c| {
            let total: u32 = (y..y + h)
                .map(|row| {
                    rgba[(row * width + x) * 4..][..w * 4]
                        .iter()
                        .skip(c)
                        .step_by(4)
                        .map(|&v| u32::from(v))
                        .sum::<u32>()
                })
                .sum();
            (total / (w * h) as u32) as u8
        });
        fill(rgba, width, x, y, w, h, mean);
    });
}

fn pixelate_packed_lanes(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    cells(width, height, block, |x, y, w, h| {
        // Two channels per word, 32 bits each.
        let (mut even, mut odd) = (0u64, 0u64);
        for row in y..y + h {
            for pixel in rgba[(row * width + x) * 4..][..w * 4].as_chunks::<4>().0 {
                even += u64::from(pixel[0]) | u64::from(pixel[2]) << 32;
                odd += u64::from(pixel[1]) | u64::from(pixel[3]) << 32;
            }
        }
        let count = (w * h) as u64;
        let mean = [
            ((even & 0xffff_ffff) / count) as u8,
            ((odd & 0xffff_ffff) / count) as u8,
            ((even >> 32) / count) as u8,
            ((odd >> 32) / count) as u8,
        ];
        fill(rgba, width, x, y, w, h, mean);
    });
}

fn pixelate_integral(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let stride = width + 1;
    let mut table = vec![[0u64; 4]; stride * (height + 1)];
    for y in 0..height {
        let mut line = [0u64; 4];
        for x in 0..width {
            for c in 0..4 {
                line[c] += u64::from(rgba[(y * width + x) * 4 + c]);
                table[(y + 1) * stride + x + 1][c] = table[y * stride + x + 1][c] + line[c];
            }
        }
    }
    cells(width, height, block, |x, y, w, h| {
        let at = |x: usize, y: usize| table[y * stride + x];
        let mean = std::array::from_fn(|c| {
            let total = at(x + w, y + h)[c] + at(x, y)[c] - at(x + w, y)[c] - at(x, y + h)[c];
            (total / (w * h) as u64) as u8
        });
        fill(rgba, width, x, y, w, h, mean);
    });
}

fn pixelate_copy_first_row(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let stride = width * 4;
    for band in rgba[..height * stride].chunks_mut(block * stride) {
        let rows = band.len() / stride;
        for x in (0..width).step_by(block) {
            let w = block.min(width - x);
            let mut sum = [0u32; 4];
            for row in band.chunks_exact(stride) {
                for pixel in row[x * 4..][..w * 4].as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += u32::from(pixel[c]);
                    }
                }
            }
            let mean = sum.map(|total| (total / (w * rows) as u32) as u8);
            band[x * 4..][..w * 4].as_chunks_mut::<4>().0.fill(mean);
        }
        for row in 1..rows {
            band.copy_within(..stride, row * stride);
        }
    }
}

fn pixelate_threads(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let stride = width * 4;
    let part = height.div_ceil(block).div_ceil(4) * block;
    std::thread::scope(|scope| {
        for chunk in rgba[..height * stride].chunks_mut(part * stride) {
            scope.spawn(move || {
                let rows = chunk.len() / stride;
                block_average_column_sums(chunk, width, rows, block);
            });
        }
    });
}

fn pixelate_column_prefix(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    let stride = width * 4;
    let mut columns = vec![0u32; stride];
    for band in rgba[..height * stride].chunks_mut(block * stride) {
        let rows = band.len() / stride;
        columns.fill(0);
        for row in band.chunks_exact(stride) {
            for (total, &v) in columns.iter_mut().zip(row) {
                *total += u32::from(v);
            }
        }
        for (x, cell) in columns.chunks(block * 4).enumerate() {
            let w = cell.len() / 4;
            let mut sum = [0u32; 4];
            for column in cell.as_chunks::<4>().0 {
                for c in 0..4 {
                    sum[c] += column[c];
                }
            }
            let mean = sum.map(|total| (total / (w * rows) as u32) as u8);
            fill(band, width, x * block, 0, w, rows, mean);
        }
    }
}

const PIXELATES: [(&str, Pixelate); 10] = [
    ("fill_rows", block_average_fill_rows),
    ("u64_sums", block_average_u64),
    ("band_row_sums", block_average_column_sums),
    ("per_cell", pixelate_per_cell),
    ("planar", pixelate_planar),
    ("packed_lanes", pixelate_packed_lanes),
    ("integral_image", pixelate_integral),
    ("copy_first_row", pixelate_copy_first_row),
    ("four_threads", pixelate_threads),
    ("column_totals", pixelate_column_prefix),
];

#[test]
#[ignore = "benchmark"]
fn bench_pixelate() {
    for (w, h) in [(320usize, 200usize), (1920, 1080)] {
        let mut data = patterned(w as u32, h as u32).rgba;
        let mut expected = data.clone();
        block_average(&mut expected, w, h, 12);
        for (name, pixelate) in PIXELATES {
            let mut got = data.clone();
            pixelate(&mut got, w, h, 12);
            assert!(got == expected, "{name}");
        }
        let scale = w * h;
        harness::bench("pixelate", "current", scale, || {
            block_average(black_box(&mut data), w, h, 12);
        });
        for (name, pixelate) in PIXELATES {
            harness::bench("pixelate", name, scale, || {
                pixelate(black_box(&mut data), w, h, 12);
            });
        }
    }
}
