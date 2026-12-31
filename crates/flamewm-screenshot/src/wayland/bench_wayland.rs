//! Wayland screencopy channel swap, run on every captured frame.

use std::hint::black_box;

use super::xrgb_to_rgba_in_place;
use crate::capture::bench_capture::{SWIZZLES, assert_swizzles};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_screencopy_swap() {
    assert_swizzles(|data| {
        let pixels = (data.len() / 4) as u32;
        assert!(xrgb_to_rgba_in_place(data, pixels, 1, false));
    });
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let scale = (w * h) as usize;
        let mut data = vec![0x5a_u8; scale * 4];
        for (name, invert) in [("current", false), ("current_y_invert", true)] {
            harness::bench("screencopy_swap", name, scale, || {
                black_box(xrgb_to_rgba_in_place(black_box(&mut data), w, h, invert));
            });
        }
        for (name, swizzle) in SWIZZLES {
            harness::bench("screencopy_swap", name, scale, || {
                swizzle(black_box(&mut data));
            });
        }
    }
}

#[test]
fn the_word_swap_matches_the_per_byte_reference() {
    for (w, h) in [(1u32, 1u32), (1, 4), (3, 3), (4, 5), (7, 2)] {
        let row = w as usize * 4;
        let src: Vec<u8> = (0..row * h as usize).map(|i| (i * 7 + 3) as u8).collect();
        for invert in [false, true] {
            let mut expected = Vec::with_capacity(src.len());
            for index in 0..h as usize {
                let from = if invert {
                    h as usize - 1 - index
                } else {
                    index
                };
                for px in src[from * row..(from + 1) * row].as_chunks::<4>().0 {
                    expected.extend_from_slice(&[px[2], px[1], px[0], 0xff]);
                }
            }
            let mut got = src.clone();
            assert!(xrgb_to_rgba_in_place(&mut got, w, h, invert));
            assert_eq!(got, expected, "{w}x{h} invert={invert}");
        }
    }
}
