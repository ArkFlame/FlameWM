//! Logical output placement policy. Coordinates are independent of DRM handles and physical pixels.
use super::Rect;
#[cfg(any(feature = "drm", test))]
use flamewm_session_core::display_layout::LayoutStore;

const MAX_SAVED_ORIGIN: i32 = 32_767;

fn edge(a: Rect, b: Rect) -> bool {
    let (ar, ab) = (
        i64::from(a.x) + i64::from(a.w),
        i64::from(a.y) + i64::from(a.h),
    );
    let (br, bb) = (
        i64::from(b.x) + i64::from(b.w),
        i64::from(b.y) + i64::from(b.h),
    );
    let horizontal = i64::from(a.x) < br && i64::from(b.x) < ar;
    let vertical = i64::from(a.y) < bb && i64::from(b.y) < ab;
    (horizontal && (ab == i64::from(b.y) || bb == i64::from(a.y)))
        || (vertical && (ar == i64::from(b.x) || br == i64::from(a.x)))
}

/// Require a single connected, nonoverlapping layout, bounded for persistence and input math.
pub(crate) fn valid_arrangement(rects: &[Rect]) -> bool {
    if rects.is_empty()
        // Normalizing the bounding box can leave its top-left corner empty
        // (for example, three outputs arranged in an L).
        || !rects.iter().any(|r| r.x == 0)
        || !rects.iter().any(|r| r.y == 0)
        || rects.iter().any(|r| {
            r.w <= 0
                || r.h <= 0
                || !(0..=MAX_SAVED_ORIGIN).contains(&r.x)
                || !(0..=MAX_SAVED_ORIGIN).contains(&r.y)
                || r.x.checked_add(r.w).is_none()
                || r.y.checked_add(r.h).is_none()
        })
    {
        return false;
    }
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            if i64::from(a.x) < i64::from(b.x) + i64::from(b.w)
                && i64::from(b.x) < i64::from(a.x) + i64::from(a.w)
                && i64::from(a.y) < i64::from(b.y) + i64::from(b.h)
                && i64::from(b.y) < i64::from(a.y) + i64::from(a.h)
            {
                return false;
            }
        }
    }
    let mut seen = vec![false; rects.len()];
    seen[0] = true;
    loop {
        let mut changed = false;
        for i in 0..rects.len() {
            if !seen[i] && (0..rects.len()).any(|j| seen[j] && edge(rects[i], rects[j])) {
                seen[i] = true;
                changed = true;
            }
        }
        if !changed {
            return seen.into_iter().all(|v| v);
        }
    }
}

/// Restore only an exact connector set, using current logical sizes. If a scale change made
/// saved origins overlap or separate, attach the outputs to their nearest previous edges.
#[cfg(any(feature = "drm", test))]
pub(crate) fn saved_arrangement(
    store: &LayoutStore,
    names: &[String],
    sizes: &[(i32, i32)],
) -> Option<Vec<Rect>> {
    if names.len() != sizes.len() || sizes.iter().any(|&(w, h)| w <= 0 || h <= 0) {
        return None;
    }
    let mut key = names.to_vec();
    key.sort();
    let saved = store
        .layouts
        .iter()
        .rev()
        .find(|layout| layout.key() == key)?;
    let rects: Vec<_> = names
        .iter()
        .zip(sizes)
        .map(|(name, &(w, h))| {
            let (x, y) = saved
                .outputs
                .iter()
                .find(|o| &o.connector == name)?
                .position?;
            Some(Rect::new(x, y, w, h))
        })
        .collect::<Option<_>>()?;
    repair_arrangement(&rects)
}

/// Normalize and reconnect the surviving outputs after a connector is removed.
pub(crate) fn repair_arrangement(wanted: &[Rect]) -> Option<Vec<Rect>> {
    if wanted.is_empty() || wanted.iter().any(|r| r.w <= 0 || r.h <= 0) {
        return None;
    }
    let x = wanted.iter().map(|r| r.x).min()?;
    let y = wanted.iter().map(|r| r.y).min()?;
    let rects: Vec<_> = wanted
        .iter()
        .map(|r| Rect::new(r.x.saturating_sub(x), r.y.saturating_sub(y), r.w, r.h))
        .collect();
    if valid_arrangement(&rects) {
        return Some(rects);
    }
    if rects
        .iter()
        .enumerate()
        .any(|(i, a)| rects[i + 1..].iter().any(|b| a.x == b.x && a.y == b.y))
    {
        return None;
    }
    attach_nearest(&rects)
}

