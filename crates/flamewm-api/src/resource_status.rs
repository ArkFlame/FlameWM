//! Redacted projection of resource scheduler status.

use crate::resource_policy::PriorityClass;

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
    boost_app: Option<BoostApp>,
    cap_groups: Vec<CapGroup>,
}

impl ResourceStatus {
    /// Unknown lock state must be treated as locked by the caller.
    #[must_use]
    pub fn new(
        generation: u64,
        capabilities: CapabilitiesSummary,
        conflict: bool,
        restore_health: RestoreHealth,
        locked: bool,
        boost_app: Option<BoostApp>,
        cap_groups: Vec<CapGroup>,
    ) -> Self {
        Self {
            generation,
            capabilities,
            conflict,
            restore_health,
            boost_app: if locked { None } else { boost_app },
            cap_groups: if locked { Vec::new() } else { cap_groups },
        }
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
