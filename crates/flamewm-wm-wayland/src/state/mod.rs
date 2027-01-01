//! Compositor state: protocol globals, the window model and the glue that keeps smithay
//! toplevels in step with the pure `model::WindowModel`.

pub(crate) mod app_display;
#[cfg(test)]
mod bench_surface;
pub(crate) mod component_reload;
mod focus;
mod frame_pacing;
#[cfg(test)]
pub(crate) use frame_pacing::plan_frame;
mod layout;
mod spring;
pub(crate) mod transition;
mod windows;
#[cfg(feature = "drm")]
pub(crate) use frame_pacing::scene_owed_to_output;
#[cfg(feature = "drm")]
pub(crate) use frame_pacing::{
    FlipFifo, FrameDecision, GpuProbe, OutputFrames, RenderTimeJournal, SceneBuild, SyncWait,
    VblankDisposition, VblankSubmission, apply_vblank, callback_before_wait_due,
    callback_before_wait_enabled, next_generation, pick_gpu, plan_frame_not_before,
    retry_owed_not_before, scan_failed, scene_build, sync_wait_budget,
    sync_wait_decision_with_budget, timer_generation_matches,
};
pub(crate) use frame_pacing::{NestedFrame, nested_frame};
#[cfg(all(feature = "drm", test))]
pub(crate) use frame_pacing::{SYNC_WAIT_BUDGET, present_not_before};
mod outputs;
mod process;
mod redraw;
pub(crate) use redraw::{
    CommitDamage, Invalidation, InvalidationKind, InvalidationReason, InvalidationTarget,
    SceneDamage, SceneRect, note_commit_damage, scoped_window_rect, take_commit_damage,
};
mod resize_pacing;

/// The facts `ext-foreign-toplevel-list` may show for a window: blank while the session is locked,
/// so a same-session client cannot read titles or app ids off the lock screen.
pub(crate) fn foreign_facts_visible(
    locked: bool,
    real: &ToplevelFacts,
) -> std::borrow::Cow<'_, ToplevelFacts> {
    if locked {
        std::borrow::Cow::Owned(ToplevelFacts::default())
    } else {
        std::borrow::Cow::Borrowed(real)
    }
}

/// Sends the fields of the visible facts that differ from what the client last saw, then one `done`.
fn push_foreign_facts(
    handle: &ForeignToplevelHandle,
    sent: &mut ToplevelFacts,
    real: &ToplevelFacts,
    locked: bool,
) {
    let shown = foreign_facts_visible(locked, real);
    let delta = diff_toplevel_facts(sent, &shown);
    if delta.is_empty() {
        return;
    }
    if delta.title {
        handle.send_title(&shown.title);
    }
    if delta.app_id {
        handle.send_app_id(&shown.app_id);
    }
    handle.send_done();
    // Reuses the last-sent String buffers; `shown` only clones `real` here, after a real change.
    sent.clone_from(&*shown);
}

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Minimum spacing between nested-window paints (about one 60 Hz vblank).
const WINIT_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Bounded wait for an unresponsive Wayland client to acknowledge a geometry configure.
///
/// Mirrors Sway's transaction timer (`transaction.c:874-904` sets it, `:775-793` recovers): the
/// compositor never waits forever, and the old buffer stays valid until the ack or the deadline.
pub(crate) const GEOMETRY_ACK_TIMEOUT: Duration = Duration::from_millis(150);

/// Maximum number of cached surface-to-window answers. A client can create surfaces freely; the
/// cache drops everything once full instead of growing without bound.
const SURFACE_WINDOW_CACHE_MAX: usize = 256;

/// Maximum number of client objects queued for one paint. A client can issue dmabuf imports or
/// screencopy copies faster than the compositor paints; the bound stops either queue growing
/// without limit.
const MAX_PENDING_PAINT_ITEMS: usize = 8;
/// Key repeat `(delay_ms, rate)` used when the settings do not set it: KDE Plasma's defaults.
pub(crate) const DEFAULT_KEYBOARD_REPEAT: (u16, u16) = (
    flamewm_api::settings::DEFAULT_KEYBOARD_REPEAT_DELAY_MS,
    flamewm_api::settings::DEFAULT_KEYBOARD_REPEAT_RATE,
);

/// True when another item may be queued before the paint bound is reached.
pub(crate) fn has_paint_queue_room(len: usize) -> bool {
    len < MAX_PENDING_PAINT_ITEMS
}

/// One cached answer to "which managed window owns this surface" (`None` means no managed window).
/// The model revision and managed-window count make map, unmap, destroy and visibility changes
/// invalidate it without a callback. An X11 window that has not associated its `wl_surface` yet
/// makes the answer provisional: association can give an already-cached surface an owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CachedSurfaceWindow {
    window: Option<WindowId>,
    model_revision: u64,
    managed_count: usize,
    pending_associations: usize,
}

impl CachedSurfaceWindow {
    fn valid_for(&self, model_revision: u64, managed_count: usize) -> bool {
        self.model_revision == model_revision
            && self.managed_count == managed_count
            && self.pending_associations == 0
    }
}

/// A cache answer: `Hit(None)` is a known unmanaged surface, `Hit(Some(id))` a managed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceWindowLookup {
    Hit(Option<WindowId>),
    Miss,
}

/// Bounded `WlSurface` object id -> window lookup. Generic over the key so the validity and bound
/// rules can be unit-tested without creating Wayland objects.
struct SurfaceWindowCache<K = ObjectId> {
    entries: HashMap<K, CachedSurfaceWindow>,
}

impl<K: std::hash::Hash + Eq> Default for SurfaceWindowCache<K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<K: std::hash::Hash + Eq> SurfaceWindowCache<K> {
    fn get(&self, key: &K, model_revision: u64, managed_count: usize) -> SurfaceWindowLookup {
        self.entries
            .get(key)
            .filter(|entry| entry.valid_for(model_revision, managed_count))
            .map_or(SurfaceWindowLookup::Miss, |entry| {
                SurfaceWindowLookup::Hit(entry.window)
            })
    }

    fn insert(&mut self, key: K, entry: CachedSurfaceWindow) {
        if self.entries.len() >= SURFACE_WINDOW_CACHE_MAX {
            self.entries.clear();
        }
        self.entries.insert(key, entry);
    }

