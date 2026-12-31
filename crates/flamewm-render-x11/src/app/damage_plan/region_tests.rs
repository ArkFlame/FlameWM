use super::*;
use crate::app::damage_plan::paint_plan::strips_for_paint;
use crate::app::damage_plan::paint_plan::strips_for_paint_cost;
use flamewm_render_core::Color;

const VIEW: (u32, u32) = (200, 100);

fn fill(x: f32, y: f32, w: f32, h: f32, a: u8) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a,
        },
        radius: 0.0,
    }
}

#[test]
fn resized_marquee_repaints_edge_strips_not_the_whole_box() {
    const VIEW: (u32, u32) = (400, 300);
    let old = vec![fill(100.0, 100.0, 40.0, 30.0, 128)];
    let new = vec![fill(100.0, 100.0, 60.0, 50.0, 128)];
    let whole = diff_region(&old, &new, VIEW).expect("box");
    let strips = stroke_coverage_xor(&old, &new, 1.0, whole, VIEW).expect("resized rect");
    let strip_area: u64 = strips.iter().map(|s| s.area()).sum();
    assert!(strip_area < whole.area());
    // The region both frames paint identically is never damaged.
    let core = PixelRegion {
        x: 110,
        y: 110,
        width: 20,
        height: 10,
    };
    assert!(strips.iter().all(|s| !s.intersects(core)));
    // A colour change is still exact damage: the whole rect, not a strip ring.
    let recoloured = vec![fill(100.0, 100.0, 40.0, 30.0, 255)];
    let changed =
        stroke_coverage_xor(&old, &recoloured, 1.0, whole, VIEW).expect("recoloured rect");
    assert!(!changed.is_empty());
}

#[test]
fn one_hundred_pixel_changed_row_is_one_band() {
    let old = vec![fill(0.0, 0.0, 100.0, 1.0, 128)];
    let new = vec![fill(0.0, 0.0, 100.0, 1.0, 255)];
    let region = PixelRegion {
        x: 0,
        y: 0,
        width: 100,
        height: 1,
    };
    let strips = stroke_coverage_xor(&old, &new, 1.0, region, VIEW).expect("changed row");
    assert_eq!(
        strips,
        vec![region],
        "one contiguous 100px row must emit a single band"
    );
}

/// A close move paints two thin edge bands; a far jump paints two wider bands. The exact
/// bands stay inside the bounded region whether or not the cost model batches them.
#[test]
fn strip_paint_adapts_to_sparse_or_dense_damage() {
    const VIEW: (u32, u32) = (400, 300);
    let plan = |dx: f32| {
        let old = vec![fill(100.0, 100.0, 40.0, 30.0, 128)];
        let new = vec![fill(100.0 + dx, 100.0, 40.0, 30.0, 128)];
        let region = diff_region(&old, &new, VIEW).expect("moved rect");
        let strips = stroke_coverage_xor(&old, &new, 1.0, region, VIEW).expect("moved strips");
        let painted = strips_for_paint(region, strips.clone());
        (region, strips, painted)
    };
    let (_close_region, close_strips, close) = plan(1.0);
    assert!(
        close_strips.len() > 1,
        "a one-pixel move keeps its edge bands"
    );
    assert!(!close.is_empty(), "the close move still paints");
    let (far_region, far_strips, far) = plan(25.0);
    assert!(!far.is_empty(), "a far jump still has exact damage");
    let area: u64 = far_strips.iter().map(|strip| strip.area()).sum();
    assert_eq!(
        area,
        25 * 30 * 2,
        "both moved edges are painted exactly once"
    );
    assert!(
        far_strips.iter().all(|strip| strip.x >= far_region.x
            && strip.y >= far_region.y
            && strip.x + strip.width as i32 <= far_region.x + far_region.width as i32
            && strip.y + strip.height as i32 <= far_region.y + far_region.height as i32),
        "no strip escapes the bounded region"
    );
}

/// Region paint must never silently skip a frame: no diff or an unsupported pair falls back to
/// the caller's single region, and full latches still win over any strip plan.
#[test]
fn strip_fallback_guards_keep_the_region_and_full_paths() {
    const VIEW: (u32, u32) = (400, 300);
    let region = command_bounds(&fill(10.0, 10.0, 20.0, 20.0, 255), VIEW).expect("bounds");
    assert_eq!(strips_for_paint(region, Vec::new()), vec![region]);
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
    let input = RegionInput {
        old: Some(&old),
        new: &new,
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: true,
        interaction_only: true,
        full_latched: true,
        cache_valid: false,
        base_valid: true,
    };
    assert_eq!(plan_region_paint(input), RedrawPlan::Full);
}

