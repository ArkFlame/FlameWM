#![allow(clippy::items_after_statements)] // test and bench scaffolding
use super::*;

#[test]
fn opaque_argb_bytes_swap_rgb_to_little_endian_bgra() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        opaque_argb_bytes(&[0x11, 0x22, 0x33, 0x00]),
        vec![0x33, 0x22, 0x11, 0xff]
    );
}

/// The outline strip upload is premultiplied, so its antialiased arc blends without a fringe:
/// a straight-alpha white at half coverage would otherwise read as full white.
#[test]
fn premultiplied_argb_bytes_scale_channels_by_alpha() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        premultiplied_argb_bytes(&[255, 255, 255, 128]),
        vec![128, 128, 128, 128]
    );
    assert_eq!(
        premultiplied_argb_bytes(&[0x11, 0x22, 0x33, 0]),
        vec![0, 0, 0, 0],
        "a zero-coverage pixel stays fully transparent"
    );
    assert_eq!(
        premultiplied_argb_bytes(&[0x11, 0x22, 0x33, 255]),
        vec![0x33, 0x22, 0x11, 255]
    );
}

/// The popup tile mask: corners of the rounded silhouette lose their alpha, the interior and the
/// straight edges keep it, and radius 0 changes nothing.
#[test]
fn popup_tile_mask_clears_corner_alpha_and_keeps_the_interior() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    let (w, h) = (40_usize, 30_usize);
    let mut rgba: Vec<u8> = (0..w * h).flat_map(|_| [0x33, 0x66, 0x99, 255]).collect();
    super::backdrop::round_popup_rgba(&mut rgba, w, h, 8);
    let alpha = |x: usize, y: usize| rgba[(y * w + x) * 4 + 3];
    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        assert_eq!(alpha(x, y), 0, "corner ({x},{y}) is transparent");
    }
    assert_eq!(alpha(w / 2, 0), 255, "top edge midpoint stays opaque");
    assert_eq!(alpha(w / 2, h / 2), 255, "centre stays opaque");
    // Premultiplied zero: a transparent corner contributes nothing when composited over the scene.
    let argb = premultiplied_argb_bytes(&rgba);
    assert_eq!(&argb[0..4], &[0, 0, 0, 0]);
}

/// Every popup kind (taskbar menu, weather, volume, wifi, start menu, notification) reaches the
/// compositor as an unmanaged surface with a published radius or none. Only a published radius
/// earns the masked desktop tile; no radius, no tile, so the popup's own corners show the scene.
#[test]
fn popup_without_published_radius_gets_no_desktop_tile() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        unmanaged_backdrop_tile(false, false, false, false, 0),
        BackdropTile::None,
        "an opaque popup must not sit on an unmasked wallpaper tile"
    );
}

#[test]
fn popup_with_published_radius_gets_a_masked_tile() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        unmanaged_backdrop_tile(false, false, false, false, 28),
        BackdropTile::Popup(28)
    );
}

#[test]
fn desktop_capture_flat_glass_and_desktop_layer_never_get_a_tile() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        unmanaged_backdrop_tile(true, false, false, false, 28),
        BackdropTile::None
    );
    assert_eq!(
        unmanaged_backdrop_tile(false, true, false, false, 28),
        BackdropTile::None
    );
    assert_eq!(
        unmanaged_backdrop_tile(false, false, true, false, 28),
        BackdropTile::None
    );
}

#[test]
fn dock_keeps_its_own_tile_whatever_its_radius() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(
        unmanaged_backdrop_tile(false, false, false, true, 0),
        BackdropTile::Dock
    );
    assert_eq!(
        unmanaged_backdrop_tile(false, false, false, true, 24),
        BackdropTile::Dock
    );
}

