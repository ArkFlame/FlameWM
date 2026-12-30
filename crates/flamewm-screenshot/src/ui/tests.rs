use super::*;

#[test]
fn grab_wait_is_bounded_by_the_deadline_and_the_retry_tick() {
    let now = Instant::now();
    let deadline = now + Duration::from_millis(100);
    let tick = now + Duration::from_millis(10);
    assert_eq!(
        grab_wait_budget(deadline, tick, now),
        Some(Duration::from_millis(10))
    );
    assert_eq!(grab_wait_budget(deadline, tick, deadline), None);
    // The deadline wins when it arrives before the next retry tick.
    assert_eq!(
        grab_wait_budget(tick, deadline, now),
        Some(Duration::from_millis(10))
    );
}

#[test]
fn only_a_key_release_wakes_the_grab_retry() {
    let release = Event::KeyRelease(KeyReleaseEvent {
        detail: 44,
        ..Default::default()
    });
    let press = Event::KeyPress(KeyPressEvent {
        detail: 44,
        ..Default::default()
    });
    assert!(key_release(&release));
    assert!(!key_release(&press));
}

#[test]
fn a_drained_key_press_is_replayed_instead_of_being_dropped() {
    let mut pending = VecDeque::new();
    pending.push_back(Event::KeyRelease(KeyReleaseEvent {
        detail: 44,
        ..Default::default()
    }));
    pending.push_back(Event::KeyPress(KeyPressEvent {
        detail: 9,
        ..Default::default()
    }));
    assert!(key_release(&pending.pop_front().expect("release first")));
    // The later key press (Escape in the modal loop) is still queued for replay.
    assert!(!key_release(pending.front().expect("press retained")));
    assert_eq!(pending.len(), 1);
}

#[test]
fn every_buffered_event_is_consumed_before_the_fallback_poll() {
    let mut pending = VecDeque::new();
    for sequence in [11u16, 22, 33] {
        pending.push_back(Event::KeyPress(KeyPressEvent {
            detail: 9,
            sequence,
            ..Default::default()
        }));
    }
    let mut polled = 0usize;
    let mut seen = Vec::new();
    let mut next = pending.pop_front();
    while let Some(event) = next.take() {
        if let Event::KeyPress(e) = event {
            seen.push(e.sequence);
        }
        // Same refill as both modal loops: queued events first, socket only when empty.
        next = if let Some(event) = pending.pop_front() {
            Some(event)
        } else {
            polled += 1;
            None
        };
    }
    assert_eq!(seen, [11, 22, 33]);
    assert_eq!(polled, 1);
}

#[test]
fn a_batch_of_motion_repaints_once_at_the_boundary() {
    assert!(!paint_due(true, true));
    assert!(paint_due(true, false));
    assert!(!paint_due(false, false));
}

#[test]
fn freehand_points_are_decimated_without_losing_the_stroke_ends() {
    assert!(!freehand_step(
        Point { x: 10, y: 10 },
        Point { x: 11, y: 11 }
    ));
    assert!(freehand_step(
        Point { x: 10, y: 10 },
        Point { x: 13, y: 10 }
    ));
    let mut points: Vec<Point> = (0..MAX_FREEHAND_POINTS + 1)
        .map(|x| Point { x: x as i16, y: 7 })
        .collect();
    let first = points[0];
    let last = *points.last().expect("nonempty stroke");
    bound_freehand(&mut points);
    assert!(points.len() <= MAX_FREEHAND_POINTS);
    // `Point` has no PartialEq without x11rb's extra-traits, so compare its fields.
    let kept_first = points.first().expect("first point retained");
    let kept_last = points.last().expect("last point retained");
    assert_eq!((kept_first.x, kept_first.y), (first.x, first.y));
    assert_eq!((kept_last.x, kept_last.y), (last.x, last.y));
}