#[test]
fn cost_model_keeps_sparse_strips_and_merges_a_dense_overlapping_cluster() {
    const OUTPUT: u64 = 400 * 300;
    let sparse: Vec<PixelRegion> = (0..8)
        .map(|index| PixelRegion {
            x: index * 50,
            y: 10,
            width: 10,
            height: 10,
        })
        .collect();
    let bound = PixelRegion {
        x: 0,
        y: 0,
        width: 400,
        height: 300,
    };
    let kept = strips_for_paint_cost(bound, sparse.clone(), OUTPUT, DamageBuffer::fresh(), 10);
    assert_eq!(kept, sparse, "few disjoint clips stay precise");
    let dense: Vec<PixelRegion> = (0..300)
        .map(|index| PixelRegion {
            x: (index % 30) * 10,
            y: (index / 30) * 10,
            width: 100,
            height: 100,
        })
        .collect();
    let merged = strips_for_paint_cost(bound, dense, OUTPUT, DamageBuffer::fresh(), 100);
    assert_eq!(merged, vec![bound], "hundreds of overlapping clips merge");
}

#[test]
fn cost_model_unknown_or_stale_buffer_falls_back_to_the_bounded_region() {
    const OUTPUT: u64 = 400 * 300;
    let sparse: Vec<PixelRegion> = (0..8)
        .map(|index| PixelRegion {
            x: index * 50,
            y: 10,
            width: 10,
            height: 10,
        })
        .collect();
    let bound = PixelRegion {
        x: 0,
        y: 0,
        width: 400,
        height: 300,
    };
    for buffer in [
        DamageBuffer::Unknown,
        DamageBuffer::Invalid,
        DamageBuffer::aged(flamewm_render_core::DAMAGE_BUFFER_AGE_LIMIT + 1),
    ] {
        let planned = strips_for_paint_cost(bound, sparse.clone(), OUTPUT, buffer, 10);
        assert_eq!(
            planned,
            vec![bound],
            "buffer={buffer:?} must not paint strips"
        );
    }
}

/// Production passes the real latch and command count, not `fresh()`/`0`: a tiny cheaper
/// input-only frame stays a cursor clip, a final frame goes Full, and a stale base never
/// extends the incremental chain. Every branch still paints the frame.
#[test]
fn production_damage_plan_uses_real_base_and_cost() {
    const VIEW: (u32, u32) = (400, 300);
    let cursor = PixelRegion {
        x: 100,
        y: 100,
        width: 16,
        height: 16,
    };
    let input = |base_valid, cost, cursor_only, final_frame| {
        plan_damage_paint(
            cursor,
            vec![cursor],
            VIEW,
            damage_buffer_from_base(base_valid),
            cost,
            cursor_only,
            final_frame,
        )
    };
    assert_eq!(
        input(true, 4, true, false),
        DamagePaintPlan::Regions(vec![cursor]),
        "cheap isolated pointer frame stays a precise clip"
    );
    assert_eq!(
        input(true, 4, true, true),
        DamagePaintPlan::Full,
        "a final frame cannot be a skipped cursor clip"
    );
    assert_eq!(
        input(false, 4, true, false),
        DamagePaintPlan::Full,
        "a region-painted base is not fresh"
    );
    assert_eq!(
        plan_damage_paint(
            cursor,
            vec![cursor],
            VIEW,
            flamewm_render_core::DamageBuffer::Unknown,
            4,
            false,
            false,
        ),
        DamagePaintPlan::Full,
        "unknown base must fall back conservatively"
    );
}

/// The cost model's `NoRender` is only valid at a whole-frame decision point. Once the caller
/// has committed to a region frame, an empty strip list still returns the bounded region.
#[test]
fn production_damage_plan_never_drops_committed_damage() {
    const VIEW: (u32, u32) = (400, 300);
    let region = PixelRegion {
        x: 5,
        y: 5,
        width: 10,
        height: 10,
    };
    assert_eq!(
        plan_damage_paint(
            region,
            Vec::new(),
            VIEW,
            damage_buffer_from_base(true),
            0,
            false,
            false,
        ),
        DamagePaintPlan::Regions(vec![region])
    );
}

#[test]
fn unchanged_list_has_no_region() {
    let list = vec![fill(0.0, 0.0, 10.0, 10.0, 255)];
    assert_eq!(diff_region(&list, &list, VIEW), None);
    assert_eq!(diff_region_any(&list, &list, VIEW), None);
}

/// Selecting an item inserts its highlight behind the icon: the command count changes, but
/// only the item may repaint. Index pairing would report the whole tail; prefix/suffix
/// trimming keeps the region on the item.
#[test]
fn selection_toggle_that_inserts_a_command_repaints_only_that_item() {
    const VIEW: (u32, u32) = (400, 300);
    let icon = fill(100.0, 100.0, 40.0, 30.0, 255);
    let old = vec![fill(0.0, 0.0, 400.0, 300.0, 255), icon.clone()];
    let mut new = old.clone();
    new.insert(1, fill(100.0, 100.0, 40.0, 30.0, 40));
    let region = diff_region_any(&old, &new, VIEW).expect("inserted command");
    assert_eq!(
        region,
        command_bounds(&icon.clone(), VIEW).expect("icon bounds")
    );
    assert!(region.area() * 10 < u64::from(VIEW.0) * u64::from(VIEW.1));
    // Removing it again plans the same item rect.
    assert_eq!(diff_region_any(&new, &old, VIEW), Some(region));
}

