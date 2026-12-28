use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use flamewm_api::system::{
    AudioDefaultInputAction, AudioDefaultOutputAction, AudioEndpointKind, AudioEndpointSnapshot,
    AudioMuteAction, AudioSnapshot, AudioStreamSnapshot, AudioTarget, AudioVolumeAction,
    MAX_VOLUME_PERCENT, ServiceAvailability,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_integrations_core::pulse::{PulseController, PulseIntent};
use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::introspect::{Introspector, SinkInfo, SinkInputInfo, SourceInfo};
use pulse::context::subscribe::{Facility, InterestMaskSet, Operation as SubscribeOperation};
use pulse::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use pulse::mainloop::api::Mainloop as PulseMainloop;
use pulse::mainloop::events::timer::TimeEvent;
use pulse::mainloop::threaded::Mainloop;
use pulse::time::MonotonicTs;
use pulse::volume::{ChannelVolumes, Volume};

mod defaults;
mod patch;
#[cfg(test)]
mod tests;

use defaults::{DefaultRole, RestoreRefusals, select_default_device};
use patch::start_patch_pass;

const APPLICATION_NAME: &str = "FlameWM";
/// Parks the retry timer until a connection schedules the real delay.
const RETRY_TIMER_SEED: Duration = Duration::from_secs(86_400);
/// Subscription bursts share one pass: every event that arrives inside this window is answered by
/// the same pass, so a burst of N events costs one pass, not N.
const COALESCE_WINDOW: Duration = Duration::from_millis(20);
/// Longest wait before the owed pass is retried while passes keep failing. The wait doubles from the
/// coalesce window after each failed pass, so a server that keeps failing is polled every 5 s, not 50 Hz.
const RETRY_BACKOFF_MAX: Duration = Duration::from_secs(5);
/// Doublings before the backoff reaches `RETRY_BACKOFF_MAX` (20 ms * 2^8 > 5 s).
const RETRY_BACKOFF_DOUBLINGS: u32 = 8;
/// Longest stream label kept from the server, in chars; longer text is cut at this count.
const STREAM_TEXT_MAX_CHARS: usize = 128;

type SnapshotCallback = dyn FnMut(AudioSnapshot) + Send + 'static;
type PulseTimer = TimeEvent<<Mainloop as PulseMainloop>::MI>;
type ContextSlot = Rc<RefCell<Option<Context>>>;
type TimerSlot = Rc<RefCell<Option<PulseTimer>>>;

/// Pulse stream metadata retained with the exact enumeration result that supplied it.
#[derive(Clone)]
struct StreamRecord {
    data: AudioStreamSnapshot,
    pid: Option<i32>,
}

/// Object kind of a channel count. Sinks and sources have separate index spaces, so kind and index
/// together identify one object.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ObjectKind {
    Sink,
    Source,
    Stream,
}

/// Channel volumes of each listed sink, source and sink input, kept as the balance a write scales.
/// A write must carry the object's own channel count, which the stored volumes supply. The entry is
/// the last listing that was audible: a listing at zero keeps the balance it had, so a level set
/// from zero restores the left/right split instead of collapsing it.
type ChannelMap = BTreeMap<(ObjectKind, u32), ChannelVolumes>;

/// Lists gathered by one full enumeration, filled by its list callbacks.
#[derive(Default)]
struct ReconcileState {
    default_sink_name: String,
    default_source_name: String,
    endpoints: Vec<AudioEndpointSnapshot>,
    streams: Vec<StreamRecord>,
    pending: u8,
    /// A list ended in error, so its partial contents must not replace the cached state.
    failed: bool,
}

/// How a subscription event or a write acknowledgement touched one object.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Touch {
    /// New or changed: query the object by index.
    Refresh,
    /// Removed: drop the cached entry without a server round trip.
    Remove,
}

/// The lists of the last full enumeration, kept current by per-object passes. Each list stays
/// sorted by index, which is the order a full enumeration produces.
#[derive(Default)]
struct ListCache {
    default_sink_name: String,
    default_source_name: String,
    sinks: Vec<AudioEndpointSnapshot>,
    sources: Vec<AudioEndpointSnapshot>,
    streams: Vec<StreamRecord>,
}

/// Work queued by subscription events, write acknowledgements and the lifecycle. One coalesced
/// pass drains it.
#[derive(Default)]
struct Dirty {
    /// Bumped on every connection reset. A pass from an older epoch changes nothing.
    epoch: u64,
    /// A full enumeration is owed (connect, reconnect, Server event, failed incremental pass).
    full: bool,
    sinks: BTreeMap<u32, Touch>,
    sources: BTreeMap<u32, Touch>,
    streams: BTreeMap<u32, Touch>,
    /// The coalescing timer is scheduled and has not fired yet.
    armed: bool,
    /// A list pass is in flight; queued work waits for it to end.
    busy: bool,
    /// Lists of the last full enumeration. `None` until one completes and after every reset.
    cache: Option<ListCache>,
    /// Passes that failed in a row. Sets the retry wait of the owed full pass.
    failures: u32,
}

impl Dirty {
    fn has_work(&self) -> bool {
        self.full || !self.sinks.is_empty() || !self.sources.is_empty() || !self.streams.is_empty()
    }
}

