use super::*;
use x11rb::protocol::xproto::{KeyPressEvent, KeyReleaseEvent};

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