#[test]
fn appended_command_trims_the_equal_prefix() {
    let base = vec![
        fill(0.0, 0.0, 10.0, 10.0, 255),
        fill(20.0, 0.0, 10.0, 10.0, 255),
    ];
    let mut longer = base.clone();
    longer.push(fill(40.0, 0.0, 10.0, 10.0, 255));
    let expected = command_bounds(&longer[2], VIEW).expect("new command bounds");
    assert_eq!(diff_region_any(&base, &longer, VIEW), Some(expected));
    assert_eq!(diff_region_any(&longer, &base, VIEW), Some(expected));
}

#[test]
fn equal_lengths_use_the_pair_diff() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
    assert_eq!(
        diff_region_any(&old, &new, VIEW),
        diff_region(&old, &new, VIEW)
    );
}

#[test]
fn one_moved_rect_covers_old_and_new_only() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
    let region = diff_region(&old, &new, VIEW).expect("moved rect");
    // Padding is 2px: old bounds start at 10-2=8, new bounds end at 11+20+2=33 on x.
    assert_eq!(region.x, 8);
    assert_eq!(region.y, 8);
    assert_eq!(region.x + region.width as i32, 33);
    assert!(region.area() < (VIEW.0 * VIEW.1) as u64 / 10);
}

/// A rebuilt scene that is identical to the one already in the backbuffer must not paint, but
/// only when input alone asked for the redraw. This is what a pointer move over a node with no
/// hover style produces; repainting it would redraw the whole window to the same pixels.
/// A document change or latched damage must still repaint, because equal command fields are not
/// proof that the pixels behind a retained asset are current.
/// Menu hover changes one row's fill; the region must stay on that row (plus the 2px pad),
/// not the whole menu.
#[test]
fn menu_hover_row_repaints_only_that_row() {
    let rows: Vec<_> = (0..10)
        .map(|i| fill(0.0, i as f32 * 10.0, 100.0, 10.0, 255))
        .collect();
    let mut hovered = rows.clone();
    hovered[3] = fill(0.0, 30.0, 100.0, 10.0, 128);
    let region = diff_region(&rows, &hovered, VIEW).expect("hovered row");
    assert_eq!(region.y, 28);
    assert_eq!(region.y + region.height as i32, 42);
    assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
}

/// Hovering a translucent tray item over an unchanged blurred panel backdrop repaints only its
/// rect: each region restores the surface backdrop before the commands replay, so the blend
/// under the hover equals the full paint's. Before this gate the surface backdrop forced Full.
#[test]
fn hover_over_translucent_tray_item_repaints_only_its_region() {
    let panel = |hover_alpha: u8| {
        vec![
            fill(0.0, 0.0, 200.0, 40.0, 255),
            fill(150.0, 5.0, 30.0, 30.0, hover_alpha),
        ]
    };
    let old = panel(16);
    let new = panel(64);
    let input = RegionInput {
        old: Some(&old),
        new: &new,
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: region_translucent(false, false, true, true),
        interaction_only: true,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    let RedrawPlan::Region(region) = plan_region_paint(input) else {
        panic!("translucent hover over unchanged surface backdrop must take the region path");
    };
    assert_eq!((region.x, region.y), (148, 3));
    assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
}

/// Negative: the same hover after the surface backdrop changed samples pixels the region does
/// not cover, so the plan stays Full.
#[test]
fn hover_over_translucent_tray_item_with_changed_backdrop_repaints_full() {
    let old = vec![fill(150.0, 5.0, 30.0, 30.0, 16)];
    let new = vec![fill(150.0, 5.0, 30.0, 30.0, 64)];
    let input = RegionInput {
        old: Some(&old),
        new: &new,
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: false,
        translucent: region_translucent(false, false, true, false),
        interaction_only: true,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    assert_eq!(plan_region_paint(input), RedrawPlan::Full);
}

/// A marquee overlay that grows by one column per tick covers its old and new extent only.
#[test]
fn marquee_growth_repaints_old_and_new_extent_only() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    let new = vec![fill(10.0, 10.0, 30.0, 20.0, 128)];
    let region = diff_region(&old, &new, VIEW).expect("marquee growth");
    assert_eq!(region.x, 8);
    assert_eq!(region.x + region.width as i32, 42);
    assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
}

#[test]
fn identical_rebuild_plans_skip() {
    let list = vec![
        fill(0.0, 0.0, 10.0, 10.0, 255),
        fill(20.0, 20.0, 5.0, 5.0, 255),
    ];
    let input = RegionInput {
        old: Some(&list),
        new: &list,
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: true,
        interaction_only: true,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    assert_eq!(plan_region_paint(input), RedrawPlan::Skip);
    // The same commands, but a document change or latched damage asked for the repaint: the
    // pixels behind a retained asset may have changed even though the fields compare equal.
    assert_eq!(
        plan_region_paint(RegionInput {
            interaction_only: false,
            ..input
        }),
        RedrawPlan::Full
    );
    // A latched full repaint still wins: Expose and resize must repaint.
    assert_eq!(
        plan_region_paint(RegionInput {
            full_latched: true,
            ..input
        }),
        RedrawPlan::Full
    );
}

fn marquee_input<'a>(
    old: &'a [PaintCommand],
    new: &'a [PaintCommand],
    base_valid: bool,
) -> RegionInput<'a> {
    RegionInput {
        old: Some(old),
        new,
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: true,
        interaction_only: false,
        full_latched: false,
        cache_valid: false,
        base_valid,
    }
}

