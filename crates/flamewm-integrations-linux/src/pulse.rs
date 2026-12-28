use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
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
use pulse::context::ext_stream_restore::{Info as StreamRestoreInfo, StreamRestore};
use pulse::context::introspect::{Introspector, SinkInfo, SinkInputInfo, SourceInfo};
use pulse::context::subscribe::{Facility, InterestMaskSet, Operation as SubscribeOperation};
use pulse::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use pulse::mainloop::api::Mainloop as PulseMainloop;
use pulse::mainloop::events::timer::TimeEvent;
use pulse::mainloop::threaded::Mainloop;
use pulse::time::MonotonicTs;
use pulse::volume::{ChannelVolumes, Volume};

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

/// Which server default a selection replaces. The output and input paths share one body; only
/// the server calls, the stream-restore entry prefix and the stream kind differ.
#[derive(Clone, Copy)]
enum DefaultRole {
    Sink,
    Source,
}

impl DefaultRole {
    const fn kind(self) -> AudioEndpointKind {
        match self {
            Self::Sink => AudioEndpointKind::Sink,
            Self::Source => AudioEndpointKind::Source,
        }
    }

    /// The word used in messages: `output` or `input`.
    const fn label(self) -> &'static str {
        match self {
            Self::Sink => "output",
            Self::Source => "input",
        }
    }

    /// Stream-restore entries are named after the stream kind they restore.
    const fn restore_prefix(self) -> &'static str {
        match self {
            Self::Sink => "sink-input-by",
            Self::Source => "source-output-by",
        }
    }
}

/// Sets the server default and rewrites the stream-restore device of every app entry, as
/// `PulseAudioQt`'s `Context::setDefaultSink` / `setDefaultSource` do. It then moves every
/// playing stream of that kind to the selection (a playback stream for an output, a capture stream
/// for an input). A capture stream that records a monitor source is not a microphone and stays
/// on its monitor. That last step is a WM choice, not Plasma behaviour: plasma-pa moves streams
/// only when the user picks a device for one stream, and does not auto-select new devices. The
/// optional restore extension may be unavailable on a particular server.
fn select_default_device(context: &mut Context, role: DefaultRole, name: &str, hub: &Hub) {
    let mut pending = Some((
        context.stream_restore(),
        context.stream_restore(),
        context.introspect(),
        context.introspect(),
    ));
    let target = name.to_owned();
    let hub = hub.clone();
    let on_set = move |succeeded: bool| {
        if !succeeded {
            eprintln!(
                "flamewm-integrations-linux: PulseAudio default {} write rejected",
                role.label()
            );
            mark_full(&hub);
            return;
        }
        let Some((mut restore_reader, mut restore_writer, stream_list, mut stream_mover)) =
            pending.take()
        else {
            return;
        };
        let restore_target = target.clone();
        let restore_hub = hub.clone();
        let mut rewrites: Vec<StreamRestoreInfo<'static>> = Vec::new();
        // Once the server rejected the read, a further read on this connection would only add one
        // rejected request per default selection. Stream moves below still run without it.
        let reads_allowed = lock(&hub.restore_refusals).reads_allowed();
        let _restore = reads_allowed.then(|| {
            restore_reader.read(move |result| match result {
                ListResult::Item(info) => {
                    if let Some(entry) = restore_rewrite(role, info, &restore_target) {
                        rewrites.push(entry);
                    }
                }
                ListResult::End => {
                    let batch = std::mem::take(&mut rewrites);
                    write_restore_batch(&mut restore_writer, &restore_hub, &restore_target, batch);
                }
                ListResult::Error => {
                    lock(&restore_hub.restore_refusals).note_extension_missing();
                    if !STREAM_RESTORE_UNAVAILABLE_LOGGED.swap(true, Ordering::Relaxed) {
                        eprintln!("flamewm-integrations-linux: stream restore unavailable");
                    }
                }
            })
        });
        let stream_target = target.clone();
        let _streams: Box<dyn std::any::Any> = match role {
            DefaultRole::Sink => Box::new(stream_list.get_sink_input_info_list(move |result| {
                if let ListResult::Item(info) = result {
                    let _move = stream_mover.move_sink_input_by_name(
                        info.index,
                        &stream_target,
                        Some(Box::new(report_stream_move)),
                    );
                }
            })),
            DefaultRole::Source => {
                let monitors = monitor_source_ids(&hub);
                Box::new(stream_list.get_source_output_info_list(move |result| {
                    if let ListResult::Item(info) = result
                        && !monitors.contains(&info.source)
                    {
                        let _move = stream_mover.move_source_output_by_name(
                            info.index,
                            &stream_target,
                            Some(Box::new(report_stream_move)),
                        );
                    }
                }))
            }
        };
        mark_full(&hub);
    };
    let _operation = match role {
        DefaultRole::Sink => context.set_default_sink(name, on_set),
        DefaultRole::Source => context.set_default_source(name, on_set),
    };
}

