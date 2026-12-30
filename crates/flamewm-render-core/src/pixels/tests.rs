use super::*;

#[test]
fn frame_length_overflow_is_rejected_not_wrapped() {
    assert_eq!(rgba_len(u32::MAX, u32::MAX), None);
    assert_eq!(rgba_len(2, 3), Some(24));
    // An overflowing frame is an error, never a silent no-op or a wrapped length check.
    let mask = [0u8; 1];
    let op = PixelOp::BlendMask {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        mask: &mask,
        color: [255, 255, 255, 255],
    };
    assert!(composite_cpu(&mut [0u8; 4], u32::MAX, u32::MAX, op).is_err());
    assert!(composite_cpu(&mut [0u8; 8], 1, 1, op).is_err());
}

#[test]
fn non_premultiplied_blend_image_source_is_clamped_not_wrapped() {
    // Channel 200 > alpha 100 is out of range; unclamped it wrapped to 99 after adding 155.
    let mut dst = [255u8, 255, 255, 255];
    blend_image_span(&mut dst, &[200, 0, 0, 100]);
    assert_eq!(dst, [255, 155, 155, 255]);
}

#[test]
fn extreme_node_origin_does_not_overflow_the_shape_test() {
    // `px - x` in i32 overflowed for an origin on the far side of the range.
    assert!(!inside_node_shape(i32::MAX, 0, (i32::MIN, 0, 10, 10), 0));
    assert!(!inside_node_shape(i32::MIN, 0, (i32::MAX, 0, 10, 10), 0));
    assert_eq!(
        node_row_span(0, i32::MIN, 4, (0, i32::MAX, 10, 10), 0),
        None
    );
}

#[test]
fn setting_values_parse_case_insensitively_and_default_to_cpu() {
    assert_eq!(
        RenderAcceleration::from_setting("GPU"),
        RenderAcceleration::Gpu
    );
    assert_eq!(
        RenderAcceleration::from_setting(" gpu "),
        RenderAcceleration::Gpu
    );
    assert_eq!(
        RenderAcceleration::from_setting("cpu"),
        RenderAcceleration::Cpu
    );
    assert_eq!(
        RenderAcceleration::from_setting("vulkan"),
        RenderAcceleration::Cpu
    );
    assert_eq!(RenderAcceleration::Gpu.as_setting(), "gpu");
}

#[test]
fn inline_mask_alpha_matches_the_table_for_every_coverage() {
    for color in [[200, 10, 90, 180], [0, 0, 0, 255], [9, 8, 7, 1]] {
        let table = mask_alpha_lut(color);
        let mask: Vec<u8> = (0..=255u8).collect();
        let mut via_table = vec![40u8; 256 * 4];
        let mut inline = via_table.clone();
        blend_mask_span_with(&mut via_table, &mask, color, Some(&table));
        blend_mask_span_with(&mut inline, &mask, color, None);
        assert_eq!(inline, via_table, "colour {color:?}");
    }
}

#[test]
fn small_and_large_masks_composite_identically() {
    // A 4x4 mask (16 px) takes the inline path; a 32x16 mask (512 px) builds the table.
    for (w, h) in [(4u32, 4u32), (32, 16)] {
        let (fw, fh) = (40u32, 20u32);
        let color = [30, 200, 60, 128];
        let mask: Vec<u8> = (0..w * h).map(|i| (i * 37 % 256) as u8).collect();
        let start: Vec<u8> = (0..fw * fh * 4).map(|i| (i * 11 % 253) as u8).collect();
        let mut got = start.clone();
        composite_cpu(
            &mut got,
            fw,
            fh,
            PixelOp::BlendMask {
                x: 2,
                y: 3,
                width: w,
                height: h,
                mask: &mask,
                color,
            },
        )
        .expect("mask");
        let mut want = start;
        let table = mask_alpha_lut(color);
        for row in 0..h as usize {
            let base = (3 + row) * fw as usize * 4 + 2 * 4;
            blend_mask_span_with(
                &mut want[base..base + w as usize * 4],
                &mask[row * w as usize..(row + 1) * w as usize],
                color,
                Some(&table),
            );
        }
        assert_eq!(got, want, "mask {w}x{h}");
    }
}

