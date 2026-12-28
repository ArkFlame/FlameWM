//! Off-thread owner that drives the resource coordinator against a backend.
//!
//! The runner is the only place where coordinator actions meet the backend. Supervision runs on
//! the runner thread, never on the compositor thread. A `MutationGate` cannot be constructed
//! without a supervisor recovery proof, so weight mutations stay closed unless supervision minted
//! authority. Without authority the runner submits nothing. With authority it actuates only scopes
//! it registered itself, and only after a write-ahead lease record reaches the journal. Reads need
//! only `ReadAccess`. Quotas follow the same rule and additionally need a `QuotaGate`; they are
//! applied only to lone, childless app scopes that are background and unlimited. Each refused read
//! or release becomes a failed acknowledgement, which keeps the coordinator fail-closed. Any
//! refusal sets the `degraded` flag; nothing panics.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::ops::RangeInclusive;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flamewm_api::paths::XdgDirs;
use flamewm_api::ports::FdEvents;
use flamewm_api::resource_mailbox::{FactSource, Receiver, Wakeup};
use flamewm_api::resource_policy::{PriorityClass, UnitId, WindowResourceSnapshot};
use flamewm_api::resource_sampler::{
    Context, Counter, Decision, Input, LeaseToken, PsiState, QuotaChange, Release, Stamp,
};
use flamewm_api::resource_status::{
    Availability, CapabilitiesSummary, ResourceStatus, RestoreHealth, StatusSlot,
};
use flamewm_api::resource_worker::{Action, Coordinator, Prefs};
use flamewm_dbus_reactor::BusWatch;
use flamewm_platform::resource_journal::{Journal, SessionMarker};
use flamewm_platform::resource_lease::{
    AppliedLease, MAX_LEASE_MEMBERS, MemberIdentity, Property, Value, encode_lease,
};
use flamewm_reactor::BorrowedRawFd;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd};

use crate::process_identity::{is_app_scope, read_identity};
use crate::resource_backend::{
    Completion, NoopResourceBackend, Op, Outcome, OwnedUnit, QUOTA_UNSET, ReadAccess, Reason,
    ResourceBackend, Ticket, UnitId as ScopeName, UnitProps,
};
use crate::resource_capabilities;
use crate::resource_conflicts::ConflictFeed;
use crate::resource_facts::{
    LinuxFactSource, TrackedUnit, cgroup_dir, isolated_member, read_usage,
};
use crate::resource_supervisor::{Authority, Refusal, Refused, restore_stale, supervise};
use crate::resource_sweep_io::{SystemdSweepIo, current_boot_id};
use crate::resource_systemd_backend::SystemdResourceBackend;

/// Demotion debounce handed to each per-session policy. No value is specified by the
/// design documents yet; this is a placeholder to be confirmed before enabling control.
const DEMOTION_MS: u64 = 5_000;
/// Longest idle wait. Every source that can wake the runner is in the wait set (the mailbox, the stop
/// request, the bus descriptors) or has its deadline there, so this only bounds how long a missed
/// edge can go unnoticed.
const IDLE_CAP: Duration = Duration::from_secs(1);
/// Longest wait when the mailbox has no readiness descriptor and bus descriptors cannot be polled.
const FALLBACK_CAP: Duration = Duration::from_millis(250);
/// Longest time the handle waits for the thread to finish on drop. Restores may still be settling
/// after this, which detaches the thread; their leases stay journaled for the next session's sweep.
const SHUTDOWN_DEADLINE: Duration = Duration::from_millis(500);
/// Longest time shutdown waits for restores. A restore missed here stays journaled, so the next
/// session's sweep restores it conditionally.
const RESTORE_DEADLINE: Duration = Duration::from_secs(6);
/// First pause between settle passes during shutdown, doubled up to [`SETTLE_PAUSE_MAX`].
/// Restores usually complete on the first pass; the backoff only slows the poll for the
/// remaining wait inside [`RESTORE_DEADLINE`].
const SETTLE_PAUSE: Duration = Duration::from_millis(5);
const SETTLE_PAUSE_MAX: Duration = Duration::from_millis(50);
/// Upper bound on actions processed per wakeup, guarding against feedback loops.
const MAX_STEPS: usize = 256;
/// Most actions kept across drains when a step cap leaves some unprocessed.
const MAX_CARRIED: usize = 4_096;
/// Systemd's accepted `CPUWeight` range.
const WEIGHT_RANGE: RangeInclusive<u16> = 1..=10_000;
/// How long a registered scope may stay absent from the latest snapshot before it is forgotten.
const OWNED_GRACE_MS: u64 = 30_000;
/// Backoff before a refused lease begin, weight write, quota write or clear is attempted again.
const RETRY_BACKOFF_MS: u64 = 5_000;
/// Microseconds per second, the unit of `CPUQuotaPerSecUSec`.
const SECOND_USEC: u64 = 1_000_000;
/// Smallest `CPUQuotaPerSecUSec` systemd accepts.
const MIN_QUOTA_PER_SEC_USEC: u64 = 1_000;
/// Byte cap on one `cgroup.procs` read while capturing a lease's member incarnations.
const MEMBERS_MAX_BYTES: u64 = 4_096;

/// Owns the runner thread. Dropping the handle requests a stop and joins within a deadline.
pub struct RunnerHandle {
    stop: Arc<AtomicBool>,
    /// Shares the runner's stop descriptor; written so a runner blocked in `poll` wakes at once.
    stop_wake: OwnedFd,
    finished: Option<mpsc::Receiver<()>>,
    thread: Option<JoinHandle<()>>,
}

impl RunnerHandle {
    /// Requests shutdown without waiting for the thread to finish.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        // A full counter means a wake is already pending, so a refused write needs no handling.
        let _ = rustix::io::write(&self.stop_wake, &1u64.to_ne_bytes());
    }
}

impl Drop for RunnerHandle {
    fn drop(&mut self) {
        self.request_stop();
        let (Some(finished), Some(thread)) = (self.finished.take(), self.thread.take()) else {
            return;
        };
        // The runner holds the sender until it exits, so disconnection means it has finished.
        // On timeout the thread is detached rather than blocking the caller; it keeps settling
        // restores in the background and anything it misses is restored by the next sweep.
        if !matches!(
            finished.recv_timeout(SHUTDOWN_DEADLINE),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            let _ = thread.join();
        }
    }
}

/// Starts the runner thread. Supervision and backend setup run on that thread, so the caller
/// never blocks on the bus or the journal. Disabled prefs keep the runner inert, after a restore-only
/// sweep of any leases an earlier enabled session journaled.
///
/// # Errors
///
/// Returns the operating system error when the thread cannot be created.
pub fn spawn(
    prefs: Prefs,
    receiver: Receiver<WindowResourceSnapshot, ()>,
    facts: LinuxFactSource,
    status: StatusSlot,
) -> io::Result<RunnerHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_wake = eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)?;
    let handle_wake = stop_wake.try_clone()?;
    let degraded = Arc::new(AtomicBool::new(false));
    let (finished_tx, finished_rx) = mpsc::channel();
    let thread_stop = Arc::clone(&stop);
    let thread_degraded = Arc::clone(&degraded);
    let thread = thread::Builder::new()
        .name("flamewm-resource-runner".to_owned())
        .spawn(move || {
            // One monotonic origin for every timestamp this thread gives a backend or the sweep.
            let origin = Instant::now();
            let supervision = supervise_runner(prefs, origin);
            if supervision.refused.is_some() {
                thread_degraded.store(true, Ordering::Release);
            }
            let boot_id = if supervision.authority.is_some() {
                current_boot_id()
            } else {
                String::new()
            };
            let runner = Runner {
                backend: supervision.backend,
                facts,
                conflict_feed: ConflictFeed::connect(),
                prefs,
                authority: supervision.authority,
                journal: supervision.journal,
                boot_id,
                _refused: supervision.refused,
                _session: supervision.session,
                started: origin,
                coordinator: None,
                stamp: None,
                next_wake_us: None,
                degraded: thread_degraded,
                status,
                conflict: false,
                fullscreen_active: false,
                last_published: None,
                owned: BTreeMap::new(),
                owned_absent: BTreeMap::new(),
                retry_after: BTreeMap::new(),
                targets: BTreeMap::new(),
                cap_candidates: BTreeSet::new(),
                tracked: BTreeSet::new(),
                leases: BTreeMap::new(),
                quotas: BTreeMap::new(),
                pending: Vec::new(),
                carried: VecDeque::new(),
            };
            runner.run(receiver, thread_stop, stop_wake, finished_tx);
        })?;
    Ok(RunnerHandle {
        stop,
        stop_wake: handle_wake,
        finished: Some(finished_rx),
        thread: Some(thread),
    })
}

