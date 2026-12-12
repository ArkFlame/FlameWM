//! Off-thread owner that drives the resource coordinator against a backend.
//!
//! The runner is the only place where coordinator actions meet the backend. Supervision runs on
//! the runner thread, never on the compositor thread. A `MutationGate` cannot be constructed
//! without a supervisor recovery proof, and every mutating backend operation requires one, so
//! mutations stay closed unless supervision minted authority. Reads need only `ReadAccess`, and
//! the runner submits none. Each refused read becomes a failed sample and each refused release or
//! quota becomes a failed acknowledgement, which keeps the coordinator fail-closed. Any refusal
//! sets the `degraded` flag; nothing panics.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flamewm_api::paths::XdgDirs;
use flamewm_api::resource_mailbox::{FactSource, Receiver};
use flamewm_api::resource_policy::WindowResourceSnapshot;
use flamewm_api::resource_sampler::{Context, Decision, Input, PsiState, Stamp};
use flamewm_api::resource_status::{
    Availability, CapabilitiesSummary, ResourceStatus, RestoreHealth, StatusSlot,
};
use flamewm_api::resource_worker::{Action, Coordinator, Prefs};
use flamewm_platform::resource_journal::Journal;

use crate::resource_backend::{NoopResourceBackend, ResourceBackend};
use crate::resource_capabilities;
use crate::resource_supervisor::{Authority, Refusal, Refused, supervise};
use crate::resource_sweep_io::SystemdSweepIo;
use crate::resource_systemd_backend::SystemdResourceBackend;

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
            let supervision = supervise_runner(prefs);
            if supervision.refused.is_some() {
                thread_degraded.store(true, Ordering::Release);
            }
            let runner = Runner {
                backend: supervision.backend,
                facts,
                prefs,
                authority: supervision.authority,
                _refused: supervision.refused,
                started: Instant::now(),
                coordinator: None,
                stamp: None,
                next_wake_us: None,
                degraded: thread_degraded,
                status,
                conflict: false,
                fullscreen_active: false,
                last_published: None,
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
    /// Kept alive until the runner stops, so a session marker keeps guarding this session.
    refused: Option<Refused>,
}

/// Runs supervision on the runner thread. A refusal leaves the runner degraded and read-only.
fn supervise_runner(prefs: Prefs) -> Supervision {
    if !prefs.enabled {
        return Supervision {
            backend: Box::new(NoopResourceBackend::default()),
            authority: None,
            refused: None,
        };
    }
    try_supervise(prefs).unwrap_or_else(|refused| Supervision {
        backend: Box::new(NoopResourceBackend::default()),
        authority: None,
        refused: Some(refused),
    })
}

/// Connects the systemd backends and mints authority. Setup failures are refusals as well.
fn try_supervise(prefs: Prefs) -> Result<Supervision, Refused> {
    let dirs = XdgDirs::from_env();
    let runtime = dirs.runtime_dir().ok_or(Refusal::Io)?;
    let journal = Journal::open(runtime).map_err(|_| Refusal::Io)?;
    // The probe backend is the one `supervise` drives; the sweep needs its own because
    // `SystemdSweepIo` holds its backend mutably for the whole sweep.
    let mut probe = SystemdResourceBackend::connect().map_err(|_| Refusal::ManagerCapability)?;
    let mut sweep_backend =
        SystemdResourceBackend::connect().map_err(|_| Refusal::ManagerCapability)?;
    let capabilities = resource_capabilities::probe();
    let outcome = {
        let mut io = SystemdSweepIo::new(&mut sweep_backend, None, &journal);
        supervise(
            &journal,
            &capabilities,
            prefs,
            &mut probe,
            &mut io,
            epoch_ms(),
        )
    };
    Ok(match outcome {
        Ok(authority) => Supervision {
            backend: Box::new(probe),
            authority: Some(authority),
            refused: None,
        },
        Err(refused) => Supervision {
            backend: Box::new(NoopResourceBackend::default()),
            authority: None,
            refused: Some(refused),
        },
    })
}

/// Wall-clock milliseconds since the Unix epoch, saturating at the bounds.
fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

struct Runner<F> {
    backend: Box<dyn ResourceBackend>,
    facts: F,
    prefs: Prefs,
    authority: Option<Authority>,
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