    fn invalidate(&mut self, key: &K) {
        self.entries.remove(key);
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    fn clear(&mut self) {
        self.entries.clear();
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The configure values `FlameWM` derives from one model geometry update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GeometryKey {
    size: (i32, i32),
    activated: bool,
    maximized: bool,
    fullscreen: bool,
    client_side: bool,
}

impl GeometryKey {
    fn new(
        size: (i32, i32),
        activated: bool,
        maximized: bool,
        fullscreen: bool,
        client_side: bool,
    ) -> Self {
        Self {
            size,
            activated,
            maximized,
            fullscreen,
            client_side,
        }
    }
}

/// One supersedable geometry configure, with a bounded recovery deadline.
///
/// The last sent key suppresses identical configure round trips; a newer key replaces the waiting
/// one instead of queueing a second transaction. No client resource is owned here, so a late ack or
/// a destroyed surface cannot revive an old transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GeometryTransaction {
    sent_id: Option<WindowId>,
    sent_key: Option<GeometryKey>,
    waiting_id: Option<WindowId>,
    serial: Option<u32>,
    since: Option<Instant>,
}

impl GeometryTransaction {
    /// True when this exact geometry was already sent to this window.
    pub(crate) fn is_duplicate(&self, id: WindowId, key: GeometryKey) -> bool {
        self.sent_id == Some(id) && self.sent_key == Some(key)
    }

    /// True while a configure is waiting for an ack or the recovery deadline.
    pub(crate) fn is_waiting(&self) -> bool {
        self.waiting_id.is_some()
    }

    pub(crate) fn waiting_id(&self) -> Option<WindowId> {
        self.waiting_id
    }

    fn waiting_serial(&self) -> Option<u32> {
        self.serial
    }

    /// Records a sent configure as the one outstanding transaction.
    pub(crate) fn begin(&mut self, id: WindowId, key: GeometryKey, serial: u32, now: Instant) {
        self.sent_id = Some(id);
        self.sent_key = Some(key);
        self.waiting_id = Some(id);
        self.serial = Some(serial);
        self.since = Some(now);
    }

    /// Records a state Smithay found already current, so no configure was sent.
    pub(crate) fn note_current(&mut self, id: WindowId, key: GeometryKey) {
        self.sent_id = Some(id);
        self.sent_key = Some(key);
    }

    pub(crate) fn expired(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|at| now.saturating_duration_since(at) >= GEOMETRY_ACK_TIMEOUT)
    }

    /// Time left before this configure's own deadline; `None` once it has elapsed or none is outstanding.
    pub(crate) fn remaining(&self, now: Instant) -> Option<Duration> {
        self.since
            .map(|at| (at + GEOMETRY_ACK_TIMEOUT).saturating_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    /// Completes the transaction, whether the client acked or the deadline elapsed.
    pub(crate) fn finish(&mut self) {
        self.waiting_id = None;
        self.serial = None;
        self.since = None;
    }

    /// Drops all record of a destroyed window, including a still-waiting configure.
    pub(crate) fn forget(&mut self, id: WindowId) {
        if self.waiting_id == Some(id) {
            self.finish();
        }
        if self.sent_id == Some(id) {
            self.sent_id = None;
            self.sent_key = None;
        }
    }
}

/// Longest a relative report may wait in the batch, in libinput milliseconds. A slow paint or a
/// deferred flip must not hold game motion for a whole frame, so a dispatch that finds the batch
/// this old sends it first.
pub(crate) const RELATIVE_MAX_AGE_MS: u32 = 4;

/// Sums high-rate relative reports (1000 to 8000 Hz mice) between two flushes. Summing is exact for
/// device counts, so a batch carries the same total delta and unaccelerated delta as its reports
/// one by one; only the number of `relative_motion` sends shrinks. The time is the newest report's.
///
/// The batch also remembers the surface it was collected for (`target`). A report for a different
/// surface, or one that arrives after `RELATIVE_MAX_AGE_MS`, must flush the batch first, so motion
/// keeps its order against focus changes and is never sent to a surface it was not meant for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RelativeCoalescer<T> {
    delta: (f64, f64),
    unaccel: (f64, f64),
    time: u32,
    first_time: u32,
    pending: bool,
    target: Option<T>,
    /// Bumped by every `take`; an age timer of an earlier batch sees the change and does nothing.
    generation: u32,
}

/// One flushed batch: the summed delta, the summed unaccelerated delta, the newest time and the
/// surface the batch was collected for.
pub(crate) type RelativeBatch<T> = ((f64, f64), (f64, f64), u32, Option<T>);

impl<T> Default for RelativeCoalescer<T> {
    fn default() -> Self {
        Self {
            delta: (0.0, 0.0),
            unaccel: (0.0, 0.0),
            time: 0,
            first_time: 0,
            pending: false,
            target: None,
            generation: 0,
        }
    }
}

impl<T: PartialEq> RelativeCoalescer<T> {
    /// Whether a report for `target` at `time` must flush the pending batch before it joins: the
    /// batch is for another surface, or it has waited `RELATIVE_MAX_AGE_MS` already. `false` when
    /// nothing is pending.
    pub(crate) fn must_send_before(&self, target: Option<&T>, time: u32) -> bool {
        self.pending
            && (self.target.as_ref() != target
                || time.wrapping_sub(self.first_time) >= RELATIVE_MAX_AGE_MS)
    }
}

impl<T> RelativeCoalescer<T> {
    /// Whether reports are waiting for the next flush.
    pub(crate) fn is_pending(&self) -> bool {
        self.pending
    }

    /// The current batch generation. A timer captures it when armed and does nothing once it differs.
    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }

    /// Adds one device report to the pending batch. The first report fixes the batch's target and
    /// start time; callers flush first when `must_send_before` says so.
    pub(crate) fn push(
        &mut self,
        delta: (f64, f64),
        unaccel: (f64, f64),
        time: u32,
        target: Option<T>,
    ) {
        if !self.pending {
            self.first_time = time;
            self.target = target;
        }
        self.delta.0 += delta.0;
        self.delta.1 += delta.1;
        self.unaccel.0 += unaccel.0;
        self.unaccel.1 += unaccel.1;
        self.time = time;
        self.pending = true;
    }

    /// Takes the pending batch, leaving the coalescer empty. `None` when nothing arrived since the
    /// last take, so an idle flush sends nothing.
    pub(crate) fn take(&mut self) -> Option<RelativeBatch<T>> {
        if !self.pending {
            return None;
        }
        let batch = (self.delta, self.unaccel, self.time, self.target.take());
        // The generation advances, so the age timer of this batch fires as a no-op after a flush.
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
        Some(batch)
    }
}

/// Whether a geometry request is answered without a configure. Only a plain re-apply of an
/// unchanged, already-sent geometry may skip it; a request (`force`) always gets its own configure,
/// because a client that asked for fullscreen waits for one.
pub(crate) fn geometry_configure_skipped(force: bool, has_pending: bool, duplicate: bool) -> bool {
    !force && !has_pending && duplicate
}

/// Whether the geometry deadline must send a queued size itself. `settle_geometry_transaction` only
/// requests a repaint, and the paint path is the only other flush, so a deadline that finds a
/// newer size queued and nothing dirty would strand it until the next input. Only a settled
/// transaction (`done`) with a queued size (`pending`) flushes; a configure still owed its ack keeps
/// holding, so an unacked deadline cannot bypass the hold.
pub(crate) fn needs_flush_after_deadline(pending: bool, done: bool) -> bool {
    pending && done
}

use flamewm_platform::shortcuts::ShortcutRegistry;
use flamewm_window_core::dock_reserve::{self, ReserveEdge};
use flamewm_wm_wayland::protocols::toplevel::{ToplevelFacts, diff as diff_toplevel_facts};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::winit::WinitGraphicsBackend;
use smithay::desktop::{PopupKind, PopupManager, layer_map_for_output};
use smithay::input::pointer::{CursorIcon, CursorImageStatus};
use smithay::input::{Seat, SeatState};
use smithay::output::{Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::Ping;
use smithay::reexports::calloop::{
    Interest, LoopHandle, LoopSignal, Mode as CalloopMode, PostAction,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::{
    Client, DisplayHandle, Resource, backend::ObjectId, protocol::wl_surface::WlSurface,
};
use smithay::utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER, Serial, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState, ImportNotifier};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::shell::wlr_layer::LayerSurfaceData;
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::ShmState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Surface, X11Wm};

use crate::model::{
    Hit, Managed, Mode, MovePlacement, Rect, ResizeEdge, Shortcuts, WindowId, WindowModel,
};
use crate::xwayland::{Props, Unmanaged};

/// Per-client data required by `CompositorState`.
#[derive(Default)]
pub struct ClientState {
    pub compositor: CompositorClientState,
    /// How the client arrived: main socket (`Unsandboxed`) or a security-context listener.
    pub kind: flamewm_wm_wayland::protocols::security_context::ClientKind,
}

impl smithay::reexports::wayland_server::backend::ClientData for ClientState {
    fn disconnected(
        &self,
        _client_id: smithay::reexports::wayland_server::backend::ClientId,
        _reason: smithay::reexports::wayland_server::backend::DisconnectReason,
    ) {
        crate::idle_notify::client_gone();
    }
}

/// Pointer-driven interactive operation in progress.
#[derive(Clone, Copy, Debug)]
pub enum Grab {
    Move {
        id: WindowId,
        pointer: (f64, f64),
        start: Rect,
        start_mode: Mode,
        restore: Rect,
        anchor_num: i32,
        anchor_den: i32,
        anchor_y: i32,
        titlebar: bool,
        client_owned: bool,
        /// Placement at the press, restored when the move ends as a click.
        placement: MovePlacement,
        /// Set once the pointer passed the activation threshold; sticks for the rest of the grab.
        activated: bool,
    },
    Resize {
        id: WindowId,
        pointer: (f64, f64),
        start: Rect,
        edge: ResizeEdge,
        client_owned: bool,
    },
}

impl Grab {
    /// True when the client asked for the drag (`xdg_toplevel.move`/`resize_request`): it saw the
    /// press, so it must see the release. A compositor grab swallowed the press and both.
    pub const fn client_owned(self) -> bool {
        match self {
            Self::Move { client_owned, .. } | Self::Resize { client_owned, .. } => client_owned,
        }
    }

