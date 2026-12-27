//! Pointer-only desktop switching at an outer screen edge, shared by the X11 and Wayland WMs: the
//! `KWin` `ScreenEdges` behaviour for desktop switching without a window grab (KDE `src/screenedge.cpp`:
//! `Edge::check`, `canActivate`, `switchDesktop`, `pushCursorBack`). A push onto an edge is pushed back
//! one pixel. It switches only when the pointer keeps pushing for `delay_ms` from the first push, within
//! [`RESET_PX`] of it. A switch arms a cooldown on that side and warps the pointer [`OFFSET_PX`] inside
//! the opposite outer edge, keeping the other coordinate. Each push restarts from the pushed-back point,
//! so no timer is needed: a pointer that stops is off the edge and waits for the next motion.
//!
//! Only outer edges count (see [`crate::desktop_edge::neighbour_edge_in_layout`]), so a monitor seam
//! never switches. Horizontal moves never wrap, as `KWin`'s `NavigationWrapping` default. A dock or
//! taskbar that auto-hides on one side reveals there, so that side never switches.

use flamewm_api::settings::{SettingValue, SettingsSnapshot, setting_bool};
use flamewm_api::workspace::grid_position;

use crate::desktop_edge::{Area, DragEdge, continues_past, grid_target, output_at};

/// `KWin` `ElectricBorderDelay` default: how long a push must last before the switch.
pub const DEFAULT_DELAY_MS: u64 = 75;
/// Upper bound for `desktopEdge.delayMs`.
pub const MAX_DELAY_MS: u64 = 1000;
/// `KWin` `ElectricBorderCooldown` default; the re-arm window is `max(delay + 50, cooldown)`.
pub const COOLDOWN_MS: u64 = 350;
/// `KWin` `ElectricBorderPushbackPixels` default: how far a push is pushed back off the edge.
pub const PUSHBACK_PX: i32 = 1;
/// `KWin` `switchDesktop` `OFFSET`: how far inside the opposite edge the pointer lands.
pub const OFFSET_PX: i32 = 2;
/// `KWin` `DISTANCE_RESET`: a pointer that wanders farther than this from the push restarts it.
pub const RESET_PX: i32 = 30;

/// Settings the pointer-edge switch reads. `reveal` is the side an auto-hidden dock reveals on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerEdgeSettings {
    /// `desktopEdge.pointerSwitch`.
    pub enabled: bool,
    /// `desktopEdge.delayMs`.
    pub delay_ms: u64,
    pub reveal: Option<DragEdge>,
}

impl PointerEdgeSettings {
    pub const DEFAULT: Self = Self {
        enabled: true,
        delay_ms: DEFAULT_DELAY_MS,
        reveal: None,
    };

    /// Missing or ill-typed values keep the defaults; an out-of-range delay falls back to the default
    /// rather than clamping, as `edgeSnap.thresholdPx` does.
    #[must_use]
    pub fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        let delay_ms = match snapshot.values.get("desktopEdge.delayMs") {
            Some(SettingValue::Integer(value)) if (0..=MAX_DELAY_MS as i64).contains(value) => {
                *value as u64
            }
            _ => DEFAULT_DELAY_MS,
        };
        Self {
            enabled: setting_bool(snapshot, "desktopEdge.pointerSwitch", true),
            delay_ms,
            reveal: dock_reveal_edge(snapshot),
        }
    }
}

/// The side an auto-hidden Dock reveals on: `dock.enabled` and `dock.autoHide` both on. A Dock that
/// is not auto-hidden reveals nothing.
fn dock_reveal_edge(snapshot: &SettingsSnapshot) -> Option<DragEdge> {
    let on = |key: &str| matches!(snapshot.values.get(key), Some(SettingValue::Boolean(true)));
    if !on("dock.enabled") || !on("dock.autoHide") {
        return None;
    }
    Some(match snapshot.values.get("dock.position") {
        Some(SettingValue::Text(position)) => match position.as_str() {
            "top" => DragEdge::Top,
            "left" => DragEdge::Left,
            "right" => DragEdge::Right,
            _ => DragEdge::Bottom,
        },
        _ => DragEdge::Bottom,
    })
}

