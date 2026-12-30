//! Desktop equalizer routing inside the audio helper.
//!
//! While the equalizer is on, a `PipeWire` filter chain (the graph from
//! `flamewm-equalizer`, loaded by an [`Owner`]) sits between the applications and the real output.
//! The server default is then the filter's sink. This module keeps everything the window manager
//! sees on the real output: the default, its level and mute, and the stream list. Every write
//! (volume, mute, a new default) therefore lands on the device the user chose.
//!
//! With the equalizer off nothing is loaded and the default is the real output again. A curve
//! change is sent to the running filter; only the switch and a new output load or unload it.
//!
//! The reconcile runs on the serve thread, which owns the `PulseAudio` connection (it is not `Send`).
//! The owner is therefore spawned from the helper's main thread, which lives as long as the helper,
//! so `setpriv --pdeathsig` fires only when the helper itself goes. Pulse calls are never made while
//! a lock is held: the pulse callback reads the shared state.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use flamewm_api::system::{
    AudioDefaultOutputAction, AudioEndpointKind, AudioEndpointSnapshot, AudioSnapshot,
    ServiceAvailability,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_equalizer::graph::{self, SINK_NODE_NAME};
use flamewm_equalizer::owner::Owner;
use flamewm_equalizer::settings::Settings;
use flamewm_integrations_linux::pulse::PulseAdapter;

use crate::governor::{Governor, Settle};

/// Name of the filter's playback stream; it is plumbing, not an application, so it is hidden.
const FILTER_STREAM_NAME: &str = "FlameWM Equalizer";
/// The monitor source `PipeWire` derives from the filter's sink.
const FILTER_MONITOR_NAME: &str = "flamewm_equalizer.monitor";
/// The graph's coefficient sets cover the common rates; `PipeWire` picks the closest.
const SAMPLE_RATE: f64 = 48_000.0;
/// A started filter whose sink has not appeared by now is treated as failed.
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Wakes the serve loop so it runs a reconcile pass. Called from the filter's reader thread when the
/// filter process exits, so an idle helper with a running filter sleeps instead of checking on a timer.
pub type Waker = Arc<dyn Fn() + Send + Sync>;
/// How long a filter taken out of the path stays loaded while streams are still on it. The default
/// is moved off it first, so the streams follow; removing the filter earlier would cut playback.
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);
/// Shutdown polls the server for the handoff this long before the helper exits.
const SHUTDOWN_HANDOFF_POLL: Duration = Duration::from_millis(20);
/// After a retired filter is dropped, a new one waits this long, so the server has removed the old
/// chain first. The removal is normally a Pulse event that wakes the loop sooner; this is the fallback.
const RESTART_RECHECK: Duration = Duration::from_millis(250);
/// First wait before a default write the server has not confirmed is sent again. Each further
/// unconfirmed write doubles it, up to [`DEFAULT_RETRY_MAX`].
const DEFAULT_RETRY_FIRST: Duration = Duration::from_millis(50);
const DEFAULT_RETRY_MAX: Duration = Duration::from_secs(5);
/// Unconfirmed writes of one name after which the helper says so once in its log.
const UNCONFIRMED_LOG_AFTER: u32 = 3;

/// State read by the pulse callback and by request handlers.
struct Shared {
    settings: Settings,
    /// The real output (a pulse sink name): the device the user chose, whether or not the filter
    /// is in the path.
    target: Option<String>,
}

/// Paces the server-default writes of this helper. A write the server does not confirm (the next
/// pass still reports another default) is sent again only after a wait that doubles each time, up
/// to [`DEFAULT_RETRY_MAX`]. Without the pacing, a server that never takes the default makes every
/// pass write again, and each write costs a full enumeration: a loop of dozens of round trips a second.
#[derive(Default)]
struct DefaultWrites {
    /// Per target name: writes sent without the server confirming it, and the earliest next write.
    pending: HashMap<String, Pacing>,
}

#[derive(Clone, Copy)]
struct Pacing {
    unconfirmed: u32,
    retry_at: Instant,
}