/// What the runner thread holds after the supervision attempt.
struct Supervision {
    /// The backend for runner operations: systemd when authority was minted, otherwise inert.
    backend: Box<dyn ResourceBackend>,
    authority: Option<Authority>,
    /// The journal the authority's leases are written to. Present only with authority.
    journal: Option<Journal>,
    /// Kept alive until the runner stops, so a session marker keeps guarding this session.
    refused: Option<Refused>,
    /// Liveness mark of a restore-only disabled session; `None` when nothing was journaled.
    session: Option<SessionMarker>,
}

impl Supervision {
    /// No authority, no journal and no session: every runner operation stays closed.
    fn inert(refused: Option<Refused>) -> Self {
        Self {
            backend: Box::new(NoopResourceBackend::default()),
            authority: None,
            journal: None,
            refused,
            session: None,
        }
    }
}

/// Runs supervision on the runner thread. A refusal leaves the runner degraded and read-only.
fn supervise_runner(prefs: Prefs, origin: Instant) -> Supervision {
    if !prefs.enabled {
        return match restore_disabled(origin) {
            Ok(session) => Supervision {
                session,
                ..Supervision::inert(None)
            },
            Err(refused) => Supervision::inert(Some(refused)),
        };
    }
    try_supervise(prefs, origin).unwrap_or_else(|refused| Supervision::inert(Some(refused)))
}

/// Reverts leases journaled by an earlier enabled session while resource control is off.
///
/// Without journaled records this opens the private journal directory and returns, with no bus
/// connection and no capability probe. With records it connects one systemd backend for the
/// restore-only sweep and mints no mutation authority.
fn restore_disabled(origin: Instant) -> Result<Option<SessionMarker>, Refused> {
    let dirs = XdgDirs::from_env();
    let runtime = dirs.runtime_dir().ok_or(Refusal::Io)?;
    let journal = Journal::open_existing(runtime).map_err(|_| Refusal::Io)?;
    // An unreadable journal may hold leases, so only a readable empty one skips the sweep.
    let readable_empty = journal
        .try_lock()
        .and_then(|guard| guard.read())
        .is_ok_and(|snapshot| snapshot.records.is_empty());
    if readable_empty {
        return Ok(None);
    }
    let mut sweep_backend =
        SystemdResourceBackend::connect().map_err(|_| Refusal::ManagerCapability)?;
    let capabilities = resource_capabilities::probe();
    restore_stale(
        &journal,
        &capabilities,
        |gate| SystemdSweepIo::new(&mut sweep_backend, gate, &journal),
        origin,
    )
}

/// Connects the systemd backends and mints authority. Setup failures are refusals as well.
fn try_supervise(prefs: Prefs, origin: Instant) -> Result<Supervision, Refused> {
    let dirs = XdgDirs::from_env();
    let runtime = dirs.runtime_dir().ok_or(Refusal::Io)?;
    let journal = Journal::open(runtime).map_err(|_| Refusal::Io)?;
    // The probe backend is the one `supervise` drives; the sweep needs its own because
    // `SystemdSweepIo` holds its backend mutably for the whole sweep.
    let mut probe = SystemdResourceBackend::connect().map_err(|_| Refusal::ManagerCapability)?;
    let mut sweep_backend =
        SystemdResourceBackend::connect().map_err(|_| Refusal::ManagerCapability)?;
    let capabilities = resource_capabilities::probe();
    let outcome = supervise(
        &journal,
        &capabilities,
        prefs,
        &mut probe,
        |gate| SystemdSweepIo::new(&mut sweep_backend, gate, &journal),
        origin,
    );
    Ok(match outcome {
        Ok(authority) => Supervision {
            backend: Box::new(probe),
            authority: Some(authority),
            journal: Some(journal),
            refused: None,
            session: None,
        },
        Err(refused) => Supervision::inert(Some(refused)),
    })
}

/// A submitted operation whose completion the runner must interpret.
enum Pending {
    /// Original weight read for a unit about to be leased.
    Read { unit: UnitId, target: u16 },
    /// Weight write for a leased unit.
    Set { unit: UnitId, weight: u16 },
    /// Restoration of a leased unit's original weight.
    Restore { unit: UnitId },
    /// Read-back before restoring a leased weight.
    RestoreRead { unit: UnitId },
    /// Read-back of a unit that requested a quota. The write waits for its validation.
    QuotaRead { unit: UnitId },
    /// Quota write for a unit whose write-ahead record has been journaled.
    QuotaSet { unit: UnitId },
    /// Restoration of a quota lease by clearing its quota.
    QuotaClear { unit: UnitId },
    /// Read-back before restoring a quota lease.
    QuotaRestoreRead { unit: UnitId },
    /// Read-back of a scope named by a snapshot. It is adopted only if its control group matches
    /// `identity`, the same check a lease needs.
    Adopt { name: String, identity: String },
}

impl Pending {
    /// The policy unit this operation concerns; adoption read-backs concern no policy unit yet.
    fn unit(&self) -> Option<&UnitId> {
        match self {
            Self::Read { unit, .. }
            | Self::Set { unit, .. }
            | Self::Restore { unit }
            | Self::RestoreRead { unit }
            | Self::QuotaRead { unit }
            | Self::QuotaSet { unit }
            | Self::QuotaClear { unit }
            | Self::QuotaRestoreRead { unit } => Some(unit),
            Self::Adopt { .. } => None,
        }
    }
}

/// A journaled weight lease held by this session for one policy unit.
struct Lease {
    /// The weight before the first mutation; `None` means the property was unset.
    original: Option<u16>,
    /// The weight recorded in the journal. Written before any write that uses it.
    target: u16,
    /// The weight last confirmed by the manager, if any.
    confirmed: Option<u16>,
    /// Set once the original weight has been restored.
    restored: bool,
    /// The encoded journal record for the current `original` and `target`.
    line: String,
    /// Member incarnations captured once when the lease began, reused when a retarget rewrites
    /// `line` so that no extra cgroup read is needed.
    members: Vec<MemberIdentity>,
    /// Earliest millisecond at which a refused weight write may be submitted again.
    retry_after_ms: u64,
}

/// Where a quota lease stands in its lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuotaPhase {
    /// Validation and the quota write are in flight; the sampler awaits its acknowledgement.
    Requested,
    /// The quota is confirmed and acknowledged to the sampler.
    Applied,
    /// The quota must be cleared. The lease and its record stay until the clear is confirmed.
    Releasing,
    /// The request failed after the sampler was already told `QuotaAck { ok: false }`, so it never
    /// held this lease. The quota may still be in place, so it is cleared, then the record is
    /// dropped without a `ReleaseAck`.
    Abandoned,
}

/// A runner-owned quota lease. Its journal record exists from before the quota write until a
/// confirmed clear removes it, so a crash leaves a record that the next sweep can act on.
struct QuotaLease {
    /// Stamp and token echoed in acknowledgements to the sampler.
    stamp: Stamp,
    lease: LeaseToken,
    /// The quota applied, in microseconds of CPU time per second.
    per_second_usec: u64,
    /// The journal record, present once it has been written.
    line: Option<String>,
    phase: QuotaPhase,
    /// Earliest millisecond at which a refused clear may be submitted again.
    retry_after_ms: u64,
}

