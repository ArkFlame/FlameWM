//! Closed-by-default resource backend contract.
//!
//! Mutation authority exists only as values minted by `resource_supervisor`, whose
//! proof types have private constructors. This module never contacts D-Bus.

use flamewm_dbus_reactor::BusWatch;

use crate::resource_supervisor::{HotGroupProof, RecoveryProof, RestoreProof};

/// Why a resource operation is unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// No resource backend has been installed.
    BackendUnavailable,
    /// The systemd manager is older than the release supporting CPU quota properties.
    SystemdQuotaVersion,
}

/// First systemd release supporting CPU quota properties used by this backend.
pub const SYSTEMD_QUOTA_MIN_VERSION: u64 = 242;

/// Observed resource backend capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Availability of the systemd user manager.
    pub manager: Result<(), Unsupported>,
    /// Availability of the unified cgroup hierarchy.
    pub cgroup_v2: Result<(), Unsupported>,
    /// Availability of a delegated CPU controller.
    pub delegated_cpu: Result<(), Unsupported>,
    /// Systemd version when it has been observed.
    pub systemd_version: Option<String>,
}

/// A manager unit identifier for read-only operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitId(String);

impl UnitId {
    /// Validates a conservative systemd unit identifier.
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        let valid = !name.is_empty()
            && name.len() <= 255
            && name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-' | b'.')
            })
            && [".scope", ".slice", ".service"]
                .iter()
                .any(|suffix| name.ends_with(suffix) && name.len() > suffix.len());
        valid.then(|| Self(name.to_owned()))
    }

    /// Returns the validated manager unit name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A transient scope created and identified by this backend.
pub struct OwnedUnit {
    unit: UnitId,
    control_group: String,
}

impl OwnedUnit {
    /// Records a scope this backend just created and read back.
    pub(crate) fn new(unit: UnitId, control_group: String) -> Self {
        Self {
            unit,
            control_group,
        }
    }

    /// Returns the name recorded at creation.
    #[must_use]
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }

    /// Returns the control group recorded at creation.
    #[must_use]
    pub fn control_group(&self) -> &str {
        &self.control_group
    }
}

/// Authority to perform a recoverable resource mutation.
///
/// Only `resource_supervisor` can hold a `RecoveryProof`, so only it can open this gate.
pub struct MutationGate {
    _proof: RecoveryProof,
}

impl MutationGate {
    /// Opens the gate with a supervisor-minted recovery proof.
    #[must_use]
    pub fn open(proof: RecoveryProof) -> Self {
        Self { _proof: proof }
    }
}

/// Authority to undo this session's own recorded leases during the supervisor's sweep.
///
/// Distinct from [`MutationGate`]: it converts to nothing, and only the restore operation accepts
/// it. Only `resource_supervisor` can open it, and only for the sweep it runs.
pub struct RestoreGate {
    _proof: RestoreProof,
}

impl RestoreGate {
    /// Opens the gate with a supervisor-minted restore proof.
    #[must_use]
    pub fn open(proof: RestoreProof) -> Self {
        Self { _proof: proof }
    }
}

/// Authority to observe unit properties. Carries no mutation power, so observation runs before
/// any gate exists, including during the supervisor's sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadAccess;

/// Explicit profile authorization for hard quota operations.
pub struct QuotaGate {
    enabled: bool,
    _proof: HotGroupProof,
}

impl QuotaGate {
    /// Opens the quota gate only when the profile explicitly opted in.
    ///
    /// Returns `None` without the opt-in, so an isolated-group proof alone never enables quotas.
    #[must_use]
    pub fn open(proof: HotGroupProof, quota_opt_in: bool) -> Option<Self> {
        quota_opt_in.then_some(Self {
            enabled: true,
            _proof: proof,
        })
    }

