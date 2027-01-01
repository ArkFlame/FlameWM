//! Client GPU buffers: the EGL display bound to this `wl_display` and the `zwp_linux_dmabuf_v1`
//! global with its default feedback.
//!
//! The renderer decides what is offered. Only formats it can import are advertised, and only the
//! RGB formats its compositing path samples are kept, so a client never gets a format the frame
//! path cannot draw. A renderer without import support gets no global and the compositor keeps
//! serving `wl_shm` alone.

use std::collections::HashMap;
use std::os::fd::BorrowedFd;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::backend::allocator::{Buffer, Format, Fourcc, Modifier};
#[cfg(feature = "drm")]
use smithay::backend::drm::{DrmNode, NodeType};
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::{ImportDma, ImportEgl};
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags;
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;
use smithay::reexports::wayland_server::Dispatch;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Transform;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::with_states;
use smithay::wayland::dmabuf::{
    DmabufFeedback, DmabufFeedbackBuilder, DmabufHandler, DmabufParamsData, ImportNotifier,
    SurfaceDmabufFeedbackState,
};

#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::multigpu::MultiTexture;

use crate::state::State;

/// The RGB formats the compositing path samples. Anything else the renderer can import (YUV
/// planes, for example) is left out of the advertised set.
const COMPOSITED_CODES: [Fourcc; 8] = [
    Fourcc::Argb8888,
    Fourcc::Xrgb8888,
    Fourcc::Abgr8888,
    Fourcc::Xbgr8888,
    Fourcc::Argb2101010,
    Fourcc::Xrgb2101010,
    Fourcc::Abgr2101010,
    Fourcc::Xbgr2101010,
];

/// Keeps the formats the compositing path can sample, preserving each one's modifier and order.
pub fn filter_formats(formats: impl IntoIterator<Item = Format>) -> Vec<Format> {
    formats
        .into_iter()
        .filter(|format| COMPOSITED_CODES.contains(&format.code))
        .collect()
}

/// The `dev_t` of a render node. Linux defines it as 64 bits on every supported target.
type DevT = u64;

/// Bound on retained imports: each entry pins a GL texture/EGLImage, so growth must be capped.
const MAX_IMPORT_CACHE_ENTRIES: usize = 64;

/// Identity and generation of one plane. `dev`/`ino` identify the dma-buf, its timestamps detect a
/// replaced backing file, and offset/stride distinguish views of the same allocation.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PlaneId {
    dev: u64,
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
    mtime: i64,
    mtime_nsec: i64,
    offset: u32,
    stride: u32,
}

/// A texture is reusable only for the exact file, layout, format, device and generation it was
/// imported from. `generation` is bumped when the renderer/render node is replaced.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct BufferKey {
    planes: Vec<PlaneId>,
    width: i32,
    height: i32,
    format: Fourcc,
    modifier: Modifier,
    y_inverted: bool,
    device: DevT,
    generation: u64,
    /// The cross-GPU copy format a `MultiTexture` was imported into. `None` for Glow textures, which
    /// have no copy. A texture copied for one output format is never handed to another format.
    copy: Option<Fourcc>,
}

impl BufferKey {
    fn new(dmabuf: &Dmabuf, device: DevT, generation: u64) -> Option<Self> {
        let format = dmabuf.format();
        let size = dmabuf.size();
        let planes = dmabuf
            .handles()
            .zip(dmabuf.offsets().zip(dmabuf.strides()))
            .map(|(fd, (offset, stride))| plane_id(fd, offset, stride))
            .collect::<Option<Vec<_>>>()?;
        if planes.is_empty() {
            return None;
        }
        Some(Self {
            planes,
            width: size.w,
            height: size.h,
            format: format.code,
            modifier: format.modifier,
            y_inverted: dmabuf.y_inverted(),
            device,
            generation,
            copy: None,
        })
    }
}

/// Identity of one plane. `fstat` runs on the borrowed descriptor: it names the same open file
/// description a `dup` would, so the result equals `File::metadata` without the dup and close per
/// plane on every import lookup.
#[allow(clippy::unnecessary_cast)] // Casts are no-ops on 64-bit targets and needed on 32-bit ones.
fn plane_id(fd: BorrowedFd<'_>, offset: u32, stride: u32) -> Option<PlaneId> {
    let stat = rustix::fs::fstat(fd).ok()?;
    Some(PlaneId {
        // The field widths differ by target; the casts widen to the same 64-bit values std reports.
        dev: stat.st_dev as u64,
        ino: stat.st_ino as u64,
        ctime: stat.st_ctime as i64,
        ctime_nsec: stat.st_ctime_nsec as i64,
        mtime: stat.st_mtime as i64,
        mtime_nsec: stat.st_mtime_nsec as i64,
        offset,
        stride,
    })
}

/// A cached texture plus a weak guard: once the client destroys the buffer/its `Dmabuf`, the entry
/// is dead and must not be handed out again. No strong `Dmabuf` is held, so release is not delayed.
#[derive(Clone)]
struct CachedImport<T> {
    texture: T,
    source: WeakDmabuf,
    used: u64,
}

struct ImportCache<T> {
    entries: HashMap<BufferKey, CachedImport<T>>,
    capacity: usize,
    clock: u64,
}

impl<T: Clone> ImportCache<T> {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity,
            clock: 0,
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn prune(&mut self) {
        self.entries.retain(|_, entry| !entry.source.is_gone());
    }

    fn get(&mut self, key: &BufferKey) -> Option<T> {
        // Only this key is checked: a dead entry is never handed out, and `insert` prunes the rest.
        // Pruning the whole map here made every lookup O(entries).
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        if entry.source.is_gone() {
            return None;
        }
        entry.used = used;
        Some(entry.texture.clone())
    }