/// Reattach stale saved origins using their intended direction and offset. Never accept overlap
/// or a disconnected layout. The caller supplies the new logical sizes, not saved pixel sizes.
fn attach_nearest(wanted: &[Rect]) -> Option<Vec<Rect>> {
    let first =
        (0..wanted.len()).min_by_key(|&i| i64::from(wanted[i].x) + i64::from(wanted[i].y))?;
    let mut placed = vec![None; wanted.len()];
    placed[first] = Some(wanted[first]);
    for _ in 1..wanted.len() {
        let mut best: Option<(i128, usize, Rect)> = None;
        for (i, target) in wanted.iter().copied().enumerate() {
            if placed[i].is_some() || target.w <= 0 || target.h <= 0 {
                continue;
            }
            for anchor in placed.iter().flatten().copied() {
                let right = anchor.x.saturating_add(anchor.w);
                let bottom = anchor.y.saturating_add(anchor.h);
                let y = target.y.clamp(
                    anchor.y.saturating_sub(target.h - 1),
                    bottom.saturating_sub(1),
                );
                let x = target.x.clamp(
                    anchor.x.saturating_sub(target.w - 1),
                    right.saturating_sub(1),
                );
                let candidates = [
                    Rect::new(right, y, target.w, target.h),
                    Rect::new(anchor.x.saturating_sub(target.w), y, target.w, target.h),
                    Rect::new(x, bottom, target.w, target.h),
                    Rect::new(x, anchor.y.saturating_sub(target.h), target.w, target.h),
                ];
                for candidate in candidates {
                    let overlaps = placed.iter().flatten().any(|other| {
                        i64::from(candidate.x) < i64::from(other.x) + i64::from(other.w)
                            && i64::from(other.x) < i64::from(candidate.x) + i64::from(candidate.w)
                            && i64::from(candidate.y) < i64::from(other.y) + i64::from(other.h)
                            && i64::from(other.y) < i64::from(candidate.y) + i64::from(candidate.h)
                    });
                    if overlaps {
                        continue;
                    }
                    let dx = i128::from(candidate.x) - i128::from(target.x);
                    let dy = i128::from(candidate.y) - i128::from(target.y);
                    let score = dx * dx + dy * dy;
                    if best
                        .as_ref()
                        .is_none_or(|(previous, _, _)| score < *previous)
                    {
                        best = Some((score, i, candidate));
                    }
                }
            }
        }
        let (_, i, rect) = best?;
        placed[i] = Some(rect);
    }
    let mut rects = placed.into_iter().collect::<Option<Vec<_>>>()?;
    let x = rects.iter().map(|r| r.x).min()?;
    let y = rects.iter().map(|r| r.y).min()?;
    for r in &mut rects {
        r.x = r.x.saturating_sub(x);
        r.y = r.y.saturating_sub(y);
    }
    valid_arrangement(&rects).then_some(rects)
}