/// Consecutive region frames chain: each Region paint leaves the planning base valid, so the
/// next motion frame plans Region instead of `base_invalid` Full. The Expose latch is checked in
/// render/present.rs (`expose_after_a_completed_region_redraw_repaints`).
#[test]
fn consecutive_region_frames_stay_region() {
    let mut base_valid = true;
    let mut old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    for step in 1..=4 {
        let new = vec![fill(10.0 + step as f32, 10.0, 20.0, 20.0, 128)];
        let plan = plan_region_paint(marquee_input(&old, &new, base_valid));
        assert!(
            matches!(plan, RedrawPlan::Region(_)),
            "motion frame {step} must stay Region, got {plan:?}"
        );
        base_valid = planning_base_after_paint(plan);
        old = new;
    }
    assert!(base_valid, "the chain keeps a valid planning base");
    assert_eq!(
        plan_region_paint(marquee_input(&old, &old, false)),
        RedrawPlan::Full,
        "an unknown base still plans Full"
    );
}

/// Expose and resize keep forcing Full even while the planning base is valid.
#[test]
fn expose_and_resize_still_force_full_after_region_frames() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
    assert_eq!(
        plan_region_paint(RegionInput {
            full_latched: true,
            ..marquee_input(&old, &new, true)
        }),
        RedrawPlan::Full,
        "a latched Expose or resize repaint is Full"
    );
    assert_eq!(
        plan_region_paint(RegionInput {
            viewport_unchanged: false,
            ..marquee_input(&old, &new, true)
        }),
        RedrawPlan::Full,
        "a resized viewport is Full"
    );
}

/// A marquee whose old and new boxes sit far apart: the bounding box covers the whole viewport,
/// but the exact changed strips are two small rects. The plan is Region and the strips stay
/// precise; only a strip union over half the viewport goes Full.
#[test]
fn large_marquee_bounding_box_plans_region_on_exact_strips() {
    let old = vec![fill(0.0, 0.0, 10.0, 10.0, 128)];
    let new = vec![fill(180.0, 90.0, 10.0, 10.0, 128)];
    let plan = plan_region_paint(marquee_input(&old, &new, true));
    let RedrawPlan::Region(region) = plan else {
        panic!("large bounding box must still plan Region, got {plan:?}");
    };
    let strips = vec![
        PixelRegion {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        },
        PixelRegion {
            x: 180,
            y: 90,
            width: 10,
            height: 10,
        },
    ];
    assert_eq!(
        plan_damage_paint(
            region,
            strips.clone(),
            VIEW,
            damage_buffer_from_base(true),
            4,
            false,
            false,
        ),
        DamagePaintPlan::Regions(strips),
        "thin exact strips stay precise"
    );
    let wide = vec![PixelRegion {
        x: 0,
        y: 0,
        width: 200,
        height: 60,
    }];
    assert_eq!(
        plan_damage_paint(
            region,
            wide,
            VIEW,
            damage_buffer_from_base(true),
            4,
            false,
            false,
        ),
        DamagePaintPlan::Full,
        "exact damage over half the viewport still repaints in full"
    );
}

#[test]
fn base_latch_kill_switch_parses_only_zero_as_off() {
    assert!(region_base_latch_from_env(None), "default on");
    assert!(region_base_latch_from_env(Some("1")));
    assert!(region_base_latch_from_env(Some("")));
    assert!(
        !region_base_latch_from_env(Some("0")),
        "=0 restores the old behaviour"
    );
}

/// With the latch off a Region paint invalidates the base (old behaviour); Full and Skip always
/// leave a valid base.
#[test]
fn latch_off_restores_base_invalidation_after_region() {
    let region = PixelRegion {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    };
    assert!(!planning_base_after_paint_with(
        RedrawPlan::Region(region),
        false
    ));
    assert!(planning_base_after_paint_with(
        RedrawPlan::Region(region),
        true
    ));
    assert!(planning_base_after_paint_with(RedrawPlan::Full, false));
    assert!(planning_base_after_paint_with(RedrawPlan::Skip, false));
}