/// Runner-thread state: coordinator, backend, journaled leases and the in-flight operations.
struct Runner {
    backend: Box<dyn ResourceBackend>,
    facts: LinuxFactSource,
    /// Bus pumps that feed the conflict observations inside `facts`; drained every turn.
    conflict_feed: ConflictFeed,
    prefs: Prefs,
    authority: Option<Authority>,
    /// Lease journal; present exactly when authority was minted.
    journal: Option<Journal>,
    /// Boot identity stamped on every lease record; empty when unavailable.
    boot_id: String,
    /// Liveness guard for a refused session; never read, only held.
    _refused: Option<Refused>,
    /// Liveness mark kept by a restore-only disabled session; never read, only held.
    _session: Option<SessionMarker>,
    started: Instant,
    coordinator: Option<Coordinator>,
    stamp: Option<Stamp>,
    next_wake_us: Option<u64>,
    degraded: Arc<AtomicBool>,
    status: StatusSlot,
    /// Set by a forced release, cleared by the next snapshot that re-establishes the plan.
    conflict: bool,
    /// Immediate fullscreen projection from the latest policy plan.
    fullscreen_active: bool,
    last_published: Option<ResourceStatus>,
    /// Scopes this runner created, keyed by manager unit name. Shared units never appear here.
    owned: BTreeMap<String, OwnedUnit>,
    /// Milliseconds at which each registered scope went missing from the latest snapshot.
    /// Present only while the scope is absent; a reappearing scope is removed from this map.
    owned_absent: BTreeMap<String, u64>,
    /// Earliest millisecond at which a unit whose lease begin was refused may be read again.
    retry_after: BTreeMap<UnitId, u64>,
    /// Desired weight per policy unit from the latest plan. Units absent from it are restored.
    targets: BTreeMap<UnitId, u16>,
    /// Units the latest plan marks background and quota-eligible. Only these may be tracked.
    cap_candidates: BTreeSet<UnitId>,
    /// Units the facts source currently tracks as quota candidates.
    tracked: BTreeSet<UnitId>,
    /// Weight leases this session holds, keyed by policy unit.
    leases: BTreeMap<UnitId, Lease>,
    /// Quota leases this session requested or holds, keyed by policy unit.
    quotas: BTreeMap<UnitId, QuotaLease>,
    /// Submitted operations awaiting completion.
    pending: Vec<(Ticket, Pending)>,
    /// Coordinator actions left unprocessed by the step cap; they run first on the next drain.
    carried: VecDeque<Action>,
}

impl Runner {
    fn run(
        mut self,
        receiver: Receiver<WindowResourceSnapshot, ()>,
        stop: Arc<AtomicBool>,
        stop_wake: OwnedFd,
        _finished: mpsc::Sender<()>,
    ) {
        // Readiness is granted only by minted authority, which exists only after a clean sweep.
        self.facts.set_recovery_ready(self.authority.is_some());
        while !stop.load(Ordering::Acquire) {
            let now_us = self.now_us();
            let wake = self.wait_for_wake(&receiver, &stop_wake, now_us);
            let completions = self.backend.poll(now_us / 1000);
            self.conflict_feed
                .turn(self.facts.conflicts_mut(), Instant::now());
            let mut queue = VecDeque::from(self.complete(completions));

            // Urgent messages carry no unit identity, so any of them, or an overflow of the
            // urgent lane, requests a release of everything. The flag is then cleared so the
            // next snapshot can re-establish the plan.
            if wake.release_all || !wake.urgent.is_empty() {
                self.conflict = true;
                if let Some(coordinator) = self.coordinator.as_mut() {
                    queue.extend(coordinator.on_conflict(true));
                    let _ = coordinator.on_conflict(false);
                }
            }
            if let Some(snapshot) = wake.latest {
                queue.extend(self.on_snapshot(snapshot, now_us));
            }
            queue.extend(self.tick(now_us));
            self.drain(queue, now_us);
            self.prune_owned(now_us / 1000);
            let reconciled = self.reconcile(now_us);
            self.drain(reconciled.into(), now_us);
            self.publish_status();
            if wake.closed {
                break;
            }
        }
        // Stop releases every lease through the coordinator's shutdown plan, so the release
        // happens before the authority and refusal guards drop with `self`.
        let queue = self
            .coordinator
            .as_mut()
            .map_or_else(VecDeque::new, |coordinator| {
                VecDeque::from(coordinator.on_shutdown())
            });
        let now_us = self.now_us();
        self.drain(queue, now_us);
        self.settle_restores();
        self.publish_status();
    }