    fn insert(&mut self, key: BufferKey, texture: T, source: WeakDmabuf) {
        if self.capacity == 0 {
            return;
        }
        self.prune();
        let used = self.tick();
        self.entries.insert(
            key,
            CachedImport {
                texture,
                source,
                used,
            },
        );
        if self.len() > self.capacity {
            let mut oldest: Vec<_> = self
                .entries
                .iter()
                .map(|(key, entry)| (entry.used, key.clone()))
                .collect();
            oldest.sort_unstable_by_key(|(used, _)| *used);
            for (_, key) in oldest.into_iter().take(self.len() - self.capacity) {
                self.entries.remove(&key);
            }
        }
    }

    #[allow(dead_code)] // Retained helper; no caller in this build.
    fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }
}

/// One global owner for the generation, per-device caches and diagnostics. An invalidate on the
/// resume thread must clear textures cached by the import thread; thread-local state cannot do that.
struct ImportState {
    epoch: u64,
    caches: HashMap<DevT, ImportCache<GlesTexture>>,
    /// Textures from the cross-GPU path. A `MultiTexture` can span several render nodes, so it
    /// cannot share `caches`; it is keyed and fenced by the same epoch.
    #[cfg(feature = "multi-gpu")]
    multi_caches: HashMap<DevT, ImportCache<MultiTexture>>,
    hits: u64,
    misses: u64,
    cross_gpu: u64,
}

impl ImportState {
    fn new() -> Self {
        Self {
            epoch: 0,
            caches: HashMap::new(),
            #[cfg(feature = "multi-gpu")]
            multi_caches: HashMap::new(),
            hits: 0,
            misses: 0,
            cross_gpu: 0,
        }
    }

    fn cache_for(&mut self, device: DevT) -> &mut ImportCache<GlesTexture> {
        self.caches
            .entry(device)
            .or_insert_with(|| ImportCache::new(MAX_IMPORT_CACHE_ENTRIES))
    }

    #[cfg(feature = "multi-gpu")]
    fn multi_cache_for(&mut self, device: DevT) -> &mut ImportCache<MultiTexture> {
        self.multi_caches
            .entry(device)
            .or_insert_with(|| ImportCache::new(MAX_IMPORT_CACHE_ENTRIES))
    }
}

static IMPORT_STATE: OnceLock<Mutex<ImportState>> = OnceLock::new();

