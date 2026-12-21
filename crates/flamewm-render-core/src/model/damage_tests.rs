use super::*;
use crate::{LayoutEngine, LayoutResult};

const VIEW_W: f32 = 800.0;
const VIEW_H: f32 = 600.0;

fn viewport() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: VIEW_W,
        height: VIEW_H,
    }
}

fn node(
    kind: NodeKind,
    id: &str,
    text: &str,
    parent: Option<u32>,
    first_child: Option<u32>,
    next_sibling: Option<u32>,
    style: Style,
) -> CompiledNode {
    CompiledNode {
        kind,
        parent,
        first_child,
        next_sibling,
        id: id.to_string().into(),
        action: std::borrow::Cow::Borrowed(""),
        text: text.to_string().into(),
        image: None,
        style: style.into(),
        hover_style: None,
        active_style: None,
        focus_style: None,
    }
}

/// root(0) -> panel(1) [-> text(3)], overlay(2) absolutely positioned at (10,10) 50x40.
fn scene(panel_border: f32) -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let panel = Style {
        width: Length::Px(300.0),
        height: Length::Px(200.0),
        border_width: panel_border,
        ..Style::default()
    };
    let overlay = Style {
        position: Position::Absolute,
        left: Length::Px(10.0),
        top: Length::Px(10.0),
        width: Length::Px(50.0),
        height: Length::Px(40.0),
        ..Style::default()
    };
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(
            NodeKind::Element,
            "panel",
            "",
            Some(0),
            Some(3),
            Some(2),
            panel,
        ),
        node(
            NodeKind::Element,
            "overlay",
            "",
            Some(0),
            None,
            None,
            overlay,
        ),
        node(
            NodeKind::Text,
            "",
            "hello",
            Some(1),
            None,
            None,
            Style::default(),
        ),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("scene validates")
}

fn layout(doc: &RuntimeDocument) -> LayoutResult {
    LayoutEngine::compute(doc, VIEW_W, VIEW_H, InteractionState::default())
}

fn damage(doc: &mut RuntimeDocument, old: &LayoutResult) -> SurfaceDamage {
    let new = layout(doc);
    doc.take_incremental_damage(old, &new, InteractionState::default(), viewport())
}

/// First frame: the consumer paints in full and clears the construction-time latch.
fn prime(doc: &mut RuntimeDocument) -> LayoutResult {
    let laid = layout(doc);
    let _ = doc.take_incremental_damage(&laid, &laid, InteractionState::default(), viewport());
    laid
}

/// Whole-pixel outward rounding of a layout rect, without any halo.
fn outward(rect: Rect) -> Rect {
    let x0 = rect.x.floor();
    let y0 = rect.y.floor();
    let x1 = (rect.x + rect.width).ceil();
    let y1 = (rect.y + rect.height).ceil();
    Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

#[test]
fn identical_mutation_produces_no_damage() {
    let mut doc = scene(0.0);
    let before = prime(&mut doc);
    doc.set_position_px("overlay", 10.0, 10.0)
        .expect("first write");
    doc.set_background_color("panel", Color::BLACK)
        .expect("first write");
    let _ = damage(&mut doc, &before);
    let old = layout(&doc);
    let revision = doc.revision();
    doc.set_position_px("overlay", 10.0, 10.0)
        .expect("same position");
    doc.set_background_color("panel", Color::BLACK)
        .expect("same colour");
    assert_eq!(doc.revision(), revision, "identical writes are no-ops");
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::None);
}

#[test]
fn one_color_change_damages_only_node_bounds_plus_halo() {
    let mut doc = scene(2.0);
    let old = prime(&mut doc);
    let panel = old.boxes[1].rect;
    assert_eq!(
        panel,
        Rect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 200.0
        }
    );
    let layout_revision = doc.layout_revision();
    doc.set_border_color("panel", Color::BLACK).expect("border");
    assert_eq!(
        doc.layout_revision(),
        layout_revision,
        "colour is paint-only"
    );
    // Border 2px -> halo ceil(2)+1 = 3px.
    assert_eq!(
        damage(&mut doc, &old),
        SurfaceDamage::Region(Rect {
            x: 0.0,
            y: 0.0,
            width: 303.0,
            height: 203.0
        })
    );
}

#[test]
fn text_change_with_stable_box_damages_only_text_bounds() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_text("panel", "world").expect("text");
    let new = layout(&doc);
    assert_eq!(new.boxes[1].rect, old.boxes[1].rect, "fixed panel box");
    let expected = outward(old.boxes[3].rect);
    let expected = if old.boxes[3].rect == new.boxes[3].rect {
        expected
    } else {
        union(expected, outward(new.boxes[3].rect))
    };
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(expected)
    );
}

