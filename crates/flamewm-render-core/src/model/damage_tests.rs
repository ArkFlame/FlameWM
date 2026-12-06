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
fn moved_overlay_damages_union_of_old_and_new() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_position_px("overlay", 100.0, 60.0).expect("move");
    let new = layout(&doc);
    let expected = union(outward(old.boxes[2].rect), outward(new.boxes[2].rect));
    assert_eq!(
        doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
        SurfaceDamage::Region(expected)
    );
}

#[test]
fn structural_change_stays_full() {
    let mut doc = scene(0.0);
    let old = prime(&mut doc);
    doc.set_visible("overlay", false).expect("hide");
    assert_eq!(damage(&mut doc, &old), SurfaceDamage::Full);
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
fn hundred_alternating_overlay_moves_damage_only_old_union_new() {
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
        let expected = union(outward(old.boxes[2].rect), outward(new.boxes[2].rect));
        assert_eq!(
            doc.take_incremental_damage(&old, &new, InteractionState::default(), viewport()),
            SurfaceDamage::Region(expected),
            "step {step}"
        );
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
