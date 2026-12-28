//! Edge-drag workspace switching for the X11 WM: dwell, cooldown, and the arrival geometry. The
//! policy is shared with Wayland in `flamewm_window_core::desktop_edge` (`KWin`'s default timings);
//! this module adapts the X11 geometry types and owns the reactor deadline and the arrival effects.
use super::*;
use flamewm_window_core::desktop_edge::{self as edge, Area};

pub(super) use flamewm_window_core::desktop_edge::{
    DRAG_EDGE_DWELL_MS, DragEdge, MouseWorkspaceCooldowns,
};

pub(super) type EdgeDragPending = edge::EdgeDragPending<Window>;

pub(super) fn root_area(root: Rect) -> Area {
    Area::new(root.x, root.y, root.width as i32, root.height as i32)
}

/// The outer root edge under a moving pointer; see [`edge::edge_at`].
#[cfg(test)]
pub(super) fn drag_edge_at(pointer: RootPoint, root: Rect) -> Option<DragEdge> {
    edge::edge_at(pointer.x, pointer.y, root_area(root))
}

/// Resolve eligible edges before choosing between the two sides of a corner. `outputs` are the
/// monitor areas: a side of the output under the pointer is an edge only where no other output
/// continues past it.
pub(super) fn drag_edge_neighbour<I>(
    pointer: RootPoint,
    outputs: I,
    current: usize,
    count: usize,
) -> Option<DragEdge>
where
    I: IntoIterator<Item = Area>,
    I::IntoIter: Clone,
{
    edge::neighbour_edge_in_layout(pointer.x, pointer.y, outputs, current, count)
}

pub(super) fn drag_edge_target(current: usize, count: usize, side: DragEdge) -> Option<usize> {
    edge::grid_target(current, count, side)
}

pub(super) fn drag_edge_destination(
    pointer: RootPoint,
    root: Rect,
    side: DragEdge,
    frame_height: i32,
) -> RootPoint {
    let (x, y) = edge::arrival_point(pointer.x, pointer.y, root_area(root), side, frame_height);
    RootPoint::new(x, y)
}

/// Position-less dwell step. It never applies the [`edge::DRAG_EDGE_RESET_PX`] rule, so a moving
/// pointer must use [`drag_edge_ready_at`] instead.
pub(super) fn drag_edge_ready(
    previous: Option<EdgeDragPending>,
    client: Window,
    side: DragEdge,
    now: std::time::Instant,
) -> (Option<EdgeDragPending>, bool) {
    edge::drag_edge_ready(previous, client, side, now)
}

