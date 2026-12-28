use super::{MAX_PENDING_PAINT_ITEMS, has_paint_queue_room};

#[test]
fn paint_queue_refuses_overflow() {
    assert!(has_paint_queue_room(MAX_PENDING_PAINT_ITEMS - 1));
    assert!(!has_paint_queue_room(MAX_PENDING_PAINT_ITEMS));
    assert!(!has_paint_queue_room(MAX_PENDING_PAINT_ITEMS + 1));
}
