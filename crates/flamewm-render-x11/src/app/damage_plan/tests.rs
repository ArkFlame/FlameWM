use super::*;

fn input(damage: SurfaceDamage) -> PlanInput {
    PlanInput {
        damage,
        viewport: (1920, 1080),
        fingerprint_unchanged: true,
        backdrop_refresh_needed: false,
        full_latched: false,
        backbuffer_valid: true,
    }
}

#[test]
fn one_cell_region_plans_region_and_touches_far_fewer_pixels() {
    let cell = Rect::new(100.4, 200.2, 9.0, 18.0);
    let RedrawPlan::Region(region) = plan_redraw(input(SurfaceDamage::Region(cell))) else {
        panic!("one-cell damage must plan a region repaint");
    };
    assert_eq!(
        region,
        PixelRegion {
            x: 100,
            y: 200,
            width: 10,
            height: 19
        }
    );
    let mut full = RedrawCounters::default();
    let mut partial = RedrawCounters::default();
    full.record(RedrawPlan::Full, (1920, 1080), 500, false);
    partial.record(RedrawPlan::Region(region), (1920, 1080), 3, false);
    assert_eq!(full.clip_area_px, 1920 * 1080);
    assert_eq!(partial.clip_area_px, 190);
    assert!(partial.clip_area_px * 1000 < full.clip_area_px);
    assert_eq!(partial.copy_area_px, partial.clip_area_px);
}

#[test]
fn any_staleness_condition_forces_full() {
    let damage = SurfaceDamage::Region(Rect::new(0.0, 0.0, 10.0, 10.0));
    let stale = [
        PlanInput {
            fingerprint_unchanged: false,
            ..input(damage)
        },
        PlanInput {
            backdrop_refresh_needed: true,
            ..input(damage)
        },
        PlanInput {
            full_latched: true,
            ..input(damage)
        },
        PlanInput {
            backbuffer_valid: false,
            ..input(damage)
        },
    ];
    for case in stale {
        assert_eq!(plan_redraw(case), RedrawPlan::Full, "{case:?}");
    }
}

#[test]
fn non_region_damage_is_full() {
    assert_eq!(plan_redraw(input(SurfaceDamage::Full)), RedrawPlan::Full);
    assert_eq!(plan_redraw(input(SurfaceDamage::None)), RedrawPlan::Full);
}

#[test]
fn offscreen_and_negative_regions_clip_to_viewport() {
    let offscreen = Rect::new(-50.0, -20.0, 30.0, 40.0);
    assert_eq!(pixel_region(offscreen, (1920, 1080)), None);
    let straddle = Rect::new(-5.5, 1070.0, 20.0, 20.0);
    assert_eq!(
        pixel_region(straddle, (1920, 1080)),
        Some(PixelRegion {
            x: 0,
            y: 1070,
            width: 15,
            height: 10
        })
    );
}

/// The desktop opts into region paint because its full-screen wallpaper is what made a moving
/// selection marquee repaint every pixel; other surfaces keep the opt-in that protects them.
#[test]
fn translucent_gate_admits_desktop_without_window_backdrop() {
    assert!(
        region_translucent(false, false, false, false),
        "no backdrop: desktop marquee"
    );
    assert!(
        region_translucent(true, true, false, false),
        "unchanged window backdrop"
    );
    assert!(
        !region_translucent(true, false, false, false),
        "changed backdrop samples outside"
    );
    assert!(
        !region_translucent(false, false, true, false),
        "changed surface backdrop"
    );
    assert!(
        region_translucent(false, false, true, true),
        "unchanged surface backdrop: region restores it per rect"
    );
}

#[test]
fn region_paint_defaults_follow_the_desktop_role_and_the_env_override() {
    assert!(region_paint_enabled(true, None), "desktop repaints locally");
    assert!(
        !region_paint_enabled(false, None),
        "other windows stay on Full"
    );
    assert!(region_paint_enabled(false, Some("1")));
    assert!(!region_paint_enabled(true, Some("0")), "the override wins");
}

/// An opaque square icon at `(x, y)` with side `size`, as the dock lays out one slot.
fn dock_rect_command(x: f32, y: f32, size: f32) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect::new(x, y, size, size),
        color: Color::rgb(200, 120, 40),
        radius: 0.0,
    }
}

#[test]
fn region_paint_role_default_covers_dock_and_menus_but_not_normal_windows() {
    use crate::config::X11WindowRole as R;
    assert!(region_paint_role_default(R::Desktop));
    assert!(region_paint_role_default(R::PopupMenu));
    assert!(region_paint_role_default(R::DropdownMenu));
    assert!(
        region_paint_role_default(R::Dock),
        "dock hover repaints two icon rects"
    );
    assert!(!region_paint_role_default(R::Normal));
    assert!(!region_paint_role_default(R::Overlay));
}

#[test]
fn dock_hover_scale_write_plans_region_when_the_command_diff_is_local() {
    // Dock hover: the paint revision moved (stale), so interaction_only is false. The region
    // path must still be chosen from the command diff alone, with the same gates as a menu.
    let old = vec![
        dock_rect_command(0.0, 0.0, 32.0),
        dock_rect_command(40.0, 0.0, 32.0),
    ];
    let mut new = old.clone();
    new[1] = dock_rect_command(40.0, -2.0, 36.0);
    let input = RegionInput {
        old: Some(old.as_slice()),
        new: &new,
        scale: 1.0,
        viewport: (200, 64),
        enabled: region_paint_role_default(crate::config::X11WindowRole::Dock),
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: true,
        interaction_only: false,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    assert!(
        matches!(plan_region_paint(input), RedrawPlan::Region(_)),
        "a local dock icon change repaints a region"
    );
}

#[test]
fn dock_region_falls_back_to_full_on_backdrop_resize_and_first_frame() {
    let old = vec![
        dock_rect_command(0.0, 0.0, 32.0),
        dock_rect_command(40.0, 0.0, 32.0),
    ];
    let mut new = old.clone();
    new[1] = dock_rect_command(40.0, -2.0, 36.0);
    let base = RegionInput {
        old: Some(old.as_slice()),
        new: &new,
        scale: 1.0,
        viewport: (200, 64),
        enabled: true,
        viewport_unchanged: true,
        backdrops: false,
        surface_backdrop_unchanged: true,
        translucent: true,
        interaction_only: false,
        full_latched: false,
        cache_valid: false,
        base_valid: true,
    };
    assert!(matches!(plan_region_paint(base), RedrawPlan::Region(_)));
    assert_eq!(
        plan_region_paint(RegionInput {
            backdrops: true,
            ..base
        }),
        RedrawPlan::Full,
        "a window backdrop or clip stack samples beyond the region"
    );
    assert_eq!(
        plan_region_paint(RegionInput {
            viewport_unchanged: false,
            ..base
        }),
        RedrawPlan::Full,
        "resize or scale change"
    );
    assert_eq!(
        plan_region_paint(RegionInput { old: None, ..base }),
        RedrawPlan::Full,
        "first frame has no previous commands"
    );
    assert_eq!(
        plan_region_paint(RegionInput {
            base_valid: false,
            ..base
        }),
        RedrawPlan::Full,
        "invalid planning base"
    );
}