    /// Records that this move activated. A no-op for resizes.
    pub fn mark_activated(&mut self) {
        if let Self::Move { activated, .. } = self {
            *activated = true;
        }
    }

    pub fn move_window(
        id: WindowId,
        pointer: (f64, f64),
        managed: &Managed,
        titlebar: bool,
        client_owned: bool,
    ) -> Self {
        let frame = managed.frame();
        let anchor_num = (pointer.0.round() as i32)
            .saturating_sub(frame.x)
            .clamp(0, frame.w.max(0));
        // Offset of the pointer inside the frame. A drawn titlebar holds it to the band, so the grab
        // stays on the titlebar. Without one the frame is the client: the offset keeps the pointer's
        // height fraction, as `anchor_num` keeps its width fraction, so the restored window stays
        // under the pointer at any height.
        let offset_y = (pointer.1.round() as i32)
            .saturating_sub(frame.y)
            .clamp(0, frame.h.max(0));
        let anchor_y = if managed.band_drawn() {
            offset_y.min(crate::model::TITLEBAR_HEIGHT)
        } else {
            let fraction = f64::from(offset_y) / f64::from(frame.h.max(1));
            (fraction * f64::from(managed.restore.h.max(0))).round() as i32
        };
        Self::Move {
            id,
            pointer,
            start: managed.rect,
            start_mode: managed.mode,
            restore: managed.restore,
            anchor_num,
            anchor_den: frame.w.max(1),
            anchor_y,
            titlebar,
            client_owned,
            placement: MovePlacement {
                rect: managed.rect,
                mode: managed.mode,
                restore: managed.restore,
                maximize_restore_mode: managed.maximize_restore_mode,
                maximize_restore_rect: managed.maximize_restore_rect,
            },
            activated: false,
        }
    }
}

/// Inputs of the last pointer-focus resolve under a stationary cursor. `surfaces` is bumped on every
/// surface map or unmap (`handlers::commit`); the model revision covers windows. `resolved` is the
/// pair that was current when focus was last re-resolved, so an unchanged pair costs one compare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusRevision {
    pub surfaces: u64,
    pub resolved: (u64, u64),
}

/// A program the compositor started and still tracks. Kept until it exits so that its exit status
/// can be logged under the program's name, and its startup feedback withdrawn when it failed.
pub struct LiveChild {
    pub child: Child,
    pub program: String,
    pub startup_id: Option<String>,
    pub started: Instant,
    /// For a GUI launch: the adopted-window count read just before the spawn. A clean exit with no
    /// window opened after it is a launch that failed as far as the user can tell.
    pub window_baseline: Option<u64>,
}

