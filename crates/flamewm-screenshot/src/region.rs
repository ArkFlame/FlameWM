//! Pure region-selection rules for the X11 overlay: clamp to the captured output,
//! confirm a normalised drag above the minimum size, and keyboard nudging. No X11
//! state lives here, so the rules are unit-tested without a display.
//! Cancel is not a rule: the caller simply never calls `confirm`.
//! Crop of the RGBA frame is `Image::crop` in `capture.rs`.

use crate::capture::Rect;

/// Smallest accepted side in pixels; a narrower drag is treated as cancellation.
pub const MIN_SIDE: u32 = 3;

/// Pixels moved per arrow-key press, and per press with Shift held.
pub const NUDGE_STEP: i32 = 1;
pub const NUDGE_STEP_SHIFT: i32 = 10;

/// Clamps `point` inside `bounds`; empty bounds collapse to their origin.
pub fn clamp_point(point: (i32, i32), bounds: Rect) -> (i32, i32) {
    (
        clamp_axis(point.0, bounds.x, bounds.w),
        clamp_axis(point.1, bounds.y, bounds.h),
    )
}

fn clamp_axis(value: i32, start: i32, len: u32) -> i32 {
    let first = i64::from(start);
    let last = (first + i64::from(len)).max(first + 1) - 1;
    i64::from(value).clamp(first, last.min(i64::from(i32::MAX))) as i32
}

/// Moves `point` by `(dx, dy)` pixels, staying inside `bounds`.
pub fn nudge(point: (i32, i32), dx: i32, dy: i32, bounds: Rect) -> (i32, i32) {
    let moved = (point.0.saturating_add(dx), point.1.saturating_add(dy));
    clamp_point(moved, bounds)
}

/// Confirms a drag from `anchor` to `cursor`, both clamped into `bounds`.
/// Returns the normalised rectangle, or None when either side is below `MIN_SIDE`.
pub fn confirm(anchor: (i32, i32), cursor: (i32, i32), bounds: Rect) -> Option<Rect> {
    let a = clamp_point(anchor, bounds);
    let c = clamp_point(cursor, bounds);
    let r = Rect::from_points(a.0, a.1, c.0, c.1);
    (r.w >= MIN_SIDE && r.h >= MIN_SIDE).then_some(r)
}

/// Inputs mapped from the overlay's X11 events. Keeping them display-free lets the drag,
/// cancel and redraw decisions be tested without a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionEvent {
    Press((i32, i32)),
    Motion((i32, i32)),
    Release((i32, i32)),
    /// Keyboard move of the active corner by a pixel delta. Without a drag, the first nudge starts
    /// a selection at the pointer position.
    Nudge((i32, i32)),
    /// Keyboard confirm (Enter). Ignored unless a selection of usable size exists.
    Confirm,
    Cancel,
    Expose,
}

/// The caller's next action after one selection event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionStep {
    Ignore,
    Redraw,
    Done(Option<Rect>),
}

/// Drag state owned by the overlay. A cancel clears the anchor and finishes with `None`, so a
/// stray release afterwards cannot confirm a stale rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionState {
    anchor: Option<(i32, i32)>,
    pointer: (i32, i32),
}

impl SelectionState {
    /// A state whose drag already spans `rect` (corners inclusive), as if the user had dragged it.
    /// Pre-fills the overlay with a remembered selection; the user can still drag it or confirm it.
    #[must_use]
    pub fn prefilled(rect: Rect, bounds: Rect) -> Self {
        let far_x = rect
            .x
            .saturating_add(i32::try_from(rect.w).unwrap_or(i32::MAX))
            .saturating_sub(1);
        let far_y = rect
            .y
            .saturating_add(i32::try_from(rect.h).unwrap_or(i32::MAX))
            .saturating_sub(1);
        Self {
            anchor: Some(clamp_point((rect.x, rect.y), bounds)),
            pointer: clamp_point((far_x, far_y), bounds),
        }
    }

