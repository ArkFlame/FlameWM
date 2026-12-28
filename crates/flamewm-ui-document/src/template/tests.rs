use super::*;

/// Visible-shape mask geometry for a rounded popup/menu surface: row spans
/// (y, `x_start`, `x_end_exclusive`) in surface pixels, cut from the root
/// background radius plus content bounds. Render-side copy used by the
/// render-owned `XShape` bounding-mask bridge; kept in sync with the
/// identical pure function in `flamewm-render-core::paint` so the geometry
/// can be verified without a display.
#[cfg(test)]
pub fn rounded_rect_mask_spans(width: u32, height: u32, radius: u32) -> Vec<(u32, u32, u32)> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let radius = flamewm_render_core::paint::clamp_radius_px(width, height, radius);
    if radius <= 1 {
        return (0..height).map(|row| (row, 0, width)).collect();
    }
    (0..height)
        .map(|row| {
            let corner_row = row.min(height - 1 - row);
            let inset = if corner_row >= radius {
                0
            } else {
                let r = f64::from(radius);
                let dy = r - (f64::from(corner_row) + 0.5);
                let dx = (r * r - dy * dy).max(0.0).sqrt();
                // Floor matches the render-side corner rasterization: mask spans
                // and painted pixels use one formula.
                (r - dx).floor().clamp(0.0, r) as u32
            };
            let start = inset.min(width);
            let end = width.saturating_sub(inset).max(start);
            (row, start, end)
        })
        .collect()
}

use flamewm_render_core::{
    Color, ColorValue, ColorVariable, CompiledDocument, CompiledNode, ImageAsset, InteractionState,
    LayoutEngine, Length, NodeKind, Position, Rect, Style, SurfaceDamage,
};

/// Fixture node with empty action/text and no style; callers override fields with `..`.
fn node(id: &str, kind: NodeKind) -> CompiledNode {
    CompiledNode {
        kind,
        parent: None,
        first_child: None,
        next_sibling: None,
        id: id.to_string().into(),
        action: std::borrow::Cow::Borrowed(""),
        text: std::borrow::Cow::Borrowed(""),
        image: None,
        style: Style::default().into(),
        hover_style: None,
        active_style: None,
        focus_style: None,
    }
}

#[test]
fn attribute_lands_on_compiled_node_through_document_and_view() {
    // Precedent: WAI-ARIA 1.2 names a button from `aria-label` on the element itself.
    let mut doc = make_doc(
        Vec::new(),
        Vec::new(),
        vec![node("dock-slot-1", NodeKind::Element)],
    );
    UiDocumentAccess::attribute(&mut doc, "dock-slot-1", "aria-label", "Trash")
        .expect("owned document stores attribute");
    assert_eq!(
        doc.document.attribute("dock-slot-1", "aria-label"),
        Some("Trash")
    );
    assert!(UiDocumentAccess::attribute(&mut doc, "missing", "aria-label", "x").is_err());

    let (mut runtime, ..) = doc.into_parts();
    let mut view = UiDocumentView::from_runtime(&mut runtime, None);
    UiDocumentAccess::attribute(&mut view, "dock-slot-1", "aria-checked", "true")
        .expect("view stores attribute");
    assert_eq!(
        runtime.attribute("dock-slot-1", "aria-checked"),
        Some("true")
    );
}

fn make_doc(
    assets: Vec<ImageAsset>,
    variables: Vec<ColorVariable>,
    nodes: Vec<CompiledNode>,
) -> UiDocument {
    UiDocument::new(
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables,
            assets,
            nodes,
        })
        .expect("fixture validates"),
    )
}

fn px(source: &str, pixels: [u8; 4]) -> RuntimeImage {
    RuntimeImage {
        source: source.to_string(),
        width: 1,
        height: 1,
        pixels: pixels.to_vec(),
    }
}

fn set_px(doc: &mut UiDocument, id: &str, source: &str, pixels: [u8; 4]) {
    doc.image_rgba8(id, px(source, pixels)).expect("replace");
}

