use super::x11_target_size;

#[test]
fn entering_fullscreen_covers_the_output_not_the_old_work_area() {
    assert_eq!(
        x11_target_size(true, true, (1920, 1040), (1920, 1080)),
        (1920, 1080)
    );
}

#[test]
fn a_fullscreen_client_keeps_its_own_mode_after_entry() {
    assert_eq!(
        x11_target_size(true, false, (800, 600), (1920, 1080)),
        (800, 600)
    );
    assert_eq!(
        x11_target_size(true, false, (0, 0), (1920, 1080)),
        (1920, 1080)
    );
}

#[test]
fn windowed_x11_takes_the_managed_rect() {
    assert_eq!(
        x11_target_size(false, false, (800, 600), (640, 480)),
        (640, 480)
    );
}
