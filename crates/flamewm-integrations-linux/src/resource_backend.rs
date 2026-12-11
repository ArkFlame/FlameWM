//! Closed-by-default resource backend contract.
//!
//! The supervisor slice must provide recovery proof construction before any
//! resource mutation can be enabled. This placeholder never contacts D-Bus.

/// Why a resource operation is unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// No resource backend has been installed.
    BackendUnavailable,
}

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
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }

    /// Returns the control group recorded at creation.
    pub fn control_group(&self) -> &str {
        &self.control_group
    }
}

/// Proof of supervised recovery, supplied by the future supervisor slice.
pub enum RecoveryProof {}

/// Authority to perform a recoverable resource mutation.
pub struct MutationGate {
    _proof: RecoveryProof,
}

impl MutationGate {
    /// Opens the gate only with a supervisor-issued recovery proof.
    pub fn open(proof: RecoveryProof) -> Self {
        Self { _proof: proof }
    }
}

/// Explicit profile authorization for quota operations.
pub struct QuotaGate {
    enabled: bool,
}

impl QuotaGate {
    /// Records whether the active profile explicitly enables quotas.
    pub fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    /// Reports whether quotas were explicitly enabled.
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
    Probe { gate: &'a MutationGate },
    /// Reads properties of a unit.
    ReadUnit {
        gate: &'a MutationGate,
        unit: UnitId,
    },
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
    /// Sets the quota of an owned scope.
    SetQuota {
        gate: &'a MutationGate,
        quota_gate: &'a QuotaGate,
        unit: &'a OwnedUnit,
        percent: u16,
    },
    /// Clears the quota of an owned scope.
    ClearQuota {
        gate: &'a MutationGate,
        quota_gate: &'a QuotaGate,
        unit: &'a OwnedUnit,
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
    /// The observed CPU quota per second, if available.
    pub cpu_quota_per_second: Option<u64>,
}

/// Reason an accepted operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// No resource backend is available.
    Unavailable,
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
