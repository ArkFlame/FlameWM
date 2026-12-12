//! Off-thread owner that drives the resource coordinator against a backend.
//!
//! The runner is the only place where coordinator actions meet the backend. Supervision runs on
//! the runner thread, never on the compositor thread. A `MutationGate` cannot be constructed
//! without a supervisor recovery proof, so weight mutations stay closed unless supervision minted
//! authority. Without authority the runner submits nothing. With authority it actuates only scopes
//! it registered itself, and only after a write-ahead lease record reaches the journal. Reads need
//! only `ReadAccess`. Each refused read or release becomes a failed acknowledgement, which keeps
//! the coordinator fail-closed. Any refusal sets the `degraded` flag; nothing panics.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flamewm_api::paths::XdgDirs;
use flamewm_api::resource_mailbox::{FactSource, Receiver};
use flamewm_api::resource_policy::{UnitId, WindowResourceSnapshot};
use flamewm_api::resource_sampler::{Context, Decision, Input, PsiState, Stamp};
use flamewm_api::resource_status::{
    Availability, CapabilitiesSummary, ResourceStatus, RestoreHealth, StatusSlot,
};
use flamewm_api::resource_worker::{Action, Coordinator, Prefs};
use flamewm_platform::resource_journal::Journal;
use flamewm_platform::resource_lease::{AppliedLease, Property, Value, encode_lease};

use crate::process_identity::is_app_scope;
use crate::resource_backend::{
    Completion, NoopResourceBackend, Op, OwnedUnit, Outcome, ReadAccess, Reason,
    ResourceBackend, Ticket, UnitId as ScopeName, UnitProps,
};
use crate::resource_capabilities;
use crate::resource_supervisor::{Authority, Refusal, Refused, supervise};
use crate::resource_sweep_io::{SystemdSweepIo, current_boot_id};
use crate::resource_systemd_backend::SystemdResourceBackend;

/// Demotion debounce handed to each per-session policy. No value is specified by the
/// design documents yet; this is a placeholder to be confirmed before enabling control.
const DEMOTION_MS: u64 = 5_000;
/// Longest blocking wait, so that a stop request is observed promptly.
const WAIT_CAP: Duration = Duration::from_millis(250);
/// Longest time the handle waits for the thread to finish on drop. Restores may still be settling
/// after this, which detaches the thread; their leases stay journaled for the next session's sweep.
const SHUTDOWN_DEADLINE: Duration = Duration::from_millis(500);
/// Longest time shutdown waits for restores. A restore missed here stays journaled, so the next
/// session's sweep restores it conditionally.
const RESTORE_DEADLINE: Duration = Duration::from_secs(6);
/// Pause between settle passes during shutdown.
const SETTLE_PAUSE: Duration = Duration::from_millis(5);
/// Upper bound on actions processed per wakeup, guarding against feedback loops.
const MAX_STEPS: usize = 256;
/// Systemd's accepted `CPUWeight` range.
const WEIGHT_RANGE: RangeInclusive<u16> = 1..=10_000;
/// How long a registered scope may stay absent from the latest snapshot before it is forgotten.
const OWNED_GRACE_MS: u64 = 30_000;
/// Backoff before a refused lease begin or weight write is attempted again.
const RETRY_BACKOFF_MS: u64 = 5_000;

/// Owns the runner thread. Dropping the handle requests a stop and joins within a deadline.
pub struct RunnerHandle {
    stop: Arc<AtomicBool>,
    degraded: Arc<AtomicBool>,
    finished: Option<mpsc::Receiver<()>>,
    thread: Option<JoinHandle<()>>,
}

impl RunnerHandle {
    /// Reports whether any requested read, release, quota or policy write was refused.
    #[must_use]
    pub fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Acquire)
    }

    /// Requests shutdown without waiting for the thread to finish.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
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
/// never blocks on the bus or the journal. Disabled prefs keep the runner inert.
///
/// # Errors
///
/// Returns the operating system error when the thread cannot be created.
pub fn spawn(
    prefs: Prefs,
    receiver: Receiver<WindowResourceSnapshot, ()>,
    facts: impl FactSource + Send + 'static,
    status: StatusSlot,
) -> io::Result<RunnerHandle> {
    let stop = Arc::new(AtomicBool::new(false));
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
                prefs,
                authority: supervision.authority,
                journal: supervision.journal,
                boot_id,
                _refused: supervision.refused,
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
                leases: BTreeMap::new(),
                pending: Vec::new(),
            };
            runner.run(receiver, thread_stop, finished_tx);
        })?;
    Ok(RunnerHandle {
        stop,
        degraded,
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
}

/// Runs supervision on the runner thread. A refusal leaves the runner degraded and read-only.
fn supervise_runner(prefs: Prefs, origin: Instant) -> Supervision {
    if !prefs.enabled {
        return Supervision {
            backend: Box::new(NoopResourceBackend::default()),
            authority: None,
            journal: None,
            refused: None,
        };
    }
    try_supervise(prefs, origin).unwrap_or_else(|refused| Supervision {
        backend: Box::new(NoopResourceBackend::default()),
        authority: None,
        journal: None,
        refused: Some(refused),
    })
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
        },
        Err(refused) => Supervision {
            backend: Box::new(NoopResourceBackend::default()),
            authority: None,
            journal: None,
            refused: Some(refused),
        },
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
    /// Read-back of a scope named by a snapshot. It is adopted only if its control group matches
    /// `identity`, the same check a lease needs.
    Adopt { name: String, identity: String },
}