fn image_node_doc() -> UiDocument {
    let asset = ImageAsset {
        source: "old".to_string().into(),
        width: 1,
        height: 1,
        pixels: vec![0, 0, 0, 255].into(),
    };
    let node = CompiledNode {
        image: Some(0),
        ..node("icon", NodeKind::Image)
    };
    make_doc(vec![asset], Vec::new(), vec![node])
}

#[test]
fn rgba8_replace_keeps_alpha_and_rejects_rgb8_length() {
    let mut doc = image_node_doc();
    doc.image_rgba8("icon", px("t", [200, 30, 10, 128]))
        .expect("rgba replace");
    // Node-local override wins; compiled asset stays immutable.
    let (_, _, _, _, pixels) = doc.document.image_for_node(0).expect("override present");
    assert_eq!(pixels, &[200, 30, 10, 128]);
    assert_eq!(
        doc.document.document.assets[0].pixels,
        vec![0, 0, 0, 255],
        "compiled asset must stay immutable"
    );
    assert_eq!(doc.document.image_revision_for_node(0), 1);
    let error = doc
        .image_rgba8(
            "icon",
            RuntimeImage {
                source: "bad".to_string(),
                width: 1,
                height: 1,
                pixels: vec![1, 2, 3],
            },
        )
        .expect_err("3-byte RGB8 must fail");
    assert!(error.contains("straight RGBA8"), "unexpected: {error}");
}

#[test]
fn magenta_pixel_is_opaque_content_not_transparency() {
    let mut doc = image_node_doc();
    doc.image_rgba8("icon", px("m", [255, 0, 255, 255]))
        .expect("magenta replace");
    let (_, _, _, _, pixels) = doc.document.image_for_node(0).expect("override present");
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255)
    );
    assert!(doc.document.document.assets[0].is_fully_opaque());
}

#[test]
fn window_backdrop_is_kept_only_for_translucent_specs() {
    use flamewm_render_core::backdrop::WindowBackdrop;
    let spec = |opacity_percent| WindowBackdrop {
        wallpaper: flamewm_render_core::backdrop::DesktopSource::Solid([0x23, 0x26, 0x29]),
        opacity_percent,
        blur_percent: 40,
    };
    assert!(shared_placeholder_doc().window_backdrop.is_none());
    assert!(
        shared_placeholder_doc()
            .with_window_backdrop(spec(100))
            .window_backdrop
            .is_none()
    );
    assert!(
        shared_placeholder_doc()
            .with_window_backdrop(spec(50))
            .window_backdrop
            .is_some()
    );
}

#[test]
fn slice_upload_keeps_the_callers_allocation() {
    let mut doc = image_node_doc();
    let pixels: Arc<[u8]> = Arc::from(&[200u8, 30, 10, 128][..]);
    doc.image_rgba8_shared_slice("icon", "shared".to_string(), 1, 1, Arc::clone(&pixels))
        .expect("slice upload");
    let index = doc.document.node_by_id("icon").expect("icon index");
    let (_, _, _, _, stored) = doc
        .document
        .image_for_node(index)
        .expect("override present");
    assert_eq!(
        stored.as_ptr(),
        pixels.as_ptr(),
        "the document must read the caller's buffer, not a copy"
    );
    assert_eq!(
        Arc::strong_count(&pixels),
        2,
        "one caller handle plus one document handle, no copy"
    );
}

fn shared_placeholder_doc() -> UiDocument {
    let asset = ImageAsset {
        source: "shared".to_string().into(),
        width: 1,
        height: 1,
        pixels: vec![9, 9, 9, 255].into(),
    };
    let placeholder = |id: &str, parent: Option<u32>, next: Option<u32>| CompiledNode {
        parent,
        next_sibling: next,
        image: Some(0),
        style: Style {
            width: Length::Px(10.0),
            height: Length::Px(10.0),
            ..Style::default()
        }
        .into(),
        ..node(id, NodeKind::Image)
    };
    make_doc(
        vec![asset],
        Vec::new(),
        vec![
            CompiledNode {
                first_child: Some(1),
                ..node("root", NodeKind::Element)
            },
            placeholder("a", Some(0), Some(2)),
            placeholder("b", Some(0), None),
        ],
    )
}