/// Shared handles for every Pulse callback. Weak handles keep a callback that outlives the
/// adapter inert.
#[derive(Clone)]
struct Hub {
    context: Weak<RefCell<Option<Context>>>,
    controller: Arc<Mutex<PulseController>>,
    on_snapshot: Arc<Mutex<Box<SnapshotCallback>>>,
    steam: Option<Arc<crate::steam_publish::Publisher>>,
    timer: Weak<RefCell<Option<PulseTimer>>>,
    coalesce: Weak<RefCell<Option<PulseTimer>>>,
    dirty: Arc<Mutex<Dirty>>,
    channels: Arc<Mutex<ChannelMap>>,
    restore_refusals: Arc<Mutex<RestoreRefusals>>,
}

/// Event-driven PulseAudio/PipeWire-Pulse adapter.
///
/// Pulse owns one threaded mainloop and one context. Product state remains in
/// `PulseController`; consumers apply emitted snapshots to `SystemService`.
pub struct PulseAdapter {
    mainloop: Rc<RefCell<Mainloop>>,
    context: ContextSlot,
    timer: TimerSlot,
    coalesce: TimerSlot,
    hub: Hub,
}

impl PulseAdapter {
    /// Starts the Pulse connection. Missing PulseAudio/PipeWire-Pulse remains an unavailable,
    /// reconnecting adapter instead of becoming a fatal product error.
    pub fn connect<F>(on_snapshot: F) -> FlameResult<Self>
    where
        F: FnMut(AudioSnapshot) + Send + 'static,
    {
        let mut mainloop = Mainloop::new()
            .ok_or_else(|| FlameError::unavailable("failed to create PulseAudio mainloop"))?;
        mainloop
            .start()
            .map_err(|error| pulse_error("failed to start PulseAudio mainloop", error))?;

        let mainloop = Rc::new(RefCell::new(mainloop));
        let context = Rc::new(RefCell::new(None));
        let timer = Rc::new(RefCell::new(None));
        let coalesce = Rc::new(RefCell::new(None));
        // Identical snapshots are dropped here, before the consumer's wake source fires. Every
        // reconcile republishes the full state, so an event that changed nothing used to wake the
        // shell for an equal value. Generation changes still publish, since they alter the snapshot.
        let mut last_published: Option<AudioSnapshot> = None;
        let mut on_snapshot = on_snapshot;
        let on_snapshot: Arc<Mutex<Box<SnapshotCallback>>> =
            Arc::new(Mutex::new(Box::new(move |snapshot: AudioSnapshot| {
                if last_published.as_ref() == Some(&snapshot) {
                    return;
                }
                last_published = Some(snapshot.clone());
                on_snapshot(snapshot);
            })));
        let controller = Arc::new(Mutex::new(PulseController::default()));
        let steam = crate::steam_publish::Publisher::start(
            Arc::clone(&on_snapshot),
            Arc::clone(&controller),
        )
        .map(Arc::new);
        let hub = Hub {
            context: Rc::downgrade(&context),
            controller,
            on_snapshot,
            steam,
            timer: Rc::downgrade(&timer),
            coalesce: Rc::downgrade(&coalesce),
            dirty: Arc::new(Mutex::new(Dirty::default())),
            channels: Arc::default(),
            restore_refusals: Arc::default(),
        };

        let timer_callback = {
            let mainloop = Rc::clone(&mainloop);
            let retry_hub = hub.clone();
            Box::new(move |_| {
                retry_connection(&mainloop, &retry_hub);
            })
        };
        let coalesce_callback = {
            let flush_hub = hub.clone();
            Box::new(move |_| {
                flush(&flush_hub);
            })
        };

        let (timer_created, coalesce_created) = {
            let mut mainloop_ref = mainloop.borrow_mut();
            mainloop_ref.lock();
            let timer_created = mainloop_ref
                .new_timer_event_rt(MonotonicTs::now() + RETRY_TIMER_SEED, timer_callback);
            let coalesce_created = mainloop_ref
                .new_timer_event_rt(MonotonicTs::now() + RETRY_TIMER_SEED, coalesce_callback);
            mainloop_ref.unlock();
            (timer_created, coalesce_created)
        };
        let (Some(timer_event), Some(coalesce_event)) = (timer_created, coalesce_created) else {
            mainloop.borrow_mut().stop();
            return Err(FlameError::new(
                ErrorCode::InternalFailure,
                "failed to create PulseAudio reconnect timer",
            ));
        };
        *timer.borrow_mut() = Some(timer_event);
        *coalesce.borrow_mut() = Some(coalesce_event);

        let adapter = Self {
            mainloop: Rc::clone(&mainloop),
            context: Rc::clone(&context),
            timer: Rc::clone(&timer),
            coalesce: Rc::clone(&coalesce),
            hub: hub.clone(),
        };

        reset_connection(&hub);
        let generation = {
            let mut controller = lock(&hub.controller);
            controller.connect_started();
            controller.generation()
        };
        {
            let mut mainloop_ref = mainloop.borrow_mut();
            mainloop_ref.lock();
            if install_context_locked(&mut mainloop_ref, &context, &hub, generation).is_err() {
                mark_disconnected(&hub, generation);
            }
            mainloop_ref.unlock();
        }

        Ok(adapter)
    }

    #[must_use]
    pub fn snapshot(&self) -> AudioSnapshot {
        let snapshot = lock(&self.hub.controller).snapshot();
        self.hub
            .steam
            .as_ref()
            .map_or(snapshot.clone(), |steam| steam.project(snapshot))
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        lock(&self.hub.controller).generation()
    }

    /// Channel volumes of a listed object. `NotFound` until a listing has reported it, rather than a
    /// guessed layout that the server would refuse.
    fn cached_volumes(&self, (kind, index): (ObjectKind, u32)) -> FlameResult<ChannelVolumes> {
        lock(&self.hub.channels)
            .get(&(kind, index))
            .copied()
            .ok_or_else(|| FlameError::not_found("PulseAudio object channel layout is unknown"))
    }

