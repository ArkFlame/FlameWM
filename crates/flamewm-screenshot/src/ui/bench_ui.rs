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

#[test]
#[ignore = "benchmark"]
fn bench_overlay_fit() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let source = image(w, h);
        let (dw, dh) = (w * 3 / 4, h * 3 / 4);
        let scale = (dw * dh) as usize;
        harness::bench("overlay_fit", "current", scale, || {
            black_box(fit(black_box(&source), dw, dh));
        });
        harness::bench("overlay_fit", "u32_gather_extend", scale, || {
            let (sw, sh) = (w as usize, h as usize);
            let columns: Vec<usize> = (0..dw as usize).map(|x| x * sw / dw as usize).collect();
            let (pixels, _) = black_box(&source.rgba).as_chunks::<4>();
            let mut out: Vec<[u8; 4]> = Vec::with_capacity(scale);
            for y in 0..dh as usize {
                let row = &pixels[(y * sh / dh as usize) * sw..][..sw];
                out.extend(columns.iter().map(|&x| row[x]));
            }
            black_box(out);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_overlay_upload() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let source = image(w, h);
        let scale = (w * h) as usize;
        let stride = w as usize * 4;
        // The 64 KiB staging batch `put_image` uses.
        let rows = (65_536 / stride).max(1);
        let mut buffer = vec![0u8; stride * rows];
        for (name, dim) in [("current_plain", false), ("current_dim", true)] {
            harness::bench("overlay_upload", name, scale, || {
                for start in (0..h as usize - rows + 1).step_by(rows) {
                    black_box(pack_rows(
                        &source,
                        &mut buffer,
                        start,
                        rows,
                        stride,
                        32,
                        [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                        true,
                        dim,
                    ))
                    .ok();
                }
            });
        }
        harness::bench("overlay_upload", "direct_bgr_swizzle", scale, || {
            for chunk in black_box(&source.rgba).chunks_exact(stride * rows) {
                for (dst, src) in buffer
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(chunk.as_chunks::<4>().0)
                {
                    *dst = [src[2], src[1], src[0], 0];
                }
                black_box(&mut buffer);
            }
        });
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

#[test]
#[ignore = "benchmark"]
fn bench_pixelate() {
    for (w, h) in [(320usize, 200usize), (1920, 1080)] {
        let mut data = vec![0x5a_u8; w * h * 4];
        let scale = w * h;
        harness::bench("pixelate", "current", scale, || {
            block_average(black_box(&mut data), w, h, 12);
        });
        harness::bench("pixelate", "u64_sums", scale, || {
            block_average_u64(black_box(&mut data), w, h, 12);
        });
        harness::bench("pixelate", "band_row_sums", scale, || {
            block_average_column_sums(black_box(&mut data), w, h, 12);
        });
    }
}
