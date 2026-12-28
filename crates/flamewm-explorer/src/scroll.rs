//! Pure timing and geometry for the explorer list: the sub-row scroll glide, resize coalescing,
//! and scrollbar thumb maths. No UI or clock reads happen here; callers pass `Instant`s in.
use crate::ROW_SLOTS;
use std::ops::Range;
use std::time::{Duration, Instant};

/// Rows drawn past each edge of the window (counted in list rows, never items). Their text, icons and
/// thumbnails are prepared before they scroll in. A wheel notch moves three rows, so one notch reveals
/// only rows that are already complete.
pub const OVERSCAN_ROWS: usize = 3;

/// Most rows the window can show: every DOM slot except the overscan band on both sides.
#[must_use]
pub const fn max_window_rows() -> usize {
    ROW_SLOTS - 2 * OVERSCAN_ROWS
}

/// DOM slots that hold a painted row for a window of `rows`: the window plus the overscan band on both sides.
#[must_use]
pub fn painted_slots(rows: usize) -> usize {
    (rows + 2 * OVERSCAN_ROWS).min(ROW_SLOTS)
}

/// Listing rows (`start..end`) that the painted slots show for the window at `origin`, clipped to `total`.
#[must_use]
pub fn overscan_range(origin: usize, rows: usize, total: usize) -> Range<usize> {
    let end = origin
        .saturating_add(rows)
        .saturating_add(OVERSCAN_ROWS)
        .min(total);
    let start = origin.saturating_sub(OVERSCAN_ROWS).min(end);
    start..end
}

/// Order in which the list paints its DOM slots. The window comes first, top to bottom. Then the overscan
/// band nearest the window: the leading side (where the list is moving) before the trailing side. Unused
/// slots come last. Every slot in `0..ROW_SLOTS` appears exactly once. `direction` < 0 means the list moved up.
#[must_use]
pub fn slot_order(rows: usize, direction: isize) -> Vec<usize> {
    let painted = painted_slots(rows);
    let lead_end = OVERSCAN_ROWS.min(painted);
    let visible_end = (OVERSCAN_ROWS + rows).min(painted);
    let mut order = Vec::with_capacity(ROW_SLOTS);
    order.extend(lead_end..visible_end);
    let above = (0..lead_end).rev();
    let below = visible_end..painted;
    if direction < 0 {
        order.extend(above);
        order.extend(below);
    } else {
        order.extend(below);
        order.extend(above);
    }
    order.extend(painted..ROW_SLOTS);
    order
}

/// Length of one glide. Every wheel step restarts it from the displayed position, so a burst settles this long after its last step.
pub const GLIDE_DURATION: Duration = Duration::from_millis(70);
/// Interval at which the window size is applied while a resize drag is in progress (trailing edge always applies).
pub const RESIZE_INTERVAL: Duration = Duration::from_millis(250);
/// Smallest scrollbar thumb, in pixels.
pub const MIN_THUMB: f32 = 24.0;

/// Largest visual lead, in rows, between the drawn rows and their resting origin.
#[must_use]
pub fn max_lead(rows: usize) -> f32 {
    rows.max(1) as f32 * 2.0
}

/// Sub-row offset of the drawn list. Rows are drawn at `index - origin + offset`, so the offset is zero at rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RowGlide {
    from: f32,
    start: Option<Instant>,
    /// Sign of the last origin step: -1 up, 1 down, 0 before any step. Decides which overscan band is prepared first.
    direction: isize,
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

impl RowGlide {
    /// Offset in rows at `now`. Exactly zero once the glide has run its course, so it never drifts.
    #[must_use]
    pub fn offset(&self, now: Instant) -> f32 {
        let Some(start) = self.start else { return 0.0 };
        let t = now.saturating_duration_since(start).as_secs_f32() / GLIDE_DURATION.as_secs_f32();
        if t >= 1.0 {
            0.0
        } else {
            self.from * (1.0 - ease_out_cubic(t))
        }
    }

    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|start| now.saturating_duration_since(start) < GLIDE_DURATION)
    }

    /// The window origin moved by `step` rows. The rows stay where they are on screen, then glide to rest.
    /// The starting offset is clamped, so repeated steps cannot pile up. A jump of more than `rows` snaps.
    pub fn origin_moved(&mut self, step: isize, now: Instant, rows: usize) {
        let direction = step.signum();
        if step.unsigned_abs() > rows {
            *self = Self {
                direction,
                ..Self::default()
            };
            return;
        }
        let lead = max_lead(rows);
        let from = (self.offset(now) + step as f32).clamp(-lead, lead);
        *self = Self {
            from,
            start: Some(now),
            direction,
        };
    }

    /// Sign of the last origin step (-1 up, 1 down, 0 none yet). It survives a snap, so the overscan order stays right.
    #[must_use]
    pub fn direction(&self) -> isize {
        self.direction
    }
}

/// Holds resize sizes so that at most one relayout happens per `RESIZE_INTERVAL`.
#[derive(Debug, Default)]
pub struct ResizeGate {
    applied: Option<Instant>,
    pending: Option<(u32, u32)>,
}

