//! Pure placement and teardown ordering for xdg toplevels that name a parent
//! (`xdg_toplevel.set_parent`).
//!
//! This module has no Smithay or compositor dependency: it is geometry plus edge traversal, so
//! both crate roots can compile it and the tests run without a seat, a GPU or a running session.
//! The handler reads the parent off the surface and converts to/from `model::Rect` at its boundary.

use flamewm_api::Rect;

/// Frame of `w` x `h` centred over `parent`, kept inside `work`.
///
/// A frame larger than the work area anchors to its top-left edge so its controls stay reachable.
/// This mirrors the X11 transient placement, so both backends agree on where a dialog lands.
#[must_use]
pub fn center_over_parent(parent: Rect, w: i32, h: i32, work: Rect) -> Rect {
    let x = parent.x.saturating_add(parent.width.saturating_sub(w) / 2);
    let y = parent.y.saturating_add(parent.height.saturating_sub(h) / 2);
    let x = x.clamp(
        work.x,
        work.x.saturating_add(work.width.saturating_sub(w).max(0)),
    );
    let y = y.clamp(
        work.y,
        work.y.saturating_add(work.height.saturating_sub(h).max(0)),
    );
    Rect::new(x, y, w, h)
}

/// Ids to close when `root` goes away, deepest descendants first: a dialog never outlives the
/// window that owns it. `edges` holds `(child, parent)` window-id pairs recorded when the client
/// called `set_parent`. `root` itself is not returned; stale and cyclic edges are ignored.
#[must_use]
pub fn descendant_close_order(root: u64, edges: &[(u64, u64)]) -> Vec<u64> {
    use std::collections::{HashMap, HashSet};

    // One pass: parent -> children, in the order the edges were recorded.
    let mut children: HashMap<u64, Vec<u64>> = HashMap::with_capacity(edges.len());
    for &(child, parent) in edges {
        children.entry(parent).or_default().push(child);
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // A cycle back to the root must not re-add the window already being destroyed.
    seen.insert(root);
    // Explicit stack of (window, next child index): iterative post-order, so a deep
    // parent chain cannot overflow the compositor thread's stack. Child order is
    // still the deterministic edge order recorded above.
    let mut stack = vec![(root, 0usize)];
    while let Some(&(id, next)) = stack.last() {
        let kids: &[u64] = children.get(&id).map(Vec::as_slice).unwrap_or_default();
        if next < kids.len() {
            let child = kids[next];
            // `stack` is non-empty: `last()` above returned an entry.
            if let Some(top) = stack.last_mut() {
                top.1 += 1;
            }
            if seen.insert(child) {
                stack.push((child, 0));
            }
        } else {
            stack.pop();
            if id != root {
                out.push(id);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0, 40, 1600, 860);

    #[test]
    fn dialog_is_centered_over_parent() {
        let parent = Rect::new(400, 300, 400, 300);
        assert_eq!(
            center_over_parent(parent, 200, 100, WORK),
            Rect::new(500, 400, 200, 100)
        );
    }

    #[test]
    fn dialog_is_clamped_into_work_area() {
        // Centred would be (-50, -25): pinned to the work-area origin.
        let top_left = Rect::new(0, 0, 100, 100);
        assert_eq!(
            center_over_parent(top_left, 200, 150, WORK),
            Rect::new(0, 40, 200, 150)
        );
        // Centred would be (1400, 750): pinned to the work-area far edge.
        let bottom_right = Rect::new(1500, 800, 100, 100);
        assert_eq!(
            center_over_parent(bottom_right, 300, 200, WORK),
            Rect::new(1300, 700, 300, 200)
        );
    }

    #[test]
    fn oversized_dialog_anchors_to_work_area_origin() {
        let parent = Rect::new(100, 100, 50, 50);
        assert_eq!(
            center_over_parent(parent, 2000, 1000, WORK),
            Rect::new(0, 40, 2000, 1000)
        );
    }

    #[test]
    fn close_order_is_deepest_first() {
        // 1 -> 2 -> 3 chain, plus sibling 4 under 1; 9 belongs to an unrelated parent 8.
        let edges = [(2, 1), (3, 2), (4, 1), (9, 8)];
        assert_eq!(descendant_close_order(1, &edges), vec![3, 2, 4]);
    }

    #[test]
    fn close_order_ignores_cycles_and_unknown_roots() {
        let edges = [(2, 1), (1, 2)];
        assert_eq!(descendant_close_order(1, &edges), vec![2]);
        assert_eq!(descendant_close_order(7, &edges).len(), 0);
    }

    #[test]
    fn deep_chain_uses_no_recursion_and_keeps_close_order() {
        // 10k-deep parent chain: recursion here would overflow the thread stack.
        let edges: Vec<(u64, u64)> = (1..=10_000u64).map(|id| (id, id - 1)).collect();
        let order = descendant_close_order(0, &edges);
        assert_eq!(order, (1..=10_000u64).rev().collect::<Vec<_>>());
    }

    #[test]
    fn cycle_in_deep_chain_terminates_and_keeps_order() {
        // A cycle back into the chain must be visited once and stop traversal.
        let mut edges: Vec<(u64, u64)> = (1..=5_000u64).map(|id| (id, id - 1)).collect();
        edges.push((0, 5_000));
        let order = descendant_close_order(0, &edges);
        assert_eq!(order, (1..=5_000u64).rev().collect::<Vec<_>>());
    }
}
