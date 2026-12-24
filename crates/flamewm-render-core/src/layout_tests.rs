use super::*;

/// Root (index 0) holding `rows` element rows; row `i` is element `1 + 2i` with one text child `2 + 2i`.
fn rows_document(rows: &[(String, Style)]) -> RuntimeDocument {
    let count = rows.len() as u32;
    let mut nodes = vec![CompiledNode {
        kind: NodeKind::Element,
        parent: None,
        first_child: (count > 0).then_some(1),
        next_sibling: None,
        id: "root".to_string().into(),
        action: std::borrow::Cow::Borrowed(""),
        text: "".to_string().into(),
        image: None,
        style: Style::default().into(),
        hover_style: None,
        active_style: None,
        focus_style: None,
    }];
    for (i, (text, style)) in rows.iter().enumerate() {
        let row = 1 + 2 * i as u32;
        let text_index = row + 1;
        nodes.push(CompiledNode {
            kind: NodeKind::Element,
            parent: Some(0),
            first_child: Some(text_index),
            next_sibling: (i + 1 < rows.len()).then_some(row + 2),
            id: format!("row{i}").into(),
            action: std::borrow::Cow::Borrowed(""),
            text: "".to_string().into(),
            image: None,
            style: style.clone().into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        });
        nodes.push(CompiledNode {
            kind: NodeKind::Text,
            parent: Some(row),
            first_child: None,
            next_sibling: None,
            id: "".to_string().into(),
            action: std::borrow::Cow::Borrowed(""),
            text: text.clone().into(),
            image: None,
            style: Style::default().into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        });
    }
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("rows document validates")
}

fn geometry_node(
    kind: NodeKind,
    parent: Option<u32>,
    first_child: Option<u32>,
    next_sibling: Option<u32>,
    id: &str,
    style: Style,
) -> CompiledNode {
    CompiledNode {
        kind,
        parent,
        first_child,
        next_sibling,
        id: id.to_string().into(),
        action: std::borrow::Cow::Borrowed(""),
        text: "".to_string().into(),
        image: None,
        style: style.into(),
        hover_style: None,
        active_style: None,
        focus_style: None,
    }
}

/// Absolute box of `px` by `px` at the origin; flow nodes use the defaults.
fn absolute_box(width: f32, height: f32) -> Style {
    Style {
        position: Position::Absolute,
        width: Length::Px(width),
        height: Length::Px(height),
        ..Style::default()
    }
}

/// root > [panel > text, overlay (abs leaf), frame (abs, padded, hidden) > badge (abs leaf),
/// scroller (overflow auto) > inner (abs leaf)]. `overlay`/`badge` take the patch path;
/// `inner` sits under a scrolling ancestor and must fall back to a full compute.
fn geometry_document() -> RuntimeDocument {
    let mut frame = absolute_box(200.0, 150.0);
    frame.padding = Edges {
        top: 6.0,
        right: 6.0,
        bottom: 6.0,
        left: 6.0,
    };
    frame.overflow_x = Overflow::Hidden;
    frame.overflow_y = Overflow::Hidden;
    let scroller = Style {
        overflow_x: Overflow::Hidden,
        overflow_y: Overflow::Auto,
        ..Style::default()
    };
    let nodes = vec![
        geometry_node(
            NodeKind::Element,
            None,
            Some(1),
            None,
            "root",
            Style::default(),
        ),
        geometry_node(
            NodeKind::Element,
            Some(0),
            Some(2),
            Some(3),
            "panel",
            Style::default(),
        ),
        geometry_node(NodeKind::Text, Some(1), None, None, "", Style::default()),
        geometry_node(
            NodeKind::Element,
            Some(0),
            None,
            Some(4),
            "overlay",
            absolute_box(120.0, 80.0),
        ),
        geometry_node(NodeKind::Element, Some(0), Some(5), Some(6), "frame", frame),
        geometry_node(
            NodeKind::Element,
            Some(4),
            None,
            None,
            "badge",
            absolute_box(20.0, 20.0),
        ),
        geometry_node(
            NodeKind::Element,
            Some(0),
            Some(7),
            None,
            "scroller",
            scroller,
        ),
        geometry_node(
            NodeKind::Element,
            Some(6),
            None,
            None,
            "inner",
            absolute_box(40.0, 30.0),
        ),
    ];
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("geometry document validates")
}