/// Set once the server reports the stream-restore extension missing, so the notice is logged once
/// per process rather than on every default change.
static STREAM_RESTORE_UNAVAILABLE_LOGGED: AtomicBool = AtomicBool::new(false);

/// The stream-restore entry to write back for one stored entry, or `None` when the entry is not an
/// app stream of this role, already targets `target`, or (for an input) is a recorder of a monitor
/// source, which must keep its monitor. The monitor test is `is_monitor_source_name`, the same rule
/// the stream-move branch applies to live source outputs.
fn restore_rewrite(
    role: DefaultRole,
    entry: &StreamRestoreInfo<'_>,
    target: &str,
) -> Option<StreamRestoreInfo<'static>> {
    let is_app_entry = entry
        .name
        .as_deref()
        .is_some_and(|name| name.starts_with(role.restore_prefix()));
    if !is_app_entry {
        return None;
    }
    let device = entry.device.as_deref();
    if device == Some(target) {
        return None;
    }
    if matches!(role, DefaultRole::Source) && device.is_some_and(is_monitor_source_name) {
        return None;
    }
    let mut rewritten = entry.to_owned();
    rewritten.device = Some(Cow::Owned(target.to_owned()));
    Some(rewritten)
}

/// Writes every rewritten stream-restore entry of one read in a single call. Entries the server
/// refused recently for this target are left out until their cooldown ends. A rejection starts that
/// cooldown and is logged with the entries and the context's last error code, at most once per
/// log interval.
fn write_restore_batch(
    writer: &mut StreamRestore,
    hub: &Hub,
    target: &str,
    mut batch: Vec<StreamRestoreInfo<'static>>,
) {
    let now = Instant::now();
    {
        let refusals = lock(&hub.restore_refusals);
        batch.retain(|entry| {
            !entry
                .name
                .as_deref()
                .is_some_and(|name| refusals.is_cooling(name, target, now))
        });
    }
    if batch.is_empty() {
        return;
    }
    let names: Vec<String> = batch
        .iter()
        .filter_map(|entry| entry.name.as_deref().map(str::to_owned))
        .collect();
    let refs: Vec<&StreamRestoreInfo<'_>> = batch.iter().collect();
    let refused_target = target.to_owned();
    let hub = hub.clone();
    let _write = writer.write(
        pulse::proplist::UpdateMode::Replace,
        &refs,
        true,
        move |ok| {
            if ok {
                return;
            }
            let Some(skipped) =
                lock(&hub.restore_refusals).refuse(&names, &refused_target, Instant::now())
            else {
                return;
            };
            let errno = hub
                .context
                .upgrade()
                .and_then(|slot| {
                    let context = slot.try_borrow().ok()?;
                    context.as_ref().map(|c| c.errno().to_string())
                })
                .unwrap_or_else(|| "unavailable".to_owned());
            let skipped_note = if skipped == 0 {
                String::new()
            } else {
                format!("; {skipped} earlier refusals not logged")
            };
            eprintln!(
                "flamewm-integrations-linux: stream restore update rejected for {names:?} (errno: {errno}){skipped_note}"
            );
        },
    );
}