pub struct State {
    pub display: DisplayHandle,
    pub loop_signal: LoopSignal,
    pub socket_name: String,
    pub compositor: CompositorState,
    /// `ext-session-lock-v1` global state; `Some` after `init_session_lock`.
    pub session_lock: Option<smithay::wayland::session_lock::SessionLockManagerState>,
    /// The surfaces a locking client drew, one per output, while the session is locked.
    pub locked_outputs: Vec<crate::session_lock::LockedOutput>,
    /// Which outputs of the layout a live lock surface covers while the session is locked.
    pub lock_cover: crate::lock_cover::LockCover,
    /// True from a lock request until unlock. It outlives the locker: a locker that dies leaves
    /// the output blank and the keyboard unfocused, never the desktop.
    pub session_locked: bool,
    /// A lock request whose `locked` answer waits for the cover frame to reach every output. See
    /// [`crate::session_lock::PendingLock`].
    pub pending_lock: Option<crate::session_lock::PendingLock>,
    /// Every output has presented a covered frame since the current lock request. Set once and
    /// cleared by the next request; read through [`State::lock_frame_presented`].
    pub lock_cover_presented: bool,
    /// The pointer gesture that is open (swipe, pinch or hold), if any. Orphan updates and ends
    /// are dropped against it. Not a bool: `input/gestures.rs` calls `begin`, `updates` and `end`.
    pub(crate) gesture_open: crate::input::gestures::GestureOpen,
    /// A captured-cursor owner changed inside smithay's pointer dispatch (`cursor_image` fires
    /// while `PointerHandle` holds its inner mutex). The capture re-sync must not re-enter the
    /// pointer from that callback: it locks the same mutex and deadlocks the main thread (the
    /// watchdog caught exactly that, `futex_do_wait`). The request defers it to `drain_capture_resync`.
    /// `Some(gen)` carries the capture-owner generation it was queued under; a drain under a newer
    /// generation drops it instead of re-applying an owner that has since changed.
    pub capture_resync_pending: Option<u64>,
    /// True while the Alt+Tab switcher is open. Pointer capture and constraints on managed windows
    /// are off meanwhile (`input::capture`); set on open, cleared on close and on lock.
    pub switcher_active: bool,
    /// `zwlr_screencopy` copies waiting for the next render's readback.
    pub screencopy_pending: Vec<crate::screencopy::PendingCopy>,
    pub xdg_shell: XdgShellState,
    pub layer_shell: WlrLayerShellState,
    pub shm: ShmState,
    /// `zwp_linux_dmabuf_v1` state. The global is created by `dmabuf::init` once a renderer exists.
    pub dmabuf_state: DmabufState,
    /// The dmabuf global `dmabuf::init` created, kept so a renderer rebuild can refresh its default
    /// feedback. `None` when no global was offered.
    pub dmabuf_global: Option<DmabufGlobal>,
    /// Client dmabufs waiting for the native renderer, which lives in `drm::Drm` rather than here.
    /// Settled by `dmabuf::settle_pending` on the next paint.
    pub pending_dmabufs: Vec<(Dmabuf, ImportNotifier)>,
    /// Temporary-mode lease requests and the live owner, drained by the DRM dispatch (G19).
    pub(crate) mode_lease: crate::mode_lease_queue::LeaseQueue,
    pub seat_state: SeatState<State>,
    pub data_device: DataDeviceState,
    /// Primary selection, xdg-activation and idle-inhibit state (see `compat`).
    pub compat: crate::compat::CompatState,
    /// `zwp_keyboard_shortcuts_inhibit_manager_v1` global. Policy in `input::keyboard`.
    pub(crate) keyboard_shortcuts_inhibit:
        smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
    /// The inhibitor currently activated for the keyboard focus (at most one). Kept so focus
    /// changes can deactivate it; smithay offers no list of activated inhibitors.
    pub(crate) active_shortcuts_inhibitor:
        Option<smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor>,
    pub popups: PopupManager,
    /// Explicit xdg popup grab in force (keyboard capture and outside-press dismissal), if any.
    pub popup_grab: Option<crate::popup_grab::PopupGrabState>,
    /// Set by a press outside the shell's Start surfaces; the control loop drains it into one
    /// `TransientDismissRequested` signal.
    pub shell_dismiss_pending: bool,
    pub seat: Seat<State>,
    /// The `keyboardLayout` the seat keymap was last compiled from; a settings edit recompiles it.
    pub keyboard_layout: String,
    /// The key repeat `(delay_ms, rate)` the seat was last given; a changed pair is resent to it.
    pub keyboard_repeat: (u16, u16),
    pub output: Output,
    /// Global of `output`; kept so the primary output can be replaced under its real backend name.
    pub output_global: Option<smithay::reexports::wayland_server::backend::GlobalId>,
    pub output_size: Size<i32, Logical>,
    /// Name of the primary [`Self::output`], cached at construction.
    ///
    /// `Output::name` clones a `String` out of the output's lock on every call, and the primary
    /// name is compared on every client commit (surface homing), every work-area query (pointer
    /// motion during a move grab) and every strut scan. An `Output`'s name never changes after
    /// creation, so the clone is cached once instead of being paid on each of those paths.
    pub(crate) primary_name: String,
    /// The saved primary output. [`Self::primary_name`] is the output at the origin; this is only
    /// reported to Settings so the user's choice survives.
    pub(crate) preferred_primary: Option<String>,
    /// Last work area per output, used to place snapped/maximized/fullscreen windows.
    cached_work_areas: Vec<(String, Rect)>,
    /// A layer surface mapped, unmapped or changed its protocol state: the layer maps need one
    /// `arrange` before the next work-area read. Work-area reads happen on every pointer motion of
    /// a grab and every maximize, while layer changes are rare, so arranging on read only when this
    /// is set removes the per-read whole-tree walk.
    layer_layout_dirty: Cell<bool>,
    /// Logical primary output size the layer maps were last arranged for. A backend resize or a
    /// control-service scale change re-anchors layers even without a layer event.
    arranged_output_size: Cell<(i32, i32)>,
    /// Dock cut from the work area, from `dock.*` settings; `None` while the dock is hidden.
    pub(crate) dock_reserve: Option<(ReserveEdge, i32)>,
    pub damage: OutputDamageTracker,
    pub model: WindowModel,
    /// Resolved blue-light intensity (0..=100).
    pub blue_light_intensity: u8,
    /// Brightness of the outputs other than the built-in panel: DDC/CI or the software gain.
    pub output_brightness: crate::output_brightness::OutputBrightness,
    /// Outputs currently using a hardware gamma table. Other outputs need the software veil.
    /// The DRM backend updates this before building each frame.
    pub blue_light_lut_outputs: Vec<Output>,
    /// wlr-gamma-control holders, ramps and hardware table sizes (see `gamma_control`).
    pub gamma: crate::gamma_control::GammaState,
    /// Smithay toplevels keyed by the model identifier.
    pub toplevels: Vec<(WindowId, ToplevelSurface)>,
    /// Layer-shell surfaces created and not yet destroyed, mapped or not (for the per-client cap).
    pub layer_surfaces: Vec<smithay::wayland::shell::wlr_layer::LayerSurface>,
    /// O(1) surface-to-window answers for the commit hot path. Populated at map and on the first
    /// lookup, invalidated on unmap/destroy and whenever the model or managed set changes.
    surface_window_cache: RefCell<SurfaceWindowCache>,
    /// `ext-foreign-toplevel-list-v1` global; one handle per window, with the facts last sent.
    pub foreign_toplevels: ForeignToplevelListState,
    /// Per window: the handle, the facts last sent (blank while locked), and the real facts.
    pub foreign_toplevel_handles:
        HashMap<WindowId, (ForeignToplevelHandle, ToplevelFacts, ToplevelFacts)>,
    pub next_id: WindowId,
    pub focused: Option<WindowId>,
    /// Window given focus by `refocus` (workspace switch, minimise, close) and not clicked since.
    /// Its client may have missed the keyboard enter, so the first click sends it again.
    pub(crate) unclicked_focus: Option<WindowId>,
    pub shortcuts: Shortcuts,
    pub pointer: Point<f64, Logical>,
    /// Last position a backend reported. Equals `pointer` unless a pointer lock keeps the cursor
    /// still; relative motion is measured from here so locked deltas are not lost or doubled.
    pub raw_pointer: Point<f64, Logical>,
    /// Hit the last motion resolved under `pointer`, so the next motion compares hover without
    /// walking the window stack again. `None` means unknown: a move outside the motion path (a
    /// lock-hint warp or an output reflow) clears it instead of trusting a stale point.
    pub pointer_hit: Option<Hit>,
    /// Revision pair under which pointer focus was last re-resolved without a motion. Lets a map,
    /// unmap, move or relayout under a still cursor deliver enter/hover (`refocus_under_cursor`).
    pub focus_revision: FocusRevision,
    /// Cursor position hint a client committed on a pointer lock, in surface-local units. Applied
    /// once the lock is gone: smithay removes a destroyed lock without a callback, so the hint is
    /// kept from the commit and settled on the next pointer update (`settle_lock_hint`).
    pub lock_hint: Option<(WlSurface, Point<f64, Logical>)>,
    /// Logical rects of the DRM outputs in the placed row; empty when only the primary output
    /// exists (nested or single output), so `on_motion` clamps to `output_rect` as before.
    pub pointer_layout: Vec<crate::model::Rect>,
    /// Connector names of the DRM outputs in the layout, kept in step with `pointer_layout`. A lock
    /// seeds its cover from these; empty means the primary output alone.
    pub layout_outputs: Vec<String>,
    /// Handles of the DRM outputs, kept in step with `layout_outputs`. Layer surfaces map on, and
    /// enter/leave is sent for, the handle of the output they sit on; empty means the primary alone.
    pub output_handles: Vec<Output>,
    /// DRM scale slots, indexed alongside `output_handles` and `layout_outputs`.
    pub output_scale_slots: Vec<usize>,
    /// Distinguishes a DRM session with no connected outputs from a nested session.
    pub drm_layout_initialized: bool,
    /// Output each surface sits on (toplevels, popups, layer surfaces); absent means the primary output.
    pub surface_outputs:
        crate::output_layout::SurfaceOutputs<smithay::reexports::wayland_server::backend::ObjectId>,
    /// Scale of every DRM output by name, kept in step with `layout_outputs`; empty means primary only.
    pub output_scales: Vec<(String, f64)>,
    /// Windows an unplug moved off an output, filed per window until that output is back.
    pub(crate) layout_displaced: crate::output_layout::DisplacedWindows,
    /// Output and focused window of the last `FocusNextMonitor` or `FocusPrevMonitor` step that moved
    /// no focus, so a run of steps through an output without windows keeps counting from there.
    pub(crate) monitor_focus_cursor: Option<(String, Option<crate::model::WindowId>)>,
    /// Debug-only extra outputs for the nested backend (`debug_outputs`); empty unless env-enabled.
    pub(crate) debug_outputs: crate::debug_outputs::VirtualOutputs,
    /// What clients asked the pointer to show (`wl_pointer.set_cursor`, `XWayland` included).
    pub client_cursor_status: CursorImageStatus,
    /// Resize cursor of the compositor handle under the pointer; it overrides the client's request.
    pub decor_cursor: Option<CursorIcon>,
    /// Pointer image in effect: the decoration cursor when set, else the client's request.
    pub cursor_status: CursorImageStatus,
    /// Session xcursor theme and the cursors decoded from it.
    pub cursors: crate::cursor::Cursors,
    /// Icon surface of the running client drag; drawn at the pointer until the drag ends.
    pub dnd_icon: Option<crate::dnd_icon::DndIcon>,
    /// Server-side titlebar fills, stable across frames (see `render::Decorations`).
    pub decorations: RefCell<crate::render::Decorations>,
    pub grab: Option<Grab>,
    /// Titlebar control held down by the primary button: shown pressed while the pointer stays on it.
    pub pressed_hit: Option<Hit>,
    /// Window whose resize configure a grab deferred; sent once at the next paint.
    pub pending_configure: Option<WindowId>,
    /// Outstanding geometry configure and the last one sent per window. While it waits, the
    /// previous valid frame stays on screen instead of being rebuilt for a buffer that has not
    /// arrived yet.
    geometry_txn: GeometryTransaction,
    /// Windows whose frame waits for the client to draw a new size.
    pub(crate) holds: crate::geometry_hold::GeometryHolds,
    /// One bounded recovery timer for the outstanding geometry configure.
    geometry_timer_armed: Cell<bool>,
    /// Relative pointer reports since the last frame flush. Sent to the focus as one
    /// `zwp_relative_pointer` event per frame (`input::flush_relative_motion`).
    pub(crate) relative_motion: RelativeCoalescer<WlSurface>,
    /// Rounded snap-target preview, shown only while a move grab targets a snap; hidden on release.
    pub snap_preview: crate::snap_preview::SnapPreview,
    /// The icon bouncing beside the pointer while an application launch is pending.
    pub launch_badge: RefCell<crate::launch_badge::LaunchBadge>,
    /// The desktop selection rubber band the desktop client asked for over the control bus.
    pub desktop_marquee: crate::marquee::MarqueeLayer,
    /// `showContentWhileDragging`: live window move (true) or a landing outline only (false).
    pub show_content_while_dragging: bool,
    /// `snapPreviewEnabled`: draw the snap-zone ring while a move targets a zone (X11 default on).
    pub snap_preview_enabled: bool,
    /// `switcherAllWorkspaces`: Alt+Tab lists windows of every workspace (off: the current one only).
    /// Set on every settings sync, so an edit applies from the next open.
    pub switcher_all_workspaces: bool,
    /// `stickyKeys`: modifier latch that steers shortcut lookup, as on X11.
    pub(crate) sticky: flamewm_platform::sticky_keys::StickyKeys,
    /// Mouse and touchpad settings as last synced; libinput pointers and click handling read it.
    pub(crate) pointer_controls: flamewm_api::pointer_controls::PointerControls,
    /// `workspaceWrap`: directional workspace shortcuts wrap at the grid edges, as on X11.
    pub(crate) workspace_wrap: bool,
    /// `switchWorkspaceOnEdgeDrag`: default on; an edge with a neighbouring desktop switches
    /// instead of snapping.
    pub(crate) switch_workspace_on_edge_drag: bool,
    /// `shakeToLocate`: enlarges the cursor on a shake and restores it when the window ends.
    pub(crate) shake: crate::input::shake_locate::ShakeState,
    /// `hotCorner.*`: dwell detection and the actions run when a dwell completes.
    pub(crate) hot_corner: crate::input::hot_corner::HotCornerState,
    /// Present Windows overview (`hotCorner` Overview): open state, grid and highlight.
    pub(crate) overview: crate::overview::OverviewState,
    pub(crate) desktop_edge: crate::input::desktop_edge::DesktopEdgeState,
    /// `colourFilter`: the compositor colour filter (none by default). Synced from settings.
    pub colour_filter: crate::colour_filter::ColourFilter,
    /// Compiled colour-filter shader; `Some(Err(()))` after a failed compile, so it is not retried.
    pub colour_program: Option<Result<smithay::backend::renderer::gles::GlesTexProgram, ()>>,
    /// Magnifier factor (1.0..=8.0). Seeded from `zoomLevel`; zoom shortcuts change it at runtime.
    pub zoom_level: f64,
    /// `zoomFollowMode`: how the magnified viewport tracks the pointer. Synced from settings.
    pub zoom_follow: crate::zoom::FollowMode,
    /// Last magnified viewport origin in physical pixels, held by `Push`. Cleared on zoom changes.
    pub zoom_origin: Option<(f64, f64)>,
    /// `fullscreenScaling`: how a fullscreen client that keeps its mode size fills its output. Synced
    /// from settings; read by `State::window_fit`.
    pub fullscreen_scaling: flamewm_api::settings::FullscreenScaling,
    /// Per-output DPMS state, authoritative for power. Frames are gated by `frame_allowed`.
    pub output_power: flamewm_wm_wayland::output_power::PowerRegistry,
    /// Idle display-off delay (`idleDisplayOffMinutes`); `None` leaves the feature off.
    pub idle_off_after: Option<std::time::Duration>,
    /// Idle dim delay (`idleDimMinutes`); `None` leaves the dim off.
    pub idle_dim_after: Option<std::time::Duration>,
    /// The screensaver's display-off delay, which applies only while the session is locked.
    pub locked_off_after: Option<std::time::Duration>,
    /// Idle auto-lock delay (`lockTimeoutMinutes`); `None` leaves manual lock only.
    pub idle_lock_after: Option<std::time::Duration>,
    /// Set once auto-lock has taken hold for this idle episode; input clears it.
    pub idle_lock_latched: bool,
    /// When the next auto-lock check runs after a launch that has not locked the session yet.
    pub idle_lock_retry_at: Option<std::time::Instant>,
    /// Last input event, read by the idle timer when it fires.
    pub idle_last_input: std::time::Instant,
    /// Pending idle timer; `None` when unarmed (feature off, or it already fired).
    pub idle_timer: Option<smithay::reexports::calloop::RegistrationToken>,
    /// Live `zwlr_output_power_v1` objects and the advertised manager global.
    pub output_power_objects: crate::handlers::wlr_output_power::Objects,
    /// Title release that moved nothing, awaiting a possible double click (see `TitleClick`).
    pub last_title_click: Option<crate::input::TitleClick>,
    /// `focusFollowsMouse`: pointer entry focuses the window under it. Seeded at startup and
    /// refreshed on every settings change by `apply_chrome_settings`.
    pub focus_follows_mouse: bool,
    /// Bare Super press that has not been combined with another key yet.
    pub super_tap: bool,
    /// Super was forwarded to a shortcut-inhibited client, so its release is forwarded too.
    pub super_forwarded: bool,
    /// Keycodes whose press was consumed as a shortcut; their release is consumed too.
    pub swallowed_keys: Vec<u32>,
    /// Open Alt+F7/F8 keyboard move or resize: the focused window and its grab state.
    pub kbd_grab: Option<(
        WindowId,
        flamewm_window_core::keyboard_move_resize::KeyboardGrab,
    )>,
    pub backend: Option<WinitGraphicsBackend<GlowRenderer>>,
    pub dump: Option<PathBuf>,
    pub dumped: bool,
    pub exit_after_dump: bool,
    /// Coalescing repaint request for the tty backend: set by anything that changes what is on
    /// screen, consumed by exactly one paint. Single-threaded, so a `Cell` is enough.
    redraw_dirty: Cell<bool>,
    /// Set by anything that can change the scene below the cursor (windows, pixels, decorations,
    /// backdrop). A paint that finds it clear reuses the last scene and only swaps the cursor.
    scene_dirty: Cell<bool>,
    /// Generation of every `SceneCache` stamp input `State` owns outside the window model:
    /// output size/scale, the layout/scales rows and the sampled Dock rows. Starts at 1 so the
    /// reserved 0 never matches a freshly built cache (which stores 0 under `Default`); wrapping
    /// back to 0 needs 2^64 bumps. Model-owned rows ride `WindowModel::revision` instead, whose
    /// mutators already funnel through one private bump. Bumped at each non-model assign site;
    /// a spurious bump only costs one exact re-compare, never a wrong reuse.
    stamp_generation: Cell<u64>,
    /// Start of the dispatched WM action that set `scene_dirty`, for the `dispatch_scene`
    /// phase-latency sample. `Some` only while profiling is enabled; consumed once by the paint
    /// that sets the scene dirty flag, so an unrelated later paint cannot emit a stale sample.
    pub(crate) phase_action_at: Cell<Option<Instant>>,
    /// Last nested-window paint, and whether a paced redraw timer is already armed for it.
    winit_frame_at: Cell<Option<std::time::Instant>>,
    winit_frame_armed: Cell<bool>,
    /// Set by any change that can alter the shell's mirror (windows, focus, settings): the control
    /// service rebuilds and publishes the mirror only then, so pointer motion never pays for it.
    mirror_dirty: Cell<bool>,
    /// Last accepted invalidation, with stable identity, old/new bounds, reason and revision
    /// (unified invalidation model, §8.1). Identical work is coalesced until the next paint.
    last_invalidation: RefCell<Option<Invalidation>>,
    /// Monotonic revision assigned to each accepted invalidation.
    invalidation_revision: Cell<u64>,
    /// 60/s repaint gate for pointer-driven resize motion (`resize_pacing`). `Copy` so the gate lives
    /// in a `Cell` beside the other flags.
    resize_pacing: Cell<resize_pacing::ResizePaintGate<()>>,
    /// Last completed flip per output: the vblank grid each output's paced repaints anchor on.
    output_grids: RefCell<resize_pacing::OutputGrids<Output>>,
    /// The armed trailing-edge timer of `resize_pacing` and the deadline it was armed for. `None` when
    /// no timer is armed.
    resize_paint_timer: Cell<
        Option<(
            smithay::reexports::calloop::RegistrationToken,
            std::time::Instant,
        )>,
    >,
    /// Why a running session has to end as a startup failure, set by the tty backend's first-frame
    /// deadline (`startup::FirstFrameGate`) and read by `main` after the loop, so the process exits
    /// non-zero.
    startup_failure: Cell<Option<&'static str>>,
    /// Wakes the tty backend for `redraw_dirty`; installed by `drm::init`, `None` when nested.
    /// The `RefCell` keeps `ping` callable from the `&self` request path.
    drm_waker: Option<RefCell<Ping>>,