    /// Queue one real `PulseAudio` object mutation. Snapshot publication waits for the matching
    /// provider subscription/refresh path rather than synthesizing optimistic state.
    pub fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<()> {
        // Checked before the controller records the write, so a refused write leaves no pending
        // state.
        let shape = self.cached_volumes(target_object(action.target))?;
        let intent = lock(&self.hub.controller).set_volume(action)?;
        let PulseIntent::SetVolume(action) = intent else {
            return Err(FlameError::new(
                ErrorCode::InternalFailure,
                "unexpected PulseAudio volume intent",
            ));
        };
        let target = scaled_volumes(&shape, action.percent);
        self.with_ready_context(|context| {
            let mut introspector = context.introspect();
            match action.target {
                AudioTarget::Endpoint {
                    id,
                    kind: AudioEndpointKind::Sink,
                } => {
                    let _operation = introspector.set_sink_volume_by_index(
                        id,
                        &target,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "sink volume",
                        )),
                    );
                }
                AudioTarget::Endpoint {
                    id,
                    kind: AudioEndpointKind::Source,
                } => {
                    let _operation = introspector.set_source_volume_by_index(
                        id,
                        &target,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "source volume",
                        )),
                    );
                }
                AudioTarget::Stream { id } => {
                    let _operation = introspector.set_sink_input_volume(
                        id,
                        &target,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "stream volume",
                        )),
                    );
                }
            }
            Ok(())
        })
    }

    pub fn set_mute(&self, action: AudioMuteAction) -> FlameResult<()> {
        let intent = lock(&self.hub.controller).set_mute(action)?;
        let PulseIntent::SetMute(action) = intent else {
            return Err(FlameError::new(
                ErrorCode::InternalFailure,
                "unexpected PulseAudio mute intent",
            ));
        };
        self.with_ready_context(|context| {
            let mut introspector = context.introspect();
            match action.target {
                AudioTarget::Endpoint {
                    id,
                    kind: AudioEndpointKind::Sink,
                } => {
                    let _operation = introspector.set_sink_mute_by_index(
                        id,
                        action.muted,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "sink mute",
                        )),
                    );
                }
                AudioTarget::Endpoint {
                    id,
                    kind: AudioEndpointKind::Source,
                } => {
                    let _operation = introspector.set_source_mute_by_index(
                        id,
                        action.muted,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "source mute",
                        )),
                    );
                }
                AudioTarget::Stream { id } => {
                    let _operation = introspector.set_sink_input_mute(
                        id,
                        action.muted,
                        Some(self.write_failure_callback(
                            action.generation,
                            action.target,
                            "stream mute",
                        )),
                    );
                }
            }
            Ok(())
        })
    }

    pub fn set_default_output(&self, action: AudioDefaultOutputAction) -> FlameResult<()> {
        self.select_default(
            DefaultRole::Sink,
            action.endpoint_id,
            action.generation,
            action.server_generation,
        )
    }

    pub fn set_default_input(&self, action: AudioDefaultInputAction) -> FlameResult<()> {
        self.select_default(
            DefaultRole::Source,
            action.endpoint_id,
            action.generation,
            action.server_generation,
        )
    }

    /// Fences the selection against the snapshot it was made from, then makes the endpoint the
    /// server default of `role`.
    fn select_default(
        &self,
        role: DefaultRole,
        endpoint_id: u32,
        generation: u64,
        server_generation: u64,
    ) -> FlameResult<()> {
        let snapshot = self.snapshot();
        let endpoint = snapshot
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == endpoint_id && endpoint.kind == role.kind())
            .ok_or_else(|| {
                FlameError::new(
                    ErrorCode::InvalidArgument,
                    format!("audio {} endpoint is unavailable", role.label()),
                )
            })?;
        if snapshot.generation != generation || snapshot.server_generation != server_generation {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                format!("stale audio {} selection", role.label()),
            ));
        }
        let name = endpoint.name.clone();
        self.with_ready_context(|context| {
            select_default_device(context, role, &name, &self.hub);
            Ok(())
        })
    }

    /// Runs one queued write against a ready context while holding the mainloop lock.
    fn with_ready_context(
        &self,
        write: impl FnOnce(&mut Context) -> FlameResult<()>,
    ) -> FlameResult<()> {
        let mut mainloop = self.mainloop.borrow_mut();
        mainloop.lock();
        let result = match self.context.borrow_mut().as_mut() {
            None => Err(FlameError::unavailable("PulseAudio context is unavailable")),
            Some(context) if context.get_state() != ContextState::Ready => {
                Err(FlameError::unavailable("PulseAudio context is not ready"))
            }
            Some(context) => write(context),
        };
        mainloop.unlock();
        result
    }
}

/// `PulseAudio` names each sink's monitor `<sink>.monitor`. A recorder of one hears a sink's output,
/// not an input device, so the input selection must not move it.
fn is_monitor_source_name(name: &str) -> bool {
    name.ends_with(".monitor")
}

/// Ids of the monitor sources in the current snapshot.
fn monitor_source_ids(hub: &Hub) -> HashSet<u32> {
    lock(&hub.controller)
        .snapshot()
        .endpoints
        .iter()
        .filter(|endpoint| {
            endpoint.kind == AudioEndpointKind::Source && is_monitor_source_name(&endpoint.name)
        })
        .map(|endpoint| endpoint.id)
        .collect()
}