/// Cooldown before an entry the server refused is sent to the same target again.
const RESTORE_REFUSAL_COOLDOWN: Duration = Duration::from_secs(60);
/// Shortest gap between two logged stream-restore refusals. Refusals inside the gap are counted
/// and reported on the next logged line.
const RESTORE_REFUSAL_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// Stream-restore entries the server refused, keyed by entry name, with the target the refused
/// write carried and the instant the cooldown ends. Shared by every default selection on one hub,
/// so a refusal stops the same rewrite from being sent again on each later selection.
#[derive(Default)]
struct RestoreRefusals {
    refused: HashMap<String, (String, Instant)>,
    last_logged: Option<Instant>,
    /// Refusals counted since the last logged line.
    skipped: u32,
    /// Set when the server rejects the stream-restore read itself: the extension is absent on this
    /// connection, so every later read gets the same rejection. Cleared with the rest of this struct
    /// on reconnect, which is when a server could have gained the module.
    extension_missing: bool,
}

impl RestoreRefusals {
    /// False once the server reported the stream-restore extension missing on this connection.
    fn reads_allowed(&self) -> bool {
        !self.extension_missing
    }

    /// Latches the missing extension for this connection, so later selections skip the read.
    fn note_extension_missing(&mut self) {
        self.extension_missing = true;
    }

    /// True while a rewrite of `name` to `target` is inside its cooldown.
    fn is_cooling(&self, name: &str, target: &str, now: Instant) -> bool {
        self.refused
            .get(name)
            .is_some_and(|(refused_target, until)| refused_target == target && now < *until)
    }

    /// Records a refused batch and starts the cooldown of each entry in it. Returns `Some(n)` when
    /// the caller should log now, where `n` is the number of refusals skipped since the last line.
    /// Returns `None` when the refusal falls inside the log interval and is only counted.
    fn refuse(&mut self, names: &[String], target: &str, now: Instant) -> Option<u32> {
        self.refused.retain(|_, (_, until)| now < *until);
        let until = now + RESTORE_REFUSAL_COOLDOWN;
        for name in names {
            self.refused
                .insert(name.clone(), (target.to_owned(), until));
        }
        let log_due = self
            .last_logged
            .is_none_or(|last| now.duration_since(last) >= RESTORE_REFUSAL_LOG_INTERVAL);
        if !log_due {
            self.skipped = self.skipped.saturating_add(1);
            return None;
        }
        self.last_logged = Some(now);
        Some(std::mem::take(&mut self.skipped))
    }
}

fn report_stream_move(ok: bool) {
    if !ok {
        eprintln!("flamewm-integrations-linux: PulseAudio stream move rejected");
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

/// Answers gathered by one incremental pass.
#[derive(Default)]
struct PatchState {
    /// Answers still outstanding: one per queued object plus the default-names query.
    pending: usize,
    failed: bool,
    defaults: Option<(String, String)>,
    cache: ListCache,
    sinks: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    sources: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    streams: Vec<(u32, Option<StreamRecord>)>,
}

/// Handles of one incremental pass, cloned into each per-object callback.
#[derive(Clone)]
struct PatchRef {
    hub: Hub,
    epoch: u64,
    generation: u64,
    state: Arc<Mutex<PatchState>>,
}

/// One answer to a pass query. `None` inside a variant means the object no longer exists.
enum PatchEntry {
    Sink(u32, Option<AudioEndpointSnapshot>),
    Source(u32, Option<AudioEndpointSnapshot>),
    Stream(u32, Option<StreamRecord>),
    Defaults(String, String),
}

/// Starts one incremental pass: the default names plus one by-index query per touched object.
/// Removals are answered without a query.
fn start_patch_pass(
    hub: &Hub,
    epoch: u64,
    cache: ListCache,
    sinks: BTreeMap<u32, Touch>,
    sources: BTreeMap<u32, Touch>,
    streams: BTreeMap<u32, Touch>,
) {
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
    let pending = sinks.len() + sources.len() + streams.len() + 1;
    let pass = PatchRef {
        hub: hub.clone(),
        epoch,
        generation,
        state: Arc::new(Mutex::new(PatchState {
            pending,
            cache,
            ..PatchState::default()
        })),
    };

    let defaults_pass = pass.clone();
    let _operation = introspector.get_server_info(move |server| {
        answer_patch(
            &defaults_pass,
            Some(PatchEntry::Defaults(
                server
                    .default_sink_name
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
                server
                    .default_source_name
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
            )),
        );
    });
    for (index, touch) in sinks {
        match touch {
            Touch::Refresh => query_sink(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Sink(index, None))),
        }
    }
    for (index, touch) in sources {
        match touch {
            Touch::Refresh => query_source(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Source(index, None))),
        }
    }
    for (index, touch) in streams {
        match touch {
            Touch::Refresh => query_stream(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Stream(index, None))),
        }
    }
}