#[test]
fn moved_overlay_damages_both_old_and_new_boxes() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_position_px("overlay", 100.0, 60.0).expect("move");
    let new = layout(&doc);
    let before = outward(old.boxes[2].rect);
    let after = outward(new.boxes[2].rect);
    let damage = doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport());
    let SurfaceDamage::Regions(set) = damage else {
        panic!("disjoint old/new boxes must stay precise, got {damage:?}");
    };
    let parts = set.as_slice();
    assert_eq!(parts.len(), 2, "old and new boxes are disjoint");
    assert!(parts.contains(&before), "old box is damaged: {parts:?}");
    assert!(parts.contains(&after), "new box is damaged: {parts:?}");
    assert_eq!(
        damage.bounding_rect(),
        Some(union(before, after)),
        "single-clip consumers still get the exact bound"
    );
}

#[test]
fn hiding_an_isolated_overlay_damages_only_its_own_box() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_visible("overlay", false).expect("hide");
    let result = damage(&mut doc, &old);
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "a run that disappears repaints its own band, got {result:?}"
    );
}

/// Area of `rect` covered by the damage parts (parts are disjoint, so the sum is exact).
fn covered_area(damage: &SurfaceDamage, rect: Rect) -> f32 {
    let overlap = |a: Rect| {
        let w = (a.x + a.width).min(rect.x + rect.width) - a.x.max(rect.x);
        let h = (a.y + a.height).min(rect.y + rect.height) - a.y.max(rect.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    };
    match damage {
        SurfaceDamage::Region(part) => overlap(*part),
        SurfaceDamage::Regions(set) => set.as_slice().iter().map(|&part| overlap(part)).sum(),
        SurfaceDamage::None | SurfaceDamage::Full => 0.0,
    }
}

/// Asserts that the whole pixel footprint of `rect` lies inside the damage.
fn assert_covers(damage: &SurfaceDamage, rect: Rect, what: &str) {
    let rect = outward(rect);
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let got = covered_area(damage, rect);
    assert!(
        got >= rect.width * rect.height,
        "{what}: {rect:?} only {got} px covered by {damage:?}"
    );
}

/// Asserts that every box that changed between `old` and `new` is damaged at both places.
fn assert_covers_changed_boxes(damage: &SurfaceDamage, old: &LayoutResult, new: &LayoutResult) {
    for (index, (before, after)) in old.boxes.iter().zip(&new.boxes).enumerate() {
        if before != after {
            assert_covers(damage, before.rect, &format!("node {index} old box"));
            assert_covers(damage, after.rect, &format!("node {index} new box"));
        }
    }
}

fn build_scene(nodes: Vec<CompiledNode>) -> RuntimeDocument {
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("scene validates")
}

/// root(0) -> panel(1), overlay(2) absolute at (10,10) 50x40 holding only the text node 3.
fn isolated_text_overlay_scene() -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let panel = Style {
        width: Length::Px(300.0),
        height: Length::Px(200.0),
        ..Style::default()
    };
    let overlay = Style {
        position: Position::Absolute,
        left: Length::Px(10.0),
        top: Length::Px(10.0),
        width: Length::Px(50.0),
        height: Length::Px(40.0),
        ..Style::default()
    };
    build_scene(vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(
            NodeKind::Element,
            "panel",
            "",
            Some(0),
            None,
            Some(2),
            panel,
        ),
        node(
            NodeKind::Element,
            "overlay",
            "",
            Some(0),
            Some(3),
            None,
            overlay,
        ),
        node(
            NodeKind::Text,
            "",
            "hi",
            Some(2),
            None,
            None,
            Style::default(),
        ),
    ])
}

/// root(0) -> panel(1), overlay(2) absolute at (10,10) 50x40 holding the absolute element chip(4).
fn overlay_with_element_child_scene() -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let panel = Style {
        width: Length::Px(300.0),
        height: Length::Px(200.0),
        ..Style::default()
    };
    let overlay = Style {
        position: Position::Absolute,
        left: Length::Px(10.0),
        top: Length::Px(10.0),
        width: Length::Px(50.0),
        height: Length::Px(40.0),
        ..Style::default()
    };
    let chip = Style {
        position: Position::Absolute,
        left: Length::Px(5.0),
        top: Length::Px(5.0),
        width: Length::Px(20.0),
        height: Length::Px(10.0),
        ..Style::default()
    };
    build_scene(vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(
            NodeKind::Element,
            "panel",
            "",
            Some(0),
            None,
            Some(2),
            panel,
        ),
        node(
            NodeKind::Element,
            "overlay",
            "",
            Some(0),
            Some(3),
            None,
            overlay,
        ),
        node(NodeKind::Element, "chip", "", Some(2), None, None, chip),
    ])
}

#[test]
fn group_opacity_damages_subtree_boxes_without_full_latch() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    let layout_revision = doc.layout_revision();
    doc.set_group_opacity("panel", 0.5).expect("opacity");
    assert_eq!(
        doc.layout_revision(),
        layout_revision,
        "opacity is paint-only"
    );
    let result = damage(&mut doc, &old);
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "subtree opacity must stay node-scoped, got {result:?}"
    );
    // Panel (1) and its text child (3) both change alpha: both boxes must be repainted.
    assert_covers(&result, old.boxes[1].rect, "panel");
    assert_covers(&result, old.boxes[3].rect, "panel text");
    // Repaint stays inside the panel's 300x200 box (no halo, no border), not the 800x600 viewport.
    assert!(covered_area(&result, viewport()) <= 300.0 * 200.0);
}

