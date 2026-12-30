//! Uniform-grid spatial index for [`WindowModel::hit`].
//!
//! The area covered by the visible windows is cut into cells, and each cell lists, topmost first,
//! the windows whose reach touches it. A lookup runs the same per-window classification as the
//! full stack walk, over that list only. The index is rebuilt only after [`REBUILD_AFTER`] lookups on an unchanged model, so its cost is
//! paid back and a stack that keeps changing never pays it.

use super::{RESIZE_OUTSIDE, WindowModel};

/// Below this stack size the plain walk is as cheap as a lookup.
const MIN_WINDOWS: usize = 8;
/// Walks of an unchanged model before building; a rebuild costs about this many walks.
const REBUILD_AFTER: u8 = 16;
/// Preferred cell edge in logical pixels.
const CELL: i64 = 128;
/// Cells per axis; larger layouts get larger cells.
const MAX_CELLS: i64 = 64;

#[derive(Debug, Default)]
pub(super) struct HitIndex {
    state: State,
    x0: i64,
    y0: i64,
    cell_w: i64,
    cell_h: i64,
    cols: i64,
    rows: i64,
    /// Row-major stack positions per cell; kept across rebuilds to reuse the allocations.
    cells: Vec<Vec<u32>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The model is unsettled: this many lookups walked it since its last change.
    Walked(u8),
    Ready,
}

impl Default for State {
    fn default() -> Self {
        Self::Walked(0)
    }
}

impl HitIndex {
    pub(super) fn invalidate(&mut self) {
        self.state = State::Walked(0);
    }

    /// True when [`Self::candidates`] may answer for `model`; false asks for the stack walk.
    pub(super) fn prepare(&mut self, model: &WindowModel) -> bool {
        match self.state {
            State::Ready => true,
            State::Walked(walks) if walks >= REBUILD_AFTER => {
                self.rebuild(model);
                self.state = State::Ready;
                true
            }
            State::Walked(walks) => {
                if model.windows.len() >= MIN_WINDOWS {
                    self.state = State::Walked(walks + 1);
                }
                false
            }
        }
    }

    /// Stack positions, topmost first, of every window that can answer at the point.
    pub(super) fn candidates(&self, px: f64, py: f64) -> &[u32] {
        // Every window edge is an integer, so the floored point classifies into the same cell.
        // NaN casts to 0 and then fails every containment test, as in the stack walk.
        let dx = (px.floor() as i64).saturating_sub(self.x0);
        let dy = (py.floor() as i64).saturating_sub(self.y0);
        if dx < 0 || dy < 0 {
            return &[];
        }
        let (col, row) = (dx / self.cell_w, dy / self.cell_h);
        if col >= self.cols || row >= self.rows {
            return &[];
        }
        &self.cells[(row * self.cols + col) as usize]
    }

    fn rebuild(&mut self, model: &WindowModel) {
        let visible = || {
            model
                .windows
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, w)| w.workspace == model.current && !w.minimized)
                .map(|(at, w)| {
                    // A superset of everything the window can answer: the frame plus the outside
                    // ring of a frame-less window and the outside handle reach.
                    let frame = w.frame();
                    let grow = i64::from(model.grips_for_rect(w.rect).band.max(RESIZE_OUTSIDE));
                    let (x, y) = (i64::from(frame.x), i64::from(frame.y));
                    let bounds = [
                        x - grow,
                        y - grow,
                        x + i64::from(frame.w) + grow,
                        y + i64::from(frame.h) + grow,
                    ];
                    (at as u32, bounds)
                })
        };
        let [mut x0, mut y0, mut x1, mut y1] = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        for (_, [left, top, right, bottom]) in visible() {
            x0 = x0.min(left);
            y0 = y0.min(top);
            x1 = x1.max(right);
            y1 = y1.max(bottom);
        }
        let (width, height) = (x1.saturating_sub(x0).max(0), y1.saturating_sub(y0).max(0));
        (self.x0, self.y0) = (x0, y0);
        self.cell_w = CELL.max((width + MAX_CELLS - 1) / MAX_CELLS);
        self.cell_h = CELL.max((height + MAX_CELLS - 1) / MAX_CELLS);
        self.cols = (width + self.cell_w - 1) / self.cell_w;
        self.rows = (height + self.cell_h - 1) / self.cell_h;
        self.cells.iter_mut().for_each(Vec::clear);
        self.cells
            .resize_with((self.cols * self.rows) as usize, Vec::new);
        for (at, [left, top, right, bottom]) in visible() {
            if right <= left || bottom <= top {
                continue;
            }
            for row in (top - y0) / self.cell_h..=(bottom - 1 - y0) / self.cell_h {
                for col in (left - x0) / self.cell_w..=(right - 1 - x0) / self.cell_w {
                    self.cells[(row * self.cols + col) as usize].push(at);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Rect, WindowModel};

    struct Rng(u64);

    impl Rng {
        fn next(&mut self, bound: i32) -> i32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((self.0 >> 33) % bound as u64) as i32
        }

        fn rect(&mut self) -> Rect {
            Rect::new(
                self.next(2400) - 400,
                self.next(1400) - 200,
                self.next(700) + 1,
                self.next(500) + 1,
            )
        }
    }

    #[test]
    fn indexed_hits_equal_the_stack_walk_across_random_mutations_and_paths() {
        let mut rng = Rng(7);
        let mut model = WindowModel::new(2);
        model.configure(true, 0);
        for id in 1..=60 {
            let rect = rng.rect();
            let workspace = rng.next(2) as usize;
            model.add(id, rect, workspace);
        }
        for round in 0..200 {
            let id = 1 + rng.next(60) as u64;
            match round % 8 {
                0 => model.raise(id),
                1 => model.set_rect(id, rng.rect()),
                2 => model.minimize(id),
                3 => model.restore(id),
                4 => {
                    model.set_client_side(id, rng.next(2) == 0);
                }
                5 => {
                    model.switch_workspace(rng.next(2) as usize);
                }
                6 => model.toggle_maximize(id, Rect::new(0, 0, 1920, 1080)),
                _ => model
                    .get_mut(id)
                    .into_iter()
                    .for_each(|w| w.rect = Rect::new(5, 40, 300, 200)),
            }
            // A path with fractional steps, plus the exact edges of one window.
            let (mut x, mut y) = (
                f64::from(rng.next(2000) - 200),
                f64::from(rng.next(1100) - 100),
            );
            let mut points: Vec<(f64, f64)> = (0..60)
                .map(|_| {
                    x += f64::from(rng.next(41) - 10) * 1.3;
                    y += f64::from(rng.next(41) - 20) * 0.7;
                    (x, y)
                })
                .collect();
            if let Some(frame) = model.get(id).map(super::super::Managed::frame) {
                for px in [frame.x, frame.x + frame.w] {
                    for py in [frame.y, frame.y + frame.h] {
                        for nudge in [-0.25, 0.0, 0.25] {
                            points.push((f64::from(px) + nudge, f64::from(py) + nudge));
                        }
                    }
                }
            }
            for (px, py) in points {
                assert_eq!(
                    model.hit(px, py),
                    model.hit_linear(px, py),
                    "round {round} at ({px}, {py})"
                );
            }
        }
    }
}
