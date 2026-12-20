//! Systemd-backed [`SweepIo`]: identity-proven observation and conditional restoration.
//!
//! Observations use [`ReadAccess`], which carries no mutation power. Restores need a
//! [`RestoreGate`], which only `resource_supervisor` mints, after its capability and session checks
//! pass and while the journal lock is held, and which only this sweep receives. A restore is only
//! attempted for a FlameWM-named scope whose recorded value the journal says this session changed.
//!
//! The backend offers no atomic compare-and-set. Restoration re-proves the incarnation and compares
//! the applied value immediately before the single `RestoreWeight` write; a change landing between
//! that read and the write is not detected.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::resource_policy::UnitId as LeasedUnit;
use flamewm_platform::resource_journal::Journal;
use flamewm_platform::resource_lease::{MemberIdentity, Property, RestoreStep, Value};
use flamewm_platform::resource_recovery::{Observation, SweepIo};
use rustix::fs::{Mode, OFlags};

use crate::process_identity::{CgroupMembership, cgroup_membership, read_identity, same_process};
use crate::resource_backend::{
    Op, Outcome, OwnedUnit, QUOTA_UNSET, ReadAccess, Reason, ResourceBackend, RestoreGate, Ticket,
    UnitId, UnitProps,
};

const BOOT_ID_PATH: &str = "/proc/sys/kernel/random/boot_id";
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
/// Prefix of every scope this backend creates; restores never touch any other unit.
const FLAMEWM_SCOPE_PREFIX: &str = "flamewm-";
const FLAMEWM_SCOPE_SUFFIX: &str = ".scope";
const BOOT_ID_MAX_BYTES: u64 = 64;
const PROCS_MAX_BYTES: u64 = 16 * 1024;
/// Longer than the backend's own five-second operation timeout, so the backend expires first.
const OP_WAIT: Duration = Duration::from_secs(6);
/// First pause between backend polls, doubled up to [`POLL_INTERVAL_MAX`]: a completion that
/// lands immediately is seen at once, while a slow operation costs a few dozen wakeups, not
/// thousands, over the six-second wait.
const POLL_INTERVAL: Duration = Duration::from_millis(2);
const POLL_INTERVAL_MAX: Duration = Duration::from_millis(50);
/// Systemd's accepted `CPUWeight` range.
const WEIGHT_RANGE: std::ops::RangeInclusive<u16> = 1..=10_000;

/// Blocking [`SweepIo`] over the systemd user manager.
///
/// The backend must be used by this sweep alone while it runs: waiting on one ticket discards
/// completions for any other ticket.
pub struct SystemdSweepIo<'a, B> {
    backend: &'a mut B,
    gate: RestoreGate,
    journal: &'a Journal,
    boot_id: String,
    started: Instant,
}

/// A re-proven leased incarnation and the values read from it.
struct Incarnation {
    control_group: String,
    /// `None` when the manager reports no readable weight.
    cpu_weight: Option<u64>,
    /// Raw `CPUQuotaPerSecUSec`; [`QUOTA_UNSET`] when no quota is configured.
    cpu_quota: Option<u64>,
}

impl Incarnation {
    /// The journal-comparable state of a restorable property, or `None` when it is unreadable.
    fn value(&self, property: Property) -> Option<Value> {
        match property {
            Property::CpuWeight => self.cpu_weight.map(Value::U64),
            Property::CpuQuota => self.cpu_quota.map(|raw| {
                if raw == QUOTA_UNSET {
                    Value::Unset
                } else {
                    Value::U64(raw)
                }
            }),
            Property::IoWeight => None,
        }
    }
}

