//! Native input helpers: PointerButton mapping (local duplicate, no
//! feature logic), wheel Button4/5 -> scroll delta, slider thumb/track
//! geometry for range drag.

use super::scroll::is_scroll_container;
use super::*;
use flamewm_render_core::{
    CompiledNode, Overflow, PointerEvents, ScrollDelta, ScrollMetrics, ScrollState, Style,
};

/// Local raw-X-button mapping. Mirrors `PointerButton::from_raw_x` without
/// importing feature logic; wheel buttons never act as press/release.
pub(crate) fn pointer_button_from_raw(button: u32) -> PointerButton {
    PointerButton::from_raw_x(button)
}

/// Pixels in one scroll line. A wheel notch scrolls `WHEEL_LINES_PER_NOTCH` lines.
const LINE: f32 = 24.0;
/// Lines per wheel notch: Qt's default `QStyleHints::wheelScrollLines` (3), the KDE toolkit baseline.
const WHEEL_LINES_PER_NOTCH: f32 = 3.0;

/// Wheel Button4/5 -> vertical scroll delta, one notch = `WHEEL_LINES_PER_NOTCH` lines (Up = negative).
/// Buttons 6/7 are the horizontal tilt wheel (left/right, X11 core mapping) and scroll on x.
/// Returns None for non-wheel buttons.
pub(crate) fn wheel_scroll_delta(button: PointerButton) -> Option<(f32, f32)> {
    let step = LINE * WHEEL_LINES_PER_NOTCH;
    match button {
        PointerButton::WheelUp => Some((0.0, -step)),
        PointerButton::WheelDown => Some((0.0, step)),
        PointerButton::Other(6) => Some((-step, 0.0)),
        PointerButton::Other(7) => Some((step, 0.0)),
        _ => None,
    }
}

/// Node that also receives a wheel tick: only for opted-in surfaces, and only when a node with
/// an action sits under the pointer.
pub(crate) fn wheel_node_target(enabled: bool, hit: Option<u32>) -> Option<u32> {
    if enabled {
        hit
    } else {
        None
    }
}

/// Whether one wheel step changes the clamped offset of `index` on an axis the
/// step uses. A container already at that end of its range, or whose content
/// fits its box, cannot take the step.
fn wheel_can_move(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    index: u32,
    delta: (f32, f32),
) -> bool {
    let current = document.scroll_offset(index);
    let metrics = layout.metrics_for(index, current);
    let next = ScrollState {
        offset_x: current.offset_x + delta.0,
        offset_y: current.offset_y + delta.1,
    }
    .clamped(metrics.max_x, metrics.max_y);
    (delta.0 != 0.0 && next.offset_x != current.offset_x)
        || (delta.1 != 0.0 && next.offset_y != current.offset_y)
}

/// The scroll container that takes a wheel tick at (x, y): the topmost node under the pointer
/// that is an action node or a scroll container, then its ancestors, first one that can still
/// move for `delta`. Plain nodes are transparent to the pointer, as in hit testing, so they never
/// block a tick. An action node painted over a scroller (a menu over a page) does block it: the
/// tick must not scroll the container it covers. A container that cannot move is skipped, so the
/// tick chains to the next scroller up (usually the outer one).
fn wheel_scroll_target(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    interaction: InteractionState,
    x: f32,
    y: f32,
    delta: (f32, f32),
) -> Option<u32> {
    let nodes = &document.compiled().nodes;
    let top = layout.z_order.iter().rev().copied().find(|&index| {
        let Some(node) = nodes.get(index as usize) else {
            return false;
        };
        // Cheap tests first: style and visibility lookups only run for nodes under the pointer.
        node.style.pointer_events == PointerEvents::Auto
            && layout
                .boxes
                .get(index as usize)
                .is_some_and(|b| b.rect.contains(x, y))
            && (!node.action.is_empty() || is_scroll_container(document, index, interaction))
            && document.is_effectively_visible(index)
    })?;
    // The node count bounds the walk, so a malformed parent cycle cannot loop forever.
    std::iter::successors(Some(top), |&index| nodes.get(index as usize)?.parent)
        .take(nodes.len())
        .find(|&index| {
            is_scroll_container(document, index, interaction)
                && wheel_can_move(layout, document, index, delta)
        })
}

