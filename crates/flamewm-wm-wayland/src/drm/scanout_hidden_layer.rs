//! Identify Top layers hidden by the scene's requested-fullscreen cover.

use crate::model::{FullscreenIntent, Mode, Rect};
use crate::scanout_overlay_veto::LayerTier;

/// A conservative subset of the scene's fullscreen-cover rule: exact output
/// coverage by a requested fullscreen window hides Top layers, never Overlay.
/// Focus is not known here: an inactive cover leaves its Top layers painted, and the
/// frame is then occluded (`unoccluded` in `scanout_eligible`), so scanout still falls back.
pub(super) fn hidden_by_fullscreen(
    tier: LayerTier,
    candidate: Option<(Mode, FullscreenIntent, Rect)>,
    output: Rect,
) -> bool {
    tier == LayerTier::Top
        && output.w > 0
        && output.h > 0
        && candidate.is_some_and(|(mode, intent, rect)| {
            mode == Mode::Fullscreen && intent == FullscreenIntent::Requested && rect == output
        })
}