impl<'a, B: ResourceBackend> SystemdSweepIo<'a, B> {
    /// Creates a sweep backend around the restore gate the supervisor minted for this sweep.
    ///
    /// `journal` supplies the session liveness markers that `context` probes.
    #[must_use]
    pub fn new(backend: &'a mut B, gate: RestoreGate, journal: &'a Journal) -> Self {
        Self {
            backend,
            gate,
            journal,
            boot_id: String::new(),
            started: Instant::now(),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Polls the backend until the ticket completes or `OP_WAIT` elapses.
    fn await_ticket(&mut self, ticket: Ticket) -> Option<Outcome> {
        let deadline = self
            .now_ms()
            .saturating_add(u64::try_from(OP_WAIT.as_millis()).unwrap_or(u64::MAX));
        let mut pause = POLL_INTERVAL;
        loop {
            let now = self.now_ms();
            let found = self
                .backend
                .poll(now)
                .into_iter()
                .find(|completion| completion.ticket == ticket)
                .map(|completion| completion.result);
            if found.is_some() {
                return found;
            }
            if now >= deadline {
                return None;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(POLL_INTERVAL_MAX);
        }
    }

    /// Re-proves that `unit` is the exact incarnation recorded by the lease, and reads its weight.
    ///
    /// Requires the boot identity read by `context`. When `members` is non-empty, at least one
    /// recorded `(pid, start time)` must still be a live member. A missing unit is `Gone`; every
    /// other uncertainty is `Ambiguous`.
    fn verify(
        &mut self,
        unit: &LeasedUnit,
        members: &[MemberIdentity],
    ) -> Result<Incarnation, Observation> {
        if self.boot_id.is_empty() {
            return Err(Observation::Ambiguous);
        }
        let name = UnitId::new(&unit.unit).ok_or(Observation::Ambiguous)?;
        let ticket = self
            .backend
            .submit(Op::ReadUnit {
                access: ReadAccess,
                unit: name,
            })
            .map_err(|_| Observation::Ambiguous)?;
        match self.await_ticket(ticket) {
            Some(Outcome::UnitProps(props)) => {
                prove(unit, props, members).ok_or(Observation::Ambiguous)
            }
            Some(Outcome::Failed(Reason::NoSuchUnit)) => Err(Observation::Gone),
            _ => Err(Observation::Ambiguous),
        }
    }
}

/// Checks that the observed unit and its member processes match the lease's recorded identity.
fn prove(
    unit: &LeasedUnit,
    props: UnitProps,
    expected_members: &[MemberIdentity],
) -> Option<Incarnation> {
    let UnitProps {
        control_group,
        cpu_weight,
        cpu_quota_per_second,
        ..
    } = props;
    let control_group = control_group.filter(|group| *group == unit.cgroup_identity)?;
    let directory = cgroup_directory(&control_group)?;
    let procs = read_bounded(&directory.join("cgroup.procs"), PROCS_MAX_BYTES).ok()?;
    let expected = CgroupMembership::Unit {
        name: unit.unit.clone(),
        path: control_group.clone(),
    };
    let mut members = 0_usize;
    let mut matched = expected_members.is_empty();
    for line in procs.lines() {
        let pid: i32 = line.trim().parse().ok()?;
        let identity = read_identity(pid).ok()?;
        if cgroup_membership(&identity) != expected || !same_process(&identity) {
            return None;
        }
        let pid = u32::try_from(identity.pid).ok()?;
        if expected_members
            .iter()
            .any(|member| member.pid == pid && member.start_time == identity.start_time_ticks)
        {
            matched = true;
        }
        members += 1;
    }
    (members > 0 && matched).then_some(Incarnation {
        control_group,
        cpu_weight,
        cpu_quota: cpu_quota_per_second,
    })
}

impl<B: ResourceBackend> SweepIo for SystemdSweepIo<'_, B> {
    fn context(&mut self) -> (String, Vec<u64>) {
        if let Ok(live) = self.journal.live_session_tokens() {
            self.boot_id = current_boot_id();
            (self.boot_id.clone(), live)
        } else {
            // Fail closed: with no marker listing, nothing is provably dead. An empty boot
            // identity makes the sweep retain every lease and the audit wrapper refuse.
            self.boot_id.clear();
            (String::new(), Vec::new())
        }
    }

    fn observe(&mut self, unit: &LeasedUnit, boot_id: &str) -> Observation {
        if boot_id != self.boot_id {
            return Observation::Ambiguous;
        }
        match self.verify(unit, &[]) {
            Ok(incarnation) => Observation::Present(
                [Property::CpuWeight, Property::CpuQuota]
                    .into_iter()
                    .filter_map(|property| {
                        incarnation.value(property).map(|value| (property, value))
                    })
                    .collect(),
            ),
            Err(observation) => observation,
        }
    }

    fn restore(&mut self, step: &RestoreStep) -> io::Result<bool> {
        let lease = &step.lease;
        if !is_flamewm_scope(&lease.unit.unit) {
            return Ok(false);
        }
        let Ok(current) = self.verify(&lease.unit, &lease.members) else {
            return Ok(false);
        };
        if current.value(lease.property).as_ref() != Some(&lease.applied) {
            return Ok(false);
        }
        let name = UnitId::new(&lease.unit.unit)
            .ok_or_else(|| io::Error::other("leased unit name rejected"))?;
        let owned = OwnedUnit::new(name, current.control_group);
        // Unknown properties fall through to retention: nothing is written for them.
        let submitted = match lease.property {
            Property::CpuWeight => {
                let weight: Option<u16> = match &lease.original {
                    Value::Unset => None,
                    Value::U64(weight) => match u16::try_from(*weight) {
                        Ok(weight) if WEIGHT_RANGE.contains(&weight) => Some(weight),
                        _ => return Ok(false),
                    },
                    Value::Inherited => return Ok(false),
                };
                self.backend.submit(Op::RestoreWeight {
                    gate: &self.gate,
                    unit: &owned,
                    weight,
                })
            }
            Property::CpuQuota => {
                let per_second_usec: Option<u64> = match &lease.original {
                    Value::Unset => None,
                    Value::U64(quota) if *quota > 0 && *quota != QUOTA_UNSET => Some(*quota),
                    _ => return Ok(false),
                };
                self.backend.submit(Op::RestoreQuota {
                    gate: &self.gate,
                    unit: &owned,
                    per_second_usec,
                })
            }
            Property::IoWeight => return Ok(false),
        };
        let ticket = submitted.map_err(|_| io::Error::other("resource backend busy"))?;
        match self.await_ticket(ticket) {
            Some(Outcome::Applied) => Ok(true),
            Some(_) => Err(io::Error::other("conditional restore rejected")),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "resource operation timed out",
            )),
        }
    }
}