    pub loop_handle: LoopHandle<'static, State>,
    /// ext-idle-notify-v1 state. Inhibition comes from `publish_idle_inhibition`.
    pub idle_notify: smithay::wayland::idle_notify::IdleNotifierState<State>,
    /// Keeps the `wp_tearing_control_manager_v1` global alive.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub tearing_global: Option<smithay::reexports::wayland_server::backend::GlobalId>,
    /// Session tearing policy from config. Default `Disabled`; the DRM flip path reads it later.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub tearing_policy: flamewm_wm_wayland::protocols::tearing::TearingPolicy,
    /// Set once the DRM device accepts an async test commit. Not wired to the DRM path yet.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub async_flip_supported: bool,
    /// Multi-finger swipe recogniser. Gesture events are not routed to it yet (keyboard.rs owner).
    pub(crate) swipe: crate::input::swipe::SwipeTracker,
    pub xwayland_shell: XWaylandShellState,
    /// X11 window manager, present once `XWayland` reports ready.
    pub xwm: Option<X11Wm>,
    /// The previous X11 window manager after its `XWayland` connection closed. smithay's commit hook
    /// can still ask for it while the dying client drains; it is dropped on the next `XWayland` start.
    pub retired_xwm: Option<X11Wm>,
    /// XSETTINGS for `XWayland` clients: the settings-derived input and the table last written.
    pub xsettings: crate::xwayland_xsettings::Live,
    /// Managed X11 windows, keyed by the model identifier.
    pub x11: Vec<(WindowId, X11Surface)>,
    /// Model revision at the last `sync_x11_minimized` pass; a pass runs only when it moved.
    pub x11_minimized_revision: u64,
    /// Titles cached on map; never roundtrip to `XWayland` in the renderer hot path.
    pub titles: HashMap<WindowId, String>,
    /// Override-redirect windows, docks and the desktop; the last entry is the topmost.
    pub unmanaged: Vec<Unmanaged>,
    /// Fullscreen window covering each output at the last `cover_flipped` check, with whether it is the
    /// active fullscreen (its panels yield). Indexed like `output_handles` (one slot for the primary when
    /// that list is empty). Sized once, then compared.
    pub(crate) cover_owners: RefCell<Vec<Option<(WindowId, bool)>>>,
    /// DISPLAY number of the running `XWayland` server.
    pub display_number: Option<u32>,
    pub props: Option<Props>,
    /// The `XWayland` client, kept so the client scale can follow output scale changes (issue #501).
    pub xwayland_client: Option<Client>,
    /// X11 to Wayland drag-and-drop; `None` without `XWayland`.
    pub xdnd: Option<crate::xdnd_bridge::XdndBridge>,
    /// Programs started once `XWayland` is ready (`FLAMEWM_WAYLAND_AUTOSTART`, colon separated).
    pub autostart: Vec<String>,
    pub(crate) component_owner: Option<component_reload::ComponentOwner>,
    /// Children started by the compositor, each with its program name and startup-feedback ID;
    /// reaped by `reap_children` when one exits (its pidfd wakes the loop), so they never linger.
    pub children: RefCell<Vec<LiveChild>>,
    /// `com.arkflame.FlameWM1` service; installed after the loop exists (see `control::install`).
    pub control: Option<std::rc::Rc<crate::control::Service>>,
    /// A logout or power request waiting for application windows to close (see `control::exit`).
    pub(crate) pending_exit: Option<crate::control::exit::PendingExit>,
    /// `wp_linux_drm_syncobj_v1` global, owned by the live scanout device. `None` in the nested
    /// backend and whenever the primary card is gone.
    #[cfg(feature = "drm")]
    pub(crate) drm_syncobj: Option<smithay::wayland::drm_syncobj::DrmSyncobjState>,
    #[cfg(feature = "drm")]
    pub(crate) drm_syncobj_device: Option<smithay::backend::drm::DrmDeviceFd>,
}

