//! Pure resource lease bookkeeping; callers must provide genuine conditional restoration.

use flamewm_api::resource_policy::UnitId;

/// Maximum number of unresolved leases.
pub const MAX_LEASES: usize = 64;
/// Maximum encoded record length in bytes.
pub const MAX_LEASE_LINE_BYTES: usize = 256;
/// Maximum member incarnations retained in one lease record.
pub const MAX_LEASE_MEMBERS: usize = 32;

/// A resource manager property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    /// CPU scheduling weight.
    CpuWeight,
    /// CPU quota.
    CpuQuota,
    /// Input and output scheduling weight.
    IoWeight,
}

/// A process incarnation observed in a leased unit's cgroup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberIdentity {
    /// Linux process identifier.
    pub pid: u32,
    /// Kernel start time in clock ticks since boot.
    pub start_time: u64,
}

/// An exact restorable property state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// No explicit value is set.
    Unset,
    /// The value is inherited.
    Inherited,
    /// An explicit unsigned value.
    U64(u64),
}

/// A confirmed property mutation and its original state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedLease {
    /// Verified unit incarnation.
    pub unit: UnitId,
    /// Mutated property.
    pub property: Property,
    /// State before the first mutation.
    pub original: Value,
    /// Last confirmed applied state.
    pub applied: Value,
    /// Member incarnations observed when the lease was recorded; empty for legacy records.
    pub members: Vec<MemberIdentity>,
    /// Snapshot generation.
    pub generation: u64,
    /// Owning session token.
    pub session_token: u64,
    /// Application time in milliseconds.
    pub applied_at_ms: u64,
}

/// Failure to add a lease without losing existing ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertError {
    /// The table is full.
    Full,
    /// The unit is owned by a different session.
    Protected,
    /// The unit and property already have a lease.
    Duplicate,
    /// The lease cannot be represented in the bounded journal format.
    Invalid,
}

/// Bounded collection of unresolved leases.
#[derive(Clone, Debug, Default)]
pub struct LeaseTable {
    leases: Vec<AppliedLease>,
}

impl LeaseTable {
    /// Creates an empty lease table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a lease without replacing an unresolved original.
    pub fn insert(&mut self, lease: AppliedLease) -> Result<(), InsertError> {
        if encode_lease(&lease).is_none() {
            return Err(InsertError::Invalid);
        }
        if self
            .leases
            .iter()
            .any(|entry| entry.unit == lease.unit && entry.session_token != lease.session_token)
        {
            return Err(InsertError::Protected);
        }
        if self.get(&lease.unit, lease.property).is_some() {
            return Err(InsertError::Duplicate);
        }
        if self.leases.len() >= MAX_LEASES {
            return Err(InsertError::Full);
        }
        self.leases.push(lease);
        Ok(())
    }

    /// Removes and returns a lease only for its owning session.
    pub fn remove(
        &mut self,
        unit: &UnitId,
        property: Property,
        session_token: u64,
    ) -> Option<AppliedLease> {
        let index = self.leases.iter().position(|entry| {
            &entry.unit == unit
                && entry.property == property
                && entry.session_token == session_token
        })?;
        Some(self.leases.remove(index))
    }

    /// Finds the lease for an exact unit and property.
    #[must_use]
    pub fn get(&self, unit: &UnitId, property: Property) -> Option<&AppliedLease> {
        self.leases
            .iter()
            .find(|entry| &entry.unit == unit && entry.property == property)
    }

    /// Iterates over leases owned by a session token.
    pub fn iter_for_session(&self, token: u64) -> impl Iterator<Item = &AppliedLease> {
        self.leases
            .iter()
            .filter(move |entry| entry.session_token == token)
    }
}

/// Result of comparing the current state with a lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreDecision {
    /// Restore this original state with a genuine conditional operation.
    Restore(Value),
    /// An external change must be preserved.
    Yield(Value),
    /// The original state is already present.
    AlreadyOriginal,
}

/// Determines the desired outcome without performing a manager operation.
#[must_use]
pub fn decide_restore(lease: &AppliedLease, current: &Value) -> RestoreDecision {
    if current == &lease.original {
        RestoreDecision::AlreadyOriginal
    } else if current == &lease.applied {
        RestoreDecision::Restore(lease.original.clone())
    } else {
        RestoreDecision::Yield(current.clone())
    }
}