#[test]
fn radius_is_clamped_and_stroke_inset_shrinks_the_corner() {
    let rect = RoundedRect {
        x: 2,
        y: 3,
        width: 10,
        height: 6,
        radius: 9,
    };
    assert_eq!(rect.normalized().radius, 3);
    let inner = rect.normalized().inset(1);
    assert_eq!(
        inner,
        RoundedRect {
            x: 3,
            y: 4,
            width: 8,
            height: 4,
            radius: 2
        }
    );
}

/// CPU-only backend: the default `paint_batch` runs its blend ops through `composite_cpu`.
struct Cpu;

impl PixelBackend for Cpu {
    fn blur_rgba(&mut self, _: &mut [u8], _: u32, _: u32, _: f32) -> Result<(), String> {
        Ok(())
    }

    fn fill_rounded_rect(
        &mut self,
        _: &mut [u8],
        _: u32,
        _: u32,
        _: RoundedRect,
        _: Option<RoundedRect>,
        _: [u8; 4],
    ) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn blend_mask_tints_coverage_and_skips_pixels_outside_the_frame() {
    // Three opaque grey pixels. The mask starts one column left of the frame, so its first
    // column is skipped and its second column (coverage 128) lands on pixel 0.
    let mut frame = [100, 100, 100, 255, 100, 100, 100, 255, 100, 100, 100, 255];
    let op = PixelOp::BlendMask {
        x: -1,
        y: 0,
        width: 2,
        height: 1,
        mask: &[255, 128],
        color: [200, 0, 0, 255],
    };
    Cpu.paint_batch(&mut frame, 3, 1, &[op])
        .expect("mask blends");
    assert_eq!(&frame[0..4], &[150, 50, 50, 255]);
    assert_eq!(&frame[4..], &[100, 100, 100, 255, 100, 100, 100, 255]);
}

/// The float rule the integer spans replaced, per pixel.
fn float_composite(
    pixels: &mut [u8],
    width: u32,
    op: PixelOp<'_>,
    x: i32,
    y: i32,
    rect_w: u32,
    rect_h: u32,
) {
    for row in 0..rect_h {
        for col in 0..rect_w {
            let (fx, fy) = (x + col as i32, y + row as i32);
            if fx < 0
                || fy < 0
                || fx >= width as i32
                || fy >= (pixels.len() / 4 / width as usize) as i32
            {
                continue;
            }
            let s = (row * rect_w + col) as usize;
            let i = (fy as usize * width as usize + fx as usize) * 4;
            let dst = &mut pixels[i..i + 4];
            match op {
                PixelOp::BlendMask { mask, color, .. } => {
                    let a = f32::from(color[3]) * f32::from(mask[s]) / 65_025.0;
                    for c in 0..3 {
                        dst[c] =
                            (f32::from(color[c]) * a + f32::from(dst[c]) * (1.0 - a)).round() as u8;
                    }
                    dst[3] = (a * 255.0 + f32::from(dst[3]) * (1.0 - a)).round() as u8;
                }
                PixelOp::BlendImage { rgba, .. } => {
                    let src = &rgba[s * 4..s * 4 + 4];
                    let a = f32::from(src[3]) / 255.0;
                    for c in 0..3 {
                        dst[c] = (f32::from(src[c]) + f32::from(dst[c]) * (1.0 - a)).round() as u8;
                    }
                    dst[3] = (f32::from(src[3]) + f32::from(dst[3]) * (1.0 - a)).round() as u8;
                }
                _ => {}
            }
        }
    }
}

#[test]
fn integer_blend_spans_stay_within_one_level_of_the_float_rule() {
    let (width, height) = (23_u32, 17_u32);
    let base: Vec<u8> = (0..width * height * 4)
        .map(|i| (i * 37 % 256) as u8)
        .collect();
    let mask: Vec<u8> = (0..12 * 9).map(|i| (i * 29 % 256) as u8).collect();
    let rgba: Vec<u8> = (0..12 * 9)
        .flat_map(|i| {
            let a = (i * 53 % 256) as u8;
            [a / 2, (a / 3), (a / 5), a]
        })
        .collect();
    for (x, y) in [(-4, -3), (0, 0), (15, 10), (20, 14), (-20, 5)] {
        for color in [[200, 10, 90, 255], [30, 200, 60, 128], [0, 0, 0, 1]] {
            let op = PixelOp::BlendMask {
                x,
                y,
                width: 12,
                height: 9,
                mask: &mask,
                color,
            };
            let mut got = base.clone();
            composite_cpu(&mut got, width, height, op).expect("mask");
            let mut want = base.clone();
            float_composite(&mut want, width, op, x, y, 12, 9);
            for (g, w) in got.iter().zip(&want) {
                assert!(
                    g.abs_diff(*w) <= 1,
                    "mask at {x},{y} colour {color:?}: {g} vs {w}"
                );
            }
        }
        let op = PixelOp::BlendImage {
            x,
            y,
            width: 12,
            height: 9,
            rgba: &rgba,
        };
        let mut got = base.clone();
        composite_cpu(&mut got, width, height, op).expect("image");
        let mut want = base.clone();
        float_composite(&mut want, width, op, x, y, 12, 9);
        for (g, w) in got.iter().zip(&want) {
            assert!(g.abs_diff(*w) <= 1, "image at {x},{y}: {g} vs {w}");
        }
    }
}

#[test]
fn blend_image_is_premultiplied_source_over() {
    let mut frame = [0, 0, 0, 255, 0, 0, 0, 255];
    let op = PixelOp::BlendImage {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        rgba: &[128, 0, 0, 128],
    };
    Cpu.paint_batch(&mut frame, 2, 1, &[op])
        .expect("image blends");
    assert_eq!(&frame[0..4], &[128, 0, 0, 255]);
    assert_eq!(&frame[4..], &[0, 0, 0, 255]);
}

#[test]
fn a_failing_blend_leaves_the_frame_untouched() {
    let mut frame = [9_u8; 8];
    let ops = [
        PixelOp::FillRoundedRect {
            outer: RoundedRect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
                radius: 0,
            },
            hole: None,
            color: [1, 2, 3, 255],
        },
        PixelOp::BlendMask {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            mask: &[255],
            color: [0, 0, 0, 255],
        },
    ];
    assert!(Cpu.paint_batch(&mut frame, 2, 1, &ops).is_err());
    assert_eq!(
        frame, [9_u8; 8],
        "an error must not commit the earlier fill"
    );
}