/// Applies one wheel step to the scroll container chosen by `wheel_scroll_target`,
/// clamped by that node's layout metrics. Returns the scrolled node index, or None
/// when no container reachable from the pointer's topmost target can move.
pub(crate) fn apply_wheel_scroll(
    layout: &LayoutResult,
    document: &mut RuntimeDocument,
    interaction: InteractionState,
    x: f32,
    y: f32,
    delta: (f32, f32),
) -> Option<u32> {
    let index = wheel_scroll_target(layout, document, interaction, x, y, delta)?;
    let metrics = layout.metrics_for(index, document.scroll_offset(index));
    // Clip-bounded damage: a wheel tick repaints the container viewport, not the whole document.
    document.apply_scroll_delta_in_viewport(
        index,
        ScrollDelta {
            dx: delta.0,
            dy: delta.1,
        },
        (metrics.max_x, metrics.max_y),
        metrics.viewport,
    );
    Some(index)
}

/// Overlay scrollbar axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

/// Hit part of an overlay scrollbar under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ScrollbarPart {
    /// Pointer landed on the thumb, `grab` px from its leading edge.
    Thumb { grab: f32 },
    /// Pointer landed on the empty track beside the thumb.
    Track,
}

/// Overlay scrollbar hit and the node whose scroll state it controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollbarHit {
    pub(crate) node: u32,
    pub(crate) axis: ScrollbarAxis,
    pub(crate) part: ScrollbarPart,
}

/// Active thumb drag: node, axis, and pointer distance from the thumb start at press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollbarDrag {
    pub(crate) node: u32,
    pub(crate) axis: ScrollbarAxis,
    pub(crate) grab: f32,
}

/// Result of a primary press on an overlay scrollbar.
pub(crate) enum ScrollbarPress {
    Drag(ScrollbarDrag),
    Paged,
}

fn is_descendant_or_self(nodes: &[CompiledNode], mut node: u32, ancestor: u32) -> bool {
    for _ in 0..nodes.len() {
        if node == ancestor {
            return true;
        }
        let Some(parent) = nodes.get(node as usize).and_then(|entry| entry.parent) else {
            return false;
        };
        node = parent;
    }
    false
}

fn scrollbar_axis_hit(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    index: u32,
    style: &Style,
    axis: ScrollbarAxis,
    x: f32,
    y: f32,
) -> Option<ScrollbarHit> {
    let metrics = layout.metrics_for(index, document.scroll_offset(index));
    let (mode, max, track, thumb, coord, thumb_start) = match axis {
        ScrollbarAxis::Vertical => (
            style.overflow_y,
            metrics.max_y,
            metrics.track_y(),
            metrics.thumb_y,
            y,
            metrics.thumb_y.y,
        ),
        ScrollbarAxis::Horizontal => (
            style.overflow_x,
            metrics.max_x,
            metrics.track_x(),
            metrics.thumb_x,
            x,
            metrics.thumb_x.x,
        ),
    };
    // Only Auto/Scroll paint a scrollbar, and content that fits has no scrollable track.
    if !matches!(mode, Overflow::Auto | Overflow::Scroll)
        || !max.is_finite()
        || max <= 0.0
        || thumb.width <= 0.0
        || thumb.height <= 0.0
        || !track.contains(x, y)
    {
        return None;
    }
    let part = if thumb.contains(x, y) {
        ScrollbarPart::Thumb {
            grab: (coord - thumb_start).max(0.0),
        }
    } else {
        ScrollbarPart::Track
    };
    Some(ScrollbarHit {
        node: index,
        axis,
        part,
    })
}