impl DefaultWrites {
    /// Whether a write of `name` is sent now, given the server's current default `current`. A name the
    /// server reports as default clears its pacing. A held write waits for its deadline. A name that
    /// stayed quiet for [`DEFAULT_RETRY_MAX`] starts again from the first wait.
    fn should_write(&mut self, name: &str, current: &str, now: Instant) -> bool {
        if current == name {
            self.pending.remove(name);
            return false;
        }
        let unconfirmed = match self.pending.get(name) {
            Some(pacing) if now < pacing.retry_at => return false,
            Some(pacing) if now.duration_since(pacing.retry_at) < DEFAULT_RETRY_MAX => {
                pacing.unconfirmed
            }
            _ => 0,
        };
        if unconfirmed == UNCONFIRMED_LOG_AFTER {
            eprintln!(
                "flamewm-audio-helper: default output {name} is not confirmed by the server; retrying with a growing wait"
            );
        }
        let wait = DEFAULT_RETRY_FIRST
            .checked_mul(2u32.saturating_pow(unconfirmed))
            .map_or(DEFAULT_RETRY_MAX, |wait| wait.min(DEFAULT_RETRY_MAX));
        self.pending.insert(
            name.to_owned(),
            Pacing {
                unconfirmed: unconfirmed.saturating_add(1),
                retry_at: now + wait,
            },
        );
        true
    }

    /// The instants at which a held write becomes due, so the serve loop wakes for it.
    fn deadlines(&self) -> impl Iterator<Item = Instant> + '_ {
        self.pending.values().map(|pacing| pacing.retry_at)
    }
}

/// State owned by the serve thread's reconcile passes.
#[derive(Default)]
struct Runner {
    owner: Option<Owner>,
    running_target: Option<String>,
    /// The curve the filter has: what it was loaded with, then what was last sent to it.
    running_params: Option<String>,
    started_at: Option<Instant>,
    governor: Governor,
    settle: Settle,
    /// Set once the server reported the filter as default; a later change is external.
    default_confirmed: bool,
    /// A target that disappeared under the filter; it is taken again when it returns.
    lost_target: Option<String>,
    stamp: Option<SystemTime>,
    loaded: bool,
    /// Filters taken out of the path, each with the deadline after which it is removed regardless.
    /// They are dropped by [`Runner::drop_retired`] once no stream is left on a filter sink.
    retiring: Vec<(Owner, Instant)>,
    /// Set when a pass dropped a retired filter: no new filter is loaded before this deadline, which
    /// also wakes the loop for the pass that loads it if the server sends no event.
    restart_at: Option<Instant>,
    /// Set once the unowned-sink line is logged, so it is not repeated on every pass.
    orphan_reported: bool,
    /// Pacing of the default-output writes made by reconcile passes.
    defaults: DefaultWrites,
}

impl Runner {
    fn stop(&mut self) {
        // Dropping the owner kills its `pw-cli`, which removes the filter chain.
        self.owner = None;
        self.running_target = None;
        self.running_params = None;
        self.started_at = None;
        self.default_confirmed = false;
    }

    /// Like [`Runner::stop`], but the filter stays loaded until [`Runner::drop_retired`] sees the
    /// handoff done. The caller has already asked the server to move the default off the filter.
    fn retire(&mut self, now: Instant) {
        if let Some(owner) = self.owner.take() {
            self.retiring.push((owner, now + HANDOFF_TIMEOUT));
        }
        self.running_target = None;
        self.running_params = None;
        self.started_at = None;
        self.default_confirmed = false;
    }

    /// Removes retired filters once the default is off the filter sink and no stream is on one, or
    /// once their deadline passes.
    fn drop_retired(&mut self, raw: &AudioSnapshot, now: Instant) {
        self.retiring
            .retain(|(_, deadline)| !retirement_finished(raw, *deadline, now));
    }
}

pub struct Equalizer {
    shared: Mutex<Shared>,
    runner: Mutex<Runner>,
    path: Option<PathBuf>,
    waker: Waker,
}

impl Equalizer {
    /// Reads the settings file and prepares the routing state. Nothing is loaded until the first
    /// [`tick`](Self::tick). `waker` is called when a loaded filter exits.
    #[must_use]
    pub fn new(path: Option<PathBuf>, waker: Waker) -> Arc<Self> {
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Arc::new(Self {
            shared: Mutex::new(Shared {
                settings,
                target: None,
            }),
            runner: Mutex::new(Runner::default()),
            path,
            waker,
        })
    }

    /// One reconcile pass, from the serve thread: the filter runs exactly when it is wanted, and
    /// the server default points at the filter only while the filter is loaded.
    pub fn tick(&self, pulse: &PulseAdapter) {
        let mut runner = self.runner();
        self.reconcile(pulse, &mut runner, Instant::now());
    }

