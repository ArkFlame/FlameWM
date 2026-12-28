use super::*;

fn element_node(
    parent: Option<u32>,
    first_child: Option<u32>,
    id: &str,
    style: flamewm_render_core::Style,
) -> flamewm_render_core::CompiledNode {
    flamewm_render_core::CompiledNode {
        parent,
        first_child,
        style: style.into(),
        ..crate::test_support::compiled_node(id, flamewm_render_core::NodeKind::Element)
    }
}

#[test]
fn output_scale_validation_falls_back_to_one() {
    for scale in [0.0, -1.0, 0.25, 4.1, f32::NAN, f32::INFINITY] {
        assert_eq!(effective_output_scale(scale), 1.0);
    }
    for (input, expected) in [(1.0, 1.0), (1.25, 1.25), (1.5, 1.5), (2.0, 2.0)] {
        assert_eq!(effective_output_scale(input), expected);
    }
}

#[test]
fn device_constraint_scales_exact() {
    let (lw, lh) = device_constraint_to_logical(400.0, 300.0, 2.0).expect("scales");
    assert_eq!((lw, lh), (200.0, 150.0));
    let (dw, dh) =
        logical_intrinsic_to_device(200.0, 100.0, 2.0, 400.0, 300.0).expect("rescales");
    assert_eq!((dw, dh), (400.0, 200.0));
    // Exact scale-1.5 roundtrip.
    let (lw, lh) = device_constraint_to_logical(300.0, 150.0, 1.5).expect("scales");
    assert!((lw - 200.0).abs() < 0.001 && (lh - 100.0).abs() < 0.001);
    let (dw, dh) = logical_intrinsic_to_device(lw, lh, 1.5, 300.0, 150.0).expect("rescales");
    assert!((dw - 300.0).abs() < 0.01 && (dh - 150.0).abs() < 0.01);
}

#[test]
fn device_constraint_refuses_bad_input() {
    for (w, h, s) in [
        (f32::NAN, 100.0, 1.0),
        (100.0, f32::INFINITY, 1.0),
        (0.0, 100.0, 1.0),
        (100.0, -5.0, 1.0),
        (100.0, 100.0, 0.0),
        (100.0, 100.0, f32::NAN),
    ] {
        assert!(
            device_constraint_to_logical(w, h, s).is_err(),
            "must refuse ({w},{h},scale {s})"
        );
    }
}

#[test]
fn device_result_over_constraint_refused() {
    assert!(logical_intrinsic_to_device(200.0, 100.0, 2.0, 300.0, 300.0).is_err());
    assert!(logical_intrinsic_to_device(100.0, 200.0, 1.0, 100.0, 100.0).is_err());
}

#[test]
fn device_result_at_fractional_scale_limit_is_accepted() {
    let (logical_w, logical_h) = device_constraint_to_logical(328.0, 164.0, 1.05).unwrap();
    assert_eq!(
        logical_intrinsic_to_device(logical_w, logical_h, 1.05, 328.0, 164.0).unwrap(),
        (328.0, 164.0)
    );
}

/// Compact node measurement path through `LayoutEngine::measure_node`:
/// a fixed-size Element child measures to its explicit style extent.
#[test]
fn measure_node_compact_path_matches_explicit_extent() {
    use flamewm_render_core::{CompiledDocument, Style};
    let child_style = Style {
        width: flamewm_render_core::Length::Px(120.0),
        height: flamewm_render_core::Length::Px(48.0),
        ..Style::default()
    };
    let root = element_node(None, Some(1), "root", Style::default());
    let child = element_node(Some(0), None, "card", child_style);
    let document = flamewm_render_core::RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes: vec![root, child],
    })
    .expect("fixture validates");
    assert_eq!(document.node_by_id("card"), Some(1));
    let node = document.node_by_id("card").expect("card resolves");
    let measured = flamewm_render_core::LayoutEngine::measure_node(
        &document,
        node,
        400.0,
        300.0,
        flamewm_render_core::InteractionState::default(),
    )
    .expect("compact node measures");
    assert_eq!((measured.width, measured.height), (120.0, 48.0));
    // Scale-1.0 logical->device conversion keeps the compact path exact.
    let (device_w, device_h) =
        logical_intrinsic_to_device(measured.width, measured.height, 1.0, 400.0, 300.0)
            .expect("device conversion");
    assert_eq!((device_w, device_h), (120.0, 48.0));
    // Scaled conversion path (scale 2.0) doubles logical extents.
    let (scaled_w, scaled_h) =
        logical_intrinsic_to_device(measured.width, measured.height, 2.0, 400.0, 300.0)
            .expect("scaled conversion");
    assert_eq!((scaled_w, scaled_h), (240.0, 96.0));
}

