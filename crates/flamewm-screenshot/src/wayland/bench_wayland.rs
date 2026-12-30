//! Wayland screencopy channel swap, run on every captured frame.

use std::hint::black_box;

use super::xrgb_to_rgba_in_place;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_screencopy_swap() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let scale = (w * h) as usize;
        let mut data = vec![0x5a_u8; scale * 4];
        for (name, invert) in [("current", false), ("current_y_invert", true)] {
            harness::bench("screencopy_swap", name, scale, || {
                black_box(xrgb_to_rgba_in_place(black_box(&mut data), w, h, invert));
            });
        }
        harness::bench("screencopy_swap", "u32_mask_shift", scale, || {
            for pixel in black_box(&mut data).as_chunks_mut::<4>().0 {
                let v = u32::from_le_bytes(*pixel);
                *pixel =
                    ((v & 0x0000_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16) | 0xff00_0000)
                        .to_le_bytes();
            }
        });
        harness::bench("screencopy_swap", "u64_two_pixels", scale, || {
            for pair in black_box(&mut data).as_chunks_mut::<8>().0 {
                let v = u64::from_le_bytes(*pair);
                *pair = ((v & 0x0000_ff00_0000_ff00)
                    | ((v >> 16) & 0x0000_00ff_0000_00ff)
                    | ((v & 0x0000_00ff_0000_00ff) << 16)
                    | 0xff00_0000_ff00_0000)
                    .to_le_bytes();
            }
        });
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
                for px in src[from * row..(from + 1) * row].chunks_exact(4) {
                    expected.extend_from_slice(&[px[2], px[1], px[0], 0xff]);
                }
            }
            let mut got = src.clone();
            assert!(xrgb_to_rgba_in_place(&mut got, w, h, invert));
            assert_eq!(got, expected, "{w}x{h} invert={invert}");
        }
    }
}