/// The outer side the pointer is exactly on. `KWin` triggers only on the border pixel, so this does
/// not use the drag hit band. At a corner pixel the horizontal side wins, unless it is not eligible.
#[must_use]
pub fn exact_edge_at(
    x: i32,
    y: i32,
    area: Area,
    eligible: impl Fn(DragEdge) -> bool,
) -> Option<DragEdge> {
    if x < area.x || x >= area.right() || y < area.y || y >= area.bottom() {
        return None;
    }
    let horizontal = if x == area.x && eligible(DragEdge::Left) {
        Some(DragEdge::Left)
    } else if x == area.right() - 1 && eligible(DragEdge::Right) {
        Some(DragEdge::Right)
    } else {
        None
    };
    let vertical = if y == area.y && eligible(DragEdge::Top) {
        Some(DragEdge::Top)
    } else if y == area.bottom() - 1 && eligible(DragEdge::Bottom) {
        Some(DragEdge::Bottom)
    } else {
        None
    };
    horizontal.or(vertical)
}

/// Desktop reached by crossing `side` from `current` without wrapping. Horizontal crossings stay in
/// the row; the two rows of the grid are `Top` (row 0 is up) and `Bottom` (row 1 is down).
#[must_use]
pub fn neighbour_target(current: usize, count: usize, side: DragEdge) -> Option<usize> {
    let position = grid_position(current, count)?;
    let target = grid_target(current, count, side)?;
    let valid = match side {
        DragEdge::Left => target < current,
        DragEdge::Right => target > current,
        DragEdge::Top => position.row > 0,
        DragEdge::Bottom => position.row == 0,
    };
    valid.then_some(target)
}

/// Where the pointer lands after crossing `side` at `pointer`: [`OFFSET_PX`] inside the far outer edge
/// of the outputs that hold the same row (horizontal crossings) or column (vertical crossings). The
/// other coordinate is kept. With no output on that line the pointer stays put.
#[must_use]
pub fn arrival(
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
            (far.map_or(x, |right| right - 1 - OFFSET_PX), y)
        }
        DragEdge::Right => {
            let far = outputs.filter(row).map(|area| area.x).min();
            (far.map_or(x, |left| left + OFFSET_PX), y)
        }
        DragEdge::Top => {
            let far = outputs.filter(column).map(Area::bottom).max();
            (x, far.map_or(y, |bottom| bottom - 1 - OFFSET_PX))
        }
        DragEdge::Bottom => {
            let far = outputs.filter(column).map(|area| area.y).min();
            (x, far.map_or(y, |top| top + OFFSET_PX))
        }
    }
}

/// The pointer as pushed back one pixel off `side`.
fn pushed_back(pointer: (i32, i32), side: DragEdge) -> (i32, i32) {
    let (x, y) = pointer;
    match side {
        DragEdge::Left => (x + PUSHBACK_PX, y),
        DragEdge::Right => (x - PUSHBACK_PX, y),
        DragEdge::Top => (x, y + PUSHBACK_PX),
        DragEdge::Bottom => (x, y - PUSHBACK_PX),
    }
}