fn assert_same_layout(patched: &LayoutResult, full: &LayoutResult) {
    assert_eq!(
        patched.boxes, full.boxes,
        "patched boxes must equal full compute"
    );
    assert_eq!(
        patched.contents, full.contents,
        "patched contents must equal full compute"
    );
    assert_eq!(patched.z_order, full.z_order);
}

#[test]
fn isolated_geometry_patch_matches_full_compute_over_random_moves() {
    let interaction = InteractionState::default();
    let mut doc = geometry_document();
    let mut layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    let layout_revision = doc.layout_revision();
    // Fixed-seed LCG: a deterministic stream of overlay and badge moves and resizes.
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |bound: f32| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as f32 / (1u64 << 31) as f32) * bound
    };
    for step in 0..400 {
        let target = if step % 3 == 0 { "badge" } else { "overlay" };
        if step % 5 == 4 {
            let (width, height) = (next(160.0) + 1.0, next(120.0) + 1.0);
            doc.set_size_px(target, width, height).expect("size");
        } else {
            doc.set_position_px(target, next(700.0), next(500.0))
                .expect("move");
        }
        let passes = layout_passes_on_this_thread();
        assert!(
            doc.patch_layout(&mut layout, interaction),
            "step {step}: isolated move must patch"
        );
        assert_eq!(
            layout_passes_on_this_thread(),
            passes,
            "patch must not run a full compute"
        );
        assert_eq!(
            doc.layout_revision(),
            layout_revision,
            "isolated moves keep layout revision"
        );
        assert_eq!(layout.revision, doc.revision());
        assert_same_layout(
            &layout,
            &LayoutEngine::compute(&doc, 800.0, 600.0, interaction),
        );
    }
}

#[test]
fn patch_falls_back_to_full_compute_when_not_provably_safe() {
    let interaction = InteractionState::default();
    let mut doc = geometry_document();
    let mut layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);

    // Under a scrolling ancestor: the scroller's content offset is not modelled by the patch.
    doc.set_position_px("inner", 10.0, 12.0)
        .expect("inner move");
    assert!(!doc.patch_layout(&mut layout, interaction));
    layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    assert_same_layout(
        &layout,
        &LayoutEngine::compute(&doc, 800.0, 600.0, interaction),
    );

    // In-flow geometry moves the layout revision: never patched.
    doc.set_position_px("panel", 3.0, 3.0).expect("flow move");
    assert!(!doc.patch_layout(&mut layout, interaction));
    layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    // After the full compute the next isolated move patches again.
    doc.set_position_px("overlay", 300.0, 40.0)
        .expect("overlay move");
    assert!(doc.patch_layout(&mut layout, interaction));
    assert_same_layout(
        &layout,
        &LayoutEngine::compute(&doc, 800.0, 600.0, interaction),
    );
}

/// Terminal-like runs: absolutely positioned boxes holding one text node each, some sized by their
/// text. Text, visibility, weight and position writes patch the retained layout, and the result
/// equals a full compute at every step.
#[test]
fn isolated_text_box_patch_matches_full_compute() {
    let interaction = InteractionState::default();
    let rows: Vec<(String, Style)> = (0..12)
        .map(|i| {
            let style = if i % 2 == 0 {
                absolute_box(80.0, 16.0)
            } else {
                Style {
                    position: Position::Absolute,
                    ..Style::default()
                }
            };
            (format!("cell {i}"), style)
        })
        .collect();
    let mut doc = rows_document(&rows);
    let mut layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    let layout_revision = doc.layout_revision();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |bound: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };
    for step in 0..400 {
        let row = format!("row{}", next(12));
        match step % 4 {
            0 => doc
                .set_text(&row, "x".repeat(next(40) as usize))
                .expect("text"),
            1 => doc.set_visible(&row, next(3) != 0).expect("visibility"),
            2 => doc
                .set_position_px(&row, next(700) as f32, next(500) as f32)
                .expect("move"),
            _ => doc
                .set_font_weight(&row, if next(2) == 0 { 400 } else { 700 })
                .expect("weight"),
        }
        let passes = layout_passes_on_this_thread();
        assert!(
            doc.patch_layout(&mut layout, interaction),
            "step {step}: isolated text box must patch"
        );
        assert_eq!(layout_passes_on_this_thread(), passes);
        assert_eq!(doc.layout_revision(), layout_revision);
        assert_eq!(layout.revision, doc.revision());
        assert_same_layout(
            &layout,
            &LayoutEngine::compute(&doc, 800.0, 600.0, interaction),
        );
    }
}

