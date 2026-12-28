use super::window_event_mask;
use crate::xlib::{
    BUTTON_PRESS_MASK, EXPOSURE_MASK, KEY_PRESS_MASK, STRUCTURE_NOTIFY_MASK, VISIBILITY_CHANGE_MASK,
};

#[test]
fn every_window_selects_visibility_changes_and_keeps_the_input_masks() {
    let mask = window_event_mask();
    assert_ne!(mask & VISIBILITY_CHANGE_MASK, 0);
    for required in [
        EXPOSURE_MASK,
        STRUCTURE_NOTIFY_MASK,
        BUTTON_PRESS_MASK,
        KEY_PRESS_MASK,
    ] {
        assert_eq!(mask & required, required);
    }
}
