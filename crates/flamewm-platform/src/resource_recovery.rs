//! Bounded recovery planning and conditional restoration.

use std::io;

use flamewm_api::resource_policy::UnitId;

use crate::resource_journal::LockGuard;
use crate::resource_lease::{
    self, AppliedLease, LeaseTable, Property, ReconcileAction, RestoreDecision, RestoreStep, Value,
};

/// An observation of an exact unit incarnation, verified against the journal's boot.
#[derive(Clone, Debug)]
pub struct UnitObservation {
    /// The journaled unit identity.
    pub unit: UnitId,
    /// The verified boot identity.
    pub boot_id: String,
    /// The unit's verified state.
    pub state: Observation,
}

/// The result of observing a unit.
#[derive(Clone, Debug)]
pub enum Observation {
    /// The exact incarnation exists and its readable property states.
    Present(Vec<(Property, Value)>),
    /// The exact incarnation was verified destroyed.
    Gone,
    /// Identity, manager, or state could not be verified.
    Ambiguous,
}

/// A decision for one journaled lease.
#[derive(Clone, Debug)]
pub enum SweepDecision {
    /// Conditionally restore the original state.
    Restore(RestoreStep),
    /// Retire a verified destroyed or already restored lease.
    Drop(AppliedLease),
    /// Preserve an external change and retire the stale lease record.
    Yield(AppliedLease),
    /// Leave an unresolved or live session lease untouched.
    Retain(AppliedLease),
}

/// A bounded set of per-lease recovery decisions.
#[derive(Clone, Debug)]
pub struct SweepPlan {
    /// Decisions in journal order.
    pub decisions: Vec<SweepDecision>,
}

/// Plans recovery without mutating the lease table or manager.
///
/// A journal stamped with another boot, or with no boot identity, names incarnations
/// that cannot be the current ones, so every lease is retained.
#[must_use]
pub fn plan_sweep(
    table: &LeaseTable,
    observed: &[UnitObservation],
    journal_boot: Option<&str>,
    boot_id: &str,
    live_session_tokens: &[u64],
    session_token: u64,
) -> SweepPlan {
    let same_boot = !boot_id.is_empty() && journal_boot == Some(boot_id);
    // Index both inputs once: scanning them per lease made the sweep quadratic.
    let live_tokens: std::collections::BTreeSet<u64> =
        live_session_tokens.iter().copied().collect();
    let mut observed_by_unit: std::collections::BTreeMap<&UnitId, Option<&UnitObservation>> =
        std::collections::BTreeMap::new();
    for entry in observed {
        match observed_by_unit.entry(&entry.unit) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Some(entry));
            }
            // More than one observation for a unit is ambiguous, exactly as the former
            // `matches.next().is_some()` check treated it.
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                slot.insert(None);
            }
        }
    }
    let decisions = resource_lease::reconcile_stale(table, &[], &[], 0)
        .into_iter()
        .map(|action| {
            let lease = match action {
                ReconcileAction::Yield(lease)
                | ReconcileAction::Drop(lease)
                | ReconcileAction::Restore(lease) => lease,
            };
            if !same_boot
                || lease.session_token != session_token
                || live_tokens.contains(&lease.session_token)
            {
                return SweepDecision::Retain(lease);
            }
            let Some(observation) = observed_by_unit.get(&lease.unit).copied().flatten() else {
                return SweepDecision::Retain(lease);
            };
            if observation.boot_id != boot_id {
                return SweepDecision::Retain(lease);
            }
            match &observation.state {
                Observation::Gone => SweepDecision::Drop(lease),
                Observation::Ambiguous => SweepDecision::Retain(lease),
                Observation::Present(values) => {
                    let mut values = values
                        .iter()
                        .filter(|(property, _)| *property == lease.property);
                    let Some((_, value)) = values.next() else {
                        return SweepDecision::Retain(lease);
                    };
                    if values.next().is_some() {
                        return SweepDecision::Retain(lease);
                    }
                    match resource_lease::decide_restore(&lease, value) {
                        RestoreDecision::Restore(_) => {
                            SweepDecision::Restore(RestoreStep { lease })
                        }
                        RestoreDecision::AlreadyOriginal => SweepDecision::Drop(lease),
                        RestoreDecision::Yield(_) => SweepDecision::Yield(lease),
                    }
                }
            }
        })
        .collect();
    SweepPlan { decisions }
}

