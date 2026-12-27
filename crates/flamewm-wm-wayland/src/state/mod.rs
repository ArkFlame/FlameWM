//! Compositor state: protocol globals, the window model and the glue that keeps smithay
//! toplevels in step with the pure `model::WindowModel`.

pub(crate) mod component_reload;
mod focus;
mod frame_pacing;
// No animation consumer yet (docs/fusion/hunks/spring-motion.md); drop this once one lands.
#[allow(dead_code)]
mod spring;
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
    SceneDamage, SceneRect, note_commit_damage, take_commit_damage,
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
    /// Bumped by every `take`, so a timer armed for an earlier batch recognises itself as stale.
    generation: u32,
    /// The age-bound timer armed for the pending batch, removed when the batch flushes.
    timer: Option<RegistrationToken>,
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
            timer: None,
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

    /// Records the age-bound timer armed for the pending batch.
    pub(crate) fn arm_timer(&mut self, token: RegistrationToken) {
        self.timer = Some(token);
    }

    /// Forgets the armed timer and returns its token. The caller removes it from the loop, or, when
    /// the timer itself is the one firing, lets calloop drop it and only forgets the token.
    pub(crate) fn take_timer(&mut self) -> Option<RegistrationToken> {
        self.timer.take()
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
        // The generation advances and the timer slot survives: a flush removes the timer itself.
        *self = Self {
            generation: self.generation.wrapping_add(1),
            timer: self.timer,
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
    Interest, LoopHandle, LoopSignal, Mode as CalloopMode, PostAction, RegistrationToken,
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
    /// `stickyKeys`: modifier latch that steers shortcut lookup, as on X11.
    pub(crate) sticky: flamewm_platform::sticky_keys::StickyKeys,
    /// Mouse and touchpad settings as last synced; libinput pointers and click handling read it.
    pub(crate) pointer_controls: flamewm_api::pointer_controls::PointerControls,
    /// `workspaceWrap`: directional workspace shortcuts wrap at the grid edges, as on X11.
    pub(crate) workspace_wrap: bool,
    /// `shakeToLocate`: enlarges the cursor on a shake and restores it when the window ends.
    pub(crate) shake: crate::input::shake_locate::ShakeState,
    /// `hotCorner.*`: dwell detection and the actions run when a dwell completes.
    pub(crate) hot_corner: crate::input::hot_corner::HotCornerState,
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
    /// 60/s repaint gate for pointer-driven resize motion (`resize_pacing`), and whether its
    /// trailing-edge timer is armed. `Copy` so the gate lives in a `Cell` beside the other flags.
    resize_pacing: Cell<resize_pacing::ResizePaintGate<()>>,
    resize_paint_timer_armed: Cell<bool>,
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
    /// Managed X11 windows, keyed by the model identifier.
    pub x11: Vec<(WindowId, X11Surface)>,
    /// Model revision at the last `sync_x11_minimized` pass; a pass runs only when it moved.
    pub x11_minimized_revision: u64,
    /// Titles cached on map; never roundtrip to `XWayland` in the renderer hot path.
    pub titles: HashMap<WindowId, String>,
    /// Override-redirect windows, docks and the desktop; the last entry is the topmost.
    pub unmanaged: Vec<Unmanaged>,
    /// Fullscreen window covering each output at the last `cover_flipped` check, indexed like
    /// `output_handles` (one slot for the primary when that list is empty). Sized once, then compared.
    pub(crate) cover_owners: RefCell<Vec<Option<WindowId>>>,
    /// DISPLAY number of the running `XWayland` server.
    pub display_number: Option<u32>,
    pub props: Option<Props>,
    /// The `XWayland` client, kept so the client scale can follow output scale changes (issue #501).
    pub xwayland_client: Option<Client>,
    /// Programs started once `XWayland` is ready (`FLAMEWM_WAYLAND_AUTOSTART`, colon separated).
    pub autostart: Vec<String>,
    pub(crate) component_owner: Option<component_reload::ComponentOwner>,
    /// Children started by the compositor, each with its program name and startup-feedback ID;
    /// reaped by `reap_children` when one exits (its pidfd wakes the loop), so they never linger.
    pub children: RefCell<Vec<LiveChild>>,
    /// `com.arkflame.FlameWM1` service; installed after the loop exists (see `control::install`).
    pub control: Option<std::rc::Rc<crate::control::Service>>,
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

impl State {
    /// Whether this output needs a software tint for the current intensity.
    pub(crate) fn blue_light_veil_for(&self, output: &Output) -> bool {
        blue_light_veil_required(
            self.blue_light_intensity,
            &self.blue_light_lut_outputs,
            output,
        )
    }

    pub fn new(
        display: DisplayHandle,
        loop_signal: LoopSignal,
        socket_name: String,
        loop_handle: LoopHandle<'static, State>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let compositor = CompositorState::new::<State>(&display);
        let session_lock = None;
        let locked_outputs = Vec::new();
        let xdg_shell = XdgShellState::new::<State>(&display);
        let _xdg_decoration = XdgDecorationState::new::<State>(&display);
        let layer_shell = WlrLayerShellState::new_with_filter::<State, _>(&display, |client| {
            crate::compat::global_visible(client, "zwlr_layer_shell_v1")
        });
        let shm = ShmState::new::<State>(&display, vec![]);
        let _outputs = OutputManagerState::new_with_xdg_output::<State>(&display);
        let mut seat_state = SeatState::new();
        let data_device = DataDeviceState::new::<State>(&display);
        let compat = crate::compat::CompatState::new(&display);
        let keyboard_shortcuts_inhibit =
            smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState::new::<State>(
                &display,
            );
        let _viewporter = ViewporterState::new::<State>(&display);
        let idle_notify = crate::idle_notify::init(&display, loop_handle.clone());
        let tearing_global = Some(crate::handlers::init_tearing_global(&display));
        crate::handlers::init_security_context(&display);
        crate::handlers::init_pointer_protocols(&display);
        crate::handlers::init_text_input_protocols(&display);
        crate::presentation_scale::init(&display);
        let foreign_toplevels =
            ForeignToplevelListState::new_with_filter::<State>(&display, |client| {
                crate::compat::global_visible(client, "ext_foreign_toplevel_list_v1")
            });
        let xwayland_shell = XWaylandShellState::new::<State>(&display);

        let output = Output::new(
            crate::backend::PENDING_OUTPUT_NAME.to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: "Nested".to_owned(),
            },
        );
        let output_global = Some(output.create_global::<State>(&display));

        let mut seat = seat_state.new_wl_seat(&display, "seat0");
        // xkbcommon can refuse a keymap (missing xkeyboard-config data, a layout it cannot compile).
        // Without a keyboard the compositor cannot start, so the saved layout degrades to the default
        // one and only a failure of the default itself is fatal.
        // Repeat delay 600 ms and rate 25/s: KDE Plasma's default, so held keys feel as they do there.
        if let Err(error) = seat.add_keyboard(crate::input::saved_xkb_config(), 600, 25) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: keymap for the saved layout failed ({error}); using the default layout"
            );
            seat.add_keyboard(crate::input::default_xkb_config(), 600, 25)?;
        }
        seat.add_pointer();

        let shortcuts = Shortcuts::from_bindings(ShortcutRegistry::default().bindings());
        let damage = OutputDamageTracker::from_output(&output);
        // `titlebars` and `windowMargin` are saved settings; without this the model draws a
        // titlebar and ignores the margin no matter what Settings holds.
        let (titlebars, window_margin) = crate::input::saved_model_settings();
        let (show_content_while_dragging, snap_preview_enabled) =
            crate::input::saved_drag_feedback();
        let aids = crate::input::aids::Aids::saved();
        let mut model = WindowModel::new(4);
        model.configure(titlebars, window_margin);
        let primary_name = output.name();

        // `mut` is only needed by the drm-only `arm_idle_timer` call below.
        #[cfg_attr(not(feature = "drm"), allow(unused_mut))]
        let mut state = Self {
            session_lock,
            locked_outputs,
            lock_cover: crate::lock_cover::LockCover::default(),
            session_locked: false,
            pending_lock: None,
            gesture_open: Default::default(),
            capture_resync_pending: None,
            switcher_active: false,
            screencopy_pending: Vec::new(),
            display,
            loop_signal,
            socket_name,
            compositor,
            xdg_shell,
            layer_shell,
            shm,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            output_global,
            pending_dmabufs: Vec::new(),
            mode_lease: Default::default(),
            seat_state,
            data_device,
            compat,
            keyboard_shortcuts_inhibit,
            active_shortcuts_inhibitor: None,
            popups: PopupManager::default(),
            popup_grab: None,
            shell_dismiss_pending: false,
            seat,
            keyboard_layout: crate::input::resolved_layout(&crate::input::saved_keyboard_layout())
                .to_owned(),
            output,
            output_size: Size::from((1280, 800)),
            primary_name,
            preferred_primary: None,
            cached_work_areas: Vec::new(),
            layer_layout_dirty: Cell::new(true),
            arranged_output_size: Cell::new((0, 0)),
            dock_reserve: None,
            damage,
            model,
            blue_light_intensity: 0,
            output_brightness: crate::output_brightness::OutputBrightness::load(),
            blue_light_lut_outputs: Vec::new(),
            toplevels: Vec::new(),
            layer_surfaces: Vec::new(),
            surface_window_cache: RefCell::default(),
            next_id: 1,
            focused: None,
            foreign_toplevels,
            foreign_toplevel_handles: HashMap::new(),
            shortcuts,
            pointer: Point::from((0.0, 0.0)),
            raw_pointer: Point::from((0.0, 0.0)),
            pointer_hit: None,
            focus_revision: FocusRevision::default(),
            lock_hint: None,
            pointer_layout: Vec::new(),
            layout_outputs: Vec::new(),
            output_handles: Vec::new(),
            output_scale_slots: Vec::new(),
            drm_layout_initialized: false,
            surface_outputs: Default::default(),
            output_scales: Vec::new(),
            debug_outputs: Default::default(),
            client_cursor_status: CursorImageStatus::default_named(),
            decor_cursor: None,
            cursor_status: CursorImageStatus::default_named(),
            cursors: crate::cursor::Cursors::from_env(),
            dnd_icon: None,
            decorations: RefCell::default(),
            grab: None,
            pressed_hit: None,
            pending_configure: None,
            geometry_txn: GeometryTransaction::default(),
            holds: Default::default(),
            geometry_timer_armed: Cell::new(false),
            relative_motion: RelativeCoalescer::default(),
            snap_preview: Default::default(),
            launch_badge: RefCell::new(Default::default()),
            desktop_marquee: Default::default(),
            show_content_while_dragging,
            snap_preview_enabled,
            sticky: flamewm_platform::sticky_keys::StickyKeys::new(aids.sticky_keys),
            pointer_controls: aids.pointer,
            workspace_wrap: aids.workspace_wrap,
            shake: crate::input::shake_locate::ShakeState::new(aids.shake_to_locate),
            hot_corner: crate::input::hot_corner::HotCornerState::new(aids.hot_corners),
            desktop_edge: crate::input::desktop_edge::DesktopEdgeState::default(),
            colour_filter: Default::default(),
            colour_program: None,
            zoom_level: flamewm_api::settings::ZOOM_LEVEL_MIN,
            zoom_follow: Default::default(),
            zoom_origin: None,
            fullscreen_scaling: crate::control::startup_settings()
                .map_or_else(Default::default, |settings| {
                    settings.effective().fullscreen_scaling
                }),
            output_power: Default::default(),
            output_power_objects: Default::default(),
            idle_off_after: flamewm_wm_wayland::output_power::idle_off_after(
                crate::control::startup_settings()
                    .map_or(0, |settings| settings.effective().idle_display_off_minutes),
            ),
            locked_off_after: flamewm_wm_wayland::output_power::idle_off_after(
                crate::control::startup_settings().map_or(0, |settings| {
                    let saver = settings.effective();
                    let ribbons = saver.screensaver_mode.as_str() == "ribbons";
                    match (
                        saver.screensaver_enabled,
                        saver.screensaver_after_lock_minutes,
                    ) {
                        (false, _) | (_, 0) => 0,
                        (true, after) if !ribbons => after,
                        (true, _) if saver.screensaver_display_off_minutes == 0 => 0,
                        (true, after) => after + saver.screensaver_display_off_minutes,
                    }
                }),
            ),
            idle_lock_after: flamewm_wm_wayland::output_power::idle_lock_after(
                crate::control::startup_settings()
                    .map_or(0, |settings| settings.effective().lock_timeout_minutes),
            ),
            idle_lock_latched: false,
            idle_lock_retry_at: None,
            idle_last_input: std::time::Instant::now(),
            idle_timer: None,
            last_title_click: None,
            focus_follows_mouse: crate::input::saved_focus_follows_mouse(),
            super_tap: false,
            super_forwarded: false,
            swallowed_keys: Vec::new(),
            kbd_grab: None,
            backend: None,
            dump: None,
            dumped: false,
            exit_after_dump: false,
            // The first frame is always painted.
            redraw_dirty: Cell::new(true),
            scene_dirty: Cell::new(true),
            stamp_generation: Cell::new(1),
            phase_action_at: Cell::new(None),
            winit_frame_at: Cell::new(None),
            winit_frame_armed: Cell::new(false),
            mirror_dirty: Cell::new(true),
            last_invalidation: RefCell::new(None),
            invalidation_revision: Cell::new(0),
            resize_pacing: Cell::new(resize_pacing::ResizePaintGate::default()),
            resize_paint_timer_armed: Cell::new(false),
            startup_failure: Cell::new(None),
            drm_waker: None,
            idle_notify,
            tearing_global,
            tearing_policy: flamewm_wm_wayland::protocols::tearing::TearingPolicy::from_env_value(
                std::env::var("FLAMEWM_TEARING").ok().as_deref(),
            ),
            async_flip_supported: false,
            swipe: Default::default(),
            loop_handle,
            xwayland_shell,
            xwm: None,
            retired_xwm: None,
            x11: Vec::new(),
            x11_minimized_revision: 0,
            titles: HashMap::new(),
            unmanaged: Vec::new(),
            cover_owners: RefCell::new(Vec::new()),
            display_number: None,
            props: None,
            xwayland_client: None,
            autostart: std::env::var("FLAMEWM_WAYLAND_AUTOSTART")
                .map(|value| {
                    value
                        .split(':')
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            component_owner: None,
            children: RefCell::new(Vec::new()),
            control: None,
            #[cfg(feature = "drm")]
            drm_syncobj: None,
            #[cfg(feature = "drm")]
            drm_syncobj_device: None,
        };
        // Arm the idle-off clock at startup so an untouched session still idles off.
        #[cfg(feature = "drm")]
        state.arm_idle_timer();
        Ok(state)
    }

    /// Collects exited children. Called from the pidfd wake-up and before each spawn, so a child
    /// whose pidfd watch failed is still reaped instead of lingering as a zombie.
    pub fn reap_children(&self) {
        self.children
            .borrow_mut()
            .retain_mut(|live| match live.child.try_wait() {
                Ok(None) => true,
                Ok(Some(status)) => {
                    // A failed launch otherwise leaves no trace; log it under the program's name.
                    let lived = live.started.elapsed();
                    if let Some(report) = process::exit_report(&live.program, status, lived) {
                        flamewm_api::diag_eprintln!("flamewm-wayland: {report}");
                        // Dying within the early window means the launch itself failed: show it.
                        if lived < process::EARLY_EXIT_WINDOW {
                            self.notify_launch_failure(&live.program, &report);
                        }
                    }
                    // A launch that exits non-zero withdraws its feedback now, as X11 does.
                    if !status.success() {
                        self.withdraw_feedback(live.startup_id.take().as_deref());
                    } else if let Some(baseline) = live.window_baseline.take() {
                        // A clean exit of a GUI launch is judged by the window that must follow it.
                        self.await_launch_window(&live.program, baseline, live.startup_id.take());
                    } else if let Some(id) = live.startup_id.take() {
                        // A non-window launch has nothing left to show once its process is gone.
                        self.launch_badge.borrow_mut().finish(&id);
                    }
                    false
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: {} exit status unknown: {error}",
                        live.program
                    );
                    false
                }
            });
    }

    /// Fails and clears every dmabuf waiting for the renderer. Called when the native session is
    /// quiesced: those imports can never be settled after the devices are stopped.
    pub(crate) fn fail_pending_dmabufs(&mut self) {
        for (_, notifier) in std::mem::take(&mut self.pending_dmabufs) {
            notifier.failed();
        }
    }

    /// Replaces the primary output with one carrying the name of the backend that really started
    /// (a DRM connector such as `eDP-1`, `winit`, `headless`). Smithay outputs cannot be renamed, so
    /// the old global is withdrawn and a new one created; backends call this before any client can
    /// have bound the output. A no-op when the name already matches.
    pub fn rename_primary_output(&mut self, name: &str, model: &str, size_mm: (i32, i32)) {
        // `primary_name` is the cached copy of `output.name()` (updated below on every rename), so
        // the no-op check costs no `Output` lock and no `String` clone.
        if self.primary_name == name {
            return;
        }
        let output = Output::new(
            name.to_owned(),
            PhysicalProperties {
                size: size_mm.into(),
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: model.to_owned(),
            },
        );
        if let Some(old) = self.output_global.take() {
            self.display.remove_global::<State>(old);
        }
        self.output_global = Some(output.create_global::<State>(&self.display));
        self.damage = OutputDamageTracker::from_output(&output);
        self.output = output;
        self.bump_stamp_generation();
        // The cache is documented as the primary output's name: a backend rename must refresh it,
        // or every primary-name comparison falls back to a full handle scan.
        name.clone_into(&mut self.primary_name);
    }

    /// Output resized by the nested host window: update the mode and re-fit fullscreen windows.
    pub fn on_resized(&mut self, width: i32, height: i32) {
        let mode = smithay::output::Mode {
            size: (width, height).into(),
            refresh: 60_000,
        };
        self.output
            .change_current_state(Some(mode), None, None, None);
        self.output.set_preferred(mode);
        // Layout is logical: the mode is physical, so divide by the output scale.
        let percent = (self.output_scale() * 100.0).round() as u16;
        let (w, h) = crate::output_layout::logical_size((width, height), percent);
        self.output_size = Size::from((w, h));
        self.bump_stamp_generation();
        // Includes fullscreen and maximized windows on inactive workspaces, and keeps the
        // fullscreen restore rect in step with the output and current layer/dock reservations.
        self.reflow_if_work_area_changed();
        self.request_redraw();
    }

    /// Advances the stamp generation every non-model `SceneCache` input changed under. Sites
    /// that assign `output_size`, the layout/scales rows, a Dock row or the flat-glass flag
    /// call this once per change batch; a no-op call is harmless (one exact re-compare).
    pub(crate) fn bump_stamp_generation(&self) {
        // Skip the reserved 0: wrapping past `u64::MAX` lands on 1, never on a value a
        // `Default` cache could carry.
        let next = self.stamp_generation.get().wrapping_add(1);
        self.stamp_generation.set(if next == 0 { 1 } else { next });
    }

    /// Current stamp generation. Paired with `model.revision()` it keys the DRM scene cache's
    /// fast-path stamp check; 0 is reserved and never returned here.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn stamp_generation(&self) -> u64 {
        self.stamp_generation.get()
    }

    pub fn window_title(&self, id: WindowId) -> &str {
        self.titles.get(&id).map_or("FlameWM", String::as_str)
    }

    pub fn alloc_id(&mut self) -> WindowId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn toplevel(&self, id: WindowId) -> Option<&ToplevelSurface> {
        // `toplevels` is kept sorted by id: ids come from the monotonic `alloc_id`, entries are
        // appended in that order and only ever removed, so a binary search replaces the linear
        // scan this runs on every commit and every scene walk.
        self.toplevels
            .binary_search_by_key(&id, |(wid, _)| *wid)
            .ok()
            .map(|index| &self.toplevels[index].1)
    }

    /// The client's declared `xdg_toplevel` `(min, max)` sizes, `(0, 0)` per axis when it set none.
    /// Windows without a toplevel (`XWayland`) report no limits.
    pub(crate) fn client_size_limits(&self, id: WindowId) -> ((i32, i32), (i32, i32)) {
        if let Some(surface) = self.toplevel(id) {
            return smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let current = cached.current();
                (
                    (current.min_size.w, current.min_size.h),
                    (current.max_size.w, current.max_size.h),
                )
            });
        }
        // XWayland: the ICCCM `WM_NORMAL_HINTS` minimum and maximum, parsed by smithay.
        self.x11_window(id).map_or(((0, 0), (0, 0)), |window| {
            let size = |s: Option<smithay::utils::Size<i32, smithay::utils::Logical>>| {
                s.map_or((0, 0), |s| (s.w, s.h))
            };
            (size(window.min_size()), size(window.max_size()))
        })
    }

    /// Escape during a pointer move or resize: puts the window back at its pre-grab rect and ends
    /// the grab. Only a window that started floating is restored; a snapped, maximized or
    /// fullscreen start (already detached by the first motion) is left to the normal release, and
    /// `false` lets the key reach its usual consumers.
    pub(crate) fn cancel_pointer_grab(&mut self) -> bool {
        let (id, start, restore, moved) = match self.grab {
            Some(Grab::Move {
                id,
                start,
                start_mode: Mode::Normal,
                restore,
                ..
            }) => (id, start, restore, true),
            Some(Grab::Resize { id, start, .. }) => (id, start, start, false),
            _ => return false,
        };
        self.grab = None;
        self.refresh_cursor_status();
        self.snap_preview.hide();
        self.last_title_click = None;
        if moved {
            self.model.restore_grab_start(id, start, restore);
        } else {
            self.model.set_rect(id, start);
        }
        self.apply_geometry(id);
        if self.pending_configure == Some(id) {
            self.pending_configure = None;
        }
        if moved {
            self.refresh_window_outputs();
        }
        self.request_paint();
        self.resolve_pointer_hover();
        true
    }

    /// A resize that starts on a maximized window returns it to the placement it had before maximize
    /// first, so the grab measures from that rect rather than leaving the window maximized.
    pub(crate) fn detach_maximized_for_resize(&mut self, id: WindowId) {
        if self.model.detach_maximized(id) {
            self.apply_geometry(id);
        }
    }

    /// An interactive resize rectangle snapped to an X11 client's resize grid, then held inside the
    /// client's declared size limits. Both move/resize paths (pointer and button release) use it.
    pub(crate) fn limit_resize(
        &self,
        id: WindowId,
        edge: ResizeEdge,
        start: Rect,
        rect: Rect,
    ) -> Rect {
        let rect = match self.client_resize_grid(id) {
            Some(grid) => edge.snapped_to_grid(start, rect, grid),
            None => rect,
        };
        let (min, max) = self.client_size_limits(id);
        edge.limited(start, rect, min, max)
    }

    /// Announces a new window to `ext-foreign-toplevel-list` clients.
    pub fn foreign_toplevel_open(&mut self, id: WindowId, facts: ToplevelFacts) {
        let shown = foreign_facts_visible(self.session_locked, &facts).into_owned();
        let handle = self
            .foreign_toplevels
            .new_toplevel::<State>(shown.title.as_str(), shown.app_id.as_str());
        handle.send_done();
        self.foreign_toplevel_handles
            .insert(id, (handle, shown, facts));
    }

    /// Sends only the fields that changed since the last announcement, then one `done`.
    pub fn foreign_toplevel_sync(&mut self, id: WindowId, facts: ToplevelFacts) {
        let locked = self.session_locked;
        let Some((handle, sent, real)) = self.foreign_toplevel_handles.get_mut(&id) else {
            return;
        };
        *real = facts;
        push_foreign_facts(handle, sent, real, locked);
    }

    /// Re-sends every foreign-toplevel handle after the session lock turned on or off, so titles
    /// are blanked while locked and the real values come back on unlock. Call after the flag moves.
    pub fn foreign_toplevel_lock_changed(&mut self) {
        let locked = self.session_locked;
        for (handle, sent, real) in self.foreign_toplevel_handles.values_mut() {
            push_foreign_facts(handle, sent, real, locked);
        }
    }

    /// Tells `ext-foreign-toplevel-list` clients that a window is gone.
    pub fn foreign_toplevel_close(&mut self, id: WindowId) {
        if let Some((handle, _, _)) = self.foreign_toplevel_handles.remove(&id) {
            self.foreign_toplevels.remove_toplevel(&handle);
        }
    }

    /// Cover-flip detector for the redraw path. True when the fullscreen window covering any output
    /// differs from the last call, or the output count changed. Commits under a cover owe no repaint
    /// (`surface_is_hidden`), so the caller requests a full redraw on a flip: the uncovered layers and
    /// docks then paint their latest buffers. Allocation-free per frame: the table is sized once and
    /// compared, and a frame with no fullscreen window and no recorded cover returns early.
    pub(crate) fn cover_flipped(&self) -> bool {
        let outputs = self.output_handles.len().max(1);
        let mut owners = self.cover_owners.borrow_mut();
        let resized = owners.len() != outputs;
        if resized {
            owners.clear();
            owners.resize(outputs, None);
        }
        if !resized
            && owners.iter().all(Option::is_none)
            && !self
                .model
                .managed()
                .iter()
                .any(|window| window.mode == Mode::Fullscreen)
        {
            return false;
        }
        let mut flipped = resized;
        for (index, slot) in owners.iter_mut().enumerate() {
            let output = self.output_handles.get(index).unwrap_or(&self.output);
            // The walk's cover, not `covering_fullscreen`: that one runs `xwayland_occlusion::update` while
            // `cover_owners` is borrowed, and it would flip on a windowless cover that hides nothing.
            let now = crate::scene::walk_cover_on(self, output);
            if *slot != now {
                *slot = now;
                flipped = true;
            }
        }
        flipped
    }

    /// Cached lookup for commit classification. The first lookup of a surface scans the managed
    /// windows once; later commits answer from the map. A model revision change (map, unmap,
    /// destroy, workspace, minimise) or a managed-set change drops stale answers, and an X11
    /// window still awaiting `wl_surface` association keeps every answer provisional so the
    /// surface it gains is found on its next commit.
    pub(crate) fn window_for_surface_cached(&self, surface: &WlSurface) -> Option<WindowId> {
        let key = surface.id();
        let model_revision = self.model.revision();
        let managed_count = self.toplevels.len() + self.x11.len();
        if let SurfaceWindowLookup::Hit(window) =
            self.surface_window_cache
                .borrow()
                .get(&key, model_revision, managed_count)
        {
            return window;
        }
        let window = self.window_for_surface(surface);
        let pending_associations = self
            .x11
            .iter()
            .filter(|(_, window)| window.wl_surface().is_none())
            .count();
        self.surface_window_cache.borrow_mut().insert(
            key,
            CachedSurfaceWindow {
                window,
                model_revision,
                managed_count,
                pending_associations,
            },
        );
        window
    }

    /// Records a managed window's surface at map time so its first commit needs no scan.
    pub(crate) fn cache_surface_window(&self, surface: &WlSurface, id: WindowId) {
        let pending_associations = self
            .x11
            .iter()
            .filter(|(_, window)| window.wl_surface().is_none())
            .count();
        self.surface_window_cache.borrow_mut().insert(
            surface.id(),
            CachedSurfaceWindow {
                window: Some(id),
                model_revision: self.model.revision(),
                managed_count: self.toplevels.len() + self.x11.len(),
                pending_associations,
            },
        );
    }

    /// Forgets one surface so the next lookup rescans (unmap, destroy, reassociation).
    pub(crate) fn invalidate_surface_window(&self, surface: &WlSurface) {
        self.surface_window_cache
            .borrow_mut()
            .invalidate(&surface.id());
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        self.toplevels
            .iter()
            .find(|(_, top)| top.wl_surface() == surface)
            .map(|(id, _)| *id)
            .or_else(|| {
                self.x11
                    .iter()
                    .find(|(_, window)| window.wl_surface().as_ref() == Some(surface))
                    .map(|(id, _)| *id)
            })
    }

    /// Surface drawn for a managed window, whichever protocol it arrived on.
    pub fn window_wl_surface(&self, id: WindowId) -> Option<WlSurface> {
        match self.toplevel(id) {
            Some(top) => Some(top.wl_surface().clone()),
            None => self.x11_window(id)?.wl_surface(),
        }
    }

    /// Usable area: the output minus layer-shell exclusive zones (panels).
    /// Layer-shell zones and X11 docks (`_NET_WM_STRUT*`) both shrink the usable area.
    pub fn work_area(&self) -> Rect {
        // The zone stays empty until arrange() runs; a layer event marks the map dirty and this
        // read pays for the one arrange. Repeated reads (pointer motion of a grab, maximize,
        // fullscreen) then only query the already-arranged zone instead of walking every layer
        // surface tree again.
        self.arrange_layers_if_dirty();
        let map = layer_map_for_output(&self.output);
        let zone: Rectangle<i32, Logical> = map.non_exclusive_zone();
        let size = (self.output_size.w, self.output_size.h);
        let struts = self.struts_on(&self.primary_name, size);
        let output = Rect::new(0, 0, self.output_size.w, self.output_size.h);
        let area = primary_work_area(
            output,
            Rect::new(zone.loc.x, zone.loc.y, zone.size.w, zone.size.h),
            &struts,
            self.dock_reserve,
        );
        let origin = self.output.current_location();
        Rect::new(
            area.x.saturating_add(origin.x),
            area.y.saturating_add(origin.y),
            area.w,
            area.h,
        )
    }

    /// Marks the layer maps as needing one `arrange` before the next work-area read.
    /// Layer layout changes also move pixels, so this funnels into a paint request:
    /// without it, an output retirement could rearrange layers on the next
    /// work-area read while the cached scene still served the old arrangement.
    pub(crate) fn mark_layer_layout_dirty(&self) {
        self.layer_layout_dirty.set(true);
        self.request_paint();
    }

    /// Arranges every layer map once after a layer change. `arrange` walks each layer surface tree
    /// and its popups, so it must not run per work-area read: only a layer event or an output size
    /// change makes it stale.
    pub(crate) fn arrange_layers_if_dirty(&self) {
        let size = (self.output_size.w, self.output_size.h);
        if !self.layer_layout_dirty.replace(false) && self.arranged_output_size.get() == size {
            return;
        }
        self.arranged_output_size.set(size);
        layer_map_for_output(&self.output).arrange();
        for out in &self.output_handles {
            layer_map_for_output(out).arrange();
        }
    }

    /// Sanitized unmanaged struts that reserve space on output `name`, in its local coordinates.
    fn struts_on(&self, name: &str, size: (i32, i32)) -> Vec<[i32; 4]> {
        // Most sessions have no strut at all (or the dock publishes none): building the owned
        // list, the per-output Vec and the sanitized copy for nothing is the common-case waste.
        if self.unmanaged.iter().all(|entry| entry.strut.is_none()) {
            return Vec::new();
        }
        // `_NET_WM_STRUT*` are X pixels; XWayland runs at the client scale, so the layout (logical)
        // reservation is the pixel value divided by that scale. Identity at 100% and when not sharp.
        let scale = self.xwayland_scale();
        let owned: Vec<(Rect, [i32; 4])> = self
            .unmanaged
            .iter()
            .filter_map(|entry| {
                let strut = entry
                    .strut?
                    .map(|px| scale.from_x11(flamewm_space::Px::new(px)).value);
                let geometry = entry.placed_geometry();
                let rect = Rect::new(
                    geometry.loc.x,
                    geometry.loc.y,
                    geometry.size.w,
                    geometry.size.h,
                );
                Some((rect, strut))
            })
            .collect();
        // EWMH struts are measured from the layout's edges; the work area of `name` needs its own.
        let output = self.output_rect_on(name);
        let layout = crate::output_layout::layout_bounds(&self.pointer_layout).unwrap_or(output);
        crate::output_layout::struts_on_output(
            &self.pointer_layout,
            &self.layout_outputs,
            &self.primary_name,
            &owned,
            name,
        )
        .into_iter()
        .map(|strut| crate::output_layout::strut_to_output_edges(strut, layout, output))
        .filter_map(|strut| flamewm_window_core::strut::sanitize_strut(strut, None, size))
        .collect()
    }

    /// Output-local layout rect of `name`: its row in the placed layout, or the primary output.
    pub fn output_rect_on(&self, name: &str) -> Rect {
        self.layout_outputs
            .iter()
            .position(|n| n == name)
            .and_then(|index| self.pointer_layout.get(index).copied())
            .unwrap_or_else(|| self.output_rect())
    }

    /// Output-local layout rect of a live output handle: the same row lookup as
    /// [`Self::output_rect_on`], without allocating the output's name.
    pub fn output_rect_of_handle(&self, output: &Output) -> Rect {
        if output == &self.output {
            return self.output_rect_on(&self.primary_name);
        }
        self.layout_outputs
            .iter()
            .position(|name| self.output_handle_ref(name) == output)
            .and_then(|index| self.pointer_layout.get(index).copied())
            .unwrap_or_else(|| self.output_rect())
    }

    /// Work area of output `name`: its layer zone and the unmanaged struts whose window sits on it,
    /// lifted to layout coordinates. The Dock stays on the primary output.
    pub fn work_area_on(&self, name: &str) -> Rect {
        if name == self.primary_name {
            return self.work_area();
        }
        let out = self.output_handle(name);
        self.arrange_layers_if_dirty();
        let map = layer_map_for_output(&out);
        let zone = map.non_exclusive_zone();
        let zone = Rect::new(zone.loc.x, zone.loc.y, zone.size.w, zone.size.h);
        let output = self.output_rect_on(name);
        let struts = self.struts_on(name, (output.w, output.h));
        let zone = reserve_struts(zone, struts.into_iter());
        crate::output_layout::zone_in_layout(output, zone)
    }

    /// Full geometry of the output the window's rect sits on, the primary output when none does.
    ///
    /// Fullscreen uses this rect, not the work area: `KWin`'s `FullScreenArea` is `output->geometryF()`
    /// and ignores panels and struts, so a game gets the whole screen and a panel cannot sit over it.
    pub fn output_rect_of(&self, id: crate::model::WindowId) -> Rect {
        let Some(rect) = self.model.get(id).map(|w| w.rect) else {
            return self.output_rect();
        };
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.output_rect_on(name)
    }

    /// Output rect (global logical) that holds `rect`, the primary output when none does.
    /// Used for override-redirect windows, which have no model entry.
    pub fn output_rect_for_rect(&self, rect: Rect) -> Rect {
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.output_rect_on(name)
    }

    /// Name of the output the window's rect sits on, the primary output when none does.
    pub fn window_output_name(&self, id: crate::model::WindowId) -> &str {
        let rect = self.model.get(id).map_or(Rect::new(0, 0, 0, 0), |w| w.rect);
        crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        )
    }

    /// Work area of the output the window's rect sits on, the primary output when none does.
    pub fn work_area_of(&self, id: crate::model::WindowId) -> Rect {
        let Some(rect) = self.model.get(id).map(|w| w.rect) else {
            return self.work_area();
        };
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.work_area_on(name)
    }

    /// Work area of the output under the pointer, where snapping and move-snap apply.
    ///
    /// Runs on every pointer motion of a move/resize grab, so it stays allocation-free: the
    /// output's name is borrowed from the layout instead of being cloned into a `String`.
    pub fn pointer_work_area(&self) -> Rect {
        match crate::output_layout::output_at(&self.pointer_layout, self.pointer.x, self.pointer.y)
            .and_then(|index| self.layout_outputs.get(index))
        {
            Some(name) => self.work_area_on(name),
            None => self.work_area(),
        }
    }

    /// Refits placements on each output whose work area changed, once per change. Outputs whose
    /// work area is untouched keep their placements, so a strut on one output never moves another.
    pub(crate) fn reflow_if_work_area_changed(&mut self) {
        let primary = self.primary_name.clone();
        let mut names = self.layout_outputs.clone();
        if !names.contains(&primary) {
            names.push(primary);
        }
        let current: Vec<(String, Rect)> = names
            .iter()
            .map(|name| {
                let work = self.work_area_on(name);
                (name.clone(), work)
            })
            .collect();
        self.model.set_primary_output(&self.primary_name);
        for (name, work) in &current {
            self.model.record_work_area(name, *work);
        }
        self.model.retain_work_areas(&names);
        // An output that returned gets its suspended fullscreen windows back, re-requested with its
        // full rect (G05). Only the windows suspended on that output are touched.
        for name in &names {
            for id in self.model.suspended_fullscreen_on(name) {
                // Compositor re-request, not a client ask: must not set `fullscreen_requested`.
                self.reapply_fullscreen_on(id, Some(name.as_str()), true);
            }
        }
        let changed = changed_work_areas(&self.cached_work_areas, &current);
        self.cached_work_areas = current;
        // A shrunk or unplugged output can leave the pointer past its edge; keep it on screen. Clamp
        // against the whole layout, as pointer motion does, so a point on a secondary output stays.
        let (px, py) = outputs::pointer_after_reflow(
            (self.pointer.x, self.pointer.y),
            &self.pointer_layout,
            self.output_rect(),
        );
        self.pointer = Point::from((px, py));
        self.pointer_hit = None;
        let mut fitted = Vec::new();
        for (name, previous, work) in &changed {
            let rect = self.output_rect_on(name);
            // One pass classifies the managed stack for this output. The previous code walked the
            // whole stack three times and tested membership with `Vec::contains`, which made each
            // output's reflow O(windows²).
            let mut ids: Vec<WindowId> = Vec::new();
            let mut floating: Vec<WindowId> = Vec::new();
            let mut fullscreen: Vec<WindowId> = Vec::new();
            for window in self.model.managed() {
                if !self.rect_on_output(window.rect, name) {
                    continue;
                }
                ids.push(window.id);
                match window.mode {
                    Mode::Normal => floating.push(window.id),
                    Mode::Fullscreen => fullscreen.push(window.id),
                    Mode::Snapped(_) | Mode::Maximized => {}
                }
            }
            ids.sort_unstable();
            fitted.extend(refit_model_placements(
                &mut self.model,
                *previous,
                *work,
                |window| ids.binary_search(&window.id).is_ok(),
            ));
            // Fullscreen follows the whole output, not the work area the refit just laid out.
            for id in fullscreen {
                self.model.set_rect(id, rect);
                if !fitted.contains(&id) {
                    fitted.push(id);
                }
            }
            fitted.extend(
                floating
                    .into_iter()
                    .filter(|id| self.model.clamp_floating_window_into(*id, rect)),
            );
        }
        for id in fitted {
            self.apply_geometry(id);
        }
        if !changed.is_empty() {
            self.request_redraw();
        }
    }

    /// Whether `rect` sits on output `name`, by the same rule `work_area_of` applies.
    fn rect_on_output(&self, rect: Rect, name: &str) -> bool {
        crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        ) == name
    }

    /// Sends the configure a resize grab deferred. Called once per paint, so a burst of pointer
    /// motion between frames costs one configure.
    pub fn flush_pending_configure(&mut self) {
        // A client that acked off the commit path still gets exactly one final paint; an
        // unresponsive one is recovered by the bounded timer below.
        self.settle_geometry_transaction(Instant::now());
        if self.grab.is_none() {
            // A finished (or cancelled) drag must not leave a trailing slot for the next one;
            // release already committed the final geometry and asked for its paint.
            let mut gate = self.resize_pacing.get();
            gate.clear();
            self.resize_pacing.set(gate);
        }
        let Some(id) = self.pending_configure else {
            return;
        };
        if self.resize_configure_held(id) {
            // The client still owes the ack for its last size: keep the newest geometry queued. No
            // poll timer: the next flush comes from the ack's paint or the geometry deadline timer.
            return;
        }
        self.pending_configure = None;
        self.apply_geometry(id);
    }

    /// True while an interactive resize of `id` must hold its next configure: the client has not yet
    /// acknowledged a configure we already sent, and a newer size would only queue behind it. A
    /// release clears `grab` first, so the final size is never held.
    fn resize_configure_held(&self, id: WindowId) -> bool {
        if !matches!(self.grab, Some(Grab::Resize { id: grabbed, .. }) if grabbed == id) {
            return false;
        }
        // The hold lasts only while the tracked configure is outstanding. Its ack or the geometry
        // deadline (`GEOMETRY_ACK_TIMEOUT`, settled before this check) releases it, so an
        // unresponsive client can never hold the final size past that bound.
        if self.geometry_txn.waiting_id() != Some(id) {
            return false;
        }
        let Some(surface) = self.toplevel(id) else {
            return false;
        };
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .is_some_and(|data| {
                    data.lock()
                        .is_ok_and(|role| !role.pending_configures().is_empty())
                })
        })
    }

    /// True when `surface` belongs to the window whose geometry configure is still awaited. Other
    /// surfaces (layers, popups, other windows) must not settle that transaction.
    ///
    /// Compares against the awaited window's live surface from `window_wl_surface`, the same
    /// toplevel-or-X11 source that `window_for_surface` scans, but by id instead of a full scan.
    /// A surface stored at `begin` would go stale: an X11 window may gain its `wl_surface` later.
    pub(crate) fn geometry_awaits_surface(&self, surface: &WlSurface) -> bool {
        let Some(waiting) = self.geometry_txn.waiting_id() else {
            return false;
        };
        self.window_wl_surface(waiting)
            .is_some_and(|own| own == *surface)
    }

    /// Records the one configure that is now outstanding and arms its bounded recovery timer.
    fn note_geometry_configure(&mut self, id: WindowId, key: GeometryKey, serial: Serial) {
        self.geometry_txn
            .begin(id, key, u32::from(serial), Instant::now());
        self.arm_geometry_timeout(GEOMETRY_ACK_TIMEOUT);
    }

    fn arm_geometry_timeout(&mut self, wait: Duration) {
        if self.geometry_timer_armed.replace(true) {
            return;
        }
        let inserted = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                state.geometry_timer_armed.set(false);
                let now = Instant::now();
                state.settle_geometry_transaction(now);
                // Settle only requests a repaint. When the deadline settled the transaction and a
                // newer size is queued, send it now: flush re-enters settle as a no-op (nothing is
                // waiting any more), and it cannot re-arm a hold that is not outstanding.
                if needs_flush_after_deadline(
                    state.pending_configure.is_some(),
                    !state.geometry_txn.is_waiting(),
                ) {
                    state.flush_pending_configure();
                }
                // An older timer can fire inside a newer configure's window (it was armed before that
                // configure began). Re-arm for the rest of this configure's own deadline, so the bound
                // holds for every configure and no hold waits on a poll.
                if let Some(left) = state.geometry_txn.remaining(now) {
                    state.arm_geometry_timeout(left);
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if inserted.is_err() {
            self.geometry_timer_armed.set(false);
            // A timer that cannot be installed must not become an unbounded wait.
            self.geometry_txn.finish();
            self.request_redraw();
        }
    }

    /// Keeps the drawn frame of `id` until the client answers with the new size.
    fn hold_geometry(&mut self, id: WindowId) {
        let Some(target) = self.model.get(id).map(crate::geometry_hold::Geom::of) else {
            return;
        };
        let buffer = self.window_buffer_size(id);
        // A repeat of the held target keeps its armed timer and deadline: no second timer.
        let repeat = self.holds.is_sent(id, target);
        if !self.holds.request(id, target, buffer, Instant::now()) || repeat {
            return;
        }
        // Each new target gets its own bound. A timer that cannot be installed means no hold.
        let timer = smithay::reexports::calloop::timer::Timer::from_duration(
            crate::geometry_hold::HOLD_TIMEOUT,
        );
        let inserted = self.loop_handle.insert_source(timer, |_, (), state| {
            if state.holds.expire(Instant::now()) {
                state.request_redraw();
            }
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
        if inserted.is_err() {
            self.holds.forget(id);
        }
    }

    fn window_buffer_size(&self, id: WindowId) -> Option<(i32, i32)> {
        let surface = self.window_wl_surface(id)?;
        smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |state| {
            state.surface_size().map(|size| (size.w, size.h))
        })
        .flatten()
    }

    /// Shows a held window at its new geometry once its commit answers the request.
    pub(crate) fn release_geometry_hold(&mut self, surface: &WlSurface) {
        let Some(id) = self.window_for_surface(surface) else {
            return;
        };
        if !self.holds.is_held(id) {
            return;
        }
        let Some(current) = self.model.get(id).map(crate::geometry_hold::Geom::of) else {
            return;
        };
        let acked = self.toplevel(id).map(|toplevel| {
            with_states(toplevel.wl_surface(), |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|data| data.lock().ok())
                    .is_some_and(|data| data.pending_configures().is_empty())
            })
        });
        let buffer = self.window_buffer_size(id);
        if self.holds.committed(id, acked, buffer, current) {
            self.request_redraw();
        }
    }

    /// True when Smithay no longer lists the tracked serial as unacknowledged.
    fn geometry_configure_acked(&self, id: WindowId, serial: Option<u32>) -> bool {
        let Some(serial) = serial else {
            return true;
        };
        let Some(surface) = self.toplevel(id) else {
            return true;
        };
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().ok())
                .is_some_and(|data| {
                    !data
                        .pending_configures()
                        .iter()
                        .any(|configure| u32::from(configure.serial) == serial)
                })
        })
    }

    /// Completes a geometry transaction on ack, surface destruction or the bounded deadline.
    /// Final model state is already installed; only the deferred repaint happens here.
    pub(crate) fn settle_geometry_transaction(&mut self, now: Instant) {
        let Some(id) = self.geometry_txn.waiting_id() else {
            return;
        };
        let serial = self.geometry_txn.waiting_serial();
        let done = self.geometry_txn.expired(now)
            || self.toplevel(id).is_none()
            || self.geometry_configure_acked(id, serial);
        if !done {
            return;
        }
        self.geometry_txn.finish();
        // Ack or deadline: the fullscreen request settles either way, keeping the last valid rect.
        self.model.settle_fullscreen(id);
        self.request_redraw();
    }

    /// Pushes the model rectangle, state flags and server-side decoration mode to the client.
    ///
    /// Returns `true` when a configure was sent and its repaint was deferred until ack/timeout.
    pub fn apply_geometry(&mut self, id: WindowId) -> bool {
        self.apply_geometry_with(id, false)
    }

    /// Answers a client's own state request (fullscreen or unfullscreen) with a configure for the
    /// current model, even when the model did not change (no-op or refused request). A client that
    /// asked for a state waits for the configure, so it is never skipped.
    pub fn answer_geometry_request(&mut self, id: WindowId) -> bool {
        self.apply_geometry_with(id, true)
    }

    fn apply_geometry_with(&mut self, id: WindowId, force: bool) -> bool {
        let Some(managed) = self.model.get(id) else {
            self.geometry_txn.forget(id);
            return false;
        };
        // Copy the few fields used below instead of cloning the whole `Managed` (which owns its
        // output name): the borrow also has to end before `settle_fullscreen` takes `&mut self`.
        let mode = managed.mode;
        let rect = managed.rect;
        let client_side = managed.client_side;
        let fullscreen_pending = managed.fullscreen_phase == crate::model::FullscreenPhase::Pending;
        let advertised = managed.fullscreen_advertised();
        let activated = self.focused == Some(id);
        if let Some(window) = self.x11_window(id).cloned() {
            let _ = window.set_activated(activated);
            let maximized = mode == Mode::Maximized;
            if window.is_maximized() != maximized {
                let _ = window.set_maximized(maximized);
            }
            let fullscreen = mode == Mode::Fullscreen;
            if window.is_fullscreen() != fullscreen {
                let _ = window.set_fullscreen(fullscreen);
            }
            let current = window.geometry();
            // Entering fullscreen sizes the window to the whole output: a window that was maximized
            // keeps its work-area size otherwise and leaves the taskbar strip and a right edge gap
            // uncovered. After entry a client that picks its own mode keeps that size, and the
            // stretch fills the output. Every other X11 window takes the managed rect.
            // The model is logical; X11 takes native pixels (logical times the client scale).
            let native = crate::xwayland::logical_to_x11(
                Rectangle::new((rect.x, rect.y).into(), (rect.w, rect.h).into()),
                self.xwayland_scale(),
            );
            let size = x11_target_size(
                fullscreen,
                fullscreen_pending,
                (current.size.w, current.size.h),
                (native.size.w, native.size.h),
            );
            let target = Rectangle::<i32, Logical>::new(native.loc, Size::from(size));
            // ConfigureWindow is an X round trip: a focus-only update (activated) leaves the
            // geometry untouched and must not send it again.
            if current != target {
                self.hold_geometry(id);
                // Record the send, as `configure_x11` does: a later repeat of this rect must not be
                // judged against a stale cached rect.
                if window.configure(target).is_ok()
                    && let Some(props) = self.props.as_ref()
                {
                    props.note_configure(window.window_id(), target);
                }
            }
            // X11 has no configure ack; its final state is applied on this call.
            self.model.settle_fullscreen(id);
            return false;
        }
        let Some(surface) = self.toplevel(id).cloned() else {
            self.geometry_txn.forget(id);
            return false;
        };
        // Only an explicit request is advertised as xdg `fullscreen`; a borderless placement fills
        // the output without that state.
        let key = GeometryKey::new(
            (rect.w, rect.h),
            activated,
            mode == Mode::Maximized,
            advertised,
            client_side,
        );
        // Smithay still sends the mandatory initial configure; afterwards an identical key is a
        // duplicate round trip, even when several callers apply the same model change in one turn.
        if geometry_configure_skipped(
            force,
            surface.has_pending_changes(),
            self.geometry_txn.is_duplicate(id, key),
        ) {
            return false;
        }
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((rect.w, rect.h)));
            state.decoration_mode = Some(decoration_mode_for(client_side));
            set_state(&mut state.states, xdg_toplevel::State::Activated, activated);
            set_state(
                &mut state.states,
                xdg_toplevel::State::Maximized,
                mode == Mode::Maximized,
            );
            set_state(
                &mut state.states,
                xdg_toplevel::State::Fullscreen,
                advertised,
            );
        });
        // A forced answer sends its configure even when Smithay has nothing pending, so the client
        // always gets the reply to its newest request.
        let sent = if force {
            Some(surface.send_configure())
        } else {
            surface.send_pending_configure()
        };
        if let Some(serial) = sent {
            self.hold_geometry(id);
            self.note_geometry_configure(id, key, serial);
            true
        } else {
            // Smithay coalesced this into a state the client already owes or has acked.
            self.geometry_txn.note_current(id, key);
            self.model.settle_fullscreen(id);
            false
        }
    }

    pub fn layer_initial_configure_sent(surface: &WlSurface) -> bool {
        with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .is_none_or(|data| data.lock().map_or(true, |d| d.initial_configure_sent))
        })
    }

    /// Compositor state for a client: our own clients carry `ClientState`, `XWayland` carries its own.
    pub fn client_compositor_state(client: &Client) -> &CompositorClientState {
        if let Some(data) = client.get_data::<ClientState>() {
            return &data.compositor;
        }
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        missing_client_compositor_state()
    }

    /// Advertise `wp_linux_drm_syncobj_v1` against the live scanout card. Called from the DRM paint
    /// path, so renderer rebuild/resume automatically retargets imported timelines to the new fd.
    #[cfg(feature = "drm")]
    pub(crate) fn ensure_drm_syncobj(&mut self, device: &smithay::backend::drm::DrmDeviceFd) {
        use smithay::wayland::drm_syncobj::DrmSyncobjState;
        if self.drm_syncobj.is_none() {
            let state = DrmSyncobjState::new::<State>(&self.display, device.clone());
            self.drm_syncobj = Some(state);
            self.drm_syncobj_device = Some(device.clone());
        } else if self.drm_syncobj_device.as_ref() != Some(device) {
            if let Some(state) = self.drm_syncobj.as_mut() {
                state.update_device(device.clone());
            }
            self.drm_syncobj_device = Some(device.clone());
        }
    }

    /// Withdraw the global when the scanout card is gone; clients must fall back to implicit sync.
    #[cfg(feature = "drm")]
    pub(crate) fn disable_drm_syncobj(&mut self) {
        if let Some(state) = self.drm_syncobj.take() {
            let global = state.into_global();
            self.display.remove_global::<State>(global);
        }
        self.drm_syncobj_device = None;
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
mod paint_queue_tests {
    use super::{MAX_PENDING_PAINT_ITEMS, has_paint_queue_room};

    #[test]
    fn paint_queue_refuses_overflow() {
        assert!(has_paint_queue_room(MAX_PENDING_PAINT_ITEMS - 1));
        assert!(!has_paint_queue_room(MAX_PENDING_PAINT_ITEMS));
        assert!(!has_paint_queue_room(MAX_PENDING_PAINT_ITEMS + 1));
    }
}

#[cfg(test)]
mod geometry_answer_tests {
    use super::{
        GeometryKey, GeometryTransaction, geometry_configure_skipped, needs_flush_after_deadline,
    };

    #[test]
    fn deadline_flushes_only_a_queued_size_whose_transaction_settled() {
        assert!(needs_flush_after_deadline(true, true));
        assert!(
            !needs_flush_after_deadline(true, false),
            "ack still owed: keep holding"
        );
        assert!(!needs_flush_after_deadline(false, true), "nothing queued");
        assert!(!needs_flush_after_deadline(false, false));
    }
    use crate::model::WindowId;

    fn key(w: i32) -> GeometryKey {
        GeometryKey::new((w, 1080), true, false, true, false)
    }

    #[test]
    fn a_plain_reapply_of_the_sent_geometry_is_skipped() {
        assert!(geometry_configure_skipped(false, false, true));
    }

    #[test]
    fn a_forced_answer_is_never_skipped() {
        // A no-op or refused fullscreen request must still get its configure, even when identical.
        assert!(!geometry_configure_skipped(true, false, true));
        assert!(!geometry_configure_skipped(true, false, false));
        assert!(!geometry_configure_skipped(true, true, true));
    }

    #[test]
    fn a_changed_or_pending_geometry_is_never_skipped() {
        assert!(!geometry_configure_skipped(false, true, true));
        assert!(!geometry_configure_skipped(false, false, false));
    }

    #[test]
    fn a_refused_request_keeps_the_last_sent_key_for_the_answer() {
        // The refused fullscreen answer re-sends the last valid key; the txn records that key as sent.
        let mut txn = GeometryTransaction::default();
        let id: WindowId = WindowId::default();
        txn.note_current(id, key(1920));
        assert!(txn.is_duplicate(id, key(1920)));
        assert!(!geometry_configure_skipped(
            true,
            false,
            txn.is_duplicate(id, key(1920))
        ));
    }
}

#[cfg(test)]
mod primary_work_area_tests {
    use super::*;

    const OUTPUT: Rect = Rect::new(0, 0, 1280, 800);

    fn inside(rect: Rect) -> bool {
        rect.w >= 0
            && rect.h >= 0
            && rect.x >= 0
            && rect.y >= 0
            && rect.x + rect.w <= OUTPUT.w
            && rect.y + rect.h <= OUTPUT.h
    }

    #[test]
    fn wrapped_negative_zone_falls_back_to_the_full_output() {
        // Negative y and height from a hostile exclusive_zone: no usable zone, so full output.
        assert_eq!(
            primary_work_area(OUTPUT, Rect::new(0, -40, 1280, -800), &[], None),
            OUTPUT
        );
    }

    #[test]
    fn hostile_strut_near_i32_max_keeps_the_area_inside_the_output() {
        let struts = [[0, 0, i32::MAX, i32::MAX]];
        let area = primary_work_area(OUTPUT, Rect::new(0, 0, 1280, 800), &struts, None);
        assert!(inside(area), "{area:?} escaped the output");
        assert_eq!(area.h, 0);
    }

    #[test]
    fn healthy_zone_passes_through_unchanged() {
        let zone = Rect::new(0, 32, 1280, 768);
        assert_eq!(primary_work_area(OUTPUT, zone, &[], None), zone);
    }
}

#[cfg(test)]
mod dock_work_area_tests {
    use super::*;
    use flamewm_window_core::dock_reserve::{ReserveEdge, dock_extent};

    const OUTPUT: Rect = Rect::new(0, 0, 1280, 800);

    /// The `work_area()` pipeline with the unmanaged struts (already sanitized) and the Dock.
    fn work_area(zone: Rect, struts: &[[i32; 4]], dock: Option<(ReserveEdge, i32)>) -> Rect {
        work_area_with_dock(zone, struts, dock)
    }

    #[test]
    fn dock_strut_on_its_edge_is_not_reserved_twice() {
        // Bottom Dock at 58 px publishes its strut as [l, r, t, b] = [0, 0, 0, 58].
        let dock = Some((ReserveEdge::Bottom, dock_extent(32)));
        assert_eq!(
            work_area(OUTPUT, &[[0, 0, 0, dock_extent(32)]], dock),
            Rect::new(0, 0, 1280, 800 - dock_extent(32))
        );
    }

    #[test]
    fn dock_strut_with_a_taskbar_reserves_the_edge_once() {
        // Taskbar 44 px and Dock strut 58 px on the same edge: max per edge gives 58, not 102.
        let struts = [[0, 0, 0, 44], [0, 0, 0, dock_extent(32)]];
        let dock = Some((ReserveEdge::Bottom, dock_extent(32)));
        assert_eq!(
            work_area(OUTPUT, &struts, dock),
            Rect::new(0, 0, 1280, 800 - dock_extent(32))
        );
    }

    #[test]
    fn dock_stacks_above_a_bottom_taskbar() {
        let taskbar = [[0, 0, 0, 44]];
        let work = work_area(
            OUTPUT,
            &taskbar,
            Some((ReserveEdge::Bottom, dock_extent(48))),
        );
        assert_eq!(work, Rect::new(0, 0, 1280, 800 - 44 - dock_extent(48)));
    }

    #[test]
    fn dock_alone_cuts_only_its_edge() {
        let work = work_area(OUTPUT, &[], Some((ReserveEdge::Left, dock_extent(48))));
        assert_eq!(
            work,
            Rect::new(dock_extent(48), 0, 1280 - dock_extent(48), 800)
        );
    }

    #[test]
    fn hidden_dock_and_no_taskbar_leave_the_output_whole() {
        assert_eq!(work_area(OUTPUT, &[], None), OUTPUT);
    }

    #[test]
    fn taskbar_on_each_edge_cuts_only_its_own_side() {
        assert_eq!(
            work_area(OUTPUT, &[[0, 0, 44, 0]], None),
            Rect::new(0, 44, 1280, 756),
            "top"
        );
        assert_eq!(
            work_area(OUTPUT, &[[0, 0, 0, 44]], None),
            Rect::new(0, 0, 1280, 756),
            "bottom"
        );
        assert_eq!(
            work_area(OUTPUT, &[[72, 0, 0, 0]], None),
            Rect::new(72, 0, 1208, 800),
            "left"
        );
        assert_eq!(
            work_area(OUTPUT, &[[0, 72, 0, 0]], None),
            Rect::new(0, 0, 1208, 800),
            "right"
        );
    }

    #[test]
    fn fullscreen_reflows_above_a_taskbar_that_appears_later() {
        // Fullscreen starts on the bare output, then a bottom taskbar reserves its strip.
        let mut model = WindowModel::new(1);
        model.configure(false, 0);
        model.add(1, Rect::new(80, 80, 600, 400), 0);
        model.set_fullscreen(1, OUTPUT, true);
        assert_eq!(model.get(1).unwrap().rect, OUTPUT);

        let work = work_area(OUTPUT, &[[0, 0, 0, 44]], None);
        assert_eq!(
            refit_model_placements(&mut model, OUTPUT, work, |_| true),
            vec![1]
        );
        // Fullscreen covers the whole output: a taskbar appearing later does not shrink the game.
        assert_eq!(model.get(1).unwrap().rect, OUTPUT);
        assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
    }

    /// `KWin`'s `Workspace::rearrange` keeps one client area per screen and reports only the
    /// screens whose area changed. A panel on output B must reflow B alone, not output A.
    #[test]
    fn strut_on_the_secondary_output_reflows_only_that_output() {
        let primary = Rect::new(0, 0, 1280, 800);
        let secondary = Rect::new(1280, 0, 1920, 1080);
        let secondary_with_panel = Rect::new(1280, 0, 1920, 1036);
        let previous = [("A".to_owned(), primary), ("B".to_owned(), secondary)];
        let current = [
            ("A".to_owned(), primary),
            ("B".to_owned(), secondary_with_panel),
        ];
        assert_eq!(
            changed_work_areas(&previous, &current),
            vec![("B".to_owned(), secondary, secondary_with_panel)]
        );
    }
}

#[cfg(test)]
mod x11_target_size_tests {
    use super::x11_target_size;

    #[test]
    fn entering_fullscreen_covers_the_output_not_the_old_work_area() {
        assert_eq!(
            x11_target_size(true, true, (1920, 1040), (1920, 1080)),
            (1920, 1080)
        );
    }

    #[test]
    fn a_fullscreen_client_keeps_its_own_mode_after_entry() {
        assert_eq!(
            x11_target_size(true, false, (800, 600), (1920, 1080)),
            (800, 600)
        );
        assert_eq!(
            x11_target_size(true, false, (0, 0), (1920, 1080)),
            (1920, 1080)
        );
    }

    #[test]
    fn windowed_x11_takes_the_managed_rect() {
        assert_eq!(
            x11_target_size(false, false, (800, 600), (640, 480)),
            (640, 480)
        );
    }
}

#[cfg(test)]
mod missing_client_state_tests {
    use super::missing_client_compositor_state;

    #[test]
    fn missing_client_data_falls_back_to_one_shared_default() {
        let first = std::ptr::from_ref(missing_client_compositor_state());
        let second = std::ptr::from_ref(missing_client_compositor_state());
        assert_eq!(first, second);
    }
}

#[cfg(test)]
mod geometry_transaction_tests {
    use std::time::{Duration, Instant};

    use super::{GEOMETRY_ACK_TIMEOUT, GeometryKey, GeometryTransaction};

    #[test]
    fn repeated_identical_geometry_is_suppressed_until_state_changes() {
        let start = Instant::now();
        let key = GeometryKey::new((800, 600), true, false, false, false);
        let mut txn = GeometryTransaction::default();

        assert!(!txn.is_duplicate(7, key));
        txn.begin(7, key, 41, start);
        assert!(txn.is_duplicate(7, key));
        assert!(txn.is_waiting());
        assert_eq!(txn.waiting_id(), Some(7));

        // A second caller applying the same model state must not send another configure.
        txn.note_current(7, key);
        assert!(txn.is_duplicate(7, key));

        let resized = GeometryKey::new((1024, 768), true, false, false, false);
        assert!(!txn.is_duplicate(7, resized));
        txn.begin(7, resized, 42, start);
        assert!(txn.is_duplicate(7, resized));
    }

    #[test]
    fn unacknowledged_configure_recovers_at_the_deadline() {
        let start = Instant::now();
        let key = GeometryKey::new((800, 600), false, true, false, false);
        let mut txn = GeometryTransaction::default();
        txn.begin(9, key, 43, start);

        assert!(!txn.expired(start));
        assert!(
            !txn.expired(
                (start + GEOMETRY_ACK_TIMEOUT)
                    .checked_sub(Duration::from_millis(1))
                    .unwrap()
            )
        );
        assert!(txn.expired(start + GEOMETRY_ACK_TIMEOUT));

        txn.finish();
        assert!(!txn.is_waiting());
        assert_eq!(txn.waiting_id(), None);
        // A late ack cannot revive the finished transaction or send a duplicate configure.
        assert!(txn.is_duplicate(9, key));
    }

    #[test]
    fn a_stale_timer_wake_leaves_the_newer_configure_its_full_deadline() {
        let start = Instant::now();
        let key = GeometryKey::new((800, 600), false, true, false, false);
        let mut txn = GeometryTransaction::default();
        txn.begin(9, key, 44, start);

        // A timer armed for an older configure fires 100 ms into this one's window.
        let wake = start + Duration::from_millis(100);
        assert!(!txn.expired(wake));
        assert_eq!(
            txn.remaining(wake),
            Some(
                GEOMETRY_ACK_TIMEOUT
                    .checked_sub(Duration::from_millis(100))
                    .unwrap()
            )
        );
        assert_eq!(txn.remaining(start + GEOMETRY_ACK_TIMEOUT), None);
    }

    #[test]
    fn destroyed_window_drops_its_waiting_configure() {
        let key = GeometryKey::new((640, 480), true, false, true, false);
        let mut txn = GeometryTransaction::default();
        txn.begin(11, key, 44, Instant::now());
        assert!(txn.is_waiting());

        txn.forget(11);
        assert!(!txn.is_waiting());
        assert!(!txn.is_duplicate(11, key));
    }

    #[test]
    fn hiding_one_window_does_not_cancel_another_windows_configure() {
        let key = GeometryKey::new((640, 480), true, false, false, false);
        let mut txn = GeometryTransaction::default();
        txn.begin(12, key, 45, Instant::now());

        // Refocus may already have issued a configure to the next visible window.
        txn.forget(11);
        assert_eq!(txn.waiting_id(), Some(12));
        txn.forget(12);
        assert!(!txn.is_waiting());
    }
}

#[cfg(test)]
mod surface_window_cache_tests {
    use super::SurfaceWindowLookup::{Hit, Miss};
    use super::{CachedSurfaceWindow, SURFACE_WINDOW_CACHE_MAX, SurfaceWindowCache};

    fn entry(
        window: Option<u64>,
        revision: u64,
        count: usize,
        pending: usize,
    ) -> CachedSurfaceWindow {
        CachedSurfaceWindow {
            window,
            model_revision: revision,
            managed_count: count,
            pending_associations: pending,
        }
    }

    #[test]
    fn map_populates_and_unmap_changes_invalidate_the_answer() {
        let mut cache = SurfaceWindowCache::<u64>::default();
        cache.insert(7, entry(Some(3), 5, 2, 0));
        assert_eq!(cache.get(&7, 5, 2), Hit(Some(3)));
        // A stale model revision (workspace, minimise, destroy) or a changed managed set must not
        // answer from the cache, even though the surface id is unchanged.
        assert_eq!(cache.get(&7, 6, 2), Miss);
        assert_eq!(cache.get(&7, 5, 1), Miss);
        assert_eq!(cache.get(&8, 5, 2), Miss);
    }

    #[test]
    fn invalidation_removes_one_surface_and_clear_removes_all() {
        let mut cache = SurfaceWindowCache::<u64>::default();
        cache.insert(7, entry(Some(3), 1, 2, 0));
        cache.insert(8, entry(None, 1, 2, 0));
        cache.invalidate(&7);
        assert_eq!(cache.get(&7, 1, 2), Miss);
        assert_eq!(cache.get(&8, 1, 2), Hit(None));
        cache.clear();
        assert_eq!(cache.get(&8, 1, 2), Miss);
        assert!(cache.is_empty());
    }

    #[test]
    fn pending_x11_association_keeps_the_answer_provisional() {
        let mut cache = SurfaceWindowCache::<u64>::default();
        // An unassociated X11 surface can still be answered `None`; once it associates, that same
        // surface gains an owner without any model revision or window-count change.
        cache.insert(7, entry(None, 1, 2, 1));
        assert_eq!(cache.get(&7, 1, 2), Miss, "provisional answer is a miss");
        cache.insert(7, entry(Some(9), 1, 2, 0));
        assert_eq!(cache.get(&7, 1, 2), Hit(Some(9)));
    }

    #[test]
    fn repeat_commits_do_not_rescan_managed_windows() {
        let mut cache = SurfaceWindowCache::<u64>::default();
        let mut scans = 0;
        let mut lookup = |key: u64, revision: u64, count: usize| -> Option<u64> {
            if let Hit(window) = cache.get(&key, revision, count) {
                return window;
            }
            scans += 1;
            let found = (key == 7).then_some(3);
            cache.insert(key, entry(found, revision, count, 0));
            found
        };
        for _ in 0..20 {
            assert_eq!(lookup(7, 1, 2), Some(3));
            assert_eq!(lookup(8, 1, 2), None);
        }
        assert_eq!(scans, 2, "one scan per distinct surface, repeats are O(1)");
    }

    #[test]
    fn cache_is_bounded() {
        let mut cache = SurfaceWindowCache::<u64>::default();
        for key in 0..(SURFACE_WINDOW_CACHE_MAX as u64 + 5) {
            cache.insert(key, entry(Some(key + 100), 1, 2, 0));
        }
        assert!(cache.len() <= SURFACE_WINDOW_CACHE_MAX);
        // The oldest entries were dropped when the bound was hit.
        assert_eq!(cache.get(&0, 1, 2), Miss);
    }
}

#[cfg(test)]
mod foreign_redaction_tests {
    use super::*;

    fn facts(title: &str, app_id: &str) -> ToplevelFacts {
        ToplevelFacts {
            title: title.to_owned(),
            app_id: app_id.to_owned(),
        }
    }

    #[test]
    fn unlocked_facts_pass_through_unchanged() {
        assert_eq!(
            foreign_facts_visible(false, &facts("Firefox", "firefox")).into_owned(),
            facts("Firefox", "firefox")
        );
    }

    #[test]
    fn locked_facts_are_blanked() {
        assert_eq!(
            foreign_facts_visible(true, &facts("Firefox", "firefox")).into_owned(),
            ToplevelFacts::default()
        );
    }

    #[test]
    fn lock_then_unlock_produces_blank_then_real_delta() {
        let real = facts("term", "foot");
        let mut sent = foreign_facts_visible(false, &real).into_owned();
        let locked_shown = foreign_facts_visible(true, &real);
        assert!(!diff_toplevel_facts(&sent, &locked_shown).is_empty());
        sent = locked_shown.into_owned();
        let unlocked_shown = foreign_facts_visible(false, &real);
        let delta = diff_toplevel_facts(&sent, &unlocked_shown);
        assert!(delta.title && delta.app_id);
    }
}

#[cfg(test)]
mod tests;