impl Pending {
    /// The policy unit this operation concerns; adoption read-backs concern no policy unit yet.
    fn unit(&self) -> Option<&UnitId> {
        match self {
            Self::Read { unit, .. } | Self::Set { unit, .. } | Self::Restore { unit } => Some(unit),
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
    /// Earliest millisecond at which a refused weight write may be submitted again.
    retry_after_ms: u64,
}

/// Runner-thread state: coordinator, backend, journaled leases and the in-flight operations.
struct Runner<F> {
    backend: Box<dyn ResourceBackend>,
    facts: F,
    prefs: Prefs,
    authority: Option<Authority>,
    /// Lease journal; present exactly when authority was minted.
    journal: Option<Journal>,
    /// Boot identity stamped on every lease record; empty when unavailable.
    boot_id: String,
    /// Liveness guard for a refused session; never read, only held.
    _refused: Option<Refused>,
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
    /// Leases this session holds, keyed by policy unit.
    leases: BTreeMap<UnitId, Lease>,
    /// Submitted operations awaiting completion.
    pending: Vec<(Ticket, Pending)>,
}

impl<F: FactSource> Runner<F> {
    fn run(
        mut self,
        receiver: Receiver<WindowResourceSnapshot, ()>,
        stop: Arc<AtomicBool>,
        _finished: mpsc::Sender<()>,
    ) {
        while !stop.load(Ordering::Acquire) {
            let now_us = self.now_us();
            let wake = receiver.wait(self.wait_timeout(now_us));
            let completions = self.backend.poll(now_us / 1000);
            self.complete(completions);

            let mut queue = VecDeque::new();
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
            self.reconcile(now_us);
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
            // A replaced coordinator cannot hold leases: no lease is ever created without a gate.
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
            let queued = self.pending.iter().any(|(_, pending)| {
                matches!(pending, Pending::Adopt { name, .. } if *name == unit.unit)
            });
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
    /// operation. A scope with a lease stays until the lease is restored and removed.
    fn prune_owned(&mut self, now_ms: u64) {
        let stale: Vec<String> = self
            .owned_absent
            .iter()
            .filter(|(name, since)| {
                now_ms.saturating_sub(**since) >= OWNED_GRACE_MS
                    && !self.leases.keys().any(|id| id.unit == **name)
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
        let mut steps = 0_usize;
        while let Some(action) = queue.pop_front() {
            steps += 1;
            if steps > MAX_STEPS {
                self.degraded.store(true, Ordering::Release);
                break;
            }
            let next = match action {
                // Clears the desired state; `reconcile` restores every lease it no longer needs.
                Action::ReleaseAll => {
                    self.fullscreen_active = false;
                    self.targets.clear();
                    Vec::new()
                }
                // Records the desired weights. Without authority or a registered scope, `reconcile`
                // submits nothing for them.
                Action::ApplyPolicy(plan) => {
                    self.fullscreen_active = plan.fullscreen_active;
                    self.targets = plan
                        .units
                        .iter()
                        .map(|(id, unit)| (id.clone(), unit.class.weight()))
                        .collect();
                    Vec::new()
                }
                Action::ReadFacts { .. } => self.read_facts(now_us),
                Action::Sample(decision) => self.sample(decision),
            };
            queue.extend(next);
        }
    }

    fn read_facts(&mut self, now_us: u64) -> Vec<Action> {
        let Some(stamp) = self.stamp.clone() else {
            return Vec::new();
        };
        // Capacity is unknown to the runner, so the sampler stays gated off (fail-closed).
        // Fullscreen and quota opt-in are intersected again by the coordinator. Readiness and
        // quota need both the supervisor's authority and the facts source to agree.
        let authority = self.authority.as_ref();
        let context = Context {
            stamp,
            now_us,
            active: true,
            quota_opt_in: self.prefs.quota_opt_in
                && authority.is_some_and(|granted| granted.quota().is_some()),
            recovery_ready: self.facts.recovery_ready() && authority.is_some(),
            capacity_cores: None,
            units: self.facts.unit_facts(now_us / 1000),
            psi: PsiState::Unavailable,
        };
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| {
                coordinator.on_sample(Input::Snapshot(context))
            })
    }

    fn sample(&mut self, decision: Decision) -> Vec<Action> {
        self.next_wake_us = decision.next_wake_us;
        let refused = decision.degraded
            || !decision.plan.urgent.is_empty()
            || !decision.plan.normal.is_empty()
            || !decision.read.is_empty();
        if refused {
            self.degraded.store(true, Ordering::Release);
        }
        let Some(stamp) = decision.plan.stamp.clone().or_else(|| self.stamp.clone()) else {
            return Vec::new();
        };
        let Some(coordinator) = self.coordinator.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for release in decision.plan.urgent {
            out.extend(coordinator.on_ack(Input::ReleaseAck {
                stamp: stamp.clone(),
                unit: release.unit,
                lease: release.lease,
                ok: false,
            }));
        }
        for quota in decision.plan.normal {
            out.extend(coordinator.on_ack(Input::QuotaAck {
                stamp: quota.stamp,
                unit: quota.unit,
                lease: quota.lease,
                ok: false,
            }));
        }
        if !decision.read.is_empty() {
            // Every requested read fails, identifying each unit so the sampler drops it.
            let values = decision.read.into_iter().map(Err).collect();
            out.extend(coordinator.on_sample(Input::Samples { stamp, values }));
        }
        out
    }

    fn tick(&mut self, now_us: u64) -> Vec<Action> {
        if !self.next_wake_us.is_some_and(|at| at <= now_us) {
            return Vec::new();
        }
        self.next_wake_us = None;
        let Some(stamp) = self.stamp.clone() else {
            return Vec::new();
        };
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| {
                coordinator.on_sample(Input::Tick { stamp, now_us })
            })
    }

    /// Interprets completed operations: registers created scopes, takes original weights into
    /// leases, and records confirmed weights and restorations.
    fn complete(&mut self, completions: Vec<Completion>) {
        let token = self.authority.as_ref().map(Authority::session_token);
        let now_ms = self.now_us() / 1000;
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
            }
        }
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
        let Some(line) = record_line(&unit, original, target, token, now_ms) else {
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
    fn reconcile(&mut self, now_us: u64) {
        let Some(authority) = self.authority.as_ref() else {
            return;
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
                    let backing_off = self
                        .retry_after
                        .get(&id)
                        .is_some_and(|due| now_ms < *due);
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
                        let Some(line) = record_line(&id, lease.original, weight, token, now_ms)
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
                    let op = match lease.original {
                        Some(weight) => Op::SetWeight {
                            gate,
                            unit: scope,
                            weight,
                        },
                        None => Op::ClearWeight { gate, unit: scope },
                    };
                    submit(
                        self.backend.as_mut(),
                        &mut self.pending,
                        op,
                        Pending::Restore { unit: id.clone() },
                    );
                }
                (None, None) => {}
            }
        }
    }

    /// Restores every lease and waits, bounded, for the restorations to complete.
    fn settle_restores(&mut self) {
        self.targets.clear();
        let deadline = self
            .now_us()
            .saturating_add(u64::try_from(RESTORE_DEADLINE.as_micros()).unwrap_or(u64::MAX));
        loop {
            let now_us = self.now_us();
            let completions = self.backend.poll(now_us / 1000);
            self.complete(completions);
            self.reconcile(now_us);
            if (self.leases.is_empty() && self.pending.is_empty()) || now_us >= deadline {
                break;
            }
            thread::sleep(SETTLE_PAUSE);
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

    fn now_us(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    fn wait_timeout(&self, now_us: u64) -> Duration {
        self.next_wake_us.map_or(WAIT_CAP, |at| {
            Duration::from_micros(at.saturating_sub(now_us)).min(WAIT_CAP)
        })
    }
}

/// Returns the registered scope for a policy unit only when its control group still matches.
fn owned_for<'a>(owned: &'a BTreeMap<String, OwnedUnit>, id: &UnitId) -> Option<&'a OwnedUnit> {
    owned
        .get(&id.unit)
        .filter(|scope| scope.control_group() == id.cgroup_identity.as_str())
}

/// Maps an observed weight to its restorable original. `None` is unset; out of range refuses.
fn original_weight(observed: Option<u64>) -> Option<Option<u16>> {
    match observed {
        None => Some(None),
        Some(raw) => u16::try_from(raw)
            .ok()
            .filter(|weight| WEIGHT_RANGE.contains(weight))
            .map(Some),
    }
}

/// Encodes the journal record for one lease.
fn record_line(
    unit: &UnitId,
    original: Option<u16>,
    applied: u16,
    token: u64,
    now_ms: u64,
) -> Option<String> {
    encode_lease(&AppliedLease {
        unit: unit.clone(),
        property: Property::CpuWeight,
        original: original.map_or(Value::Unset, |weight| Value::U64(u64::from(weight))),
        applied: Value::U64(u64::from(applied)),
        generation: unit.generation,
        session_token: token,
        applied_at_ms: now_ms,
    })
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

/// Submits an operation and remembers how to interpret its completion. Busy leaves the unit
/// untouched, so the next reconcile pass retries it.
fn submit(
    backend: &mut dyn ResourceBackend,
    pending: &mut Vec<(Ticket, Pending)>,
    op: Op<'_>,
    entry: Pending,
) {
    if let Ok(ticket) = backend.submit(op) {
        pending.push((ticket, entry));
    }
}