    /// The next moment a reconcile pass is needed without any Pulse event or settings change: the
    /// start deadline of a running filter, the retry after a failed start, and the restart and
    /// retirement deadlines. A running filter's exit wakes the loop through the [`Waker`] instead.
    /// `None` when nothing is pending, so an idle helper sleeps. Deadlines already passed are not
    /// returned: the pass that saw them has run.
    pub fn tick_after(&self, now: Instant) -> Option<Duration> {
        let runner = self.runner();
        let start = runner.started_at.map(|started| started + START_TIMEOUT);
        let settle = runner
            .owner
            .is_none()
            .then(|| runner.settle.ready_at())
            .flatten();
        earliest_after(
            now,
            start
                .into_iter()
                .chain(settle)
                .chain(runner.governor.deadlines())
                .chain(runner.restart_at)
                .chain(runner.defaults.deadlines())
                .chain(runner.retiring.iter().map(|(_, deadline)| *deadline)),
        )
    }

    /// Puts the default back on the real output and removes the filter, before the helper exits.
    /// Waits, bounded, for the server to report the default off the filter, so the filter is not
    /// removed while streams still point at it.
    pub fn shutdown(&self, pulse: &PulseAdapter) {
        let mut runner = self.runner();
        let target = self.lock().target.clone();
        runner.retire(Instant::now());
        let deadline = Instant::now() + HANDOFF_TIMEOUT;
        loop {
            // On every pass, so a move the server refused on a stale snapshot is retried.
            let raw = pulse.snapshot();
            if let Some(target) = &target {
                restore_default(pulse, &raw, target, &mut runner.defaults, Instant::now());
            }
            runner.drop_retired(&raw, Instant::now());
            if runner.retiring.is_empty() || Instant::now() >= deadline {
                break;
            }
            thread::sleep(SHUTDOWN_HANDOFF_POLL);
        }
        runner.stop();
        runner.retiring.clear();
    }

    fn runner(&self) -> MutexGuard<'_, Runner> {
        self.runner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The snapshot the window manager should see: the real output in place of the filter.
    #[must_use]
    pub fn view(&self, raw: AudioSnapshot) -> AudioSnapshot {
        let target = self.lock().target.clone();
        project(raw, target.as_deref())
    }