#[test]
fn border_radius_is_node_scoped_paint_damage() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    let layout_revision = doc.layout_revision();
    doc.set_border_radius("panel", 8.0).expect("radius");
    assert_eq!(
        doc.layout_revision(),
        layout_revision,
        "radius is not a layout input"
    );
    let result = damage(&mut doc, &old);
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "corner radius must stay node-scoped, got {result:?}"
    );
    assert_covers(&result, old.boxes[1].rect, "panel corners");
    assert_covers(&result, old.boxes[3].rect, "panel text");
}

#[test]
fn isolated_font_weight_patches_without_full_latch() {
    let mut doc = isolated_text_overlay_scene();
    let old = prime(&mut doc);
    doc.set_font_weight("overlay", 700).expect("weight");
    let new = layout(&doc);
    let result = doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport());
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "isolated text weight must patch its own box, got {result:?}"
    );
    assert_covers_changed_boxes(&result, &old, &new);
    assert_covers(&result, old.boxes[2].rect, "overlay box");
}

#[test]
fn non_isolated_font_weight_keeps_full_damage() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_font_weight("panel", 700).expect("weight");
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::Full);
}

#[test]
fn hiding_and_showing_absolute_owner_with_element_child_covers_changed_boxes() {
    let mut doc = overlay_with_element_child_scene();
    let shown = prime(&mut doc);
    doc.set_visible("overlay", false).expect("hide");
    let hidden = layout(&doc);
    let result =
        doc.take_incremental_damage(&shown, &hidden, InteractionState::default(), viewport());
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "hiding an absolute owner must stay node-scoped, got {result:?}"
    );
    assert_covers_changed_boxes(&result, &shown, &hidden);
    assert_covers(&result, shown.boxes[3].rect, "chip hidden");

    doc.set_visible("overlay", true).expect("show");
    let back = layout(&doc);
    let result =
        doc.take_incremental_damage(&hidden, &back, InteractionState::default(), viewport());
    assert!(
        !matches!(result, SurfaceDamage::Full | SurfaceDamage::None),
        "showing an absolute owner must stay node-scoped, got {result:?}"
    );
    assert_covers_changed_boxes(&result, &hidden, &back);
    assert_covers(&result, back.boxes[3].rect, "chip shown");
}

#[test]
fn absolute_geometry_move_keeps_layout_revision_and_bumps_geometry_revision() {
    // Isolated overlay moves patch the retained layout in place: no layout revision bump,
    // one geometry revision per move.
    let mut doc = scene(0.0);
    let before = doc.layout_revision();
    let geometry_before = doc.geometry_revision();
    doc.set_position_px("overlay", 5.0, 5.0).expect("move");
    assert_eq!(doc.layout_revision(), before);
    assert_eq!(doc.geometry_revision(), geometry_before + 1);
}

#[test]
fn hundred_alternating_overlay_moves_damage_only_old_and_new_boxes() {
    let mut doc = scene(0.0);
    let mut old = prime(&mut doc);
    for step in 0..100u32 {
        let (x, y) = if step % 2 == 0 {
            (200.0, 120.0)
        } else {
            (10.0, 10.0)
        };
        doc.set_position_px("overlay", x, y).expect("move");
        let new = layout(&doc);
        let before = outward(old.boxes[2].rect);
        let after = outward(new.boxes[2].rect);
        let damage =
            doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport());
        let SurfaceDamage::Regions(set) = damage else {
            panic!("step {step}: disjoint old/new boxes must stay precise, got {damage:?}");
        };
        assert_eq!(set.as_slice().len(), 2, "step {step}");
        assert!(set.as_slice().contains(&before), "step {step}: old box");
        assert!(set.as_slice().contains(&after), "step {step}: new box");
        old = new;
    }
}

#[test]
fn large_overlay_promotes_to_full_at_threshold() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    // Old 50x40 at (10,10) union new 700x500 at (10,10) covers 350000px of 480000px viewport.
    doc.set_size_px("overlay", 700.0, 500.0).expect("resize");
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::Full);
}

#[test]
fn region_just_under_threshold_stays_incremental() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    // 240000px exactly half of the viewport is not above the threshold.
    doc.set_size_px("overlay", 480.0, 490.0).expect("resize");
    assert!(matches!(damage(&mut doc, &old), SurfaceDamage::Region(_)));
}

#[test]
fn background_node_backdrop_forces_full() {
    let mut doc = scene(0.0);
    doc.set_node_backdrop("panel", Some(20)).expect("backdrop");
    let old = prime(&mut doc);
    doc.set_background_color("overlay", Color::BLACK)
        .expect("bg");
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::Full);
}