/// Attribution follows the planner's gate order: only a clean input whose sole blocker is the
/// invalid base is counted.
#[test]
fn base_invalid_attribution_matches_the_planner_gate_order() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
    let mut counters = RedrawCounters::default();
    counters.note_plan_input(&marquee_input(&old, &new, false));
    assert_eq!(counters.base_invalid_plans, 1);
    counters.note_plan_input(&marquee_input(&old, &new, true));
    counters.note_plan_input(&RegionInput {
        full_latched: true,
        ..marquee_input(&old, &new, false)
    });
    counters.note_plan_input(&RegionInput {
        viewport_unchanged: false,
        ..marquee_input(&old, &new, false)
    });
    assert_eq!(
        counters.base_invalid_plans, 1,
        "other Full reasons are not base_invalid"
    );
}

/// The gesture-end scrub: the release frame plans Full once, and the next motion frame is back on
/// the Region chain because a Full paint leaves a valid base.
#[test]
fn gesture_end_scrub_forces_exactly_one_full() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
    assert!(pointer_gesture_ended(true, Some(3), None));
    assert!(
        !pointer_gesture_ended(true, None, None),
        "no press, no gesture end"
    );
    assert!(
        !pointer_gesture_ended(true, Some(3), Some(3)),
        "still pressed"
    );
    assert!(
        !pointer_gesture_ended(false, Some(3), None),
        "only the desktop scrubs"
    );
    let scrub = plan_region_paint(RegionInput {
        full_latched: true,
        ..marquee_input(&old, &new, true)
    });
    assert_eq!(scrub, RedrawPlan::Full);
    let base = planning_base_after_paint(scrub);
    let next = vec![fill(12.0, 10.0, 20.0, 20.0, 128)];
    assert!(matches!(
        plan_region_paint(marquee_input(&new, &next, base)),
        RedrawPlan::Region(_)
    ));
}

/// Counters separate Full and Region frames for before/after comparison.
#[test]
fn counters_split_full_and_region_frames() {
    let mut counters = RedrawCounters::default();
    let region = PixelRegion {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    counters.record(RedrawPlan::Full, (200, 100), 5, true);
    counters.record(RedrawPlan::Region(region), (200, 100), 2, false);
    counters.record(RedrawPlan::Region(region), (200, 100), 2, false);
    counters.record(RedrawPlan::Skip, (200, 100), 0, false);
    assert_eq!(counters.frames, 4);
    assert_eq!(counters.full_frames, 1);
    assert_eq!(counters.region_frames, 2);
    assert_eq!(counters.clip_area_px, 20000 + 100 + 100);
}

/// A hover style that adds a command (for example a border) changes the command count. That
/// is a real change and must repaint on pointer input, never be mistaken for "identical".
/// Prefix/suffix trimming keeps the repaint on the added command, not the whole window.
#[test]
fn hover_that_adds_a_command_repaints_its_region_on_input() {
    let old = vec![fill(0.0, 0.0, 10.0, 10.0, 255)];
    let new = vec![
        fill(0.0, 0.0, 10.0, 10.0, 255),
        fill(0.0, 0.0, 10.0, 10.0, 128),
    ];
    assert_eq!(
        plan_region_paint(RegionInput {
            old: Some(&old),
            new: &new,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: true,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        }),
        RedrawPlan::Region(command_bounds(&new[1], VIEW).expect("added command bounds"))
    );
}

/// The scrollbar track carries a hit target but paints nothing here (the trough and thumb are
/// ordinary fills). It must not disqualify a frame from region painting: a single unsupported
/// command forces `Full`, so a window with a scrollbar would repaint in full forever.
#[test]
fn scrollbar_track_is_a_no_pixel_command() {
    assert!(no_pixel_command(&PaintCommand::ScrollbarTrack {
        rect: Rect {
            x: 193.0,
            y: 47.0,
            width: 8.0,
            height: 415.0,
        },
        horizontal: false,
    }));
    assert!(no_pixel_command(&PaintCommand::PopClip));
    assert!(!no_pixel_command(&fill(0.0, 0.0, 5.0, 5.0, 255)));
    assert!(region_supported(
        &PaintCommand::ScrollbarTrack {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 8.0,
                height: 10.0,
            },
            horizontal: false,
        },
        false,
    ));
}

#[test]
fn translucent_or_text_commands_are_ineligible() {
    assert!(!region_eligible(
        &[fill(0.0, 0.0, 5.0, 5.0, 128)],
        1.0,
        false
    ));
    assert!(
        region_eligible(&[fill(0.0, 0.0, 5.0, 5.0, 128)], 1.0, true),
        "translucent fill over a stable backdrop"
    );
    assert!(!region_eligible(
        &[fill(0.0, 0.0, 5.0, 5.0, 255)],
        1.5,
        false
    ));
    assert!(!region_eligible(&[], 1.0, false));
    let text = PaintCommand::PushClip {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
    };
    assert!(region_eligible(&[text], 1.0, false));
    assert!(region_eligible(
        &[fill(0.0, 0.0, 5.0, 5.0, 255)],
        1.0,
        false
    ));
    let shadow = PaintCommand::TextShadow {
        x: 0.0,
        y: 0.0,
        color: Color {
            r: 0,
            g: 0,
            b: 0,
            a: 128,
        },
        size: 12.0,
        weight: 400,
        blur_radius: 2.0,
        text: "x".into(),
        family: None,
    };
    assert!(!region_eligible(&[shadow], 1.0, false));
    let text = |alpha| PaintCommand::Text {
        x: 4.0,
        y: 20.0,
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: alpha,
        },
        size: 12.0,
        weight: 400,
        text: "ab".into(),
        family: None,
    };
    assert!(region_eligible(&[text(255)], 1.0, false));
    assert!(!region_eligible(&[text(128)], 1.0, false));
}