#[test]
fn shared_placeholder_nodes_keep_distinct_images() {
    let mut doc = shared_placeholder_doc();
    set_px(&mut doc, "a", "red", [255, 0, 0, 255]);
    set_px(&mut doc, "b", "green", [0, 255, 0, 255]);
    let a = doc.document.node_by_id("a").expect("a index");
    let b = doc.document.node_by_id("b").expect("b index");
    let (_, _, _, _, pa) = doc.document.image_for_node(a).expect("a image");
    let (_, _, _, _, pb) = doc.document.image_for_node(b).expect("b image");
    assert_eq!(pa, &[255, 0, 0, 255]);
    assert_eq!(pb, &[0, 255, 0, 255]);
    // Compiled shared asset stays untouched: per-node overrides only.
    assert_eq!(doc.document.document.assets[0].pixels, vec![9, 9, 9, 255]);
    // Revisions come from one document-wide counter (each override write takes the next value).
    assert_eq!(doc.document.image_revision_for_node(a), 1);
    assert_eq!(doc.document.image_revision_for_node(b), 2);
}

#[test]
fn update_one_shared_node_keeps_sibling_and_advances_revision() {
    let mut doc = shared_placeholder_doc();
    set_px(&mut doc, "a", "red", [255, 0, 0, 255]);
    set_px(&mut doc, "b", "green", [0, 255, 0, 255]);
    set_px(&mut doc, "a", "blue", [0, 0, 255, 255]);
    let a = doc.document.node_by_id("a").expect("a index");
    let b = doc.document.node_by_id("b").expect("b index");
    let (_, _, _, _, pa) = doc.document.image_for_node(a).expect("a image");
    let (_, _, _, _, pb) = doc.document.image_for_node(b).expect("b image");
    assert_eq!(pa, &[0, 0, 255, 255]);
    assert_eq!(pb, &[0, 255, 0, 255], "sibling override must survive");
    assert_eq!(doc.document.image_revision_for_node(a), 3);
    assert_eq!(doc.document.image_revision_for_node(b), 2);
}

#[test]
fn shared_placeholder_paint_commands_carry_per_node_revision() {
    let mut doc = shared_placeholder_doc();
    set_px(&mut doc, "a", "red", [255, 0, 0, 255]);
    set_px(&mut doc, "b", "green", [0, 255, 0, 255]);
    set_px(&mut doc, "a", "blue", [0, 0, 255, 255]);
    let layout = flamewm_render_core::LayoutEngine::compute(
        &doc.document,
        50.0,
        50.0,
        InteractionState::default(),
    );
    let commands = flamewm_render_core::build_paint_commands(
        &doc.document,
        &layout,
        InteractionState::default(),
    );
    let mut revisions: Vec<(u32, u64)> = commands
        .iter()
        .filter_map(|command| match command {
            flamewm_render_core::PaintCommand::Image { node, revision, .. } => {
                Some((*node, *revision))
            }
            _ => None,
        })
        .collect();
    revisions.sort_unstable();
    let a = doc.document.node_by_id("a").expect("a index");
    let b = doc.document.node_by_id("b").expect("b index");
    assert_eq!(revisions, vec![(a, 3), (b, 2)]);
}

#[test]
fn rounded_mask_geometry_matches_quarter_circle_cut() {
    // Floor of (r - dx) at pixel-row centers, matching the render-side
    // corner rasterization. 8x8 r=4: row 0 cuts 2px per side, rows 1..6
    // are full width under floor, row 7 mirrors row 0.
    let spans = rounded_rect_mask_spans(8, 8, 4);
    assert_eq!(
        spans,
        vec![
            (0, 2, 6),
            (1, 0, 8),
            (2, 0, 8),
            (3, 0, 8),
            (4, 0, 8),
            (5, 0, 8),
            (6, 0, 8),
            (7, 2, 6),
        ]
    );
}

#[test]
fn rounded_mask_degrades_to_full_rect_for_small_radius() {
    assert_eq!(rounded_rect_mask_spans(4, 2, 0), vec![(0, 0, 4), (1, 0, 4)]);
    assert_eq!(rounded_rect_mask_spans(0, 8, 4), []);
}