#[test]
fn stale_layout_revision_forces_full() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_background_color("overlay", Color::BLACK)
        .expect("bg");
    let stale = layout(&doc);
    doc.set_background_color("overlay", Color::WHITE)
        .expect("bg");
    assert_eq!(
        doc.take_incremental_damage(&old, &stale, InteractionState::default(), viewport()),
        SurfaceDamage::Full
    );
}

#[test]
fn unchanged_text_ref_keeps_revision_and_overrides() {
    let mut doc = scene(0.0);
    prime(&mut doc);
    doc.set_text_ref("panel", "world").expect("change");
    let revision = doc.revision();
    let overrides = doc.text_overrides.len();
    doc.set_text_ref("panel", "world").expect("same text");
    assert_eq!(doc.revision(), revision, "equal text must not dirty");
    assert_eq!(
        doc.text_overrides.len(),
        overrides,
        "equal text must not store"
    );
    doc.set_text_ref("panel", "again").expect("change again");
    assert_ne!(doc.revision(), revision, "changed text still dirties");
}

/// Root with two isolated absolute boxes; `b_left/b_top` place the second one.
fn two_overlays(b_left: f32, b_top: f32) -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let a = Style {
        position: Position::Absolute,
        left: Length::Px(10.0),
        top: Length::Px(10.0),
        width: Length::Px(40.0),
        height: Length::Px(40.0),
        ..Style::default()
    };
    let b = Style {
        position: Position::Absolute,
        left: Length::Px(b_left),
        top: Length::Px(b_top),
        width: Length::Px(40.0),
        height: Length::Px(40.0),
        ..Style::default()
    };
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(NodeKind::Element, "a", "", Some(0), None, Some(2), a),
        node(NodeKind::Element, "b", "", Some(0), None, None, b),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("two-overlay scene validates")
}

#[test]
fn disjoint_corner_edits_stay_bounded_regions_instead_of_full() {
    let mut doc = two_overlays(700.0, 540.0);
    let old = prime(&mut doc);
    doc.set_position_px("a", 12.0, 12.0).expect("move a");
    doc.set_position_px("b", 692.0, 532.0).expect("move b");
    let new = layout(&doc);
    let damage = doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport());
    let SurfaceDamage::Regions(set) = damage else {
        panic!("two distant small edits must not become {damage:?}");
    };
    assert_eq!(set.as_slice().len(), 2, "each corner keeps its own box");
    assert!(
        set.as_slice()
            .iter()
            .all(|rect| rect.width <= 48.0 && rect.height <= 48.0)
    );
    let bound = damage
        .bounding_rect()
        .expect("bounded for single-clip users");
    assert!(
        bound.width * bound.height > VIEW_W * VIEW_H * 0.5,
        "the union would have collapsed to Full under the old rule"
    );
}

#[test]
fn overlapping_edits_coalesce_to_one_region() {
    let mut doc = two_overlays(60.0, 10.0);
    let old = prime(&mut doc);
    doc.set_position_px("a", 20.0, 20.0).expect("move a");
    doc.set_position_px("b", 70.0, 20.0).expect("move b");
    let new = layout(&doc);
    let damage = doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport());
    let SurfaceDamage::Region(rect) = damage else {
        panic!("overlapping edits should coalesce, got {damage:?}");
    };
    assert!(rect.width <= 110.0 && rect.height <= 60.0, "tight union");
}

#[test]
fn fractional_scaled_rotated_transform_keeps_region_damage() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_position_px("overlay", 100.0, 60.0).expect("move");
    let new = layout(&doc);
    let transform = DamageTransform::scaled(1.25, 1.5)
        .with_orientation(DamageOrientation::Rotate90)
        .translated(700.0, 100.0)
        .smeared(1.0);
    let surface = Rect::new(0.0, 0.0, 1000.0, 1000.0);
    let damage = doc.take_incremental_damage_transformed(
        &old,
        &new,
        InteractionState::default(),
        surface,
        transform,
    );
    assert!(!damage.is_empty(), "a real move must still repaint");
    assert!(
        !matches!(damage, SurfaceDamage::Full),
        "scaled damage is bounded"
    );
    let bound = damage.bounding_rect().expect("region is bounded");
    // Old box (10,10)-(60,50) and new box (100,60)-(150,100) map near (575..689, 114..325).
    assert!((500.0..700.0).contains(&bound.x), "x mapped and clipped");
    assert!((100.0..400.0).contains(&bound.y), "y mapped and clipped");
}

#[test]
fn damage_transform_maps_corners_outward_at_fractional_scale() {
    let transform = DamageTransform::scaled(1.25, 1.5).translated(0.3, 0.7);
    assert_eq!(
        transform.map_rect(Rect::new(1.0, 2.0, 3.0, 4.0)),
        Some(Rect::new(1.0, 3.0, 5.0, 7.0))
    );
    let smeared = transform.smeared(1.5);
    assert_eq!(
        smeared.map_rect(Rect::new(1.0, 2.0, 3.0, 4.0)),
        Some(Rect::new(0.0, 2.0, 7.0, 10.0))
    );
    assert!(!DamageTransform::scaled(f32::NAN, 1.0).is_valid());
}