    fn on_snapshot(&mut self, snapshot: WindowResourceSnapshot, now_us: u64) -> Vec<Action> {
        let new_session = self
            .stamp
            .as_ref()
            .is_none_or(|stamp| stamp.session != snapshot.session);
        if new_session {
            // Quota leases outlive their sampler unless released here, so no cap stays applied
            // with no owner to clear it. Releases run first, matching the shutdown order.
            self.release_quotas();
            // Desired weights are coordinator-owned state, so drop the replaced session's
            // targets before the new coordinator installs its plan: a dropped plan action must
            // not leave stale-session weights for `reconcile` to apply. Weight leases stay
            // journaled in `self.leases`; `reconcile` restores those absent from the new plan
            // (removing each journal line only after its restore write) and reuses the rest.
            self.targets.clear();
            self.cap_candidates.clear();
            self.fullscreen_active = false;
            self.coordinator = Some(Coordinator::new(
                snapshot.session.clone(),
                DEMOTION_MS,
                self.prefs,
            ));
        }
        self.stamp = Some(Stamp {
            session: snapshot.session.clone(),
            generation: snapshot.generation,
        });
        self.conflict = false;
        self.adopt_app_scopes(&snapshot);
        self.track_absence(&snapshot, now_us / 1000);
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| {
                coordinator.on_snapshot(&snapshot, now_us / 1000)
            })
    }

    /// Queues a read-back for each `flamewm-app-*.scope` in this snapshot that is not yet
    /// registered with its current control group. `complete` registers the scope only when the
    /// read-back reports that same control group, so a reused unit name cannot inherit a stale
    /// identity. The launcher created each scope before exec; nothing here moves a PID.
    fn adopt_app_scopes(&mut self, snapshot: &WindowResourceSnapshot) {
        for app in &snapshot.apps {
            let Some(unit) = app.unit.as_ref() else {
                continue;
            };
            if !is_app_scope(&unit.unit) || unit.cgroup_identity.is_empty() {
                continue;
            }
            let Some(scope) = ScopeName::new(&unit.unit) else {
                continue;
            };
            let registered = self
                .owned
                .get(&unit.unit)
                .is_some_and(|owned| owned.control_group() == unit.cgroup_identity.as_str());
            let queued = self.pending.iter().any(
                |(_, pending)| matches!(pending, Pending::Adopt { name, .. } if *name == unit.unit),
            );
            if registered || queued {
                continue;
            }
            submit(
                self.backend.as_mut(),
                &mut self.pending,
                Op::ReadUnit {
                    access: ReadAccess,
                    unit: scope,
                },
                Pending::Adopt {
                    name: unit.unit.clone(),
                    identity: unit.cgroup_identity.clone(),
                },
            );
        }
    }

    /// Marks when each registered scope went missing from this snapshot, which is the complete
    /// inventory. A scope present again loses its mark, so only continuous absence counts.
    fn track_absence(&mut self, snapshot: &WindowResourceSnapshot, now_ms: u64) {
        let present: BTreeSet<&str> = snapshot
            .apps
            .iter()
            .filter_map(|app| app.unit.as_ref())
            .map(|unit| unit.unit.as_str())
            .collect();
        for name in self.owned.keys() {
            if present.contains(name.as_str()) {
                self.owned_absent.remove(name);
            } else {
                self.owned_absent.entry(name.clone()).or_insert(now_ms);
            }
        }
    }

    /// Forgets registered scopes absent for the grace period that hold no lease and no in-flight
    /// operation. A scope with a weight or quota lease stays until that lease is restored.
    fn prune_owned(&mut self, now_ms: u64) {
        let stale: Vec<String> =
            self.owned_absent
                .iter()
                .filter(|(name, since)| {
                    now_ms.saturating_sub(**since) >= OWNED_GRACE_MS
                        && !self.leases.keys().any(|id| id.unit == **name)
                        && !self.quotas.keys().any(|id| id.unit == **name)
                        && !self.pending.iter().any(|(_, pending)| {
                            pending.unit().is_some_and(|unit| unit.unit == **name)
                        })
                })
                .map(|(name, _)| name.clone())
                .collect();
        for name in stale {
            self.owned.remove(&name);
            self.owned_absent.remove(&name);
        }
    }

    fn drain(&mut self, mut queue: VecDeque<Action>, now_us: u64) {
        // Actions left over by an earlier drain run first, so none is lost to the step cap.
        if !self.carried.is_empty() {
            let mut carried = std::mem::take(&mut self.carried);
            carried.append(&mut queue);
            queue = carried;
        }
        let mut steps = 0_usize;
        while let Some(action) = queue.pop_front() {
            if steps == MAX_STEPS {
                queue.push_front(action);
                self.degraded.store(true, Ordering::Release);
                break;
            }
            steps += 1;
            let next = match action {
                // Clears the desired state; `reconcile` restores every lease it no longer needs.
                Action::ReleaseAll => {
                    self.fullscreen_active = false;
                    self.targets.clear();
                    self.cap_candidates.clear();
                    Vec::new()
                }
                // Records the desired weights and quota candidates. Without authority or a
                // registered scope, `reconcile` submits nothing for them.
                Action::ApplyPolicy(plan) => {
                    self.fullscreen_active = plan.fullscreen_active;
                    self.cap_candidates = plan
                        .units
                        .iter()
                        .filter(|(_, unit)| {
                            unit.cap_eligible && unit.class == PriorityClass::Background
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    self.targets = match self.prefs.class_weights {
                        Some(weights) => plan
                            .units
                            .iter()
                            .map(|(id, unit)| (id.clone(), weights.weight(unit.class)))
                            .collect(),
                        None => BTreeMap::new(),
                    };
                    Vec::new()
                }
                Action::ReadFacts { .. } => self.read_facts(now_us),
                Action::Sample(decision) => self.sample(decision, now_us),
            };
            queue.extend(next);
        }
        // The rest waits, in order, for the next drain. The bound stops a feedback loop from
        // growing it without limit; anything beyond it is dropped and flags the runner degraded.
        if queue.len() > MAX_CARRIED {
            queue.truncate(MAX_CARRIED);
            self.degraded.store(true, Ordering::Release);
        }
        self.carried = queue;
    }

    fn read_facts(&mut self, now_us: u64) -> Vec<Action> {
        let Some(stamp) = self.stamp.clone() else {
            return Vec::new();
        };
        self.sync_tracking();
        // Readiness and quota opt-in are intersected again by the coordinator. Quota needs the
        // supervisor's quota gate, and capacity is derived from the tracked units' cgroups, so
        // an unreadable hierarchy keeps the sampler closed.
        let authority = self.authority.as_ref();
        let context = Context {
            stamp,
            now_us,
            active: true,
            quota_opt_in: self.prefs.quota_opt_in
                && authority.is_some_and(|granted| granted.quota().is_some()),
            quota_percent: self.prefs.quota_percent,
            recovery_ready: self.facts.recovery_ready() && authority.is_some(),
            capacity_cores: self.facts.capacity_cores(),
            units: self.facts.unit_facts(now_us / 1000),
            psi: PsiState::Unavailable,
        };
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| {
                coordinator.on_sample(Input::Snapshot(context))
            })
    }

    /// Makes the facts source track exactly the isolated app scopes that the latest plan marks as
    /// background and quota-eligible. Each is re-proven here, and its weight status is copied in,
    /// so eligibility follows the weight policy that is actually applied.
    fn sync_tracking(&mut self) {
        let wanted: BTreeSet<UnitId> = self
            .cap_candidates
            .iter()
            .filter(|id| is_app_scope(&id.unit) && owned_for(&self.owned, id).is_some())
            .cloned()
            .collect();
        let stale: Vec<UnitId> = self
            .tracked
            .iter()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in stale {
            self.facts.untrack(&id);
            self.tracked.remove(&id);
        }
        for id in wanted {
            let Some(member) = isolated_member(&id) else {
                self.facts.untrack(&id);
                self.tracked.remove(&id);
                continue;
            };
            let weight_applied = self.leases.get(&id).is_some_and(|lease| {
                lease.confirmed == Some(lease.target)
                    && self.targets.get(&id) == Some(&lease.target)
            });
            let quota_leased = self.quotas.contains_key(&id);
            let accepted = self.facts.track(TrackedUnit {
                unit: id.clone(),
                member,
                class: PriorityClass::Background,
                exclusive: true,
                visibility_known: true,
                weight_applied,
                quota_leased,
            });
            if accepted {
                self.tracked.insert(id);
            }
        }
    }

    fn sample(&mut self, decision: Decision, now_us: u64) -> Vec<Action> {
        self.next_wake_us = decision.next_wake_us;
        if decision.degraded {
            self.degraded.store(true, Ordering::Release);
        }
        let Some(stamp) = decision.plan.stamp.clone().or_else(|| self.stamp.clone()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for release in decision.plan.urgent {
            out.extend(self.release_quota(release, &stamp));
        }
        for change in decision.plan.normal {
            out.extend(self.begin_quota(change));
        }
        if !decision.read.is_empty() {
            // Reads are synchronous cgroup file reads of at most 24 units per tick. An untracked
            // or unreadable unit fails, which the sampler treats as neither hot nor low.
            let values: Vec<Result<Counter, UnitId>> = decision
                .read
                .into_iter()
                .map(|unit| self.read_counter(unit, &stamp, now_us))
                .collect();
            let input = Input::Samples { stamp, values };
            out.extend(
                self.coordinator
                    .as_mut()
                    .map_or_else(Vec::new, |coordinator| coordinator.on_sample(input)),
            );
        }
        out
    }

    /// Reads one tracked unit's cumulative CPU usage for the sampler.
    fn read_counter(&self, unit: UnitId, stamp: &Stamp, now_us: u64) -> Result<Counter, UnitId> {
        if !self.tracked.contains(&unit) {
            return Err(unit);
        }
        match read_usage(&unit.cgroup_identity) {
            Some(usage_usec) => Ok(Counter {
                unit,
                stamp: stamp.clone(),
                at_us: now_us,
                usage_usec,
            }),
            None => Err(unit),
        }
    }

    /// Forwards one acknowledgement to the coordinator and returns the work it produces.
    fn ack(&mut self, input: Input) -> Vec<Action> {
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| coordinator.on_ack(input))
    }

    /// Marks the matching quota lease for clearing, which `reconcile` performs. A release with no
    /// matching lease has nothing to restore, so it is acknowledged at once.
    fn release_quota(&mut self, release: Release, stamp: &Stamp) -> Vec<Action> {
        if let Some(entry) = self
            .quotas
            .get_mut(&release.unit)
            .filter(|entry| entry.lease == release.lease)
        {
            // The sampler never held an abandoned lease, so it is not acknowledged here.
            if entry.phase == QuotaPhase::Abandoned {
                return Vec::new();
            }
            entry.phase = QuotaPhase::Releasing;
            entry.retry_after_ms = 0;
            return Vec::new();
        }
        self.ack(Input::ReleaseAck {
            stamp: stamp.clone(),
            unit: release.unit,
            lease: release.lease,
            ok: true,
        })
    }

    /// Validates a quota request and starts its read. Any refusal is acknowledged as failed, so
    /// the sampler never believes a cap exists that the runner did not write.
    fn begin_quota(&mut self, change: QuotaChange) -> Vec<Action> {
        let per_second = per_second_usec(change.quota_us, change.period_us);
        let scope = ScopeName::new(&change.unit.unit);
        let admitted = per_second.filter(|_| {
            scope.is_some()
                && self.authority.as_ref().and_then(Authority::quota).is_some()
                && owned_for(&self.owned, &change.unit).is_some()
                && !self.quotas.contains_key(&change.unit)
                && !self
                    .pending
                    .iter()
                    .any(|(_, pending)| pending.unit() == Some(&change.unit))
        });
        let (Some(per_second_usec), Some(scope)) = (admitted, scope) else {
            return self.reject_quota(change.stamp, change.unit, change.lease);
        };
        let submitted = submit(
            self.backend.as_mut(),
            &mut self.pending,
            Op::ReadUnit {
                access: ReadAccess,
                unit: scope,
            },
            Pending::QuotaRead {
                unit: change.unit.clone(),
            },
        );
        if !submitted {
            return self.reject_quota(change.stamp, change.unit, change.lease);
        }
        self.quotas.insert(
            change.unit,
            QuotaLease {
                stamp: change.stamp,
                lease: change.lease,
                per_second_usec,
                line: None,
                phase: QuotaPhase::Requested,
                retry_after_ms: 0,
            },
        );
        Vec::new()
    }

    /// Fails a quota request before any mutation and reports the failure to the sampler.
    fn reject_quota(&mut self, stamp: Stamp, unit: UnitId, lease: LeaseToken) -> Vec<Action> {
        self.degraded.store(true, Ordering::Release);
        self.ack(Input::QuotaAck {
            stamp,
            unit,
            lease,
            ok: false,
        })
    }

    /// Removes a requested lease that failed before its quota was written, then reports it.
    fn refuse_quota(&mut self, unit: &UnitId) -> Vec<Action> {
        let Some(entry) = self.quotas.remove(unit) else {
            return Vec::new();
        };
        self.reject_quota(entry.stamp, unit.clone(), entry.lease)
    }

    /// Acknowledges a quota lease's outcome to the sampler using the lease's own stamp and token.
    fn ack_quota(&mut self, unit: &UnitId, ok: bool) -> Vec<Action> {
        let Some(entry) = self.quotas.get(unit) else {
            return Vec::new();
        };
        let input = Input::QuotaAck {
            stamp: entry.stamp.clone(),
            unit: unit.clone(),
            lease: entry.lease.clone(),
            ok,
        };
        if !ok {
            self.degraded.store(true, Ordering::Release);
        }
        self.ack(input)
    }

    /// Interprets completed operations: registers created scopes, takes original weights into
    /// leases, records confirmed weights and restorations, and advances quota leases. Returns the
    /// coordinator work produced by quota acknowledgements.
    fn complete(&mut self, completions: Vec<Completion>) -> Vec<Action> {
        let token = self.authority.as_ref().map(Authority::session_token);
        let now_ms = self.now_us() / 1000;
        let mut actions = Vec::new();
        for Completion { ticket, result } in completions {
            let result = match result {
                Outcome::Created(scope) => {
                    self.owned.insert(scope.unit().as_str().to_owned(), scope);
                    continue;
                }
                other => other,
            };
            let Some(index) = self.pending.iter().position(|(seen, _)| *seen == ticket) else {
                continue;
            };
            let (_, pending) = self.pending.swap_remove(index);
            match pending {
                Pending::Read { unit, target } => {
                    let Outcome::UnitProps(props) = result else {
                        continue;
                    };
                    let Some(token) = token else {
                        continue;
                    };
                    if self.targets.get(&unit) == Some(&target) {
                        self.begin_lease(unit, target, &props, token, now_ms);
                    }
                }
                Pending::Set { unit, weight } => {
                    let applied = matches!(result, Outcome::Applied);
                    if let Some(lease) = self.leases.get_mut(&unit) {
                        lease.confirmed = applied.then_some(weight);
                        if !applied {
                            lease.retry_after_ms = now_ms.saturating_add(RETRY_BACKOFF_MS);
                        }
                    }
                    if !applied {
                        self.degraded.store(true, Ordering::Release);
                    }
                }
                Pending::Adopt { name, identity } => {
                    let Outcome::UnitProps(props) = result else {
                        continue;
                    };
                    if props.control_group.as_deref() != Some(identity.as_str()) {
                        continue;
                    }
                    if let Some(scope) = ScopeName::new(&name) {
                        self.owned.insert(name, OwnedUnit::new(scope, identity));
                    }
                }
                Pending::Restore { unit } => {
                    // A unit the manager no longer loads has nothing left to restore.
                    let restored = matches!(
                        result,
                        Outcome::Applied | Outcome::Failed(Reason::NoSuchUnit)
                    );
                    match self.leases.get_mut(&unit) {
                        Some(lease) if restored => lease.restored = true,
                        _ => {
                            self.degraded.store(true, Ordering::Release);
                        }
                    }
                }
                Pending::RestoreRead { unit } => {
                    if self.targets.contains_key(&unit) {
                        continue;
                    }
                    let Some(lease) = self.leases.get(&unit) else {
                        continue;
                    };
                    // The manager no longer loads the unit, so no weight can be restored there.
                    if matches!(result, Outcome::Failed(Reason::NoSuchUnit)) {
                        if swap_record(
                            self.journal.as_ref(),
                            &self.boot_id,
                            Some(&lease.line),
                            None,
                        ) {
                            self.leases.remove(&unit);
                        } else {
                            self.degraded.store(true, Ordering::Release);
                        }
                        continue;
                    }
                    let Outcome::UnitProps(props) = result else {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    };
                    let Some(scope) = owned_for(&self.owned, &unit) else {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    };
                    if props.control_group.as_deref() != Some(scope.control_group()) {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    }
                    if props.cpu_weight != Some(u64::from(lease.target)) {
                        if swap_record(
                            self.journal.as_ref(),
                            &self.boot_id,
                            Some(&lease.line),
                            None,
                        ) {
                            self.leases.remove(&unit);
                            self.conflict = true;
                        } else {
                            self.degraded.store(true, Ordering::Release);
                        }
                        continue;
                    }
                    let Some(authority) = self.authority.as_ref() else {
                        continue;
                    };
                    let op = Op::RestoreWeight {
                        gate: authority.restore(),
                        unit: scope,
                        weight: lease.original,
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        op,
                        Pending::Restore { unit },
                    );
                }
                Pending::QuotaRead { unit } => {
                    actions.extend(self.on_quota_read(&unit, result, token, now_ms));
                }
                Pending::QuotaSet { unit } => {
                    let applied = matches!(result, Outcome::Applied);
                    actions.extend(self.on_quota_set(&unit, applied, now_ms));
                }
                Pending::QuotaClear { unit } => {
                    let restored = matches!(
                        result,
                        Outcome::Applied | Outcome::Failed(Reason::NoSuchUnit)
                    );
                    actions.extend(self.on_quota_clear(&unit, restored, now_ms));
                }
                Pending::QuotaRestoreRead { unit } => {
                    let Some(entry) = self.quotas.get(&unit) else {
                        continue;
                    };
                    let Outcome::UnitProps(props) = result else {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    };
                    let Some(scope) = owned_for(&self.owned, &unit) else {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    };
                    if props.control_group.as_deref() != Some(scope.control_group()) {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    }
                    if props.cpu_quota_per_second != Some(entry.per_second_usec) {
                        self.conflict = true;
                        actions.extend(self.finish_quota(&unit, now_ms));
                        continue;
                    }
                    let Some(authority) = self.authority.as_ref() else {
                        continue;
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        Op::RestoreQuota {
                            gate: authority.restore(),
                            unit: scope,
                            per_second_usec: None,
                        },
                        Pending::QuotaClear { unit },
                    );
                }
            }
        }
        actions
    }

    /// Validates a quota target's live state, journals the lease, and submits the quota write.
    /// The unit must be unlimited with a matching identity. Any existing limit is never raised or
    /// replaced, so a unit with a finite quota is refused.
    fn on_quota_read(
        &mut self,
        unit: &UnitId,
        result: Outcome,
        token: Option<u64>,
        now_ms: u64,
    ) -> Vec<Action> {
        let Some(entry) = self.quotas.get(unit) else {
            return Vec::new();
        };
        let requested = entry.phase == QuotaPhase::Requested;
        let per_second = entry.per_second_usec;
        if !requested {
            // A release overtook the read, so nothing was written and nothing needs restoring.
            return self.finish_quota(unit, now_ms);
        }
        let Outcome::UnitProps(props) = result else {
            return self.refuse_quota(unit);
        };
        let unlimited = props.cpu_quota_per_second == Some(QUOTA_UNSET)
            && props.control_group.as_deref() == Some(unit.cgroup_identity.as_str());
        let owned = owned_for(&self.owned, unit).is_some();
        let Some(token) = token.filter(|_| unlimited && owned) else {
            return self.refuse_quota(unit);
        };
        let Some(line) = quota_line(unit, per_second, &lease_members(unit), token, now_ms) else {
            return self.refuse_quota(unit);
        };
        if !swap_record(self.journal.as_ref(), &self.boot_id, None, Some(&line)) {
            return self.refuse_quota(unit);
        }
        if let Some(entry) = self.quotas.get_mut(unit) {
            entry.line = Some(line);
        }
        let submitted = match (self.authority.as_ref(), owned_for(&self.owned, unit)) {
            (Some(authority), Some(scope)) => match authority.quota() {
                Some(quota_gate) => submit(
                    self.backend.as_mut(),
                    &mut self.pending,
                    Op::SetQuota {
                        gate: authority.gate(),
                        quota_gate,
                        unit: scope,
                        per_second_usec: per_second,
                    },
                    Pending::QuotaSet { unit: unit.clone() },
                ),
                None => false,
            },
            _ => false,
        };
        if submitted {
            return Vec::new();
        }
        // The record already names this lease, so it is cleared rather than forgotten.
        if let Some(entry) = self.quotas.get_mut(unit) {
            entry.phase = QuotaPhase::Abandoned;
            entry.retry_after_ms = 0;
        }
        self.ack_quota(unit, false)
    }

    /// Records a quota write's outcome. A confirmed write is acknowledged to the sampler. A failed
    /// write is acknowledged as a refusal and becomes abandoned, because the quota may have landed:
    /// `reconcile` clears it after the backoff and then drops the record silently. A write that
    /// fails during a release stays releasing, since the sampler still awaits its `ReleaseAck`.
    fn on_quota_set(&mut self, unit: &UnitId, applied: bool, now_ms: u64) -> Vec<Action> {
        let Some(entry) = self.quotas.get_mut(unit) else {
            return Vec::new();
        };
        let requested = entry.phase == QuotaPhase::Requested;
        entry.phase = match (requested, applied) {
            (true, true) => QuotaPhase::Applied,
            (true, false) => QuotaPhase::Abandoned,
            (false, _) => QuotaPhase::Releasing,
        };
        entry.retry_after_ms = if applied {
            0
        } else {
            now_ms.saturating_add(RETRY_BACKOFF_MS)
        };
        if !applied {
            self.degraded.store(true, Ordering::Release);
        }
        if !requested {
            return Vec::new();
        }
        self.ack_quota(unit, applied)
    }

    /// Records a quota clear's outcome. A refused clear is retried after the backoff.
    fn on_quota_clear(&mut self, unit: &UnitId, restored: bool, now_ms: u64) -> Vec<Action> {
        if !restored {
            self.degraded.store(true, Ordering::Release);
            if let Some(entry) = self.quotas.get_mut(unit) {
                entry.retry_after_ms = now_ms.saturating_add(RETRY_BACKOFF_MS);
            }
            return Vec::new();
        }
        self.finish_quota(unit, now_ms)
    }

    /// Drops a lease whose quota is gone: removes its journal record, then acknowledges the release
    /// to the sampler. A failed journal write keeps the lease and retries after the backoff.
    fn finish_quota(&mut self, unit: &UnitId, now_ms: u64) -> Vec<Action> {
        let Some(entry) = self.quotas.get(unit) else {
            return Vec::new();
        };
        let cleared = entry
            .line
            .as_deref()
            .is_none_or(|line| swap_record(self.journal.as_ref(), &self.boot_id, Some(line), None));
        if !cleared {
            self.degraded.store(true, Ordering::Release);
            if let Some(entry) = self.quotas.get_mut(unit) {
                entry.retry_after_ms = now_ms.saturating_add(RETRY_BACKOFF_MS);
            }
            return Vec::new();
        }
        let Some(entry) = self.quotas.remove(unit) else {
            return Vec::new();
        };
        if entry.phase == QuotaPhase::Abandoned {
            return Vec::new();
        }
        self.ack(Input::ReleaseAck {
            stamp: entry.stamp,
            unit: unit.clone(),
            lease: entry.lease,
            ok: true,
        })
    }

    /// Writes the lease record for a freshly read original weight, before any weight write.
    fn begin_lease(
        &mut self,
        unit: UnitId,
        target: u16,
        props: &UnitProps,
        token: u64,
        now_ms: u64,
    ) {
        if self.leases.contains_key(&unit) {
            return;
        }
        let identity_matches =
            props.control_group.as_deref() == Some(unit.cgroup_identity.as_str());
        if !identity_matches {
            self.defer_lease(unit, now_ms);
            return;
        }
        let Some(original) = original_weight(props.cpu_weight) else {
            self.defer_lease(unit, now_ms);
            return;
        };
        let original = match original {
            OriginalWeight::Unset => None,
            OriginalWeight::Set(weight) => Some(weight),
        };
        let members = lease_members(&unit);
        let Some(line) = weight_line(&unit, original, target, &members, token, now_ms) else {
            self.degraded.store(true, Ordering::Release);
            self.defer_lease(unit, now_ms);
            return;
        };
        if swap_record(self.journal.as_ref(), &self.boot_id, None, Some(&line)) {
            self.retry_after.remove(&unit);
            self.leases.insert(
                unit,
                Lease {
                    original,
                    target,
                    confirmed: None,
                    restored: false,
                    line,
                    members,
                    retry_after_ms: 0,
                },
            );
        } else {
            self.degraded.store(true, Ordering::Release);
            self.defer_lease(unit, now_ms);
        }
    }

    /// Keeps a unit out of new lease attempts until the retry backoff has elapsed.
    fn defer_lease(&mut self, unit: UnitId, now_ms: u64) {
        self.retry_after
            .insert(unit, now_ms.saturating_add(RETRY_BACKOFF_MS));
    }

    /// Moves every unit toward its desired state: leases what it must, writes changed targets to
    /// the journal first, applies weights and restores what is no longer wanted. One operation per
    /// unit is in flight at a time, and a refused submission simply waits for the next pass.
    /// Returns the coordinator work produced by quota clears that were acknowledged.
    fn reconcile(&mut self, now_us: u64) -> Vec<Action> {
        let Some(authority) = self.authority.as_ref() else {
            return Vec::new();
        };
        let token = authority.session_token();
        let gate = authority.gate();
        let now_ms = now_us / 1000;
        let ids: BTreeSet<UnitId> = self
            .targets
            .keys()
            .chain(self.leases.keys())
            .cloned()
            .collect();
        for id in ids {
            if self
                .pending
                .iter()
                .any(|(_, pending)| pending.unit() == Some(&id))
            {
                continue;
            }
            let target = self.targets.get(&id).copied();
            let owned = owned_for(&self.owned, &id);
            let journal = self.journal.as_ref();
            let boot_id = self.boot_id.as_str();
            match (target, self.leases.get_mut(&id)) {
                (Some(weight), None) => {
                    // Unknown or shared units have no registered scope, so nothing is submitted.
                    // A recently refused lease begin waits out its backoff.
                    let backing_off = self.retry_after.get(&id).is_some_and(|due| now_ms < *due);
                    if owned.is_none() || backing_off {
                        continue;
                    }
                    let Some(scope) = ScopeName::new(&id.unit) else {
                        continue;
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        Op::ReadUnit {
                            access: ReadAccess,
                            unit: scope,
                        },
                        Pending::Read {
                            unit: id.clone(),
                            target: weight,
                        },
                    );
                }
                (_, Some(lease)) if lease.restored => {
                    if swap_record(journal, boot_id, Some(&lease.line), None) {
                        self.leases.remove(&id);
                    } else {
                        self.degraded.store(true, Ordering::Release);
                    }
                }
                (Some(weight), Some(lease)) => {
                    if lease.target != weight {
                        let Some(line) =
                            weight_line(&id, lease.original, weight, &lease.members, token, now_ms)
                        else {
                            self.degraded.store(true, Ordering::Release);
                            continue;
                        };
                        if !swap_record(journal, boot_id, Some(&lease.line), Some(&line)) {
                            self.degraded.store(true, Ordering::Release);
                            continue;
                        }
                        lease.target = weight;
                        lease.line = line;
                    }
                    if lease.confirmed == Some(weight) || now_ms < lease.retry_after_ms {
                        continue;
                    }
                    let Some(scope) = owned else {
                        self.degraded.store(true, Ordering::Release);
                        continue;
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        Op::SetWeight {
                            gate,
                            unit: scope,
                            weight,
                        },
                        Pending::Set {
                            unit: id.clone(),
                            weight,
                        },
                    );
                }
                (None, Some(lease)) => {
                    let Some(scope) = owned else {
                        // The scope this lease was taken on is gone or was replaced, so no weight
                        // can be restored there. Drop the journaled record, not a failure.
                        if swap_record(journal, boot_id, Some(&lease.line), None) {
                            self.leases.remove(&id);
                        } else {
                            self.degraded.store(true, Ordering::Release);
                        }
                        continue;
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        Op::ReadUnit {
                            access: ReadAccess,
                            unit: scope.unit().clone(),
                        },
                        Pending::RestoreRead { unit: id.clone() },
                    );
                }
                (None, None) => {}
            }
        }
        self.reconcile_quotas(now_ms)
    }

    /// Clears every releasing or abandoned quota lease once its backoff has elapsed and no operation
    /// for its unit is in flight. Clears use the restore-only gate, so they run with or without a
    /// quota gate; only quota sets require one. A lease whose scope is gone has nothing left to
    /// clear, so its record is dropped as with weights. Returns the sampler acknowledgements.
    fn reconcile_quotas(&mut self, now_ms: u64) -> Vec<Action> {
        let due: Vec<UnitId> = self
            .quotas
            .iter()
            .filter(|(unit, entry)| {
                matches!(entry.phase, QuotaPhase::Releasing | QuotaPhase::Abandoned)
                    && now_ms >= entry.retry_after_ms
                    && !self
                        .pending
                        .iter()
                        .any(|(_, pending)| pending.unit() == Some(*unit))
            })
            .map(|(unit, _)| unit.clone())
            .collect();
        let mut actions = Vec::new();
        for unit in due {
            let Some(scope) = owned_for(&self.owned, &unit).map(|scope| scope.unit().clone())
            else {
                actions.extend(self.finish_quota(&unit, now_ms));
                continue;
            };
            submit(
                self.backend.as_mut(),
                &mut self.pending,
                Op::ReadUnit {
                    access: ReadAccess,
                    unit: scope,
                },
                Pending::QuotaRestoreRead { unit },
            );
        }
        actions
    }

    /// Moves every requested or applied quota to releasing, so no cap outlives the sampler that
    /// admitted it. The sampler is dropped at shutdown and replaced on a new session.
    fn release_quotas(&mut self) {
        for entry in self
            .quotas
            .values_mut()
            .filter(|entry| matches!(entry.phase, QuotaPhase::Requested | QuotaPhase::Applied))
        {
            entry.phase = QuotaPhase::Releasing;
            entry.retry_after_ms = 0;
        }
    }

    /// Restores every lease and waits, bounded, for the restorations to complete.
    fn settle_restores(&mut self) {
        self.targets.clear();
        // Shutdown must not start new caps: a requested or applied quota is moved to releasing, so
        // a read or write still in flight completes into a clear rather than a new cap.
        self.release_quotas();
        let deadline = self
            .now_us()
            .saturating_add(u64::try_from(RESTORE_DEADLINE.as_micros()).unwrap_or(u64::MAX));
        let mut pause = SETTLE_PAUSE;
        loop {
            let now_us = self.now_us();
            let completions = self.backend.poll(now_us / 1000);
            let mut actions = self.complete(completions);
            actions.extend(self.reconcile(now_us));
            self.drain(actions.into(), now_us);
            if (self.leases.is_empty() && self.quotas.is_empty() && self.pending.is_empty())
                || now_us >= deadline
            {
                break;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(SETTLE_PAUSE_MAX);
        }
    }

    /// Publishes the status when it differs from the last one. Capabilities are Unavailable because
    /// the runner holds no backend, and no boost or cap group is reported because no app identity
    /// is proven. The lock is applied by `StatusPublisher::snapshot`, so the stored lock stays
    /// false.
    fn publish_status(&mut self) {
        let Some(stamp) = self.stamp.as_ref() else {
            return;
        };
        let restore_health = if self.degraded.load(Ordering::Acquire) {
            RestoreHealth::Failed
        } else {
            RestoreHealth::Healthy
        };
        let status = ResourceStatus::new(
            stamp.generation,
            CapabilitiesSummary {
                weights: Availability::Unavailable,
                quotas: Availability::Unavailable,
                recovery: Availability::Unavailable,
            },
            self.conflict,
            restore_health,
            false,
            self.fullscreen_active,
            None,
            Vec::new(),
        );
        if self.last_published.as_ref() == Some(&status) {
            return;
        }
        // `store` flags the change and wakes the WM loop, which re-emits the verdict on the bus.
        if self.status.store(status.clone()).is_ok() {
            self.last_published = Some(status);
        }
    }

    /// Delivers the sampler's due deadline. Does nothing before the deadline or without a plan.
    fn tick(&mut self, now_us: u64) -> Vec<Action> {
        if self.next_wake_us.is_none_or(|at| now_us < at) {
            return Vec::new();
        }
        // Consume the due deadline before any early return: a past deadline left in place makes
        // the wait budget zero on every turn, spinning this thread at full CPU while no plan or
        // coordinator exists to produce a new one.
        self.next_wake_us = None;
        let (Some(stamp), Some(coordinator)) = (self.stamp.clone(), self.coordinator.as_mut())
        else {
            return Vec::new();
        };
        coordinator.on_sample(Input::Tick { stamp, now_us })
    }

    fn now_us(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    /// Blocks until the mailbox, a bus, the backend or the stop request needs the thread, or until the
    /// earliest deadline. Without a mailbox descriptor only its condition variable can wake the thread,
    /// so the wait stays short and the bus descriptors are left out.
    fn wait_for_wake(
        &self,
        receiver: &Receiver<WindowResourceSnapshot, ()>,
        stop_wake: &OwnedFd,
        now_us: u64,
    ) -> Wakeup<WindowResourceSnapshot, ()> {
        let now = Instant::now();
        let budget = wait_budget([
            self.next_wake_us
                .map(|at| Duration::from_micros(at.saturating_sub(now_us))),
            self.conflict_feed
                .next_deadline(now)
                .map(|at| at.saturating_duration_since(now)),
            self.backend
                .next_deadline_ms()
                .map(|at| Duration::from_millis(at.saturating_sub(now_us / 1000))),
        ]);
        let Some(mailbox) = receiver.readiness_fd() else {
            return receiver.wait(budget.min(FALLBACK_CAP));
        };
        let Ok(limit) = Timespec::try_from(budget) else {
            return receiver.wait(FALLBACK_CAP);
        };
        let buses: Vec<BusWatch> = self
            .conflict_feed
            .watches()
            .into_iter()
            .chain(self.backend.wait_source())
            .collect();
        let raw: Vec<BorrowedRawFd> = buses
            .iter()
            .map(|watch| BorrowedRawFd(watch.fd))
            .collect();
        let mut fds = Vec::with_capacity(raw.len() + 2);
        fds.push(PollFd::new(&mailbox, PollFlags::IN));
        fds.push(PollFd::new(stop_wake, PollFlags::IN));
        for (watch, fd) in buses.iter().zip(&raw) {
            let mut flags = PollFlags::IN;
            if watch.events.contains(FdEvents::WRITABLE) {
                flags |= PollFlags::OUT;
            }
            fds.push(PollFd::new(fd, flags));
        }
        // A bus descriptor in hangup or error stays ready until it is read or dropped. The drain after
        // this wait does that, but if it stays in that state the wait is bounded so the thread cannot
        // spin. A failed poll likewise waits on the condition variable for a bounded time.
        let idle = match rustix::event::poll(&mut fds, Some(&limit)) {
            Ok(_) => {
                let bus_hung_up = fds.iter().skip(2).any(|fd| {
                    fd.revents()
                        .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
                });
                if bus_hung_up {
                    FALLBACK_CAP
                } else {
                    Duration::ZERO
                }
            }
            Err(error) if error == rustix::io::Errno::INTR => Duration::ZERO,
            Err(_) => FALLBACK_CAP,
        };
        receiver.wait(idle)
    }
}

/// The shortest of the deadlines, each as time from now, capped by [`IDLE_CAP`].
#[must_use]
fn wait_budget(deadlines: [Option<Duration>; 3]) -> Duration {
    deadlines
        .into_iter()
        .flatten()
        .fold(IDLE_CAP, |budget, deadline| budget.min(deadline))
}

/// Returns the registered scope for a policy unit only when its control group still matches.
fn owned_for<'a>(owned: &'a BTreeMap<String, OwnedUnit>, id: &UnitId) -> Option<&'a OwnedUnit> {
    owned
        .get(&id.unit)
        .filter(|scope| scope.control_group() == id.cgroup_identity.as_str())
}