/// A rollback candidate requiring identity validation and conditional restoration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreStep {
    /// Confirmed lease to compare and restore.
    pub lease: AppliedLease,
}

/// Plans rollback in reverse application order.
#[must_use]
pub fn plan_rollback(applied_so_far: &[AppliedLease]) -> Vec<RestoreStep> {
    applied_so_far
        .iter()
        .rev()
        .cloned()
        .map(|lease| RestoreStep { lease })
        .collect()
}

/// A reconciliation candidate, not an instruction to bypass identity or CAS checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileAction {
    /// Retire a lease after verified unit destruction.
    Drop(AppliedLease),
    /// Revalidate and conditionally restore a stale session's lease.
    Restore(AppliedLease),
    /// Leave a current session's or ambiguously identified lease untouched.
    Yield(AppliedLease),
}

/// Plans recovery using verified live and destroyed unit incarnations without mutating the table.
#[must_use]
pub fn reconcile_stale(
    table: &LeaseTable,
    live_units: &[UnitId],
    destroyed_units: &[UnitId],
    current_session_token: u64,
) -> Vec<ReconcileAction> {
    // Membership sets once instead of a linear scan of both lists per lease.
    let live: std::collections::BTreeSet<&UnitId> = live_units.iter().collect();
    let destroyed: std::collections::BTreeSet<&UnitId> = destroyed_units.iter().collect();
    table
        .leases
        .iter()
        .map(|lease| {
            if lease.session_token == current_session_token {
                ReconcileAction::Yield(lease.clone())
            } else if live.contains(&lease.unit) {
                if destroyed.contains(&lease.unit) {
                    ReconcileAction::Yield(lease.clone())
                } else {
                    ReconcileAction::Restore(lease.clone())
                }
            } else if destroyed.contains(&lease.unit) {
                ReconcileAction::Drop(lease.clone())
            } else {
                ReconcileAction::Yield(lease.clone())
            }
        })
        .collect()
}

/// Result of comparing a requesting token with an existing owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arbitration {
    /// The tokens match.
    Allowed,
    /// Another session owns the unit.
    Protected,
}

/// Protects an existing lease from a different session token.
#[must_use]
pub fn arbitrate(owner_token: u64, requesting_token: u64) -> Arbitration {
    if owner_token == requesting_token {
        Arbitration::Allowed
    } else {
        Arbitration::Protected
    }
}