#[test]
fn equal_value_setters_keep_revision_and_leave_no_damage() {
    let mut doc = scene(0.0);
    let _ = prime(&mut doc);
    // The first write installs an override even when it matches the compiled value; clear that
    // one legitimate change before checking repeat writes.
    doc.set_position_px("overlay", 10.0, 10.0)
        .expect("first position");
    let old = layout(&doc);
    let _ = doc.take_incremental_damage(&old, &old, InteractionState::default(), viewport());
    let revision = doc.revision();
    doc.set_position_px("overlay", 10.0, 10.0)
        .expect("same position");
    doc.set_text_ref("panel", "hello").expect("same text");
    doc.set_visible("panel", true).expect("already visible");
    doc.set_attribute("panel", "aria-label", "x")
        .expect("first attribute");
    let after_attribute = doc.revision();
    doc.set_attribute("panel", "aria-label", "x")
        .expect("same attribute");
    assert_eq!(
        after_attribute,
        revision + 1,
        "only the new attribute dirties"
    );
    assert_eq!(doc.revision(), after_attribute, "repeat is a no-op");
    assert!(
        doc.peek_damage().is_empty(),
        "no pending repaint from no-ops"
    );
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::None);
}

/// Track(1) -> one empty fill(2), like a task-manager CPU bar. `fill_absolute` picks the
/// placement under test: an absolutely positioned fill is an isolated box.
fn bar_scene(fill_absolute: bool) -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let track = Style {
        width: Length::Px(200.0),
        height: Length::Px(11.0),
        ..Style::default()
    };
    let fill = Style {
        position: if fill_absolute {
            Position::Absolute
        } else {
            Position::Flow
        },
        left: Length::Px(0.0),
        top: Length::Px(0.0),
        width: Length::Px(0.0),
        height: Length::Px(7.0),
        ..Style::default()
    };
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(
            NodeKind::Element,
            "track",
            "",
            Some(0),
            Some(2),
            None,
            track,
        ),
        node(NodeKind::Element, "fill", "", Some(1), None, None, fill),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("bar scene validates")
}

#[test]
fn one_bar_width_update_is_region_damage_wherever_the_fill_is_placed() {
    // Flow-placed fill: its width write is tracked as a non-isolated layout change. The fill has
    // no siblings and the track box is fixed, so the box diff proves the damage is the fill alone.
    let mut flow = bar_scene(false);
    let old = prime(&mut flow);
    flow.set_size_px("fill", 60.0, 7.0).expect("flow width");
    let new = layout(&flow);
    assert_eq!(new.boxes[2].rect.width, 60.0, "fill took the new width");
    assert_eq!(
        flow.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(union(
            outward(old.boxes[2].rect),
            outward(new.boxes[2].rect)
        )),
        "flow fill width write damages the fill's old and new boxes"
    );
    // Absolutely placed fill: the same write stays node-scoped and damages only the bar.
    let mut isolated = bar_scene(true);
    let old = prime(&mut isolated);
    isolated
        .set_size_px("fill", 60.0, 7.0)
        .expect("isolated width");
    assert!(
        matches!(damage(&mut isolated, &old), SurfaceDamage::Region(_)),
        "isolated fill width write must not be Full"
    );
}

/// Isolated card(1) at (100,100) 200x120 holding a flow label(2) that owns text(4), then a flow
/// sibling(3) below it. The card is absolutely placed, so its own size never depends on its parent.
fn card_scene() -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let card = Style {
        position: Position::Absolute,
        left: Length::Px(100.0),
        top: Length::Px(100.0),
        width: Length::Px(200.0),
        height: Length::Px(120.0),
        ..Style::default()
    };
    let label = Style {
        width: Length::Px(80.0),
        height: Length::Px(20.0),
        ..Style::default()
    };
    let sibling = Style {
        width: Length::Px(80.0),
        height: Length::Px(20.0),
        ..Style::default()
    };
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(NodeKind::Element, "card", "", Some(0), Some(2), None, card),
        node(
            NodeKind::Element,
            "label",
            "",
            Some(1),
            Some(4),
            Some(3),
            label,
        ),
        node(
            NodeKind::Element,
            "sibling",
            "",
            Some(1),
            None,
            None,
            sibling,
        ),
        node(
            NodeKind::Text,
            "",
            "hello",
            Some(2),
            None,
            None,
            Style::default(),
        ),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("card scene validates")
}

#[test]
fn resized_text_leaf_in_isolated_card_damages_only_its_boxes() {
    let mut doc = card_scene();
    let old = prime(&mut doc);
    doc.set_size_px("label", 120.0, 20.0).expect("label width");
    let new = layout(&doc);
    assert_eq!(new.boxes[2].rect.width, 120.0, "label took the new width");
    assert_eq!(
        new.boxes[1].rect, old.boxes[1].rect,
        "the isolated card keeps its box"
    );
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(union(
            outward(old.boxes[2].rect),
            outward(new.boxes[2].rect)
        )),
        "a resized label damages its old and new boxes, not the card"
    );
}