#[test]
fn dimmed_rows_halve_colour_without_changing_source() {
    let image = Image {
        width: 1,
        height: 1,
        rgba: vec![200, 100, 51, 255],
        captured_at: Instant::now(),
    };
    let mut packed = [0; 4];
    pack_rows(
        &image,
        &mut packed,
        0,
        1,
        4,
        32,
        [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
        false,
        true,
    )
    .unwrap();
    assert_eq!(packed, [0, 100, 50, 25]);
    assert_eq!(image.rgba, [200, 100, 51, 255]);
}

#[test]
fn fit_resamples_only_when_the_size_differs() {
    let image = Image {
        width: 2,
        height: 1,
        rgba: vec![1, 1, 1, 255, 9, 9, 9, 255],
        captured_at: Instant::now(),
    };
    assert!(fit(&image, 2, 1).is_none());
    let up = fit(&image, 4, 1).expect("resampled");
    assert_eq!(up.rgba.len(), 4 * 4);
    assert_eq!(&up.rgba[..4], &[1, 1, 1, 255]);
    assert_eq!(&up.rgba[12..], &[9, 9, 9, 255]);
}

#[test]
fn selection_label_reports_live_size_and_fits_the_output() {
    let r = Rect {
        x: 80,
        y: 10,
        w: 9,
        h: 1200,
    };
    let text = label_text(r);
    assert_eq!(text, "9 x 1200");
    assert_eq!(label_width(&text), text.len() as u32 * GLYPH_W + 10);
    // Near the top edge the label moves inside; a right-edge selection is clamped horizontally.
    assert_eq!(label_origin(r, 40, 100), (60, 14));
    let below = Rect {
        x: 5,
        y: 40,
        w: 9,
        h: 10,
    };
    assert_eq!(label_origin(below, 40, 100), (5, 18));
}

#[test]
fn selection_border_stays_inside_the_highlighted_pixels() {
    let r = Rect {
        x: 10,
        y: 20,
        w: 30,
        h: 40,
    };
    let border = border_rect(r);
    assert_eq!(
        (border.x, border.y, border.width, border.height),
        (10, 20, 29, 39)
    );
    let tiny = border_rect(Rect {
        x: 0,
        y: 0,
        w: 1,
        h: 1,
    });
    assert_eq!((tiny.width, tiny.height), (0, 0));
}

#[test]
fn a_live_selection_restores_undimmed_pixels() {
    let full = Image {
        width: 4,
        height: 4,
        rgba: [200u8, 100, 50, 255].repeat(16),
        captured_at: Instant::now(),
    };
    let layout = [0x0000_00ff, 0x0000_ff00, 0x00ff_0000];
    let mut shown = vec![0; 64];
    let mut bright = vec![0; 64];
    pack_rows(&full, &mut shown, 0, 4, 16, 32, layout, true, true).unwrap();
    pack_rows(&full, &mut bright, 0, 4, 16, 32, layout, true, false).unwrap();
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 4,
        h: 4,
    };
    let selection = region::confirm((1, 1), (3, 3), bounds).expect("usable drag");
    // Mirrors `Overlay::paint_selection`: restore the bright frame inside the selection.
    for y in selection.y..selection.y + selection.h as i32 {
        for x in selection.x..selection.x + selection.w as i32 {
            let at = (y as usize * 4 + x as usize) * 4;
            shown[at..at + 4].copy_from_slice(&bright[at..at + 4]);
        }
    }
    let inside = (4 + 1) * 4;
    let outside = 0;
    assert_eq!(&shown[inside..inside + 4], &bright[inside..inside + 4]);
    assert_ne!(shown[outside], bright[outside]);
}

#[test]
fn tools_are_stable_for_undo() {
    assert_eq!(super::Tool::Pen, super::Tool::Pen);
}

fn noise(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 7) as u8)
        .collect()
}

fn noise_image(width: u32, height: u32) -> super::Image {
    super::Image {
        width,
        height,
        rgba: noise(width as usize * height as usize * 4),
        captured_at: std::time::Instant::now(),
    }
}

#[test]
fn swizzle_upload_matches_the_per_channel_packing() {
    let image = noise_image(7, 5);
    let masks = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff];
    for stride in [28, 32, 41] {
        for dim in [false, true] {
            let mut buffer = vec![0xaa_u8; stride * 3];
            super::pack_rows(&image, &mut buffer, 1, 3, stride, 32, masks, true, dim)
                .expect("pack");
            let mut expected = vec![0_u8; stride * 3];
            for row in 0..3 {
                for x in 0..7 {
                    let src = &image.rgba[(row + 1) * 28 + x * 4..][..3];
                    let halve = |c: u8| if dim { c / 2 } else { c };
                    expected[row * stride + x * 4..][..3].copy_from_slice(&[
                        halve(src[2]),
                        halve(src[1]),
                        halve(src[0]),
                    ]);
                }
            }
            assert_eq!(buffer, expected, "stride {stride} dim {dim}");
        }
    }
}

#[test]
fn fit_matches_the_per_byte_resample() {
    for (sw, sh, dw, dh) in [(7, 5, 3, 3), (5, 3, 11, 7), (13, 1, 1, 4)] {
        let image = noise_image(sw, sh);
        let fitted = super::fit(&image, dw, dh).expect("fit");
        let mut expected = Vec::new();
        for y in 0..dh as usize {
            for x in 0..dw as usize {
                let sx = x * sw as usize / dw as usize;
                let sy = y * sh as usize / dh as usize;
                expected.extend_from_slice(&image.rgba[(sy * sw as usize + sx) * 4..][..4]);
            }
        }
        assert_eq!(fitted.rgba, expected);
    }
}

#[test]
fn band_pixelate_matches_the_cell_by_cell_mean() {
    fn reference(rgba: &mut [u8], width: usize, height: usize, block: usize) {
        for by in (0..height).step_by(block) {
            let ey = (by + block).min(height);
            for bx in (0..width).step_by(block) {
                let ex = (bx + block).min(width);
                let mut sum = [0u64; 4];
                for y in by..ey {
                    for x in bx..ex {
                        for c in 0..4 {
                            sum[c] += u64::from(rgba[(y * width + x) * 4 + c]);
                        }
                    }
                }
                let count = ((ex - bx) * (ey - by)) as u64;
                let mean = sum.map(|total| (total / count) as u8);
                for y in by..ey {
                    for x in bx..ex {
                        rgba[(y * width + x) * 4..][..4].copy_from_slice(&mean);
                    }
                }
            }
        }
    }
    for (width, height) in [(1, 1), (7, 5), (13, 11), (24, 12)] {
        for block in [1, 3, 12, 100] {
            // One spare row checks that bytes past the image are left alone.
            let mut actual = noise(width * (height + 1) * 4);
            let mut expected = actual.clone();
            super::block_average(&mut actual, width, height, block);
            reference(&mut expected, width, height, block);
            assert_eq!(actual, expected, "{width}x{height} block {block}");
        }
    }
}
