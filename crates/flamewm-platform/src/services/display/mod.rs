use std::collections::BTreeMap;

use flamewm_api::display::{
    DisplaySnapshot, OutputPlacement, OutputSnapshot, PendingModeChange, TopologyChange,
};
use flamewm_api::geometry::Rect;
use flamewm_api::ports::DisplayPort;
use flamewm_api::{ErrorCode, FlameError, FlameResult, ModeId, OutputId, TransactionId};

use crate::display::DisplayCoordinator;
use crate::scale::is_supported_scale;

#[derive(Debug, Default)]
pub struct DisplayService {
    coordinator: DisplayCoordinator,
    cached: Option<DisplaySnapshot>,
    engine_generation: u64,
    /// Last shell scale set per output ID, kept across unplug so a re-plugged output keeps it.
    scale_memory: BTreeMap<OutputId, u16>,
    /// Bumped exactly when the cached snapshot changes (same contract as `PanelService::revision`).
    revision: u64,
}

impl DisplayService {
    /// Monotonic revision of the cached snapshot. Equal revisions mean an equal snapshot.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.max(1)
    }

    /// Replaces the cached snapshot and bumps the revision only when the value differs.
    fn replace_cached(&mut self, next: DisplaySnapshot) {
        if self.cached.as_ref() != Some(&next) {
            self.revision = self.revision().saturating_add(1);
        }
        self.cached = Some(next);
    }

    /// Clears a pending transaction on the cached snapshot, bumping the revision on a real change.
    fn clear_cached_pending(&mut self) {
        if let Some(cached) = self.cached.as_mut()
            && cached.pending.is_some()
        {
            cached.pending = None;
            self.revision = self.revision.max(1).saturating_add(1);
        }
    }
}

use refresh::require_generation;
use scale::{restore_shell_scales, scale_map};
use transaction::to_api_pending;

mod mode;
mod refresh;
mod scale;
mod topology;
mod transaction;

#[cfg(test)]
mod tests_five;
#[cfg(test)]
mod tests_mode;
#[cfg(test)]
mod tests_output;
#[cfg(test)]
mod tests_revision;
#[cfg(test)]
mod tests_topology;
