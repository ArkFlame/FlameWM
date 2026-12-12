//! Redacted projection of resource scheduler status.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crate::resource_policy::PriorityClass;

/// Design bounds: at most 64 cap groups; identifiers and display names at most 255 bytes.
pub const MAX_CAP_GROUPS: usize = 64;
pub const MAX_ID_BYTES: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Unknown,
    Unsupported,
    Unavailable,
    Available,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreHealth {
    Unknown,
    Healthy,
    Recovering,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilitiesSummary {
    pub weights: Availability,
    pub quotas: Availability,
    pub recovery: Availability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoostApp {
    pub display_name: String,
    pub class: PriorityClass,
    pub reason: BoostReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoostReason {
    Fullscreen,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapGroup {
    pub app_id: String,
    /// Percent of one logical CPU.
    pub cpu_percent: Option<f64>,
    /// Percent of one logical CPU.
    pub budget_percent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceStatus {
    pub generation: u64,
    pub capabilities: CapabilitiesSummary,
    pub conflict: bool,
    pub restore_health: RestoreHealth,
    fullscreen_active: bool,
    boost_app: Option<BoostApp>,
    cap_groups: Vec<CapGroup>,
}

impl ResourceStatus {
    /// Unknown lock state must be treated as locked by the caller.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        generation: u64,
        capabilities: CapabilitiesSummary,
        conflict: bool,
        restore_health: RestoreHealth,
        locked: bool,
        fullscreen_active: bool,
        boost_app: Option<BoostApp>,
        cap_groups: Vec<CapGroup>,
    ) -> Self {
        Self {
            generation,
            capabilities,
            conflict,
            restore_health,
            fullscreen_active,
            boost_app: if locked { None } else { boost_app },
            cap_groups: if locked { Vec::new() } else { cap_groups },
        }
    }

    /// Immediate fullscreen presentation bit. It exposes no app identity.
    #[must_use]
    pub const fn fullscreen_active(&self) -> bool {
        self.fullscreen_active
    }

    #[must_use]
    pub fn boost_app(&self) -> Option<&BoostApp> {
        self.boost_app.as_ref()
    }

    #[must_use]
    pub fn cap_groups(&self) -> &[CapGroup] {
        &self.cap_groups
    }
}

/// Per-WM slot. The worker replaces the whole value; it never queues.
pub type StatusSlot = Arc<Mutex<Option<ResourceStatus>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusError {
    /// No snapshot was published, or the slot is poisoned.
    Unavailable,
    /// A published snapshot exceeds the design bounds or holds a non-finite value.
    Oversize,
}

/// Reply-time view of one WM slot. `locked` is the WM's current lock fact; unknown must map to
/// `true` before it reaches this type.
#[derive(Clone)]
pub struct StatusPublisher {
    slot: StatusSlot,
    locked: Rc<dyn Fn() -> bool>,
}

impl StatusPublisher {
    #[must_use]
    pub fn new(slot: StatusSlot, locked: Rc<dyn Fn() -> bool>) -> Self {
        Self { slot, locked }
    }

    /// Publishes a bounded copy. Oversize or non-finite input is rejected, not clipped.
    ///
    /// # Errors
    ///
    /// `Oversize` when the status exceeds the design bounds; `Unavailable` when the slot is poisoned.
    pub fn publish(&self, status: ResourceStatus) -> Result<(), StatusError> {
        if !is_bounded(&status) {
            return Err(StatusError::Oversize);
        }
        let mut guard = self.slot.lock().map_err(|_| StatusError::Unavailable)?;
        *guard = Some(status);
        Ok(())
    }

    /// Redacted at read time: rebuilds through `ResourceStatus::new` with the current lock.
    /// A missing or poisoned slot is an error, never a fabricated status.
    ///
    /// # Errors
    ///
    /// `Unavailable` when no status was published or the slot is poisoned.
    pub fn snapshot(&self) -> Result<ResourceStatus, StatusError> {
        let status = {
            let guard = self.slot.lock().map_err(|_| StatusError::Unavailable)?;
            guard.clone().ok_or(StatusError::Unavailable)?
        };
        Ok(ResourceStatus::new(
            status.generation,
            status.capabilities.clone(),
            status.conflict,
            status.restore_health,
            (self.locked)(),
            status.fullscreen_active(),
            status.boost_app().cloned(),
            status.cap_groups().to_vec(),
        ))
    }
}

fn is_bounded(status: &ResourceStatus) -> bool {
    let groups_ok = status.cap_groups().len() <= MAX_CAP_GROUPS
        && status.cap_groups().iter().all(|group| {
            group.app_id.len() <= MAX_ID_BYTES
                && group.cpu_percent.is_none_or(f64::is_finite)
                && group.budget_percent.is_none_or(f64::is_finite)
        });
    let boost_ok = status
        .boost_app()
        .is_none_or(|boost| boost.display_name.len() <= MAX_ID_BYTES);
    groups_ok && boost_ok
}