#[test]
fn resized_leaf_that_shifts_a_flow_sibling_damages_both_positions() {
    let mut doc = card_scene();
    let old = prime(&mut doc);
    // Taller label pushes the flow sibling down: its box moves, and the damage must cover where
    // it was and where it is now.
    doc.set_size_px("label", 80.0, 50.0).expect("label height");
    let new = layout(&doc);
    assert_ne!(
        new.boxes[3].rect, old.boxes[3].rect,
        "the sibling must actually move for this case to mean anything"
    );
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(union(
            union(outward(old.boxes[2].rect), outward(new.boxes[2].rect)),
            union(outward(old.boxes[3].rect), outward(new.boxes[3].rect)),
        )),
        "a flow sibling shifted by a tracked change damages its old and new boxes"
    );
}

/// Wrapper(1) is in flow with auto height around label(2) and sibling(3), inside the root(0).
fn wrap_scene() -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let wrap = Style {
        width: Length::Px(200.0),
        ..Style::default()
    };
    let label = Style {
        width: Length::Px(80.0),
        height: Length::Px(20.0),
        ..Style::default()
    };
    let sibling = Style {
        width: Length::Px(80.0),
        height: Length::Px(20.0),
        ..Style::default()
    };
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        node(NodeKind::Element, "wrap", "", Some(0), Some(2), None, wrap),
        node(
            NodeKind::Element,
            "label",
            "",
            Some(1),
            None,
            Some(3),
            label,
        ),
        node(
            NodeKind::Element,
            "sibling",
            "",
            Some(1),
            None,
            None,
            sibling,
        ),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("wrap scene validates")
}

#[test]
fn resized_leaf_that_grows_an_auto_parent_falls_back_to_full() {
    let mut doc = wrap_scene();
    let old = prime(&mut doc);
    doc.set_size_px("label", 80.0, 50.0).expect("label height");
    let new = layout(&doc);
    assert_ne!(
        new.boxes[1].rect, old.boxes[1].rect,
        "the auto-sized wrapper must move for this case to mean anything"
    );
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Full,
        "an untracked parent box change is never damaged as a region"
    );
}

#[test]
fn same_size_image_replacement_damages_only_the_image_box() {
    let mut doc = fixture_document_with_image();
    let old = prime(&mut doc);
    // First override: no prior entry, so the change stays untracked and repaints whole.
    doc.replace_image_for_node("icon", "a".to_string(), 1, 1, vec![1, 2, 3, 255])
        .expect("first replace");
    let first = layout(&doc);
    assert_eq!(
        doc.take_incremental_damage(&old, &first, InteractionState::default(), viewport()),
        SurfaceDamage::Full
    );
    // Same intrinsic size, new pixels: the image box is tracked paint damage.
    let old = first;
    doc.replace_image_for_node("icon", "b".to_string(), 1, 1, vec![9, 9, 9, 255])
        .expect("same size replace");
    let new = layout(&doc);
    assert_eq!(
        new.boxes[1].rect, old.boxes[1].rect,
        "image box is unchanged"
    );
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(outward(old.boxes[1].rect))
    );
}

fn cost_input<'a>(
    rects: &'a [Rect],
    buffer: DamageBuffer,
    estimated_draw_cost: u64,
) -> DamageCostInput<'a> {
    DamageCostInput {
        rects,
        output_area: (VIEW_W * VIEW_H) as u64,
        buffer,
        estimated_draw_cost,
        cursor_only: false,
        final_frame: false,
    }
}

#[test]
fn cost_model_no_damage_means_no_render() {
    assert_eq!(
        choose_damage_strategy(cost_input(&[], DamageBuffer::fresh(), 0)),
        DamageStrategy::NoRender
    );
    let empty = Rect::new(10.0, 10.0, 0.0, 5.0);
    assert_eq!(
        choose_damage_strategy(cost_input(&[empty], DamageBuffer::fresh(), 0)),
        DamageStrategy::NoRender
    );
}

#[test]
fn cost_model_tiny_pointer_frame_uses_cursor_only() {
    let cursor = Rect::new(100.25, 200.5, 24.0, 24.0);
    let rects = [cursor];
    let mut input = cost_input(&rects, DamageBuffer::fresh(), 4);
    input.cursor_only = true;
    assert_eq!(
        choose_damage_strategy(input),
        DamageStrategy::CursorOnly(cursor)
    );
    // The same rect with document damage is not assumed to be a pointer-only frame.
    let mut scene = cost_input(&rects, DamageBuffer::fresh(), 4);
    scene.cursor_only = false;
    assert_eq!(
        choose_damage_strategy(scene),
        DamageStrategy::PreciseRegions
    );
    let mut complex = cost_input(&rects, DamageBuffer::fresh(), 16);
    complex.cursor_only = true;
    assert_eq!(
        choose_damage_strategy(complex),
        DamageStrategy::PreciseRegions
    );
}

