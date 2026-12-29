//! Resize grips and corners follow the scale of the output a window sits on. Titlebar and button
//! rectangles are logical metrics and must not move with the scale.

use super::*;
use flamewm_window_core::resize_chrome::{SCALE_MAX_PCT, SCALE_MIN_PCT, resize_chrome};

/// One output `OUT-1` covering the whole test area at `pct`, primary, with one decorated window.
fn model_at_scale(pct: u32) -> WindowModel {
    let mut model = WindowModel::new(1);
    model.record_output("OUT-1", Rect::new(0, 0, 4000, 4000), pct);
    model.set_primary_output("OUT-1");
    model.add(1, Rect::new(400, 300, 300, 300), 0);
    model
}

#[test]
fn top_and_left_bands_follow_the_output_scale() {
    for pct in (SCALE_MIN_PCT..=SCALE_MAX_PCT).step_by(5) {
        let model = model_at_scale(pct);
        let band = resize_chrome(pct).band_logical();
        let window = model.get(1).unwrap();
        let (frame, rect) = (window.frame(), window.rect);
        let mid_x = f64::from(frame.x + frame.w / 2);
        // Top handle: the first `band` rows of the frame resize, the row below is titlebar drag.
        assert_eq!(
            model.hit(mid_x, f64::from(frame.y + band - 1)),
            Some(Hit::Resize(1)),
            "{pct}%: top handle depth {band}px"
        );
        assert_eq!(
            model.hit(mid_x, f64::from(frame.y + band)),
            Some(Hit::Titlebar(1)),
            "{pct}%: first row past the top handle is titlebar"
        );
        // Left handle on the client rect.
        let mid_y = f64::from(rect.y + 50);
        assert_eq!(
            model.hit(f64::from(rect.x + band - 1), mid_y),
            Some(Hit::Resize(1)),
            "{pct}%: left handle depth {band}px"
        );
        assert_eq!(
            model.hit(f64::from(rect.x + band), mid_y),
            Some(Hit::Client(1)),
            "{pct}%: first column past the left handle is client"
        );
    }
}

#[test]
fn top_left_corner_follows_the_output_scale() {
    for pct in (SCALE_MIN_PCT..=SCALE_MAX_PCT).step_by(5) {
        let model = model_at_scale(pct);
        let corner = resize_chrome(pct).corner_logical();
        let frame = model.get(1).unwrap().frame();
        // The last pixel inside the corner square resizes on both axes.
        let (px, py) = (
            f64::from(frame.x + corner - 1),
            f64::from(frame.y + corner - 1),
        );
        assert_eq!(
            model.hit(px, py),
            Some(Hit::Resize(1)),
            "{pct}%: corner {corner}px"
        );
        let grips = model.grips_for_rect(model.get(1).unwrap().rect);
        let edge = resize_edge_at(frame, model.get(1).unwrap().rect, grips, px, py);
        assert!(edge.left && edge.top, "{pct}%: corner sets both axes");
        // Past the corner square on the frame's top row, the press is a titlebar drag again.
        let past = f64::from(frame.x + corner + 1);
        assert_eq!(
            model.hit(past, f64::from(frame.y + 1)),
            Some(Hit::Resize(1)),
            "{pct}%: top handle still resizes beside the corner"
        );
        assert_eq!(
            model.hit(past, f64::from(frame.y + corner)),
            Some(Hit::Titlebar(1)),
            "{pct}%: titlebar past the corner square"
        );
    }
}

#[test]
fn titlebar_buttons_keep_their_logical_rects_at_every_scale() {
    for pct in (SCALE_MIN_PCT..=SCALE_MAX_PCT).step_by(5) {
        let model = model_at_scale(pct);
        let frame = model.get(1).unwrap().frame();
        for button in [Button::Close, Button::Maximize, Button::Minimize] {
            let rect = button_rect(frame, button);
            let centre = (
                f64::from(rect.x + rect.w / 2),
                f64::from(rect.y + rect.h / 2),
            );
            assert_eq!(
                model.hit(centre.0, centre.1),
                Some(Hit::Button(1, button)),
                "{pct}%: {button:?} centre"
            );
        }
    }
}

#[test]
fn each_window_uses_the_grips_of_the_output_it_is_on() {
    let mut model = WindowModel::new(1);
    model.record_output("LEFT", Rect::new(0, 0, 1000, 1000), 100);
    model.record_output("RIGHT", Rect::new(1000, 0, 1000, 1000), 200);
    model.set_primary_output("LEFT");
    // Centre on RIGHT (x 1100..1400, centre 1250): its band is 5 px at 200 %.
    model.add(1, Rect::new(1100, 300, 300, 300), 0);
    let rect = model.get(1).unwrap().rect;
    let band_200 = resize_chrome(200).band_logical();
    assert_ne!(band_200, resize_chrome(100).band_logical());
    assert_eq!(model.grips_for_rect(rect), Grips::at_scale_pct(200));
    let mid_y = f64::from(rect.y + 50);
    assert_eq!(
        model.hit(f64::from(rect.x + band_200 - 1), mid_y),
        Some(Hit::Resize(1)),
        "RIGHT output: left handle at 200 %"
    );
    assert_eq!(
        model.hit(f64::from(rect.x + band_200), mid_y),
        Some(Hit::Client(1)),
        "RIGHT output: client starts past the 200 % band"
    );
}

#[test]
fn window_without_an_output_report_uses_one_hundred_percent() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(400, 300, 300, 300), 0);
    let rect = model.get(1).unwrap().rect;
    assert_eq!(model.grips_for_rect(rect), Grips::UNIT);
    assert_eq!(
        model.hit(f64::from(rect.x + RESIZE_GRIP - 1), f64::from(rect.y + 50)),
        Some(Hit::Resize(1))
    );
    assert_eq!(
        model.hit(f64::from(rect.x + RESIZE_GRIP), f64::from(rect.y + 50)),
        Some(Hit::Client(1))
    );
}

#[test]
fn rescaling_an_output_bumps_the_revision_and_changes_the_grips() {
    let mut model = model_at_scale(100);
    let before = model.revision();
    let rect = model.get(1).unwrap().rect;
    model.record_output("OUT-1", Rect::new(0, 0, 4000, 4000), 200);
    assert_ne!(model.revision(), before, "hit cache must see the new scale");
    assert_eq!(model.grips_for_rect(rect), Grips::at_scale_pct(200));
    // Re-reporting the same scale is a no-op and keeps the revision.
    let after = model.revision();
    model.record_output("OUT-1", Rect::new(0, 0, 4000, 4000), 200);
    assert_eq!(model.revision(), after);
}
