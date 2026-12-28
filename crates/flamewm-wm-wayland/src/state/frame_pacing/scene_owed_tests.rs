use super::scene_owed_to_output;
use crate::state::redraw::{SceneDamage, merge_scene_damage};

const LEFT: (i32, i32, i32, i32) = (0, 0, 1920, 1080);
const RIGHT: (i32, i32, i32, i32) = (1920, 0, 1920, 1080);

#[test]
fn a_split_scene_change_owes_only_the_outputs_its_rects_touch() {
    let left = SceneDamage::Rect((100, 100, 200, 40));
    let both = Some(merge_scene_damage(
        Some(left),
        SceneDamage::Rect((2000, 100, 200, 40)),
    ));
    assert!(scene_owed_to_output(true, both, LEFT));
    assert!(scene_owed_to_output(true, both, RIGHT));
    let left_only = Some(merge_scene_damage(
        Some(left),
        SceneDamage::Rect((500, 500, 100, 100)),
    ));
    assert!(scene_owed_to_output(true, left_only, LEFT));
    assert!(!scene_owed_to_output(true, left_only, RIGHT));
}

#[test]
fn a_local_scene_change_owes_only_the_output_it_touches() {
    let hover = Some(SceneDamage::Rect((100, 100, 200, 40)));
    assert!(scene_owed_to_output(true, hover, LEFT));
    assert!(!scene_owed_to_output(true, hover, RIGHT));
}

#[test]
fn unscoped_or_unknown_damage_keeps_every_output_owed() {
    assert!(scene_owed_to_output(true, Some(SceneDamage::Full), RIGHT));
    assert!(scene_owed_to_output(true, None, RIGHT));
}

#[test]
fn a_clean_scene_owes_no_output_at_all() {
    let hover = Some(SceneDamage::Rect((100, 100, 200, 40)));
    assert!(!scene_owed_to_output(false, hover, LEFT));
    assert!(!scene_owed_to_output(false, None, RIGHT));
}
