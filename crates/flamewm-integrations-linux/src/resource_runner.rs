//! Off-thread owner that drives the resource coordinator against a backend.
//!
//! The runner is the only place where coordinator actions meet the backend. A
//! `MutationGate` cannot be constructed without a supervisor recovery proof, and
//! every mutating backend operation requires one, so no mutation is submitted here. Reads need
//! only `ReadAccess`, and the runner submits none. Each
//! refused read becomes a failed sample and each refused release or quota becomes
//! a failed acknowledgement, which keeps the coordinator fail-closed. Any refusal
//! sets the `degraded` flag; nothing panics.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flamewm_api::resource_mailbox::{FactSource, Receiver};
use flamewm_api::resource_policy::WindowResourceSnapshot;
use flamewm_api::resource_sampler::{Context, Decision, Input, PsiState, Stamp};
use flamewm_api::resource_status::{
    Availability, CapabilitiesSummary, ResourceStatus, RestoreHealth, StatusSlot,
};
use flamewm_api::resource_worker::{Action, Coordinator, Prefs};

use crate::resource_backend::ResourceBackend;
use crate::resource_supervisor::Authority;

/// Demotion debounce handed to each per-session policy. No value is specified by the
/// design documents yet; this is a placeholder to be confirmed before enabling control.
const DEMOTION_MS: u64 = 5_000;
/// Longest blocking wait, so that a stop request is observed promptly.
const WAIT_CAP: Duration = Duration::from_millis(250);
/// Longest time the handle waits for the thread to finish on drop.
const SHUTDOWN_DEADLINE: Duration = Duration::from_millis(500);
/// Upper bound on actions processed per wakeup, guarding against feedback loops.
const MAX_STEPS: usize = 256;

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
        // On timeout the thread is detached rather than blocking the caller.
        if !matches!(
            finished.recv_timeout(SHUTDOWN_DEADLINE),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            let _ = thread.join();
        }
    }
}

/// Starts the runner thread that serializes snapshots, facts and backend completions.
///
/// # Errors
///
/// Returns the operating system error when the thread cannot be created.
pub fn spawn(
    prefs: Prefs,
    receiver: Receiver<WindowResourceSnapshot, ()>,
    facts: impl FactSource + Send + 'static,
    backend: impl ResourceBackend + Send + 'static,
    status: StatusSlot,
) -> io::Result<RunnerHandle> {
    spawn_with_authority(prefs, receiver, facts, backend, status, None)
}

/// Starts the runner thread, optionally with authority minted by the resource supervisor.
///
/// Authority only lifts the recovery-readiness and quota-opt-in intersections. Without it the
/// runner behaves exactly as [`spawn`] does, so every mutation stays closed.
///
/// # Errors
///
/// Returns the operating system error when the thread cannot be created.
pub fn spawn_with_authority(
    prefs: Prefs,
    receiver: Receiver<WindowResourceSnapshot, ()>,
    facts: impl FactSource + Send + 'static,
    backend: impl ResourceBackend + Send + 'static,
    status: StatusSlot,
    authority: Option<Authority>,
) -> io::Result<RunnerHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let degraded = Arc::new(AtomicBool::new(false));
    let (finished_tx, finished_rx) = mpsc::channel();
    let runner = Runner {
        backend,
        facts,
        prefs,
        authority,
        started: Instant::now(),
        coordinator: None,
        stamp: None,
        next_wake_us: None,
        degraded: Arc::clone(&degraded),
        status,
        conflict: false,
        fullscreen_active: false,
        last_published: None,
    };
    let thread_stop = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("flamewm-resource-runner".to_owned())
        .spawn(move || runner.run(receiver, thread_stop, finished_tx))?;
    Ok(RunnerHandle {
        stop,
        degraded,
        finished: Some(finished_rx),
        thread: Some(thread),
    })
}

struct Runner<B, F> {
    backend: B,
    facts: F,
    prefs: Prefs,
    authority: Option<Authority>,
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
}

impl<B: ResourceBackend, F: FactSource> Runner<B, F> {
    fn run(
        mut self,
        receiver: Receiver<WindowResourceSnapshot, ()>,
        stop: Arc<AtomicBool>,
        _finished: mpsc::Sender<()>,
    ) {
        while !stop.load(Ordering::Acquire) {
            let now_us = self.now_us();
            let wake = receiver.wait(self.wait_timeout(now_us));
            // Completions are drained even though none can exist without a gate.
            drop(self.backend.poll(now_us / 1000));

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
            self.publish_status();
            if wake.closed {
                break;
            }
        }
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
        self.coordinator
            .as_mut()
            .map_or_else(Vec::new, |coordinator| {
                coordinator.on_snapshot(&snapshot, now_us / 1000)
            })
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
                // Nothing is owned, so there is nothing to restore.
                Action::ReleaseAll => {
                    self.fullscreen_active = false;
                    Vec::new()
                }
                // Weight changes need an owned scope, which needs a gate: refused.
                Action::ApplyPolicy(plan) => {
                    self.fullscreen_active = plan.fullscreen_active;
                    self.degraded.store(true, Ordering::Release);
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

    /// Publishes the status when it differs from the last one. Capabilities are Unavailable because
    /// the runner holds no backend, and no boost or cap group is reported because no app identity is
    /// proven. The lock is applied by `StatusPublisher::snapshot`, so the stored lock stays false.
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
        if let Ok(mut slot) = self.status.lock() {
            *slot = Some(status.clone());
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