#[test]
fn cost_model_keeps_few_disjoint_regions_precise() {
    let rects: Vec<Rect> = (0..8)
        .map(|index| Rect::new(index as f32 * 90.0, 10.0, 60.0, 60.0))
        .collect();
    let metrics = DamageCostMetrics::measure(&rects, (VIEW_W * VIEW_H) as u64);
    assert_eq!(metrics.rect_count, 8);
    assert_eq!(
        metrics.overlap_px, 0,
        "disjoint rects have no duplicate coverage"
    );
    assert!(metrics.total_fraction() < DAMAGE_FULL_AREA_FRACTION);
    assert_eq!(
        choose_damage_strategy(cost_input(&rects, DamageBuffer::fresh(), 10)),
        DamageStrategy::PreciseRegions
    );
}

#[test]
fn cost_model_batches_many_sparse_regions() {
    let rects: Vec<Rect> = (0..80)
        .map(|index| Rect::new(index as f32 * 9.0, 20.0, 4.0, 4.0))
        .collect();
    let estimate = estimate_damage_cost(
        DamageCostMetrics::measure(&rects, (VIEW_W * VIEW_H) as u64),
        20,
    );
    assert!(estimate.batched_px < estimate.precise_px);
    assert_eq!(
        choose_damage_strategy(cost_input(&rects, DamageBuffer::fresh(), 20)),
        DamageStrategy::Batched
    );
}

#[test]
fn cost_model_merges_hundreds_of_overlapping_rects_covering_output() {
    let rects: Vec<Rect> = (0..300)
        .map(|index| {
            Rect::new(
                (index % 30) as f32 * 25.0 + 0.5,
                (index / 30) as f32 * 50.0 + 0.25,
                100.5,
                100.25,
            )
        })
        .collect();
    let metrics = DamageCostMetrics::measure(&rects, (VIEW_W * VIEW_H) as u64);
    assert!(metrics.rect_count >= DAMAGE_MERGE_RECT_LIMIT);
    assert!(metrics.overlap_fraction() >= DAMAGE_OVERLAP_FRACTION);
    assert!(metrics.total_fraction() >= DAMAGE_MERGE_AREA_FRACTION);
    assert_eq!(
        choose_damage_strategy(cost_input(&rects, DamageBuffer::fresh(), 100)),
        DamageStrategy::MergedRegion(metrics.merged_rect)
    );
    // Merging must widen outward once and contain every touched pixel, never drop damage.
    for rect in &rects {
        let bound = metrics.merged_rect;
        assert!(bound.x <= rect.x && bound.y <= rect.y);
        assert!(bound.x + bound.width >= rect.x + rect.width);
        assert!(bound.y + bound.height >= rect.y + rect.height);
    }
}

#[test]
fn cost_model_unknown_invalid_or_stale_buffer_falls_back_to_full() {
    let rects = [Rect::new(100.0, 100.0, 24.0, 24.0)];
    for buffer in [
        DamageBuffer::Unknown,
        DamageBuffer::Invalid,
        DamageBuffer::aged(DAMAGE_BUFFER_AGE_LIMIT + 1),
    ] {
        assert_eq!(
            choose_damage_strategy(cost_input(&rects, buffer, 0)),
            DamageStrategy::Full,
            "buffer={buffer:?}"
        );
    }
    assert_eq!(
        choose_damage_strategy(cost_input(&rects, DamageBuffer::fresh(), 0)),
        DamageStrategy::PreciseRegions
    );
}

#[test]
fn cost_model_final_frame_never_skips_or_partially_repaints() {
    let mut input = cost_input(&[], DamageBuffer::fresh(), 0);
    input.final_frame = true;
    assert_eq!(choose_damage_strategy(input), DamageStrategy::Full);
    let rects = [Rect::new(10.0, 10.0, 4.0, 4.0)];
    let mut pointer = cost_input(&rects, DamageBuffer::fresh(), 0);
    pointer.cursor_only = true;
    pointer.final_frame = true;
    assert_eq!(choose_damage_strategy(pointer), DamageStrategy::Full);
}

fn fixture_document_with_image() -> RuntimeDocument {
    let root = Style {
        width: Length::Px(VIEW_W),
        height: Length::Px(VIEW_H),
        ..Style::default()
    };
    let icon = Style {
        width: Length::Px(40.0),
        height: Length::Px(30.0),
        ..Style::default()
    };
    let mut image = node(NodeKind::Image, "icon", "", Some(0), None, None, icon);
    image.image = Some(0);
    let nodes = vec![
        node(NodeKind::Element, "root", "", None, Some(1), None, root),
        image,
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: vec![ImageAsset {
            source: "compiled".into(),
            width: 2,
            height: 2,
            pixels: vec![0u8; 16].into(),
        }],
        nodes,
    })
    .expect("image scene validates")
}

