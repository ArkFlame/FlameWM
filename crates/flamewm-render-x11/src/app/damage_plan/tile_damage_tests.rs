use super::*;
use flamewm_render_core::Color;

const VIEW: (u32, u32) = (1920, 1080);

fn tile(x: f32, y: f32, alpha: u8) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x,
            y,
            width: 100.0,
            height: 100.0,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: alpha,
        },
        radius: 0.0,
    }
}

#[test]
fn changed_tile_union_is_its_command_bounds_without_margin() {
    let old = [
        tile(0.0, 0.0, 255),
        tile(500.0, 0.0, 255),
        tile(1000.0, 500.0, 255),
    ];
    let new = [
        tile(0.0, 0.0, 255),
        tile(500.0, 0.0, 128),
        tile(1000.0, 500.0, 255),
    ];
    // `command_bounds` of the 100x100 tile at x=500 is {498,0,104,102}; no extra margin.
    assert_eq!(
        plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
        TileDamage::Strips(vec![PixelRegion {
            x: 498,
            y: 0,
            width: 104,
            height: 102,
        }])
    );
}

#[test]
fn two_distant_tiles_give_two_strips_not_the_bounding_box() {
    let old = [tile(0.0, 0.0, 255), tile(1000.0, 500.0, 255)];
    let new = [tile(0.0, 0.0, 128), tile(1000.0, 500.0, 128)];
    let TileDamage::Strips(strips) =
        plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT)
    else {
        panic!("two small tiles must plan strips");
    };
    assert_eq!(strips.len(), 2);
    let area: u64 = strips.iter().map(|s| s.area()).sum();
    assert!(area * 100 < 1920 * 1080 * 5);
}