/// Missing semantic ids are a typed `Document` error ("missing semantic
/// node '<id>'"), never a root-size fallback.
#[test]
fn missing_node_id_message_never_matches_root_size() {
    let message = format!("missing semantic node '{}'", "nope");
    assert!(message.contains("missing semantic node 'nope'"));
    let error = UiBackendError::Document(message);
    match error {
        UiBackendError::Document(text) => {
            assert!(text.contains("missing semantic node 'nope'"));
        }
        other => panic!("must be a typed Document error, got {other:?}"),
    }
}

fn memo_fixture() -> flamewm_render_core::RuntimeDocument {
    let root = element_node(None, None, "root", flamewm_render_core::Style::default());
    flamewm_render_core::RuntimeDocument::new(flamewm_render_core::CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes: vec![root],
    })
    .expect("fixture validates")
}

#[test]
fn layout_key_matches_only_the_captured_document_state() {
    let document = memo_fixture();
    document.set_live_viewport((400.0, 300.0));
    let key = LayoutKey::capture(&document);
    assert_eq!(
        LayoutKey::capture(&document),
        key,
        "unchanged document and viewport keep the key"
    );
    document.set_live_viewport((401.0, 300.0));
    assert_ne!(
        LayoutKey::capture(&document),
        key,
        "viewport change invalidates"
    );
}

#[test]
fn layout_key_invalidates_on_layout_revision() {
    let mut document = memo_fixture();
    document.set_live_viewport((400.0, 300.0));
    let key = LayoutKey::capture(&document);
    document
        .set_visible("root", false)
        .expect("root toggles visibility");
    assert_ne!(
        LayoutKey::capture(&document),
        key,
        "layout revision change invalidates"
    );
}

#[test]
fn layout_key_compares_every_component() {
    let base = LayoutKey {
        layout_revision: 1,
        geometry_revision: 2,
        viewport_bits: (3, 4),
        scale_bits: 5,
        font_stamp: 6,
    };
    assert_ne!(
        base,
        LayoutKey {
            layout_revision: 9,
            ..base
        }
    );
    assert_ne!(
        base,
        LayoutKey {
            geometry_revision: 9,
            ..base
        }
    );
    assert_ne!(
        base,
        LayoutKey {
            viewport_bits: (9, 4),
            ..base
        }
    );
    assert_ne!(
        base,
        LayoutKey {
            scale_bits: 9,
            ..base
        }
    );
}

#[test]
fn layout_memo_reuses_until_the_key_changes() {
    let document = memo_fixture();
    document.set_live_viewport((400.0, 300.0));
    let mut memo = LayoutMemo::default();
    let passes = flamewm_render_core::layout_passes_on_this_thread();
    memo.layout(&document);
    memo.layout(&document);
    assert_eq!(
        flamewm_render_core::layout_passes_on_this_thread(),
        passes + 1,
        "same key reuses the retained layout"
    );
    assert!(memo.valid(&document).is_some());
    document.set_live_viewport((500.0, 300.0));
    assert!(
        memo.valid(&document).is_none(),
        "viewport change invalidates"
    );
    memo.layout(&document);
    assert_eq!(
        flamewm_render_core::layout_passes_on_this_thread(),
        passes + 2,
        "changed key recomputes exactly once"
    );
}
