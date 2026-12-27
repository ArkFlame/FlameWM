//! Move-grab edge and window snapping decisions.

use super::*;

pub(super) const MOVE_ACTIVATION_THRESHOLD_PX: u32 = 4;

pub(super) fn move_activated(dx: i32, dy: i32) -> bool {
    dx.unsigned_abs() >= MOVE_ACTIVATION_THRESHOLD_PX
        || dy.unsigned_abs() >= MOVE_ACTIVATION_THRESHOLD_PX
}

/// [`move_candidate_framed`] for a window whose titlebar band is drawn. Test-only: live callers pass
/// their band state to the framed variant.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn move_candidate(
    start: Rect,
    start_mode: Mode,
    restore: Rect,
    start_pointer: (f64, f64),
    pointer: Point<f64, Logical>,
    anchor_num: i32,
    anchor_den: i32,
    anchor_y: i32,
    activated: bool,
) -> Rect {
    move_candidate_framed(
        start,
        start_mode,
        restore,
        start_pointer,
        pointer,
        anchor_num,
        anchor_den,
        anchor_y,
        activated,
        true,
    )
}

/// Client-geometry candidate for a move. `anchor_y` is the pointer's offset inside the frame; the
/// client rect sits one titlebar band below the frame top only when `titlebars` (the band is drawn).
#[allow(clippy::too_many_arguments)]
pub(super) fn move_candidate_framed(
    start: Rect,
    start_mode: Mode,
    restore: Rect,
    start_pointer: (f64, f64),
    pointer: Point<f64, Logical>,
    anchor_num: i32,
    anchor_den: i32,
    anchor_y: i32,
    activated: bool,
    titlebars: bool,
) -> Rect {
    if start_mode == Mode::Normal {
        return Rect::new(
            start.x + (pointer.x - start_pointer.0).round() as i32,
            start.y + (pointer.y - start_pointer.1).round() as i32,
            start.w,
            start.h,
        );
    }
    if !activated {
        return start;
    }
    let anchor_x = (f64::from(restore.w) * f64::from(anchor_num) / f64::from(anchor_den.max(1)))
        .round() as i32;
    let band = if titlebars { TITLEBAR_HEIGHT } else { 0 };
    Rect::new(
        pointer.x.round() as i32 - anchor_x,
        pointer.y.round() as i32 - anchor_y + band,
        restore.w,
        restore.h,
    )
}

/// Clamp a free move/restore candidate on the physical output, accounting for the decorated frame.
/// Candidates and the window model use client geometry; only this boundary converts to/from frame
/// geometry, so titlebar height is included exactly once in the visibility calculation.
pub(super) fn clamp_move_candidate(candidate: Rect, output: Rect, titlebars: bool) -> Rect {
    let frame = if titlebars {
        Rect::new(
            candidate.x,
            candidate.y.saturating_sub(TITLEBAR_HEIGHT),
            candidate.w,
            candidate.h.saturating_add(TITLEBAR_HEIGHT),
        )
    } else {
        candidate
    };
    let visible = keep_visible(
        flamewm_api::Rect::new(frame.x, frame.y, frame.w, frame.h),
        flamewm_api::Rect::new(output.x, output.y, output.w, output.h),
    );
    let frame = Rect::new(visible.x, visible.y, visible.width, visible.height);
    if titlebars {
        Rect::new(
            frame.x,
            frame.y.saturating_add(TITLEBAR_HEIGHT),
            frame.w,
            frame.h.saturating_sub(TITLEBAR_HEIGHT),
        )
    } else {
        frame
    }
}

pub(super) fn commit_move_snap(
    model: &mut crate::model::WindowModel,
    id: WindowId,
    target: SnapTarget,
    work: Rect,
    candidate: Rect,
    client_min: (i32, i32),
) {
    if target == SnapTarget::Maximize {
        model.maximize_to(id, work, candidate);
    } else {
        model.snap_to(id, target, work, candidate, client_min);
    }
}

pub(super) fn frame_for_client(client: Rect, titlebar: bool) -> Rect {
    if titlebar { client.frame() } else { client }
}

/// Snap target and the work area it was decided against.
///
/// The caller needs that same work area to place the snapped client, so returning it avoids a
/// second layer-map/strut walk per motion. The output name is borrowed from the layout instead of
/// cloned into a `String`, and both rects come from one pointer-layout lookup.
pub(super) fn snap_target_and_work(
    state: &State,
    pointer: Point<f64, Logical>,
    activated: bool,
) -> (SnapTarget, Rect) {
    let (edge_snap, edge_px) = state.model.edge_snap();
    // Output and work-area lookups only matter when a snap can fire: skipped for a disabled edge
    // snap or an unactivated drag, which is every motion of an ordinary move. Both callers read
    // the work area only for a real target, so the no-target rect is a placeholder.
    if !edge_snap || !activated {
        return (SnapTarget::None, Rect::default());
    }
    // Desktop switching owns an outer edge that has a neighbouring desktop: no zone preview there
    // and no snap on release, as on X11.
    if state.desktop_edge_holds(pointer) {
        return (SnapTarget::None, Rect::default());
    }
    // Same work area the caller would ask for separately to place the snapped client.
    let work = state.pointer_work_area();
    let name = crate::output_layout::output_at(&state.pointer_layout, pointer.x, pointer.y)
        .and_then(|index| state.layout_outputs.get(index));
    let output = name.map_or_else(|| state.output_rect(), |name| state.output_rect_on(name));
    let target = snap_target_for_move_with(
        activated,
        flamewm_api::Point::new(pointer.x.round() as i32, pointer.y.round() as i32),
        flamewm_api::Rect::new(output.x, output.y, output.w, output.h),
        flamewm_api::Rect::new(work.x, work.y, work.w, work.h),
        edge_px,
    );
    (target, work)
}

/// Default-threshold fixture used by the snap tests; the live path passes `edgeSnap.thresholdPx`.
#[cfg(test)]
pub(super) fn snap_target_for_move(
    activated: bool,
    pointer: flamewm_api::Point,
    output: flamewm_api::Rect,
    work: flamewm_api::Rect,
) -> SnapTarget {
    snap_target_for_move_with(
        activated,
        pointer,
        output,
        work,
        flamewm_window_core::EDGE_THRESHOLD,
    )
}

/// Snap target for a move with an explicit `edgeSnap.thresholdPx`.
pub(super) fn snap_target_for_move_with(
    activated: bool,
    pointer: flamewm_api::Point,
    output: flamewm_api::Rect,
    work: flamewm_api::Rect,
    edge_px: i32,
) -> SnapTarget {
    if !activated {
        return SnapTarget::None;
    }
    flamewm_window_core::snap_target_in_output_with(pointer, output, work, edge_px)
}