fn lock_import_state() -> MutexGuard<'static, ImportState> {
    IMPORT_STATE
        .get_or_init(|| Mutex::new(ImportState::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Drops every cached texture and fences late imports from the previous renderer device.
///
/// Pool invalidation has one owner: `GpuRuntime`. Both `GpuRuntime::invalidate` and
/// `GpuRuntime::install` (`render/multi_gpu.rs`) bump `GpuRuntime::generation` and call this
/// function, so every path that drops or replaces the pool is fenced before a new import can use
/// it: `refresh` -> `invalidate`/`build` -> `install`, `note_offload_failure`, and `quiesce` ->
/// `invalidate`. Callers must not fence the pool again; a second call is only an idempotent epoch
/// bump.
///
/// Pairing invariant: `epoch` is the cache-side twin of `GpuRuntime::generation`. A `MultiTexture`
/// is keyed by the Glow main device and the copy format, not by the pool that produced it, so a
/// pool identity change must fence this cache.
///
/// Non-pool identity changes call this directly: `init_with_render_node` and
/// `refresh_feedback_with_render_node` fence an EGL/renderer or feedback change that no
/// `GpuRuntime` transition covers.
///
/// Clearing is idempotent: a second call only empties already-empty maps and bumps the epoch again,
/// which is harmless because keys carry the epoch they were imported under.
pub fn invalidate_cache() {
    let mut state = lock_import_state();
    state.epoch = state.epoch.wrapping_add(1);
    state.caches.clear();
    #[cfg(feature = "multi-gpu")]
    state.multi_caches.clear();
}

/// One-shot delta for the one-second profiler line; resets the counters under the cache lock.
pub fn take_import_cache_stats() -> (u64, u64, u64) {
    let mut state = lock_import_state();
    let stats = (state.hits, state.misses, state.cross_gpu);
    state.hits = 0;
    state.misses = 0;
    state.cross_gpu = 0;
    stats
}

/// The default feedback: one main tranche on `main_device` with `formats`. Pure apart from the
/// memfd smithay writes the format table into, so it builds without a GPU. `init` and
/// `refresh_feedback` now go through `default_feedback_with_render_node(.., None)`, which is the
/// same feedback; this stays as the reference shape the tests pin.
#[cfg_attr(not(test), allow(dead_code))]
pub fn default_feedback(
    main_device: DevT,
    formats: Vec<Format>,
) -> Result<DmabufFeedback, std::io::Error> {
    DmabufFeedbackBuilder::new(main_device, formats).build()
}

/// Formats present in both lists, in `first`'s order. Modifiers must match exactly, as they do in
/// Anvil's `FormatSet` intersection (`udev.rs:724-733`).
pub fn intersect_formats(first: &[Format], second: &[Format]) -> Vec<Format> {
    first
        .iter()
        .copied()
        .filter(|format| second.contains(format))
        .collect()
}

/// Formats a scanout tranche may advertise: the planes can scan them out AND the renderer can
/// sample them, so every client buffer keeps a composited fallback (Anvil `udev.rs:724-733`).
pub fn scanout_tranche_formats(plane_formats: &[Format], render_formats: &[Format]) -> Vec<Format> {
    filter_formats(intersect_formats(plane_formats, render_formats))
}

/// The default feedback plus a `Sampling` tranche on a second render node, so clients on that GPU
/// can allocate where the offload renderer samples them (Anvil `udev.rs:735-746`). `None`, or a
/// node equal to `main_device`, yields exactly `default_feedback`.
pub fn default_feedback_with_render_node(
    main_device: DevT,
    formats: Vec<Format>,
    render_node: Option<(DevT, Vec<Format>)>,
) -> Result<DmabufFeedback, std::io::Error> {
    let builder = DmabufFeedbackBuilder::new(main_device, formats);
    match render_node {
        Some((device, render_formats)) if device != main_device => {
            let render_formats = filter_formats(render_formats);
            if render_formats.is_empty() {
                builder.build()
            } else {
                builder
                    .add_preference_tranche(device, Some(TrancheFlags::Sampling), render_formats)
                    .build()
            }
        }
        _ => builder.build(),
    }
}

/// Feedback for the offload path: clients allocate on `render_device` (the main device), and the
/// output card gets a `Scanout` preference tranche limited to `scanout_tranche_formats`. With no
/// usable scanout formats, or both devices equal, the result is the plain main-device feedback.
#[allow(dead_code)] // wired by the drm/outputs hook, see docs/VENDOR_FUSION_MULTIGPU_HOOKS.md
pub fn offload_feedback(
    render_device: DevT,
    render_formats: Vec<Format>,
    output_device: DevT,
    plane_formats: &[Format],
) -> Result<DmabufFeedback, std::io::Error> {
    let render = filter_formats(render_formats);
    let scanout = scanout_tranche_formats(plane_formats, &render);
    let builder = DmabufFeedbackBuilder::new(render_device, render);
    if scanout.is_empty() || output_device == render_device {
        return builder.build();
    }
    builder
        .add_preference_tranche(output_device, Some(TrancheFlags::Scanout), scanout)
        .build()
}

/// Per-surface feedback: a `Scanout` preference tranche precedes the main rendering tranche, so
/// clients can pick scanout-compatible buffers while compositing remains the fallback.
pub fn scanout_feedback(
    main_device: DevT,
    render_formats: Vec<Format>,
    scanout_device: DevT,
    scanout_formats: Vec<Format>,
) -> Result<DmabufFeedback, std::io::Error> {
    DmabufFeedbackBuilder::new(main_device, filter_formats(render_formats))
        .add_preference_tranche(
            scanout_device,
            Some(TrancheFlags::Scanout),
            filter_formats(scanout_formats),
        )
        .build()
}

/// The snapshot a surface last received. Weak, so it neither keeps an old snapshot alive nor lets a
/// reused allocation look like the current one.
#[derive(Default)]
struct SurfaceFeedbackSeen(Option<std::sync::Weak<DmabufFeedback>>);

/// True when `seen` names the very snapshot `current` (pointer identity, not content).
fn snapshot_already_applied<T>(seen: Option<&std::sync::Weak<T>>, current: &Arc<T>) -> bool {
    seen.is_some_and(|previous| std::sync::Weak::ptr_eq(previous, &Arc::downgrade(current)))
}

/// Applies the feedback snapshot for the output the surface is shown on (`output_name`; `None` when
/// unknown, which gives the global slot) to a surface that requested feedback; surfaces without it
/// stay on the global default. Per-commit feedback publish. Smithay's `set_feedback` rebuilds and
/// resends the table, so it runs only when the snapshot changed since this surface last got it. A
/// surface without a feedback object is skipped and records nothing, so a later object still
/// receives the current snapshot.
pub fn publish_surface_feedback(surface: &WlSurface, output_name: Option<&str>) {
    let Some(snapshot) = current_feedback_snapshot_for(output_name) else {
        return;
    };
    with_states(surface, |states| {
        let Some(state) = SurfaceDmabufFeedbackState::from_states(states) else {
            return;
        };
        let cell = states
            .data_map
            .get_or_insert(|| std::cell::RefCell::new(SurfaceFeedbackSeen::default()));
        let mut seen = cell.borrow_mut();
        if snapshot_already_applied(seen.0.as_ref(), &snapshot) {
            return;
        }
        state.set_feedback(&snapshot);
        seen.0 = Some(Arc::downgrade(&snapshot));
    });
}

/// How long a scanout candidate must persist before its preference is announced. Short bursts stay
/// on composition, so flicker does not churn client feedback.
const SCANOUT_ENGAGE_HOLD: Duration = Duration::from_millis(500);

/// How long composition must persist before an announced scanout preference is withdrawn. Overlays
/// (menus, OSD, switcher) usually last well under a second, and withdrawing the tranche makes a game
/// rebuild its swapchain, so the drop side is deliberately slower than the restore side.
const SCANOUT_DROP_HOLD: Duration = Duration::from_millis(1000);

/// Bound on tracked per-output hold entries: modesets/rotations must not grow this map without limit.
const MAX_HOLD_OUTPUTS: usize = 8;

/// Time hysteresis for one output's scanout preference. Pure: each sample carries the monotonic
/// time it was taken at, so every transition is testable without a clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ScanoutHold {
    /// The scanout preference is currently announced for this output.
    active: bool,
    /// When the current run of samples disagreeing with `active` began.
    run_start: Option<Duration>,
    /// Time of the latest sample, used to evict the least recently seen output.
    last_seen: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldEdge {
    Unchanged,
    Engaged,
    Dropped,
}

impl ScanoutHold {
    fn sample(&mut self, now: Duration, scanout: bool) -> HoldEdge {
        self.last_seen = now;
        if scanout == self.active {
            // A sample that agrees with the announced state restarts the opposing run.
            self.run_start = None;
            return HoldEdge::Unchanged;
        }
        let started = *self.run_start.get_or_insert(now);
        let needed = if self.active {
            SCANOUT_DROP_HOLD
        } else {
            SCANOUT_ENGAGE_HOLD
        };
        if now.saturating_sub(started) < needed {
            return HoldEdge::Unchanged;
        }
        self.active = scanout;
        self.run_start = None;
        if scanout {
            HoldEdge::Engaged
        } else {
            HoldEdge::Dropped
        }
    }
}

/// Output identity for a scanout hint. Geometry and transform are part of the identity: changing
/// either invalidates the old hint instead of letting a stale transform reach clients.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ScanoutOutput {
    pub id: u64,
    pub transform: Transform,
    pub width: u32,
    pub height: u32,
}

/// Bounded per-output cache of feedback built at init/resume. Multi-output compositors need one
/// entry per output: a single slot would leave every output but the last one without a hint.
const MAX_PENDING_SCANOUTS: usize = 8;

#[derive(Debug)]
struct PendingScanouts {
    entries: HashMap<ScanoutOutput, (Arc<DmabufFeedback>, u64)>,
    clock: u64,
}

impl PendingScanouts {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn insert(&mut self, output: ScanoutOutput, feedback: Arc<DmabufFeedback>) {
        // Same output id with different geometry/transform is a stale generation of that output.
        self.entries
            .retain(|key, _| key.id != output.id || *key == output);
        self.clock = self.clock.wrapping_add(1);
        self.entries.insert(output, (feedback, self.clock));
        if self.len() > MAX_PENDING_SCANOUTS {
            let mut oldest: Vec<_> = self
                .entries
                .iter()
                .map(|(key, (_, used))| (*used, *key))
                .collect();
            oldest.sort_unstable_by_key(|(used, _)| *used);
            for (_, key) in oldest.into_iter().take(self.len() - MAX_PENDING_SCANOUTS) {
                self.entries.remove(&key);
            }
        }
    }

    fn get(&mut self, output: ScanoutOutput) -> Option<Arc<DmabufFeedback>> {
        self.clock = self.clock.wrapping_add(1);
        let used = self.clock;
        let entry = self.entries.get_mut(&output)?;
        entry.1 = used;
        Some(entry.0.clone())
    }

    fn remove(&mut self, output: ScanoutOutput) {
        self.entries.remove(&output);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }
}

#[derive(Debug)]
struct FeedbackState {
    /// Global slot: the default feedback, or the hint of the most recently installed output.
    default_snapshot: Option<Arc<DmabufFeedback>>,
    snapshot: Option<Arc<DmabufFeedback>>,
    primary_output: Option<ScanoutOutput>,
    hint_output: Option<ScanoutOutput>,
    pending_scanouts: PendingScanouts,
    holds: HashMap<ScanoutOutput, ScanoutHold>,
    /// Per-output slot keyed by connector id: the Scanout feedback that output advertises while its
    /// own hold is active. Connectors are few, so the map stays small without an explicit bound.
    output_slots: HashMap<u64, (ScanoutOutput, Arc<DmabufFeedback>)>,
    /// Output name (as the WM sees it on a surface's output) to connector id.
    output_names: HashMap<String, u64>,
}

impl FeedbackState {
    fn new() -> Self {
        Self {
            default_snapshot: None,
            snapshot: None,
            primary_output: None,
            hint_output: None,
            pending_scanouts: PendingScanouts::new(),
            holds: HashMap::new(),
            output_slots: HashMap::new(),
            output_names: HashMap::new(),
        }
    }

    /// Feedback for a surface shown on `output_name`. An unknown name gets the global slot. A known
    /// output gets its own slot, or the default when it has no active hint: another output's hint
    /// describes different planes.
    fn snapshot_for(&self, output_name: Option<&str>) -> Option<Arc<DmabufFeedback>> {
        let Some(id) = output_name.and_then(|name| self.output_names.get(name)) else {
            return self.snapshot.clone();
        };
        match self.output_slots.get(id) {
            Some((_, feedback)) => Some(feedback.clone()),
            None => self.default_snapshot.clone(),
        }
    }

    fn bind_output_name(&mut self, name: &str, output: ScanoutOutput) {
        self.output_names.insert(name.to_owned(), output.id);
    }

    fn disconnect_output_name(&mut self, name: &str) {
        let Some(id) = self.output_names.remove(name) else {
            return;
        };
        self.output_names.retain(|_, output_id| *output_id != id);
        if self.hint_output.is_some_and(|output| output.id == id) {
            self.clear_hint();
        }
        self.pending_scanouts
            .entries
            .retain(|output, _| output.id != id);
        self.holds.retain(|output, _| output.id != id);
        self.output_slots.remove(&id);
        if self.primary_output.is_some_and(|output| output.id == id) {
            self.primary_output = None;
        }
    }

    fn set_default(&mut self, feedback: DmabufFeedback) {
        let snapshot = Arc::new(feedback);
        self.default_snapshot = Some(snapshot.clone());
        self.snapshot = Some(snapshot);
        self.reset_scanout();
    }

    fn clear(&mut self) {
        self.default_snapshot = None;
        self.snapshot = None;
        self.reset_scanout();
    }

    fn reset_scanout(&mut self) {
        self.primary_output = None;
        self.hint_output = None;
        self.pending_scanouts.clear();
        self.holds.clear();
        self.output_slots.clear();
    }

    fn hold_active(&self, output: ScanoutOutput) -> bool {
        self.holds.get(&output).is_some_and(|hold| hold.active)
    }

    fn touch_hold(&mut self, output: ScanoutOutput, hold: ScanoutHold) {
        self.holds.insert(output, hold);
        if self.holds.len() <= MAX_HOLD_OUTPUTS {
            return;
        }
        // The announced hint's output is never evicted: losing its hold would silently drop the
        // hint.
        let hint = self.hint_output;
        let mut oldest: Vec<_> = self
            .holds
            .iter()
            .filter(|(key, _)| Some(**key) != hint)
            .map(|(key, hold)| (hold.last_seen, *key))
            .collect();
        oldest.sort_unstable_by_key(|(seen, _)| *seen);
        let excess = self.holds.len() - MAX_HOLD_OUTPUTS;
        for (_, key) in oldest.into_iter().take(excess) {
            self.holds.remove(&key);
        }
    }

    /// A modeset/rotation reuses the output id with new geometry/transform: its old hold must not
    /// survive. Other outputs keep theirs.
    fn clear_stale_holds(&mut self, output: ScanoutOutput) {
        self.holds
            .retain(|key, _| key.id != output.id || *key == output);
        self.output_slots
            .retain(|id, (key, _)| *id != output.id || *key == output);
    }

    /// Restores the default snapshot without discarding other outputs' cached feedback or holds.
    /// The next scanout run must re-engage for the full engage hold before the hint returns.
    fn clear_hint(&mut self) {
        self.snapshot = self.default_snapshot.clone();
        if let Some(output) = self.hint_output.take() {
            self.holds.remove(&output);
            self.output_slots.remove(&output.id);
            self.clear_stale_holds(output);
        }
    }

    /// A changed identity of the hinted connector (modeset, rotation) invalidates its hint. Other
    /// connectors keep their hints and holds, so switching the primary output no longer clears
    /// them.
    fn retire_stale_identity(&mut self, output: ScanoutOutput) {
        if self
            .hint_output
            .is_some_and(|hint| hint.id == output.id && hint != output)
        {
            self.clear_hint();
        }
        self.clear_stale_holds(output);
    }

    /// Withdraws `output`'s announced hint and slot. The global hint is cleared only when it
    /// belongs to this connector; a sibling output's hint is left alone.
    fn withdraw(&mut self, output: ScanoutOutput) {
        if self.hint_output.is_some_and(|hint| hint.id == output.id) {
            self.clear_hint();
        }
        self.output_slots.remove(&output.id);
    }

    fn note_scanout(&mut self, output: ScanoutOutput, now: Duration) {
        if self.primary_output != Some(output) {
            self.retire_stale_identity(output);
        }
        self.primary_output = Some(output);
        let mut hold = self.holds.get(&output).copied().unwrap_or_default();
        hold.sample(now, true);
        self.touch_hold(output, hold);
        self.install_pending(output);
    }

    fn note_composited(&mut self, output: ScanoutOutput, now: Duration) {
        // A changed identity (transform, geometry) for the hinted output id is a hard invalidation:
        // the advertised hint describes a stale output and must not wait for the drop hold.
        if self
            .hint_output
            .is_some_and(|hint| hint.id == output.id && hint != output)
        {
            self.clear_hint();
        }
        let mut hold = self.holds.get(&output).copied().unwrap_or_default();
        let edge = hold.sample(now, false);
        if edge == HoldEdge::Dropped {
            // Only this output's hint and slot are withdrawn; sibling outputs keep their holds.
            self.withdraw(output);
        }
        self.touch_hold(output, hold);
    }

    /// Installs `feedback` as `output`'s slot while its hold is active. The global slot follows
    /// only when `output` is the primary one; other outputs keep their own slot without displacing
    /// it.
    fn install(&mut self, output: ScanoutOutput, feedback: Arc<DmabufFeedback>) -> bool {
        if !self.hold_active(output) {
            return false;
        }
        self.output_slots
            .insert(output.id, (output, feedback.clone()));
        if self.primary_output == Some(output) {
            self.snapshot = Some(feedback);
            self.hint_output = Some(output);
        }
        true
    }

    fn install_pending(&mut self, output: ScanoutOutput) -> bool {
        match self.pending_scanouts.get(output) {
            Some(feedback) => self.install(output, feedback),
            None => false,
        }
    }

    /// Caches feedback built at init/resume. Init/resume have no frames yet, so installation is
    /// deferred to the frame path; a runtime reinstall with the bound already reached applies now.
    fn cache_scanout(&mut self, output: ScanoutOutput, feedback: Arc<DmabufFeedback>) -> bool {
        if self.primary_output != Some(output) {
            self.retire_stale_identity(output);
            self.holds.remove(&output);
        }
        self.primary_output = Some(output);
        self.pending_scanouts.insert(output, feedback);
        self.install_pending(output)
    }

    fn preferred_transform(&self) -> Transform {
        self.hint_output
            .map_or(Transform::Normal, |output| output.transform)
    }
}

static FEEDBACK_STATE: OnceLock<RwLock<FeedbackState>> = OnceLock::new();

fn with_feedback_state<R>(f: impl FnOnce(&FeedbackState) -> R) -> R {
    let state = FEEDBACK_STATE
        .get_or_init(|| RwLock::new(FeedbackState::new()))
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&state)
}

