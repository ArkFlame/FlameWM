//! Capture post-processing: X11 reply conversion and region crop.

use std::hint::black_box;
use std::time::Instant;

use super::{Image, Rect, decode_32bpp_in_place};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const MASKS: [u32; 3] = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff];

#[test]
#[ignore = "benchmark"]
fn bench_x11_decode() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let scale = (w * h) as usize;
        let mut data = vec![0x5a_u8; scale * 4];
        harness::bench("x11_decode_32bpp", "current", scale, || {
            decode_32bpp_in_place(black_box(&mut data), MASKS, true);
        });
        harness::bench("x11_decode_32bpp", "swap_bytes", scale, || {
            for pixel in black_box(&mut data).as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
        });
        harness::bench("x11_decode_32bpp", "u32_mask_shift", scale, || {
            for pixel in black_box(&mut data).as_chunks_mut::<4>().0 {
                let v = u32::from_le_bytes(*pixel);
                *pixel =
                    ((v & 0x0000_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16) | 0xff00_0000)
                        .to_le_bytes();
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_crop() {
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let image = Image {
            width: w,
            height: h,
            rgba: vec![0x5a; w as usize * h as usize * 4],
            captured_at: Instant::now(),
        };
        let rect = Rect {
            x: 64,
            y: 64,
            w: w / 4,
            h: h / 4,
        };
        let scale = (w * h) as usize;
        harness::bench("region_crop", "current_with_clone", scale, || {
            black_box(black_box(&image).clone().crop(rect)).ok();
        });
        harness::bench("region_crop", "copy_rows_new_buffer", scale, || {
            let stride = image.width as usize * 4;
            let row = rect.w as usize * 4;
            let mut out = Vec::with_capacity(row * rect.h as usize);
            for y in 0..rect.h as usize {
                let at = (rect.y as usize + y) * stride + rect.x as usize * 4;
                out.extend_from_slice(&black_box(&image.rgba)[at..at + row]);
            }
            black_box(out);
        });
    }
}
