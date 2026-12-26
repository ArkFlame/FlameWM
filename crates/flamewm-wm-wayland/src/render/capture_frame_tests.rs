//! The desktop capture is one primary-sized texture in the primary's own frame. A translucent
//! consumer on the primary must land inside it at its real texel, and a consumer on another head
//! must land outside it, whatever the layout order and wherever the primary sits.
//!
//! Each case is a primary `Rect` (layout logical px) at a scale, plus a consumer rect. The expected
//! values are worked out from the layout, not from the code under test.
use super::*;

/// Whether a logical layout `rect`, drawn at the primary's `scale`, has any texel in the capture.
/// Uses the same bounds the consumer clip uses (`capture_bounds`).
fn reads_capture(rect: Rect, primary: Rect, scale: f64, size: Size<i32, Physical>) -> bool {
    client_backdrop_rect(rect, scale)
        .intersection(capture_bounds(primary, scale, size))
        .is_some_and(|hit| hit.size.w > 0 && hit.size.h > 0)
}

fn texel_rect(rect: Rect, primary: Rect, scale: f64) -> (i32, i32, i32, i32) {
    let local = capture_local_rect(rect, primary, scale);
    (local.loc.x, local.loc.y, local.size.w, local.size.h)
}

#[test]
fn primary_at_origin_125_maps_popup_to_its_own_texels() {
    // eDP-1 at 125%, logical 1536x864 at (0,0), physical capture 1920x1080.
    let primary = Rect::new(0, 0, 1536, 864);
    let size = Size::from((1920, 1080));
    // (100,50) -> (125,62.5) rounds to (125,63); (300,150) -> (375,187.5) rounds to (375,188).
    assert_eq!(
        texel_rect(Rect::new(100, 50, 200, 100), primary, 1.25),
        (125, 63, 250, 125)
    );
    assert!(reads_capture(
        Rect::new(100, 50, 200, 100),
        primary,
        1.25,
        size
    ));
}

#[test]
fn primary_right_of_secondary_125_is_offset_by_its_origin() {
    // Secondary 1360x768 at 100% on the left; primary eDP-1 at 125% starts at logical x=1360,
    // physical x=1700. The capture is the primary alone, so its origin is subtracted.
    let primary = Rect::new(1360, 0, 1536, 864);
    let size = Size::from((1920, 1080));
    // Popup at logical (1400,100): device (1750,125), minus origin (1700,0) -> texel (50,125).
    assert_eq!(
        texel_rect(Rect::new(1400, 100, 200, 100), primary, 1.25),
        (50, 125, 250, 125)
    );
    // A popup on the 100% head at logical (100,100) is left of the primary: no texel.
    assert!(!reads_capture(
        Rect::new(100, 100, 300, 200),
        primary,
        1.25,
        size
    ));
}

#[test]
fn primary_left_of_secondary_100_reads_only_its_own_width() {
    // Primary 1360x768 at 100% at the origin; the 125% head starts at logical x=1360.
    let primary = Rect::new(0, 0, 1360, 768);
    let size = Size::from((1360, 768));
    assert_eq!(
        texel_rect(Rect::new(1000, 400, 200, 100), primary, 1.0),
        (1000, 400, 200, 100)
    );
    // A popup on the 125% head at logical x=1400 is past the primary's right edge.
    assert!(!reads_capture(
        Rect::new(1400, 100, 200, 100),
        primary,
        1.0,
        size
    ));
}

#[test]
fn primary_below_secondary_125_is_offset_vertically() {
    // Secondary 1360x768 at 100% at the top; primary at 125% starts at logical y=768, physical
    // y=960.
    let primary = Rect::new(0, 768, 1536, 864);
    let size = Size::from((1920, 1080));
    // Popup at logical (100,800): device (125,1000), minus origin (0,960) -> texel (125,40).
    assert_eq!(
        texel_rect(Rect::new(100, 800, 200, 100), primary, 1.25),
        (125, 40, 250, 125)
    );
    // A popup on the secondary above (logical y=100) has a negative texel row: not read.
    assert!(!reads_capture(
        Rect::new(100, 100, 200, 100),
        primary,
        1.25,
        size
    ));
}

#[test]
fn primary_at_offset_100_with_secondary_125_on_its_right() {
    // Both at a shared origin row: primary 1360x768 at 100% starts at (1920,0) logically, the
    // 125% head is on its right. Texels are primary-relative, so the offset is subtracted.
    let primary = Rect::new(1920, 0, 1360, 768);
    let size = Size::from((1360, 768));
    assert_eq!(
        texel_rect(Rect::new(1950, 20, 100, 50), primary, 1.0),
        (30, 20, 100, 50)
    );
    // The 125% head at logical x=3280 is right of the primary.
    assert!(!reads_capture(
        Rect::new(3300, 20, 100, 50),
        primary,
        1.0,
        size
    ));
}