fn with_feedback_state_mut<R>(f: impl FnOnce(&mut FeedbackState) -> R) -> R {
    let mut state = FEEDBACK_STATE
        .get_or_init(|| RwLock::new(FeedbackState::new()))
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut state)
}

/// Time origin for the hold clock. Samples are offsets from it, so they are monotonic.
static HOLD_CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();

fn hold_clock_now() -> Duration {
    HOLD_CLOCK_ORIGIN.get_or_init(Instant::now).elapsed()
}

/// Records one frame where `output` was a scanout candidate. The preference is announced only after
/// `SCANOUT_ENGAGE_HOLD` of sustained scanout. A new output identity (geometry, transform or id)
/// drops the old hint immediately.
pub fn note_scanout_candidate(output: ScanoutOutput) {
    let now = hold_clock_now();
    with_feedback_state_mut(|state| state.note_scanout(output, now));
}

/// Records one composited frame. The announced hint is withdrawn only after `SCANOUT_DROP_HOLD` of
/// sustained composition on that output, so a short overlay never makes clients rebuild swapchains.
pub fn note_composited_frame(output: ScanoutOutput) {
    let now = hold_clock_now();
    with_feedback_state_mut(|state| state.note_composited(output, now));
}

/// Preferred buffer transform implied by the active scanout hint; `Normal` when no hint is active.
pub fn preferred_transform() -> Transform {
    with_feedback_state(FeedbackState::preferred_transform)
}

