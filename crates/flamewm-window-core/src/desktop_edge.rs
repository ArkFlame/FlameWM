//! Desktop switching while a window is dragged into an outer screen edge, shared by the X11 and
//! Wayland WMs. Timings are `KWin`'s `ScreenEdges` defaults: a 75 ms dwell (`ElectricBorderDelay`),
//! a 350 ms cooldown between switches (`ElectricBorderCooldown`) and a 30 px reset distance
//! (`DISTANCE_RESET`, `.vendor/kwin-master/src/screenedge.cpp`). An edge is a side of the output
//! under the pointer that no other output continues past, so a monitor seam never counts and a
//! shorter monitor's bottom still does. Pure state: the caller owns the clock and the timer.

use std::time::{Duration, Instant};

use flamewm_api::workspace::{WORKSPACE_ROWS, grid_index, grid_position, workspace_columns};

/// `KWin` `ElectricBorderDelay` default: the pointer must stay on the edge this long.
pub const DRAG_EDGE_DWELL_MS: u32 = 75;
/// `KWin` `ElectricBorderCooldown` default: minimum time between two mouse-driven switches.
pub const MOUSE_WORKSPACE_COOLDOWN_MS: u64 = 350;
/// Hit band in pixels. `KWin`'s 1 px edge plus pushback needs the pointer exactly on the border;
/// a 4 px band tolerates hardware overshoot without changing the dwell.
pub const DRAG_EDGE_HIT_PX: i32 = 4;
/// `KWin` `DISTANCE_RESET`: a pointer that wanders farther than this from the dwell start restarts
/// it.
pub const DRAG_EDGE_RESET_PX: i32 = 30;
/// Arrival inset from the opposite edge, so the grabbed titlebar stays on screen.
pub const DRAG_EDGE_INSET_PX: i32 = 24;

/// A rectangle in the coordinates of one WM's root (the union of its outputs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    #[must_use]
    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseWorkspaceAxis {
    Horizontal,
    Vertical,
}