/// The masked tile's transparent corner, composited ("over", premultiplied) onto an opaque window
/// pixel, must leave that window's colour. The wallpaper green the tile was captured from must not
/// reach the corner.
#[test]
fn masked_popup_corner_composites_over_the_window_beneath() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    let (w, h) = (40_usize, 30_usize);
    let mut rgba: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0xff, 0x00, 255]).collect();
    super::backdrop::round_popup_rgba(&mut rgba, w, h, 8);
    let argb = premultiplied_argb_bytes(&rgba);
    // Opaque red window pixel, in the same little-endian BGRA byte order as the tile.
    let window = [0x00_u32, 0x00, 0xff];
    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        let px = &argb[(y * w + x) * 4..(y * w + x) * 4 + 4];
        let inverse = 255 - u32::from(px[3]);
        let out: Vec<u32> = (0..3)
            .map(|c| u32::from(px[c]) + window[c] * inverse / 255)
            .collect();
        assert_eq!(
            out,
            vec![0x00, 0x00, 0xff],
            "corner ({x},{y}) shows the window"
        );
    }
}

#[test]
fn popup_tile_mask_with_radius_zero_is_a_no_op() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    let mut rgba = vec![0x11, 0x22, 0x33, 255, 1, 2, 3, 255];
    let before = rgba.clone();
    super::backdrop::round_popup_rgba(&mut rgba, 2, 1, 0);
    assert_eq!(rgba, before);
}

#[test]
fn crop_clamps_to_the_output_and_samples_the_reduced_capture() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    // Output 8x8 stored at 2x2: stored pixel (x, y) has R = 10 * (2y + x) + 1.
    let pixels: Vec<u8> = (0..4u8).flat_map(|i| [10 * i + 1, 0, 0, 255]).collect();
    let mut decorations = Decorations::default();
    decorations.set_desktop("A", (8, 8), (0, 0).into(), Vec::new(), pixels);
    // The top-left output pixel maps to the top-left stored pixel.
    let corner = decorations
        .crop("A", (0, 0), 1, 1, 1.0)
        .expect("desktop set");
    assert_eq!(corner[0], 1);
    // Past the bottom-right edge every sample clamps to the bottom-right stored pixel.
    let clamped = decorations
        .crop("A", (100, 100), 2, 2, 1.0)
        .expect("desktop set");
    let reds: Vec<u8> = clamped.as_chunks::<4>().0.iter().map(|px| px[0]).collect();
    assert_eq!(reds, vec![31, 31, 31, 31]);
}

#[test]
fn desktop_capture_is_stored_at_reduced_size() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    assert_eq!(stored_size((1280, 800)), (320, 200));
    assert_eq!(
        stored_size((1281, 801)),
        (321, 201),
        "partial blocks round up"
    );
    assert_eq!(stored_size((1, 1)), (1, 1));
}

#[test]
fn strip_downscale_box_averages_blocks_across_strips() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    // 4x8 output in two 4-row strips; the top block is 0, the bottom block is 200 (every channel).
    let width = 4;
    let top = vec![0u8; width * 4 * 4];
    let bottom = vec![200u8; width * 4 * 4];
    let mut stored = vec![0u8; 2 * 4];
    downscale_strip(&top, (width, 0, 4), &mut stored, (1, 2));
    downscale_strip(&bottom, (width, 4, 4), &mut stored, (1, 2));
    assert_eq!(&stored[0..4], &[0, 0, 0, 0]);
    assert_eq!(&stored[4..8], &[200, 200, 200, 200]);
}

/// The opaque fast path must equal the general premultiply for every channel and alpha.
#[test]
fn premultiplied_argb_bytes_match_the_formula_for_every_channel_and_alpha() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    for alpha in 0..=255_u32 {
        for channel in 0..=255_u32 {
            let rgba = [
                channel as u8,
                (255 - channel) as u8,
                (channel / 2) as u8,
                alpha as u8,
            ];
            let scale = |c: u8| ((u32::from(c) * alpha + 127) / 255) as u8;
            assert_eq!(
                super::premultiplied_argb_bytes(&rgba),
                vec![scale(rgba[2]), scale(rgba[1]), scale(rgba[0]), rgba[3]],
                "channel {channel} alpha {alpha}"
            );
        }
    }
}