/// Caches a Scanout-preference snapshot built from the live renderer for `output`. Init/resume
/// have no frames yet, so `note_scanout_candidate` installs it once the engage hold is satisfied;
/// a later runtime call with the engage hold already satisfied installs it immediately. Returns whether it
/// was installed now; `false` leaves the default global snapshot in place. On error the previous
/// snapshot and cached hint stay unchanged. The import generation is untouched: the renderer is
/// unchanged, so cached textures remain valid.
pub fn install_scanout_feedback(
    renderer: &GlowRenderer,
    scanout_device: DevT,
    scanout_formats: Vec<Format>,
    output: ScanoutOutput,
) -> Result<bool, std::io::Error> {
    let Some(main) = main_device(renderer) else {
        with_feedback_state_mut(|state| {
            state.withdraw(output);
            state.pending_scanouts.remove(output);
        });
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no render node for scanout feedback",
        ));
    };
    let feedback = match scanout_feedback(
        main,
        renderer.dmabuf_formats().into_iter().collect(),
        scanout_device,
        scanout_formats,
    ) {
        Ok(feedback) => feedback,
        Err(error) => {
            // Never let a previously cached hint survive a failed reconfiguration.
            with_feedback_state_mut(|state| {
                state.withdraw(output);
                state.pending_scanouts.remove(output);
            });
            return Err(error);
        }
    };
    Ok(with_feedback_state_mut(|state| {
        state.cache_scanout(output, Arc::new(feedback))
    }))
}