/// Supplies trusted identity observations and genuine conditional manager restores.
pub trait SweepIo {
    /// Returns the current boot identity and verified live session tokens.
    fn context(&mut self) -> (String, Vec<u64>);
    /// Observes a unit, certifying that its journaled incarnation belongs to the supplied boot.
    fn observe(&mut self, unit: &UnitId, boot_id: &str) -> Observation;
    /// Revalidates identity and atomically restores only if the current state still equals applied.
    ///
    /// # Errors
    /// Returns an error if the manager operation or identity revalidation fails.
    fn restore(&mut self, step: &RestoreStep) -> io::Result<bool>;
}

/// The outcome of a bounded sweep, including any journal failure.
#[derive(Debug)]
pub struct SweepReport {
    /// Caller-supplied monotonic timestamp in milliseconds.
    pub now: u64,
    /// Number of leases retained for later recovery.
    pub remaining: usize,
    /// Number of external conflicts retained for durable disposition.
    pub conflicts: usize,
    /// Number of failed or unsuccessful conditional restores.
    pub restore_failures: usize,
    /// Number of unparsable journal records skipped during the sweep.
    pub skipped_records: usize,
    /// Journal read, validation, or atomic replacement failure.
    pub journal_error: Option<io::Error>,
}

/// Sweeps one session's leases without aborting later steps after a restore failure.
#[must_use]
pub fn run_sweep(
    guard: &LockGuard<'_>,
    io: &mut impl SweepIo,
    now: u64,
    session_token: u64,
) -> SweepReport {
    let mut report = SweepReport {
        now,
        remaining: 0,
        conflicts: 0,
        restore_failures: 0,
        skipped_records: 0,
        journal_error: None,
    };
    let result = (|| -> io::Result<()> {
        let journal = guard.read()?;
        report.skipped_records = journal.skipped_record_lines.len();
        for line_index in &journal.skipped_record_lines {
            flamewm_api::diag_eprintln!(
                "flamewm: skipped invalid resource journal record at line {line_index}"
            );
        }
        report.remaining = journal.records.len();
        let journal_boot = journal.boot_id;
        let lines = journal.records;
        let mut table = LeaseTable::new();
        let mut units = Vec::new();
        for line in &lines {
            let lease = resource_lease::decode_lease(line)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid lease"))?;
            if lease.session_token == session_token && !units.contains(&lease.unit) {
                units.push(lease.unit.clone());
            }
            table
                .insert(lease)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid lease table"))?;
        }
        let (boot_id, live_tokens) = io.context();
        let stamped_boot = journal_boot.clone().unwrap_or_default();
        let observed: Vec<_> = units
            .into_iter()
            .map(|unit| {
                let state = io.observe(&unit, &boot_id);
                UnitObservation {
                    unit,
                    boot_id: stamped_boot.clone(),
                    state,
                }
            })
            .collect();
        let plan = plan_sweep(
            &table,
            &observed,
            journal_boot.as_deref(),
            &boot_id,
            &live_tokens,
            session_token,
        );
        let mut remaining = Vec::new();
        for (line, decision) in lines.into_iter().zip(plan.decisions) {
            let retain = match decision {
                SweepDecision::Drop(_) => false,
                SweepDecision::Yield(_) => {
                    report.conflicts += 1;
                    false
                }
                SweepDecision::Retain(_) => true,
                SweepDecision::Restore(step) => {
                    if let Ok(true) = io.restore(&step) {
                        false
                    } else {
                        report.restore_failures += 1;
                        true
                    }
                }
            };
            if retain {
                remaining.push(line);
            }
        }
        if remaining.len() != report.remaining || report.skipped_records != 0 {
            let stamp = journal_boot
                .as_deref()
                .filter(|stored| *stored == boot_id)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "journal boot identity mismatch")
                })?;
            guard.write(stamp, &remaining)?;
        }
        report.remaining = remaining.len();
        Ok(())
    })();
    report.journal_error = result.err();
    report
}

/// Observation-only sweep backend: never restores and never claims identity.
///
/// Every unit is reported `Ambiguous`, so the sweep retains every lease. Used
/// until the backend gates are proven.
#[derive(Debug)]
pub struct ObservationOnlySweepIo {
    boot_id: String,
}

impl ObservationOnlySweepIo {
    /// Creates an observation-only backend for the supplied boot identity.
    #[must_use]
    pub fn new(boot_id: String) -> Self {
        Self { boot_id }
    }
}

impl SweepIo for ObservationOnlySweepIo {
    fn context(&mut self) -> (String, Vec<u64>) {
        (self.boot_id.clone(), Vec::new())
    }

    fn observe(&mut self, _unit: &UnitId, _boot_id: &str) -> Observation {
        Observation::Ambiguous
    }

    fn restore(&mut self, _step: &RestoreStep) -> io::Result<bool> {
        Ok(false)
    }
}