/// Only auto-select newly connected physical external outputs. This is a WM policy requested in
/// #539; plasma-pa does not auto-select new outputs. Leave virtual
/// sinks and internal profile changes to the sound server's policy.
fn is_external_output(bus: Option<&str>, name: &str) -> bool {
    matches!(bus, Some("usb" | "bluetooth"))
        || name.starts_with("bluez_output.")
        || name.starts_with("bluez_sink.")
}

fn consider_new_sink(hub: &Hub, index: u32) {
    let snapshot = lock(&hub.controller).snapshot();
    if !snapshot
        .endpoints
        .iter()
        .any(|endpoint| endpoint.kind == AudioEndpointKind::Sink)
        || snapshot
            .endpoints
            .iter()
            .any(|endpoint| endpoint.kind == AudioEndpointKind::Sink && endpoint.id == index)
    {
        return;
    }
    let Some(slot) = hub.context.upgrade() else {
        return;
    };
    let Some(introspector) = slot.borrow().as_ref().map(Context::introspect) else {
        return;
    };
    let hub = hub.clone();
    let _query = introspector.get_sink_info_by_index(index, move |result| {
        let ListResult::Item(info) = result else {
            return;
        };
        let Some(name) = info.name.as_deref() else {
            return;
        };
        if !is_external_output(info.proplist.get_str("device.bus").as_deref(), name) {
            return;
        }
        if let Some(slot) = hub.context.upgrade()
            && let Some(context) = slot.borrow_mut().as_mut()
        {
            select_default_device(context, DefaultRole::Sink, name, &hub);
        }
    });
}

impl PulseAdapter {
    /// Success callback for one queued write. `PulseAudio` reports the async outcome here. Both
    /// outcomes refresh the written object, so the published snapshot is the device state after
    /// the write: the acknowledgement the OSD shows. A rejected write is diagnosed first; the
    /// refresh then reports the unchanged level, never the requested one.
    fn write_failure_callback(
        &self,
        generation: u64,
        target: AudioTarget,
        what: &'static str,
    ) -> Box<dyn FnMut(bool) + 'static> {
        let hub = self.hub.clone();
        Box::new(move |succeeded| {
            if !succeeded {
                eprintln!(
                    "flamewm-integrations-linux: PulseAudio {what} write rejected; reconciling"
                );
            }
            if lock(&hub.controller).generation() != generation {
                return;
            }
            queue_target(&hub, target);
        })
    }
}

impl Drop for PulseAdapter {
    fn drop(&mut self) {
        if let Some(steam) = &self.hub.steam {
            steam.close();
        }
        let mut mainloop = self.mainloop.borrow_mut();
        mainloop.lock();
        if let Some(mut context) = self.context.borrow_mut().take() {
            context.set_state_callback(None);
            context.set_subscribe_callback(None);
            context.disconnect();
        }
        self.timer.borrow_mut().take();
        self.coalesce.borrow_mut().take();
        mainloop.unlock();
        mainloop.stop();
    }
}

fn install_context_locked(
    mainloop: &mut Mainloop,
    context_slot: &ContextSlot,
    hub: &Hub,
    generation: u64,
) -> FlameResult<()> {
    if let Some(mut context) = context_slot.borrow_mut().take() {
        context.set_state_callback(None);
        context.set_subscribe_callback(None);
        context.disconnect();
    }

    // A refusal came from the server that is now gone; the new server gets every rewrite again.
    *lock(&hub.restore_refusals) = RestoreRefusals::default();
    let mut context = Context::new(&*mainloop, APPLICATION_NAME)
        .ok_or_else(|| FlameError::unavailable("failed to create PulseAudio context"))?;

    let weak_context = Rc::downgrade(context_slot);
    let state_hub = hub.clone();
    context.set_state_callback(Some(Box::new(move || {
        context_state_changed(&weak_context, &state_hub, generation);
    })));

    let subscription_hub = hub.clone();
    context.set_subscribe_callback(Some(Box::new(move |facility, operation, index| {
        if matches!(
            (facility, operation),
            (Some(Facility::Sink), Some(SubscribeOperation::New))
        ) {
            consider_new_sink(&subscription_hub, index);
        }
        let touch = match operation {
            Some(SubscribeOperation::Removed) => Touch::Remove,
            _ => Touch::Refresh,
        };
        {
            let mut dirty = lock(&subscription_hub.dirty);
            match facility {
                Some(Facility::Server) => dirty.full = true,
                // A topology change can also change the default and related
                // endpoints. Rebuild the complete list for hotplug events.
                Some(Facility::Sink | Facility::Source)
                    if matches!(
                        operation,
                        Some(SubscribeOperation::New | SubscribeOperation::Removed)
                    ) =>
                {
                    dirty.full = true;
                }
                Some(Facility::Sink) => {
                    dirty.sinks.insert(index, touch);
                }
                Some(Facility::Source) => {
                    dirty.sources.insert(index, touch);
                }
                Some(Facility::SinkInput) => {
                    dirty.streams.insert(index, touch);
                }
                _ => return,
            }
        }
        arm(&subscription_hub);
    })));

    context
        .connect(None, ContextFlagSet::NOAUTOSPAWN, None)
        .map_err(|error| pulse_error("failed to connect PulseAudio context", error))?;
    *context_slot.borrow_mut() = Some(context);
    Ok(())
}

fn introspector(context_slot: &ContextSlot) -> Option<Introspector> {
    context_slot.borrow().as_ref().map(Context::introspect)
}

