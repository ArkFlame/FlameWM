//! Command-list diffing that yields the device regions a rebuilt scene changed.

use super::*;

/// Smallest region that covers both, for accumulating a damage plan.
pub(crate) fn merge_region(union: Option<PixelRegion>, bounds: PixelRegion) -> PixelRegion {
    match union {
        None => bounds,
        Some(u) => {
            // i64 grow arithmetic: `x + width as i32` overflows/wraps for width > i32::MAX,
            // and a union wider than u32::MAX saturates instead of wrapping the extent.
            let x0 = i64::from(u.x.min(bounds.x));
            let y0 = i64::from(u.y.min(bounds.y));
            let x1 = (i64::from(u.x) + i64::from(u.width))
                .max(i64::from(bounds.x) + i64::from(bounds.width));
            let y1 = (i64::from(u.y) + i64::from(u.height))
                .max(i64::from(bounds.y) + i64::from(bounds.height));
            PixelRegion {
                x: x0 as i32,
                y: y0 as i32,
                width: u32::try_from(x1 - x0).unwrap_or(u32::MAX),
                height: u32::try_from(y1 - y0).unwrap_or(u32::MAX),
            }
        }
    }
}

/// Smallest region that covers every command whose old or new form differs. Equal command
/// lists give `None`. Pixels outside the region see the same sequence of covering commands
/// in both lists, so they are unchanged.
pub(crate) fn diff_region_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<PixelRegion> {
    if old.len() != new.len() {
        return None;
    }
    let mut union: Option<PixelRegion> = None;
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        for command in [before, after] {
            let bounds = command_bounds_at(command, viewport, scale)?;
            union = Some(merge_region(union, bounds));
        }
    }
    union
}

/// The changed middle of two lists whose lengths differ: the shared prefix and suffix are equal
/// command by command, so only the returned slices can hold a change. Comparing by index is
/// meaningless once a command was inserted or removed, because every later index shifts.
pub(super) fn changed_command_spans<'a>(
    old: &'a [PaintCommand],
    new: &'a [PaintCommand],
) -> (&'a [PaintCommand], &'a [PaintCommand]) {
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let (mut end_old, mut end_new) = (old.len(), new.len());
    while end_old > start && end_new > start && old[end_old - 1] == new[end_new - 1] {
        end_old -= 1;
        end_new -= 1;
    }
    (&old[start..end_old], &new[start..end_new])
}

/// [`diff_region`] for a changed command count too: a selection border added or removed by a
/// marquee toggle shifts every later command, so index pairing would report the whole tail.
/// Equal prefix and suffix commands are trimmed; the region covers every command left on
/// either side, so a pixel outside it is covered by the same command sequence in both lists.
pub(crate) fn diff_region_any_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<PixelRegion> {
    if old.len() == new.len() {
        return diff_region_at(old, new, viewport, scale);
    }
    let (old_changed, new_changed) = changed_command_spans(old, new);
    // A clip push or pop changes how every later command is clipped, so the unchanged suffix
    // is not provably unchanged: fall back to a full repaint.
    if old_changed.iter().chain(new_changed).any(|command| {
        matches!(
            command,
            PaintCommand::PushClip { .. } | PaintCommand::PopClip
        )
    }) {
        return None;
    }
    let mut union: Option<PixelRegion> = None;
    for command in old_changed.iter().chain(new_changed) {
        let bounds = command_bounds_at(command, viewport, scale)?;
        union = Some(merge_region(union, bounds));
    }
    union
}

/// Outcome of comparing the backbuffer's command list with the rebuilt one, for the planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandDiff {
    /// Same commands in the same order: the backbuffer already shows them.
    Identical,
    /// Commands differ. `None` when a changed command has no supported bounds, or (unequal lengths)
    /// a clip push or pop sits in the changed span, so the caller must repaint Full.
    Changed(Option<PixelRegion>),
}

/// Equivalent to `old == new` followed by [`diff_region_any_at`], in one walk. For equal-length
/// lists the pairs are compared once and the bounds of the differing pairs are unioned in the same
/// pass; the result equals [`diff_region_at`] for the differing case and `Identical` for the equal
/// case. Unequal lengths are always `Changed`, which is what `==` reports for them too.
pub(crate) fn diff_commands_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> CommandDiff {
    if old.len() != new.len() {
        return CommandDiff::Changed(diff_region_any_at(old, new, viewport, scale));
    }
    let mut union: Option<PixelRegion> = None;
    let mut changed = false;
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        changed = true;
        for command in [before, after] {
            let Some(bounds) = command_bounds_at(command, viewport, scale) else {
                return CommandDiff::Changed(None);
            };
            union = Some(merge_region(union, bounds));
        }
    }
    if changed {
        CommandDiff::Changed(union)
    } else {
        CommandDiff::Identical
    }
}

/// Exact changed-command bounds for interaction-only frames. Keeping each old/new bound separate
/// avoids repainting the empty space between two taskbar buttons when hover moves across the bar.
/// `None` means a command cannot be bounded or the lists differ structurally.
pub(crate) fn diff_command_regions_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<Vec<PixelRegion>> {
    if old.len() != new.len() {
        return None;
    }
    let mut regions = Vec::new();
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        for command in [before, after] {
            if matches!(
                command,
                PaintCommand::PushClip { .. } | PaintCommand::PopClip
            ) {
                return None;
            }
            let bounds = command_bounds_at(command, viewport, scale)?;
            if !regions.contains(&bounds) {
                regions.push(bounds);
            }
        }
    }
    Some(disjoint_union(regions))
}

/// [`diff_region_at`] for an unscaled frame.
#[allow(dead_code)]
pub(crate) fn diff_region(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    diff_region_at(old, new, viewport, 1.0)
}

/// [`diff_region_any_at`] for an unscaled frame.
#[allow(dead_code)]
pub(crate) fn diff_region_any(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    diff_region_any_at(old, new, viewport, 1.0)
}
