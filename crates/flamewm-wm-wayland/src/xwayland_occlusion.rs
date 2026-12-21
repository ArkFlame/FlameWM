use std::cell::{Cell, RefCell};

use smithay::xwayland::X11Surface;

use crate::model::{Mode, Rect};
use crate::state::State;
use crate::xwayland::Kind;

struct Desktop {
    surface: X11Surface,
    hidden: bool,
    was_minimized: bool,
}

thread_local! {
    static DESKTOPS: RefCell<Vec<Desktop>> = const { RefCell::new(Vec::new()) };
    /// Rects of fullscreen windows on the current workspace, rebuilt per call. Reused buffer.
    static FULLSCREEN: Cell<Vec<Rect>> = const { Cell::new(Vec::new()) };
    /// Outputs fully covered by a `FULLSCREEN` rect, rebuilt per call. Reused buffer.
    static COVERED: Cell<Vec<Rect>> = const { Cell::new(Vec::new()) };
}

// A desktop may span outputs; do not suspend it while any part remains visible.
fn covered(desktop: Rect, outputs: &[Rect]) -> bool {
    if desktop.w <= 0 || desktop.h <= 0 {
        return false;
    }
    if outputs.is_empty() {
        return false;
    }
    // One output containing the whole desktop covers it: the split below would reduce to nothing.
    // Checking first keeps the common single-output case allocation-free.
    if outputs
        .iter()
        .any(|output| super::rect_covers_output(*output, desktop))
    {
        return true;
    }
    // With one output the check above was exhaustive: it does not cover, so nothing can.
    // Returning here keeps the split below (and its allocations) for real multi-output rows.
    if outputs.len() == 1 {
        return false;
    }
    let mut remaining = vec![desktop];
    // Two buffers swapped per output: the split allocates once instead of once per output.
    let mut next = Vec::new();
    for output in outputs {
        next.clear();
        for &rect in &remaining {
            let left = rect.x.max(output.x);
            let top = rect.y.max(output.y);
            let right = (rect.x + rect.w).min(output.x + output.w);
            let bottom = (rect.y + rect.h).min(output.y + output.h);
            if left >= right || top >= bottom {
                next.push(rect);
                continue;
            }
            for part in [
                Rect::new(rect.x, rect.y, rect.w, top - rect.y),
                Rect::new(rect.x, bottom, rect.w, rect.y + rect.h - bottom),
                Rect::new(rect.x, top, left - rect.x, bottom - top),
                Rect::new(right, top, rect.x + rect.w - right, bottom - top),
            ] {
                if part.w > 0 && part.h > 0 {
                    next.push(part);
                }
            }
        }
        std::mem::swap(&mut remaining, &mut next);
    }
    remaining.is_empty()
}

pub(super) fn update(state: &State) {
    let has_desktop = state
        .unmanaged
        .iter()
        .any(|entry| entry.kind == Kind::Desktop);
    if !has_desktop
        && DESKTOPS.with(|cache| cache.borrow().is_empty())
        && FULLSCREEN.with(|cell| {
            let buffer = cell.take();
            let empty = buffer.is_empty();
            cell.set(buffer);
            empty
        })
        && COVERED.with(|cell| {
            let buffer = cell.take();
            let empty = buffer.is_empty();
            cell.set(buffer);
            empty
        })
    {
        return;
    }
    let current = state.model.current_workspace();
    // Scan the managed stack once (it was rescanned per output), into a reused buffer.
    let mut fullscreen = FULLSCREEN.take();
    fullscreen.clear();
    fullscreen.extend(
        state
            .model
            .managed()
            .iter()
            .filter(|window| {
                !window.minimized
                    && window.workspace == current
                    && window.mode == Mode::Fullscreen
                    && state.window_wl_surface(window.id).is_some()
            })
            .map(|window| window.rect),
    );
    let single;
    let outputs: &[Rect] = if state.pointer_layout.is_empty() {
        single = [state.output_rect_of_handle(&state.output)];
        &single
    } else {
        &state.pointer_layout
    };
    let mut covered_outputs = COVERED.take();
    covered_outputs.clear();
    covered_outputs.extend(outputs.iter().copied().filter(|output| {
        fullscreen
            .iter()
            .any(|rect| super::rect_covers_output(*rect, *output))
    }));

    DESKTOPS.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.retain(|desktop| {
            let alive = desktop.surface.alive();
            let present = alive
                && state.unmanaged.iter().any(|entry| {
                    entry.kind == Kind::Desktop
                        && entry.surface.window_id() == desktop.surface.window_id()
                });
            if alive && !present && desktop.hidden && !desktop.was_minimized {
                let _ = desktop.surface.set_suspended(false);
            }
            present
        });
        for entry in state
            .unmanaged
            .iter()
            .filter(|entry| entry.kind == Kind::Desktop)
        {
            let geometry = entry.placed_geometry();
            let rect = Rect::new(
                geometry.loc.x,
                geometry.loc.y,
                geometry.size.w,
                geometry.size.h,
            );
            let hidden = covered(rect, &covered_outputs);
            let index = cache
                .iter()
                .position(|desktop| desktop.surface.window_id() == entry.surface.window_id());
            let index = match index {
                Some(index) => index,
                None => {
                    cache.push(Desktop {
                        surface: entry.surface.clone(),
                        hidden: false,
                        was_minimized: entry.surface.is_minimized(),
                    });
                    // Just pushed: the last index is valid.
                    cache.len() - 1
                }
            };
            let desktop = &mut cache[index];
            if desktop.hidden != hidden
                && entry
                    .surface
                    .set_suspended(hidden || desktop.was_minimized)
                    .is_ok()
            {
                desktop.hidden = hidden;
            }
        }
    });
    FULLSCREEN.set(fullscreen);
    COVERED.set(covered_outputs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fully_covered_desktops_are_hidden() {
        let desktop = Rect::new(0, 0, 200, 100);
        let left = Rect::new(0, 0, 100, 100);
        let right = Rect::new(100, 0, 100, 100);
        assert!(!covered(desktop, &[]));
        assert!(!covered(desktop, &[left]));
        assert!(covered(desktop, &[left, right]));
        assert!(!covered(Rect::new(0, 0, 0, 0), &[left]));
    }
}