/// Whole-pixel set touched by a rect list, used to prove coalescing changes only its shape.
fn covered_pixels(rects: &[Rect]) -> Vec<(i32, i32)> {
    let mut pixels = Vec::new();
    for rect in rects {
        for y in (rect.y as i32)..((rect.y + rect.height) as i32) {
            for x in (rect.x as i32)..((rect.x + rect.width) as i32) {
                pixels.push((x, y));
            }
        }
    }
    pixels.sort_unstable();
    pixels.dedup();
    pixels
}

#[test]
fn coalesce_bands_merges_vertically_adjacent_equal_x_rects() {
    let rects = [
        Rect::new(10.0, 10.0, 40.0, 20.0),
        Rect::new(10.0, 30.0, 40.0, 20.0),
    ];
    let bands = coalesce_bands(&rects);
    assert_eq!(bands, vec![Rect::new(10.0, 10.0, 40.0, 40.0)]);
    assert_eq!(covered_pixels(&bands), covered_pixels(&rects));
}

#[test]
fn coalesce_bands_keeps_horizontally_adjacent_rects_separate() {
    let rects = [
        Rect::new(10.0, 10.0, 40.0, 20.0),
        Rect::new(50.0, 10.0, 40.0, 20.0),
    ];
    let bands = coalesce_bands(&rects);
    assert_eq!(bands.len(), 2);
    assert_eq!(covered_pixels(&bands), covered_pixels(&rects));
}

#[test]
fn coalesce_bands_keeps_partial_x_overlap_separate() {
    let rects = [
        Rect::new(10.0, 10.0, 40.0, 20.0),
        Rect::new(20.0, 30.0, 40.0, 20.0),
    ];
    let bands = coalesce_bands(&rects);
    assert_eq!(bands.len(), 2);
    assert_eq!(covered_pixels(&bands), covered_pixels(&rects));
}

#[test]
fn coalesce_bands_never_expands_alpha_sensitive_damage() {
    // Diagonal touching: a bounding merge would repaint two empty corners and change blending.
    let rects = [
        Rect::new(0.0, 0.0, 10.0, 10.0),
        Rect::new(10.0, 10.0, 10.0, 10.0),
    ];
    let bands = coalesce_bands(&rects);
    assert_eq!(bands, rects.to_vec());
    assert_eq!(covered_pixels(&bands), covered_pixels(&rects));
}

#[test]
fn coalesce_bands_preserves_coverage_for_representative_layouts() {
    let layouts: [&[Rect]; 3] = [
        &[
            Rect::new(0.0, 0.0, 20.0, 10.0),
            Rect::new(0.0, 10.0, 20.0, 10.0),
            Rect::new(20.0, 0.0, 20.0, 10.0),
        ],
        &[
            Rect::new(0.0, 0.0, 30.0, 10.0),
            Rect::new(5.0, 10.0, 30.0, 10.0),
            Rect::new(0.0, 20.0, 30.0, 10.0),
        ],
        &[
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 10.0, 10.0, 10.0),
            Rect::new(10.0, 0.0, 10.0, 10.0),
            Rect::new(10.0, 10.0, 10.0, 10.0),
        ],
    ];
    for rects in layouts {
        let bands = coalesce_bands(rects);
        assert_eq!(covered_pixels(&bands), covered_pixels(rects));
        assert!(bands.len() <= rects.len());
    }
}

#[test]
fn coalesce_bands_compacts_in_place_after_merge_then_wider_band() {
    // Two-rect bands fold, then a three-rect band appends: its destination overlaps its source.
    let rects = [
        Rect::new(0.0, 0.0, 10.0, 10.0),
        Rect::new(20.0, 0.0, 10.0, 10.0),
        Rect::new(0.0, 10.0, 10.0, 10.0),
        Rect::new(20.0, 10.0, 10.0, 10.0),
        Rect::new(5.0, 20.0, 10.0, 10.0),
        Rect::new(25.0, 20.0, 10.0, 10.0),
        Rect::new(45.0, 20.0, 10.0, 10.0),
    ];
    let bands = coalesce_bands(&rects);
    assert_eq!(
        bands,
        vec![
            Rect::new(0.0, 0.0, 10.0, 20.0),
            Rect::new(20.0, 0.0, 10.0, 20.0),
            Rect::new(5.0, 20.0, 10.0, 10.0),
            Rect::new(25.0, 20.0, 10.0, 10.0),
            Rect::new(45.0, 20.0, 10.0, 10.0),
        ]
    );
    assert_eq!(covered_pixels(&bands), covered_pixels(&rects));
}

#[test]
fn recolouring_an_isolated_text_box_damages_only_that_box() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_foreground_color(
        "overlay",
        crate::model::style::ColorValue::Literal(crate::model::Color::rgb(255, 0, 0)),
    )
    .expect("recolour");
    let result = damage(&mut doc, &old);
    assert!(
        matches!(result, SurfaceDamage::Region(_) | SurfaceDamage::Regions(_)),
        "a colour change repaints its own box, got {result:?}"
    );
}
