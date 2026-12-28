use super::*;
use flamewm_render_core::{Color, ImageTreatment};

const VIEW: (u32, u32) = (200, 100);

fn logical(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn region(x: i32, y: i32, width: u32, height: u32) -> PixelRegion {
    PixelRegion {
        x,
        y,
        width,
        height,
    }
}

fn ink() -> Color {
    Color {
        r: 1,
        g: 2,
        b: 3,
        a: 255,
    }
}

#[test]
fn device_pixel_region_rounds_outward_at_each_scale() {
    let rect = logical(10.0, 10.0, 20.0, 10.0);
    // Unit scale is the logical rect with no guard.
    assert_eq!(
        device_pixel_region(rect, 1.0, VIEW),
        Some(region(10, 10, 20, 10))
    );
    // 1.25: {12.5, 12.5, 25, 12.5} grown by the 1 px guard -> {11.5, 11.5, 27, 14.5}.
    assert_eq!(
        device_pixel_region(rect, 1.25, VIEW),
        Some(region(11, 11, 28, 15))
    );
    // 1.5: {15, 15, 30, 15} grown by the guard -> {14, 14, 32, 17}.
    assert_eq!(
        device_pixel_region(rect, 1.5, VIEW),
        Some(region(14, 14, 32, 17))
    );
    // 2.0: {20, 20, 40, 20} grown by the guard -> {19, 19, 42, 22}.
    assert_eq!(
        device_pixel_region(rect, 2.0, VIEW),
        Some(region(19, 19, 42, 22))
    );
}

#[test]
fn device_pixel_region_handles_fractional_rects() {
    // 3.3 * 1.5 = 4.95 and 1.1 * 1.5 = 1.65: the guarded span 3.95..7.6 rounds to columns 3..8.
    // 2.0 * 1.5 = 3.0 and 1.0 * 1.5 = 1.5: the guarded span 2.0..5.5 rounds to rows 2..6.
    assert_eq!(
        device_pixel_region(logical(3.3, 2.0, 1.1, 1.0), 1.5, VIEW),
        Some(region(3, 2, 5, 4))
    );
    // A rect that starts left of the window is clipped to the viewport origin.
    assert_eq!(
        device_pixel_region(logical(-5.0, -5.0, 10.0, 10.0), 1.0, VIEW),
        Some(region(0, 0, 5, 5))
    );
}

#[test]
fn device_pixel_region_refuses_unusable_scale_and_empty_results() {
    let rect = logical(10.0, 10.0, 20.0, 10.0);
    assert_eq!(device_pixel_region(rect, 0.0, VIEW), None);
    assert_eq!(device_pixel_region(rect, -1.0, VIEW), None);
    assert_eq!(device_pixel_region(rect, f32::NAN, VIEW), None);
    assert_eq!(
        device_pixel_region(logical(300.0, 300.0, 5.0, 5.0), 1.25, VIEW),
        None
    );
}

#[test]
fn unit_scale_bounds_match_the_logical_pads() {
    let fill = PaintCommand::FillRect {
        rect: logical(10.0, 10.0, 20.0, 10.0),
        color: ink(),
        radius: 0.0,
    };
    // Pad 2 px: {8, 8, 24, 14}, the same value the logical formula produced before scaling.
    assert_eq!(command_bounds(&fill, VIEW), Some(region(8, 8, 24, 14)));
    assert_eq!(
        command_bounds_at(&fill, VIEW, 1.0),
        command_bounds(&fill, VIEW)
    );
}

#[test]
fn fill_and_stroke_bounds_follow_the_device_rect() {
    let fill = PaintCommand::FillRect {
        rect: logical(10.0, 10.0, 20.0, 10.0),
        color: ink(),
        radius: 0.0,
    };
    // 1.5: device {15, 15, 30, 15}, pad 2 -> {13, 13, 34, 19}.
    assert_eq!(
        command_bounds_at(&fill, VIEW, 1.5),
        Some(region(13, 13, 34, 19))
    );
    let stroke = PaintCommand::StrokeRect {
        rect: logical(10.0, 10.0, 20.0, 10.0),
        color: ink(),
        width: 1.0,
        radius: 0.0,
    };
    // 0.5: device {5, 5, 10, 5}; reach max(0.5, 0) = 0.5 -> pad 3 -> {2, 2, 16, 11}.
    assert_eq!(
        command_bounds_at(&stroke, VIEW, 0.5),
        Some(region(2, 2, 16, 11))
    );
}

#[test]
fn text_bounds_use_the_device_size_and_origin() {
    let run = PaintCommand::Text {
        x: 10.0,
        y: 50.0,
        color: ink(),
        size: 10.0,
        weight: 400,
        text: "xyz".into(),
        family: None,
    };
    // 1.25: origin (12.5, 62.5), size 12.5 -> top 50, height 37.5 -> bottom 88. The top grows by
    // `text_top_pad` (em 13: ceil(3.25) + 1 = 5) to 45, so the height is 43; the run runs to the
    // right edge of the 200 px window.
    assert_eq!(
        command_bounds_at(&run, VIEW, 1.25),
        Some(region(0, 45, 200, 43))
    );
}

#[test]
fn shadow_pad_uses_the_device_blur_radius() {
    let shadow = |blur: f32| PaintCommand::TextShadow {
        x: 50.0,
        y: 60.0,
        color: ink(),
        size: 12.0,
        weight: 400,
        blur_radius: blur,
        text: "label".into(),
        family: None,
    };
    // Unit scale: radius 2 -> pad ceil(6) + 8 = 14 around origin (50, 60), size 12 -> (24, 34).
    let unit = command_bounds_at(&shadow(2.0), VIEW, 1.0).expect("unit shadow");
    assert_eq!((unit.x, unit.y), (24, 34));
    // 2.0: device radius 4 -> pad 12 + 8 = 20 around origin (100, 120), size 24 -> (56, 76).
    let scaled = command_bounds_at(&shadow(2.0), VIEW, 2.0).expect("scaled shadow");
    assert_eq!((scaled.x, scaled.y), (56, 76));
}

#[test]
fn image_bounds_scale_the_box_before_the_pad() {
    let image = PaintCommand::Image {
        rect: logical(10.4, 20.0, 30.0, 16.0),
        asset: 0,
        node: 0,
        revision: 0,
        treatment: ImageTreatment::Original,
        tint: None,
    };
    // 2.0: device box {20.8, 40, 60, 32}, one pixel of pad -> columns 19..82, rows 39..73.
    assert_eq!(
        command_bounds_at(&image, VIEW, 2.0),
        Some(region(19, 39, 63, 34))
    );
}

#[test]
fn scaled_region_gate_is_opt_in() {
    assert!(!region_scaled_from_env(None));
    assert!(!region_scaled_from_env(Some("0")));
    assert!(region_scaled_from_env(Some("1")));
    assert!(region_scale_allowed(1.0));
    assert_eq!(region_scale_allowed(1.25), region_scaled_enabled());
}
