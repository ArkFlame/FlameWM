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

/// In-place BGRX to opaque RGBA over a buffer of whole pixels.
pub(crate) type Swizzle = fn(&mut [u8]);

fn swz_word(v: u32) -> u32 {
    (v & 0x0000_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16) | 0xff00_0000
}

fn swz_per_byte(data: &mut [u8]) {
    for pixel in data.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}

fn swz_u32_mask(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = swz_word(u32::from_le_bytes(*pixel)).to_le_bytes();
    }
}

fn swz_u32_rotate(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        let v = u32::from_le_bytes(*pixel).swap_bytes().rotate_right(8);
        *pixel = (v | 0xff00_0000).to_le_bytes();
    }
}

fn swz_u64(data: &mut [u8]) {
    let (pairs, rest) = data.as_chunks_mut::<8>();
    for pair in pairs {
        let v = u64::from_le_bytes(*pair);
        *pair = ((v & 0x0000_ff00_0000_ff00)
            | ((v >> 16) & 0x0000_00ff_0000_00ff)
            | ((v & 0x0000_00ff_0000_00ff) << 16)
            | 0xff00_0000_ff00_0000)
            .to_le_bytes();
    }
    swz_u32_mask(rest);
}

fn swz_u128(data: &mut [u8]) {
    const fn four(word: u32) -> u128 {
        let w = word as u128;
        w | (w << 32) | (w << 64) | (w << 96)
    }
    let (quads, rest) = data.as_chunks_mut::<16>();
    for quad in quads {
        let v = u128::from_le_bytes(*quad);
        *quad = ((v & four(0x0000_ff00))
            | ((v >> 16) & four(0x0000_00ff))
            | ((v & four(0x0000_00ff)) << 16)
            | four(0xff00_0000))
        .to_le_bytes();
    }
    swz_u32_mask(rest);
}

fn swz_array8(data: &mut [u8]) {
    let (blocks, rest) = data.as_chunks_mut::<32>();
    for block in blocks {
        let words = block.as_chunks_mut::<4>().0;
        let out: [u32; 8] = std::array::from_fn(|i| swz_word(u32::from_le_bytes(words[i])));
        for (word, value) in words.iter_mut().zip(out) {
            *word = value.to_le_bytes();
        }
    }
    swz_u32_mask(rest);
}

fn swz_index_table(data: &mut [u8]) {
    const INDEX: [usize; 16] = [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15];
    let (blocks, rest) = data.as_chunks_mut::<16>();
    for block in blocks {
        let source = *block;
        for i in 0..16 {
            block[i] = source[INDEX[i]] | if i & 3 == 3 { 255 } else { 0 };
        }
    }
    swz_u32_mask(rest);
}

fn swz_two_passes(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    for alpha in data.iter_mut().skip(3).step_by(4) {
        *alpha = 255;
    }
}

fn swz_scratch_block(data: &mut [u8]) {
    let mut scratch = [0_u8; 4096];
    for block in data.chunks_mut(scratch.len()) {
        let copy = &mut scratch[..block.len()];
        copy.copy_from_slice(block);
        for (out, source) in block
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(copy.as_chunks::<4>().0)
        {
            *out = [source[2], source[1], source[0], 255];
        }
    }
}

fn swz_threads4(data: &mut [u8]) {
    let part = (data.len() / 4).div_ceil(4).max(1) * 4;
    std::thread::scope(|scope| {
        for chunk in data.chunks_mut(part) {
            scope.spawn(move || swz_u32_mask(chunk));
        }
    });
}

/// Candidates shared by the X11 decode and Wayland screencopy areas.
pub(crate) const SWIZZLES: [(&str, Swizzle); 11] = [
    ("per_byte", swz_per_byte),
    ("u32_mask_shift", swz_u32_mask),
    ("u32_bswap_rotate", swz_u32_rotate),
    ("u64_two_pixels", swz_u64),
    ("u128_four_pixels", swz_u128),
    ("array8_u32", swz_array8),
    ("index_table16", swz_index_table),
    ("two_passes", swz_two_passes),
    ("scratch_block_copy", swz_scratch_block),
    ("threads4_u32", swz_threads4),
    ("channel_array", swz_channels),
];

fn swz_channels(data: &mut [u8]) {
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = [pixel[2], pixel[1], pixel[0], 255];
    }
}

/// Asserts every candidate and `current` against the byte-by-byte result.
pub(crate) fn assert_swizzles(current: impl Fn(&mut [u8])) {
    for pixels in [1_usize, 7, 1027] {
        let source: Vec<u8> = (0..pixels * 4).map(|i| (i * 7 + 3) as u8).collect();
        let mut expected = source.clone();
        swz_per_byte(&mut expected);
        let mut got = source.clone();
        current(&mut got);
        assert_eq!(got, expected, "current {pixels}");
        for (name, swizzle) in SWIZZLES {
            let mut got = source.clone();
            swizzle(&mut got);
            assert_eq!(got, expected, "{name} {pixels}");
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_x11_decode() {
    assert_swizzles(|data| decode_32bpp_in_place(data, MASKS, true));
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let scale = (w * h) as usize;
        let mut data = vec![0x5a_u8; scale * 4];
        harness::bench("x11_decode_32bpp", "current", scale, || {
            decode_32bpp_in_place(black_box(&mut data), MASKS, true);
        });
        for (name, swizzle) in SWIZZLES {
            harness::bench("x11_decode_32bpp", name, scale, || {
                swizzle(black_box(&mut data));
            });
        }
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