fn context_state_changed(
    context_slot: &Weak<RefCell<Option<Context>>>,
    hub: &Hub,
    generation: u64,
) {
    if lock(&hub.controller).generation() != generation {
        return;
    }
    let Some(context_slot) = context_slot.upgrade() else {
        return;
    };
    let state = context_slot.borrow().as_ref().map(Context::get_state);
    match state {
        Some(ContextState::Ready) => {
            let became_ready = lock(&hub.controller).ready(generation, Instant::now());
            if !became_ready {
                return;
            }
            if let Some(context) = context_slot.borrow_mut().as_mut() {
                let refused_hub = hub.clone();
                // A refused subscription leaves a Ready context that never reports a change, so the
                // reply is checked and a refusal takes the same reconnect path as a failed context.
                let _ = context.subscribe(
                    InterestMaskSet::SINK
                        | InterestMaskSet::SOURCE
                        | InterestMaskSet::SINK_INPUT
                        | InterestMaskSet::SERVER,
                    move |accepted| {
                        if !accepted {
                            mark_disconnected(&refused_hub, generation);
                        }
                    },
                );
            }
            restart_timer(&hub.timer, RETRY_TIMER_SEED);
            mark_full(hub);
        }
        Some(ContextState::Failed | ContextState::Terminated) => {
            mark_disconnected(hub, generation);
        }
        _ => {}
    }
}

/// Records that the connection changed and drops everything queued for the old one: the cached
/// lists, queued touches and any in-flight pass (its epoch no longer matches).
fn reset_connection(hub: &Hub) {
    let mut dirty = lock(&hub.dirty);
    dirty.epoch = dirty.epoch.wrapping_add(1);
    dirty.full = false;
    dirty.sinks.clear();
    dirty.sources.clear();
    dirty.streams.clear();
    dirty.busy = false;
    dirty.cache = None;
    dirty.failures = 0;
}

/// Queues a full enumeration and arms the coalescer.
fn mark_full(hub: &Hub) {
    lock(&hub.dirty).full = true;
    arm(hub);
}

/// Queues one object for an incremental pass (write acknowledgements).
fn queue_target(hub: &Hub, target: AudioTarget) {
    {
        let mut dirty = lock(&hub.dirty);
        match target {
            AudioTarget::Endpoint {
                id,
                kind: AudioEndpointKind::Sink,
            } => {
                dirty.sinks.insert(id, Touch::Refresh);
            }
            AudioTarget::Endpoint {
                id,
                kind: AudioEndpointKind::Source,
            } => {
                dirty.sources.insert(id, Touch::Refresh);
            }
            AudioTarget::Stream { id } => {
                dirty.streams.insert(id, Touch::Refresh);
            }
        }
    }
    arm(hub);
}

/// Schedules the coalesced pass unless one is already scheduled. Runs on the Pulse thread.
fn arm(hub: &Hub) {
    {
        let mut dirty = lock(&hub.dirty);
        if dirty.armed {
            return;
        }
        dirty.armed = true;
    }
    restart_coalesce(hub, COALESCE_WINDOW);
}

/// Schedules the coalesced pass after `delay`, replacing any wait already pending. Only the failed-pass
/// retry uses it, so a retry that waits longer than an armed event pass wins over that event.
fn arm_with_delay(hub: &Hub, delay: Duration) {
    lock(&hub.dirty).armed = true;
    restart_coalesce(hub, delay);
}

fn restart_coalesce(hub: &Hub, delay: Duration) {
    if let Some(coalesce) = hub.coalesce.upgrade()
        && let Some(timer) = coalesce.borrow_mut().as_mut()
    {
        timer.restart_rt(MonotonicTs::now() + delay);
    }
}

/// Wait before the owed full pass after `failures` failed passes in a row: the coalesce window after
/// the first, doubling after each further failure, capped at `RETRY_BACKOFF_MAX`.
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(RETRY_BACKOFF_DOUBLINGS);
    (COALESCE_WINDOW * (1_u32 << doublings)).min(RETRY_BACKOFF_MAX)
}

/// What one coalesced pass does: a full enumeration, or per-object queries against the cache.
enum Plan {
    Full,
    Patch {
        cache: ListCache,
        sinks: BTreeMap<u32, Touch>,
        sources: BTreeMap<u32, Touch>,
        streams: BTreeMap<u32, Touch>,
    },
}

/// Coalescing timer callback: starts one pass that answers everything queued since the last one.
/// A pass in flight keeps its work queued; it re-arms this callback when it ends.
fn flush(hub: &Hub) {
    let (epoch, plan) = {
        let mut dirty = lock(&hub.dirty);
        dirty.armed = false;
        if dirty.busy || !dirty.has_work() {
            return;
        }
        dirty.busy = true;
        let full = std::mem::take(&mut dirty.full);
        let sinks = std::mem::take(&mut dirty.sinks);
        let sources = std::mem::take(&mut dirty.sources);
        let streams = std::mem::take(&mut dirty.streams);
        let plan = match dirty.cache.take() {
            Some(cache) if !full => Plan::Patch {
                cache,
                sinks,
                sources,
                streams,
            },
            _ => Plan::Full,
        };
        (dirty.epoch, plan)
    };
    match plan {
        Plan::Full => start_full_pass(hub, epoch),
        Plan::Patch {
            cache,
            sinks,
            sources,
            streams,
        } => start_patch_pass(hub, epoch, cache, sinks, sources, streams),
    }
}

