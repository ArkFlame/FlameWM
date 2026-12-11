//! Fail-closed resource facts for supervisor-tracked units, re-proven through process identity.

use flamewm_api::resource_mailbox::FactSource;
use flamewm_api::resource_policy::{PriorityClass, UnitId};
use flamewm_api::resource_sampler::UnitFacts;

use crate::process_identity::{CgroupMembership, ProcessIdentity, cgroup_membership};
use crate::resource_conflicts::{ConflictReason, ConflictStatus, PropertyClass, ResourceConflicts};

/// Maximum number of tracked units, bounding both storage and per-query verification work.
pub const MAX_TRACKED_UNITS: usize = 64;

/// A unit the supervisor leased, paired with one member process as identity evidence.
pub struct TrackedUnit {
    /// The unit identity, including the cgroup path it must still occupy.
    pub unit: UnitId,
    /// A member process whose identity and cgroup placement are re-proven on every query.
    pub member: ProcessIdentity,
    /// The priority class asserted by the supervisor.
    pub class: PriorityClass,
    /// Whether the supervisor holds exclusive control of the unit.
    pub exclusive: bool,
    /// Whether visibility is known for every member, as recorded by the supervisor.
    pub visibility_known: bool,
    /// Whether the supervisor has applied and acknowledged the weight policy.
    pub weight_applied: bool,
}

/// Produces unit facts only for tracked units whose identity is re-proven at query time.
pub struct LinuxFactSource {
    tracked: Vec<TrackedUnit>,
    recovery_ready: bool,
    conflicts: ResourceConflicts,
}

impl LinuxFactSource {
    /// Creates a source with no tracked units, recovery not ready, and the given conflict observations.
    #[must_use]
    pub fn new(conflicts: ResourceConflicts) -> Self {
        Self {
            tracked: Vec::new(),
            recovery_ready: false,
            conflicts,
        }
    }

    /// Inserts or replaces a tracked unit; returns false when the bound would be exceeded.
    pub fn track(&mut self, unit: TrackedUnit) -> bool {
        if let Some(slot) = self.tracked.iter_mut().find(|item| item.unit == unit.unit) {
            *slot = unit;
            return true;
        }
        if self.tracked.len() >= MAX_TRACKED_UNITS {
            return false;
        }
        self.tracked.push(unit);
        true
    }

    /// Stops tracking a unit and drops its identity evidence.
    pub fn untrack(&mut self, unit: &UnitId) {
        self.tracked.retain(|item| &item.unit != unit);
    }

    /// Sets recovery readiness; only the supervisor owning the lease journal may call this.
    pub fn set_recovery_ready(&mut self, ready: bool) {
        self.recovery_ready = ready;
    }

    /// Mutable access so the owning reactor can feed conflict bus observations.
    pub fn conflicts_mut(&mut self) -> &mut ResourceConflicts {
        &mut self.conflicts
    }
}

/// Re-proves that the member is still a same-user process in exactly the tracked unit.
fn proven(item: &TrackedUnit) -> bool {
    matches!(
        cgroup_membership(&item.member),
        CgroupMembership::Unit { name, path }
            if name == item.unit.unit && path == item.unit.cgroup_identity
    )
}

impl FactSource for LinuxFactSource {
    fn unit_facts(&mut self, _now_ms: u64) -> Vec<UnitFacts> {
        self.tracked
            .iter()
            .filter(|item| proven(item))
            .map(|item| UnitFacts {
                key: item.unit.clone(),
                class: item.class,
                verified: true,
                exclusive: item.exclusive,
                visibility_known: item.visibility_known,
                excluded: false,
                weight_applied: item.weight_applied,
            })
            .collect()
    }

    fn recovery_ready(&self) -> bool {
        self.recovery_ready
    }

    fn conflict_yield(&self) -> bool {
        !matches!(
            self.conflicts.status(PropertyClass::Weight),
            ConflictStatus::None(ConflictReason::Clear)
        )
    }
}