    /// The rectangle currently highlighted, or `None` before a usable press/drag.
    #[must_use]
    pub fn live(&self, bounds: Rect) -> Option<Rect> {
        self.anchor
            .and_then(|start| confirm(start, self.pointer, bounds))
    }

    /// Applies one event, returning whether the caller must repaint or the selection ended.
    pub fn apply(&mut self, event: SelectionEvent, bounds: Rect) -> SelectionStep {
        match event {
            SelectionEvent::Press(point) => {
                let point = clamp_point(point, bounds);
                self.anchor = Some(point);
                self.pointer = point;
                SelectionStep::Redraw
            }
            SelectionEvent::Motion(point) if self.anchor.is_some() => {
                self.pointer = clamp_point(point, bounds);
                SelectionStep::Redraw
            }
            SelectionEvent::Release(point) => match self.anchor.take() {
                Some(start) => {
                    SelectionStep::Done(confirm(start, clamp_point(point, bounds), bounds))
                }
                None => SelectionStep::Ignore,
            },
            SelectionEvent::Nudge((dx, dy)) => {
                if self.anchor.is_none() {
                    self.pointer = clamp_point(self.pointer, bounds);
                    self.anchor = Some(self.pointer);
                }
                self.pointer = nudge(self.pointer, dx, dy, bounds);
                SelectionStep::Redraw
            }
            SelectionEvent::Confirm => match self.anchor {
                Some(start) => match confirm(start, self.pointer, bounds) {
                    Some(rect) => {
                        self.anchor = None;
                        SelectionStep::Done(Some(rect))
                    }
                    None => SelectionStep::Ignore,
                },
                None => SelectionStep::Ignore,
            },
            SelectionEvent::Cancel => {
                self.anchor = None;
                SelectionStep::Done(None)
            }
            SelectionEvent::Expose => SelectionStep::Redraw,
            SelectionEvent::Motion(_) => SelectionStep::Ignore,
        }
    }
}

/// Maps `r` from a `from` pixel grid onto a `to` grid of another density (the X11 root onto a
/// scaled screencopy frame). Edges round outward, so the mapped rectangle covers every selected
/// pixel.
#[must_use]
pub fn scale_rect(r: Rect, from: (u32, u32), to: (u32, u32)) -> Rect {
    if from == to || from.0 == 0 || from.1 == 0 {
        return r;
    }
    let (fw, fh) = (i64::from(from.0), i64::from(from.1));
    let (tw, th) = (i64::from(to.0), i64::from(to.1));
    let (x0, y0) = (i64::from(r.x), i64::from(r.y));
    let (x1, y1) = (x0 + i64::from(r.w), y0 + i64::from(r.h));
    // Floor for the origin and ceiling for the far edge. `/` truncates toward zero, which is a
    // ceiling for negative origins (a monitor left of the primary), so use Euclidean division.
    let left = (x0 * tw).div_euclid(fw);
    let top = (y0 * th).div_euclid(fh);
    let right = -((-(x1 * tw)).div_euclid(fw));
    let bottom = -((-(y1 * th)).div_euclid(fh));
    Rect {
        x: left as i32,
        y: top as i32,
        w: (right - left) as u32,
        h: (bottom - top) as u32,
    }
}