/// Ends the in-flight pass. A pass whose epoch is stale changes nothing. `cache` is the list state
/// to keep; `None` means the pass failed, so the next pass must enumerate in full again.
fn end_pass(hub: &Hub, epoch: u64, cache: Option<ListCache>) {
    let (rearm, failures) = {
        let mut dirty = lock(&hub.dirty);
        if dirty.epoch != epoch {
            return;
        }
        dirty.busy = false;
        if let Some(cache) = cache {
            dirty.cache = Some(cache);
            dirty.failures = 0;
        } else {
            dirty.cache = None;
            dirty.full = true;
            dirty.failures = dirty.failures.saturating_add(1);
        }
        (dirty.has_work(), dirty.failures)
    };
    if failures > 0 {
        // Retry after the backoff even when an event already armed the coalescer at the window.
        arm_with_delay(hub, retry_delay(failures));
    } else if rearm {
        arm(hub);
    }
}

/// The controller refused a pass that was marked busy. Frees the gate and owes a full pass. The owed
/// pass must be re-armed: nothing else schedules it, so a refusal would otherwise stall until an
/// unrelated event. Retries are paced by `COALESCE_WINDOW`, not a tight loop.
fn release_unstarted(hub: &Hub, epoch: u64) {
    {
        let mut dirty = lock(&hub.dirty);
        if dirty.epoch != epoch {
            return;
        }
        dirty.busy = false;
        dirty.full = true;
    }
    arm(hub);
}

/// A started pass that cannot query the server: release the controller gate and enumerate again.
fn abort_pass(hub: &Hub, epoch: u64, generation: u64) {
    lock(&hub.controller).reconcile_aborted(generation);
    end_pass(hub, epoch, None);
}

/// Hands the lists to the controller and emits a snapshot when they were applied.
fn publish_lists(hub: &Hub, generation: u64, cache: &ListCache) {
    let endpoints: Vec<AudioEndpointSnapshot> = cache
        .sinks
        .iter()
        .chain(cache.sources.iter())
        .cloned()
        .collect();
    let streams = cache
        .streams
        .iter()
        .map(|stream| stream.data.clone())
        .collect();
    let server_generation = lock(&hub.controller).server_generation();
    let applied =
        lock(&hub.controller).reconcile(endpoints, streams, generation, server_generation);
    // A pass the controller refused belongs to a superseded connection. Pruning on it could drop
    // counts that the current connection's listing just recorded.
    if applied {
        prune_channels(hub, cache);
        emit_snapshot_with_streams(hub, &cache.streams);
    }
}

/// Handles of one full enumeration, cloned into each list callback.
#[derive(Clone)]
struct FullPass {
    hub: Hub,
    epoch: u64,
    generation: u64,
}

fn start_full_pass(hub: &Hub, epoch: u64) {
    let generation = lock(&hub.controller).generation();
    if !lock(&hub.controller).request_reconcile(generation) {
        release_unstarted(hub, epoch);
        return;
    }
    let Some(context_slot) = hub.context.upgrade() else {
        abort_pass(hub, epoch, generation);
        return;
    };
    let Some(introspector) = introspector(&context_slot) else {
        abort_pass(hub, epoch, generation);
        return;
    };
    let pass = FullPass {
        hub: hub.clone(),
        epoch,
        generation,
    };
    let _operation = introspector.get_server_info(move |server| {
        // No default sink (no device loaded yet, or a headless server) is a valid, empty audio state,
        // exactly like a missing default source below. Disconnecting here made `ready()` reset the
        // reconnect counters on every pass, a tight connect/teardown loop that never reached the slow
        // retry.
        let sink_name = server.default_sink_name.as_deref().unwrap_or_default();
        request_audio_lists(
            &pass,
            sink_name.to_string(),
            server
                .default_source_name
                .as_deref()
                .unwrap_or_default()
                .to_owned(),
        );
    });
}

fn request_audio_lists(pass: &FullPass, default_sink_name: String, default_source_name: String) {
    let Some(context_slot) = pass.hub.context.upgrade() else {
        abort_pass(&pass.hub, pass.epoch, pass.generation);
        return;
    };
    let Some(introspector) = introspector(&context_slot) else {
        abort_pass(&pass.hub, pass.epoch, pass.generation);
        return;
    };
    let state = Arc::new(Mutex::new(ReconcileState {
        default_sink_name,
        default_source_name,
        endpoints: Vec::new(),
        streams: Vec::new(),
        pending: 3,
        failed: false,
    }));
    request_sink_list(&introspector, Arc::clone(&state), pass.clone());
    request_source_list(&introspector, Arc::clone(&state), pass.clone());
    request_stream_list(&introspector, state, pass.clone());
}

fn request_sink_list(
    introspector: &Introspector,
    state: Arc<Mutex<ReconcileState>>,
    pass: FullPass,
) {
    let _operation = introspector.get_sink_info_list(move |result| match result {
        ListResult::Item(info) => {
            record_volumes(&pass.hub, ObjectKind::Sink, info.index, &info.volume);
            let mut endpoint = sink_endpoint(info);
            endpoint.is_default = lock(&state).default_sink_name == endpoint.name;
            lock(&state).endpoints.push(endpoint);
        }
        ListResult::End => complete_audio_list(&state, &pass, false),
        ListResult::Error => complete_audio_list(&state, &pass, true),
    });
}

fn request_source_list(
    introspector: &Introspector,
    state: Arc<Mutex<ReconcileState>>,
    pass: FullPass,
) {
    let _operation = introspector.get_source_info_list(move |result| match result {
        ListResult::Item(info) => {
            record_volumes(&pass.hub, ObjectKind::Source, info.index, &info.volume);
            let mut endpoint = source_endpoint(info);
            endpoint.is_default = lock(&state).default_source_name == endpoint.name;
            lock(&state).endpoints.push(endpoint);
        }
        ListResult::End => complete_audio_list(&state, &pass, false),
        ListResult::Error => complete_audio_list(&state, &pass, true),
    });
}