impl DragEdge {
    #[must_use]
    pub fn axis(self) -> MouseWorkspaceAxis {
        match self {
            Self::Left | Self::Right => MouseWorkspaceAxis::Horizontal,
            Self::Top | Self::Bottom => MouseWorkspaceAxis::Vertical,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MouseWorkspaceCooldowns {
    pub horizontal: Option<Instant>,
    pub vertical: Option<Instant>,
}

impl MouseWorkspaceCooldowns {
    /// Time left before `axis` may switch again; zero when it may switch now.
    #[must_use]
    pub fn remaining(self, axis: MouseWorkspaceAxis, now: Instant) -> Duration {
        let timestamp = match axis {
            MouseWorkspaceAxis::Horizontal => self.horizontal,
            MouseWorkspaceAxis::Vertical => self.vertical,
        };
        timestamp.map_or(Duration::ZERO, |last| {
            Duration::from_millis(MOUSE_WORKSPACE_COOLDOWN_MS)
                .saturating_sub(now.saturating_duration_since(last))
        })
    }

    pub fn record(&mut self, axis: MouseWorkspaceAxis, now: Instant) {
        match axis {
            MouseWorkspaceAxis::Horizontal => self.horizontal = Some(now),
            MouseWorkspaceAxis::Vertical => self.vertical = Some(now),
        }
    }
}

/// A dwell in progress: `client` has held the pointer at `side` since `since`. `origin` is the
/// pointer position where the dwell began, when the caller reports positions (see
/// [`drag_edge_ready_at`]); `None` when it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeDragPending<C> {
    pub client: C,
    pub side: DragEdge,
    pub since: Instant,
    pub origin: Option<(i32, i32)>,
}

/// The outer edge of `area` that holds `(x, y)`, if any. At a corner the nearer edge wins; a
/// Left/Right edge (the horizontal axis) wins an exact tie. Areas narrower or shorter than three insets get no edges.
#[must_use]
pub fn edge_at(x: i32, y: i32, area: Area) -> Option<DragEdge> {
    edge_at_where(x, y, area, |_| true)
}

/// Choose the nearest eligible edge. A corner can touch two edges, and the nearer one may
/// have no neighbouring desktop. In that case the other edge must still be reachable.
fn edge_at_where(
    x: i32,
    y: i32,
    area: Area,
    eligible: impl Fn(DragEdge) -> bool,
) -> Option<DragEdge> {
    let right = area.right().saturating_sub(1);
    let bottom = area.bottom().saturating_sub(1);
    if x < area.x || x > right || y < area.y || y > bottom {
        return None;
    }
    let mut candidate: Option<(i32, DragEdge)> = None;
    if area.width >= DRAG_EDGE_INSET_PX * 3 {
        if x <= area.x.saturating_add(DRAG_EDGE_HIT_PX) && eligible(DragEdge::Left) {
            candidate = Some((x.saturating_sub(area.x), DragEdge::Left));
        } else if x >= right.saturating_sub(DRAG_EDGE_HIT_PX) && eligible(DragEdge::Right) {
            candidate = Some((right.saturating_sub(x), DragEdge::Right));
        }
    }
    if area.height >= DRAG_EDGE_INSET_PX * 3 {
        let vertical = if y <= area.y.saturating_add(DRAG_EDGE_HIT_PX) && eligible(DragEdge::Top) {
            Some((y.saturating_sub(area.y), DragEdge::Top))
        } else if y >= bottom.saturating_sub(DRAG_EDGE_HIT_PX) && eligible(DragEdge::Bottom) {
            Some((bottom.saturating_sub(y), DragEdge::Bottom))
        } else {
            None
        };
        if let Some(vertical) = vertical
            && candidate.is_none_or(|(distance, _)| vertical.0 < distance)
        {
            candidate = Some(vertical);
        }
    }
    candidate.map(|(_, side)| side)
}

/// Workspace reached by crossing `side` from `current`, or `None` when the crossing goes nowhere.
/// Horizontal crossings wrap only inside the current row; vertical ones wrap between the rows of
/// the same column (the two-row grid).
#[must_use]
pub fn grid_target(current: usize, count: usize, side: DragEdge) -> Option<usize> {
    let position = grid_position(current, count)?;
    let columns = workspace_columns(count);
    let row_start = position.row.checked_mul(columns)?;
    let row_end = row_start.checked_add(columns)?.min(count);
    let target = match side {
        DragEdge::Left if current == row_start => row_end - 1,
        DragEdge::Left => current - 1,
        DragEdge::Right if current + 1 == row_end => row_start,
        DragEdge::Right => current + 1,
        DragEdge::Top | DragEdge::Bottom => {
            let opposite_row = (position.row + 1) % WORKSPACE_ROWS;
            return grid_index(opposite_row, position.column, count).filter(|t| *t != current);
        }
    };
    (target != current).then_some(target)
}

/// The outer edge under `(x, y)` that has a neighbouring desktop, if any. While a titlebar move is
/// held there, desktop switching owns the edge: no snap zone applies, neither as the preview nor as
/// the release action (`KWin`: `ScreenEdges::handle` gives desktop switching unconditional priority
/// while a window moves).
#[must_use]
pub fn neighbour_edge_at(
    x: i32,
    y: i32,
    area: Area,
    current: usize,
    count: usize,
) -> Option<DragEdge> {
    neighbour_edge_in_layout(x, y, [area], current, count)
}

/// The output in `outputs` that holds `(x, y)`, if any.
#[must_use]
pub fn output_at(x: i32, y: i32, outputs: impl IntoIterator<Item = Area>) -> Option<Area> {
    outputs.into_iter().find(|area| contains(*area, x, y))
}

/// [`neighbour_edge_at`] for a layout of several outputs. Only the output under `(x, y)` is
/// measured, and each of its sides counts as an edge unless another output continues past it. A
/// seam between two monitors is never an edge, while a shorter monitor's bottom is still reached
/// at its own bottom row (the layout's bounding box is not an edge).
#[must_use]
pub fn neighbour_edge_in_layout<I>(
    x: i32,
    y: i32,
    outputs: I,
    current: usize,
    count: usize,
) -> Option<DragEdge>
where
    I: IntoIterator<Item = Area>,
    I::IntoIter: Clone,
{
    let outputs = outputs.into_iter();
    let area = output_at(x, y, outputs.clone())?;
    edge_at_where(x, y, area, |side| {
        grid_target(current, count, side).is_some()
            && !continues_past(x, y, area, side, outputs.clone())
    })
}

fn contains(area: Area, x: i32, y: i32) -> bool {
    x >= area.x && x < area.right() && y >= area.y && y < area.bottom()
}

/// Whether another output holds the pixel just outside `area` on `side`, beside `(x, y)`.
pub(crate) fn continues_past(
    x: i32,
    y: i32,
    area: Area,
    side: DragEdge,
    outputs: impl IntoIterator<Item = Area>,
) -> bool {
    let (px, py) = match side {
        DragEdge::Left => (area.x.saturating_sub(1), y),
        DragEdge::Right => (area.right(), y),
        DragEdge::Top => (x, area.y.saturating_sub(1)),
        DragEdge::Bottom => (x, area.bottom()),
    };
    outputs.into_iter().any(|other| contains(other, px, py))
}

/// An explicit desktop switch during a move changes membership only when the move is released.
/// Returning to the source or ending an unactivated press requires no transfer.
#[must_use]
pub fn release_workspace(source: usize, current: usize, activated: bool) -> Option<usize> {
    (activated && source != current).then_some(current)
}

/// Where the pointer re-appears after a switch across `side`: the opposite edge, inset so the
/// grabbed window stays on screen. Horizontal arrivals keep the pointer's `y`; vertical arrivals
/// keep its `x`. A tall window is placed so at least half of its frame stays visible.
#[must_use]
pub fn arrival_point(x: i32, y: i32, area: Area, side: DragEdge, frame_height: i32) -> (i32, i32) {
    // A degenerate area has nothing to land in, and the `clamp` calls below panic on it.
    if area.width < 1 || area.height < 1 {
        return (x, y);
    }
    let inset_x = DRAG_EDGE_INSET_PX.min(area.width.saturating_sub(1) / 3);
    let inset_y = DRAG_EDGE_INSET_PX.min(area.height.saturating_sub(1) / 3);
    let arrival_x = match side {
        DragEdge::Left => area.right().saturating_sub(1).saturating_sub(inset_x),
        DragEdge::Right => area.x.saturating_add(inset_x),
        DragEdge::Top | DragEdge::Bottom => x.clamp(area.x, area.right().saturating_sub(1)),
    };
    let arrival_y = match side {
        DragEdge::Top => {
            // Warping a tall dragged window to the bottom 24 px would place its titlebar off the
            // active frame: keep at least half the frame visible while the cursor stays on the grip.
            let visible = (frame_height.max(1) / 2).max(32);
            area.bottom()
                .saturating_sub(1)
                .saturating_sub(inset_y.max(visible.saturating_sub(16)))
                .clamp(
                    area.y.saturating_add(inset_y),
                    area.bottom().saturating_sub(1).saturating_sub(inset_y),
                )
        }
        DragEdge::Bottom => area.y.saturating_add(inset_y),
        DragEdge::Left | DragEdge::Right => y.clamp(area.y, area.bottom().saturating_sub(1)),
    };
    (arrival_x, arrival_y)
}

/// How far inside the far outer edge a crossing lands the pointer, in pixels.
pub const FAR_EDGE_OFFSET_PX: i32 = 2;

/// Where the pointer lands after crossing `side` at `pointer`: [`FAR_EDGE_OFFSET_PX`] inside the far
/// outer edge of the outputs that hold the same row (horizontal crossings) or column (vertical
/// crossings). The other coordinate is kept. With no output on that line the pointer stays put.
/// A dragged window uses this to arrive on the far monitor of the layout.
#[must_use]
pub fn far_edge_arrival(
    side: DragEdge,
    pointer: (i32, i32),
    outputs: impl IntoIterator<Item = Area>,
) -> (i32, i32) {
    let (x, y) = pointer;
    let outputs = outputs.into_iter();
    let row = |area: &Area| y >= area.y && y < area.bottom();
    let column = |area: &Area| x >= area.x && x < area.right();
    match side {
        DragEdge::Left => {
            let far = outputs.filter(row).map(Area::right).max();
            (far.map_or(x, |right| right - 1 - FAR_EDGE_OFFSET_PX), y)
        }
        DragEdge::Right => {
            let far = outputs.filter(row).map(|area| area.x).min();
            (far.map_or(x, |left| left + FAR_EDGE_OFFSET_PX), y)
        }
        DragEdge::Top => {
            let far = outputs.filter(column).map(Area::bottom).max();
            (x, far.map_or(y, |bottom| bottom - 1 - FAR_EDGE_OFFSET_PX))
        }
        DragEdge::Bottom => {
            let far = outputs.filter(column).map(|area| area.y).min();
            (x, far.map_or(y, |top| top + FAR_EDGE_OFFSET_PX))
        }
    }
}

/// Dwell step: `previous` carries the pending edge for `client`. Returns the new state and whether
/// the dwell has completed. Changing client or edge restarts it. Positions are not reported here,
/// so the [`DRAG_EDGE_RESET_PX`] distance rule does not apply; use [`drag_edge_ready_at`] for that.
pub fn drag_edge_ready<C: Copy + PartialEq>(
    previous: Option<EdgeDragPending<C>>,
    client: C,
    side: DragEdge,
    now: Instant,
) -> (Option<EdgeDragPending<C>>, bool) {
    dwell_step(previous, client, side, None, now)
}

/// [`drag_edge_ready`] with the pointer position. A pointer that ends up farther than
/// [`DRAG_EDGE_RESET_PX`] from where the dwell began restarts it, as `KWin` does.
pub fn drag_edge_ready_at<C: Copy + PartialEq>(
    previous: Option<EdgeDragPending<C>>,
    client: C,
    side: DragEdge,
    pointer: (i32, i32),
    now: Instant,
) -> (Option<EdgeDragPending<C>>, bool) {
    dwell_step(previous, client, side, Some(pointer), now)
}

fn dwell_step<C: Copy + PartialEq>(
    previous: Option<EdgeDragPending<C>>,
    client: C,
    side: DragEdge,
    pointer: Option<(i32, i32)>,
    now: Instant,
) -> (Option<EdgeDragPending<C>>, bool) {
    if let Some(pending) = previous
        && pending.client == client
        && pending.side == side
        && pointer
            .zip(pending.origin)
            .is_none_or(|(at, origin)| within_reset(at, origin))
    {
        return (
            Some(pending),
            now.saturating_duration_since(pending.since)
                >= Duration::from_millis(u64::from(DRAG_EDGE_DWELL_MS)),
        );
    }
    (
        Some(EdgeDragPending {
            client,
            side,
            since: now,
            origin: pointer,
        }),
        false,
    )
}

/// True while `at` is within [`DRAG_EDGE_RESET_PX`] of `origin` (Euclidean, inclusive).
fn within_reset(at: (i32, i32), origin: (i32, i32)) -> bool {
    let dx = i64::from(at.0) - i64::from(origin.0);
    let dy = i64::from(at.1) - i64::from(origin.1);
    let reset = i64::from(DRAG_EDGE_RESET_PX);
    dx * dx + dy * dy <= reset * reset
}

/// Frame x for a window that arrives from a horizontal crossing. The grab keeps the titlebar grip
/// (about half the width, at most `DRAG_EDGE_INSET_PX - 8`) under the cursor on the arrival side.
#[must_use]
pub fn arrival_frame_x(pointer_x: i32, width: i32, side: DragEdge) -> i32 {
    let width = width.max(1);
    let grip = (width / 2).clamp(1, DRAG_EDGE_INSET_PX - 8);
    match side {
        DragEdge::Right => pointer_x.saturating_sub(grip),
        DragEdge::Left => pointer_x.saturating_sub(width.saturating_sub(grip)),
        // Vertical transfers keep x; a stray vertical side must not abort the WM.
        DragEdge::Top | DragEdge::Bottom => pointer_x.saturating_sub(grip),
    }
}

/// Frame y for a window that arrives from a vertical crossing: the cursor stays in the titlebar.
#[must_use]
pub fn arrival_frame_y(pointer_y: i32, side: DragEdge) -> i32 {
    match side {
        DragEdge::Top | DragEdge::Bottom => pointer_y.saturating_sub(16),
        // Horizontal transfers keep y; a stray horizontal side must not abort the WM.
        DragEdge::Left | DragEdge::Right => pointer_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area::new(0, 0, 1920, 1080);

    #[test]
    fn outer_edges_hit_inside_the_band_only() {
        assert_eq!(edge_at(0, 500, SCREEN), Some(DragEdge::Left));
        assert_eq!(edge_at(DRAG_EDGE_HIT_PX, 500, SCREEN), Some(DragEdge::Left));
        assert_eq!(edge_at(DRAG_EDGE_HIT_PX + 1, 500, SCREEN), None);
        assert_eq!(edge_at(1919, 500, SCREEN), Some(DragEdge::Right));
        assert_eq!(
            edge_at(1919 - DRAG_EDGE_HIT_PX, 500, SCREEN),
            Some(DragEdge::Right)
        );
        assert_eq!(edge_at(960, 0, SCREEN), Some(DragEdge::Top));
        assert_eq!(edge_at(960, 1079, SCREEN), Some(DragEdge::Bottom));
        assert_eq!(edge_at(960, 540, SCREEN), None);
    }

    #[test]
    fn outside_the_layout_is_no_edge() {
        assert_eq!(edge_at(-1, 500, SCREEN), None);
        assert_eq!(edge_at(1920, 500, SCREEN), None);
    }

    #[test]
    fn corner_picks_the_nearer_edge_and_horizontal_wins_ties() {
        assert_eq!(edge_at(1, 3, SCREEN), Some(DragEdge::Left));
        assert_eq!(edge_at(3, 1, SCREEN), Some(DragEdge::Top));
        // Exact tie (2 px from both): the Left/Right edge (horizontal axis) wins.
        assert_eq!(edge_at(2, 2, SCREEN), Some(DragEdge::Left));
    }

    #[test]
    fn tiny_areas_have_no_edges() {
        let tiny = Area::new(0, 0, DRAG_EDGE_INSET_PX * 3 - 1, 1080);
        assert_eq!(edge_at(0, 500, tiny), None);
    }

    #[test]
    fn a_secondary_monitor_offset_uses_the_layout_boundary_only() {
        // Layout union starting at x = -1280: the seam at x = 0 is interior, not an edge.
        let layout = Area::new(-1280, 0, 3200, 1080);
        assert_eq!(edge_at(0, 500, layout), None);
        assert_eq!(edge_at(-1280, 500, layout), Some(DragEdge::Left));
        assert_eq!(edge_at(1919, 500, layout), Some(DragEdge::Right));
    }

    #[test]
    fn grid_crossings_wrap_inside_the_row_and_switch_rows_vertically() {
        // Six workspaces: row 0 = 0..3, row 1 = 3..6.
        assert_eq!(grid_target(0, 6, DragEdge::Right), Some(1));
        assert_eq!(grid_target(2, 6, DragEdge::Right), Some(0));
        assert_eq!(grid_target(0, 6, DragEdge::Left), Some(2));
        assert_eq!(grid_target(0, 6, DragEdge::Bottom), Some(3));
        assert_eq!(grid_target(4, 6, DragEdge::Top), Some(1));
        // A single workspace has nowhere to go.
        assert_eq!(grid_target(0, 1, DragEdge::Right), None);
        assert_eq!(grid_target(0, 1, DragEdge::Bottom), None);
    }

    #[test]
    fn a_neighbouring_desktop_edge_is_the_only_edge_that_holds_snap_zones() {
        // Four desktops in a 2x2 grid: every outer side has a neighbour.
        assert_eq!(
            neighbour_edge_at(1919, 500, SCREEN, 0, 4),
            Some(DragEdge::Right)
        );
        // A single desktop has nowhere to go, so no edge is held and the snap zone applies.
        assert_eq!(neighbour_edge_at(1919, 500, SCREEN, 0, 1), None);
        // Inside the layout there is no edge at all.
        assert_eq!(neighbour_edge_at(960, 500, SCREEN, 0, 4), None);
    }

    #[test]
    fn a_bottom_corner_reaches_the_desktop_when_the_side_has_no_neighbour() {
        // Two desktops form a single column. The left edge cannot switch, but the bottom can.
        assert_eq!(edge_at(0, 1079, SCREEN), Some(DragEdge::Left));
        assert_eq!(
            neighbour_edge_at(0, 1079, SCREEN, 0, 2),
            Some(DragEdge::Bottom)
        );
        assert_eq!(
            neighbour_edge_at(1919, 1079, SCREEN, 0, 2),
            Some(DragEdge::Bottom)
        );
        assert_eq!(neighbour_edge_at(0, 1070, SCREEN, 0, 2), None);
    }

    #[test]
    fn explicit_switch_commits_membership_only_on_an_activated_release() {
        assert_eq!(release_workspace(2, 1, false), None);
        assert_eq!(release_workspace(2, 0, true), Some(0));
        assert_eq!(release_workspace(2, 2, true), None);
    }

    #[test]
    fn dwell_completes_after_75_ms_and_resets_on_a_different_edge() {
        let t0 = Instant::now();
        let step =
            |prev, side, ms| drag_edge_ready(prev, 7u32, side, t0 + Duration::from_millis(ms));
        let (pending, ready) = step(None, DragEdge::Right, 0);
        assert!(!ready);
        let (pending, ready) = step(pending, DragEdge::Right, 74);
        assert!(!ready, "74 ms is inside the 75 ms dwell");
        let (pending, ready) = step(pending, DragEdge::Right, 75);
        assert!(ready);
        // Moving to the left edge starts a fresh dwell.
        let (_, ready) = step(pending, DragEdge::Left, 80);
        assert!(!ready);
    }

    #[test]
    fn dwell_restarts_when_the_pointer_wanders_beyond_the_reset_distance() {
        let t0 = Instant::now();
        let (pending, ready) = drag_edge_ready_at(None, 7u32, DragEdge::Right, (1919, 500), t0);
        assert!(!ready);
        // Within 30 px of the dwell start the dwell keeps running.
        let (pending, _) = drag_edge_ready_at(pending, 7u32, DragEdge::Right, (1919, 530), t0);
        let (pending, ready) = drag_edge_ready_at(
            pending,
            7u32,
            DragEdge::Right,
            (1919, 530),
            t0 + Duration::from_millis(75),
        );
        assert!(
            ready,
            "exactly 30 px from the start is still inside the reset"
        );
        // Past 30 px (Euclidean) the dwell restarts at the new spot, even after 75 ms.
        let (pending, ready) = drag_edge_ready_at(
            pending,
            7u32,
            DragEdge::Right,
            (1919, 531),
            t0 + Duration::from_millis(150),
        );
        assert!(!ready);
        assert_eq!(pending.and_then(|p| p.origin), Some((1919, 531)));
        let (_, ready) = drag_edge_ready_at(
            pending,
            7u32,
            DragEdge::Right,
            (1919, 531),
            t0 + Duration::from_millis(225),
        );
        assert!(ready);
    }

    #[test]
    fn dwell_without_positions_is_not_reset_by_distance() {
        let t0 = Instant::now();
        let (pending, _) = drag_edge_ready(None, 7u32, DragEdge::Left, t0);
        assert_eq!(pending.and_then(|p| p.origin), None);
        let (_, ready) = drag_edge_ready(
            pending,
            7u32,
            DragEdge::Left,
            t0 + Duration::from_millis(75),
        );
        assert!(
            ready,
            "no position is reported, so nothing resets the dwell"
        );
    }

    #[test]
    fn reset_distance_is_euclidean_and_inclusive() {
        assert!(within_reset((30, 0), (0, 0)));
        assert!(!within_reset((22, 22), (0, 0)), "about 31 px diagonally");
        assert!(within_reset((-21, -21), (0, 0)), "about 29.7 px diagonally");
    }

    #[test]
    fn cooldown_counts_down_per_axis() {
        let t0 = Instant::now();
        let mut cooldowns = MouseWorkspaceCooldowns::default();
        assert_eq!(
            cooldowns.remaining(MouseWorkspaceAxis::Horizontal, t0),
            Duration::ZERO
        );
        cooldowns.record(MouseWorkspaceAxis::Horizontal, t0);
        assert_eq!(
            cooldowns.remaining(
                MouseWorkspaceAxis::Horizontal,
                t0 + Duration::from_millis(100)
            ),
            Duration::from_millis(250)
        );
        assert_eq!(
            cooldowns.remaining(MouseWorkspaceAxis::Vertical, t0),
            Duration::ZERO
        );
    }

    #[test]
    fn arrival_keeps_the_pointer_inside_the_inset_band() {
        let (x, _) = arrival_point(1919, 500, SCREEN, DragEdge::Right, 300);
        assert_eq!(x, DRAG_EDGE_INSET_PX);
        let (x, _) = arrival_point(0, 500, SCREEN, DragEdge::Left, 300);
        assert_eq!(x, 1919 - DRAG_EDGE_INSET_PX);
    }

    /// Two monitors side by side, top-aligned: eDP-1 1536x864 at the origin and HDMI-A-1 1360x768
    /// to its right. The layout's bounding box is 2896x864, so its bottom is lower than HDMI's.
    const EDP: Area = Area::new(0, 0, 1536, 864);
    const HDMI: Area = Area::new(1536, 0, 1360, 768);

    fn two_monitors(x: i32, y: i32, count: usize) -> Option<DragEdge> {
        neighbour_edge_in_layout(x, y, [EDP, HDMI], 0, count)
    }

    #[test]
    fn shorter_monitor_bottom_switches_desktop_at_its_own_bottom_row() {
        // Four desktops: desktop 0 has the row below at desktop 2.
        assert_eq!(two_monitors(2000, 767, 4), Some(DragEdge::Bottom));
        assert_eq!(two_monitors(2000, 763, 4), Some(DragEdge::Bottom));
        assert_eq!(two_monitors(2000, 762, 4), None);
        assert_eq!(two_monitors(2000, 0, 4), Some(DragEdge::Top));
    }

    #[test]
    fn taller_monitor_bottom_switches_desktop_and_seam_is_never_an_edge() {
        assert_eq!(two_monitors(100, 863, 4), Some(DragEdge::Bottom));
        assert_eq!(two_monitors(100, 0, 4), Some(DragEdge::Top));
        // Seam: HDMI continues past eDP's right side above y = 768, so no edge there.
        assert_eq!(two_monitors(1535, 300, 4), None);
        // Below HDMI's bottom, eDP's right side borders nothing and switches desktop.
        assert_eq!(two_monitors(1535, 800, 4), Some(DragEdge::Right));
        assert_eq!(two_monitors(2895, 300, 4), Some(DragEdge::Right));
    }

    #[test]
    fn dead_space_below_the_shorter_monitor_is_not_an_output() {
        assert_eq!(two_monitors(2000, 800, 4), None);
        // A single desktop has no row below, so the bottom edge holds nothing.
        assert_eq!(two_monitors(2000, 767, 1), None);
    }

    #[test]
    fn a_degenerate_area_keeps_the_pointer_instead_of_panicking() {
        let flat = Area::new(0, 0, 1920, 0);
        let narrow = Area::new(0, 0, 0, 1080);
        for side in [
            DragEdge::Top,
            DragEdge::Bottom,
            DragEdge::Left,
            DragEdge::Right,
        ] {
            assert_eq!(arrival_point(5, 500, flat, side, 200), (5, 500));
            assert_eq!(arrival_point(5, 500, narrow, side, 200), (5, 500));
        }
    }

    #[test]
    fn arrival_from_the_shorter_monitor_bottom_lands_on_its_top_inset() {
        assert_eq!(
            arrival_point(2000, 767, HDMI, DragEdge::Bottom, 200),
            (2000, DRAG_EDGE_INSET_PX)
        );
    }

    #[test]
    fn far_edge_arrival_lands_inside_the_far_outer_edge_for_each_side() {
        let layout = [Area::new(0, 0, 1000, 800), Area::new(1000, 0, 800, 500)];
        // Row 300 spans both monitors, so the far right is the short monitor's right edge.
        assert_eq!(
            far_edge_arrival(DragEdge::Left, (0, 300), layout),
            (1800 - 1 - 2, 300)
        );
        // Row 600 is only on the tall monitor.
        assert_eq!(
            far_edge_arrival(DragEdge::Left, (0, 600), layout),
            (1000 - 1 - 2, 600)
        );
        assert_eq!(
            far_edge_arrival(DragEdge::Right, (1799, 300), layout),
            (2, 300)
        );
        assert_eq!(
            far_edge_arrival(DragEdge::Top, (500, 0), layout),
            (500, 800 - 1 - 2)
        );
        assert_eq!(
            far_edge_arrival(DragEdge::Bottom, (500, 799), layout),
            (500, 2)
        );
    }

    #[test]
    fn far_edge_arrival_from_a_shorter_monitor_bottom_lands_on_its_column_top() {
        // Crossing down from the short monitor's bottom row (y 499) lands at the top of the column
        // that holds the pointer, 2 px in, keeping x.
        let tall = Area::new(0, 0, 1000, 800);
        let short = Area::new(1000, 0, 800, 500);
        assert_eq!(
            far_edge_arrival(DragEdge::Bottom, (1200, 499), [tall, short]),
            (1200, 2)
        );
    }
}