/// Text in normal flow resizes its parent and pushes its siblings: never patched.
#[test]
fn flow_text_change_invalidates_layout() {
    let interaction = InteractionState::default();
    let mut doc = rows_document(&bench_rows(3));
    let mut layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    let layout_revision = doc.layout_revision();
    doc.set_text(
        "row1",
        "a much longer line that wraps differently than before",
    )
    .expect("text");
    doc.set_visible("row2", false).expect("visibility");
    assert_ne!(doc.layout_revision(), layout_revision);
    assert!(!doc.patch_layout(&mut layout, interaction));
}

fn bench_rows(count: usize) -> Vec<(String, Style)> {
    (0..count)
        .map(|i| {
            let text = format!(
                "row {i}: the quick brown fox jumps over the lazy dog {}",
                i * 7
            );
            let style = Style {
                text_wrap: TextWrap::Wrap,
                font_size: 13.0,
                ..Style::default()
            };
            (text, style)
        })
        .collect()
}

/// Diagnostic timing, not a pass/fail gate:
/// `cargo test -p flamewm-render-core --locked layout_compute_bench -- --ignored --nocapture`
#[test]
#[ignore]
fn layout_compute_bench() {
    let mut doc = rows_document(&bench_rows(300));
    let interaction = InteractionState::default();
    let iterations = 50u32;

    let start = std::time::Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(LayoutEngine::compute(&doc, 900.0, 800.0, interaction));
    }
    let full = start.elapsed() / iterations;

    let start = std::time::Instant::now();
    for i in 0..iterations {
        let text = format!("row 7: edited {i} with a different length {}", i * 13);
        doc.set_text("row7", text).expect("edit");
        std::hint::black_box(LayoutEngine::compute(&doc, 900.0, 800.0, interaction));
    }
    let edit = start.elapsed() / iterations;
    println!(
        "layout_compute_bench 300 text rows: compute(unchanged)={full:?} edit+compute={edit:?} profile={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// A same-width text edit keeps every box, so damage stays Text-only; a size change is still resolved.
#[test]
fn text_edit_damage_follows_box_change() {
    let mut doc = rows_document(&bench_rows(20));
    let interaction = InteractionState::default();
    let viewport = Rect {
        x: 0.0,
        y: 0.0,
        width: 900.0,
        height: 800.0,
    };
    // Construction latches a full dirty state; flush it so only the edits below are tracked.
    let initial = LayoutEngine::compute(&doc, 900.0, 800.0, interaction);
    let _ = doc.take_incremental_damage(&initial, &initial, interaction, viewport);

    let old = LayoutEngine::compute(&doc, 900.0, 800.0, interaction);
    doc.set_text(
        "row3",
        "row 4: the quick brown fox jumps over the lazy dog 21",
    )
    .expect("same-width edit");
    let new = LayoutEngine::compute(&doc, 900.0, 800.0, interaction);
    assert_eq!(old.boxes, new.boxes, "same-width edit must not move boxes");
    assert!(matches!(
        doc.take_incremental_damage(&old, &new, interaction, viewport),
        SurfaceDamage::Region(_)
    ));

    let old = new;
    doc.set_text("row3", "row 3\nline two\nline three")
        .expect("size-changing edit");
    let new = LayoutEngine::compute(&doc, 900.0, 800.0, interaction);
    assert_ne!(old.boxes, new.boxes, "extra lines must change the row box");
    assert_ne!(
        doc.take_incremental_damage(&old, &new, interaction, viewport),
        SurfaceDamage::None
    );
}

#[test]
fn hidden_scroller_does_not_contribute_scroll_extent() {
    let scroller = Style {
        width: Length::Px(50.0),
        overflow_y: Overflow::Auto,
        ..Style::default()
    };
    let tall = Style {
        height: Length::Px(300.0),
        ..Style::default()
    };
    let nodes = vec![
        geometry_node(
            NodeKind::Element,
            None,
            Some(1),
            None,
            "root",
            Style::default(),
        ),
        geometry_node(
            NodeKind::Element,
            Some(0),
            Some(2),
            None,
            "scroller",
            scroller,
        ),
        geometry_node(NodeKind::Element, Some(1), None, None, "tall", tall),
    ];
    let mut document = RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("scroll document validates");

    let visible = LayoutEngine::compute(&document, 200.0, 200.0, InteractionState::default());
    assert!(visible.content_extent(1).height >= 300.0);

    document
        .set_visible("scroller", false)
        .expect("hide scroller");
    let hidden = LayoutEngine::compute(&document, 200.0, 200.0, InteractionState::default());
    assert!(hidden.content_extent(1).height < 300.0);
}

#[test]
fn a_window_backdrop_request_is_taken_once_by_the_render_loop() {
    let mut document = rows_document(&[("row".to_string(), Style::default())]);
    assert_eq!(document.take_window_backdrop(), None);
    document.request_window_backdrop(None);
    assert_eq!(
        document.take_window_backdrop(),
        Some(WindowBackdropRequest::Remove)
    );
    assert_eq!(document.take_window_backdrop(), None);
}

#[test]
fn explicit_px_width_overflows_parent_but_max_width_percent_clamps_to_it() {
    let wide = Style {
        width: Length::Px(300.0),
        ..Style::default()
    };
    let clamped = Style {
        width: Length::Px(300.0),
        max_width: Length::Percent(1.0),
        ..Style::default()
    };
    let nodes = vec![
        geometry_node(
            NodeKind::Element,
            None,
            Some(1),
            None,
            "root",
            Style::default(),
        ),
        geometry_node(NodeKind::Element, Some(0), None, Some(2), "wide", wide),
        geometry_node(NodeKind::Element, Some(0), None, None, "clamped", clamped),
    ];
    let document = RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("width document validates");

    let layout = LayoutEngine::compute(&document, 200.0, 200.0, InteractionState::default());
    // CSS parity: an explicit px width is not clamped by its parent; max-width:100% is.
    assert_eq!(layout.boxes[1].rect.width, 300.0);
    assert_eq!(layout.boxes[2].rect.width, 200.0);
}

/// A right- or bottom-anchored absolute box with an explicit size above its max must end flush
/// with that edge: the anchor uses the clamped size, not the explicit one.
#[test]
fn right_and_bottom_anchored_absolute_box_clamps_before_anchoring() {
    let anchored = Style {
        position: Position::Absolute,
        right: Length::Px(0.0),
        bottom: Length::Px(0.0),
        width: Length::Px(300.0),
        height: Length::Px(120.0),
        max_width: Length::Px(100.0),
        max_height: Length::Px(40.0),
        ..Style::default()
    };
    let root = Style {
        width: Length::Px(200.0),
        height: Length::Px(200.0),
        ..Style::default()
    };
    let document = RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes: vec![
            geometry_node(NodeKind::Element, None, Some(1), None, "root", root),
            geometry_node(NodeKind::Element, Some(0), None, None, "anchored", anchored),
        ],
    })
    .expect("document validates");

    let layout = LayoutEngine::compute(&document, 200.0, 200.0, InteractionState::default());
    let rect = layout.boxes[1].rect;
    assert_eq!((rect.width, rect.height), (100.0, 40.0));
    assert_eq!(rect.x + rect.width, 200.0);
    assert_eq!(rect.y + rect.height, 200.0);
}

