use super::*;

const VIEW: (u32, u32) = (100, 80);

fn expose(x: f32, y: f32, width: f32, height: f32) -> SurfaceDamage {
    SurfaceDamage::Region(Rect::new(x, y, width, height))
}

fn region(x: i32, y: i32, width: u32, height: u32) -> PixelRegion {
    PixelRegion {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn exact_expose_paints_only_its_rects_for_any_surface() {
    // `scene_identical && base_valid`: a menu uncovered an ordinary window. The surface's
    // document-driven region opt-in is irrelevant here, so the exact rect must survive.
    assert_eq!(
        plan_expose_paint(expose(10.0, 5.0, 20.0, 10.0), VIEW, true, false, true),
        ExposePlan::Regions(vec![region(10, 5, 20, 10)])
    );
}

#[test]
fn expose_keeps_the_full_fallback_for_anything_not_provably_exact() {
    // Nothing latched: the damage plan decides.
    assert_eq!(
        plan_expose_paint(SurfaceDamage::None, VIEW, true, false, true),
        ExposePlan::Absent
    );
    // A Full latch has no exact rects.
    assert_eq!(
        plan_expose_paint(SurfaceDamage::Full, VIEW, true, false, true),
        ExposePlan::Full
    );
    // Planning base invalid: a region replay could leave stale pixels outside it.
    assert_eq!(
        plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, false, false, true),
        ExposePlan::Full
    );
    // A Full repaint is latched.
    assert_eq!(
        plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, true, true, true),
        ExposePlan::Full
    );
    // Cache miss: the rebuilt scene may differ from the backbuffer.
    assert_eq!(
        plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, true, false, false),
        ExposePlan::Full
    );
    // Clipped away entirely: nothing to paint.
    assert_eq!(
        plan_expose_paint(expose(500.0, 500.0, 10.0, 10.0), VIEW, true, false, true),
        ExposePlan::Absent
    );
}