#[test]
fn text_bounds_cover_the_glyph_box_to_the_viewport_edge() {
    let run = PaintCommand::Text {
        x: 10.0,
        y: 50.0,
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        size: 10.0,
        weight: 400,
        text: "xyz".into(),
        family: None,
    };
    let bounds = command_bounds(&run, VIEW).expect("opaque text is bounded");
    // Top: 50 - size 10 - top pad 4 (em 10: ceil(2.5) + 1) = 36.
    assert_eq!((bounds.x, bounds.y), (0, 36));
    assert_eq!(bounds.x + bounds.width as i32, 200);
    assert_eq!(bounds.y + bounds.height as i32, 70);
}

#[test]
fn text_bounds_cover_ink_above_one_em() {
    let run = PaintCommand::Text {
        x: 10.0,
        y: 50.0,
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        size: 20.0,
        weight: 400,
        text: "Ag".into(),
        family: None,
    };
    // Ink up to 1.25 em (25 px) above the baseline at y = 50 must fall inside the bound. The top
    // is 50 - 20 - 6 (ceil(0.25 * 20) + 1) = 24.
    let bounds = command_bounds(&run, VIEW).expect("opaque text is bounded");
    assert!(
        bounds.y <= 50 - 25,
        "top row {} misses 1.25 em ink",
        bounds.y
    );
    assert_eq!(bounds.y, 24);
}

#[test]
fn text_bounds_clamp_to_the_top_edge() {
    let run = |y| PaintCommand::Text {
        x: 10.0,
        y,
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        size: 10.0,
        weight: 400,
        text: "xyz".into(),
        family: None,
    };
    // y = 2: top pad 4 (em 10), so the top is 2 - 10 - 4 = -12 and the height 34. The top clamps to
    // row 0 and the bottom stays at y + 2 * size = 22, the same as before the pad was added.
    assert_eq!(
        command_bounds(&run(2.0), VIEW),
        Some(PixelRegion {
            x: 0,
            y: 0,
            width: 200,
            height: 22,
        })
    );
    // y = -100: the bottom is -100 + 2 * size = -80, above the viewport, so the bound is empty.
    assert_eq!(command_bounds(&run(-100.0), VIEW), None);
}

#[test]
fn moved_translucent_rect_over_unchanged_backdrop_stays_region() {
    let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
    let new = vec![fill(12.0, 10.0, 20.0, 20.0, 128)];
    let input = |translucent| RegionInput {
        old: Some(old.as_slice()),
        new: new.as_slice(),
        scale: 1.0,
        viewport: VIEW,
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent,
        interaction_only: false,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    assert!(
        matches!(plan_region_paint(input(true)), RedrawPlan::Region(_)),
        "translucent move over an unchanged window backdrop must stay region"
    );
    assert_eq!(
        plan_region_paint(input(false)),
        RedrawPlan::Full,
        "without a stable backdrop the translucent move must repaint in full"
    );
}

#[test]
fn length_change_falls_back() {
    let one = vec![fill(0.0, 0.0, 5.0, 5.0, 255)];
    let two = vec![fill(0.0, 0.0, 5.0, 5.0, 255), fill(9.0, 9.0, 5.0, 5.0, 255)];
    assert_eq!(diff_region(&one, &two, VIEW), None);
    // The any-length planner still bounds the appended command.
    let region = diff_region_any(&one, &two, VIEW).expect("bounded");
    assert_eq!(region, command_bounds(&two[1], VIEW).expect("bounds"));
}

#[test]
fn an_inserted_clip_falls_back_to_full() {
    let old = vec![fill(0.0, 0.0, 100.0, 100.0, 255)];
    let new = vec![
        PaintCommand::PushClip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        },
        fill(0.0, 0.0, 100.0, 100.0, 255),
        PaintCommand::PopClip,
    ];
    assert_eq!(diff_region_any(&old, &new, VIEW), None);
}

#[test]
fn bounds_clip_to_viewport() {
    let edge = fill(-2.0, 95.0, 4.0, 4.0, 255);
    let bounds = command_bounds(&edge, VIEW).expect("supported");
    assert_eq!(bounds.x, 0);
    assert_eq!(bounds.y + bounds.height as i32, 100);
}

fn image(x: f32, y: f32, w: f32, h: f32) -> PaintCommand {
    PaintCommand::Image {
        rect: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        asset: 0,
        node: 0,
        revision: 0,
        treatment: flamewm_render_core::ImageTreatment::Original,
        tint: None,
    }
}

