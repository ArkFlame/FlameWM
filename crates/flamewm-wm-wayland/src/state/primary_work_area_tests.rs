use super::*;

const OUTPUT: Rect = Rect::new(0, 0, 1280, 800);

fn inside(rect: Rect) -> bool {
    rect.w >= 0
        && rect.h >= 0
        && rect.x >= 0
        && rect.y >= 0
        && rect.x + rect.w <= OUTPUT.w
        && rect.y + rect.h <= OUTPUT.h
}

#[test]
fn wrapped_negative_zone_falls_back_to_the_full_output() {
    // Negative y and height from a hostile exclusive_zone: no usable zone, so full output.
    assert_eq!(
        primary_work_area(OUTPUT, Rect::new(0, -40, 1280, -800), &[], None),
        OUTPUT
    );
}

#[test]
fn hostile_strut_near_i32_max_keeps_the_area_inside_the_output() {
    let struts = [[0, 0, i32::MAX, i32::MAX]];
    let area = primary_work_area(OUTPUT, Rect::new(0, 0, 1280, 800), &struts, None);
    assert!(inside(area), "{area:?} escaped the output");
    assert_eq!(area.h, 0);
}

#[test]
fn healthy_zone_passes_through_unchanged() {
    let zone = Rect::new(0, 32, 1280, 768);
    assert_eq!(primary_work_area(OUTPUT, zone, &[], None), zone);
}