fn request_stream_list(
    introspector: &Introspector,
    state: Arc<Mutex<ReconcileState>>,
    pass: FullPass,
) {
    let _operation = introspector.get_sink_input_info_list(move |result| match result {
        ListResult::Item(info) => {
            record_volumes(&pass.hub, ObjectKind::Stream, info.index, &info.volume);
            lock(&state).streams.push(stream_from_info(info));
        }
        ListResult::End => complete_audio_list(&state, &pass, false),
        ListResult::Error => complete_audio_list(&state, &pass, true),
    });
}

fn complete_audio_list(state: &Arc<Mutex<ReconcileState>>, pass: &FullPass, failed: bool) {
    let completed = {
        let mut state = lock(state);
        state.pending = state.pending.saturating_sub(1);
        state.failed |= failed;
        (state.pending == 0).then(|| std::mem::take(&mut *state))
    };
    if let Some(state) = completed {
        finish_full_pass(pass, state);
    }
}

/// Splits a completed enumeration into the cached lists, publishes them and ends the pass. A pass with
/// a failed list is discarded like a failed patch pass: publishing it would replace the cache with
/// partial lists, and the next pass must enumerate in full again.
fn finish_full_pass(pass: &FullPass, state: ReconcileState) {
    if state.failed {
        lock(&pass.hub.controller).reconcile_aborted(pass.generation);
        end_pass(&pass.hub, pass.epoch, None);
        return;
    }
    let (mut sinks, mut sources): (Vec<AudioEndpointSnapshot>, Vec<AudioEndpointSnapshot>) = state
        .endpoints
        .into_iter()
        .partition(|endpoint| endpoint.kind == AudioEndpointKind::Sink);
    let mut streams = state.streams;
    sinks.sort_by_key(|endpoint| endpoint.id);
    sources.sort_by_key(|endpoint| endpoint.id);
    streams.sort_by_key(|stream| stream.data.id);
    let cache = ListCache {
        default_sink_name: state.default_sink_name,
        default_source_name: state.default_source_name,
        sinks,
        sources,
        streams,
    };
    publish_lists(&pass.hub, pass.generation, &cache);
    end_pass(&pass.hub, pass.epoch, Some(cache));
}

fn restart_timer(timer: &Weak<RefCell<Option<PulseTimer>>>, delay: Duration) {
    let Some(timer) = timer.upgrade() else {
        return;
    };
    if let Some(timer) = timer.borrow_mut().as_mut() {
        timer.restart_rt(MonotonicTs::now() + delay);
    }
}

fn retry_connection(mainloop: &Rc<RefCell<Mainloop>>, hub: &Hub) {
    if lock(&hub.controller).snapshot().availability == ServiceAvailability::Available {
        restart_timer(&hub.timer, RETRY_TIMER_SEED);
        return;
    }
    let generation = {
        let mut controller = lock(&hub.controller);
        controller.connect_started();
        controller.generation()
    };
    reset_connection(hub);
    let Some(context_slot) = hub.context.upgrade() else {
        return;
    };
    let result = {
        let mut mainloop = mainloop.borrow_mut();
        // Timer callbacks run on Pulse's event-loop thread, which already owns the
        // threaded-mainloop lock. `Mainloop::lock()` is forbidden on that thread.
        install_context_locked(&mut mainloop, &context_slot, hub, generation)
    };
    if result.is_err() {
        mark_disconnected(hub, generation);
    }
}

fn mark_disconnected(hub: &Hub, generation: u64) {
    // Fast reconnects while their budget lasts, then the slow retry. One lock covers both reads.
    let delay_ms = {
        let mut controller = lock(&hub.controller);
        if controller.generation() != generation {
            return;
        }
        controller.server_restarted(Instant::now());
        controller
            .next_reconnect_delay_ms()
            .unwrap_or_else(|| controller.next_slow_retry_delay_ms())
    };
    reset_connection(hub);
    emit_snapshot(hub);
    restart_timer(&hub.timer, Duration::from_millis(delay_ms));
}

fn emit_snapshot(hub: &Hub) {
    emit_snapshot_with_streams(hub, &[]);
}

fn emit_snapshot_with_streams(hub: &Hub, streams: &[StreamRecord]) {
    let snapshot = lock(&hub.controller).snapshot();
    if let Some(steam) = &hub.steam {
        steam.publish(
            snapshot,
            streams
                .iter()
                .filter_map(|stream| Some((stream.data.id, stream.pid?)))
                .collect(),
        );
    } else {
        lock(&hub.on_snapshot)(snapshot);
    }
}

fn sink_endpoint(info: &SinkInfo<'_>) -> AudioEndpointSnapshot {
    AudioEndpointSnapshot {
        id: info.index,
        kind: AudioEndpointKind::Sink,
        name: info.name.as_deref().unwrap_or_default().to_owned(),
        description: sanitize_stream_text(info.description.as_deref().map(str::to_owned))
            .unwrap_or_default(),
        volume_percent: volume_percent(info.volume.avg()),
        muted: info.mute,
        is_default: false,
    }
}

fn source_endpoint(info: &SourceInfo<'_>) -> AudioEndpointSnapshot {
    AudioEndpointSnapshot {
        id: info.index,
        kind: AudioEndpointKind::Source,
        name: info.name.as_deref().unwrap_or_default().to_owned(),
        description: sanitize_stream_text(info.description.as_deref().map(str::to_owned))
            .unwrap_or_default(),
        volume_percent: volume_percent(info.volume.avg()),
        muted: info.mute,
        is_default: false,
    }
}

