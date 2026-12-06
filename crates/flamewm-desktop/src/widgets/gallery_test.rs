//! Add-widget gallery contracts, run against the compiled desktop document.
//!
//! Startup: the widget panels must not show before the first-paint guard and must stay hidden
//! until their open path runs. Open: the cards that do not fit the panel scroll inside a list
//! whose viewport clips them, and wheel steps move the list and clamp at both ends.

use flamewm_render_core::{
    InteractionState, LayoutResult, PaintCommand, Rect as PaintRect, RuntimeDocument, ScrollDelta,
    ScrollState, build_paint_commands_with_scroll,
};
use flamewm_ui_document::{UiDocumentView, decode_document};
use flamewm_ui_x11::WHEEL_SCROLL_STEP;

use super::paint_test::{VIEW, desktop_state, layout_of};
use super::*;

const PANELS: [&str; 3] = ["widget-menu", "widget-gallery", "widget-config"];
const LIST: &str = "widget-gallery-list";

fn compiled_desktop() -> RuntimeDocument {
    decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document")
    .into_parts()
    .0
}

fn node_rect(runtime: &RuntimeDocument, layout: &LayoutResult, id: &str) -> PaintRect {
    let index = runtime
        .node_by_id(id)
        .unwrap_or_else(|| panic!("compiled desktop document has no node {id}"));
    layout.boxes[index as usize].rect
}

fn bottom(rect: PaintRect) -> f32 {
    rect.y + rect.height
}

fn contains(outer: PaintRect, inner: PaintRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && bottom(inner) <= bottom(outer)
}

#[test]
fn widget_panels_stay_hidden_until_the_first_paint_guard_and_their_open_path() {
    let mut runtime = compiled_desktop();
    // The panels are authored without a `hidden` attribute, so they are visible until the guard.
    for id in PANELS {
        let index = runtime.node_by_id(id).expect("authored panel");
        assert!(
            runtime.is_effectively_visible(index),
            "{id} is authored visible; the first-paint guard must hide it"
        );
    }

    {
        let mut view = UiDocumentView::from_runtime(&mut runtime, None);
        projection::initialize_transient_visibility(&mut view).expect("first-paint guard");
    }
    for id in PANELS {
        let index = runtime.node_by_id(id).expect("authored panel");
        assert!(
            !runtime.is_effectively_visible(index),
            "{id} must not show at startup"
        );
    }

    // Nothing paints a hidden panel: the startup paint has no command inside its box.
    let layout = layout_of(&runtime);
    let commands = build_paint_commands_with_scroll(
        &runtime,
        &layout,
        InteractionState::default(),
        &|index| runtime.scroll_offset(index),
    );
    let gallery = node_rect(&runtime, &layout, "widget-gallery");
    assert!(
        !commands.iter().any(|command| match command {
            PaintCommand::FillRect { rect, .. } => *rect == gallery,
            PaintCommand::PushClip { rect } => *rect == gallery,
            _ => false,
        }),
        "startup paint must not draw the gallery box {gallery:?}"
    );
}

#[test]
fn gallery_cards_scroll_inside_a_clipped_list_and_wheel_clamps_at_both_ends() {
    let mut runtime = compiled_desktop();
    let mut state = desktop_state(&[]);
    let work_area = Rect::new(0, 0, VIEW.0 as i32, VIEW.1 as i32);
    {
        let mut view = UiDocumentView::from_runtime(&mut runtime, None);
        projection::initialize_transient_visibility(&mut view).expect("first-paint guard");
        place_gallery(&mut view, &mut state, work_area).expect("open gallery");
    }

    let layout = layout_of(&runtime);
    let gallery = node_rect(&runtime, &layout, "widget-gallery");
    let list = node_rect(&runtime, &layout, LIST);
    let list_index = runtime.node_by_id(LIST).expect("gallery list");
    assert_eq!(
        (gallery.width as i32, gallery.height as i32),
        GALLERY_SIZE,
        "the panel keeps its size"
    );
    assert!(
        contains(gallery, list),
        "list {list:?} must sit inside the panel {gallery:?}"
    );

    // More cards than fit: the last card runs below the list viewport, so it must be clipped.
    let last = WidgetKind::ALL.last().expect("widget kinds");
    let last_card = node_rect(&runtime, &layout, &format!("widget-card-{}", last.id()));
    assert!(
        bottom(last_card) > bottom(list),
        "last card {last_card:?} must overflow the list {list:?}"
    );

    // Clip: the list viewport is pushed as a clip inside the panel, with a vertical scrollbar.
    let commands = build_paint_commands_with_scroll(
        &runtime,
        &layout,
        InteractionState::default(),
        &|index| runtime.scroll_offset(index),
    );
    let clip = commands
        .iter()
        .position(|command| matches!(command, PaintCommand::PushClip { rect } if *rect == list))
        .expect("list viewport is a clip");
    assert!(
        commands[clip..].iter().any(|command| matches!(
            command,
            PaintCommand::ScrollbarTrack { horizontal: false, rect } if contains(gallery, *rect)
        )),
        "the list shows a vertical track inside the panel"
    );

    // Wheel: a step moves the offset and the thumb; overshooting either end clamps.
    let metrics = |offset: ScrollState| layout.metrics_for(list_index, offset);
    let top = metrics(ScrollState::default());
    assert!(
        top.max_y > 0.0,
        "overflowing cards give a positive scroll range"
    );
    let (max_x, max_y) = (top.max_x, top.max_y);
    let step = WHEEL_SCROLL_STEP;

    runtime.apply_scroll_delta(
        list_index,
        ScrollDelta { dx: 0.0, dy: step },
        (max_x, max_y),
    );
    let stepped = runtime.scroll_offset(list_index);
    assert_eq!(
        stepped.offset_y,
        step.min(max_y),
        "one wheel step scrolls down"
    );
    assert!(
        metrics(stepped).thumb_y.y > top.thumb_y.y,
        "the thumb moves down with the content"
    );

    runtime.apply_scroll_delta(
        list_index,
        ScrollDelta { dx: 0.0, dy: 1.0e6 },
        (max_x, max_y),
    );
    assert_eq!(
        runtime.scroll_offset(list_index).offset_y,
        max_y,
        "wheel past the end clamps at the last card"
    );

    runtime.apply_scroll_delta(
        list_index,
        ScrollDelta {
            dx: 0.0,
            dy: -1.0e6,
        },
        (max_x, max_y),
    );
    assert_eq!(
        runtime.scroll_offset(list_index).offset_y,
        0.0,
        "wheel past the top clamps at the first card"
    );
}
