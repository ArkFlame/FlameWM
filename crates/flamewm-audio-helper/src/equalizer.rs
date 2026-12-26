//! Desktop equalizer routing inside the audio helper.
//!
//! While the equalizer is on and its curve is not flat, a `PipeWire` filter chain (the graph from
//! `flamewm-equalizer`, loaded by an [`Owner`]) sits between the applications and the real output.
//! The server default is then the filter's sink. This module keeps everything the window manager
//! sees on the real output: the default, its level and mute, and the stream list. Every write
//! (volume, mute, a new default) therefore lands on the device the user chose.
//!
//! With the equalizer off, or on with a flat curve, nothing is loaded and the default is the real
//! output again: the audio path is unchanged.
//!
//! The reconcile runs on the serve thread, which owns the `PulseAudio` connection (it is not `Send`).
//! The owner is therefore spawned from the helper's main thread, which lives as long as the helper,
//! so `setpriv --pdeathsig` fires only when the helper itself goes. Pulse calls are never made while
//! a lock is held: the pulse callback reads the shared state.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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

/// Name of the filter's playback stream; it is plumbing, not an application, so it is hidden.
const FILTER_STREAM_NAME: &str = "FlameWM Equalizer";
/// The monitor source `PipeWire` derives from the filter's sink.
const FILTER_MONITOR_NAME: &str = "flamewm_equalizer.monitor";
/// The graph's coefficient sets cover the common rates; `PipeWire` picks the closest.
const SAMPLE_RATE: f64 = 48_000.0;
/// A changed curve is applied once it has been still this long, so a dragged slider restarts the
/// filter once, at the end of the drag.
const SETTLE: Duration = Duration::from_millis(200);
/// A started filter whose sink has not appeared by now is treated as failed.
const START_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(8);
/// While a filter process runs, how often its exit is checked. The process has no event the helper
/// can wait on, so this is the one periodic wake-up left, and only while a filter is loaded.
const OWNER_CHECK: Duration = Duration::from_secs(1);

/// State read by the pulse callback and by request handlers.
struct Shared {
    settings: Settings,
    /// The real output (a pulse sink name): the device the user chose, whether or not the filter
    /// is in the path.
    target: Option<String>,
}

/// State owned by the serve thread's reconcile passes.
#[derive(Default)]
struct Runner {
    owner: Option<Owner>,
    running_args: Option<String>,
    started_at: Option<Instant>,
    args_seen: Option<String>,
    args_changed_at: Option<Instant>,
    retry_at: Option<Instant>,
    backoff: Option<Duration>,
    stamp: Option<SystemTime>,
    loaded: bool,
}

impl Runner {
    fn stop(&mut self) {
        // Dropping the owner kills its `pw-cli`, which removes the filter chain.
        self.owner = None;
        self.running_args = None;
        self.started_at = None;
    }

    fn back_off(&mut self, now: Instant) {
        let next = self.backoff.map_or(RETRY_FIRST, |d| (d * 2).min(RETRY_MAX));
        self.backoff = Some(next);
        self.retry_at = Some(now + next);
    }
}

pub struct Equalizer {
    shared: Mutex<Shared>,
    runner: Mutex<Runner>,
    path: Option<PathBuf>,
}

impl Equalizer {
    /// Reads the settings file and prepares the routing state. Nothing is loaded until the first
    /// [`tick`](Self::tick).
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Arc<Self> {
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Arc::new(Self {
            shared: Mutex::new(Shared {
                settings,
                target: None,
            }),
            runner: Mutex::new(Runner::default()),
            path,
        })
    }

    /// One reconcile pass, from the serve thread: the filter runs exactly when it is wanted, and
    /// the server default points at the filter only while the filter is loaded.
    pub fn tick(&self, pulse: &PulseAdapter) {
        let mut runner = self.runner();
        self.reconcile(pulse, &mut runner, Instant::now());
    }

    /// The next moment a reconcile pass is needed without any Pulse event or settings change: the
    /// settle and start deadlines of a running filter, the retry after a failed start, and a slow
    /// check that the filter process is still alive. `None` when nothing is pending, so an idle
    /// helper sleeps. Deadlines already passed are not returned: the pass that saw them has run.
    pub fn tick_after(&self, now: Instant) -> Option<Duration> {
        let runner = self.runner();
        let mut next: Option<Instant> = None;
        let mut due = |at: Instant| {
            if at > now {
                next = Some(next.map_or(at, |earliest| earliest.min(at)));
            }
        };
        if runner.owner.is_some() {
            due(now + OWNER_CHECK);
            if let Some(changed) = runner.args_changed_at {
                due(changed + SETTLE);
            }
            if let Some(started) = runner.started_at {
                due(started + START_TIMEOUT);
            }
        } else if let Some(retry) = runner.retry_at {
            due(retry);
        }
        next.map(|at| at - now)
    }