fn blue_light_veil_required<T: PartialEq>(intensity: u8, lut_outputs: &[T], output: &T) -> bool {
    intensity > 0 && !lut_outputs.contains(output)
}

#[cfg(test)]
mod blue_light_tests {
    use super::blue_light_veil_required;

    #[test]
    fn mixed_outputs_never_receive_both_lut_and_veil() {
        let mut lut_outputs = vec!["HDMI-A-1"];
        assert!(!blue_light_veil_required(100, &lut_outputs, &"HDMI-A-1"));
        assert!(blue_light_veil_required(100, &lut_outputs, &"VGA-1"));
        lut_outputs.clear();
        assert!(blue_light_veil_required(100, &lut_outputs, &"HDMI-A-1"));
        assert!(!blue_light_veil_required(0, &lut_outputs, &"HDMI-A-1"));
    }
}

#[cfg(feature = "drm")]
impl smithay::wayland::drm_syncobj::DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut smithay::wayland::drm_syncobj::DrmSyncobjState> {
        self.drm_syncobj.as_mut()
    }
}

type DecorationMode = smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;

/// The `xdg-decoration` mode `FlameWM` grants. Server-side is the preference every toplevel gets; the
/// client-side mode is granted only when the client asked for it (see `XdgDecorationHandler`).
#[must_use]
pub(crate) const fn decoration_mode_for(client_side: bool) -> DecorationMode {
    if client_side {
        DecorationMode::ClientSide
    } else {
        DecorationMode::ServerSide
    }
}