    /// A default-output request. With the filter wanted, the choice becomes the real output: the
    /// server default stays on the filter and the filter is re-pointed at the chosen device.
    pub fn default_output(
        &self,
        pulse: &PulseAdapter,
        action: AudioDefaultOutputAction,
    ) -> FlameResult<()> {
        if !self.lock().settings.enabled {
            return pulse.set_default_output(action);
        }
        let raw = pulse.snapshot();
        if raw.generation != action.generation || raw.server_generation != action.server_generation
        {
            return Err(stale());
        }
        let endpoint = raw
            .endpoints
            .iter()
            .find(|endpoint| {
                endpoint.kind == AudioEndpointKind::Sink && endpoint.id == action.endpoint_id
            })
            .ok_or_else(|| {
                FlameError::new(
                    ErrorCode::InvalidArgument,
                    "audio sink endpoint is unavailable",
                )
            })?;
        if is_filter_sink(endpoint) {
            return Ok(());
        }
        self.lock().target = Some(endpoint.name.clone());
        {
            let mut runner = self.runner();
            runner.governor.reset();
            runner.lost_target = None;
        }
        // With no filter in the path nothing else would move the default before the settle time.
        if !raw.endpoints.iter().any(is_filter_sink) {
            pulse.set_default_output(action)?;
        }
        // The window manager already shows the new output. Re-point the server default now, rather than
        // on the next pass, so audio does not stay on the old device until a timer or a Pulse event.
        self.tick(pulse);
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reload(&self, runner: &mut Runner) {
        let Some(path) = &self.path else {
            return;
        };
        let stamp = fs::metadata(path).and_then(|meta| meta.modified()).ok();
        if runner.loaded && stamp == runner.stamp {
            return;
        }
        runner.loaded = true;
        runner.stamp = stamp;
        let settings = Settings::load(path);
        // A settings write is a user change: the breaker and the back-off start over.
        runner.governor.reset();
        self.lock().settings = settings;
    }

    /// One reconcile pass. Makes the running filter match the settings and the real output.
    fn reconcile(&self, pulse: &PulseAdapter, runner: &mut Runner, now: Instant) {
        let raw = pulse.snapshot();
        if raw.availability != ServiceAvailability::Available {
            runner.settle.clear();
            runner.governor.unhealthy(now);
            // Without Pulse no handoff can be observed, so only a retired filter's deadline removes it.
            // `tick_after` still returns that deadline, so the serve loop wakes for it.
            if drop_expired(&mut runner.retiring, now) {
                runner.restart_at = Some(now + RESTART_RECHECK);
            }
            return;
        }
        self.reload(runner);
        let retiring_before = runner.retiring.len();
        runner.drop_retired(&raw, now);
        // A filter dropped on this pass may still be listed in `raw`, and its removal must reach the
        // server before a new chain loads under the same name. The removal is a Pulse event; the
        // restart deadline covers a server that sends none.
        let dropped = runner.retiring.len() < retiring_before;
        if dropped {
            runner.restart_at = Some(now + RESTART_RECHECK);
        }
        // A retired filter stays in the path until its streams have moved. Keep the default on the real
        // output meanwhile: the move made at retire time may have been refused, and nothing retries it.
        if !runner.retiring.is_empty() {
            let target = self.lock().target.clone();
            if let Some(target) = target {
                restore_default(pulse, &raw, &target, &mut runner.defaults, now);
            }
        }
        if runner.owner.as_mut().is_some_and(Owner::has_exited) {
            eprintln!("flamewm-audio-helper: equalizer filter exited");
            // The dead filter may still be the default: hand the default back before the restart wait.
            if let Some(target) = self.lock().target.clone() {
                restore_default(pulse, &raw, &target, &mut runner.defaults, now);
            }
            runner.governor.unhealthy(now);
            runner.stop();
        }
        let filter_present = raw.endpoints.iter().any(is_filter_sink);
        let (wanted, bands, preamp) = {
            let shared = self.lock();
            let settings = &shared.settings;
            (settings.enabled, settings.bands, settings.preamp)
        };
        // Off, or the circuit breaker is open: take the filter out of the path and follow the server.
        if !wanted || runner.governor.is_open(now) {
            // The real output is whatever the server default is, and it stays so.
            self.follow_real_output(&raw);
            runner.settle.clear();
            if runner.owner.is_some() || raw.sink_name == SINK_NODE_NAME {
                let target = self.lock().target.clone();
                if let Some(target) = target {
                    restore_default(pulse, &raw, &target, &mut runner.defaults, now);
                }
                runner.retire(now);
            }
            // A sink is loaded that no owner here holds, and nothing retired is pending: it is left in
            // place, since this helper has no handle to remove it safely. Logged once per appearance.
            let settled = runner.restart_at.is_none_or(|at| now >= at);
            if filter_present && runner.owner.is_none() && runner.retiring.is_empty() && settled {
                if !runner.orphan_reported {
                    eprintln!(
                        "flamewm-audio-helper: equalizer sink {SINK_NODE_NAME} is loaded without an owner; left in place"
                    );
                    runner.orphan_reported = true;
                }
            } else if !filter_present {
                runner.orphan_reported = false;
            }
            return;
        }

        // The device under a running filter is gone: unload without writing a default, so the server
        // picks the fallback itself and returns to the device when it comes back.
        if runner
            .running_target
            .as_deref()
            .is_some_and(|name| !is_real_sink_named(&raw, name))
        {
            runner.lost_target.clone_from(&runner.running_target);
            runner.governor.unhealthy(now);
            runner.stop();
            runner.restart_at = Some(now + RESTART_RECHECK);
            return;
        }
        if let Some(name) = runner
            .lost_target
            .take_if(|name| is_real_sink_named(&raw, name))
        {
            self.lock().target = Some(name);
        }
        // The default left the filter for another device: that is a choice to follow, not to undo.
        if runner.default_confirmed && is_real_sink_named(&raw, &raw.sink_name) {
            runner.lost_target = None;
            self.lock().target = Some(raw.sink_name.clone());
        }
        let Some(target) = self.resolve_target(&raw, runner.owner.is_some()) else {
            runner.settle.clear();
            runner.stop();
            return;
        };
        let params = graph::filter_chain_params(&bands, preamp, SAMPLE_RATE);

        if runner.owner.is_some() && runner.running_target.as_deref() != Some(target.as_str()) {
            // Route to the real output before the filter goes away, so nothing points at a dead node.
            restore_default(pulse, &raw, &target, &mut runner.defaults, now);
            runner.governor.unhealthy(now);
            runner.retire(now);
        }
        // Before the sink is announced pw-cli cannot find it; the pass that sees it sends the curve.
        if filter_present
            && runner.running_params.as_deref() != Some(params.as_str())
            && let Some(owner) = runner.owner.as_mut()
        {
            match owner.set_params(&params) {
                Ok(()) => runner.running_params = Some(params.clone()),
                Err(error) => {
                    eprintln!("flamewm-audio-helper: equalizer could not be updated: {error}");
                    restore_default(pulse, &raw, &target, &mut runner.defaults, now);
                    runner.governor.unhealthy(now);
                    runner.retire(now);
                }
            }
        }
        if runner.owner.is_some()
            && !filter_present
            && runner
                .started_at
                .is_some_and(|started| now.duration_since(started) > START_TIMEOUT)
        {
            eprintln!("flamewm-audio-helper: equalizer sink did not appear; giving up for now");
            restore_default(pulse, &raw, &target, &mut runner.defaults, now);
            runner.governor.unhealthy(now);
            runner.retire(now);
        }
        let Some(id) = raw
            .endpoints
            .iter()
            .find(|e| is_real_sink(e) && e.name == target)
            .map(|e| e.id)
        else {
            return;
        };
        let settled = runner.settle.settled(&target, id, now);
        // A retired filter still holds the chain name until it is removed: never load a second one.
        if settled
            && start_allowed(
                runner.owner.is_some(),
                !runner.retiring.is_empty(),
                dropped,
                &runner.governor,
                now,
            )
            && runner.governor.take(now)
        {
            let Ok(args) = graph::filter_chain_args(&bands, preamp, SAMPLE_RATE, &target) else {
                return;
            };
            let waker = Arc::clone(&self.waker);
            match Owner::start(&args, move || waker()) {
                Ok(owner) => {
                    runner.owner = Some(owner);
                    runner.running_target = Some(target.clone());
                    runner.running_params = Some(params);
                    runner.started_at = Some(now);
                }
                Err(error) => {
                    eprintln!("flamewm-audio-helper: equalizer could not start: {error}");
                }
            }
        }
        if runner.owner.is_some() && filter_present {
            let Some(sink) = raw.endpoints.iter().find(|e| is_filter_sink(e)) else {
                return;
            };
            if raw.sink_name == sink.name {
                runner.default_confirmed = true;
                runner.governor.healthy(now);
                return;
            }
            // Something moved the default back after it was confirmed: re-writing is rate limited and
            // counts towards the breaker, so it never becomes a fight.
            if runner.default_confirmed {
                runner.governor.unhealthy(now);
                if !runner.governor.ready(now) || !runner.governor.take(now) {
                    // An opened breaker unloads the filter on the next pass.
                    runner.restart_at = Some(now + RESTART_RECHECK);
                    return;
                }
                runner.default_confirmed = false;
            }
            if runner
                .defaults
                .should_write(&sink.name, &raw.sink_name, now)
            {
                set_default(pulse, &raw, &sink.name);
            }
        } else if runner.owner.is_some() {
            // Loaded but not announced yet: the default stays on the real output.
            restore_default(pulse, &raw, &target, &mut runner.defaults, now);
        }
    }

    /// With the filter off, the real output tracks the server default.
    fn follow_real_output(&self, raw: &AudioSnapshot) {
        if is_real_sink_named(raw, &raw.sink_name) {
            self.lock().target = Some(raw.sink_name.clone());
        }
    }

    /// The real output for the filter. A running filter keeps the current target; before a load the
    /// server default wins, so a device the user or server picked is followed.
    fn resolve_target(&self, raw: &AudioSnapshot, running: bool) -> Option<String> {
        let current = self
            .lock()
            .target
            .clone()
            .filter(|name| is_real_sink_named(raw, name));
        let default = is_real_sink_named(raw, &raw.sink_name).then(|| raw.sink_name.clone());
        let preferred = if running {
            current.or(default)
        } else {
            default.or(current)
        };
        let chosen = preferred.or_else(|| {
            raw.endpoints
                .iter()
                .find(|e| e.kind == AudioEndpointKind::Sink && e.is_default && !is_filter_sink(e))
                .or_else(|| raw.endpoints.iter().find(|e| is_real_sink(e)))
                .map(|e| e.name.clone())
        })?;
        if !graph::valid_node_name(&chosen) {
            return None;
        }
        self.lock().target = Some(chosen.clone());
        Some(chosen)
    }
}

/// Makes `name` the server default if it is not already, and the filter is not in the path. The write
/// is paced by `writes`, see [`DefaultWrites::should_write`].
fn restore_default(
    pulse: &PulseAdapter,
    raw: &AudioSnapshot,
    name: &str,
    writes: &mut DefaultWrites,
    now: Instant,
) {
    // Another real device as default is a choice: it is never written over.
    if may_restore(raw, name) && writes.should_write(name, &raw.sink_name, now) {
        set_default(pulse, raw, name);
    }
}

/// Only the filter (or a missing sink) is moved off.
fn may_restore(raw: &AudioSnapshot, name: &str) -> bool {
    is_real_sink_named(raw, name) && !is_real_sink_named(raw, &raw.sink_name)
}

fn set_default(pulse: &PulseAdapter, raw: &AudioSnapshot, name: &str) {
    let Some(endpoint) = raw
        .endpoints
        .iter()
        .find(|e| e.kind == AudioEndpointKind::Sink && e.name == name)
    else {
        return;
    };
    let action = AudioDefaultOutputAction {
        endpoint_id: endpoint.id,
        generation: raw.generation,
        server_generation: raw.server_generation,
    };
    if let Err(error) = pulse.set_default_output(action) {
        // Stale snapshots are normal while devices change; the next pass uses a fresh one.
        eprintln!("flamewm-audio-helper: equalizer default output: {error}");
    }
}

fn stale() -> FlameError {
    FlameError::new(ErrorCode::InvalidArgument, "stale audio sink selection")
}

fn is_filter_sink(endpoint: &AudioEndpointSnapshot) -> bool {
    endpoint.kind == AudioEndpointKind::Sink && endpoint.name == SINK_NODE_NAME
}

/// The filter's sink and its monitor source: both are plumbing and are hidden from the list.
fn is_filter_endpoint(endpoint: &AudioEndpointSnapshot) -> bool {
    is_filter_sink(endpoint) || endpoint.name == FILTER_MONITOR_NAME
}

fn is_real_sink(endpoint: &AudioEndpointSnapshot) -> bool {
    endpoint.kind == AudioEndpointKind::Sink && !is_filter_sink(endpoint)
}

fn is_real_sink_named(raw: &AudioSnapshot, name: &str) -> bool {
    raw.endpoints
        .iter()
        .any(|e| is_real_sink(e) && e.name == name)
}

/// Whether the default has left the filter and no stream is still on one of its sinks.
fn handed_off(raw: &AudioSnapshot) -> bool {
    raw.sink_name != SINK_NODE_NAME
        && !raw.streams.iter().any(|stream| {
            raw.endpoints
                .iter()
                .any(|e| is_filter_sink(e) && e.id == stream.endpoint_id)
        })
}

/// Whether a retired filter can be removed: its handoff is done, or its deadline has passed.
fn retirement_finished(raw: &AudioSnapshot, deadline: Instant, now: Instant) -> bool {
    now >= deadline || handed_off(raw)
}

/// Whether a new filter may be loaded on this pass: none runs, no retired one is loaded, the pass did
/// not just drop one, and the governor agrees.
fn start_allowed(
    filter_running: bool,
    retiring: bool,
    dropped: bool,
    governor: &Governor,
    now: Instant,
) -> bool {
    !filter_running && !retiring && !dropped && governor.ready(now)
}

/// Drops retired filters whose deadline has passed, for passes that cannot see the handoff. Returns
/// whether any was dropped.
fn drop_expired<T>(retiring: &mut Vec<(T, Instant)>, now: Instant) -> bool {
    let before = retiring.len();
    retiring.retain(|(_, deadline)| now < *deadline);
    retiring.len() < before
}

/// The wait until the earliest of `deadlines` still ahead of `now`. Deadlines already passed are not
/// returned: the pass that saw them has run.
fn earliest_after(now: Instant, deadlines: impl Iterator<Item = Instant>) -> Option<Duration> {
    deadlines.filter(|at| *at > now).min().map(|at| at - now)
}

/// The view the window manager gets. With the filter in the path (its sink exists and a real output
/// is known), the filter's sink is hidden, the real output is the default and carries the level
/// and mute, and streams on the filter are shown on the real output. Anything else is unchanged.
#[must_use]
pub fn project(mut raw: AudioSnapshot, target: Option<&str>) -> AudioSnapshot {
    let Some(filter_id) = raw
        .endpoints
        .iter()
        .find(|e| is_filter_sink(e))
        .map(|e| e.id)
    else {
        return raw;
    };
    let Some(real) = target.and_then(|name| {
        raw.endpoints
            .iter()
            .find(|e| is_real_sink(e) && e.name == name)
            .cloned()
    }) else {
        raw.endpoints.retain(|e| !is_filter_endpoint(e));
        return raw;
    };
    raw.endpoints.retain(|e| !is_filter_endpoint(e));
    for endpoint in &mut raw.endpoints {
        if endpoint.kind == AudioEndpointKind::Sink {
            endpoint.is_default = endpoint.id == real.id;
        }
    }
    raw.streams
        .retain(|stream| stream.name != FILTER_STREAM_NAME);
    for stream in &mut raw.streams {
        if stream.endpoint_id == filter_id {
            stream.endpoint_id = real.id;
        }
    }
    raw.sink_name = real.name;
    raw.volume_percent = real.volume_percent;
    raw.muted = real.muted;
    raw
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::system::AudioStreamSnapshot;

    fn sink(id: u32, name: &str, volume: u8, is_default: bool) -> AudioEndpointSnapshot {
        AudioEndpointSnapshot {
            id,
            kind: AudioEndpointKind::Sink,
            name: name.to_owned(),
            description: name.to_owned(),
            volume_percent: volume,
            muted: false,
            is_default,
        }
    }

    fn snapshot_with_filter() -> AudioSnapshot {
        AudioSnapshot {
            availability: ServiceAvailability::Available,
            sink_name: SINK_NODE_NAME.to_owned(),
            volume_percent: 100,
            endpoints: vec![
                sink(1, "alsa_output.real", 40, false),
                sink(2, SINK_NODE_NAME, 100, true),
            ],
            streams: vec![
                AudioStreamSnapshot {
                    id: 10,
                    endpoint_id: 2,
                    name: "Music".to_owned(),
                    ..AudioStreamSnapshot::default()
                },
                AudioStreamSnapshot {
                    id: 11,
                    endpoint_id: 2,
                    name: FILTER_STREAM_NAME.to_owned(),
                    ..AudioStreamSnapshot::default()
                },
            ],
            ..AudioSnapshot::default()
        }
    }

    fn no_wake() -> Waker {
        Arc::new(|| {})
    }

    /// With nothing loaded, pending or retrying, the equalizer asks for no tick at all.
    #[test]
    fn idle_equalizer_needs_no_tick() {
        let equalizer = Equalizer::new(None, no_wake());
        assert_eq!(equalizer.tick_after(Instant::now()), None);
    }

    /// A held start is retried at its deadline, not on a fixed tick before it.
    #[test]
    fn retry_deadline_is_the_only_wake_up() {
        let equalizer = Equalizer::new(None, no_wake());
        let now = Instant::now();
        equalizer.runner().restart_at = Some(now + Duration::from_secs(3));
        let after = equalizer.tick_after(now).expect("retry is pending");
        assert_eq!(after, Duration::from_secs(3));
        // Once the deadline has passed its pass has run; it is not returned again.
        assert_eq!(equalizer.tick_after(now + Duration::from_secs(3)), None);
    }

    #[test]
    fn filter_sink_is_hidden_and_the_real_output_is_the_default() {
        let view = project(snapshot_with_filter(), Some("alsa_output.real"));
        assert_eq!(view.endpoints.len(), 1);
        assert_eq!(view.endpoints[0].name, "alsa_output.real");
        assert!(view.endpoints[0].is_default);
        assert_eq!(view.sink_name, "alsa_output.real");
        assert_eq!(view.volume_percent, 40, "the level is the real device's");
    }

    #[test]
    fn application_streams_follow_to_the_real_output_and_the_filter_stream_is_hidden() {
        let view = project(snapshot_with_filter(), Some("alsa_output.real"));
        assert_eq!(view.streams.len(), 1);
        assert_eq!(view.streams[0].name, "Music");
        assert_eq!(view.streams[0].endpoint_id, 1);
    }

    #[test]
    fn without_a_known_real_output_only_the_filter_sink_is_hidden() {
        let view = project(snapshot_with_filter(), None);
        assert_eq!(view.endpoints.len(), 1);
        assert_eq!(view.sink_name, SINK_NODE_NAME);
    }

    #[test]
    fn the_filter_monitor_source_is_hidden_too() {
        let mut raw = snapshot_with_filter();
        raw.endpoints.push(AudioEndpointSnapshot {
            id: 3,
            kind: AudioEndpointKind::Source,
            name: FILTER_MONITOR_NAME.to_owned(),
            description: "Monitor of FlameWM Equalizer".to_owned(),
            volume_percent: 100,
            muted: false,
            is_default: false,
        });
        let view = project(raw, Some("alsa_output.real"));
        assert!(view.endpoints.iter().all(|e| e.name != FILTER_MONITOR_NAME));
    }

    #[test]
    fn without_a_filter_the_snapshot_is_unchanged() {
        let mut plain = snapshot_with_filter();
        plain.endpoints.retain(|e| !is_filter_sink(e));
        plain.streams.clear();
        assert_eq!(project(plain.clone(), Some("alsa_output.real")), plain);
    }

    #[test]
    fn handoff_needs_the_default_and_every_stream_off_the_filter() {
        let mut raw = snapshot_with_filter();
        assert!(!handed_off(&raw), "the default is still on the filter");
        raw.sink_name = "alsa_output.real".to_owned();
        assert!(!handed_off(&raw), "the Music stream is still on the filter");
        raw.streams[0].endpoint_id = 1;
        assert!(!handed_off(&raw), "the filter's own stream is still on it");
        raw.streams[1].endpoint_id = 1;
        assert!(handed_off(&raw));
    }

    #[test]
    fn a_filter_sink_already_gone_holds_no_stream() {
        let mut raw = snapshot_with_filter();
        raw.endpoints.retain(|e| !is_filter_sink(e));
        raw.sink_name = "alsa_output.real".to_owned();
        assert!(handed_off(&raw));
    }

    #[test]
    fn a_retired_filter_is_removed_at_handoff_or_at_its_deadline() {
        let now = Instant::now();
        let deadline = now + HANDOFF_TIMEOUT;
        let mut raw = snapshot_with_filter();
        assert!(!retirement_finished(&raw, deadline, now));
        assert!(
            retirement_finished(&raw, deadline, deadline),
            "deadline reached"
        );
        raw.sink_name = "alsa_output.real".to_owned();
        raw.streams.clear();
        assert!(retirement_finished(&raw, deadline, now), "handed off early");
    }

    #[test]
    fn a_new_filter_waits_for_the_retired_one_and_the_back_off() {
        let now = Instant::now();
        let mut governor = Governor::default();
        assert!(start_allowed(false, false, false, &governor, now));
        assert!(!start_allowed(true, false, false, &governor, now), "runs");
        assert!(
            !start_allowed(false, true, false, &governor, now),
            "retiring"
        );
        assert!(
            !start_allowed(false, false, true, &governor, now),
            "dropped"
        );
        assert!(governor.take(now));
        assert!(!start_allowed(false, false, false, &governor, now));
    }

    /// Guarantee: a default the user moved to another device is never written over.
    #[test]
    fn restore_only_moves_the_default_off_the_filter() {
        let mut raw = snapshot_with_filter();
        assert!(may_restore(&raw, "alsa_output.real"));
        raw.endpoints.push(sink(3, "bluez_output.x", 50, true));
        raw.sink_name = "bluez_output.x".to_owned();
        assert!(!may_restore(&raw, "alsa_output.real"));
    }

    #[test]
    fn a_running_filter_keeps_its_target_and_a_new_load_follows_the_default() {
        let equalizer = Equalizer::new(None, no_wake());
        let mut raw = snapshot_with_filter();
        raw.endpoints.push(sink(3, "bluez_output.x", 50, false));
        raw.sink_name = "bluez_output.x".to_owned();
        equalizer.lock().target = Some("alsa_output.real".to_owned());
        assert_eq!(
            equalizer.resolve_target(&raw, true).as_deref(),
            Some("alsa_output.real")
        );
        assert_eq!(
            equalizer.resolve_target(&raw, false).as_deref(),
            Some("bluez_output.x")
        );
    }

    #[test]
    fn the_wait_is_the_earliest_deadline_still_ahead() {
        let now = Instant::now();
        let secs = Duration::from_secs;
        assert_eq!(earliest_after(now, std::iter::empty::<Instant>()), None);
        assert_eq!(earliest_after(now, [now].into_iter()), None);
        assert_eq!(
            earliest_after(now, [now + secs(5), now + secs(2), now].into_iter()),
            Some(secs(2))
        );
    }

    /// Without Pulse a retired filter goes at its deadline only: entries still ahead of their deadline
    /// stay, and the drop reports whether anything went.
    #[test]
    fn drop_expired_removes_only_entries_past_their_deadline() {
        let now = Instant::now();
        let later = now + Duration::from_secs(2);
        let mut retiring = vec![("old", now), ("new", later)];
        assert!(
            drop_expired(&mut retiring, now),
            "the past deadline is dropped"
        );
        assert_eq!(retiring, vec![("new", later)]);
        assert!(
            !drop_expired(&mut retiring, now),
            "nothing else has expired"
        );
        assert!(drop_expired(&mut retiring, later));
        assert_eq!(retiring, [] as [(&str, std::time::Instant); 0]);
    }
}