/// Caches the offload Scanout snapshot (audit S3): clients allocate on `render_device` and the
/// output card gets a Scanout tranche limited to `plane_formats ∩ render_formats`. Same hold and
/// cache slot as `install_scanout_feedback`, so the caller must only use it once the offload pool
/// can import client buffers (`settle_pending_with_pool`). Errors leave the previous snapshot alone.
#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
pub fn install_offload_feedback(
    render_device: DevT,
    render_formats: Vec<Format>,
    output_device: DevT,
    plane_formats: &[Format],
    output: ScanoutOutput,
) -> Result<bool, std::io::Error> {
    let feedback =
        match offload_feedback(render_device, render_formats, output_device, plane_formats) {
            Ok(feedback) => feedback,
            Err(error) => {
                with_feedback_state_mut(|state| {
                    state.withdraw(output);
                    state.pending_scanouts.remove(output);
                });
                return Err(error);
            }
        };
    Ok(with_feedback_state_mut(|state| {
        state.cache_scanout(output, Arc::new(feedback))
    }))
}

/// Current feedback for per-surface preference updates: the default global snapshot from `init`/
/// `refresh_feedback`, or the time-held Scanout snapshot installed by the DRM owner. `None` before
/// `init` and after a failed init. `DmabufFeedback` is an `Arc`-backed immutable snapshot in
/// Smithay 0.7, so clones are cheap.
#[cfg_attr(not(test), allow(dead_code))]
pub fn current_feedback_snapshot() -> Option<Arc<DmabufFeedback>> {
    with_feedback_state(|state| state.snapshot.clone())
}

/// Feedback for a surface shown on the output called `output_name`: that output's own Scanout slot,
/// or its default when it has no hint. `None` name, or a name never bound, gives the global slot.
pub fn current_feedback_snapshot_for(output_name: Option<&str>) -> Option<Arc<DmabufFeedback>> {
    with_feedback_state(|state| state.snapshot_for(output_name))
}

/// Records which connector backs the output called `output_name`, so surfaces shown on it resolve
/// to that connector's slot. Called by the DRM owner whenever it builds or refreshes an output.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn bind_output_name(output_name: &str, output: ScanoutOutput) {
    with_feedback_state_mut(|state| state.bind_output_name(output_name, output));
}

/// Drops the name binding and all cached feedback state for a disconnected output.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn disconnect_output_name(output_name: &str) {
    with_feedback_state_mut(|state| state.disconnect_output_name(output_name));
}

fn store_feedback_snapshot(feedback: DmabufFeedback) {
    with_feedback_state_mut(|state| state.set_default(feedback));
}

fn clear_feedback_snapshot() {
    with_feedback_state_mut(FeedbackState::clear);
}

/// The `dev_t` clients must use as the feedback's main device: the render node behind the
/// renderer's EGL display. `None` when the display has no render node (software rasterizers).
fn main_device(renderer: &GlowRenderer) -> Option<DevT> {
    let device = EGLDevice::device_for_display(renderer.egl_context().display()).ok()?;
    let path = device.render_device_path().ok()?;
    std::fs::metadata(path).ok().map(|metadata| metadata.rdev())
}

/// Binds the renderer's EGL display to the compositor's `wl_display` and creates the dmabuf global
/// when the renderer can import what it advertises. Each unsupported step is logged once, and the
/// compositor keeps running on `wl_shm` for everything that cannot be offered.
pub fn init(state: &mut State, renderer: &mut GlowRenderer) {
    init_with_render_node(state, renderer, None);
}

/// `init` with an optional second render node advertised as a `Sampling` tranche. `None` is the
/// single-GPU feedback, unchanged. The render node's formats come from its own renderer.
pub fn init_with_render_node(
    state: &mut State,
    renderer: &mut GlowRenderer,
    render_node: Option<(DevT, Vec<Format>)>,
) {
    invalidate_cache();
    clear_feedback_snapshot();
    if let Err(error) = renderer.bind_wl_display(&state.display) {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: dmabuf egl bind unavailable ({error}); EGL clients fall back to wl_shm"
        );
    }
    let formats = filter_formats(renderer.dmabuf_formats());
    let Some(device) = main_device(renderer) else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: dmabuf global skipped: renderer has no render node"
        );
        return;
    };
    if formats.is_empty() {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: dmabuf global skipped: renderer imports no RGB formats"
        );
        return;
    }
    let count = formats.len();
    match default_feedback_with_render_node(device, formats, render_node) {
        Ok(feedback) => {
            store_feedback_snapshot(feedback.clone());
            let global = state
                .dmabuf_state
                .create_global_with_default_feedback::<State>(&state.display, &feedback);
            state.dmabuf_global = Some(global);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: dmabuf global zwp_linux_dmabuf_v1 formats={count}"
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: dmabuf feedback unavailable ({error}); no dmabuf global"
            );
        }
    }
}

/// Re-derives the default feedback of the global `init` created, after a renderer rebuild replaced
/// the device and formats. Clients keep the same global; only its main device and formats change.
/// Cached textures belong to the old renderer, so they are dropped before the new feedback is sent.
/// The snapshot is cleared on every refresh; a renderer with no usable formats or render node leaves
/// the global feedback in place and logs, but offers no snapshot for per-surface updates.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn refresh_feedback(state: &mut State, renderer: &GlowRenderer) {
    refresh_feedback_with_render_node(state, renderer, None);
}

