use std::cell::RefCell;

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
}

// A desktop may span outputs; do not suspend it while any part remains visible.
fn covered(desktop: Rect, outputs: &[Rect]) -> bool {
    if desktop.w <= 0 || desktop.h <= 0 {
        return false;
    }
    let mut remaining = vec![desktop];
    for output in outputs {
        let mut next = Vec::new();
        for rect in remaining {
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
        remaining = next;
    }
    remaining.is_empty()
}

pub(super) fn update(state: &State) {
    let outputs = if state.pointer_layout.is_empty() {
        vec![state.output_rect_on(&state.output.name())]
    } else {
        state.pointer_layout.clone()
    };
    let current = state.model.current_workspace();
    let covered_outputs: Vec<_> = outputs
        .into_iter()
        .filter(|output| {
            state.model.managed().iter().any(|window| {
                !window.minimized
                    && window.workspace == current
                    && window.mode == Mode::Fullscreen
                    && super::rect_covers_output(window.rect, *output)
                    && state.window_wl_surface(window.id).is_some()
            })
        })
        .collect();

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
            let desktop = match index {
                Some(index) => &mut cache[index],
                None => {
                    cache.push(Desktop {
                        surface: entry.surface.clone(),
                        hidden: false,
                        was_minimized: entry.surface.is_minimized(),
                    });
                    cache.last_mut().unwrap()
                }
            };
            if desktop.hidden != hidden {
                if entry
                    .surface
                    .set_suspended(hidden || desktop.was_minimized)
                    .is_ok()
                {
                    desktop.hidden = hidden;
                }
            }
        }
    });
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