fn shadow(x: f32, y: f32, blur: f32) -> PaintCommand {
    PaintCommand::TextShadow {
        x,
        y,
        color: Color {
            r: 0,
            g: 0,
            b: 0,
            a: 160,
        },
        size: 12.0,
        weight: 400,
        blur_radius: blur,
        text: "label".into(),
        family: None,
    }
}

#[test]
fn images_and_shadows_need_a_stable_backdrop() {
    // Images and shadows blend over the scene beneath them, like translucent fills.
    assert!(!region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 1.0, false));
    assert!(region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 1.0, true));
    assert!(!region_eligible(&[shadow(4.0, 20.0, 2.0)], 1.0, false));
    assert!(region_eligible(&[shadow(4.0, 20.0, 2.0)], 1.0, true));
    // Scaled scenes keep the Full path for every command.
    assert!(!region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 2.0, true));
}

#[test]
fn translucent_text_needs_a_stable_backdrop() {
    let run = |alpha| PaintCommand::Text {
        x: 4.0,
        y: 20.0,
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: alpha,
        },
        size: 12.0,
        weight: 400,
        family: None,
        text: "ab".into(),
    };
    assert!(!region_eligible(&[run(128)], 1.0, false));
    assert!(region_eligible(&[run(128)], 1.0, true));
}

#[test]
fn image_bounds_cover_the_rect_and_its_edge() {
    let bounds = command_bounds(&image(10.4, 20.0, 30.0, 16.0), VIEW).expect("image");
    assert!(bounds.x <= 10 && bounds.x + bounds.width as i32 >= 41);
    assert!(bounds.y <= 19 && bounds.y + bounds.height as i32 >= 37);
}

#[test]
fn shadow_bounds_cover_the_blur_mask_on_both_sides() {
    let bounds = command_bounds(&shadow(50.0, 60.0, 2.0), VIEW).expect("shadow");
    // The coverage mask reaches `ceil(3 * blur) + 8` past the glyph box; `size` is 12, blur 2, so
    // pad = 6 + 8 = 14. Left and top: 50 - 12 - 14 = 24, 60 - 12 - 14 = 34. Bottom: y + 3 * size + pad
    // = 110, which the 100 px `region_tests` window clips to its edge.
    assert_eq!((bounds.x, bounds.y), (24, 34));
    assert_eq!(bounds.x + bounds.width as i32, VIEW.0 as i32);
    assert_eq!(bounds.y + bounds.height as i32, VIEW.1 as i32);
}

#[test]
fn moved_image_region_is_old_union_new() {
    let old = vec![image(0.0, 0.0, 16.0, 16.0)];
    let new = vec![image(40.0, 0.0, 16.0, 16.0)];
    let region = diff_region(&old, &new, VIEW).expect("moved image");
    assert!(region.x <= 0 && region.x + region.width as i32 >= 56);
    assert!(region.area() < (VIEW.0 * VIEW.1) as u64 / 4);
}

fn text_run(x: f32, y: f32, text: &str) -> PaintCommand {
    PaintCommand::Text {
        x,
        y,
        color: Color {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        },
        size: 12.0,
        weight: 400,
        text: text.into(),
        family: None,
    }
}

/// True when the strips paint every pixel of `bounds`.
fn union_covers(strips: &[PixelRegion], bounds: PixelRegion) -> bool {
    for y in bounds.y..bounds.y + bounds.height as i32 {
        for x in bounds.x..bounds.x + bounds.width as i32 {
            let inside = strips.iter().any(|strip| {
                x >= strip.x
                    && y >= strip.y
                    && x < strip.x + strip.width as i32
                    && y < strip.y + strip.height as i32
            });
            if !inside {
                return false;
            }
        }
    }
    true
}

fn view_region() -> PixelRegion {
    PixelRegion {
        x: 0,
        y: 0,
        width: VIEW.0,
        height: VIEW.1,
    }
}

/// Regression for #41: two changed images at opposite corners used to repaint their whole
/// bounding box. Their bounds strips must stay local and still cover both changes.
#[test]
fn separated_image_edits_stay_local_strips() {
    let old = vec![image(2.0, 2.0, 10.0, 10.0), image(180.0, 80.0, 10.0, 10.0)];
    let new = vec![image(4.0, 4.0, 10.0, 10.0), image(176.0, 78.0, 10.0, 10.0)];
    let boxed = diff_region(&old, &new, VIEW).expect("bounded image diff");
    let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("bounds strips");
    assert!(
        strips.len() >= 2,
        "one strip per separated edit: {strips:?}"
    );
    let covered: u64 = strips.iter().map(|strip| strip.area()).sum();
    assert!(
        covered * 4 < boxed.area(),
        "strips cover {covered} of the {} px bounding box",
        boxed.area()
    );
    for command in old.iter().chain(&new) {
        let bounds = command_bounds(command, VIEW).expect("image bounds");
        assert!(
            union_covers(&strips, bounds),
            "{bounds:?} must be repainted"
        );
    }
}