/// A right-anchored absolute box whose explicit width is below its min-width must also end flush
/// with the right edge, at the minimum size.
#[test]
fn right_anchored_absolute_box_honours_min_width_before_anchoring() {
    let anchored = Style {
        position: Position::Absolute,
        right: Length::Px(0.0),
        top: Length::Px(0.0),
        width: Length::Px(50.0),
        height: Length::Px(20.0),
        min_width: Length::Px(120.0),
        ..Style::default()
    };
    let root = Style {
        width: Length::Px(200.0),
        height: Length::Px(200.0),
        ..Style::default()
    };
    let document = RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes: vec![
            geometry_node(NodeKind::Element, None, Some(1), None, "root", root),
            geometry_node(NodeKind::Element, Some(0), None, None, "anchored", anchored),
        ],
    })
    .expect("document validates");

    let layout = LayoutEngine::compute(&document, 200.0, 200.0, InteractionState::default());
    let rect = layout.boxes[1].rect;
    assert_eq!((rect.width, rect.height), (120.0, 20.0));
    assert_eq!(rect.x + rect.width, 200.0);
}

#[test]
fn clamp_length_lets_min_win_over_max_like_css() {
    let px = Length::Px;
    // Non-conflicting bounds clamp to the nearer limit.
    assert_eq!(clamp_length(500.0, px(10.0), px(40.0), 200.0), 40.0);
    assert_eq!(clamp_length(5.0, px(10.0), px(40.0), 200.0), 10.0);
    assert_eq!(clamp_length(25.0, px(10.0), px(40.0), 200.0), 25.0);
    // Conflicting bounds (min > max): min-width wins for every input.
    assert_eq!(clamp_length(50.0, px(80.0), px(40.0), 200.0), 80.0);
    assert_eq!(clamp_length(500.0, px(80.0), px(40.0), 200.0), 80.0);
    assert_eq!(clamp_length(10.0, px(80.0), px(40.0), 200.0), 80.0);
    // Percent bounds resolve against the available size.
    assert_eq!(
        clamp_length(150.0, Length::Auto, Length::Percent(0.5), 200.0),
        100.0
    );
    assert_eq!(
        clamp_length(150.0, Length::Percent(0.8), Length::Percent(0.5), 200.0),
        160.0
    );
}