/// A restorable original weight: unset, or a recorded weight value.
enum OriginalWeight {
    Unset,
    Set(u16),
}

/// Maps an observed weight to its restorable original. `None` refuses out-of-range input.
fn original_weight(observed: Option<u64>) -> Option<OriginalWeight> {
    match observed {
        None => Some(OriginalWeight::Unset),
        Some(raw) => u16::try_from(raw)
            .ok()
            .filter(|weight| WEIGHT_RANGE.contains(weight))
            .map(OriginalWeight::Set),
    }
}

/// Converts a quota request in microseconds per period to systemd's per-second unit. Only exact
/// conversions are accepted, so the applied bandwidth never rounds up past the requested one.
fn per_second_usec(quota_us: u64, period_us: u64) -> Option<u64> {
    let scaled = quota_us.checked_mul(SECOND_USEC)?;
    if period_us == 0 || scaled % period_us != 0 {
        return None;
    }
    let value = scaled / period_us;
    (value >= MIN_QUOTA_PER_SEC_USEC).then_some(value)
}

/// The journal value of an original or applied CPU weight, where `None` means unset.
fn weight_value(weight: Option<u16>) -> Value {
    weight.map_or(Value::Unset, |weight| Value::U64(u64::from(weight)))
}

/// Encodes the journal record for one weight lease.
fn weight_line(
    unit: &UnitId,
    original: Option<u16>,
    applied: u16,
    members: &[MemberIdentity],
    token: u64,
    now_ms: u64,
) -> Option<String> {
    record_line(
        unit,
        Property::CpuWeight,
        weight_value(original),
        Value::U64(u64::from(applied)),
        members,
        token,
        now_ms,
    )
}