/// Topmost overlay scrollbar under the logical point `(x, y)`. A scrollbar is overlay chrome, so a
/// container's own descendants do not block it, while an action node painted over the container
/// does (as in wheel scrolling). Nested scrollers resolve topmost first; one whose content fits
/// has no track and falls through to its outer scroller.
pub(crate) fn scrollbar_hit(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    interaction: InteractionState,
    x: f32,
    y: f32,
) -> Option<ScrollbarHit> {
    let nodes = &document.compiled().nodes;
    let blocker = layout.hit_test_action(document, x, y);
    for &index in layout.z_order.iter().rev() {
        let Some(node) = nodes.get(index as usize) else {
            continue;
        };
        if node.style.pointer_events == PointerEvents::None
            || !document.is_effectively_visible(index)
            || !layout.inside_clipping_ancestors(document, index, x, y)
        {
            continue;
        }
        let style = document.runtime_style_cow(index, interaction);
        if style.hide_scrollbars {
            continue;
        }
        for axis in [ScrollbarAxis::Vertical, ScrollbarAxis::Horizontal] {
            if let Some(hit) = scrollbar_axis_hit(layout, document, index, &style, axis, x, y) {
                let blocked_above = blocker.is_some_and(|blocked| {
                    !is_descendant_or_self(nodes, blocked, index)
                        && !is_descendant_or_self(nodes, index, blocked)
                        && layout
                            .z_order
                            .iter()
                            .rev()
                            .take_while(|&&other| other != index)
                            .any(|&other| other == blocked)
                });
                if blocked_above {
                    return None;
                }
                return Some(hit);
            }
        }
    }
    None
}

fn apply_scrollbar_offset(
    document: &mut RuntimeDocument,
    node: u32,
    axis: ScrollbarAxis,
    target: ScrollState,
    metrics: &ScrollMetrics,
) -> bool {
    let current = document.scroll_offset(node);
    let delta = match axis {
        ScrollbarAxis::Vertical => ScrollDelta {
            dx: 0.0,
            dy: target.offset_y - current.offset_y,
        },
        ScrollbarAxis::Horizontal => ScrollDelta {
            dx: target.offset_x - current.offset_x,
            dy: 0.0,
        },
    };
    document.apply_scroll_delta_in_viewport(
        node,
        delta,
        (metrics.max_x, metrics.max_y),
        metrics.viewport,
    ) != current
}

/// Applies a primary press on an overlay scrollbar: a thumb press starts a drag, a track press
/// pages one viewport towards the click. Returns `None` when no scrollbar is under the point.
pub(crate) fn apply_scrollbar_press(
    layout: &LayoutResult,
    document: &mut RuntimeDocument,
    interaction: InteractionState,
    x: f32,
    y: f32,
) -> Option<ScrollbarPress> {
    let hit = scrollbar_hit(layout, document, interaction, x, y)?;
    match hit.part {
        ScrollbarPart::Thumb { grab } => Some(ScrollbarPress::Drag(ScrollbarDrag {
            node: hit.node,
            axis: hit.axis,
            grab,
        })),
        ScrollbarPart::Track => {
            let current = document.scroll_offset(hit.node);
            let metrics = layout.metrics_for(hit.node, current);
            let (thumb_start, coord, page) = match hit.axis {
                ScrollbarAxis::Vertical => (metrics.thumb_y.y, y, metrics.viewport.height),
                ScrollbarAxis::Horizontal => (metrics.thumb_x.x, x, metrics.viewport.width),
            };
            let direction = if coord < thumb_start { -1.0 } else { 1.0 };
            let target = match hit.axis {
                ScrollbarAxis::Vertical => ScrollState {
                    offset_x: current.offset_x,
                    offset_y: current.offset_y + direction * page,
                },
                ScrollbarAxis::Horizontal => ScrollState {
                    offset_x: current.offset_x + direction * page,
                    offset_y: current.offset_y,
                },
            }
            .clamped(metrics.max_x, metrics.max_y);
            apply_scrollbar_offset(document, hit.node, hit.axis, target, &metrics);
            Some(ScrollbarPress::Paged)
        }
    }
}