/// Dwell step at the pointer: a pointer that drifts beyond the reset distance from where the dwell
/// began restarts it, as KWin does.
pub(super) fn drag_edge_ready_at(
    previous: Option<EdgeDragPending>,
    client: Window,
    side: DragEdge,
    pointer: RootPoint,
    now: std::time::Instant,
) -> (Option<EdgeDragPending>, bool) {
    edge::drag_edge_ready_at(previous, client, side, (pointer.x, pointer.y), now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const CLIENT: Window = 42;

    fn dwell() -> Duration {
        Duration::from_millis(u64::from(DRAG_EDGE_DWELL_MS))
    }

    #[test]
    fn pointer_within_reset_distance_completes_the_dwell() {
        let t0 = Instant::now();
        let (pending, ready) =
            drag_edge_ready_at(None, CLIENT, DragEdge::Right, RootPoint::new(1919, 500), t0);
        assert!(!ready);
        // Exactly the reset distance (30 px) away still counts as the same dwell.
        let (_, ready) = drag_edge_ready_at(
            pending,
            CLIENT,
            DragEdge::Right,
            RootPoint::new(1919, 530),
            t0 + dwell(),
        );
        assert!(ready);
    }

    #[test]
    fn pointer_beyond_reset_distance_restarts_the_dwell() {
        let t0 = Instant::now();
        let (pending, _) =
            drag_edge_ready_at(None, CLIENT, DragEdge::Right, RootPoint::new(1919, 500), t0);
        // 31 px away at the moment the dwell would have completed: restarts from here.
        let drift_at = t0 + dwell();
        let (pending, ready) = drag_edge_ready_at(
            pending,
            CLIENT,
            DragEdge::Right,
            RootPoint::new(1919, 531),
            drift_at,
        );
        assert!(!ready);
        let (pending, ready) = drag_edge_ready_at(
            pending,
            CLIENT,
            DragEdge::Right,
            RootPoint::new(1919, 531),
            drift_at + dwell() - Duration::from_millis(1),
        );
        assert!(!ready);
        let (_, ready) = drag_edge_ready_at(
            pending,
            CLIENT,
            DragEdge::Right,
            RootPoint::new(1919, 531),
            drift_at + dwell(),
        );
        assert!(ready);
    }

    #[test]
    fn position_less_step_completes_the_dwell_without_a_pointer() {
        let t0 = Instant::now();
        let (pending, _) = drag_edge_ready(None, CLIENT, DragEdge::Right, t0);
        let (_, ready) = drag_edge_ready(pending, CLIENT, DragEdge::Right, t0 + dwell());
        assert!(ready);
    }
}

/// Arms exactly one reactor deadline while a titlebar move is held at an edge.
/// No busy polling: the ordinary X11 reactor blocks until this deadline or an
/// input event. A still pointer can therefore complete the dwell without a
/// second `MotionNotify`.
pub(super) fn drag_edge_wait(
    pending: Option<EdgeDragPending>,
    cooldowns: MouseWorkspaceCooldowns,
    now: std::time::Instant,
    wait: Option<std::time::Duration>,
) -> Option<std::time::Duration> {
    let Some(pending) = pending else {
        return wait;
    };
    let dwell_remaining = std::time::Duration::from_millis(u64::from(DRAG_EDGE_DWELL_MS))
        .saturating_sub(now.saturating_duration_since(pending.since));
    // Wake once BOTH dwell and cooldown have expired (no zero-timeout loop).
    let remaining = dwell_remaining.max(cooldowns.remaining(pending.side.axis(), now));
    Some(wait.map_or(remaining, |other| other.min(remaining)))
}

/// Keep the grabbed titlebar and most of the frame visible on the arrival
/// side; see [`edge::arrival_frame_x`].
pub(super) fn drag_entry_frame_x(pointer: RootPoint, width: i32, side: DragEdge) -> i32 {
    edge::arrival_frame_x(pointer.x, width, side)
}

/// Vertical crossings keep the cursor in the titlebar after the warp; see
/// [`edge::arrival_frame_y`].
pub(super) fn drag_entry_frame_y(pointer: RootPoint, side: DragEdge) -> i32 {
    edge::arrival_frame_y(pointer.y, side)
}

/// Separate renderer work from the atomic X11 server-grab phase. The move
/// reducer owns geometry; only its X11-native position/notify effects may run
/// while other X clients are paused. In particular, `PaintChrome` uses another
/// connection and must run after `UngrabServer` has been flushed.
pub(super) fn defer_drag_arrival_paint(
    mut commit: interaction::PointerCommit,
) -> Option<(interaction::PointerCommit, bool)> {
    if commit.grab.is_some()
        || commit.ungrab
        || !commit.effects.iter().all(|effect| {
            matches!(
                effect,
                FrameEffect::MoveFrameRoot { .. }
                    | FrameEffect::NotifyClientRoot { .. }
                    | FrameEffect::PaintChrome
                    | FrameEffect::Noop
            )
        })
    {
        return None;
    }
    let paint = commit
        .effects
        .iter()
        .any(|effect| matches!(effect, FrameEffect::PaintChrome));
    commit
        .effects
        .retain(|effect| !matches!(effect, FrameEffect::PaintChrome));
    Some((commit, paint))
}