/// Encodes the journal record for one quota lease. The original state is always unset, because a
/// cap is only ever taken from an unlimited unit.
fn quota_line(
    unit: &UnitId,
    per_second_usec: u64,
    members: &[MemberIdentity],
    token: u64,
    now_ms: u64,
) -> Option<String> {
    record_line(
        unit,
        Property::CpuQuota,
        Value::Unset,
        Value::U64(per_second_usec),
        members,
        token,
        now_ms,
    )
}

/// Encodes one lease record from its property, original and applied values. `members` are the
/// member incarnations captured by the caller.
fn record_line(
    unit: &UnitId,
    property: Property,
    original: Value,
    applied: Value,
    members: &[MemberIdentity],
    token: u64,
    now_ms: u64,
) -> Option<String> {
    let mut members = members.to_vec();
    let mut lease = AppliedLease {
        unit: unit.clone(),
        property,
        original,
        applied,
        members: Vec::new(),
        generation: unit.generation,
        session_token: token,
        applied_at_ms: now_ms,
    };
    // The record's byte budget is shared with the unit text, so keep only the members that fit.
    // Dropping every member reproduces the legacy record, which never fails for a valid unit.
    loop {
        lease.members.clone_from(&members);
        if let Some(line) = encode_lease(&lease) {
            return Some(line);
        }
        members.pop()?;
    }
}