/// `refresh_feedback` with the optional render-node tranche of `init_with_render_node`.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn refresh_feedback_with_render_node(
    state: &mut State,
    renderer: &GlowRenderer,
    render_node: Option<(DevT, Vec<Format>)>,
) {
    invalidate_cache();
    clear_feedback_snapshot();
    let Some(global) = state.dmabuf_global.as_ref() else {
        return;
    };
    let formats = filter_formats(renderer.dmabuf_formats());
    let Some(device) = main_device(renderer) else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: dmabuf feedback refresh skipped: renderer has no render node"
        );
        return;
    };
    if formats.is_empty() {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: dmabuf feedback refresh skipped: renderer imports no RGB formats"
        );
        return;
    }
    match default_feedback_with_render_node(device, formats, render_node) {
        Ok(feedback) => {
            store_feedback_snapshot(feedback.clone());
            state.dmabuf_state.set_default_feedback(global, &feedback);
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: dmabuf feedback refresh failed ({error}); keeping previous feedback"
            );
        }
    }
}

/// Answers an import that could not be tested now (render gate closed, queue full). The buffer
/// is accepted and imported when first drawn. Refusing it would be fatal for a `create_immed`
/// client: `XWayland` died that way on a lid open and took the whole session with it.
pub fn accept_untested<D>(notifier: ImportNotifier)
where
    D: Dispatch<ZwpLinuxBufferParamsV1, DmabufParamsData>
        + Dispatch<WlBuffer, Dmabuf>
        + BufferHandler
        + DmabufHandler
        + 'static,
{
    let _ = notifier.successful::<D>();
}

/// Answers an import the renderer refused. Only `create` may be told so; a `create_immed`
/// buffer stays accepted and its surface is skipped at draw time.
pub fn reject_import<D>(notifier: ImportNotifier)
where
    D: Dispatch<ZwpLinuxBufferParamsV1, DmabufParamsData>
        + Dispatch<WlBuffer, Dmabuf>
        + BufferHandler
        + DmabufHandler
        + 'static,
{
    if notifier.is_immediate() {
        accept_untested::<D>(notifier);
    } else {
        notifier.failed();
    }
}

/// Answers one client import: a successful import tells the client the buffer is usable, and a
/// failed one rejects it. Imports are shared by file identity, layout, format, modifier, device and
/// generation; the cached entry holds only a weak `Dmabuf`, so the client's release ordering and
/// Smithay's buffer lifetime are unchanged.
pub fn settle_import(renderer: &mut GlowRenderer, dmabuf: &Dmabuf, notifier: ImportNotifier) {
    let device = main_device(renderer);
    // One lock covers the generation and its per-device caches, so an invalidate on another
    // thread cannot leave a texture cached under a fenced generation.
    let (key, cached) = {
        let mut state = lock_import_state();
        let key = device.and_then(|device| BufferKey::new(dmabuf, device, state.epoch));
        let cached = key
            .as_ref()
            .and_then(|key| state.cache_for(key.device).get(key));
        (key, cached)
    };
    if cached.is_some() {
        {
            let mut state = lock_import_state();
            state.hits = state.hits.wrapping_add(1);
        }
        let _ = notifier.successful::<State>();
        return;
    }
    {
        let mut state = lock_import_state();
        state.misses = state.misses.wrapping_add(1);
        #[cfg(feature = "drm")]
        if device.is_some_and(|device| is_cross_device(buffer_device(dmabuf), device)) {
            state.cross_gpu = state.cross_gpu.wrapping_add(1);
        }
    }
    match renderer.import_dmabuf(dmabuf, None) {
        Ok(texture) => {
            if let Some(key) = key {
                let mut state = lock_import_state();
                // A renderer rebuild during import fenced this generation; discard the texture.
                if state.epoch == key.generation {
                    state
                        .cache_for(key.device)
                        .insert(key, texture, dmabuf.weak());
                }
            }
            let _ = notifier.successful::<State>();
        }
        Err(error) => {
            // Runs once per client buffer commit: a client resubmitting one bad buffer prints
            // once per distinct message, not once per commit.
            static IMPORT_REJECTED: std::sync::Mutex<flamewm_api::repeat_log::RepeatLog> =
                std::sync::Mutex::new(flamewm_api::repeat_log::RepeatLog::new());
            let text = error.to_string();
            let fresh = IMPORT_REJECTED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_emit(&text);
            if fresh {
                flamewm_api::diag_eprintln!("flamewm-wayland: dmabuf import rejected: {text}");
            }
            reject_import::<State>(notifier);
        }
    }
}

/// The KMS render node and its DRM modifier vendor (`modifier >> 56`). Set only when direct scanout
/// is opted in: unset, every client dmabuf stays node-less.
#[cfg(feature = "drm")]
static SCANOUT_DEVICE: OnceLock<(DrmNode, u64)> = OnceLock::new();

/// DRM modifier vendor of a PCI vendor id as sysfs prints it (`drm_fourcc.h` `DRM_FORMAT_MOD_VENDOR_*`).
#[cfg(feature = "drm")]
fn modifier_vendor(pci_vendor: &str) -> Option<u64> {
    match pci_vendor.trim() {
        "0x8086" => Some(1),
        "0x1002" => Some(2),
        "0x10de" => Some(3),
        _ => None,
    }
}