    /// Puts the default back on the real output and removes the filter, before the helper exits.
    pub fn shutdown(&self, pulse: &PulseAdapter) {
        let mut runner = self.runner();
        let raw = pulse.snapshot();
        let target = self.lock().target.clone();
        if let Some(target) = target {
            restore_default(pulse, &raw, &target);
        }
        runner.stop();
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
        if !self.lock().settings.filter_active() {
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
        self.lock().settings = settings;
    }

    /// One reconcile pass. Makes the running filter match the settings and the real output.
    fn reconcile(&self, pulse: &PulseAdapter, runner: &mut Runner, now: Instant) {
        let raw = pulse.snapshot();
        if raw.availability != ServiceAvailability::Available {
            return;
        }
        self.reload(runner);
        if runner.owner.as_mut().is_some_and(Owner::has_exited) {
            eprintln!("flamewm-audio-helper: equalizer filter exited; restarting");
            runner.stop();
            runner.back_off(now);
        }
        let filter_present = raw.endpoints.iter().any(is_filter_sink);
        let (wanted, bands, preamp, previous) = {
            let shared = self.lock();
            let settings = &shared.settings;
            (
                settings.filter_active(),
                settings.bands,
                settings.preamp,
                shared.target.clone(),
            )
        };
        if !wanted {
            // Off or flat: the real output is whatever the server default is, and it stays so.
            self.follow_real_output(&raw);
            if runner.owner.is_some() || filter_present {
                let target = self.lock().target.clone();
                if let Some(target) = target {
                    restore_default(pulse, &raw, &target);
                }
                runner.stop();
            }
            return;
        }

        let target_lost = previous
            .as_deref()
            .is_some_and(|name| !is_real_sink_named(&raw, name));
        let Some(target) = self.resolve_target(&raw) else {
            runner.stop();
            return;
        };
        let Ok(args) = graph::filter_chain_args(&bands, preamp, SAMPLE_RATE, &target) else {
            runner.stop();
            return;
        };

        if runner.args_seen.as_deref() != Some(args.as_str()) {
            runner.args_seen = Some(args.clone());
            runner.args_changed_at = Some(now);
        }
        let settled = runner
            .args_changed_at
            .is_some_and(|changed| now.duration_since(changed) >= SETTLE);
        let graph_changed = runner.running_args.as_deref() != Some(args.as_str());
        if runner.owner.is_some() && graph_changed && (settled || target_lost) {
            // Route to the real output before the filter goes away, so nothing points at a dead node.
            restore_default(pulse, &raw, &target);
            runner.stop();
        }
        if runner.owner.is_some()
            && !filter_present
            && runner
                .started_at
                .is_some_and(|started| now.duration_since(started) > START_TIMEOUT)
        {
            eprintln!("flamewm-audio-helper: equalizer sink did not appear; giving up for now");
            restore_default(pulse, &raw, &target);
            runner.stop();
            runner.back_off(now);
        }
        if runner.owner.is_none() && runner.retry_at.is_none_or(|retry| now >= retry) {
            restore_default(pulse, &raw, &target);
            match Owner::start(&args) {
                Ok(owner) => {
                    runner.owner = Some(owner);
                    runner.running_args = Some(args);
                    runner.started_at = Some(now);
                    runner.retry_at = None;
                }
                Err(error) => {
                    eprintln!("flamewm-audio-helper: equalizer could not start: {error}");
                    runner.back_off(now);
                }
            }
        }
        if runner.owner.is_some() && filter_present {
            runner.backoff = None;
            if let Some(sink) = raw.endpoints.iter().find(|e| is_filter_sink(e))
                && raw.sink_name != sink.name
            {
                set_default(pulse, &raw, &sink.name);
            }
        } else if runner.owner.is_some() {
            // Loaded but not announced yet: the default stays on the real output.
            restore_default(pulse, &raw, &target);
        }
    }

    /// With the filter off, the real output tracks the server default.
    fn follow_real_output(&self, raw: &AudioSnapshot) {
        if is_real_sink_named(raw, &raw.sink_name) {
            self.lock().target = Some(raw.sink_name.clone());
        }
    }

    /// The real output while the filter is wanted: the current target if it still exists, else the
    /// server default if it is a real output, else the first real output.
    fn resolve_target(&self, raw: &AudioSnapshot) -> Option<String> {
        let current = self.lock().target.clone();
        let chosen = current
            .filter(|name| is_real_sink_named(raw, name))
            .or_else(|| is_real_sink_named(raw, &raw.sink_name).then(|| raw.sink_name.clone()))
            .or_else(|| {
                raw.endpoints
                    .iter()
                    .find(|e| {
                        e.kind == AudioEndpointKind::Sink && e.is_default && !is_filter_sink(e)
                    })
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

/// Makes `name` the server default if it is not already, and the filter is not in the path.
fn restore_default(pulse: &PulseAdapter, raw: &AudioSnapshot, name: &str) {
    if raw.sink_name != name && is_real_sink_named(raw, name) {
        set_default(pulse, raw, name);
    }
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

    /// With nothing loaded, pending or retrying, the equalizer asks for no tick at all.
    #[test]
    fn idle_equalizer_needs_no_tick() {
        let equalizer = Equalizer::new(None);
        assert_eq!(equalizer.tick_after(Instant::now()), None);
    }

    /// A failed start is retried at its deadline, not on a fixed tick before it.
    #[test]
    fn retry_deadline_is_the_only_wake_up() {
        let equalizer = Equalizer::new(None);
        let now = Instant::now();
        equalizer.runner().retry_at = Some(now + Duration::from_secs(3));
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
}