/// What the caller must do with a size offered to the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resize {
    /// Apply and project now (leading edge).
    Apply,
    /// Held; the caller must schedule `flush` after this delay.
    Defer(Duration),
}

impl ResizeGate {
    pub fn offer(&mut self, size: (u32, u32), now: Instant) -> Resize {
        match self.applied {
            Some(at) if now.saturating_duration_since(at) < RESIZE_INTERVAL => {
                self.pending = Some(size);
                Resize::Defer(RESIZE_INTERVAL.saturating_sub(now.saturating_duration_since(at)))
            }
            _ => {
                self.applied = Some(now);
                self.pending = None;
                Resize::Apply
            }
        }
    }

    /// Trailing edge: returns the most recent held size, if any, and marks it applied.
    pub fn flush(&mut self, now: Instant) -> Option<(u32, u32)> {
        let size = self.pending.take()?;
        self.applied = Some(now);
        Some(size)
    }
}

/// Scrollbar thumb length for `total` items with `rows` visible. `None` when everything fits.
#[must_use]
pub fn thumb_length(track: f32, total: usize, rows: usize) -> Option<f32> {
    // `min`/`max` rather than `clamp`: `f32::clamp` panics on a NaN bound, and a NaN track from a layout
    // must not take the UI thread down. For finite inputs with `MIN_THUMB.min(track) <= track` this is equal to clamp.
    (rows > 0 && total > rows).then(|| {
        (track * rows as f32 / total as f32)
            .min(track)
            .max(MIN_THUMB.min(track))
    })
}

/// Thumb `(top, length)` within a track of `track` pixels, for the window origin `origin`.
#[must_use]
pub fn thumb_geometry(track: f32, total: usize, rows: usize, origin: usize) -> Option<(f32, f32)> {
    let length = thumb_length(track, total, rows)?;
    let max_origin = (total - rows) as f32;
    let top = (track - length) * (origin.min(total - rows) as f32 / max_origin);
    Some((top, length))
}

/// Origin after dragging the thumb by `dy` pixels from `start_origin`. Clamped to the list.
#[must_use]
pub fn drag_origin(track: f32, total: usize, rows: usize, start_origin: usize, dy: f32) -> usize {
    let Some(length) = thumb_length(track, total, rows) else {
        return 0;
    };
    let travel = track - length;
    if travel <= 0.0 {
        return start_origin.min(total - rows);
    }
    let rows_per_px = (total - rows) as f32 / travel;
    let target = start_origin as f32 + dy * rows_per_px;
    target.round().clamp(0.0, (total - rows) as f32) as usize
}

#[cfg(test)]
mod overscan_tests {
    use super::*;

    #[test]
    fn range_at_the_top_starts_at_row_zero_and_keeps_three_rows_below() {
        assert_eq!(overscan_range(0, 10, 100), 0..13);
        assert_eq!(overscan_range(1, 10, 100), 0..14);
    }

    #[test]
    fn range_at_the_bottom_ends_at_the_last_row_and_keeps_three_above() {
        assert_eq!(overscan_range(90, 10, 100), 87..100);
        // Origin past the end (after a shrinking filter): nothing to draw, and no underflow.
        assert_eq!(overscan_range(200, 10, 100), 100..100);
    }

    #[test]
    fn short_and_empty_listings_are_clipped_on_both_ends() {
        assert_eq!(overscan_range(0, 10, 5), 0..5);
        assert_eq!(overscan_range(0, 10, 0), 0..0);
    }

    #[test]
    fn middle_window_has_exactly_three_rows_each_side() {
        assert_eq!(overscan_range(50, 10, 100), 47..63);
    }

    #[test]
    fn painted_slots_are_the_window_plus_both_bands_within_the_template() {
        assert_eq!(painted_slots(1), 1 + 2 * OVERSCAN_ROWS);
        assert_eq!(painted_slots(10), 16);
        assert_eq!(painted_slots(max_window_rows()), ROW_SLOTS);
        assert_eq!(painted_slots(ROW_SLOTS * 2), ROW_SLOTS);
    }

    #[test]
    fn largest_window_leaves_exactly_room_for_both_bands() {
        assert_eq!(max_window_rows() + 2 * OVERSCAN_ROWS, ROW_SLOTS);
    }

    #[test]
    fn slot_order_visits_every_slot_exactly_once() {
        for rows in [1, 2, 10, max_window_rows(), ROW_SLOTS] {
            for direction in [-1, 0, 1] {
                let mut order = slot_order(rows, direction);
                order.sort_unstable();
                assert_eq!(order, (0..ROW_SLOTS).collect::<Vec<_>>(), "rows {rows}");
            }
        }
    }

    #[test]
    fn window_comes_first_then_the_leading_band_then_the_trailing_band() {
        // Four rows: window in slots 3..7. Moving down, the band below (7, 8, 9) leads; moving up, the band above leads.
        assert_eq!(&slot_order(4, 1)[..10], &[3, 4, 5, 6, 7, 8, 9, 2, 1, 0]);
        assert_eq!(&slot_order(4, -1)[..10], &[3, 4, 5, 6, 2, 1, 0, 7, 8, 9]);
    }