/// The node the framebuffer exporter accepts client buffers from, for the KMS device `device_id`.
///
/// Smithay's exporter only scans out a dmabuf whose node equals its import node, and smithay never
/// sets a node on a `linux-dmabuf` buffer, so without this no dmabuf client is ever scanned out.
/// The protocol does not name the allocating device, so a buffer is attributed to the KMS device by
/// its tiling vendor alone. `None` (composite) when that is ambiguous: an unknown vendor, or a second
/// GPU of the same vendor.
#[cfg(feature = "drm")]
pub fn scanout_node_for(device_id: DevT) -> Option<DrmNode> {
    let node = DrmNode::from_dev_id(device_id).ok()?;
    let render = node.node_with_type(NodeType::Render)?.ok()?;
    let read = |path: String| std::fs::read_to_string(path).ok();
    let vendor = modifier_vendor(&read(format!(
        "/sys/dev/char/{}:{}/device/vendor",
        render.major(),
        render.minor()
    ))?)?;
    let same_vendor = std::fs::read_dir("/sys/class/drm")
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("renderD"))
        .filter_map(|name| read(format!("/sys/class/drm/{name}/device/vendor")))
        .filter(|id| modifier_vendor(id) == Some(vendor))
        .count();
    if same_vendor != 1 {
        return None;
    }
    SCANOUT_DEVICE.get_or_init(|| (render, vendor));
    Some(render)
}

/// Names the KMS device on a buffer tiled by its vendor, so the exporter accepts it. Linear and
/// implicit-modifier buffers name no vendor and stay composited, as do other GPUs' buffers. Call only
/// after the import: the import's cross-device test reads the node.
#[cfg(feature = "drm")]
fn tag_scanout_node(dmabuf: &Dmabuf) {
    if let Some(&(node, vendor)) = SCANOUT_DEVICE.get()
        && u64::from(dmabuf.format().modifier) >> 56 == vendor
    {
        dmabuf.set_node(node);
    }
}

/// Settles the imports queued while no renderer was reachable from `State` (native backend).
#[allow(dead_code)] // Retained for the native-backend settle path; no caller in this build.
pub fn settle_pending(state: &mut State, renderer: &mut GlowRenderer) {
    for (dmabuf, notifier) in std::mem::take(&mut state.pending_dmabufs) {
        settle_import(renderer, &dmabuf, notifier);
        #[cfg(feature = "drm")]
        tag_scanout_node(&dmabuf);
    }
}

/// The render node a client buffer lives on, when the buffer says so (`drm` only).
#[cfg(feature = "drm")]
fn buffer_device(dmabuf: &Dmabuf) -> Option<DevT> {
    dmabuf.node().map(|node| node.dev_id())
}

/// True when a client buffer sits on a different device than `main`, so a single-GPU import
/// cannot be trusted to succeed. An unknown device is not counted as cross-device.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn is_cross_device(buffer_device: Option<DevT>, main: DevT) -> bool {
    buffer_device.is_some_and(|device| device != main)
}

/// Imports a client buffer that lives on another GPU through the pool's `MultiRenderer`, before
/// the Glow path is tried. `Ok` means the client was answered (success or cache hit). `Err` hands
/// the notifier back untouched so the caller can fall back to `settle_import`.
#[cfg(feature = "multi-gpu")]
#[allow(dead_code)]
// wired by the drm/mod.rs hook, see docs/VENDOR_FUSION_MULTIGPU_HOOKS.md
// The notifier is returned intact to the caller on failure, so its size is deliberate.
#[allow(clippy::result_large_err)]
pub fn settle_cross_gpu(
    renderer: &mut crate::render::multi_gpu::OutputRenderer<'_>,
    dmabuf: &Dmabuf,
    notifier: ImportNotifier,
    main: DevT,
    copy: Fourcc,
) -> Result<(), ImportNotifier> {
    let (key, cached) = {
        let mut state = lock_import_state();
        let key = BufferKey::new(dmabuf, main, state.epoch).map(|mut key| {
            key.copy = Some(copy);
            key
        });
        let cached = key
            .as_ref()
            .and_then(|key| state.multi_cache_for(key.device).get(key));
        (key, cached)
    };
    if cached.is_some() {
        let _ = notifier.successful::<State>();
        return Ok(());
    }
    match crate::render::multi_gpu::GpuPool::import_dmabuf(renderer, dmabuf) {
        Ok(texture) => {
            if let Some(key) = key {
                let mut state = lock_import_state();
                // A renderer rebuild during the import fenced this generation: drop the texture.
                if state.epoch == key.generation {
                    state
                        .multi_cache_for(key.device)
                        .insert(key, texture, dmabuf.weak());
                }
            }
            let _ = notifier.successful::<State>();
            Ok(())
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: cross-gpu dmabuf import failed, trying glow: {error}"
            );
            Err(notifier)
        }
    }
}

/// Settles the pending queue with the cross-GPU path in front of the Glow path. `pool` is `None`
/// on a single-GPU seat, which makes this exactly `settle_pending`. Returns how many cross-GPU
/// imports failed. The count is for diagnostics only: a failed cross-GPU import falls back to Glow
/// and does not invalidate the pool; only failed offload frames feed `RebuildBackoff`.
#[cfg(feature = "multi-gpu")]
#[allow(dead_code)] // wired by the drm/mod.rs hook, see docs/VENDOR_FUSION_MULTIGPU_HOOKS.md
pub fn settle_pending_with_pool(
    state: &mut State,
    renderer: &mut GlowRenderer,
    mut pool: Option<&mut crate::render::multi_gpu::OutputRenderer<'_>>,
    copy: Fourcc,
) -> u32 {
    let main = main_device(renderer);
    let mut cross_failures = 0u32;
    for (dmabuf, notifier) in std::mem::take(&mut state.pending_dmabufs) {
        let notifier = match (main, pool.as_deref_mut()) {
            (Some(main), Some(multi)) if is_cross_device(buffer_device(&dmabuf), main) => {
                match settle_cross_gpu(multi, &dmabuf, notifier, main, copy) {
                    Ok(()) => continue,
                    Err(notifier) => {
                        cross_failures = cross_failures.saturating_add(1);
                        notifier
                    }
                }
            }
            _ => notifier,
        };
        settle_import(renderer, &dmabuf, notifier);
        tag_scanout_node(&dmabuf);
    }
    cross_failures
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod surface_feedback_seen_tests;

#[cfg(test)]
mod reject_tests;