/// Deterministic frame contents for the copy-path tests.
fn patterned_frame(width: u32, height: u32) -> Vec<u8> {
    (0..width as usize * height as usize * 4)
        .map(|i| (i * 37 % 251) as u8)
        .collect()
}

/// Asserts that `paint_batch` on a `SoftPixels` gives the bytes of a whole-frame run.
fn assert_copy_matches_reference(width: u32, height: u32, ops: &[PixelOp<'_>]) {
    let frame = patterned_frame(width, height);
    let mut want = frame.clone();
    let mut region = Vec::new();
    apply_ops_to_scratch(
        &mut crate::soft::SoftPixels::new(),
        &mut want,
        &mut region,
        width,
        height,
        ops,
    )
    .expect("whole-frame reference");
    let mut got = frame;
    crate::soft::SoftPixels::new()
        .paint_batch(&mut got, width, height, ops)
        .expect("copied batch");
    assert_eq!(got, want);
}

#[test]
fn backdrop_batch_copies_only_its_clip_and_matches_the_whole_frame() {
    let ops = [
        PixelOp::FillRoundedRect {
            outer: RoundedRect {
                x: 1,
                y: 1,
                width: 30,
                height: 20,
                radius: 6,
            },
            hole: None,
            color: [200, 30, 30, 255],
        },
        PixelOp::BackdropBlur {
            clip: (6, 4, 18, 12),
            node: (9, 6, 12, 9),
            corner: 4,
            radius: 3.0,
        },
        PixelOp::BlendMask {
            x: -2,
            y: 14,
            width: 4,
            height: 3,
            mask: &[255; 12],
            color: [0, 0, 255, 200],
        },
        PixelOp::FillRoundedRectClipped {
            outer: RoundedRect {
                x: 0,
                y: 0,
                width: 40,
                height: 30,
                radius: 8,
            },
            hole: None,
            color: [10, 200, 10, 128],
            clip: (20, 15, 15, 14),
        },
    ];
    assert_copy_matches_reference(40, 30, &ops);
}

#[test]
fn backdrop_footprint_is_the_clip_not_the_frame() {
    let ops = [PixelOp::BackdropBlur {
        clip: (10, 12, 20, 8),
        node: (0, 0, 40, 40),
        corner: 6,
        radius: 4.0,
    }];
    assert_eq!(batch_bounds(64, 48, &ops), Some((10, 12, 30, 20)));
}

#[test]
fn blur_batch_keeps_the_whole_frame_path_and_matches() {
    let ops = [
        PixelOp::BackdropBlur {
            clip: (2, 2, 10, 10),
            node: (2, 2, 10, 10),
            corner: 3,
            radius: 2.0,
        },
        PixelOp::Blur { radius: 2.0 },
    ];
    assert_eq!(batch_bounds(24, 20, &ops), None);
    assert_copy_matches_reference(24, 20, &ops);
}

#[test]
fn noop_and_off_frame_ops_leave_the_frame_as_it_was() {
    let ops = [
        PixelOp::BlendMask {
            x: 100,
            y: 100,
            width: 2,
            height: 2,
            mask: &[9; 4],
            color: [1, 2, 3, 255],
        },
        PixelOp::BackdropBlur {
            clip: (0, 0, 0, 5),
            node: (0, 0, 8, 8),
            corner: 0,
            radius: 2.0,
        },
    ];
    let frame = patterned_frame(8, 8);
    let mut got = frame.clone();
    crate::soft::SoftPixels::new()
        .paint_batch(&mut got, 8, 8, &ops)
        .expect("no-op batch");
    assert_eq!(got, frame);
}

#[test]
fn failing_backdrop_leaves_the_frame_untouched() {
    // The clip (2..10) leaves the 8-pixel frame, so the batch fails after the fill.
    let ops = [
        PixelOp::FillRoundedRect {
            outer: RoundedRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
                radius: 0,
            },
            hole: None,
            color: [255, 255, 255, 255],
        },
        PixelOp::BackdropBlur {
            clip: (2, 2, 8, 8),
            node: (0, 0, 8, 8),
            corner: 0,
            radius: 2.0,
        },
    ];
    let frame = patterned_frame(8, 8);
    let mut got = frame.clone();
    assert!(
        crate::soft::SoftPixels::new()
            .paint_batch(&mut got, 8, 8, &ops)
            .is_err()
    );
    assert_eq!(got, frame);
}