fn valid_component(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Appends one percent-encoded component to `encoded`.
fn push_component(encoded: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/') {
            encoded.push(char::from(byte));
        } else {
            // Direct hex digits: no formatting machinery for the rare escaped byte.
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
}

fn decode_component(value: &str) -> Option<String> {
    // A decoded component is never longer than its encoded form.
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            decoded.push(u8::try_from(high * 16 + low).ok()?);
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/') {
            decoded.push(byte);
        } else {
            return None;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    valid_component(&decoded).then_some(decoded)
}

fn push_value(encoded: &mut String, value: &Value) {
    match value {
        Value::Unset => encoded.push_str("unset"),
        Value::Inherited => encoded.push_str("inherited"),
        Value::U64(number) => {
            use std::fmt::Write;
            let _ = write!(encoded, "{number}");
        }
    }
}

fn decode_value(value: &str) -> Option<Value> {
    match value {
        "unset" => Some(Value::Unset),
        "inherited" => Some(Value::Inherited),
        _ => decode_number(value).map(Value::U64),
    }
}

fn decode_number(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Encodes the member incarnation trailer as `m=pid:start,...` in lowercase hexadecimal.
fn push_members(encoded: &mut String, members: &[MemberIdentity]) {
    use std::fmt::Write;
    encoded.push_str("m=");
    for (index, member) in members.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        let _ = write!(encoded, "{:x}:{:x}", member.pid, member.start_time);
    }
}

/// Decodes a non-empty member incarnation trailer.
fn decode_members(field: &str) -> Option<Vec<MemberIdentity>> {
    let list = field.strip_prefix("m=")?;
    if list.is_empty() {
        return None;
    }
    let mut members = Vec::new();
    for pair in list.split(',') {
        let (pid, start_time) = pair.split_once(':')?;
        let pid = u32::from_str_radix(pid, 16).ok()?;
        let start_time = u64::from_str_radix(start_time, 16).ok()?;
        if pid == 0 || members.len() >= MAX_LEASE_MEMBERS {
            return None;
        }
        members.push(MemberIdentity { pid, start_time });
    }
    Some(members)
}

/// Encodes a bounded journal line, rejecting invalid unit text or oversized output.
#[must_use]
pub fn encode_lease(lease: &AppliedLease) -> Option<String> {
    let unit = &lease.unit;
    if !valid_component(&unit.manager)
        || !valid_component(&unit.unit)
        || !valid_component(&unit.cgroup_identity)
        || unit.manager.len() > MAX_LEASE_LINE_BYTES
        || unit.unit.len() > MAX_LEASE_LINE_BYTES
        || unit.cgroup_identity.len() > MAX_LEASE_LINE_BYTES
        || lease.members.len() > MAX_LEASE_MEMBERS
        || lease.members.iter().any(|member| member.pid == 0)
    {
        return None;
    }
    let property = match lease.property {
        Property::CpuWeight => "cpu_weight",
        Property::CpuQuota => "cpu_quota",
        Property::IoWeight => "io_weight",
    };
    let version = if lease.members.is_empty() { "v1" } else { "v2" };
    // One bounded buffer: components and values append in place instead of each allocating a
    // temporary `String` that `format!` then copies.
    let mut line = String::with_capacity(MAX_LEASE_LINE_BYTES);
    line.push_str(version);
    line.push(' ');
    push_component(&mut line, &unit.manager);
    line.push(':');
    push_component(&mut line, &unit.unit);
    line.push(':');
    push_component(&mut line, &unit.cgroup_identity);
    {
        use std::fmt::Write;
        let _ = write!(line, ":{} {property} ", unit.generation);
    }
    push_value(&mut line, &lease.original);
    line.push(' ');
    push_value(&mut line, &lease.applied);
    {
        use std::fmt::Write;
        let _ = write!(
            line,
            " {} {} {}",
            lease.generation, lease.session_token, lease.applied_at_ms
        );
    }
    if !lease.members.is_empty() {
        line.push(' ');
        push_members(&mut line, &lease.members);
    }
    (line.len() <= MAX_LEASE_LINE_BYTES).then_some(line)
}

/// Decodes one bounded journal line, rejecting malformed or invalid unit text.
#[must_use]
pub fn decode_lease(line: &str) -> Option<AppliedLease> {
    if line.len() > MAX_LEASE_LINE_BYTES || line.contains('\n') || line.contains('\r') {
        return None;
    }
    let mut fields = line.split(' ');
    let version = fields.next()?;
    if version != "v1" && version != "v2" {
        return None;
    }
    let mut unit = fields.next()?.split(':');
    let manager = decode_component(unit.next()?)?;
    let name = decode_component(unit.next()?)?;
    let cgroup_identity = decode_component(unit.next()?)?;
    let unit_generation = decode_number(unit.next()?)?;
    if unit.next().is_some() {
        return None;
    }
    let property = match fields.next()? {
        "cpu_weight" => Property::CpuWeight,
        "cpu_quota" => Property::CpuQuota,
        "io_weight" => Property::IoWeight,
        _ => return None,
    };
    let original = decode_value(fields.next()?)?;
    let applied = decode_value(fields.next()?)?;
    let generation = decode_number(fields.next()?)?;
    let session_token = decode_number(fields.next()?)?;
    let applied_at_ms = decode_number(fields.next()?)?;
    let members = if version == "v2" {
        decode_members(fields.next()?)?
    } else {
        Vec::new()
    };
    if fields.next().is_some() {
        return None;
    }
    Some(AppliedLease {
        unit: UnitId {
            manager,
            unit: name,
            cgroup_identity,
            generation: unit_generation,
        },
        property,
        original,
        applied,
        members,
        generation,
        session_token,
        applied_at_ms,
    })
}