/// Reports whether a leased unit is a scope named by this backend, the only kind a restore may touch.
fn is_flamewm_scope(unit: &str) -> bool {
    unit.starts_with(FLAMEWM_SCOPE_PREFIX) && unit.ends_with(FLAMEWM_SCOPE_SUFFIX)
}

/// Reads a regular file without following symlinks, failing when it exceeds `limit` bytes.
fn read_bounded(path: &Path, limit: u64) -> io::Result<String> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut text = String::new();
    File::from(fd)
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if u64::try_from(text.len()).is_ok_and(|len| len <= limit) {
        Ok(text)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds bound",
        ))
    }
}

/// Returns the kernel boot identity, or an empty string when it cannot be validated.
pub(crate) fn current_boot_id() -> String {
    read_bounded(Path::new(BOOT_ID_PATH), BOOT_ID_MAX_BYTES)
        .ok()
        .map(|raw| raw.trim_end_matches('\n').to_owned())
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .unwrap_or_default()
}

/// Maps an absolute unified-hierarchy path to its directory, rejecting any non-normal component.
fn cgroup_directory(group: &str) -> Option<PathBuf> {
    let relative = Path::new(group);
    let valid = relative.is_absolute()
        && relative
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)));
    valid.then(|| Path::new(CGROUP_ROOT).join(group.trim_start_matches('/')))
}
