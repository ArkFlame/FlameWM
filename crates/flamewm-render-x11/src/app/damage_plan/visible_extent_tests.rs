use super::*;

#[test]
fn huge_rect_clips_to_region_and_clip_box() {
    let region = PixelRegion {
        x: 10,
        y: 20,
        width: 30,
        height: 40,
    };
    let ((rows_lo, rows_hi), (cols_lo, cols_hi)) =
        visible_extent((0, 0, u32::MAX, u32::MAX), region, None);
    assert_eq!((rows_lo, rows_hi), (20, 60));
    assert_eq!((cols_lo, cols_hi), (10, 40));
    let clip = Some((15, 0, 25, 30));
    let ((rows_lo, rows_hi), (cols_lo, cols_hi)) = visible_extent((0, 0, 100, 100), region, clip);
    assert_eq!((rows_lo, rows_hi), (20, 30));
    assert_eq!((cols_lo, cols_hi), (15, 25));
    let ((lo, hi), _) = visible_extent((1000, 1000, 5, 5), region, None);
    assert!(lo >= hi);
}