/// Preserve shared edges when logical sizes change. If a complex layout cannot be resized without
/// overlap, fall back to a deterministic connected row ordered by the previous positions.
#[cfg(any(feature = "drm", test))]
pub(crate) fn reflow_arrangement(old: &[Rect], sizes: &[(i32, i32)]) -> Vec<Rect> {
    if old.is_empty() || old.len() != sizes.len() {
        return Vec::new();
    }
    let mut placed = vec![None; old.len()];
    placed[0] = Some(Rect::new(old[0].x, old[0].y, sizes[0].0, sizes[0].1));
    loop {
        let mut changed = false;
        for i in 0..old.len() {
            if placed[i].is_some() {
                continue;
            }
            for j in 0..old.len() {
                let Some(anchor) = placed[j] else {
                    continue;
                };
                if !edge(old[i], old[j]) {
                    continue;
                }
                let a = old[j];
                let b = old[i];
                let (w, h) = sizes[i];
                let (x, y) = if i64::from(a.x) + i64::from(a.w) == i64::from(b.x) {
                    (
                        anchor.x.saturating_add(anchor.w),
                        anchor.y.saturating_add(b.y.saturating_sub(a.y)),
                    )
                } else if i64::from(b.x) + i64::from(b.w) == i64::from(a.x) {
                    (
                        anchor.x.saturating_sub(w),
                        anchor.y.saturating_add(b.y.saturating_sub(a.y)),
                    )
                } else if i64::from(a.y) + i64::from(a.h) == i64::from(b.y) {
                    (
                        anchor.x.saturating_add(b.x.saturating_sub(a.x)),
                        anchor.y.saturating_add(anchor.h),
                    )
                } else {
                    (
                        anchor.x.saturating_add(b.x.saturating_sub(a.x)),
                        anchor.y.saturating_sub(h),
                    )
                };
                placed[i] = Some(Rect::new(x, y, w, h));
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    if let Some(mut rects) = placed.into_iter().collect::<Option<Vec<_>>>() {
        let x = rects.iter().map(|r| r.x).min().unwrap_or(0);
        let y = rects.iter().map(|r| r.y).min().unwrap_or(0);
        for r in &mut rects {
            r.x = r.x.saturating_sub(x);
            r.y = r.y.saturating_sub(y);
        }
        if valid_arrangement(&rects) {
            return rects;
        }
    }
    let mut order: Vec<_> = (0..old.len()).collect();
    order.sort_by_key(|&i| (old[i].x, old[i].y, i));
    let mut rects = vec![Rect::new(0, 0, 1, 1); old.len()];
    let mut x: i32 = 0;
    for i in order {
        rects[i] = Rect::new(x, 0, sizes[i].0, sizes[i].1);
        x = x.saturating_add(sizes[i].0);
    }
    rects
}

/// Keep the pointer on the same physical output when its logical origin moves. Rows must have
/// the same connector order. An off-layout pointer is left for the normal layout clamp.
pub(crate) fn remap_pointer(old: &[Rect], new: &[Rect], point: (f64, f64)) -> (f64, f64) {
    if old.len() != new.len() {
        return point;
    }
    let Some(index) = super::output_at(old, point.0, point.1) else {
        return point;
    };
    let (a, b) = (old[index], new[index]);
    if b.w <= 0 || b.h <= 0 {
        return point;
    }
    (
        f64::from(b.x) + (point.0 - f64::from(a.x)).clamp(0.0, f64::from(b.w - 1)),
        f64::from(b.y) + (point.1 - f64::from(a.y)).clamp(0.0, f64::from(b.h - 1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::display::Rotation;
    use flamewm_session_core::display_layout::{SavedLayout, SavedOutput};

    #[test]
    fn restores_exact_connector_set_and_adapts_stale_sizes() {
        let output = |name: &str, pos| SavedOutput {
            connector: name.into(),
            mode: None,
            refresh_millihz: None,
            rotation: Rotation::Normal,
            position: Some(pos),
            primary: false,
        };
        let store = LayoutStore {
            layouts: vec![SavedLayout {
                outputs: vec![output("A", (0, 0)), output("B", (0, 800))],
            }],
        };
        let names = vec!["B".into(), "A".into()];
        assert_eq!(
            saved_arrangement(&store, &names, &[(1000, 600), (1000, 800)]).unwrap(),
            vec![Rect::new(0, 800, 1000, 600), Rect::new(0, 0, 1000, 800)]
        );
        assert_eq!(
            saved_arrangement(&store, &names, &[(1000, 600), (1000, 900)]).unwrap(),
            vec![Rect::new(0, 900, 1000, 600), Rect::new(0, 0, 1000, 900)]
        );
        assert!(saved_arrangement(&store, &["A".into()], &[(1000, 800)]).is_none());
    }

    #[test]
    fn scale_preserves_vertical_and_reversed_edges() {
        let old = [Rect::new(0, 800, 1000, 600), Rect::new(0, 0, 1000, 800)];
        assert_eq!(
            reflow_arrangement(&old, &[(800, 480), (800, 640)]),
            vec![Rect::new(0, 640, 800, 480), Rect::new(0, 0, 800, 640)]
        );
        let old = [Rect::new(1000, 0, 800, 600), Rect::new(0, 0, 1000, 800)];
        assert_eq!(
            reflow_arrangement(&old, &[(640, 480), (800, 640)]),
            vec![Rect::new(800, 0, 640, 480), Rect::new(0, 0, 800, 640)]
        );
    }

    #[test]
    fn rejects_disconnected_pairs_and_overlaps() {
        assert!(!valid_arrangement(&[
            Rect::new(0, 0, 10, 10),
            Rect::new(10, 0, 10, 10),
            Rect::new(100, 0, 10, 10),
            Rect::new(110, 0, 10, 10)
        ]));
        assert!(!valid_arrangement(&[
            Rect::new(0, 0, 10, 10),
            Rect::new(5, 0, 10, 10)
        ]));
    }

    #[test]
    fn accepts_connected_layout_with_empty_top_left_corner() {
        let layout = [
            Rect::new(0, 100, 100, 100),
            Rect::new(100, 100, 100, 100),
            Rect::new(100, 0, 100, 100),
        ];
        assert!(valid_arrangement(&layout));
        assert_eq!(repair_arrangement(&layout).unwrap(), layout);
        assert_eq!(reflow_arrangement(&layout, &[(100, 100); 3]), layout);
    }

    #[test]
    fn queued_placements_must_be_revalidated_after_logical_size_changes() {
        // The same requested origins were valid when the command was queued.
        let projected = [Rect::new(0, 0, 100, 100), Rect::new(100, 0, 80, 80)];
        assert!(valid_arrangement(&projected));
        // A scale/mode change before apply can create overlap or a gap.
        let expanded = [Rect::new(0, 0, 120, 100), Rect::new(100, 0, 80, 80)];
        let shrunk = [Rect::new(0, 0, 80, 100), Rect::new(100, 0, 80, 80)];
        assert!(!valid_arrangement(&expanded));
        assert!(!valid_arrangement(&shrunk));
    }

    #[test]
    fn pointer_follows_the_same_output_on_swap() {
        let old = [Rect::new(0, 0, 1000, 800), Rect::new(1000, 0, 800, 600)];
        let new = [Rect::new(800, 0, 1000, 800), Rect::new(0, 0, 800, 600)];
        assert_eq!(remap_pointer(&old, &new, (1100.0, 50.0)), (100.0, 50.0));
        assert_eq!(remap_pointer(&old, &new, (30.0, 40.0)), (830.0, 40.0));
    }

    #[test]
    fn removing_middle_output_reconnects_survivors() {
        let remaining = [Rect::new(0, 0, 1000, 800), Rect::new(2000, 0, 1000, 800)];
        let repaired = repair_arrangement(&remaining).unwrap();
        assert_eq!(
            repaired,
            vec![Rect::new(0, 0, 1000, 800), Rect::new(1000, 0, 1000, 800)]
        );
    }

    /// The user's monitors: a 1920x1080 panel at 125% (1536x864 logical) and a 1360x768 HDMI
    /// monitor at 100%. Every arrangement of the pair that the settings page can produce is one
    /// edge-connected layout, with the origin screen first.
    #[test]
    fn user_layout_pair_is_valid_in_both_orders() {
        let panel = Rect::new(0, 0, 1536, 864);
        let hdmi = Rect::new(1536, 0, 1360, 768);
        assert!(valid_arrangement(&[panel, hdmi]));
        assert!(valid_arrangement(&[
            Rect::new(0, 0, 1360, 768),
            Rect::new(1360, 0, 1536, 864)
        ]));
        assert_eq!(repair_arrangement(&[panel, hdmi]), Some(vec![panel, hdmi]));
    }

    #[test]
    fn free_form_user_layouts_are_valid() {
        let panel = Rect::new(0, 0, 1536, 864);
        // HDMI-A-1 placed below the panel and shifted 200px right: partial edge contact.
        let below_offset = Rect::new(200, 864, 1360, 768);
        assert!(valid_arrangement(&[panel, below_offset]));
        // HDMI-A-1 placed below the panel, flush with its left edge.
        assert!(valid_arrangement(&[panel, Rect::new(0, 864, 1360, 768)]));
        // HDMI-A-1 above the panel, shifted 176px right: the panel moved down so the top edge is HDMI.
        assert!(valid_arrangement(&[
            Rect::new(0, 768, 1536, 864),
            Rect::new(176, 0, 1360, 768)
        ]));
        // An L-shape: no output at (0, 0) but both edges covered.
        let right = Rect::new(1536, 0, 1360, 768);
        let lower = Rect::new(0, 864, 1536, 864);
        assert!(valid_arrangement(&[panel, right, lower]));
    }

    #[test]
    fn free_form_layouts_still_reject_gaps_overlap_and_missing_edges() {
        let panel = Rect::new(0, 0, 1536, 864);
        // Diagonal only: shares a corner, no edge segment.
        assert!(!valid_arrangement(&[
            panel,
            Rect::new(1536, 864, 1360, 768)
        ]));
        // Overlapping by 100px.
        assert!(!valid_arrangement(&[panel, Rect::new(1436, 0, 1360, 768)]));
        // Nothing on the left edge.
        assert!(!valid_arrangement(&[
            Rect::new(100, 0, 1536, 864),
            Rect::new(1636, 0, 1360, 768)
        ]));
    }
}