fn el_color(id: &str, parent: Option<u32>, color: flamewm_render_core::Color) -> CompiledNode {
    CompiledNode {
        parent,
        action: "a".to_string().into(),
        style: Style {
            background: ColorValue::Literal(color),
            ..Style::default()
        }
        .into(),
        ..node(id, NodeKind::Element)
    }
}

fn stacked_doc() -> (UiDocument, flamewm_render_core::LayoutResult) {
    let mut doc = make_doc(
        Vec::new(),
        Vec::new(),
        vec![
            el_color("base", None, flamewm_render_core::Color::rgb(10, 20, 30)),
            el_color("top", None, flamewm_render_core::Color::rgb(200, 30, 40)),
        ],
    );
    doc.layer("base", UiLayer::Content).expect("base layer");
    doc.layer("top", UiLayer::Popover).expect("top layer");
    let base = doc.document.node_by_id("base").expect("base index");
    let top = doc.document.node_by_id("top").expect("top index");
    assert_eq!(doc.document.effective_z_index(base), 0);
    assert_eq!(doc.document.effective_z_index(top), 1000);
    let mut boxes =
        vec![flamewm_render_core::LayoutBox::default(); doc.document.document.nodes.len()];
    for entry in &mut boxes {
        entry.rect = flamewm_render_core::Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
    }
    let count = doc.document.document.nodes.len();
    let mut z_order: Vec<u32> = (0..count as u32).collect();
    z_order.sort_by_key(|index| (doc.document.effective_z_index(*index), i64::from(*index)));
    let layout = flamewm_render_core::LayoutResult {
        boxes,
        contents: vec![flamewm_render_core::Rect::default(); count],
        revision: doc.document.revision(),
        z_order,
    };
    (doc, layout)
}

#[test]
fn layer_mutation_reaches_effective_z_index() {
    let (mut doc, _) = stacked_doc();
    let top = doc.document.node_by_id("top").expect("top index");
    assert_eq!(
        doc.document.effective_z_index(top),
        UiLayer::Popover.z_index()
    );
    doc.layer("top", UiLayer::Background).expect("relayer");
    assert_eq!(
        doc.document.effective_z_index(top),
        UiLayer::Background.z_index()
    );
}