/// Fallback for a client that carries no compositor data. A misbehaving or half-initialised client
/// must not panic the compositor, so it shares one default state and the miss is logged once.
fn missing_client_compositor_state() -> &'static CompositorClientState {
    static FALLBACK: std::sync::OnceLock<CompositorClientState> = std::sync::OnceLock::new();
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: client without compositor data; using default state"
        );
    }
    FALLBACK.get_or_init(CompositorClientState::default)
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("socket", &self.socket_name)
            .finish_non_exhaustive()
    }
}

/// Shrinks `area` by the largest reservation on each edge.
pub fn reserve_struts(area: Rect, struts: impl Iterator<Item = [i32; 4]>) -> Rect {
    let folded = struts.fold([0_i32; 4], |mut folded, strut| {
        for (slot, value) in folded.iter_mut().zip(strut) {
            *slot = (*slot).max(value);
        }
        folded
    });
    reserve_struts_max(area, folded)
}

/// [`reserve_struts`] for the already-folded per-edge maximum.
fn reserve_struts_max(area: Rect, [left, right, top, bottom]: [i32; 4]) -> Rect {
    // i64 with saturating narrowing: a client strut near i32::MAX must not wrap the edges.
    let saturate = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let (ax, ay) = (i64::from(area.x), i64::from(area.y));
    let x0 = ax + i64::from(left);
    let y0 = ay + i64::from(top);
    let x1 = (ax + i64::from(area.w) - i64::from(right)).max(x0);
    let y1 = (ay + i64::from(area.h) - i64::from(bottom)).max(y0);
    Rect::new(
        saturate(x0),
        saturate(y0),
        saturate(x1 - x0),
        saturate(y1 - y0),
    )
}