/// Regression for #41: the rect rasterizer refuses text, so a text edit used to have no strips
/// at all. Bounds strips must cover the run and skip the empty middle of the frame.
#[test]
fn text_edits_get_strips_instead_of_the_bounding_box() {
    let old = vec![
        text_run(4.0, 20.0, "left one"),
        text_run(150.0, 80.0, "right one"),
    ];
    let new = vec![
        text_run(4.0, 20.0, "left two"),
        text_run(150.0, 80.0, "right two"),
    ];
    // The rasterizer cannot model a text run, which is why the planner used the whole box.
    assert_eq!(
        stroke_coverage_xor(&old, &new, 1.0, view_region(), VIEW),
        None
    );
    let boxed = diff_region(&old, &new, VIEW).expect("bounded text diff");
    let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("text strips");
    assert!(!strips.is_empty());
    // The dispatcher the region path calls must take the bounds fallback for text.
    let mut dispatched = Vec::new();
    region_strips_into(&old, &new, 1.0, boxed, VIEW, &mut dispatched)
        .expect("text lists get bounds strips");
    assert_eq!(dispatched, strips);
    let covered: u64 = strips.iter().map(|strip| strip.area()).sum();
    assert!(
        covered < boxed.area(),
        "strips cover {covered} of the {} px bounding box",
        boxed.area()
    );
    for command in old.iter().chain(&new) {
        let bounds = command_bounds(command, VIEW).expect("text bounds");
        assert!(
            union_covers(&strips, bounds),
            "{bounds:?} must be repainted"
        );
    }
}

/// The dispatcher keeps the exact per-pixel XOR for rect-only lists and only falls back to
/// bounds when the rasterizer cannot model the list.
#[test]
fn region_strips_keeps_the_exact_xor_for_rect_lists() {
    let old = vec![fill(10.0, 10.0, 40.0, 20.0, 255)];
    let new = vec![fill(10.0, 10.0, 50.0, 20.0, 255)];
    let mut dispatch = Vec::new();
    region_strips_into(&old, &new, 1.0, view_region(), VIEW, &mut dispatch)
        .expect("rect lists are rasterizable");
    assert_eq!(
        Some(dispatch),
        stroke_coverage_xor(&old, &new, 1.0, view_region(), VIEW)
    );
}

/// Overlapping old and new bounds of one moved run must be decomposed, never emitted twice: a
/// translucent region paint blends per rect, so an overlap would blend the pixel twice.
#[test]
fn bounds_strips_never_overlap() {
    let old = vec![text_run(20.0, 40.0, "moved")];
    let new = vec![text_run(26.0, 44.0, "moved")];
    let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("moved text");
    assert!(
        strips.len() > 1,
        "overlapping bounds must split: {strips:?}"
    );
    for (index, first) in strips.iter().enumerate() {
        for second in &strips[index + 1..] {
            assert!(!first.intersects(*second), "{first:?} overlaps {second:?}");
        }
    }
}

/// A changed clip command re-clips every later command, so it cannot be expressed as strips;
/// the caller keeps its bounded region. A list with no bound at all is refused the same way.
#[test]
fn bounds_strips_refuse_unbounded_and_clip_changes() {
    let old = vec![fill(0.0, 0.0, 100.0, 100.0, 255)];
    let new = vec![
        PaintCommand::PushClip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        },
        fill(0.0, 0.0, 100.0, 100.0, 255),
        PaintCommand::PopClip,
    ];
    assert_eq!(command_bounds_strips_at(&old, &new, 1.0, VIEW), None);
    let unbounded = vec![PaintCommand::ScrollbarTrack {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        },
        horizontal: false,
    }];
    assert_eq!(command_bounds_strips_at(&unbounded, &[], 1.0, VIEW), None);
}

/// One text side is enough to leave the rect rasterizer: a rect-only old list against a text new
/// list must take the bounds strips, the same ones a text-vs-text pair of that shape gets.
#[test]
fn mixed_rect_and_text_lists_take_bounds_strips() {
    let old = vec![fill(10.0, 10.0, 40.0, 20.0, 255)];
    let new = vec![text_run(10.0, 10.0, "mixed")];
    let expected = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("bounds strips");
    let mut dispatched = Vec::new();
    region_strips_into(&old, &new, 1.0, view_region(), VIEW, &mut dispatched)
        .expect("mixed lists take bounds strips");
    assert!(!expected.is_empty());
    assert_eq!(dispatched, expected);
}

/// Too many changed commands are refused rather than passed through as overlapping strips: 33
/// changed pairs give 66 bounds, more than the exact-strip path can paint.
#[test]
fn bounds_strips_refuse_more_changes_than_the_cap() {
    let old: Vec<PaintCommand> = (0..TILE_EXACT_MAX_STRIPS / 2 + 1)
        .map(|i| text_run(4.0, i as f32, "old"))
        .collect();
    let new: Vec<PaintCommand> = (0..TILE_EXACT_MAX_STRIPS / 2 + 1)
        .map(|i| text_run(4.0, i as f32, "new"))
        .collect();
    assert_eq!(command_bounds_strips_at(&old, &new, 1.0, VIEW), None);
}