/// Queries one sink by index. The first answer (item, end or error) counts; later ones are ignored.
fn query_sink(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_sink_info_by_index(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Sink, index, &info.volume);
                Some(PatchEntry::Sink(index, Some(sink_endpoint(info))))
            }
            ListResult::End => Some(PatchEntry::Sink(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

fn query_source(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_source_info_by_index(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Source, index, &info.volume);
                Some(PatchEntry::Source(index, Some(source_endpoint(info))))
            }
            ListResult::End => Some(PatchEntry::Source(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

fn query_stream(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_sink_input_info(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Stream, index, &info.volume);
                Some(PatchEntry::Stream(index, Some(stream_from_info(info))))
            }
            ListResult::End => Some(PatchEntry::Stream(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

/// Records one answer. `None` is a failed query. The last answer applies the pass: the cache is
/// patched and published, or the pass is discarded when it failed or the default names moved, since
/// every endpoint's default flag then changes and only a full enumeration can say so.
fn answer_patch(pass: &PatchRef, answer: Option<PatchEntry>) {
    let finished = {
        let mut state = lock(&pass.state);
        match answer {
            Some(PatchEntry::Sink(id, entry)) => state.sinks.push((id, entry)),
            Some(PatchEntry::Source(id, entry)) => state.sources.push((id, entry)),
            Some(PatchEntry::Stream(id, entry)) => state.streams.push((id, entry)),
            Some(PatchEntry::Defaults(sink, source)) => state.defaults = Some((sink, source)),
            None => state.failed = true,
        }
        state.pending = state.pending.saturating_sub(1);
        if state.pending > 0 {
            return;
        }
        (
            state.failed,
            state.defaults.take(),
            std::mem::take(&mut state.cache),
            std::mem::take(&mut state.sinks),
            std::mem::take(&mut state.sources),
            std::mem::take(&mut state.streams),
        )
    };
    let (failed, defaults, mut cache, sinks, sources, streams) = finished;
    let defaults_unchanged = matches!(
        &defaults,
        Some((sink, source))
            if *sink == cache.default_sink_name && *source == cache.default_source_name
    );
    if failed || !defaults_unchanged {
        lock(&pass.hub.controller).reconcile_aborted(pass.generation);
        end_pass(&pass.hub, pass.epoch, None);
        return;
    }
    apply_patch(&mut cache, sinks, sources, streams);
    publish_lists(&pass.hub, pass.generation, &cache);
    end_pass(&pass.hub, pass.epoch, Some(cache));
}

/// Applies one pass's answers to the cached lists. Entries keep index order, and default flags are
/// recomputed from the cached default names.
fn apply_patch(
    cache: &mut ListCache,
    sinks: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    sources: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    streams: Vec<(u32, Option<StreamRecord>)>,
) {
    for (id, entry) in sinks {
        let entry = entry.map(|mut endpoint| {
            endpoint.is_default = endpoint.name == cache.default_sink_name;
            endpoint
        });
        upsert(
            &mut cache.sinks,
            id,
            entry,
            |endpoint: &AudioEndpointSnapshot| endpoint.id,
        );
    }
    for (id, entry) in sources {
        let entry = entry.map(|mut endpoint| {
            endpoint.is_default = endpoint.name == cache.default_source_name;
            endpoint
        });
        upsert(
            &mut cache.sources,
            id,
            entry,
            |endpoint: &AudioEndpointSnapshot| endpoint.id,
        );
    }
    for (id, entry) in streams {
        upsert(&mut cache.streams, id, entry, |stream: &StreamRecord| {
            stream.data.id
        });
    }
}

/// Inserts, replaces or removes the entry with `id` in a list kept sorted by `key`.
fn upsert<T>(list: &mut Vec<T>, id: u32, entry: Option<T>, key: impl Fn(&T) -> u32) {
    match (list.binary_search_by_key(&id, key), entry) {
        (Ok(position), Some(item)) => list[position] = item,
        (Ok(position), None) => {
            list.remove(position);
        }
        (Err(position), Some(item)) => list.insert(position, item),
        (Err(_), None) => {}
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_integrations_core::pulse::BackoffConfig;
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn only_external_physical_outputs_are_auto_selected() {
        assert!(is_external_output(Some("usb"), "alsa_output.usb-device"));
        assert!(is_external_output(Some("bluetooth"), "device"));
        assert!(is_external_output(None, "bluez_output.device"));
        assert!(is_external_output(None, "bluez_sink.device"));
        assert!(!is_external_output(Some("pci"), "alsa_output.pci-device"));
        assert!(!is_external_output(None, "auto_null"));
    }

    #[test]
    fn only_sink_monitors_are_recorders_not_inputs() {
        assert!(is_monitor_source_name(
            "alsa_output.pci-0000.analog.monitor"
        ));
        assert!(is_monitor_source_name("null-sink.monitor"));
        assert!(!is_monitor_source_name("alsa_input.pci-0000.analog-stereo"));
        assert!(!is_monitor_source_name("monitor-mic"));
    }

    #[test]
    fn stream_identity_maps_proplist_keys_and_sanitizes_text() {
        let mut proplist = pulse::proplist::Proplist::new().expect("proplist must allocate");
        for (key, value) in [
            ("application.name", "  Spotify\t"),
            ("application.id", "com.spotify.Client"),
            ("application.icon_name", "spotify-client"),
            ("application.process.binary", "spotify"),
            ("media.name", "\u{7}\n"),
            ("media.title", "ignored"),
        ] {
            proplist.set_str(key, value).expect("set proplist key");
        }
        let stream = stream_snapshot_from_proplist(4, 9, "Playback".to_owned(), 55, true, |key| {
            proplist.get_str(key)
        });
        assert_eq!(stream.id, 4);
        assert_eq!(stream.endpoint_id, 9);
        assert_eq!(stream.name, "Playback");
        assert_eq!(stream.volume_percent, 55);
        assert!(stream.muted);
        assert_eq!(stream.app_name.as_deref(), Some("Spotify"));
        assert_eq!(stream.app_id.as_deref(), Some("com.spotify.Client"));
        assert_eq!(stream.icon_name.as_deref(), Some("spotify-client"));
        assert_eq!(stream.process_binary.as_deref(), Some("spotify"));
        assert_eq!(
            stream.media_name, None,
            "control-only media.name must drop to None"
        );
    }

    #[test]
    fn stream_identity_absent_keys_are_none_and_long_text_is_bounded() {
        let absent = stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| None);
        assert_eq!(
            absent,
            AudioStreamSnapshot {
                id: 1,
                endpoint_id: 2,
                ..AudioStreamSnapshot::default()
            }
        );
        let long = "é".repeat(STREAM_TEXT_MAX_CHARS + 40);
        let bounded =
            stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| Some(long.clone()));
        let expected: String = "é".repeat(STREAM_TEXT_MAX_CHARS);
        assert_eq!(bounded.app_name.as_deref(), Some(expected.as_str()));
        assert_eq!(bounded.media_name.as_deref(), Some(expected.as_str()));
        let blank = stream_snapshot_from_proplist(1, 2, String::new(), 0, false, |_| {
            Some(" \t\n ".to_owned())
        });
        assert_eq!(blank.app_name, None);
    }

    #[test]
    fn upsert_keeps_index_order_and_removes_missing_entries() {
        let mut list: Vec<AudioStreamSnapshot> = Vec::new();
        for id in [5_u32, 1, 9] {
            upsert(
                &mut list,
                id,
                Some(AudioStreamSnapshot {
                    id,
                    ..AudioStreamSnapshot::default()
                }),
                |stream: &AudioStreamSnapshot| stream.id,
            );
        }
        let ids: Vec<u32> = list.iter().map(|stream| stream.id).collect();
        assert_eq!(ids, vec![1, 5, 9]);
        upsert(&mut list, 5, None, |stream: &AudioStreamSnapshot| stream.id);
        upsert(&mut list, 7, None, |stream: &AudioStreamSnapshot| stream.id);
        let ids: Vec<u32> = list.iter().map(|stream| stream.id).collect();
        assert_eq!(ids, vec![1, 9]);
    }

    fn volumes_of(levels: &[u32]) -> ChannelVolumes {
        let mut volumes = ChannelVolumes::default();
        volumes.set_len(levels.len() as u8);
        for (out, level) in volumes.get_mut().iter_mut().zip(levels) {
            *out = Volume(*level);
        }
        volumes
    }

    fn raw(volumes: &ChannelVolumes) -> Vec<u32> {
        volumes.get().iter().map(|volume| volume.0).collect()
    }

    #[test]
    fn flat_shape_gets_the_target_on_every_channel() {
        for channels in [1_u8, 2, 6, 8] {
            let mut flat = ChannelVolumes::default();
            flat.set(channels, pulse_volume(70));
            let scaled = scaled_volumes(&flat, 40);
            assert_eq!(scaled.len(), channels);
            assert!(
                scaled
                    .get()
                    .iter()
                    .all(|volume| volume.0 == pulse_volume(40).0),
                "every channel of a {channels}-channel flat object gets the target"
            );
        }
    }

    #[test]
    fn scaled_shape_keeps_balance_and_reads_back_at_the_target_average() {
        // Left at 100 %, right at 50 %: average 75 %. Writing 50 % keeps the 2:1 split.
        let shape = volumes_of(&[Volume::NORMAL.0, Volume::NORMAL.0 / 2]);
        let scaled = raw(&scaled_volumes(&shape, 50));
        let target = pulse_volume(50).0;
        // 65536 * 32768 / 49152 = 43690.67 and 32768 * 32768 / 49152 = 21845.33 (rounded to nearest).
        assert_eq!(scaled, vec![43_691, 21_845]);
        let average = u32::midpoint(scaled[0], scaled[1]);
        assert!(
            average.abs_diff(target) <= 1,
            "average {average} must read back as the target {target}"
        );
    }

    #[test]
    fn level_set_from_zero_restores_the_balance_held_before_silence() {
        let hub = test_hub();
        record_volumes(&hub, ObjectKind::Stream, 1, &volumes_of(&[65_536, 32_768]));
        record_volumes(&hub, ObjectKind::Stream, 1, &volumes_of(&[0, 0]));
        let held = lock(&hub.channels)[&(ObjectKind::Stream, 1)];
        // 65536 * 65536 / 49152 = 87381.33 and 32768 * 65536 / 49152 = 43690.67, to nearest.
        assert_eq!(raw(&scaled_volumes(&held, 100)), vec![87_381, 43_691]);
    }

    #[test]
    fn zero_target_silences_every_channel_and_keeps_the_count() {
        let shape = volumes_of(&[Volume::NORMAL.0, Volume::NORMAL.0 / 2, Volume::NORMAL.0 / 4]);
        let scaled = scaled_volumes(&shape, 0);
        assert_eq!(scaled.len(), 3);
        assert_eq!(raw(&scaled), vec![0, 0, 0]);
    }

    #[test]
    fn record_keeps_the_audible_balance_across_a_silent_listing() {
        let hub = test_hub();
        record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[60_000, 30_000]));
        record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[0, 0]));
        assert_eq!(
            raw(&lock(&hub.channels)[&(ObjectKind::Sink, 5)]),
            vec![60_000, 30_000],
            "a silent listing keeps the balance"
        );
        record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[10_000, 5_000]));
        assert_eq!(
            raw(&lock(&hub.channels)[&(ObjectKind::Sink, 5)]),
            vec![10_000, 5_000],
            "an audible listing replaces the balance"
        );
        record_volumes(&hub, ObjectKind::Sink, 5, &volumes_of(&[0, 0, 0, 0]));
        assert_eq!(
            lock(&hub.channels)[&(ObjectKind::Sink, 5)].len(),
            4,
            "a changed channel count is a new layout, even when silent"
        );
    }

    #[test]
    fn record_skips_listings_without_channels() {
        let hub = test_hub();
        record_volumes(&hub, ObjectKind::Stream, 9, &ChannelVolumes::default());
        assert!(lock(&hub.channels).is_empty());
    }

    fn test_hub() -> Hub {
        let on_snapshot: Arc<Mutex<Box<SnapshotCallback>>> = Arc::new(Mutex::new(Box::new(|_| {})));
        Hub {
            context: Weak::new(),
            controller: Arc::new(Mutex::new(PulseController::default())),
            on_snapshot,
            steam: None,
            timer: Weak::new(),
            coalesce: Weak::new(),
            dirty: Arc::new(Mutex::new(Dirty::default())),
            channels: Arc::default(),
            restore_refusals: Arc::default(),
        }
    }

    #[test]
    fn refused_restore_entry_is_held_back_only_for_its_target_and_cooldown() {
        let now = Instant::now();
        let mut refusals = RestoreRefusals::default();
        assert!(!refusals.is_cooling("sink-input-by-app", "speakers", now));
        assert_eq!(
            refusals.refuse(&["sink-input-by-app".to_owned()], "speakers", now),
            Some(0)
        );
        assert!(refusals.is_cooling("sink-input-by-app", "speakers", now));
        assert!(!refusals.is_cooling("sink-input-by-app", "headset", now));
        assert!(!refusals.is_cooling("sink-input-by-other", "speakers", now));
        assert!(!refusals.is_cooling(
            "sink-input-by-app",
            "speakers",
            now + RESTORE_REFUSAL_COOLDOWN
        ));
    }

    #[test]
    fn missing_restore_extension_stops_reads_for_this_connection_only() {
        let mut refusals = RestoreRefusals::default();
        assert!(refusals.reads_allowed());
        refusals.note_extension_missing();
        assert!(!refusals.reads_allowed());
        // A reconnect installs a fresh default (`install_context_locked`), so the probe is sent again.
        assert!(RestoreRefusals::default().reads_allowed());
    }

    #[test]
    fn restore_refusal_log_is_rate_limited_and_counts_what_it_skipped() {
        let now = Instant::now();
        let mut refusals = RestoreRefusals::default();
        let names = ["sink-input-by-app".to_owned()];
        assert_eq!(refusals.refuse(&names, "speakers", now), Some(0));
        assert_eq!(
            refusals.refuse(&names, "speakers", now + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            refusals.refuse(&names, "speakers", now + Duration::from_secs(2)),
            None
        );
        assert_eq!(
            refusals.refuse(&names, "speakers", now + RESTORE_REFUSAL_LOG_INTERVAL),
            Some(2),
            "the next logged line reports the two refusals it stands in for"
        );
        assert_eq!(
            refusals.refuse(
                &names,
                "speakers",
                now + RESTORE_REFUSAL_LOG_INTERVAL + Duration::from_secs(1)
            ),
            None,
            "the interval restarts at the logged line"
        );
    }

    #[test]
    fn prune_drops_counts_of_objects_no_longer_listed() {
        let hub = test_hub();
        record_volumes(&hub, ObjectKind::Sink, 3, &volumes_of(&[65_536]));
        record_volumes(
            &hub,
            ObjectKind::Stream,
            7,
            &volumes_of(&[1, 2, 3, 4, 5, 6]),
        );
        record_volumes(&hub, ObjectKind::Stream, 8, &ChannelVolumes::default());
        assert_eq!(
            lock(&hub.channels).len(),
            2,
            "listings without channels are not kept"
        );
        let cache = ListCache {
            sinks: vec![AudioEndpointSnapshot {
                id: 3,
                kind: AudioEndpointKind::Sink,
                name: String::new(),
                description: String::new(),
                volume_percent: 0,
                muted: false,
                is_default: false,
            }],
            ..ListCache::default()
        };
        prune_channels(&hub, &cache);
        assert_eq!(
            lock(&hub.channels)
                .get(&(ObjectKind::Sink, 3))
                .map(ChannelVolumes::len),
            Some(1)
        );
        assert!(lock(&hub.channels).get(&(ObjectKind::Stream, 7)).is_none());
    }

    #[test]
    fn failed_pass_retry_doubles_from_the_window_and_caps() {
        assert_eq!(retry_delay(0), COALESCE_WINDOW);
        assert_eq!(retry_delay(1), COALESCE_WINDOW);
        assert_eq!(retry_delay(2), COALESCE_WINDOW * 2);
        assert_eq!(retry_delay(3), COALESCE_WINDOW * 4);
        assert_eq!(retry_delay(8), Duration::from_millis(2_560));
        assert_eq!(retry_delay(9), RETRY_BACKOFF_MAX);
        assert_eq!(retry_delay(u32::MAX), RETRY_BACKOFF_MAX);
    }

    #[test]
    fn unavailable_retry_timer_returns_from_pulse_callback_thread() {
        let mut initial_mainloop = Mainloop::new().expect("Pulse mainloop must be constructible");
        initial_mainloop
            .start()
            .expect("Pulse mainloop must start for the callback probe");
        let mainloop = Rc::new(RefCell::new(initial_mainloop));
        let context = Rc::new(RefCell::new(None));
        let timer = Rc::new(RefCell::new(None));
        let on_snapshot: Arc<Mutex<Box<SnapshotCallback>>> = Arc::new(Mutex::new(Box::new(|_| {})));
        let hub = Hub {
            context: Rc::downgrade(&context),
            controller: Arc::new(Mutex::new(PulseController::default())),
            on_snapshot,
            steam: None,
            timer: Rc::downgrade(&timer),
            coalesce: Weak::new(),
            dirty: Arc::new(Mutex::new(Dirty::default())),
            channels: Arc::default(),
            restore_refusals: Arc::default(),
        };
        let callback_mainloop = Rc::clone(&mainloop);
        let retry_mainloop = Rc::clone(&mainloop);
        let callback_hub = hub.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (completed_tx, completed_rx) = mpsc::channel();

        let timer_callback = Box::new(move |_| {
            let callback_thread = thread::current().id();
            let in_pulse_thread = callback_mainloop.borrow().in_thread();
            entered_tx
                .send((callback_thread, in_pulse_thread))
                .expect("callback probe receiver must remain available");
            retry_connection(&retry_mainloop, &callback_hub);
            completed_tx
                .send(())
                .expect("callback probe receiver must remain available");
        });

        let timer_event = {
            let mut mainloop_ref = mainloop.borrow_mut();
            mainloop_ref.lock();
            let event = mainloop_ref.new_timer_event_rt(
                MonotonicTs::now()
                    + Duration::from_millis(BackoffConfig::default().initial_ms + 50),
                timer_callback,
            );
            mainloop_ref.unlock();
            event
        };
        let Some(timer_event) = timer_event else {
            mainloop.borrow_mut().stop();
            panic!("Pulse callback probe timer must be created");
        };
        *timer.borrow_mut() = Some(timer_event);

        let wait = Duration::from_millis(BackoffConfig::default().initial_ms + 1_000);
        let entered = entered_rx.recv_timeout(wait);
        let completed = if entered.is_ok() {
            completed_rx.recv_timeout(wait)
        } else {
            Err(mpsc::RecvTimeoutError::Disconnected)
        };
        mainloop.borrow_mut().stop();

        let (callback_thread, in_pulse_thread) =
            entered.expect("unavailable retry timer must execute its callback");
        assert_ne!(
            callback_thread,
            thread::current().id(),
            "retry callback must run on the Pulse threaded-mainloop thread"
        );
        assert!(
            in_pulse_thread,
            "retry callback must report Pulse threaded-mainloop affinity"
        );
        assert!(
            completed.is_ok(),
            "unavailable retry callback must return without calling Mainloop::lock from the callback thread"
        );
    }

    /// Needs a running PulseAudio-compatible server (`PulseAudio` or `pipewire-pulse`):
    /// `cargo test -p flamewm-integrations-linux --features pulse-audio -- --ignored live_server`.
    #[test]
    #[ignore = "needs a live PulseAudio-compatible server"]
    fn live_server_reports_a_sink_and_volume() {
        let adapter = PulseAdapter::connect(|_| {}).expect("connect to the live server");
        let mut snapshot = adapter.snapshot();
        for _ in 0..50 {
            if !snapshot.sink_name.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            snapshot = adapter.snapshot();
        }
        eprintln!(
            "LIVE_PULSE sink={} volume={} muted={} endpoints={} streams={}",
            snapshot.sink_name,
            snapshot.volume_percent,
            snapshot.muted,
            snapshot.endpoints.len(),
            snapshot.streams.len()
        );
        assert!(!snapshot.sink_name.is_empty(), "no default sink reported");
    }
}