    #[test]
    fn glide_keeps_its_direction_after_a_snap() {
        let t0 = Instant::now();
        let mut glide = RowGlide::default();
        glide.origin_moved(3, t0, 10);
        assert_eq!(glide.direction(), 1);
        glide.origin_moved(-25, t0, 10);
        assert_eq!(glide.direction(), -1);
        assert_eq!(glide.offset(t0), 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_of_notches_settles_within_200ms_of_last_event() {
        let t0 = Instant::now();
        let rows = 10;
        let mut glide = RowGlide::default();
        let mut now = t0;
        let mut origin: isize = 0;
        // 100 wheel notches, 3 rows each, 2 ms apart: the origin moves 300 rows in one burst.
        for _ in 0..100 {
            origin += 3;
            glide.origin_moved(3, now, rows);
            assert!(
                glide.offset(now).abs() <= max_lead(rows) + 1e-4,
                "lead must stay bounded"
            );
            now += Duration::from_millis(2);
        }
        assert_eq!(origin, 300);
        let last_event = now.checked_sub(Duration::from_millis(2)).unwrap();
        assert!(glide.is_animating(last_event));
        let settled = last_event + Duration::from_millis(200);
        assert_eq!(glide.offset(settled), 0.0, "settled exactly, not drifting");
        assert!(!glide.is_animating(settled));
    }

    #[test]
    fn offset_starts_at_the_visual_position_and_decays_monotonically() {
        let t0 = Instant::now();
        let mut glide = RowGlide::default();
        glide.origin_moved(3, t0, 10);
        let first = glide.offset(t0);
        assert_eq!(first, 3.0, "rows keep their on-screen position at the step");
        let mut previous = first;
        for ms in (10..=130).step_by(10) {
            let value = glide.offset(t0 + Duration::from_millis(ms));
            assert!(value <= previous && value >= 0.0);
            previous = value;
        }
        assert_eq!(glide.offset(t0 + GLIDE_DURATION), 0.0);
    }

    #[test]
    fn jumps_larger_than_a_window_snap_without_animation() {
        let t0 = Instant::now();
        let mut glide = RowGlide::default();
        glide.origin_moved(25, t0, 10);
        assert_eq!(glide.offset(t0), 0.0);
        assert!(!glide.is_animating(t0));
    }

    #[test]
    fn resize_applies_leading_edge_and_holds_the_final_size_for_the_trailing_edge() {
        let t0 = Instant::now();
        let mut gate = ResizeGate::default();
        assert_eq!(gate.offer((800, 600), t0), Resize::Apply);
        let ms = |n| t0 + Duration::from_millis(n);
        assert_eq!(
            gate.offer((820, 600), ms(50)),
            Resize::Defer(Duration::from_millis(200))
        );
        assert_eq!(
            gate.offer((900, 700), ms(100)),
            Resize::Defer(Duration::from_millis(150))
        );
        assert_eq!(
            gate.flush(ms(250)),
            Some((900, 700)),
            "trailing edge applies the final size"
        );
        assert_eq!(gate.flush(ms(260)), None, "nothing left to apply");
        assert_eq!(
            gate.offer((1000, 700), ms(300)),
            Resize::Defer(Duration::from_millis(200))
        );
        assert_eq!(
            gate.offer((1000, 700), ms(600)),
            Resize::Apply,
            "quiet interval applies at once"
        );
    }

    #[test]
    fn scrollbar_thumb_reflects_viewport_and_position() {
        assert_eq!(
            thumb_length(300.0, 10, 10),
            None,
            "everything fits: no scrollbar"
        );
        assert_eq!(thumb_length(300.0, 30, 10), Some(100.0));
        assert_eq!(
            thumb_length(300.0, 3000, 10),
            Some(MIN_THUMB),
            "very long lists keep a grabbable thumb"
        );
        // A non-finite track must not panic; the thumb falls back to the minimum length.
        assert_eq!(thumb_length(f32::NAN, 30, 10), Some(MIN_THUMB));
        assert_eq!(thumb_geometry(300.0, 30, 10, 0), Some((0.0, 100.0)));
        assert_eq!(thumb_geometry(300.0, 30, 10, 20), Some((200.0, 100.0)));
    }

    #[test]
    fn dragging_the_thumb_maps_pixels_to_rows_and_clamps() {
        // 30 items, 10 visible, 100 px thumb on a 300 px track: 200 px of travel for 20 rows.
        assert_eq!(drag_origin(300.0, 30, 10, 0, 100.0), 10);
        assert_eq!(drag_origin(300.0, 30, 10, 10, -50.0), 5);
        assert_eq!(
            drag_origin(300.0, 30, 10, 0, 10_000.0),
            20,
            "clamped to the last window"
        );
        assert_eq!(
            drag_origin(300.0, 30, 10, 5, -10_000.0),
            0,
            "clamped to the first window"
        );
        assert_eq!(
            drag_origin(300.0, 5, 10, 0, 50.0),
            0,
            "no scrolling when everything fits"
        );
    }
}