/// Drops one trailing column and/or row so both sides are even, keeping the origin. libx264 with
/// `yuv420p` refuses odd sizes. Returns None when a side would drop to zero.
#[must_use]
pub fn even_sides(r: Rect) -> Option<Rect> {
    let (w, h) = (r.w & !1, r.h & !1);
    (w > 0 && h > 0).then_some(Rect { w, h, ..r })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_sides_drops_odd_trailing_edges_and_keeps_origin() {
        let r = Rect {
            x: 7,
            y: -3,
            w: 641,
            h: 481,
        };
        assert_eq!(
            even_sides(r),
            Some(Rect {
                x: 7,
                y: -3,
                w: 640,
                h: 480,
            })
        );
        let even = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 2,
        };
        assert_eq!(even_sides(even), Some(even));
        assert_eq!(
            even_sides(Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 9,
            }),
            None
        );
    }

    #[test]
    fn scale_rect_rounds_outward_for_negative_origins() {
        // [-3, -2) at 0.5x is [-1.5, -1): floor -2, ceil -1 (truncating division gave -1 and 0).
        let r = Rect {
            x: -3,
            y: 0,
            w: 1,
            h: 1,
        };
        assert_eq!(
            scale_rect(r, (2, 1), (1, 1)),
            Rect {
                x: -2,
                y: 0,
                w: 1,
                h: 1,
            }
        );
    }

    #[test]
    fn scale_rect_maps_between_densities_and_rounds_outward() {
        let r = Rect {
            x: 10,
            y: 5,
            w: 3,
            h: 3,
        };
        assert_eq!(scale_rect(r, (100, 100), (100, 100)), r);
        assert_eq!(
            scale_rect(r, (100, 100), (200, 200)),
            Rect {
                x: 20,
                y: 10,
                w: 6,
                h: 6
            }
        );
        // 1.5x: [1, 4) maps to [1.5, 6), so the mapped edges are 1 and 6.
        assert_eq!(
            scale_rect(
                Rect {
                    x: 1,
                    y: 1,
                    w: 3,
                    h: 3
                },
                (2, 2),
                (3, 3)
            ),
            Rect {
                x: 1,
                y: 1,
                w: 5,
                h: 5
            }
        );
    }

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 50,
    };

    #[test]
    fn reverse_drag_normalises() {
        let r = confirm((30, 40), (10, 20), SCREEN).expect("valid");
        assert_eq!((r.x, r.y, r.w, r.h), (10, 20, 21, 21));
    }

    #[test]
    fn degenerate_drags_are_cancelled() {
        assert_eq!(confirm((5, 5), (5, 5), SCREEN), None);
        assert_eq!(confirm((5, 5), (5, 200), SCREEN), None);
        assert_eq!(confirm((5, 5), (6, 200), SCREEN), None);
        assert_eq!(
            confirm((0, 0), (2, 2), SCREEN).map(|r| (r.w, r.h)),
            Some((3, 3))
        );
    }

    #[test]
    fn drag_past_the_output_is_clamped() {
        let r = confirm((-20, -5), (500, 500), SCREEN).expect("valid");
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 100, 50));
    }

    #[test]
    fn nudge_steps_and_stops_at_edges() {
        assert_eq!(nudge((10, 10), 1, -1, SCREEN), (11, 9));
        assert_eq!(nudge((99, 49), 5, 5, SCREEN), (99, 49));
        assert_eq!(nudge((0, 0), -1, -1, SCREEN), (0, 0));
    }

    #[test]
    fn keyboard_nudge_moves_the_active_corner_and_enter_confirms() {
        let mut state = SelectionState::default();
        // The first nudge anchors at the pointer, then moves the active corner.
        for _ in 0..5 {
            state.apply(SelectionEvent::Nudge((NUDGE_STEP, 0)), SCREEN);
        }
        state.apply(SelectionEvent::Nudge((0, 2 * NUDGE_STEP)), SCREEN);
        let live = state.live(SCREEN).expect("selection after nudges");
        assert_eq!((live.x, live.y, live.w, live.h), (0, 0, 6, 3));
        assert_eq!(
            state.apply(SelectionEvent::Confirm, SCREEN),
            SelectionStep::Done(Some(live))
        );
        // Confirm ended the selection: a second Enter has nothing to confirm.
        assert_eq!(
            state.apply(SelectionEvent::Confirm, SCREEN),
            SelectionStep::Ignore
        );
    }

    #[test]
    fn enter_without_a_usable_selection_is_ignored() {
        let mut state = SelectionState::default();
        assert_eq!(
            state.apply(SelectionEvent::Confirm, SCREEN),
            SelectionStep::Ignore
        );
        // A zero nudge anchors a single pixel, below MIN_SIDE: Enter keeps the overlay open.
        state.apply(SelectionEvent::Nudge((0, 0)), SCREEN);
        assert_eq!(state.live(SCREEN), None);
        assert_eq!(
            state.apply(SelectionEvent::Confirm, SCREEN),
            SelectionStep::Ignore
        );
    }

    #[test]
    fn empty_bounds_collapse_to_origin() {
        let empty = Rect {
            x: 10,
            y: 10,
            w: 0,
            h: 0,
        };
        assert_eq!(clamp_point((5, 500), empty), (10, 10));
    }

    #[test]
    fn drag_state_tracks_the_live_highlight_and_confirms_on_release() {
        let mut state = SelectionState::default();
        assert_eq!(state.live(SCREEN), None);
        assert_eq!(
            state.apply(SelectionEvent::Press((10, 10)), SCREEN),
            SelectionStep::Redraw
        );
        assert_eq!(
            state.live(SCREEN),
            None,
            "zero-sized press is not a highlight"
        );
        assert_eq!(
            state.apply(SelectionEvent::Motion((40, 30)), SCREEN),
            SelectionStep::Redraw
        );
        assert_eq!(
            state.live(SCREEN),
            Some(Rect {
                x: 10,
                y: 10,
                w: 31,
                h: 21
            })
        );
        let expected = state.live(SCREEN);
        assert_eq!(
            state.apply(SelectionEvent::Release((40, 30)), SCREEN),
            SelectionStep::Done(expected)
        );
    }

    #[test]
    fn cancel_ends_the_selection_and_clears_the_anchor() {
        let mut state = SelectionState::default();
        state.apply(SelectionEvent::Press((10, 10)), SCREEN);
        state.apply(SelectionEvent::Motion((30, 30)), SCREEN);
        assert_eq!(
            state.apply(SelectionEvent::Cancel, SCREEN),
            SelectionStep::Done(None)
        );
        assert_eq!(state.live(SCREEN), None);
        assert_eq!(
            state.apply(SelectionEvent::Release((30, 30)), SCREEN),
            SelectionStep::Ignore,
            "a late release cannot confirm after cancel"
        );
    }

    #[test]
    fn release_without_a_press_and_motion_without_a_press_are_ignored() {
        let mut state = SelectionState::default();
        assert_eq!(
            state.apply(SelectionEvent::Release((5, 5)), SCREEN),
            SelectionStep::Ignore
        );
        assert_eq!(
            state.apply(SelectionEvent::Motion((20, 20)), SCREEN),
            SelectionStep::Ignore
        );
        assert_eq!(state.live(SCREEN), None);
    }

    #[test]
    fn press_and_motion_clamp_to_the_output_and_expose_redraws() {
        let mut state = SelectionState::default();
        state.apply(SelectionEvent::Press((-10, -10)), SCREEN);
        state.apply(SelectionEvent::Motion((500, 500)), SCREEN);
        assert_eq!(state.live(SCREEN), Some(SCREEN));
        assert_eq!(
            state.apply(SelectionEvent::Expose, SCREEN),
            SelectionStep::Redraw
        );
        assert_eq!(
            state.apply(SelectionEvent::Release((500, 500)), SCREEN),
            SelectionStep::Done(Some(SCREEN))
        );
    }

    #[test]
    fn an_undersized_drag_cancles_on_release() {
        let mut state = SelectionState::default();
        state.apply(SelectionEvent::Press((5, 5)), SCREEN);
        assert_eq!(
            state.apply(SelectionEvent::Release((6, 5)), SCREEN),
            SelectionStep::Done(None)
        );
    }
}