/// Primary output work area: its layer zone (clamped onto `output`, full output when degenerate),
/// then the folded struts and the Dock reserve. The result is clamped back into `output`, so it
/// has a non-negative size and never leaves the output.
fn primary_work_area(
    output: Rect,
    zone: Rect,
    struts: &[[i32; 4]],
    dock: Option<(ReserveEdge, i32)>,
) -> Rect {
    let zone = crate::output_layout::primary_zone_in_layout(output, zone);
    let area = work_area_with_dock(zone, struts, dock);
    crate::output_layout::zone_in_layout(output, area)
}

/// Client size an X11 window is configured to. Entering fullscreen (`entering`) takes the whole
/// managed rect so a window that was maximized does not keep its work-area size; once fullscreen, a
/// client that set its own mode keeps it (the stretch fills the output). A window with no size yet
/// and every non-fullscreen window take the managed rect.
fn x11_target_size(
    fullscreen: bool,
    entering: bool,
    current: (i32, i32),
    rect: (i32, i32),
) -> (i32, i32) {
    if fullscreen && !entering && current.0 > 0 && current.1 > 0 {
        current
    } else {
        rect
    }
}

/// Work area after the layer zone and the unmanaged struts, then the Dock's reserve. The Dock's
/// own strut is already in `struts` when it touches its edge, so the same rule X11 applies skips
/// that edge instead of reserving it twice.
fn work_area_with_dock(zone: Rect, struts: &[[i32; 4]], dock: Option<(ReserveEdge, i32)>) -> Rect {
    // One fold feeds both the edge reservation and the Dock's uncovered-edge check; this used to
    // walk the strut list twice for the same per-edge maximum.
    let folded = struts.iter().fold([0_i64; 4], |mut folded, strut| {
        for (slot, value) in folded.iter_mut().zip(strut) {
            *slot = (*slot).max(i64::from(*value));
        }
        folded
    });
    let work = reserve_struts_max(zone, folded.map(|value| value as i32));
    cut_dock(
        work,
        dock_reserve::dock_reserve_uncovered_by_struts(folded, dock),
    )
}

/// Cuts the Dock's reserve from a work area; `None` (dock hidden) returns it unchanged.
fn cut_dock(work: Rect, dock: Option<(ReserveEdge, i32)>) -> Rect {
    let cut = dock_reserve::cut_dock(flamewm_api::Rect::new(work.x, work.y, work.w, work.h), dock);
    Rect::new(cut.x, cut.y, cut.width, cut.height)
}

/// Outputs whose work area differs from `previous`, as (name, previous, current). An output with no
/// previous entry, such as a fresh hotplug, counts as changed from an empty rect.
fn changed_work_areas(
    previous: &[(String, Rect)],
    current: &[(String, Rect)],
) -> Vec<(String, Rect, Rect)> {
    current
        .iter()
        .filter_map(|(name, work)| {
            let old = previous.iter().find(|(p, _)| p == name).map(|(_, r)| *r);
            (old != Some(*work))
                .then(|| (name.clone(), old.unwrap_or(Rect::new(0, 0, 0, 0)), *work))
        })
        .collect()
}

/// Refit every work-area-sized placement (maximized, snapped, fullscreen) that `on_output` accepts,
/// only when the work area changes.
pub(crate) fn refit_model_placements(
    model: &mut WindowModel,
    previous_work: Rect,
    work: Rect,
    on_output: impl Fn(&crate::model::Managed) -> bool,
) -> Vec<WindowId> {
    if previous_work == work {
        return Vec::new();
    }
    let fitted: Vec<_> = model
        .managed()
        .iter()
        .filter(|window| window.mode != Mode::Normal && on_output(window))
        .map(|window| window.id)
        .collect();
    for id in &fitted {
        model.refit_output(*id, work);
    }
    fitted
}

fn focus_needs_restack(
    previous: Option<WindowId>,
    next: Option<WindowId>,
    visible_stack_changed: bool,
) -> bool {
    previous != next || visible_stack_changed
}

fn set_state(
    states: &mut smithay::wayland::shell::xdg::ToplevelStateSet,
    state: xdg_toplevel::State,
    on: bool,
) {
    if on {
        states.set(state);
    } else {
        states.unset(state);
    }
}

/// Serial helper shared by handlers and input.
pub fn next_serial() -> Serial {
    SERIAL_COUNTER.next_serial()
}

/// Child handles must not be abandoned when the nested compositor window closes: `XWayland`
/// clients can otherwise survive and keep old DISPLAY/socket resources alive across tests.
impl Drop for State {
    fn drop(&mut self) {
        for mut live in self.children.get_mut().drain(..) {
            if matches!(live.child.try_wait(), Ok(None)) {
                let _ = live.child.kill();
                let _ = live.child.wait();
            }
        }
    }
}

#[cfg(test)]
mod paint_queue_tests;

#[cfg(test)]
mod geometry_answer_tests;

#[cfg(test)]
mod primary_work_area_tests;

#[cfg(test)]
mod dock_work_area_tests;

#[cfg(test)]
mod x11_target_size_tests;

#[cfg(test)]
mod missing_client_state_tests;

#[cfg(test)]
mod geometry_transaction_tests;

#[cfg(test)]
mod surface_window_cache_tests;

#[cfg(test)]
mod foreign_redaction_tests;

#[cfg(test)]
mod tests;