#[test]
fn paint_order_follows_layer() {
    let (doc, layout) = stacked_doc();
    let commands = flamewm_render_core::build_paint_commands(
        &doc.document,
        &layout,
        InteractionState::default(),
    );
    let base_bg = flamewm_render_core::Color::rgb(10, 20, 30);
    let top_bg = flamewm_render_core::Color::rgb(200, 30, 40);
    let fills: Vec<flamewm_render_core::Color> = commands
        .iter()
        .filter_map(|command| match command {
            flamewm_render_core::PaintCommand::FillRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(fills, vec![base_bg, top_bg]);
}

#[test]
fn hit_order_follows_layer() {
    let (doc, layout) = stacked_doc();
    let top = doc.document.node_by_id("top").expect("top index");
    assert_eq!(layout.hit_test_action(&doc.document, 5.0, 5.0), Some(top));
}

#[test]
fn layout_box_by_id_memo_follows_document_revision() {
    let sized = CompiledNode {
        parent: Some(0),
        style: Style {
            width: flamewm_render_core::Length::Px(50.0),
            height: flamewm_render_core::Length::Px(20.0),
            ..Style::default()
        }
        .into(),
        ..node("box", NodeKind::Element)
    };
    let root = CompiledNode {
        first_child: Some(1),
        ..node("root", NodeKind::Element)
    };
    let mut doc = make_doc(Vec::new(), Vec::new(), vec![root, sized]);
    let before = doc.layout_box_by_id("box", (200.0, 200.0)).expect("box");
    assert_eq!(doc.layout_box_by_id("box", (200.0, 200.0)), Some(before));
    doc.size("box", 33.0, 17.0).expect("size projection");
    let after = doc.layout_box_by_id("box", (200.0, 200.0)).expect("box");
    assert_ne!(Some(after), Some(before));
    assert_eq!((after.2, after.3), (33.0, 17.0));
}

#[test]
fn paint_only_color_edits_reuse_retained_layout() {
    let sized = CompiledNode {
        parent: Some(0),
        style: Style {
            width: flamewm_render_core::Length::Px(50.0),
            height: flamewm_render_core::Length::Px(20.0),
            ..Style::default()
        }
        .into(),
        ..node("box", NodeKind::Element)
    };
    let root = CompiledNode {
        first_child: Some(1),
        ..node("root", NodeKind::Element)
    };
    let mut doc = make_doc(Vec::new(), Vec::new(), vec![root, sized]);
    let viewport = (200.0, 200.0);
    let before = doc.layout_box_by_id("box", viewport).expect("box");
    let passes = flamewm_render_core::layout_passes_on_this_thread();
    for step in 0..50u8 {
        let shade = UiColor {
            r: step,
            g: 0,
            b: 0,
            a: 255,
        };
        doc.background("box", shade).expect("background");
        assert_eq!(doc.layout_box_by_id("box", viewport), Some(before));
    }
    assert_eq!(
        flamewm_render_core::layout_passes_on_this_thread(),
        passes,
        "50 paint-only edits must reuse one layout pass"
    );
    doc.size("box", 33.0, 17.0).expect("size projection");
    doc.layout_box_by_id("box", viewport).expect("box");
    assert_eq!(
        flamewm_render_core::layout_passes_on_this_thread(),
        passes + 1,
        "a size edit must relayout exactly once"
    );
}

#[test]
fn font_family_projection_reaches_runtime_document() {
    let mut doc = image_node_doc();
    doc.font_family("Noto Sans".to_string())
        .expect("font family projection");
    assert_eq!(doc.document.ui_font_family(), "Noto Sans");
    assert!(doc.font_family(String::new()).is_err());
}

// OBSERVABLE: a foreground can bind to a declared variable, unknown names are refused, and a
// `color_variable` update changes the variable the binding reads. MUTATION: accepting an
// unknown name fails here.
#[test]
fn foreground_variable_follows_color_variable_updates() {
    let default = flamewm_render_core::Color::rgb(0xff, 0xc8, 0x3d);
    let mut doc = make_doc(
        Vec::new(),
        vec![ColorVariable {
            name: "--weather-sun".to_string().into(),
            default,
        }],
        vec![el_color("glyph", None, default)],
    );
    UiDocumentAccess::foreground_variable(&mut doc, "glyph", "--weather-sun")
        .expect("bind foreground");
    assert!(UiDocumentAccess::foreground_variable(&mut doc, "glyph", "--missing").is_err());
    UiDocumentAccess::color_variable(
        &mut doc,
        "--weather-sun",
        UiColor {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
    )
    .expect("variable projection");
    assert_eq!(
        doc.document.variable_values[0],
        flamewm_render_core::Color::rgb(1, 2, 3)
    );
}

#[test]
fn color_variable_projection_reaches_runtime_document() {
    let default = flamewm_render_core::Color::rgb(0xef, 0x40, 0x48);
    let mut doc = make_doc(
        Vec::new(),
        vec![ColorVariable {
            name: "--accent".to_string().into(),
            default,
        }],
        vec![el_color("root", None, default)],
    );
    UiDocumentAccess::color_variable(
        &mut doc,
        "--accent",
        UiColor {
            r: 1,
            g: 2,
            b: 3,
            a: 77,
        },
    )
    .expect("variable projection");
    assert_eq!(
        doc.document.variable_values[0],
        flamewm_render_core::Color {
            r: 1,
            g: 2,
            b: 3,
            a: 77
        }
    );
    assert!(
        UiDocumentAccess::color_variable(
            &mut doc,
            "--missing",
            UiColor {
                r: 0,
                g: 0,
                b: 0,
                a: 0
            }
        )
        .is_err()
    );
}

#[test]
fn progress_fill_reaches_the_node_through_the_access_trait() {
    let mut doc = make_doc(
        Vec::new(),
        Vec::new(),
        vec![el_color(
            "row",
            None,
            flamewm_render_core::Color::rgb(10, 20, 30),
        )],
    );
    let index = doc.document.node_by_id("row").expect("row index");
    let tint = UiColor::from_rgb(0x0000_78d7, 0x80);
    doc.progress_fill(
        "row",
        Some(UiProgress {
            fraction: 0.4,
            color: tint,
        }),
    )
    .expect("progress");
    let fill = doc.document.progress_fill(index).expect("fill stored");
    assert!((fill.fraction - 0.4).abs() < f32::EPSILON);
    assert_eq!(fill.color, flamewm_render_core::Color::from(tint));
    doc.progress_fill("row", None).expect("clear");
    assert!(doc.document.progress_fill(index).is_none());
    assert!(doc.progress_fill("missing", None).is_err());
}

/// Root with two isolated absolute leaves: the marquee that pointer motion moves
/// and an unrelated sibling whose box must stay put.
fn isolated_pair_doc() -> UiDocument {
    let absolute = |id: &str, next_sibling: Option<u32>| CompiledNode {
        parent: Some(0),
        next_sibling,
        style: Style {
            position: Position::Absolute,
            width: Length::Px(40.0),
            height: Length::Px(20.0),
            ..Style::default()
        }
        .into(),
        ..node(id, NodeKind::Element)
    };
    let marquee = absolute("marquee", Some(2));
    let sibling = absolute("sibling", None);
    let root = CompiledNode {
        first_child: Some(1),
        ..node("root", NodeKind::Element)
    };
    make_doc(Vec::new(), Vec::new(), vec![root, marquee, sibling])
}

fn viewport_rect(viewport: (f32, f32)) -> Rect {
    Rect::new(0.0, 0.0, viewport.0, viewport.1)
}

#[test]
fn repeated_no_op_setters_keep_revisions_damage_and_layout_passes() {
    let mut doc = isolated_pair_doc();
    let viewport = (200.0, 200.0);
    let interaction = InteractionState::default();
    let tint = UiColor::from_rgb(0x00ff_ffff, 0x80);
    let fill = UiProgress {
        fraction: 0.4,
        color: tint,
    };
    // Establish the values once; everything after this is a repeated identical write.
    doc.position("marquee", 10.0, 12.0).expect("position");
    doc.size("marquee", 40.0, 20.0).expect("size");
    doc.progress_fill("marquee", Some(fill)).expect("progress");
    doc.background("marquee", tint).expect("background");
    let baseline = LayoutEngine::compute(&doc.document, viewport.0, viewport.1, interaction);
    let _ = doc.document.take_incremental_damage(
        &baseline,
        &baseline,
        interaction,
        viewport_rect(viewport),
    );
    let revision = doc.document.revision();
    let layout_revision = doc.document.layout_revision();
    let geometry_revision = doc.document.geometry_revision();
    // Warm the memo before sampling the pass counter: the first query is the
    // one pass all later repeated no-op writes must reuse.
    let sibling_box = doc.layout_box_by_id("sibling", viewport);
    let passes = flamewm_render_core::layout_passes_on_this_thread();

    for _ in 0..50 {
        doc.position("marquee", 10.0, 12.0).expect("position");
        doc.size("marquee", 40.0, 20.0).expect("size");
        doc.progress_fill("marquee", Some(fill)).expect("progress");
        doc.background("marquee", tint).expect("background");
        assert_eq!(doc.layout_box_by_id("sibling", viewport), sibling_box);
    }
    assert_eq!(
        doc.document.revision(),
        revision,
        "no-op writes must not bump revision"
    );
    assert_eq!(doc.document.layout_revision(), layout_revision);
    assert_eq!(doc.document.geometry_revision(), geometry_revision);
    assert_eq!(
        flamewm_render_core::layout_passes_on_this_thread(),
        passes,
        "no-op writes must not invalidate the layout memo"
    );
    assert_eq!(
        doc.document.take_incremental_damage(
            &baseline,
            &baseline,
            interaction,
            viewport_rect(viewport)
        ),
        SurfaceDamage::None,
        "no-op writes must leave no node damage"
    );
}

#[test]
fn isolated_geometry_change_dirties_only_the_moved_node() {
    let mut doc = isolated_pair_doc();
    let viewport = (200.0, 200.0);
    let interaction = InteractionState::default();
    let old = LayoutEngine::compute(&doc.document, viewport.0, viewport.1, interaction);
    let layout_revision = doc.document.layout_revision();
    let sibling_box = doc.layout_box_by_id("sibling", viewport).expect("sibling");
    let marquee_box = doc.layout_box_by_id("marquee", viewport).expect("marquee");
    let _ = doc
        .document
        .take_incremental_damage(&old, &old, interaction, viewport_rect(viewport));

    doc.position("marquee", 24.0, 16.0).expect("move");
    let new = LayoutEngine::compute(&doc.document, viewport.0, viewport.1, interaction);
    let damage =
        doc.document
            .take_incremental_damage(&old, &new, interaction, viewport_rect(viewport));
    assert!(
        !matches!(damage, SurfaceDamage::Full | SurfaceDamage::None),
        "one isolated move must stay node-local damage: {damage:?}"
    );
    assert_eq!(doc.document.layout_revision(), layout_revision);
    assert_eq!(doc.layout_box_by_id("sibling", viewport), Some(sibling_box));
    assert_ne!(doc.layout_box_by_id("marquee", viewport), Some(marquee_box));
}

#[test]
fn isolated_size_change_dirties_only_the_resized_node() {
    let mut doc = isolated_pair_doc();
    let viewport = (200.0, 200.0);
    let interaction = InteractionState::default();
    let old = LayoutEngine::compute(&doc.document, viewport.0, viewport.1, interaction);
    let layout_revision = doc.document.layout_revision();
    let sibling_box = doc.layout_box_by_id("sibling", viewport).expect("sibling");
    let old_marquee = doc.layout_box_by_id("marquee", viewport).expect("marquee");
    let _ = doc
        .document
        .take_incremental_damage(&old, &old, interaction, viewport_rect(viewport));

    // Size-only write on an absolute leaf: same isolation contract as the position write above.
    doc.size("marquee", 64.0, 30.0).expect("resize");
    let new = LayoutEngine::compute(&doc.document, viewport.0, viewport.1, interaction);
    let damage =
        doc.document
            .take_incremental_damage(&old, &new, interaction, viewport_rect(viewport));
    assert!(
        !matches!(damage, SurfaceDamage::Full | SurfaceDamage::None),
        "one isolated resize must stay node-local damage: {damage:?}"
    );
    assert_eq!(
        doc.document.layout_revision(),
        layout_revision,
        "absolute resize must not advance the layout revision"
    );
    assert_eq!(doc.layout_box_by_id("sibling", viewport), Some(sibling_box));
    let new_marquee = doc.layout_box_by_id("marquee", viewport).expect("marquee");
    assert_ne!(new_marquee, old_marquee);

    // Every damaged rect lies inside the union of the old and new marquee boxes.
    let x0 = old_marquee.0.min(new_marquee.0);
    let y0 = old_marquee.1.min(new_marquee.1);
    let x1 = (old_marquee.0 + old_marquee.2).max(new_marquee.0 + new_marquee.2);
    let y1 = (old_marquee.1 + old_marquee.3).max(new_marquee.1 + new_marquee.3);
    let rects: Vec<Rect> = match damage {
        SurfaceDamage::Region(rect) => vec![rect],
        SurfaceDamage::Regions(set) => set.as_slice().to_vec(),
        other => panic!("expected region damage, got {other:?}"),
    };
    for rect in rects {
        assert!(
            rect.x >= x0 && rect.y >= y0 && rect.x + rect.width <= x1 && rect.y + rect.height <= y1,
            "damage {rect:?} escapes the marquee boxes ({x0},{y0})-({x1},{y1})"
        );
    }
}

#[test]
fn progress_fill_validation_and_clear_are_unchanged_by_the_early_out() {
    let mut doc = isolated_pair_doc();
    let fill = UiProgress {
        fraction: 0.25,
        color: UiColor::from_rgb(0x00ff_ffff, 0x80),
    };
    doc.progress_fill(
        "marquee",
        Some(UiProgress {
            fraction: f32::NAN,
            ..fill
        }),
    )
    .expect_err("NaN must still be refused");
    doc.progress_fill(
        "marquee",
        Some(UiProgress {
            fraction: f32::INFINITY,
            ..fill
        }),
    )
    .expect_err("infinity must still be refused");
    doc.progress_fill("marquee", Some(fill))
        .expect("valid fill");
    doc.progress_fill(
        "marquee",
        Some(UiProgress {
            fraction: fill.fraction,
            ..fill
        }),
    )
    .expect("repeat");
    doc.progress_fill("marquee", None).expect("clear");
    doc.progress_fill("marquee", None).expect("repeat clear");
    doc.progress_fill("missing", None)
        .expect_err("missing node");
}

#[test]
fn from_rgb_unpacks_0xrrggbb_and_keeps_alpha() {
    let color = UiColor::from_rgb(0x0011_2233, 0xff);
    assert_eq!(
        color,
        UiColor {
            r: 0x11,
            g: 0x22,
            b: 0x33,
            a: 0xff
        }
    );
}

#[test]
fn owned_document_keeps_focus_request_for_its_window() {
    let button = CompiledNode {
        action: std::borrow::Cow::Borrowed("open"),
        ..node("open-button", NodeKind::Element)
    };
    let mut doc = make_doc(
        Vec::new(),
        Vec::new(),
        vec![button, node("plain", NodeKind::Element)],
    );
    UiDocumentAccess::set_focus_node(&mut doc, Some("open-button"))
        .expect("owned document focuses its node");
    assert_eq!(UiDocumentAccess::focused_action(&doc), Some("open"));
    assert!(UiDocumentAccess::set_focus_node(&mut doc, Some("missing")).is_err());
    UiDocumentAccess::set_focus_node(&mut doc, Some("plain"))
        .expect("a node without an action is not an error");
    assert_eq!(
        UiDocumentAccess::focused_action(&doc),
        None,
        "a node that cannot take focus clears the ring instead of taking it"
    );
    let (runtime, ..) = doc.into_parts();
    assert_eq!(
        runtime.focus(),
        None,
        "focus is cleared, not parked on node 1"
    );
}

#[test]
fn replace_document_keeps_window_state_and_pending_requests() {
    let variable = |value: u8| ColorVariable {
        name: "--accent".into(),
        default: Color::rgb(value, value, value),
    };
    let (mut runtime, ..) = make_doc(
        Vec::new(),
        vec![variable(1)],
        vec![node("old", NodeKind::Element)],
    )
    .into_parts();
    runtime.set_ui_scale(2.0).expect("scale");
    runtime.set_ui_text_scale(1.5).expect("text scale");
    runtime
        .set_ui_font_defaults(2.0, true)
        .expect("font defaults");
    runtime.set_ui_text_shadow(false);
    runtime.set_live_viewport((640.0, 480.0));
    runtime
        .set_color_variable("--accent", Color::rgb(9, 8, 7))
        .expect("variable");
    runtime.request_close();
    runtime.request_window_title("Terminal");
    runtime.request_window_backdrop(None);

    let next = make_doc(
        Vec::new(),
        vec![variable(1)],
        vec![node("new", NodeKind::Element)],
    );
    UiDocumentView::from_runtime(&mut runtime, None).replace_document(next);

    assert!(runtime.node_by_id("new").is_some());
    assert!(runtime.node_by_id("old").is_none());
    assert_eq!(runtime.ui_scale(), 2.0);
    assert_eq!(runtime.ui_text_scale(), 1.5);
    assert_eq!(runtime.ui_font_size_offset(), 2.0);
    assert!(runtime.ui_font_bold());
    assert!(!runtime.ui_text_shadow());
    assert_eq!(runtime.live_viewport(), Some((640.0, 480.0)));
    assert_eq!(runtime.variable_values[0], Color::rgb(9, 8, 7));
    assert!(runtime.take_close_request());
    assert_eq!(runtime.take_window_title().as_deref(), Some("Terminal"));
    assert_eq!(
        runtime.take_window_backdrop(),
        Some(flamewm_render_core::WindowBackdropRequest::Remove)
    );
}