/// An absolute element with no children (a caret-like marker) beside a text box. Repeated
/// isolated position writes must patch to the same boxes a full compute produces.
#[test]
fn isolated_childless_box_patch_matches_full_compute() {
    let padded_flex = Style {
        display: Display::Flex,
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        padding: Edges {
            top: 6.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        },
        overflow_x: Overflow::Hidden,
        overflow_y: Overflow::Hidden,
        ..absolute_box(300.0, 50.0)
    };
    childless_patch_matches_full_compute(absolute_box(300.0, 50.0), true);
    // Flex parent: the full compute offsets the caret by the flow cursor, so the patch declines.
    childless_patch_matches_full_compute(padded_flex, false);
}

fn childless_patch_matches_full_compute(pill: Style, expect_patch: bool) {
    let interaction = InteractionState::default();
    // root > pill > [label (flow, text), caret (absolute, childless)]: the caret shares its flex
    // parent with in-flow siblings, as the assistant composer does.
    let nodes = vec![
        geometry_node(
            NodeKind::Element,
            None,
            Some(1),
            None,
            "root",
            Style::default(),
        ),
        geometry_node(NodeKind::Element, Some(0), Some(2), None, "pill", pill),
        geometry_node(
            NodeKind::Element,
            Some(1),
            Some(3),
            Some(4),
            "label",
            Style::default(),
        ),
        geometry_node(NodeKind::Text, Some(2), None, None, "", Style::default()),
        geometry_node(
            NodeKind::Element,
            Some(1),
            None,
            None,
            "caret",
            absolute_box(2.0, 16.0),
        ),
    ];
    let mut doc = RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("document validates");
    let mut layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
    for step in 0..12u32 {
        let (x, y) = (10.0 + step as f32 * 7.0, 4.0 + (step % 3) as f32 * 9.0);
        doc.set_position_px("caret", x, y).expect("caret move");
        let patched = doc.patch_layout(&mut layout, interaction);
        assert_eq!(patched, expect_patch, "step {step}: patch decision");
        if !patched {
            layout = LayoutEngine::compute(&doc, 800.0, 600.0, interaction);
        }
        assert_same_layout(
            &layout,
            &LayoutEngine::compute(&doc, 800.0, 600.0, interaction),
        );
    }
}