/// Offset for a thumb drag at the logical point `(x, y)`, derived from the same thumb and track
/// rects paint uses. `None` when the node no longer has a draggable track.
pub(crate) fn scrollbar_drag_offset(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    drag: ScrollbarDrag,
    x: f32,
    y: f32,
) -> Option<ScrollState> {
    let current = document.scroll_offset(drag.node);
    let metrics = layout.metrics_for(drag.node, current);
    let (track, thumb, coord, max) = match drag.axis {
        ScrollbarAxis::Vertical => (metrics.track_y(), metrics.thumb_y, y, metrics.max_y),
        ScrollbarAxis::Horizontal => (metrics.track_x(), metrics.thumb_x, x, metrics.max_x),
    };
    let (track_start, track_len, thumb_len) = match drag.axis {
        ScrollbarAxis::Vertical => (track.y, track.height, thumb.height),
        ScrollbarAxis::Horizontal => (track.x, track.width, thumb.width),
    };
    let travel = track_len - thumb_len;
    if !coord.is_finite()
        || !drag.grab.is_finite()
        || !track_start.is_finite()
        || !travel.is_finite()
        || travel <= 0.0
        || !max.is_finite()
        || max <= 0.0
    {
        return None;
    }
    let thumb_offset = (coord - track_start - drag.grab).clamp(0.0, travel);
    let offset = thumb_offset / travel * max;
    let mut next = current;
    match drag.axis {
        ScrollbarAxis::Vertical => next.offset_y = offset,
        ScrollbarAxis::Horizontal => next.offset_x = offset,
    }
    Some(next.clamped(metrics.max_x, metrics.max_y))
}

/// Applies a thumb drag to the active node; returns whether the offset changed.
pub(crate) fn apply_scrollbar_drag(
    layout: &LayoutResult,
    document: &mut RuntimeDocument,
    drag: ScrollbarDrag,
    x: f32,
    y: f32,
) -> bool {
    let Some(target) = scrollbar_drag_offset(layout, document, drag, x, y) else {
        return false;
    };
    let metrics = layout.metrics_for(drag.node, document.scroll_offset(drag.node));
    apply_scrollbar_offset(document, drag.node, drag.axis, target, &metrics)
}