#[test]
fn swar_image_blend_matches_the_per_channel_blend() {
    fn reference(pixel: &mut [u8; 4], src: [u8; 4]) {
        match src[3] {
            0 => {}
            255 => *pixel = src,
            alpha => {
                let inverse = u32::from(255 - alpha);
                for channel in 0..3 {
                    let colour = u32::from(src[channel].min(alpha));
                    pixel[channel] = (colour + div255(u32::from(pixel[channel]) * inverse)) as u8;
                }
                pixel[3] = (u32::from(alpha) + div255(u32::from(pixel[3]) * inverse)) as u8;
            }
        }
    }
    // Every alpha against every destination byte, with source colour both under and over alpha.
    for alpha in 0..=255u8 {
        for under in 0..=255u8 {
            let src = [under, alpha, 255 - under, alpha];
            let start = [under, 255 - under, under ^ 0x5a, under];
            let mut actual = start;
            let mut expected = start;
            blend_image_span(&mut actual, &src);
            reference(&mut expected, src);
            assert_eq!(actual, expected, "alpha {alpha} under {under}");
        }
    }
    // An unaligned span with a partial trailing pixel.
    let src: Vec<u8> = (0..40u32).map(|i| (i * 53) as u8).collect();
    let mut actual: Vec<u8> = (0..40u32).map(|i| (i * 29 + 3) as u8).collect();
    let mut expected = actual.clone();
    blend_image_span(&mut actual[1..], &src[3..]);
    for (pixel, s) in expected[1..]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src[3..].as_chunks::<4>().0)
    {
        reference(pixel, *s);
    }
    assert_eq!(actual, expected);
}