    /// Reports whether quotas were explicitly enabled when the gate was opened.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

/// Maximum number of submitted operations awaiting completion.
pub const MAX_IN_FLIGHT: usize = 8;

/// Identifies a submitted operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ticket(pub u32);

/// A gated resource operation.
pub enum Op<'a> {
    /// Probes resource capabilities.
    Probe { access: ReadAccess },
    /// Reads properties of a unit.
    ReadUnit { access: ReadAccess, unit: UnitId },
    /// Creates a scope for the supplied process identifiers.
    CreateOwnedScope {
        gate: &'a MutationGate,
        name: UnitId,
        pids: Vec<u32>,
    },
    /// Sets the weight of an owned scope.
    SetWeight {
        gate: &'a MutationGate,
        unit: &'a OwnedUnit,
        weight: u16,
    },
    /// Clears the weight of an owned scope.
    ClearWeight {
        gate: &'a MutationGate,
        unit: &'a OwnedUnit,
    },
    /// Sets the CPU quota of an owned scope, in microseconds of CPU time per second.
    SetQuota {
        gate: &'a MutationGate,
        quota_gate: &'a QuotaGate,
        unit: &'a OwnedUnit,
        per_second_usec: u64,
    },
    /// Restores a leased scope's CPU weight: `Some` sets it, `None` clears it.
    RestoreWeight {
        gate: &'a RestoreGate,
        unit: &'a OwnedUnit,
        weight: Option<u16>,
    },
    /// Restores a leased scope's CPU quota: `Some` sets it, `None` clears it. Needs no
    /// [`QuotaGate`], so a cap left by a crash is removed even when quotas are not enabled.
    RestoreQuota {
        gate: &'a RestoreGate,
        unit: &'a OwnedUnit,
        per_second_usec: Option<u64>,
    },
}

/// Observed properties of a unit.
pub struct UnitProps {
    /// The observed unit identifier.
    pub unit: UnitId,
    /// The observed control group, if available.
    pub control_group: Option<String>,
    /// The observed CPU weight, if available.
    pub cpu_weight: Option<u64>,
    /// The raw `CPUQuotaPerSecUSec` value, if the manager reported it. [`QUOTA_UNSET`] means no
    /// quota is configured.
    pub cpu_quota_per_second: Option<u64>,
}

/// Systemd's encoding of an unset `CPUQuotaPerSecUSec` (`USEC_INFINITY`).
pub const QUOTA_UNSET: u64 = u64::MAX;

/// Reason an accepted operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// No resource backend is available.
    Unavailable,
    /// The named unit is not loaded by the manager, so it no longer exists.
    NoSuchUnit,
}

/// Result of a completed resource operation.
pub enum Outcome {
    /// Capability probing completed.
    Capabilities(Capabilities),
    /// Unit properties were read.
    UnitProps(UnitProps),
    /// A scope was created.
    Created(OwnedUnit),
    /// A mutation was applied.
    Applied,
    /// The requested operation is unsupported by the observed backend version.
    Unsupported(Unsupported),
    /// The operation failed.
    Failed(Reason),
}

/// A completed operation and its identifier.
pub struct Completion {
    /// The submitted operation identifier.
    pub ticket: Ticket,
    /// The operation outcome.
    pub result: Outcome,
}

/// Reason an operation could not be submitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendError {
    /// The in-flight operation limit has been reached.
    Busy,
}

/// Worker-owned resource observations and gated owned-scope mutations.
pub trait ResourceBackend {
    /// Submits an operation or reports that the backend is busy.
    fn submit(&mut self, op: Op<'_>) -> Result<Ticket, BackendError>;

    /// Returns completed operations at the supplied monotonic time in milliseconds.
    fn poll(&mut self, now_ms: u64) -> Vec<Completion>;

    /// Descriptor whose readiness means `poll` has replies to drain; `None` for a backend without a bus.
    fn wait_source(&self) -> Option<BusWatch> {
        None
    }

    /// Earliest monotonic millisecond, on the clock `poll` receives, at which `poll` has work even if
    /// no descriptor is ready. `None` when only descriptor readiness matters.
    fn next_deadline_ms(&self) -> Option<u64> {
        None
    }
}

/// A backend that reports unavailable without observing or changing resources.
#[derive(Default)]
pub struct NoopResourceBackend {
    next_ticket: u32,
    pending: Vec<Completion>,
}

impl ResourceBackend for NoopResourceBackend {
    fn submit(&mut self, _op: Op<'_>) -> Result<Ticket, BackendError> {
        if self.pending.len() >= MAX_IN_FLIGHT {
            return Err(BackendError::Busy);
        }
        let ticket = Ticket(self.next_ticket);
        self.next_ticket = self.next_ticket.wrapping_add(1);
        self.pending.push(Completion {
            ticket,
            result: Outcome::Failed(Reason::Unavailable),
        });
        Ok(ticket)
    }

    fn poll(&mut self, _now_ms: u64) -> Vec<Completion> {
        std::mem::take(&mut self.pending)
    }
}