/// Map a pointer x on the track to a snapped value in [min, max].
/// `step <= 0` means continuous.
pub(crate) fn slider_value_from_pointer(
    track: Rect,
    min: f32,
    max: f32,
    step: f32,
    pointer_x: f32,
) -> f32 {
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    let thumb_w = 12.0f32.min(track.width.max(1.0));
    let travel = (track.width - thumb_w).max(0.0);
    if travel <= 0.0 {
        return lo;
    }
    let ratio = ((pointer_x - track.x - thumb_w / 2.0) / travel).clamp(0.0, 1.0);
    let raw = lo + ratio * (hi - lo);
    if step <= 0.0 {
        raw
    } else {
        let steps = ((raw - lo) / step).round();
        (lo + steps * step).clamp(lo, hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_render_core::{
        CompiledDocument, CompiledNode, FlexDirection, Length, NodeKind, Overflow, Position,
        ScrollState, Style,
    };

    #[test]
    fn wheel_maps_to_scroll_delta_only() {
        // One notch is three lines (Qt's default wheelScrollLines), 72 px at 24 px per line.
        assert_eq!(
            wheel_scroll_delta(pointer_button_from_raw(4)),
            Some((0.0, -72.0))
        );
        assert_eq!(
            wheel_scroll_delta(pointer_button_from_raw(5)),
            Some((0.0, 72.0))
        );
        assert_eq!(wheel_scroll_delta(pointer_button_from_raw(1)), None);
    }

    #[test]
    fn tilt_wheel_maps_to_horizontal_scroll_delta() {
        // Buttons 6/7 are the horizontal tilt wheel: 6 = left (negative x), 7 = right.
        assert_eq!(
            wheel_scroll_delta(pointer_button_from_raw(6)),
            Some((-72.0, 0.0))
        );
        assert_eq!(
            wheel_scroll_delta(pointer_button_from_raw(7)),
            Some((72.0, 0.0))
        );
        assert_eq!(wheel_scroll_delta(pointer_button_from_raw(8)), None);
    }

    fn wheel_node(
        parent: Option<u32>,
        first_child: Option<u32>,
        next_sibling: Option<u32>,
        style: Style,
    ) -> CompiledNode {
        CompiledNode {
            kind: NodeKind::Element,
            parent,
            first_child,
            next_sibling,
            id: std::borrow::Cow::Borrowed(""),
            action: std::borrow::Cow::Borrowed(""),
            text: std::borrow::Cow::Borrowed(""),
            image: None,
            style: style.into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }
    }

    fn wheel_document(nodes: Vec<CompiledNode>) -> RuntimeDocument {
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes,
        })
        .expect("wheel fixture is a valid document")
    }

    /// Root is the only node whose layout viewport is forced to the surface
    /// size, so it is the overflow case the layout engine can express.
    fn wheel_fixture() -> RuntimeDocument {
        let root = Style {
            width: Length::Px(300.0),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        let content = Style {
            width: Length::Px(180.0),
            height: Length::Px(500.0),
            ..Style::default()
        };
        wheel_document(vec![
            wheel_node(None, Some(1), None, root),
            wheel_node(Some(0), None, None, content),
        ])
    }

    /// Column root scroller (300x100 window) with an 80 px inner scroller above a
    /// 400 px spacer, so the outer content is 480 px and the outer scroller always
    /// has room. The inner scroller's own content is `inner_content` px tall.
    fn nested_wheel_fixture(inner_content: f32) -> RuntimeDocument {
        let root = Style {
            width: Length::Px(300.0),
            overflow_y: Overflow::Auto,
            flex_direction: FlexDirection::Column,
            ..Style::default()
        };
        let inner = Style {
            width: Length::Px(180.0),
            height: Length::Px(80.0),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        let inner_content_style = Style {
            width: Length::Px(180.0),
            height: Length::Px(inner_content),
            ..Style::default()
        };
        let spacer = Style {
            width: Length::Px(180.0),
            height: Length::Px(400.0),
            ..Style::default()
        };
        wheel_document(vec![
            wheel_node(None, Some(1), None, root),
            wheel_node(Some(0), Some(2), Some(3), inner),
            wheel_node(Some(1), None, None, inner_content_style),
            wheel_node(Some(0), None, None, spacer),
        ])
    }

    /// One wheel tick at (10, 10), which is over the inner scroller and its outer one.
    fn wheel_over_inner(layout: &LayoutResult, doc: &mut RuntimeDocument, dy: f32) -> Option<u32> {
        apply_wheel_scroll(
            layout,
            doc,
            InteractionState::default(),
            10.0,
            10.0,
            (0.0, dy),
        )
    }

    #[test]
    fn wheel_chains_to_outer_scroller_once_inner_is_at_its_end() {
        let mut doc = nested_wheel_fixture(200.0);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let inner_max = layout.metrics_for(1, ScrollState::default()).max_y;
        assert_eq!(inner_max, 120.0);
        doc.set_scroll_offset(
            1,
            ScrollState {
                offset_x: 0.0,
                offset_y: inner_max,
            },
            (0.0, inner_max),
        );

        assert_eq!(wheel_over_inner(&layout, &mut doc, 24.0), Some(0));
        assert_eq!(doc.scroll_offset(0).offset_y, 24.0);
        assert_eq!(doc.scroll_offset(1).offset_y, inner_max);
    }

    #[test]
    fn wheel_skips_inner_scroller_whose_content_fits_its_box() {
        let mut doc = nested_wheel_fixture(60.0);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        assert_eq!(layout.metrics_for(1, ScrollState::default()).max_y, 0.0);

        assert_eq!(wheel_over_inner(&layout, &mut doc, 24.0), Some(0));
        assert_eq!(doc.scroll_offset(0).offset_y, 24.0);
        assert_eq!(doc.scroll_offset(1), ScrollState::default());
    }

    #[test]
    fn wheel_still_scrolls_inner_scroller_that_has_room() {
        let mut doc = nested_wheel_fixture(200.0);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());

        assert_eq!(wheel_over_inner(&layout, &mut doc, 24.0), Some(1));
        assert_eq!(doc.scroll_offset(1).offset_y, 24.0);
        assert_eq!(doc.scroll_offset(0), ScrollState::default());

        // At the top of both scrollers an upward tick has nowhere to go.
        let mut top = nested_wheel_fixture(200.0);
        assert_eq!(wheel_over_inner(&layout, &mut top, -24.0), None);
    }

    #[test]
    fn wheel_reaches_hit_node_only_on_opted_in_surfaces() {
        // Shell (opted in): the tray/Start node under the pointer gets the tick.
        assert_eq!(wheel_node_target(true, Some(7)), Some(7));
        // Other apps (default off): only the existing "scroll" action; no node event.
        assert_eq!(wheel_node_target(false, Some(7)), None);
        // Opted in over empty space: nothing to target.
        assert_eq!(wheel_node_target(true, None), None);
    }

    #[test]
    fn wheel_down_scrolls_overflow_auto_node_under_pointer_and_clamps_at_max() {
        let mut doc = wheel_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let max_y = layout.metrics_for(0, ScrollState::default()).max_y;
        assert_eq!(max_y, 400.0);
        let (_, down) = wheel_scroll_delta(pointer_button_from_raw(5)).expect("Button5 wheel");
        let (_, up) = wheel_scroll_delta(pointer_button_from_raw(4)).expect("Button4 wheel");

        // Pointer over the non-scrollable 180x500 child: target is the scrollable root.
        let wheel = |doc: &mut RuntimeDocument, dy: f32| {
            apply_wheel_scroll(
                &layout,
                doc,
                InteractionState::default(),
                10.0,
                10.0,
                (0.0, dy),
            )
        };
        // Fresh documents start with a Full latch; clear it so only the wheel tick's damage is seen.
        doc.take_damage();
        assert_eq!(wheel(&mut doc, down), Some(0));
        assert_eq!(doc.scroll_offset(0).offset_y, 72.0);
        // A wheel tick damages the scroll viewport only, never the whole document.
        assert_eq!(
            doc.peek_damage(),
            flamewm_render_core::SurfaceDamage::Region(
                layout.metrics_for(0, ScrollState::default()).viewport
            )
        );

        for _ in 0..40 {
            wheel(&mut doc, down);
        }
        assert_eq!(doc.scroll_offset(0).offset_y, max_y);

        for _ in 0..40 {
            wheel(&mut doc, up);
        }
        assert_eq!(doc.scroll_offset(0).offset_y, 0.0);
    }

    #[test]
    fn wheel_outside_scrollable_node_leaves_offsets_untouched() {
        let mut doc = wheel_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let (_, down) = wheel_scroll_delta(pointer_button_from_raw(5)).expect("Button5 wheel");

        let target = apply_wheel_scroll(
            &layout,
            &mut doc,
            InteractionState::default(),
            350.0,
            50.0,
            (0.0, down),
        );
        assert_eq!(target, None);
        assert_eq!(doc.scroll_offset(0), ScrollState::default());
        assert_eq!(doc.scroll_offset(1), ScrollState::default());
    }

    /// Column root (300x100, not scrolling) holds a 300x100 scroller with a 400 px spacer, then an
    /// absolute 300x100 action node at the origin: a menu painted over the scroller.
    fn menu_over_scroller_fixture() -> RuntimeDocument {
        let root = Style {
            width: Length::Px(300.0),
            height: Length::Px(100.0),
            flex_direction: FlexDirection::Column,
            ..Style::default()
        };
        let scroller = Style {
            width: Length::Px(300.0),
            height: Length::Px(100.0),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        let spacer = Style {
            width: Length::Px(300.0),
            height: Length::Px(400.0),
            ..Style::default()
        };
        let menu = Style {
            position: Position::Absolute,
            width: Length::Px(300.0),
            height: Length::Px(100.0),
            ..Style::default()
        };
        let mut menu_node = wheel_node(Some(0), None, None, menu);
        menu_node.action = std::borrow::Cow::Borrowed("menu.item");
        wheel_document(vec![
            wheel_node(None, Some(1), None, root),
            wheel_node(Some(0), Some(2), Some(3), scroller),
            wheel_node(Some(1), None, None, spacer),
            menu_node,
        ])
    }

    #[test]
    fn wheel_over_action_node_above_a_scroller_does_not_scroll_the_covered_one() {
        let mut doc = menu_over_scroller_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        assert!(layout.metrics_for(1, ScrollState::default()).max_y > 0.0);

        let target = apply_wheel_scroll(
            &layout,
            &mut doc,
            InteractionState::default(),
            10.0,
            10.0,
            (0.0, 24.0),
        );
        assert_eq!(target, None);
        assert_eq!(doc.scroll_offset(1), ScrollState::default());
    }

    #[test]
    fn scrollbar_thumb_and_track_hit_use_painted_geometry() {
        let doc = wheel_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();

        let thumb = scrollbar_hit(&layout, &doc, interaction, 296.0, 10.0).expect("thumb hit");
        assert_eq!(thumb.node, 0);
        assert_eq!(thumb.axis, ScrollbarAxis::Vertical);
        assert_eq!(thumb.part, ScrollbarPart::Thumb { grab: 10.0 });

        let track = scrollbar_hit(&layout, &doc, interaction, 296.0, 50.0).expect("track hit");
        assert_eq!(track.part, ScrollbarPart::Track);

        assert!(scrollbar_hit(&layout, &doc, interaction, 100.0, 50.0).is_none());
    }

    #[test]
    fn scrollbar_track_click_pages_towards_the_click() {
        let mut doc = wheel_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();
        doc.take_damage();

        assert!(matches!(
            apply_scrollbar_press(&layout, &mut doc, interaction, 296.0, 50.0),
            Some(ScrollbarPress::Paged)
        ));
        assert_eq!(doc.scroll_offset(0).offset_y, 100.0);
        assert_eq!(
            doc.peek_damage(),
            flamewm_render_core::SurfaceDamage::Region(
                layout.metrics_for(0, ScrollState::default()).viewport
            )
        );

        // The thumb moved to 20..40; clicking above it pages back up.
        assert!(matches!(
            apply_scrollbar_press(&layout, &mut doc, interaction, 296.0, 10.0),
            Some(ScrollbarPress::Paged)
        ));
        assert_eq!(doc.scroll_offset(0).offset_y, 0.0);
    }

    #[test]
    fn scrollbar_drag_maps_thumb_travel_and_clamps() {
        let mut doc = wheel_fixture();
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();
        let Some(ScrollbarPress::Drag(drag)) =
            apply_scrollbar_press(&layout, &mut doc, interaction, 296.0, 10.0)
        else {
            panic!("thumb press must start a drag");
        };
        assert_eq!(drag.grab, 10.0);

        // Track is 100 tall, thumb 20 => travel 80 over max offset 400.
        assert!(apply_scrollbar_drag(&layout, &mut doc, drag, 296.0, 80.0));
        assert!((doc.scroll_offset(0).offset_y - 350.0).abs() < 0.01);

        assert!(apply_scrollbar_drag(&layout, &mut doc, drag, 296.0, 500.0));
        assert_eq!(doc.scroll_offset(0).offset_y, 400.0);
        assert!(apply_scrollbar_drag(&layout, &mut doc, drag, 296.0, -100.0));
        assert_eq!(doc.scroll_offset(0).offset_y, 0.0);
    }

    #[test]
    fn scrollbar_nested_scrollers_pick_the_inner_one_and_skip_fitting_content() {
        let doc = nested_wheel_fixture(200.0);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();
        let inner = scrollbar_hit(&layout, &doc, interaction, 176.0, 10.0).expect("inner hit");
        assert_eq!(inner.node, 1);
        let outer = scrollbar_hit(&layout, &doc, interaction, 296.0, 10.0).expect("outer hit");
        assert_eq!(outer.node, 0);

        let mut fitting = nested_wheel_fixture(60.0);
        let layout = LayoutEngine::compute(&fitting, 300.0, 100.0, InteractionState::default());
        assert!(
            scrollbar_hit(&layout, &fitting, interaction, 176.0, 10.0).is_none(),
            "a scroller whose content fits has no thumb or track to hit"
        );
        assert!(apply_scrollbar_press(&layout, &mut fitting, interaction, 176.0, 10.0).is_none());
    }

    #[test]
    fn scrollbar_horizontal_hit_page_and_drag() {
        let root = Style {
            width: Length::Px(300.0),
            height: Length::Px(100.0),
            overflow_x: Overflow::Auto,
            ..Style::default()
        };
        let content = Style {
            width: Length::Px(500.0),
            height: Length::Px(100.0),
            ..Style::default()
        };
        let mut doc = wheel_document(vec![
            wheel_node(None, Some(1), None, root),
            wheel_node(Some(0), None, None, content),
        ]);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();
        assert_eq!(layout.metrics_for(0, ScrollState::default()).max_x, 200.0);

        let Some(ScrollbarPress::Drag(drag)) =
            apply_scrollbar_press(&layout, &mut doc, interaction, 10.0, 96.0)
        else {
            panic!("horizontal thumb press must start a drag");
        };
        assert_eq!(drag.axis, ScrollbarAxis::Horizontal);
        assert_eq!(drag.grab, 10.0);
        assert!(apply_scrollbar_drag(&layout, &mut doc, drag, 100.0, 96.0));
        assert!((doc.scroll_offset(0).offset_x - 150.0).abs() < 0.01);

        let mut paged = wheel_document(vec![
            wheel_node(
                None,
                Some(1),
                None,
                Style {
                    width: Length::Px(300.0),
                    height: Length::Px(100.0),
                    overflow_x: Overflow::Auto,
                    ..Style::default()
                },
            ),
            wheel_node(
                Some(0),
                None,
                None,
                Style {
                    width: Length::Px(500.0),
                    height: Length::Px(100.0),
                    ..Style::default()
                },
            ),
        ]);
        let layout = LayoutEngine::compute(&paged, 300.0, 100.0, InteractionState::default());
        assert!(matches!(
            apply_scrollbar_press(&layout, &mut paged, interaction, 250.0, 96.0),
            Some(ScrollbarPress::Paged)
        ));
        assert_eq!(paged.scroll_offset(0).offset_x, 200.0);
    }

    #[test]
    fn scrollbar_fitting_content_has_no_hit() {
        let root = Style {
            width: Length::Px(300.0),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        let content = Style {
            width: Length::Px(180.0),
            height: Length::Px(50.0),
            ..Style::default()
        };
        let mut doc = wheel_document(vec![
            wheel_node(None, Some(1), None, root),
            wheel_node(Some(0), None, None, content),
        ]);
        let layout = LayoutEngine::compute(&doc, 300.0, 100.0, InteractionState::default());
        let interaction = InteractionState::default();
        assert!(scrollbar_hit(&layout, &doc, interaction, 296.0, 50.0).is_none());
        assert!(apply_scrollbar_press(&layout, &mut doc, interaction, 296.0, 50.0).is_none());
    }

    #[test]
    fn slider_pointer_round_trips() {
        let track = Rect {
            x: 10.0,
            y: 0.0,
            width: 100.0,
            height: 8.0,
        };
        let v = slider_value_from_pointer(track, 0.0, 100.0, 0.0, 60.0);
        assert!((v - 50.0).abs() < 1.0);
    }
}
