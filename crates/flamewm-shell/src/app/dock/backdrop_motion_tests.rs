use super::{backdrop_key_rect, backdrop_settles, dock_offset_moving};
use flamewm_shell::effect_deps::{BackdropCache, BackdropKey};

const PLACED: (i32, i32, u32, u32) = (100, 900, 400, 64);
const MOVED: (i32, i32, u32, u32) = (100, 960, 400, 64);

fn key(rect: (i32, i32, u32, u32), opacity: u8, blur: u8) -> BackdropKey {
    BackdropKey {
        rect,
        opacity,
        blur,
        generation: 0,
        live: false,
    }
}

#[test]
fn offset_is_moving_only_strictly_between_shown_and_hidden() {
    assert!(!dock_offset_moving(0.0));
    assert!(!dock_offset_moving(1.0));
    assert!(dock_offset_moving(0.001));
    assert!(dock_offset_moving(0.5));
    assert!(dock_offset_moving(0.999));
}

#[test]
fn default_keys_every_tick_on_the_occupied_rect() {
    // Reuse off: a moving tick keys on the rect the dock occupies, never the resting rect.
    assert_eq!(backdrop_key_rect(false, true, PLACED, MOVED), MOVED);
    assert_eq!(backdrop_key_rect(false, false, PLACED, MOVED), MOVED);
    assert_eq!(backdrop_key_rect(false, false, PLACED, PLACED), PLACED);
}

#[test]
fn reuse_keys_moving_frames_on_resting_rect_and_still_frames_on_moved_rect() {
    assert_eq!(backdrop_key_rect(true, true, PLACED, MOVED), PLACED);
    assert_eq!(backdrop_key_rect(true, false, PLACED, MOVED), MOVED);
    // Fully shown: moved equals placed, so the key is the same either way.
    assert_eq!(backdrop_key_rect(true, false, PLACED, PLACED), PLACED);
}

#[test]
fn default_slide_ticks_recapture_each_tick_then_settle_once() {
    let mut cache = BackdropCache::default();
    let mut was_moving = false;
    let mut recomposes = 0;
    // Shown, three slide ticks at distinct offsets, then settled at the shown rect.
    let frames = [
        (false, PLACED),
        (true, (100, 920, 400, 64)),
        (true, (100, 940, 400, 64)),
        (true, (100, 960, 400, 64)),
        (false, PLACED),
    ];
    for (moving, moved) in frames {
        if backdrop_settles(was_moving, moving) {
            cache.clear();
        }
        was_moving = moving;
        let k = key(backdrop_key_rect(false, moving, PLACED, moved), 80, 50);
        if cache.needs_recompose(k) {
            recomposes += 1;
            cache.mark(k);
        }
    }
    // Every tick samples the rect it occupies: one per frame, the settle lands on PLACED.
    assert_eq!(recomposes, 5);
}

#[test]
fn reuse_slide_ticks_share_one_composition_then_settle_recomposes_once() {
    let mut cache = BackdropCache::default();
    let mut was_moving = false;
    let mut recomposes = 0;
    // Shown, three slide ticks, then settled at the shown rect.
    let frames = [
        (false, PLACED),
        (true, PLACED),
        (true, PLACED),
        (true, PLACED),
        (false, PLACED),
    ];
    for (moving, moved) in frames {
        if backdrop_settles(was_moving, moving) {
            cache.clear();
        }
        was_moving = moving;
        let k = key(backdrop_key_rect(true, moving, PLACED, moved), 80, 50);
        if cache.needs_recompose(k) {
            recomposes += 1;
            cache.mark(k);
        }
    }
    // One compose at the first frame, none while sliding, one exact recompose on settle.
    assert_eq!(recomposes, 2);
}

#[test]
fn settle_clears_only_on_the_transition_frame() {
    assert!(backdrop_settles(true, false));
    assert!(!backdrop_settles(false, false));
    assert!(!backdrop_settles(false, true));
    assert!(!backdrop_settles(true, true));
}

#[test]
fn resize_during_or_after_motion_forces_recompose() {
    let mut cache = BackdropCache::default();
    cache.mark(key(PLACED, 80, 50));
    let resized = (PLACED.0, PLACED.1, 480, PLACED.3);
    // Reuse on: the resized resting rect is the key during motion, so it still recomposes.
    assert!(cache.needs_recompose(key(
        backdrop_key_rect(true, true, resized, resized),
        80,
        50
    )));
}

#[test]
fn opacity_or_blur_change_during_motion_forces_recompose() {
    let mut cache = BackdropCache::default();
    cache.mark(key(backdrop_key_rect(true, true, PLACED, MOVED), 80, 50));
    let during = backdrop_key_rect(true, true, PLACED, MOVED);
    assert!(!cache.needs_recompose(key(during, 80, 50)));
    assert!(cache.needs_recompose(key(during, 60, 50)));
    assert!(cache.needs_recompose(key(during, 80, 70)));
}