/// The straightforward per-block average the strip downscale must reproduce exactly, edges included.
fn downscale_reference(
    strip: &[u8],
    (width, y0, rows): (usize, usize, usize),
    stored: &mut [u8],
    (sw, sh): (usize, usize),
) {
    let end = y0 + rows;
    for sy in (y0 / DESKTOP_SCALE)..end.div_ceil(DESKTOP_SCALE).min(sh) {
        for sx in 0..sw {
            let (mut sum, mut count) = ([0u32; 4], 0u32);
            for y in (sy * DESKTOP_SCALE).max(y0)..((sy + 1) * DESKTOP_SCALE).min(end) {
                for x in (sx * DESKTOP_SCALE)..((sx + 1) * DESKTOP_SCALE).min(width) {
                    for c in 0..4 {
                        sum[c] += u32::from(strip[((y - y0) * width + x) * 4 + c]);
                    }
                    count += 1;
                }
            }
            for c in 0..4 {
                stored[(sy * sw + sx) * 4 + c] = ((sum[c] + count / 2) / count.max(1)) as u8;
            }
        }
    }
}

#[test]
fn strip_downscale_matches_the_reference_for_full_and_partial_blocks() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    // Widths and heights that are and are not multiples of the scale, strips split mid-image.
    for (width, height) in [(16_usize, 16_usize), (17, 13), (5, 9), (1, 1), (7, 4)] {
        let sw = width.div_ceil(DESKTOP_SCALE);
        let sh = height.div_ceil(DESKTOP_SCALE);
        let source: Vec<u8> = (0..width * height * 4)
            .map(|i| (i.wrapping_mul(37) ^ (i >> 3)) as u8)
            .collect();
        let (mut fast, mut slow) = (vec![0u8; sw * sh * 4], vec![0u8; sw * sh * 4]);
        let mut y0 = 0;
        while y0 < height {
            let rows = (2 * DESKTOP_SCALE).min(height - y0);
            let strip = &source[y0 * width * 4..(y0 + rows) * width * 4];
            downscale_strip(strip, (width, y0, rows), &mut fast, (sw, sh));
            downscale_reference(strip, (width, y0, rows), &mut slow, (sw, sh));
            y0 += rows;
        }
        assert_eq!(fast, slow, "{width}x{height}");
    }
}

/// A translucent popup's blur tile is built at the popup's device rect. At 125% a 300x40 logical
/// menu is 375x50 device px; a logical-size tile covered only 80% of it.
#[test]
fn popup_tile_uses_the_device_rect_at_125_and_150_percent() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    use crate::model::Rect;
    let rect = Rect::new(100, 200, 300, 40);
    let at_125 = super::client_backdrop_rect(rect, 1.25);
    assert_eq!((at_125.loc.x, at_125.loc.y), (125, 250));
    assert_eq!((at_125.size.w, at_125.size.h), (375, 50));
    let at_150 = super::client_backdrop_rect(rect, 1.5);
    assert_eq!((at_150.loc.x, at_150.loc.y), (150, 300));
    assert_eq!((at_150.size.w, at_150.size.h), (450, 60));
    let at_100 = super::client_backdrop_rect(rect, 1.0);
    assert_eq!((at_100.size.w, at_100.size.h), (300, 40));
}

/// The device radius masks the device-size tile: the corners of a 375x50 tile at 125% (radius 10
/// device px, from a 8 logical radius) are transparent and the centre stays opaque.
#[test]
fn popup_tile_mask_at_125_percent_uses_device_radius() {
    let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
    let (w, h) = (375_usize, 50_usize);
    let mut rgba: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0xff, 0x00, 255]).collect();
    super::backdrop::round_popup_rgba(&mut rgba, w, h, 10);
    let alpha = |x: usize, y: usize| rgba[(y * w + x) * 4 + 3];
    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        assert_eq!(
            alpha(x, y),
            0,
            "corner ({x},{y}) is outside the rounded tile"
        );
    }
    assert_eq!(alpha(w / 2, h / 2), 255, "centre stays opaque");
    assert_eq!(alpha(w / 2, 0), 255, "edge midpoint stays opaque");
}
