//! Fail-closed resource facts for supervisor-tracked units, re-proven through process identity.

use std::fs;
use std::path::{Component, Path, PathBuf};

use flamewm_api::resource_mailbox::FactSource;
use flamewm_api::resource_policy::{PriorityClass, UnitId};
use flamewm_api::resource_sampler::UnitFacts;

use crate::process_identity::{
    CgroupMembership, ProcessIdentity, cgroup_membership, read_identity,
};
use crate::resource_conflicts::{ConflictReason, ConflictStatus, PropertyClass, ResourceConflicts};

/// Maximum number of tracked units, bounding both storage and per-query verification work.
pub const MAX_TRACKED_UNITS: usize = 64;
/// The unified cgroup v2 hierarchy root.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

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
    /// Whether this unit carries one of our quota leases. Until a confirmed clear removes the
    /// lease, the leaf's own `cpu.max` may be our cap, not shared capacity.
    pub quota_leased: bool,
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

    /// The conflict observations, written only by the runner-thread `ConflictFeed`.
    pub fn conflicts_mut(&mut self) -> &mut ResourceConflicts {
        &mut self.conflicts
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

    /// Conservative effective CPU capacity across every tracked unit, or `None` when any tracked
    /// unit's cpuset or ancestor bandwidth limits cannot be read. With nothing tracked it is `None`.
    #[must_use]
    pub fn capacity_cores(&self) -> Option<f64> {
        if self.tracked.is_empty() {
            return None;
        }
        let mut capacity: Option<f64> = None;
        for item in &self.tracked {
            let cores = cgroup_capacity(&item.unit.cgroup_identity, item.quota_leased)?;
            capacity = Some(capacity.map_or(cores, |current| current.min(cores)));
        }
        capacity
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

/// Maps a manager `ControlGroup` path to its directory under the cgroup root. Only plain absolute
/// paths qualify, so no `..` component can leave the hierarchy.
#[must_use]
pub fn cgroup_dir(identity: &str) -> Option<PathBuf> {
    let path = Path::new(identity);
    let plain = path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)));
    plain.then(|| Path::new(CGROUP_ROOT).join(identity.trim_start_matches('/')))
}

/// Returns the sole member process of a lone, childless cgroup. A unit with several members,
/// child groups, or any unreadable file yields `None`, so shared and multi-process scopes never
/// become quota candidates.
#[must_use]
pub fn isolated_member(unit: &UnitId) -> Option<ProcessIdentity> {
    let dir = cgroup_dir(&unit.cgroup_identity)?;
    let procs = fs::read_to_string(dir.join("cgroup.procs")).ok()?;
    let mut members = procs.lines();
    let pid: i32 = members.next()?.trim().parse().ok()?;
    if members.next().is_some() {
        return None;
    }
    for entry in fs::read_dir(&dir).ok()? {
        let entry = entry.ok()?;
        if entry.file_type().ok()?.is_dir() {
            return None;
        }
    }
    read_identity(pid).ok()
}

/// Reads the cumulative `usage_usec` counter of a unit's cgroup, which includes its descendants.
#[must_use]
pub fn read_usage(identity: &str) -> Option<u64> {
    let text = fs::read_to_string(cgroup_dir(identity)?.join("cpu.stat")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("usage_usec "))
        .and_then(|value| value.trim().parse().ok())
}

/// Effective capacity of one cgroup in logical cores: its cpuset, bounded by every finite
/// `cpu.max` from the cgroup up to, but excluding, the root. `own_quota` excludes the leaf's own
/// limit, which is this sampler's cap once it holds a lease: counting it back would shrink the
/// budget below the floor that admitted the cap and release it. Any unreadable level yields
/// `None`.
fn cgroup_capacity(identity: &str, own_quota: bool) -> Option<f64> {
    let leaf = cgroup_dir(identity)?;
    let cpus = cpu_count(&fs::read_to_string(leaf.join("cpuset.cpus.effective")).ok()?)?;
    let root = Path::new(CGROUP_ROOT);
    let mut capacity = f64::from(cpus);
    let mut dir = leaf.as_path();
    if own_quota && dir != root {
        dir = dir.parent()?;
    }
    while dir != root {
        let text = fs::read_to_string(dir.join("cpu.max")).ok()?;
        if let CpuMax::Limited(cores) = parse_cpu_max(&text)? {
            capacity = capacity.min(cores);
        }
        dir = dir.parent()?;
    }
    (capacity.is_finite() && capacity > 0.0).then_some(capacity)
}

/// Counts the CPUs in a cpuset list such as `0-3,8`. Malformed or empty lists yield `None`.
fn cpu_count(text: &str) -> Option<u32> {
    let mut total: u32 = 0;
    let mut previous_high = None;
    for part in text.trim().split(',') {
        let (low, high) = if let Some((low, high)) = part.split_once('-') {
            (low.parse::<u32>().ok()?, high.parse::<u32>().ok()?)
        } else {
            let single = part.parse::<u32>().ok()?;
            (single, single)
        };
        if previous_high.is_some_and(|previous| low <= previous) {
            return None;
        }
        let span = high.checked_sub(low)?.checked_add(1)?;
        total = total.checked_add(span)?;
        previous_high = Some(high);
    }
    (total > 0).then_some(total)
}

/// A parsed `cpu.max` quota limit.
enum CpuMax {
    /// An unlimited `max` quota.
    Unlimited,
    /// A finite quota in logical cores.
    Limited(f64),
}

/// Parses `cpu.max` as `$MAX $PERIOD`. `None` is a malformed file.
fn parse_cpu_max(text: &str) -> Option<CpuMax> {
    let mut fields = text.split_whitespace();
    let quota = fields.next()?;
    let period: u64 = fields.next()?.parse().ok()?;
    if fields.next().is_some() || period == 0 {
        return None;
    }
    if quota == "max" {
        return Some(CpuMax::Unlimited);
    }
    let quota: u64 = quota.parse().ok()?;
    Some(CpuMax::Limited(quota as f64 / period as f64))
}