/// Whether `a` and `b` are more than [`RESET_PX`] apart in Manhattan distance.
fn far(a: (i32, i32), b: (i32, i32)) -> bool {
    let dx = i64::from(a.0) - i64::from(b.0);
    let dy = i64::from(a.1) - i64::from(b.1);
    dx.abs() + dy.abs() > i64::from(RESET_PX)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SideState {
    /// First push of the current attempt (`KWin` `m_lastReset`), in ms.
    reset_at: Option<u64>,
    /// Last switch on this side (`KWin` `m_lastTrigger`), in ms.
    last_trigger: Option<u64>,
    /// Pointer where the last push was pushed back (`KWin` `m_triggeredPoint`).
    attempt: Option<(i32, i32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEdgeAction {
    Idle,
    /// Warp the pointer to `(x, y)`; the push continues on the next motion.
    PushBack {
        x: i32,
        y: i32,
    },
    /// Switch to desktop `target`, then warp the pointer to `(x, y)`.
    Switch {
        target: usize,
        x: i32,
        y: i32,
    },
}

fn side_index(side: DragEdge) -> usize {
    match side {
        DragEdge::Left => 0,
        DragEdge::Right => 1,
        DragEdge::Top => 2,
        DragEdge::Bottom => 3,
    }
}

/// Per-side push state. Pure: the caller owns the clock and feeds one sample per pointer motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PointerEdges {
    sides: [SideState; 4],
}

impl PointerEdges {
    /// One pointer sample at `now_ms`. `outputs` is the whole layout, `pointer` is in its coordinates.
    pub fn check<I>(
        &mut self,
        now_ms: u64,
        pointer: (i32, i32),
        outputs: I,
        current: usize,
        count: usize,
        settings: PointerEdgeSettings,
    ) -> PointerEdgeAction
    where
        I: IntoIterator<Item = Area>,
        I::IntoIter: Clone,
    {
        if !settings.enabled {
            *self = Self::default();
            return PointerEdgeAction::Idle;
        }
        let outputs = outputs.into_iter();
        let (x, y) = pointer;
        let side = output_at(x, y, outputs.clone()).and_then(|area| {
            exact_edge_at(x, y, area, |side| {
                settings.reveal != Some(side)
                    && neighbour_target(current, count, side).is_some()
                    && !continues_past(x, y, area, side, outputs.clone())
            })
        });
        let Some(side) = side else {
            self.leave(pointer);
            return PointerEdgeAction::Idle;
        };
        let delay = settings.delay_ms;
        let reactivation = (delay + 50).max(COOLDOWN_MS);
        let state = &mut self.sides[side_index(side)];
        if let Some(last) = state.last_trigger
            && now_ms.saturating_sub(last) < reactivation - delay
        {
            // Still cooling down: the pointer must rest off the edge for the whole window to re-arm.
            state.last_trigger = Some(now_ms);
            return PointerEdgeAction::Idle;
        }
        let Some(first) = state.reset_at else {
            state.reset_at = Some(now_ms);
            return push_back(state, pointer, side);
        };
        if now_ms.saturating_sub(first) > reactivation {
            state.reset_at = Some(now_ms);
            return push_back(state, pointer, side);
        }
        let held = now_ms.saturating_sub(first) >= delay;
        let near = state.attempt.is_some_and(|at| !far(at, pointer));
        if !(held && near) {
            return push_back(state, pointer, side);
        }
        state.last_trigger = Some(now_ms);
        state.reset_at = None;
        state.attempt = Some(pointer);
        let Some(target) = neighbour_target(current, count, side) else {
            return PointerEdgeAction::Idle;
        };
        let (x, y) = arrival(side, pointer, outputs);
        PointerEdgeAction::Switch { target, x, y }
    }

    /// A pointer off every triggering edge ends an attempt once it has moved away.
    fn leave(&mut self, pointer: (i32, i32)) {
        for state in &mut self.sides {
            if state.attempt.is_some_and(|at| far(at, pointer)) {
                state.reset_at = None;
            }
        }
    }
}

fn push_back(state: &mut SideState, pointer: (i32, i32), side: DragEdge) -> PointerEdgeAction {
    state.attempt = Some(pointer);
    let (x, y) = pushed_back(pointer, side);
    PointerEdgeAction::PushBack { x, y }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const OUTPUT: Area = Area::new(0, 0, 1000, 800);
    const ON: PointerEdgeSettings = PointerEdgeSettings {
        enabled: true,
        delay_ms: 75,
        reveal: None,
    };

    fn snapshot(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let values: BTreeMap<_, _> = entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values = values;
        snapshot
    }

    /// Four desktops in a 2x2 grid: 0 1 / 2 3. Desktop 1 has a neighbour on the left and below.
    fn check(
        edges: &mut PointerEdges,
        now: u64,
        pointer: (i32, i32),
        settings: PointerEdgeSettings,
    ) -> PointerEdgeAction {
        edges.check(now, pointer, [OUTPUT], 1, 4, settings)
    }

    #[test]
    fn defaults_match_kwin_and_settings_read_them() {
        assert_eq!(DEFAULT_DELAY_MS, 75);
        assert_eq!(COOLDOWN_MS, 350);
        assert_eq!(PUSHBACK_PX, 1);
        assert_eq!(OFFSET_PX, 2);
        assert_eq!(RESET_PX, 30);
        let defaults = PointerEdgeSettings::from_snapshot(&snapshot(&[]));
        assert_eq!(defaults, PointerEdgeSettings::DEFAULT);
        let tuned = PointerEdgeSettings::from_snapshot(&snapshot(&[
            ("desktopEdge.pointerSwitch", SettingValue::Boolean(false)),
            ("desktopEdge.delayMs", SettingValue::Integer(200)),
        ]));
        assert!(!tuned.enabled);
        assert_eq!(tuned.delay_ms, 200);
        let out_of_range = PointerEdgeSettings::from_snapshot(&snapshot(&[(
            "desktopEdge.delayMs",
            SettingValue::Integer(5000),
        )]));
        assert_eq!(out_of_range.delay_ms, DEFAULT_DELAY_MS);
    }

    #[test]
    fn reveal_edge_follows_an_auto_hidden_dock_only() {
        let hidden = snapshot(&[
            ("dock.enabled", SettingValue::Boolean(true)),
            ("dock.autoHide", SettingValue::Boolean(true)),
            ("dock.position", SettingValue::Text("left".to_owned())),
        ]);
        assert_eq!(
            PointerEdgeSettings::from_snapshot(&hidden).reveal,
            Some(DragEdge::Left)
        );
        let shown = snapshot(&[
            ("dock.enabled", SettingValue::Boolean(true)),
            ("dock.autoHide", SettingValue::Boolean(false)),
            ("dock.position", SettingValue::Text("left".to_owned())),
        ]);
        assert_eq!(PointerEdgeSettings::from_snapshot(&shown).reveal, None);
    }

    #[test]
    fn first_push_is_pushed_back_and_the_switch_waits_for_the_delay() {
        let mut edges = PointerEdges::default();
        assert_eq!(
            check(&mut edges, 0, (0, 400), ON),
            PointerEdgeAction::PushBack { x: 1, y: 400 }
        );
        // Still pushing, but 74 ms after the first push: not yet.
        assert_eq!(
            check(&mut edges, 74, (0, 400), ON),
            PointerEdgeAction::PushBack { x: 1, y: 400 }
        );
        // 75 ms held: switch to the left neighbour (desktop 0) and land 2 px inside the right edge.
        assert_eq!(
            check(&mut edges, 75, (0, 400), ON),
            PointerEdgeAction::Switch {
                target: 0,
                x: 1000 - 1 - OFFSET_PX,
                y: 400
            }
        );
    }

    #[test]
    fn pointer_that_wanders_along_the_edge_is_pushed_back_from_its_new_point() {
        let mut edges = PointerEdges::default();
        check(&mut edges, 0, (0, 400), ON);
        // 31 px along the edge is beyond RESET_PX from the first push: pushed back from here, and the
        // clock keeps running (`KWin` only restarts the clock when the pointer leaves the edge).
        assert_eq!(
            check(&mut edges, 80, (0, 431), ON),
            PointerEdgeAction::PushBack { x: 1, y: 431 }
        );
        // Held from the first push for 100 ms and within RESET_PX of the last push: switches.
        assert_eq!(
            check(&mut edges, 100, (0, 431), ON),
            PointerEdgeAction::Switch {
                target: 0,
                x: 997,
                y: 431
            }
        );
    }

    #[test]
    fn cooldown_blocks_a_second_switch_until_the_window_is_quiet() {
        let mut edges = PointerEdges::default();
        check(&mut edges, 0, (0, 400), ON);
        assert!(matches!(
            check(&mut edges, 75, (0, 400), ON),
            PointerEdgeAction::Switch { .. }
        ));
        // Re-arm window: max(75 + 50, 350) - 75 = 275 ms after the last trigger. Touching the edge
        // inside it refreshes the stamp and does not even push back.
        assert_eq!(
            check(&mut edges, 200, (0, 400), ON),
            PointerEdgeAction::Idle
        );
        // 275 ms after the refresh at 200 the cooldown has passed: a fresh push starts.
        assert_eq!(
            check(&mut edges, 480, (0, 400), ON),
            PointerEdgeAction::PushBack { x: 1, y: 400 }
        );
        // The push then has to be held for the delay again.
        assert!(matches!(
            check(&mut edges, 560, (0, 400), ON),
            PointerEdgeAction::Switch { target: 0, .. }
        ));
    }

    #[test]
    fn no_neighbour_means_no_push_and_no_wrap() {
        let mut edges = PointerEdges::default();
        // Desktop 0 has no neighbour to the left (it would wrap to 1) nor above.
        for now in [0, 80, 200] {
            assert_eq!(
                edges.check(now, (0, 400), [OUTPUT], 0, 4, ON),
                PointerEdgeAction::Idle
            );
        }
        assert_eq!(neighbour_target(0, 4, DragEdge::Left), None);
        assert_eq!(neighbour_target(0, 4, DragEdge::Top), None);
        assert_eq!(neighbour_target(1, 4, DragEdge::Right), None);
        assert_eq!(neighbour_target(1, 4, DragEdge::Bottom), Some(3));
        assert_eq!(neighbour_target(3, 4, DragEdge::Top), Some(1));
    }

    #[test]
    fn disabled_setting_never_pushes_or_switches() {
        let mut edges = PointerEdges::default();
        let off = PointerEdgeSettings {
            enabled: false,
            ..ON
        };
        for now in [0, 100, 300] {
            assert_eq!(
                check(&mut edges, now, (0, 400), off),
                PointerEdgeAction::Idle
            );
        }
    }

    #[test]
    fn a_monitor_seam_is_never_an_edge() {
        let left = Area::new(0, 0, 1000, 800);
        let right = Area::new(1000, 0, 1000, 800);
        let mut edges = PointerEdges::default();
        // Pointer on the left monitor's right column, where the right monitor continues.
        for now in [0, 100, 200] {
            assert_eq!(
                edges.check(now, (999, 400), [left, right], 1, 4, ON),
                PointerEdgeAction::Idle
            );
        }
    }

    #[test]
    fn shorter_monitor_bottom_is_an_outer_edge_and_lands_on_its_own_row() {
        let tall = Area::new(0, 0, 1000, 800);
        let short = Area::new(1000, 0, 800, 500);
        // Pointer at the bottom row of the short monitor. Nothing continues below it. Desktop 0 has
        // the row below it (desktop 2), so Bottom is reachable from there.
        let mut edges = PointerEdges::default();
        assert_eq!(
            edges.check(0, (1200, 499), [tall, short], 0, 4, ON),
            PointerEdgeAction::PushBack { x: 1200, y: 498 }
        );
        // Moving down (Bottom) from desktop 0 lands at the top, 2 px in, keeping x.
        assert_eq!(
            arrival(DragEdge::Bottom, (1200, 499), [tall, short]),
            (1200, 2)
        );
    }

    #[test]
    fn arrival_lands_inside_the_far_outer_edge_for_each_side() {
        let layout = [Area::new(0, 0, 1000, 800), Area::new(1000, 0, 800, 500)];
        // Row 300 spans both monitors, so the far right is the short monitor's right edge.
        assert_eq!(
            arrival(DragEdge::Left, (0, 300), layout),
            (1800 - 1 - 2, 300)
        );
        // Row 600 is only on the tall monitor.
        assert_eq!(
            arrival(DragEdge::Left, (0, 600), layout),
            (1000 - 1 - 2, 600)
        );
        assert_eq!(arrival(DragEdge::Right, (1799, 300), layout), (2, 300));
        assert_eq!(arrival(DragEdge::Top, (500, 0), layout), (500, 800 - 1 - 2));
        assert_eq!(arrival(DragEdge::Bottom, (500, 799), layout), (500, 2));
    }

    #[test]
    fn a_corner_pixel_prefers_the_horizontal_side_then_the_vertical_one() {
        let area = Area::new(0, 0, 1000, 800);
        assert_eq!(exact_edge_at(0, 0, area, |_| true), Some(DragEdge::Left));
        assert_eq!(
            exact_edge_at(0, 0, area, |side| side != DragEdge::Left),
            Some(DragEdge::Top)
        );
        assert_eq!(exact_edge_at(1, 1, area, |_| true), None);
    }

    #[test]
    fn warp_lands_outside_the_edge_so_the_next_sample_does_not_retrigger() {
        let (x, _) = arrival(DragEdge::Right, (999, 10), [OUTPUT]);
        assert_ne!(x, 999);
        let landed = PointerEdges::default().check(0, (x, 10), [OUTPUT], 0, 4, ON);
        assert_eq!(landed, PointerEdgeAction::Idle);
    }

    #[test]
    fn exact_edge_is_the_border_pixel_only() {
        let area = Area::new(0, 0, 1000, 800);
        assert_eq!(exact_edge_at(2, 400, area, |_| true), None);
        assert_eq!(
            exact_edge_at(999, 400, area, |_| true),
            Some(DragEdge::Right)
        );
        assert_eq!(
            exact_edge_at(500, 799, area, |_| true),
            Some(DragEdge::Bottom)
        );
    }
}