/// Captures the live member incarnations of a leased unit's cgroup, bounded to
/// [`MAX_LEASE_MEMBERS`]. Unreadable entries are skipped, so a race with an exiting process only
/// drops that member.
fn lease_members(unit: &UnitId) -> Vec<MemberIdentity> {
    let Some(directory) = cgroup_dir(&unit.cgroup_identity) else {
        return Vec::new();
    };
    let Ok(file) = File::open(directory.join("cgroup.procs")) else {
        return Vec::new();
    };
    let mut text = String::new();
    if file
        .take(MEMBERS_MAX_BYTES)
        .read_to_string(&mut text)
        .is_err()
    {
        return Vec::new();
    }
    // A cap can split the last line, so only complete lines are parsed.
    let text = text.rfind('\n').map_or("", |end| &text[..=end]);
    text.lines()
        .take(MAX_LEASE_MEMBERS)
        .filter_map(|line| line.trim().parse::<i32>().ok())
        .filter_map(|pid| read_identity(pid).ok())
        .filter_map(|identity| {
            Some(MemberIdentity {
                pid: u32::try_from(identity.pid).ok()?,
                start_time: identity.start_time_ticks,
            })
        })
        .collect()
}

/// Atomically replaces one journal record, keeping every other record. Returns false on any
/// failure, which callers treat as a refusal to submit.
fn swap_record(
    journal: Option<&Journal>,
    boot_id: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> bool {
    let Some(journal) = journal else {
        return false;
    };
    let Ok(guard) = journal.try_lock() else {
        return false;
    };
    let Ok(snapshot) = guard.read() else {
        return false;
    };
    let mut lines = snapshot.records;
    if let Some(old) = old {
        lines.retain(|line| line != old);
    }
    lines.extend(new.map(str::to_owned));
    guard.write(boot_id, &lines).is_ok()
}

/// Submits an operation and remembers how to interpret its completion. Returns false when the
/// backend is busy, so the unit is untouched and the next reconcile pass retries it.
fn submit(
    backend: &mut dyn ResourceBackend,
    pending: &mut Vec<(Ticket, Pending)>,
    op: Op<'_>,
    entry: Pending,
) -> bool {
    match backend.submit(op) {
        Ok(ticket) => {
            pending.push((ticket, entry));
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;

    #[test]
    fn wait_budget_takes_the_earliest_deadline_under_the_idle_cap() {
        assert_eq!(wait_budget([None, None, None]), IDLE_CAP);
        assert_eq!(
            wait_budget([
                Some(Duration::from_millis(40)),
                None,
                Some(Duration::from_millis(7)),
            ]),
            Duration::from_millis(7)
        );
        assert_eq!(
            wait_budget([Some(Duration::from_secs(90)), None, None]),
            IDLE_CAP
        );
        assert_eq!(
            wait_budget([None, Some(Duration::ZERO), None]),
            Duration::ZERO
        );
    }
}
