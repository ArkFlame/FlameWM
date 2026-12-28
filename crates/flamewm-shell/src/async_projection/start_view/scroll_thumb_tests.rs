use super::*;

#[test]
fn scroll_thumb_hidden_when_rows_fit_and_tracks_offset() {
    assert_eq!(start_scroll_thumb_geometry(4, 0, 288.0), None);
    assert_eq!(start_scroll_thumb_geometry(0, 0, 288.0), None);
    let (top, height) = start_scroll_thumb_geometry(16, 0, 288.0).expect("scrolls");
    assert_eq!((top, height), (0.0, 144.0));
    let (top_end, _) = start_scroll_thumb_geometry(16, 8, 288.0).expect("scrolls");
    assert!((top_end - 144.0).abs() < 1e-3);
    let (_, tiny) = start_scroll_thumb_geometry(1000, 0, 288.0).expect("scrolls");
    assert_eq!(tiny, START_SCROLL_MIN_THUMB_PX);
}