fn stream_from_info(info: &SinkInputInfo<'_>) -> StreamRecord {
    let pid = info
        .proplist
        .get_str("application.process.id")
        .and_then(|value| value.parse().ok());
    let data = stream_snapshot_from_proplist(
        info.index,
        info.sink,
        info.name.as_deref().unwrap_or_default().to_owned(),
        volume_percent(info.volume.avg()),
        info.mute,
        |key| info.proplist.get_str(key),
    );
    StreamRecord { data, pid }
}

/// Builds a stream snapshot; identity keys come from the sink-input proplist via `lookup`.
fn stream_snapshot_from_proplist(
    id: u32,
    endpoint_id: u32,
    name: String,
    volume_percent: u8,
    muted: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> AudioStreamSnapshot {
    AudioStreamSnapshot {
        id,
        endpoint_id,
        // Same bound as the proplist text: a 10 KiB (or 70 KiB, past the 64 KiB line limit that
        // breaks the audio event reader) client-chosen stream name must not reach the UI or wire.
        name: sanitize_stream_text(Some(name)).unwrap_or_default(),
        volume_percent,
        muted,
        app_name: sanitize_stream_text(lookup("application.name")),
        app_id: sanitize_stream_text(lookup("application.id")),
        icon_name: sanitize_stream_text(lookup("application.icon_name")),
        process_binary: sanitize_stream_text(lookup("application.process.binary")),
        media_name: sanitize_stream_text(lookup("media.name")),
    }
}

/// Drops control characters, trims, and bounds proplist text; empty text becomes `None`.
fn sanitize_stream_text(raw: Option<String>) -> Option<String> {
    let cleaned: String = raw?.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(STREAM_TEXT_MAX_CHARS).collect())
}

/// Keeps the channel volumes each listing reports. A listing with no channels is not a layout, so it
/// is not recorded. A silent listing keeps the audible balance already held for the same channel
/// count: the balance is what a later level restores.
fn record_volumes(hub: &Hub, kind: ObjectKind, index: u32, listed: &ChannelVolumes) {
    if listed.len() == 0 {
        return;
    }
    let mut map = lock(&hub.channels);
    let keep_balance = listed.avg().0 == 0
        && map
            .get(&(kind, index))
            .is_some_and(|held| held.len() == listed.len() && held.avg().0 > 0);
    if !keep_balance {
        map.insert((kind, index), *listed);
    }
}

/// Drops counts of objects the published lists no longer contain, so the map does not grow with every
/// stream an application ever opened.
fn prune_channels(hub: &Hub, cache: &ListCache) {
    lock(&hub.channels).retain(|(kind, index), _| match kind {
        ObjectKind::Sink => cache.sinks.binary_search_by_key(index, |e| e.id).is_ok(),
        ObjectKind::Source => cache.sources.binary_search_by_key(index, |e| e.id).is_ok(),
        ObjectKind::Stream => cache
            .streams
            .binary_search_by_key(index, |s| s.data.id)
            .is_ok(),
    });
}

fn target_object(target: AudioTarget) -> (ObjectKind, u32) {
    match target {
        AudioTarget::Endpoint {
            id,
            kind: AudioEndpointKind::Sink,
        } => (ObjectKind::Sink, id),
        AudioTarget::Endpoint {
            id,
            kind: AudioEndpointKind::Source,
        } => (ObjectKind::Source, id),
        AudioTarget::Stream { id } => (ObjectKind::Stream, id),
    }
}

/// Volumes for `percent` that keep the channel proportions of `shape`. The level is the channel
/// average, the same figure the listing reports, so a written level reads back unchanged. This is
/// `pa_cvolume_scale` with the average as the anchor: scaling by the maximum would show a different
/// level after the write-ack whenever the channels differ. A shape with no audible channel gets
/// `percent` on every channel, since it has no proportions to keep.
fn scaled_volumes(shape: &ChannelVolumes, percent: u8) -> ChannelVolumes {
    let target = pulse_volume(percent);
    let mut scaled = ChannelVolumes::default();
    let average = u64::from(shape.avg().0);
    if average == 0 {
        scaled.set(shape.len(), target);
        return scaled;
    }
    scaled.set_len(shape.len());
    for (out, source) in scaled.get_mut().iter_mut().zip(shape.get()) {
        // Rounded to the nearest unit; the clamp keeps an extreme ratio inside `Volume`.
        let value = (u64::from(source.0) * u64::from(target.0) + average / 2) / average;
        *out = Volume(value.min(u64::from(Volume::MAX.0)) as u32);
    }
    scaled
}

fn pulse_volume(percent: u8) -> Volume {
    let normal = u64::from(Volume::NORMAL.0);
    let raw = (normal
        .saturating_mul(u64::from(percent.min(MAX_VOLUME_PERCENT)))
        .saturating_add(50))
        / 100;
    Volume(raw.min(u64::from(Volume::MAX.0)) as u32)
}

fn volume_percent(volume: Volume) -> u8 {
    let normal = u64::from(Volume::NORMAL.0);
    ((u64::from(volume.0)
        .saturating_mul(100)
        .saturating_add(normal / 2))
        / normal)
        .min(u64::from(MAX_VOLUME_PERCENT)) as u8
}

fn pulse_error(context: &str, error: impl std::fmt::Display) -> FlameError {
    FlameError::new(ErrorCode::Unavailable, format!("{context}: {error}"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