#[test]
fn empty_change_plans_empty() {
    let list = [tile(0.0, 0.0, 255), tile(500.0, 0.0, 255)];
    assert_eq!(changed_tile_strips(&list, &list, VIEW), Some(Vec::new()));
    assert_eq!(
        plan_tile_damage(&list, &list, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
        TileDamage::Empty
    );
}

#[test]
fn overlapping_changed_tiles_split_into_disjoint_strips() {
    // Tile at x=0 bounds {0,0,102,102}; tile at x=50 bounds {48,0,104,102}. The union is exact:
    // the first rect plus the part of the second to its right, {102,0,50,102}. No bounding box.
    let old = [tile(0.0, 0.0, 255), tile(50.0, 0.0, 255)];
    let new = [tile(0.0, 0.0, 128), tile(50.0, 0.0, 128)];
    assert_eq!(
        plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
        TileDamage::Strips(vec![
            PixelRegion {
                x: 0,
                y: 0,
                width: 102,
                height: 102,
            },
            PixelRegion {
                x: 102,
                y: 0,
                width: 50,
                height: 102,
            },
        ])
    );
}

#[test]
fn disjoint_union_covers_exactly_the_union() {
    let a = PixelRegion {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    let b = PixelRegion {
        x: 5,
        y: 5,
        width: 10,
        height: 10,
    };
    let out = disjoint_union(vec![a, b]);
    // Inclusion-exclusion: 100 + 100 - 25 = 175, and no two pieces overlap.
    assert_eq!(out.iter().map(|r| r.area()).sum::<u64>(), 175);
    for (i, p) in out.iter().enumerate() {
        for q in &out[i + 1..] {
            assert!(!p.intersects(*q));
        }
    }
    // A corner touch is not an overlap and keeps both pieces as they are.
    let c = PixelRegion {
        x: 10,
        y: 10,
        width: 5,
        height: 5,
    };
    assert_eq!(disjoint_union(vec![a, c]).len(), 2);
}

#[test]
fn strips_above_percent_of_viewport_fall_back_to_full() {
    // Small viewport: the clipped tile bounds {0,0,102,100} are 10200 of 20000 px (51%).
    let small = (200, 100);
    let old = [tile(0.0, 0.0, 255)];
    let new = [tile(0.0, 0.0, 128)];
    assert_eq!(
        plan_tile_damage(&old, &new, small, false, 50),
        TileDamage::Full
    );
    assert!(matches!(
        plan_tile_damage(&old, &new, small, false, 100),
        TileDamage::Strips(_)
    ));
}

#[test]
fn backdrop_refresh_forces_full() {
    let old = [tile(0.0, 0.0, 255)];
    let new = [tile(0.0, 0.0, 128)];
    assert_eq!(
        plan_tile_damage(&old, &new, VIEW, true, TILE_DAMAGE_MAX_PERCENT),
        TileDamage::Full
    );
}

#[test]
fn changed_clip_command_forces_full() {
    let clip = PaintCommand::PushClip {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 50.0,
            height: 50.0,
        },
    };
    let old = [tile(0.0, 0.0, 255), clip, tile(500.0, 0.0, 255)];
    let new = [tile(0.0, 0.0, 255), tile(500.0, 0.0, 255)];
    assert_eq!(changed_tile_strips(&old, &new, VIEW), None);
    assert_eq!(
        plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
        TileDamage::Full
    );
}

#[test]
fn moved_unchanged_tile_is_matched_not_repainted() {
    // Swapping two tiles leaves one of them in the common subsequence; only the other side
    // of the swap is unmatched on each list.
    let old = [
        tile(0.0, 0.0, 255),
        tile(1000.0, 500.0, 255),
        tile(500.0, 0.0, 255),
    ];
    let new = [
        tile(0.0, 0.0, 255),
        tile(500.0, 0.0, 255),
        tile(1000.0, 500.0, 255),
    ];
    let (old_flags, new_flags) = unmatched_command_flags(&old, &new).expect("small lists");
    assert_eq!(old_flags.iter().filter(|f| **f).count(), 1);
    assert_eq!(new_flags.iter().filter(|f| **f).count(), 1);
}

#[test]
fn tile_damage_flag_needs_region_and_explicit_one() {
    assert!(tile_damage_enabled(true, Some("1")));
    assert!(!tile_damage_enabled(true, None));
    assert!(!tile_damage_enabled(true, Some("0")));
    assert!(!tile_damage_enabled(false, Some("1")));
}

#[test]
fn large_list_with_few_changes_marks_only_those() {
    let old: Vec<_> = (0..1800).map(|i| tile(i as f32, 0.0, 255)).collect();
    let mut new = old.clone();
    for i in [3, 600, 1200, 1796] {
        new[i] = tile(i as f32, 0.0, 128);
    }
    let (old_flags, new_flags) = unmatched_command_flags(&old, &new).expect("few edits");
    for flags in [old_flags, new_flags] {
        let changed: Vec<_> = (0..flags.len()).filter(|&i| flags[i]).collect();
        assert_eq!(changed, [3, 600, 1200, 1796]);
    }
}

#[test]
fn diff_matches_a_longest_common_subsequence() {
    // All lists over two commands up to length 5, compared with a quadratic LCS.
    let lists: Vec<Vec<PaintCommand>> = (0..=5u32)
        .flat_map(|len| {
            (0..1u32 << len).map(move |bits| {
                (0..len)
                    .map(|i| tile(0.0, 0.0, (bits >> i & 1) as u8))
                    .collect()
            })
        })
        .collect();
    for old in &lists {
        for new in &lists {
            let mut lcs = vec![vec![0usize; new.len() + 1]; old.len() + 1];
            for (i, a) in old.iter().enumerate() {
                for (j, b) in new.iter().enumerate() {
                    lcs[i + 1][j + 1] = if a == b {
                        lcs[i][j] + 1
                    } else {
                        lcs[i][j + 1].max(lcs[i + 1][j])
                    };
                }
            }
            let (old_flags, new_flags) = unmatched_command_flags(old, new).expect("small");
            let kept = |list: &[PaintCommand], flags: &[bool]| {
                list.iter()
                    .zip(flags)
                    .filter(|(_, changed)| !**changed)
                    .map(|(command, _)| command.clone())
                    .collect::<Vec<_>>()
            };
            let common = kept(old, &old_flags);
            assert_eq!(common, kept(new, &new_flags));
            assert_eq!(common.len(), lcs[old.len()][new.len()]);
        }
    }
}
