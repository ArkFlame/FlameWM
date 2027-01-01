//! Tty backend (cargo feature `drm`): logind session, udev device discovery, DRM/KMS outputs
//! through a GBM-backed `DrmCompositor`, GLES on EGL/GBM, libinput and VT switching.
//! Selected at runtime with `FLAMEWM_WAYLAND_BACKEND=drm`.
//!
//! Scope: the first connected connector drives `State::output`; further connectors show the same
//! scene. Frames are paced by vblank events. Hotplug rescans the primary GPU on udev change events.
//! The pointer is the client's cursor surface or a themed xcursor image (`crate::cursor`), drawn as
//! `Kind::Cursor` so the `DrmCompositor` can put it on the hardware cursor plane.
//!
//! # Frame scheduling
//!
//! Nothing paints unless somebody asked for it: `State::request_full_redraw` sets a coalescing
//! dirty flag and pings the calloop waker installed here, and the per-output rules live in
//! `state::plan_frame`/`state::OutputFrames` so they are testable without a GPU. There is no
//! periodic repaint: idle means zero paints, and the only paint-related timer is a bounded retry for a
//! real sync or buffer error (the session poll and the one startup deadline never paint). A vblank
//! clears `queued` before the next plan, so a request that arrives while a frame is in flight is
//! deferred to that vblank instead of being dropped.
//!
//! # The GPU sync contract
//!
//! `DrmCompositor::render_frame` returns a `RenderFrameResult` whose `needs_sync()` is true when KMS
//! cannot be made to wait for our rendering itself (no explicit fencing, or a sync point that cannot
//! be exported as a native fence). Smithay's contract for that case is explicit — see the docs of
//! `DrmCompositor::queue_frame`/`commit_frame` (`smithay-0.7.0/src/backend/drm/compositor/mod.rs:2424`
//! and `:2474`) and of `RenderFrameResult::needs_sync`
//! (`smithay-0.7.0/src/backend/drm/compositor/frame_result.rs:59`): the caller must synchronize
//! before it renders or submits again. `anvil` does exactly that in `anvil/src/udev.rs:1641-1643`
//! (`PrimaryPlaneElement::Swapchain(element) => element.sync.wait()`).
//!
//! By default the frame's `SyncPoint` (`PrimarySwapchainElement::sync`, `frame_result.rs:435`) is not
//! waited on by the compositor thread (`RENDER_PATH_V2` S3, `docs/fusion/hunks/async-fence.md`
//! Mode A). `FLAMEWM_ASYNC_FENCE=0` restores `sync::frame_sync_wait`, a bounded blocking
//! `client_wait` on the loop thread, up to about 1-2 vblanks. In async mode an
//! unsignaled `EGLFence` is exported as a `sync_file` (`EGLFence::export`) and watched by a calloop
//! source (`sync::watch_render_fence`); the frame is **not** queued until the fence is ready, because
//! an atomic commit cannot be retracted once it carries a fence. When the source fires, the held frame
//! is queued as-is (`submit_held_frame`, same-frame submit); only a
//! refused or errored submit repaints through the planner at its `FrameClock` deadline. A hung guard
//! (fence still unsignaled after `HUNG_FENCE_GUARD`) never queues: it repaints once, because the
//! unsignaled fence must not be carried by a commit. Only an unexportable fence keeps the
//! bounded legacy `EGLFence::client_wait` (`sync::frame_sync_wait`). Skipping the fence entirely is
//! what produces the repeated buffer/IO errors that end in a wedged pipeline and a black screen.
//! A late fence is not a device loss: nothing resets on lateness.
//!
//! # Input
//!
//! libinput comes up at init, before the first frame, exactly like anvil. `TakeControl` makes
//! logind switch the VT to `KD_GRAPHICS` with the kernel keyboard set to `K_OFF`, so from that moment
//! only this compositor can turn Ctrl+Alt+Fn into a VT switch; keeping input down until a frame is
//! presented only meant that any startup stall left the machine without a keyboard.
//!
//! # Queue, present, and the escape hatch
//!
//! Two boundaries, and only the second one is readiness (see `crate::startup`):
//!
//! * A successful `DrmCompositor::queue_frame` means the atomic commit was handed to KMS. It emits
//!   `stage=firstframe status=ok code=7` — diagnostic only. It starts nothing, it grabs nothing and
//!   it does **not** cancel the startup deadline: a queued flip can still never complete, and a
//!   compositor that treats "queued" as "on screen" holds DRM master and the keyboard in front of a
//!   black panel.
//! * The vblank whose `DrmCompositor::frame_submitted()` answers `Some(..)` means that flip completed.
//!   It emits `stage=presented status=ok code=8` exactly once and cancels the deadline. A vblank for a CRTC without a queued flip, or while the session is paused, satisfies
//!   nothing.
//!
//! One bounded deadline (8 s, `startup::FIRST_FRAME_DEADLINE`) is armed when the backend initialises
//! and is cancelled by nothing but a presented frame. When it fires, the session is unrecoverable in
//! place — the CRTC is ours and nothing is on it — so it reports itself, stops the loop and lets
//! `main` exit non-zero, which tears the backend down (`device.pause`, `ReleaseControl`) and gives the VT back. The reason distinguishes
//! `detail=no_first_queue` (nothing ever reached KMS) from `detail=pageflip_timeout` (a flip was
//! queued and never completed, the black-panel case), with the counters, the CRTC, the elapsed time
//! and the last render error.
//!
//! # Session
//!
//! logind pause/resume events are drained by the poll timer, never from a paint, so
//! `PauseDeviceComplete` is sent from that callback once scanout has stopped. A resume reclaims
//! master on the descriptor we already hold when logind hands back the same card, and rebuilds
//! device, GBM, EGL, renderer and outputs from the new descriptor when it does not.
//!
//! Only pauses of the scanout card stop the session. logind pauses input nodes on a VT switch and
//! sends `gone` for every `ReleaseDevice`, including the nodes libinput opens and closes while it
//! probes the seat; treating those as a session pause blanked the panel and suspended input for good.
//!
//! `LogindSession::new` activates the session and fails when it cannot, so `init` refuses to take DRM
//! master on an inactive session (see the `is_active` check there).
//!
//! # GPU selection and partial bring-up
//!
//! The boot GPU is opened first and used as soon as it reports a connected connector. Only when it
//! has nothing connected are the seat's other GPUs probed and the first one with a connected
//! internal panel picked (see `state::pick_gpu`), which is what a hybrid laptop whose panel hangs
//! off the non-boot card needs. A connector that cannot be set up is skipped and logged, never
//! fatal: startup fails only when zero outputs were created.
//!
//! # Client GPU buffers
//!
//! Client GPU buffers: `dmabuf::init` binds the renderer's EGL display to the `wl_display` and offers
//! `zwp_linux_dmabuf_v1` with the renderer's formats; imports queued by the handler are settled in
//! `paint`. Without a render node or importable RGB formats no global is offered and clients stay
//! on `wl_shm`.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use flamewm_api::settings::ZOOM_LEVEL_MIN;
use flamewm_reactor::BorrowedRawFd;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Buffer, Format, Fourcc};
use smithay::backend::drm::compositor::{
    DrmCompositor, FrameError, FrameFlags, PrimaryPlaneElement, RenderFrameError, RenderFrameResult,
};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmError, DrmEvent, DrmEventMetadata, DrmEventTime,
    Framebuffer, VrrSupport,
};
use smithay::backend::egl::fence::EGLFence;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::{
    Event as _, InputEvent, KeyState, KeyboardKeyEvent, PointerMotionEvent,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::buffer_has_alpha;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::backend::session::Session;
use smithay::backend::udev::{self, UdevBackend, UdevEvent};
use smithay::desktop::PopupManager;
use smithay::desktop::utils::{OutputPresentationFeedback, send_frames_surface_tree};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::make_ping;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, PostAction};
use smithay::reexports::drm::Device as _;
use smithay::reexports::drm::control::{
    Device as ControlDevice, Mode as DrmMode, ModeTypeFlags, ResourceHandles, connector, crtc,
};
use smithay::reexports::input::Libinput;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::utils::{DeviceFd, Physical, Point, Size, Transform};
use smithay::wayland::compositor::{
    RectangleKind, RegionAttributes, SurfaceAttributes, with_states,
};

use crate::Stage;
use crate::StageStatus;
use crate::StartupTiming;
use crate::elapsed_ms;
use crate::logind::{Event as LogindEvent, LogindSession, PauseKind};
use crate::model::FullscreenIntent;
use crate::output_layout::{ModeCandidate, select_mode};
use crate::presentation_scale;
use flamewm_wm_wayland::protocols::tearing::{
    FlipMode, TearingCachedState, TearingHint, TearingPolicy, TearingQuery, flip_mode,
};
mod init;
pub use init::*;
pub(crate) mod sync;
use sync::*;
pub(crate) mod cadence_diag;
mod gamma;
pub(crate) mod lease;
mod outputs;
pub(crate) mod pacing;
mod rollback;
mod scaling;
use outputs::*;
mod allocator;
mod events;
use events::*;
mod fence_tracker;
use fence_tracker::{Decision, FencePoll, FenceToken, FenceTracker, is_terminal};
#[cfg(test)]
mod bench_game_frame;
mod commit_errno;
mod edid;
mod failed_scanout;
mod flip_ts;
mod frame_clock;
mod fullscreen_cost;
// Feedback ownership for one rendered submission. The alias keeps it apart from `crate::presentation_scale`.
#[path = "presentation_scale.rs"]
mod submission_feedback;
mod vrr;
// `sync::render_budget` is a function and this is a module: separate namespaces. Call sites that
// mean the function say `sync::render_budget(...)`; the estimator is `render_budget::RenderBudget`.
pub(crate) mod cursor_plane;
mod frame_timing;
#[cfg(feature = "multi-gpu")]
mod gpu_failure;
mod gpu_select;
mod render_budget;
mod resume;
mod scanout_hidden_layer;
pub(crate) mod slow_frame;
use resume::*;

pub(crate) mod acquire;
pub(crate) mod device;
mod hotplug;
mod input;
mod input_owned;
mod input_thread;

use crate::render::{self, Elem};
use crate::stage_line;
use crate::startup::{FIRST_FRAME_DEADLINE, FirstFrameGate, NO_FAILURE, PAGEFLIP_STALL_WINDOW};
use crate::state::{
    CommitDamage, FlipFifo, FrameDecision, GpuProbe, OutputFrames, RenderTimeJournal, SceneBuild,
    State, SyncWait, VblankDisposition, VblankSubmission, apply_vblank, callback_before_wait_due,
    callback_before_wait_enabled, next_generation, pick_gpu, plan_frame_not_before,
    retry_owed_not_before, scan_failed, scene_build, sync_wait_budget,
    sync_wait_decision_with_budget, take_commit_damage, timer_generation_matches,
};

/// The feedback of the frame a flip carries, handed back by `frame_submitted` on its vblank.
type Compositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;

const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Why a coalesced redraw request woke the tty backend.
///
/// Only the cursor slice can be scoped to fewer outputs: a window, backdrop, dock or lock change
/// is mirrored to every connector, so it keeps the existing full wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirtyScope {
    Idle,
    Cursor,
    Full,
}

/// Whether this pass owes outputs a frame: a redraw request, or a scene change it consumes.
const fn owes_frames(redraw: bool, scene_dirty: bool) -> bool {
    redraw || scene_dirty
}

/// Classifies one redraw request before any output is woken.
///
/// A pure cursor repaint with a cached scene and no pending motion, lock, dump, readback or sync debt
/// may wake only the outputs that can show the cursor. Every other case keeps the all-output mirror.
fn dirty_scope(redraw: bool, scene_dirty: bool, cached: bool, pending: bool) -> DirtyScope {
    if !redraw {
        return DirtyScope::Idle;
    }
    if scene_dirty || !cached || pending {
        return DirtyScope::Full;
    }
    DirtyScope::Cursor
}

/// A global effect changes pixels on every output, regardless of a concurrent
/// window-local damage rectangle.
fn paint_damage_with_global_effect(
    global: bool,
    damage: Option<crate::state::SceneDamage>,
) -> Option<crate::state::SceneDamage> {
    if global { None } else { damage }
}

#[cfg(test)]
mod global_effect_damage_tests {
    use super::paint_damage_with_global_effect;
    use crate::state::{SceneDamage, scene_owed_to_output};

    #[test]
    fn global_effect_cannot_be_limited_to_one_output() {
        let damage = Some(SceneDamage::Rect((10, 10, 20, 20)));
        let global = paint_damage_with_global_effect(true, damage);
        assert!(scene_owed_to_output(true, global, (0, 0, 100, 100)));
        assert!(scene_owed_to_output(true, global, (100, 0, 100, 100)));
        let local = paint_damage_with_global_effect(false, damage);
        assert!(!scene_owed_to_output(true, local, (100, 0, 100, 100)));
    }
}

/// Splits queued screencopy copies into those an awake output can still serve and those whose output is
/// asleep. No paint draws a dark output, so a copy for one would park until its wake. The second list is
/// failed by the caller through `screencopy::fail`, the same path a locked session takes.
fn split_copies_by_power<T>(
    pending: Vec<T>,
    output_of: impl Fn(&T) -> &str,
    asleep: impl Fn(&str) -> bool,
) -> (Vec<T>, Vec<T>) {
    pending
        .into_iter()
        .partition(|copy| !asleep(output_of(copy)))
}

/// Whether a cursor-only paint has to touch `output`: include outputs with an unconsumed dirty
/// frame as well as the one the pointer left and the one it is on now. A queued page flip cannot
/// apply this pass's cursor update; its dirty debt must survive the owner-output cache advancing.
fn cursor_affected(previous: Option<&str>, current: &str, output: &str, dirty: bool) -> bool {
    dirty || output == current || previous == Some(output)
}

/// Callback accounting for a scoped pass: an output is woken (drawn and answered) only when the paint
/// changed its pixels (`affected`) or one of its windows still holds a frame callback (`owed`). An
/// output with neither stays asleep, and its windows keep their callback until its own pass.
const fn callback_owes_paint(scoped: bool, affected: bool, owed: bool) -> bool {
    !scoped || affected || owed
}

/// Whether a scene-skipped output may clear its `dirty` flag. It may not while a retry is owed
/// (`needs_retry`), a fence wait has accrued time (`sync_waited_ms > 0`), or a watched render fence
/// is live (`watching`): each of those plans its frame from `dirty`, so clearing it would strand the frame.
const fn scene_skip_may_clear_dirty(
    needs_retry: bool,
    sync_waited_ms: u128,
    watching: bool,
) -> bool {
    !(needs_retry || sync_waited_ms > 0 || watching)
}

/// Whether the frame-callback answer must name outputs. A scoped pass always names the outputs it
/// woke; a full mirror names them only once an output is asleep, so the sleeping output's windows keep
/// their callbacks owed instead of being answered against a dark CRTC.
fn needs_answer_list(wake_scoped: bool, asleep: &[bool]) -> bool {
    wake_scoped || asleep.iter().any(|&off| off)
}

/// The vblank sequence a callback-before-wait answer may use for `crtc`: only the output whose own
/// vblank is being handled owns it. DRM sequences are per CRTC, so comparing another output's stored
/// `prepaint_vblank` against this event's number would let one output's vblank suppress (or pollute)
/// another's answer. `None` outside a vblank and for every other output in the pass.
const fn own_vblank_sequence(vblank: Option<(u32, u32)>, crtc: u32) -> Option<u32> {
    match vblank {
        Some((on, sequence)) if on == crtc => Some(sequence),
        _ => None,
    }
}

/// The output rectangles a frame-callback answer names, or `None` to answer every window. Shared by the
/// full paint and the callback-only answer so both name the same outputs.
fn frame_answer(
    state: &State,
    surfaces: &[OutputSurface],
    wake_scoped: bool,
    asleep: &[bool],
    callbacks: &[bool],
) -> Option<Vec<crate::model::Rect>> {
    needs_answer_list(wake_scoped, asleep).then(|| {
        surfaces
            .iter()
            .zip(callbacks.iter())
            .filter(|(_, woken)| **woken)
            .map(|(out, _)| state.output_rect_of_handle(&out.output))
            .collect()
    })
}

/// Per-output awake flags: the outputs a full-scene change may wake. Test-only: the production
/// wake iterates `asleep` directly, so it allocates no mask per call.
#[cfg(test)]
fn awake_mask(asleep: &[bool]) -> Vec<bool> {
    asleep.iter().map(|&off| !off).collect()
}

/// A full-scene change wakes every awake output: dirty, and its callback owed. A dark output keeps its
/// dirty flag clear and its callback false, so the scene change cannot make it paint or answer.
fn wake_awake_outputs(surfaces: &mut [OutputSurface], callbacks: &mut [bool], asleep: &[bool]) {
    for ((out, callback), awake) in surfaces
        .iter_mut()
        .zip(callbacks.iter_mut())
        .zip(asleep.iter().map(|&off| !off))
    {
        if awake {
            out.frames.dirty = true;
            *callback = true;
        }
    }
}

/// Whether output `name` is under the desktop rubber band now or was on the last drawn paint. Both
/// count: a band that left an output must repaint that output to erase its old outline.
fn marquee_touches(now: &[String], drawn: &[String], name: &str) -> bool {
    now.iter().chain(drawn).any(|n| n == name)
}

/// `marquee_touches` against the last drawn paint's record, read in place: no name list is copied.
fn marquee_touches_now_or_drawn(now: &[String], name: &str) -> bool {
    MARQUEE_OUTPUTS.with(|cell| marquee_touches(now, &cell.borrow(), name))
}

/// Layout outputs the desktop rubber band overlaps now. The band is a cursor-slice overlay, so a
/// move is a cursor-only paint: only the outputs it touches need a wake.
fn marquee_outputs(state: &State) -> Vec<String> {
    let rects = state
        .desktop_marquee
        .ring_rects(crate::marquee::desktop_origin(state));
    events::outputs_touching(state, &rects)
}

thread_local! {
    /// Outputs the desktop rubber band was drawn over on the last drawn paint. `Drm` keeps no field for
    /// it (its constructor lives in `init.rs`), and the band's old outputs must be repainted when it moves.
    static MARQUEE_OUTPUTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Facts needed for a direct-scanout eligibility *precheck*. The precheck only decides which
/// `FrameFlags` to hand to Smithay; `DrmCompositor::render_frame` and its atomic test commit stay
/// the authority on whether a plane can actually be used. Precedent: `.vendor/jay/src/gfx_api.rs:1486`
/// `GfxRenderPass::prepare_direct_scanout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScanoutEligibility {
    topmost_is_buffer: bool,
    opaque: bool,
    fullscreen: bool,
    covers_output: bool,
    same_transform: bool,
    /// The buffer maps 1:1 onto the output's physical pixels (see [`physical_one_to_one`]), so the
    /// primary plane can take it without a resample.
    physical_one_to_one: bool,
    unoccluded: bool,
    not_locked: bool,
    no_screencopy: bool,
    unfiltered: bool,
    /// The blue-light veil is a full-output solid pushed last in the scene (render/mod.rs, gated on
    /// `blue_light_intensity > 0`). Scanout would let smithay put the solid above the fullscreen
    /// buffer, so any active veil drops scanout.
    blue_light_off: bool,
    /// The switcher overlay is drawn by the shell client, outside the scene walk. While it is open
    /// the fullscreen window is not the top of what the user sees, so scanout drops to composition.
    no_switcher_overlay: bool,
    /// No software pointer is drawn on this output: the cursor is hidden, the pointer is off this output,
    /// or the pointer rides this output's effective hardware cursor plane (`CursorPath::Hardware` after
    /// the per-output verdict). A drawn software pointer is a scene element above the fullscreen buffer,
    /// so it forces composition (reason `software_cursor`).
    no_software_cursor: bool,
    /// First overlay reason from `scanout_overlay_veto` (lock cover, top layer, popup, OSD), gathered
    /// per output. Any `Some` drops scanout on the same frame.
    overlay_veto: Option<&'static str>,
    /// Overlay-plane scanout is requested for this frame: `FLAMEWM_OVERLAY_SCANOUT` and
    /// `FLAMEWM_SCANOUT_IGNORE_PANEL` are on, a shell panel on Top is visible, and no other veto
    /// holds. Always false with the env unset. Consumed by `frame_flags` only with `scanout`.
    overlay_plane_requested: bool,
}

/// True when a pending screencopy copy vetoes direct scanout on `output`. `targets` holds one entry per
/// pending copy: its output name, or `None` when the copy's output is unknown, which vetoes every output.
fn screencopy_vetoes_output<'a>(
    targets: impl IntoIterator<Item = Option<&'a str>>,
    output: &str,
) -> bool {
    targets
        .into_iter()
        .any(|target| target.is_none_or(|name| name == output))
}

/// Physical tolerance for the 1:1 test. Sizes are float products (`logical * scale`), so exact equality
/// is too strict; 1e-6 px is far below one physical pixel.
const PHYSICAL_ONE_TO_ONE_EPSILON: f64 = 1e-6;

/// Whether the committed buffer maps 1:1 onto the output's physical pixels, so the primary plane can
/// scan it out with no resample. `buffer` is the whole committed buffer in pixels (`scanout_one_to_one`),
/// `drawn` the logical size the surface is drawn at (the fit rect when fitted, else its own drawn size),
/// `mode` the output's current mode. The drawn size times the output scale must equal both the buffer and
/// the mode. A 1920x1080 buffer drawn at 1536x864 logical on a 125% output is exact; a 1280x720 buffer
/// drawn at the same size is resampled, and so is a buffer stretched up with a viewport. A drawn size
/// that leaves part of the mode uncovered (bars, a smaller surface) fails the mode test.
fn physical_one_to_one(
    buffer: (f64, f64),
    drawn: (f64, f64),
    output_scale: f64,
    mode: (i32, i32),
) -> bool {
    let physical = (drawn.0 * output_scale, drawn.1 * output_scale);
    let same = |a: f64, b: f64| (a - b).abs() < PHYSICAL_ONE_TO_ONE_EPSILON;
    same(buffer.0, physical.0)
        && same(buffer.1, physical.1)
        && same(physical.0, f64::from(mode.0))
        && same(physical.1, f64::from(mode.1))
}

/// The 1:1 pre-check for the window `id` on `output`, read from the committed surface and not from the
/// fit alone. The buffer is the whole committed buffer in its drawn orientation: a `wp_viewport` source
/// crop or a non-`Normal` buffer transform fails (the plane path can neither crop nor rotate here). The
/// drawn size is the fit rect when the window is fitted, else the surface's own drawn size. `false`
/// whenever a fact is missing (no surface, no mode, no buffer).
fn scanout_one_to_one(state: &State, id: Option<crate::model::WindowId>, output: &Output) -> bool {
    let Some(id) = id else {
        return false;
    };
    let Some(surface) = state.window_wl_surface(id) else {
        return false;
    };
    let Some(mode) = output.current_mode() else {
        return false;
    };
    // On a scaled output a window without a fullscreen fit stays composited: handing its buffer to the
    // plane froze games until something else on screen redrew.
    if state.window_fit(id).is_none() && output.current_scale().fractional_scale() != 1.0 {
        return false;
    }
    let whole_buffer = with_renderer_surface_state(&surface, |renderer| {
        let logical = renderer.buffer_size()?;
        let whole = smithay::utils::Rectangle::from_size(logical.to_f64());
        let uncropped = renderer.view()?.src == whole;
        (uncropped && renderer.buffer_transform() == Transform::Normal).then(|| {
            let scale = f64::from(renderer.buffer_scale());
            (f64::from(logical.w) * scale, f64::from(logical.h) * scale)
        })
    })
    .flatten();
    let Some(buffer) = whole_buffer else {
        return false;
    };
    let drawn = match state.window_fit(id) {
        Some(fit) => (fit.rect.size.w, fit.rect.size.h),
        None => match crate::render::drawn_surface_size(&surface) {
            Some((w, h)) => (f64::from(w), f64::from(h)),
            None => return false,
        },
    };
    physical_one_to_one(
        buffer,
        drawn,
        output.current_scale().fractional_scale(),
        (mode.size.w, mode.size.h),
    )
}

/// Direct scanout runs only with `FLAMEWM_DIRECT_SCANOUT=1`: the path never engaged before and an
/// earlier attempt froze games, so it stays off until it is verified on real hardware.
fn scanout_opt_in() -> Result<(), &'static str> {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *ENABLED
        .get_or_init(|| std::env::var_os("FLAMEWM_DIRECT_SCANOUT").is_some_and(|v| v == "1"));
    if enabled { Ok(()) } else { Err("opt_in_off") }
}

/// Reasons a fullscreen buffer cannot be scanned out directly, in the same order as jay's
/// `DirectScanoutError` (`gfx_api.rs:1453-1483`). Each reason is counted by [`PresentationStats`].
fn scanout_eligible(candidate: ScanoutEligibility) -> Result<(), &'static str> {
    // No fullscreen candidate means there is no topmost buffer and no opaque facts either, so this
    // must be checked first or every non-fullscreen frame is miscounted as a buffer or translucency reject.
    if !candidate.fullscreen {
        return Err("not_fullscreen");
    }
    if !candidate.topmost_is_buffer {
        return Err("topmost_not_buffer");
    }
    if !candidate.opaque {
        return Err("translucent");
    }
    if !candidate.covers_output {
        return Err("partial_coverage");
    }
    if !candidate.same_transform {
        return Err("transform_or_mirror");
    }
    if !candidate.physical_one_to_one {
        return Err("scaling");
    }
    if !candidate.unoccluded {
        return Err("occluded");
    }
    if !candidate.not_locked {
        return Err("session_locked");
    }
    if !candidate.no_screencopy {
        return Err("screencopy_pending");
    }
    if !candidate.unfiltered {
        return Err("colour_postprocess");
    }
    if !candidate.blue_light_off {
        return Err("blue_light");
    }
    if let Some(reason) = candidate.overlay_veto {
        return Err(reason);
    }
    if !candidate.no_switcher_overlay {
        return Err("switcher_overlay");
    }
    if !candidate.no_software_cursor {
        return Err("software_cursor");
    }
    Ok(())
}

/// Opacity from the actual committed buffer format, the client's opaque region and the window's
/// material/blur, not from a model assumption. A buffer format that cannot carry alpha
/// (`Some(false)`, `.vendor/smithay/src/backend/renderer/mod.rs:919`) is opaque on its own. An
/// alpha-capable buffer (`Some(true)`) is opaque only when the client's opaque region covers the
/// whole surface. Unknown format (`None`) is never opaque.
fn opaque_candidate(
    buffer_alpha: Option<bool>,
    region_covers: bool,
    opacity: u8,
    blur: u8,
) -> bool {
    let opaque_pixels = buffer_alpha == Some(false) || (buffer_alpha.is_some() && region_covers);
    opaque_pixels && opacity >= 100 && blur == 0
}

/// True when the client's opaque region certainly covers the whole `w`x`h` surface. Smithay's
/// `RegionAttributes::contains` is a point query, so this uses a conservative rectangle test: one
/// `Add` rectangle spans the surface and the region has no `Subtract` rectangle at all. A region
/// that is only covered by a union of several rectangles is reported as not covering (safe: composite).
fn region_covers(region: &RegionAttributes, w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 {
        return false;
    }
    let no_subtract = region
        .rects
        .iter()
        .all(|(kind, _)| matches!(kind, RectangleKind::Add));
    no_subtract
        && region.rects.iter().any(|(_, rect)| {
            rect.loc.x <= 0
                && rect.loc.y <= 0
                && rect.loc.x.saturating_add(rect.size.w) >= w
                && rect.loc.y.saturating_add(rect.size.h) >= h
        })
}

/// Opacity of the top window's committed surface. The opaque region is in surface-local logical
/// coordinates, so it is measured against the surface's own logical size (`surface_size`: the viewport
/// destination, or the buffer's logical size), not the window frame. No known surface size means no cover.
/// Asynchronous-flip decision for one frame that takes scanout (#556). Tearing needs a real requested
/// fullscreen window on this output; the policy, single-output and kernel-refusal checks are the pure
/// rules in `protocols::tearing`. Called only on scanned-out frames, so the scene walk costs nothing else.
fn tearing_flip_mode(
    state: &State,
    output: &Output,
    policy: TearingPolicy,
    single_output: bool,
    kernel_refused: bool,
) -> FlipMode {
    if policy == TearingPolicy::Disabled {
        return FlipMode::Vsync;
    }
    let Some(top) = crate::scene::fullscreen_top_on(state, output) else {
        return FlipMode::Vsync;
    };
    let hint = state
        .window_wl_surface(top.id)
        .map_or(TearingHint::Vsync, |surface| {
            with_states(&surface, |states| {
                let mut guard = states.cached_state.get::<TearingCachedState>();
                guard.current().hint
            })
        });
    flip_mode(TearingQuery {
        policy,
        hint,
        fullscreen: top.window.fullscreen_intent == FullscreenIntent::Requested,
        unredirected: true,
        single_output,
        async_flip_supported: !kernel_refused,
    })
}

fn surface_opaque(state: &State, id: crate::model::WindowId) -> bool {
    let Some(surface) = state.window_wl_surface(id) else {
        return false;
    };
    // The committed buffer lives in the renderer state: `on_commit_buffer_handler` takes it out of
    // `SurfaceAttributes`, so reading it there at paint time always found none.
    // Read before `with_states`: both lock the surface's data, so they must not nest.
    let (surface_size, buffer_alpha) = with_renderer_surface_state(&surface, |renderer| {
        let alpha = renderer
            .buffer()
            .and_then(|buffer| buffer_has_alpha(buffer));
        (renderer.surface_size(), alpha)
    })
    .unwrap_or((None, None));
    let covers = with_states(&surface, |states| {
        let mut guard = states.cached_state.get::<SurfaceAttributes>();
        match (guard.current().opaque_region.as_ref(), surface_size) {
            (Some(region), Some(size)) => region_covers(region, size.w, size.h),
            _ => false,
        }
    });
    state.model.get(id).is_some_and(|window| {
        opaque_candidate(buffer_alpha, covers, window.material.0, window.material.1)
    })
}

/// Counters for the presentation fast paths. They are per-process because the DRM session has one
/// scanout device; per-output VRR state lives in `OutputSurface`. Every transition is observable
/// without hardware: a machine with no DRM card simply never reaches the render path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PresentationStats {
    scanout_eligible: u64,
    scanout_attempted: u64,
    scanout_succeeded: u64,
    scanout_rejected: u64,
    overlay_plane_used: u64,
    frames_composited: u64,
    frames_directly_presented: u64,
    vrr_eligible: u64,
    vrr_enabled: u64,
    /// Transitions into and out of the direct-scanout fast path, summed over outputs (Finding 5).
    scanout_enters: u64,
    scanout_exits: u64,
    /// Reason and held-frame count of the most recent exit, from whichever output exited last.
    last_scanout_exit: &'static str,
    last_exit_held_frames: u64,
    rejections: [(&'static str, u64); REJECTION_SLOTS],
}

/// Every reason string a scanout rejection can carry: the `scanout_eligible` reasons, the overlay
/// veto reasons it forwards (`scanout_overlay_veto::veto_reason`), and the three reasons recorded by
/// the paint path. The table is sized from this list so a new reason cannot silently overflow it.
const REJECTION_REASONS: &[&str] = &[
    "not_fullscreen",
    "topmost_not_buffer",
    "translucent",
    "partial_coverage",
    "transform_or_mirror",
    "scaling",
    "occluded",
    "session_locked",
    "screencopy_pending",
    "colour_postprocess",
    "blue_light",
    "software_cursor",
    "lock_cover",
    "top_layer_overlay",
    "notification_overlay",
    "popup_overlay",
    "switcher_overlay",
    "failed_scanout_cached",
    "plane_not_assigned",
    "atomic_test_failed",
    "opt_in_off",
];

/// Number of rejection slots, derived from [`REJECTION_REASONS`].
const REJECTION_SLOTS: usize = REJECTION_REASONS.len();

impl PresentationStats {
    /// Const so the thread-local can be initialised without a runtime `Default` call.
    const EMPTY: Self = Self {
        scanout_eligible: 0,
        scanout_attempted: 0,
        scanout_succeeded: 0,
        scanout_rejected: 0,
        overlay_plane_used: 0,
        frames_composited: 0,
        frames_directly_presented: 0,
        vrr_eligible: 0,
        vrr_enabled: 0,
        scanout_enters: 0,
        scanout_exits: 0,
        last_scanout_exit: "",
        last_exit_held_frames: 0,
        rejections: [("", 0); REJECTION_SLOTS],
    };
}

thread_local! {
    static PRESENTATION_STATS: RefCell<PresentationStats> = const { RefCell::new(PresentationStats::EMPTY) };
}

fn note_stats(update: impl FnOnce(&mut PresentationStats)) {
    PRESENTATION_STATS.with(|stats| update(&mut stats.borrow_mut()));
}

/// Reads a snapshot for diagnostics and tests.
fn presentation_stats() -> PresentationStats {
    PRESENTATION_STATS.with(|stats| *stats.borrow())
}

fn note_rejection(reason: &'static str) {
    note_stats(|stats| {
        stats.scanout_rejected += 1;
        for (name, count) in &mut stats.rejections {
            if *name == reason || name.is_empty() {
                *name = reason;
                *count += 1;
                return;
            }
        }
    });
}

/// Classifies the actual plane assignment returned by Smithay, not an assumption about it.
/// `PrimaryPlaneElement::Element` is its direct-scanout result; `overlay_elements` are the
/// elements it placed on overlay planes after its own atomic validation.
fn note_frame_result<B: Buffer, F: Framebuffer, E>(result: &RenderFrameResult<'_, B, F, E>) {
    note_stats(|stats| match &result.primary_element {
        PrimaryPlaneElement::Element(_) => stats.frames_directly_presented += 1,
        PrimaryPlaneElement::Swapchain(_) => stats.frames_composited += 1,
    });
    if !result.overlay_elements.is_empty() {
        note_stats(|stats| stats.overlay_plane_used += 1);
    }
}

/// Emit the counters once per pass in which anything relevant changed. Kept as a pure formatted
/// line so the log can be asserted without a GPU.
fn presentation_line(stats: &PresentationStats) -> String {
    let reasons: Vec<String> = stats
        .rejections
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(reason, count)| format!("{reason}={count}"))
        .collect();
    format!(
        "flamewm-wayland: presentation eligible={} attempted={} succeeded={} rejected={} \
         overlay={} composited={} direct={} vrr_eligible={} vrr_enabled={} enters={} exits={} \
         last_exit={} last_exit_frames={} reasons={}",
        stats.scanout_eligible,
        stats.scanout_attempted,
        stats.scanout_succeeded,
        stats.scanout_rejected,
        stats.overlay_plane_used,
        stats.frames_composited,
        stats.frames_directly_presented,
        stats.vrr_eligible,
        stats.vrr_enabled,
        stats.scanout_enters,
        stats.scanout_exits,
        if stats.last_scanout_exit.is_empty() {
            "-"
        } else {
            stats.last_scanout_exit
        },
        stats.last_exit_held_frames,
        reasons.join(",")
    )
}

/// Whether a pass changed anything worth a log line. Frame counters move on every flip, so a pass that
/// only presented a frame stays silent; so does a steady direct-scanout pass (eligible, attempted,
/// succeeded and overlay counters move on every such frame). A rejection is steady-state on every desktop frame (`not_fullscreen`),
/// so repeats of a reason already in the table only move its count and stay silent; a reason appearing for
/// the first time still logs. Every other counter still logs as before.
fn presentation_worth_logging(before: &PresentationStats, after: &PresentationStats) -> bool {
    let mut quiet = *after;
    // Per-frame counters: every eligible or direct-scanout frame bumps these, so a steady fullscreen
    // game would otherwise log one line per frame. They stay visible in the next line that is logged
    // for a real transition (enter, exit, rejection reason, VRR).
    quiet.frames_composited = before.frames_composited;
    quiet.frames_directly_presented = before.frames_directly_presented;
    quiet.scanout_eligible = before.scanout_eligible;
    quiet.scanout_attempted = before.scanout_attempted;
    quiet.scanout_succeeded = before.scanout_succeeded;
    quiet.overlay_plane_used = before.overlay_plane_used;
    quiet.scanout_rejected = before.scanout_rejected;
    for (slot, old) in quiet.rejections.iter_mut().zip(before.rejections.iter()) {
        if slot.0 == old.0 {
            slot.1 = old.1;
        }
    }
    quiet != *before
}

/// VRR is only requested when the connector advertises a no-modeset transition and the frame is
/// an eligible fullscreen candidate. `RequiresModeset` deliberately stays off: a fast path must
/// not reconfigure the display on every fullscreen transition.
fn vrr_decision(support: Option<VrrSupport>, eligible: bool) -> bool {
    eligible && matches!(support, Some(VrrSupport::Supported))
}

/// Longest pause, in draw passes, between two `vrr_supported` probes of a failing output.
const VRR_PROBE_MAX_PAUSE: u32 = 256;

/// Per-output VRR retry state: the capability-probe backoff and the one-time `use_vrr` failure log.
/// Pure bookkeeping, so the schedule is testable without a device.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct VrrRetry {
    /// Consecutive failed capability probes; each one doubles the pause before the next.
    probe_failures: u32,
    /// Draw passes still to skip before the next probe.
    probe_pause: u32,
    /// Set once the first `use_vrr` failure has been logged for this output.
    toggle_failure_logged: bool,
}

impl VrrRetry {
    /// Whether this draw pass may probe. A pass inside a pause uses up one unit of it.
    fn probe_due(&mut self) -> bool {
        if self.probe_pause > 0 {
            self.probe_pause -= 1;
            return false;
        }
        true
    }

    /// Records a failed probe: the pause is 2, 4, 8 ... passes, capped at `VRR_PROBE_MAX_PAUSE`.
    fn probe_failed(&mut self) {
        self.probe_failures = self.probe_failures.saturating_add(1);
        let shift = self.probe_failures.min(8);
        self.probe_pause = (1u32 << shift).min(VRR_PROBE_MAX_PAUSE);
    }

    /// Clears the backoff after a probe that answered.
    fn probe_succeeded(&mut self) {
        self.probe_failures = 0;
        self.probe_pause = 0;
    }

    /// `true` on the first call only; the caller logs the `use_vrr` failure when it gets `true`.
    fn first_toggle_failure(&mut self) -> bool {
        !std::mem::replace(&mut self.toggle_failure_logged, true)
    }
}

/// Consecutive eligible frames required before the fast path is re-entered. Only re-entry is
/// debounced: any ineligibility leaves direct scanout on the same frame.
pub(super) const SCANOUT_ENTER_FRAMES: u32 = 8;

/// Environment override for the re-entry debounce. Unset, empty or unparsable keeps the default.
pub(super) const SCANOUT_ENTER_FRAMES_ENV: &str = "FLAMEWM_SCANOUT_ENTER_FRAMES";

/// Parses the re-entry debounce. Unset or non-numeric values give [`SCANOUT_ENTER_FRAMES`]; numeric
/// values are clamped into `1..=16` so a typo can neither disable the debounce nor freeze the fast path.
pub(super) fn parse_scanout_enter_frames(value: Option<&str>) -> u32 {
    match value.and_then(|raw| raw.trim().parse::<i128>().ok()) {
        Some(frames) => frames.clamp(1, 16) as u32,
        None => SCANOUT_ENTER_FRAMES,
    }
}

/// The effective re-entry debounce, read from [`SCANOUT_ENTER_FRAMES_ENV`] once per process.
pub(super) fn scanout_enter_frames() -> u32 {
    static FRAMES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *FRAMES.get_or_init(|| {
        parse_scanout_enter_frames(std::env::var(SCANOUT_ENTER_FRAMES_ENV).ok().as_deref())
    })
}

/// Any ineligibility composites on this frame: overlay, lock, capture, colour/zoom, transform or
/// output change. Only re-entry is debounced by [`SCANOUT_ENTER_FRAMES`]. Pure: `now` is accepted
/// so the call site stays stable. Smithay still composites whenever the element list is not a single
/// covering buffer, so a held decision never scans out an overlaid frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct ScanoutHysteresis {
    held: bool,
    eligible_frames: u32,
    /// Frames presented on the fast path since the last enter, the entering frame included (0 while out of
    /// scanout). Per output.
    held_frames: u32,
    /// Reason of this output's most recent exit from the fast path (`""` before the first one). Per output.
    last_exit: &'static str,
}

impl ScanoutHysteresis {
    pub(super) fn held(&self) -> bool {
        self.held
    }

    /// Feeds one frame's decision and returns whether that frame may use direct scanout. `ineligible` is
    /// `None` when the frame is eligible, or the reason it is not (recorded as the exit reason).
    pub(super) fn update(&mut self, ineligible: Option<&'static str>, _now: Instant) -> bool {
        let Some(reason) = ineligible else {
            if self.held {
                self.held_frames = self.held_frames.saturating_add(1);
                return true;
            }
            self.eligible_frames += 1;
            if self.eligible_frames >= scanout_enter_frames() {
                self.held = true;
                self.eligible_frames = 0;
                // The entering frame is itself returned as scanout, so it is the first held frame.
                self.held_frames = 1;
            }
            return self.held;
        };
        self.leave(reason);
        false
    }

    /// The kernel refused a frame that was requested for scanout: the frame is composited and the
    /// re-entry debounce restarts, so the next scanout needs a full hold again.
    pub(super) fn refuse(&mut self, reason: &'static str) {
        self.leave(reason);
    }

    fn leave(&mut self, reason: &'static str) {
        if self.held {
            self.last_exit = reason;
        }
        self.held = false;
        self.eligible_frames = 0;
        self.held_frames = 0;
    }
}

/// Mirrors one output's scanout transition into the process-wide presentation counters (the same
/// mechanism as `note_rejection`). Compares the state before and after a decision; a frame that does not
/// change the state costs two bool reads and no stats update.
fn record_scanout_transition(before: &ScanoutHysteresis, after: &ScanoutHysteresis) {
    if before.held == after.held {
        return;
    }
    if after.held {
        note_stats(|stats| stats.scanout_enters += 1);
    } else {
        let reason = after.last_exit;
        let held_frames = u64::from(before.held_frames);
        note_stats(|stats| {
            stats.scanout_exits += 1;
            stats.last_scanout_exit = reason;
            stats.last_exit_held_frames = held_frames;
        });
    }
}

/// Derive the precheck facts from the current scene and output state. No plane is touched here:
/// Smithay's atomic test commit still decides whether a candidate can actually be scanned out.
/// The pointer as the compositor shows it this pass, from the cursor's render elements. The image is the
/// union of the element rectangles (empty when the pointer is hidden or has no image), and its identity
/// follows the status: a surface's protocol id, or a hash of the named shape. A locked pointer is hidden
/// by `CursorSnapshot::new`, so locked motion plans no work.
fn pointer_snapshot<E: smithay::backend::renderer::element::Element>(
    state: &State,
    elements: &[E],
) -> cursor_plane::CursorSnapshot {
    let scale = state.output_scale();
    let geometry = elements
        .iter()
        .map(|element| element.geometry(smithay::utils::Scale::from(scale)))
        .reduce(smithay::utils::Rectangle::merge);
    let image = geometry.map(|geometry| cursor_plane::CursorImage {
        id: cursor_image_id(&state.cursor_status, elements, state.cursors.generation()),
        width: geometry.size.w,
        height: geometry.size.h,
        scale_milli: (scale * 1000.0).round() as u32,
    });
    let origin = geometry.map_or((0, 0), |geometry| (geometry.loc.x, geometry.loc.y));
    cursor_plane::CursorSnapshot::new(image, origin, true, pointer_locked(state))
}

/// Origin of an output in the physical coordinate system used to build its scene.
fn output_scene_origin(rect: crate::model::Rect, scale: f64) -> Point<i32, Physical> {
    render::physical_point(rect.x, rect.y, scale)
}

/// [`output_scene_origin`] of the primary output, when it is not at the layout's top-left.
fn primary_scene_origin(state: &State) -> Option<Point<i32, Physical>> {
    let origin = output_scene_origin(state.output_rect(), state.output_scale());
    (origin.x != 0 || origin.y != 0).then_some(origin)
}

/// Move a layout-space element into the framebuffer coordinates of one output.
fn output_scene_element<E: smithay::backend::renderer::element::Element>(
    element: E,
    origin: Point<i32, Physical>,
) -> smithay::backend::renderer::element::utils::RelocateRenderElement<E> {
    use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
    RelocateRenderElement::from_element(
        element,
        (origin.x.saturating_neg(), origin.y.saturating_neg()),
        Relocate::Relative,
    )
}

/// Identity of the pointer shape: a client surface's revision (protocol id plus the commit counter of
/// every element it renders, so a same-size new commit is a new image), or a hash of the named cursor.
fn cursor_image_id<E: smithay::backend::renderer::element::Element>(
    status: &smithay::input::pointer::CursorImageStatus,
    elements: &[E],
    cursor_generation: u64,
) -> u64 {
    use smithay::input::pointer::CursorImageStatus;
    use std::hash::{Hash, Hasher};
    match status {
        CursorImageStatus::Surface(surface) => cursor_plane::surface_revision(
            smithay::reexports::wayland_server::Resource::id(surface).protocol_id(),
            elements
                .iter()
                .map(smithay::backend::renderer::element::Element::current_commit),
        ),
        other => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            // A named icon hashes its value; the Debug string this used to build allocated on every paint.
            match other {
                CursorImageStatus::Named(icon) => {
                    icon.hash(&mut hasher);
                    cursor_generation.hash(&mut hasher);
                }
                _ => format!("{other:?}").hash(&mut hasher),
            }
            hasher.finish() | (1 << 63)
        }
    }
}

/// Whether a pointer constraint currently locks the pointer on the focused surface.
fn pointer_locked(state: &State) -> bool {
    state
        .motion_constraint()
        .is_some_and(|(_, constraint)| constraint.is_locked())
}

/// Identity of the direct-scanout candidate on `output`: the fullscreen window's surface and the
/// `wl_buffer` it currently holds, on plane 0, over the output rectangle. `None` when no window is a
/// scanout candidate or its surface has no buffer attached.
fn scanout_key(
    state: &State,
    top: Option<&crate::scene::FullscreenTop>,
    rect: crate::model::Rect,
) -> Option<failed_scanout::ScanoutKey> {
    let top = top?;
    let surface = state.window_wl_surface(top.id)?;
    let buffer = with_renderer_surface_state(&surface, |renderer| {
        let buffer: &WlBuffer = renderer.buffer()?;
        Some(u64::from(
            smithay::reexports::wayland_server::Resource::id(buffer).protocol_id(),
        ))
    })
    .flatten()?;
    Some(failed_scanout::ScanoutKey {
        surface: u64::from(
            smithay::reexports::wayland_server::Resource::id(&surface).protocol_id(),
        ),
        buffer,
        plane: 0,
        geometry: (rect.x, rect.y, rect.w, rect.h),
    })
}

/// Logical px a pointer may sit outside an output and still draw its image inside it. A cursor image hangs
/// off its hotspot, so the test is widened by this margin; a false positive only keeps composition.
const CURSOR_EDGE_MARGIN: i32 = 256;

/// True when a software pointer is drawn on `output_rect`: the cursor is not `Hidden` and the pointer lies
/// within the output widened by [`CURSOR_EDGE_MARGIN`]. A hidden pointer (a game with the cursor hidden) draws
/// nothing, so it must not block scanout.
fn software_cursor_drawn_on(state: &State, output_rect: crate::model::Rect) -> bool {
    if matches!(
        state.cursor_status,
        smithay::input::pointer::CursorImageStatus::Hidden
    ) {
        return false;
    }
    let pointer = state.pointer;
    let m = CURSOR_EDGE_MARGIN;
    pointer.x >= f64::from(output_rect.x - m)
        && pointer.x < f64::from(output_rect.x + output_rect.w + m)
        && pointer.y >= f64::from(output_rect.y - m)
        && pointer.y < f64::from(output_rect.y + output_rect.h + m)
}

fn scanout_candidate(
    state: &State,
    output: &Output,
    cursor_path: crate::cursor::CursorPath,
) -> (ScanoutEligibility, Option<failed_scanout::ScanoutKey>) {
    let top = crate::scene::fullscreen_top_on(state, output);
    let output_rect = state.output_rect_of_handle(output);
    // Overlay facts that never appear as scene elements. Popups, menus and OSDs are already
    // inside `unoccluded` (the scene walk), so they are reported false here to avoid double counting.
    let overlay_opt_in = crate::scanout_overlay_veto::overlay_scanout_opt_in();
    let (top_layer_intersects, ignore_panel, top_panel_visible) = {
        let map = smithay::desktop::layer_map_for_output(output);
        // Opt-in (FLAMEWM_SCANOUT_IGNORE_PANEL): a shell panel on the Top tier does not veto while the
        // candidate is a requested (true) fullscreen. Default off, so the veto is unchanged.
        let ignore_panel = crate::scanout_overlay_veto::ignore_panel_opt_in();
        let true_fullscreen = top.as_ref().is_some_and(|top| {
            top.window.fullscreen_intent == crate::model::FullscreenIntent::Requested
        });
        // Only mapped layers (`layer_geometry` is `None` for an unmapped one) that are visible on this
        // output count: a hidden or zero-size panel must not veto a fullscreen game.
        let any_layer = map.layers().any(|layer| {
            let tier = match layer.layer() {
                smithay::wayland::shell::wlr_layer::Layer::Top => {
                    crate::scanout_overlay_veto::LayerTier::Top
                }
                smithay::wayland::shell::wlr_layer::Layer::Overlay => {
                    crate::scanout_overlay_veto::LayerTier::Overlay
                }
                _ => return false,
            };
            // A Top layer under an exact-output requested fullscreen window is held back beneath
            // it by the scene (scene.rs 3b): it is not drawn above the game, so it cannot veto. An
            // inactive game does not hold it back; that layer is then above the game, which makes the
            // frame occluded (`unoccluded`, checked first in `scanout_eligible`), so it still falls back.
            if scanout_hidden_layer::hidden_by_fullscreen(
                tier,
                top.as_ref().map(|top| {
                    (
                        top.window.mode,
                        top.window.fullscreen_intent,
                        top.window.rect,
                    )
                }),
                output_rect,
            ) {
                return false;
            }
            if crate::scanout_overlay_veto::panel_ignored_for_scanout(
                ignore_panel,
                tier,
                crate::scanout_overlay_veto::is_shell_panel(layer.namespace()),
                true_fullscreen,
            ) {
                return false;
            }
            map.layer_geometry(layer).is_some_and(|geo| {
                crate::scanout_overlay_veto::layer_intersects_output(
                    (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h),
                    output_rect.w,
                    output_rect.h,
                )
            })
        });
        // Only evaluated when the overlay opt-in is on: a visible shell panel on Top, whether or not
        // it was just ignored by the panel veto above. Off, this scan is skipped entirely.
        let top_panel_visible = overlay_opt_in
            && ignore_panel
            && map.layers().any(|layer| {
                matches!(
                    layer.layer(),
                    smithay::wayland::shell::wlr_layer::Layer::Top
                ) && crate::scanout_overlay_veto::is_shell_panel(layer.namespace())
                    && map.layer_geometry(layer).is_some_and(|geo| {
                        crate::scanout_overlay_veto::layer_intersects_output(
                            (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h),
                            output_rect.w,
                            output_rect.h,
                        )
                    })
            });
        (any_layer, ignore_panel, top_panel_visible)
    };
    // The shell paints the card on every active output, so its bounds are not known per output;
    // `None` vetoes scanout on every output while the switcher is open.
    let switcher_over_surface = state
        .control
        .as_ref()
        .is_some_and(|control| control.switcher_open())
        && crate::scanout_overlay_veto::switcher_card_overlaps(
            None,
            (output_rect.x, output_rect.y, output_rect.w, output_rect.h),
        );
    let overlay_veto =
        crate::scanout_overlay_veto::veto_reason(crate::scanout_overlay_veto::Overlays {
            switcher_open: switcher_over_surface,
            lock_cover_active: state.session_locked,
            top_layer_intersects,
            notification_or_osd: false,
            popup_visible: false,
        });
    let overlay_plane_requested = crate::scanout_overlay_veto::overlay_plane_requested(
        overlay_opt_in,
        ignore_panel,
        top_panel_visible,
        overlay_veto,
    );
    let eligibility = ScanoutEligibility {
        overlay_veto,
        overlay_plane_requested,
        topmost_is_buffer: top
            .as_ref()
            .and_then(|top| state.window_wl_surface(top.id))
            .is_some(),
        opaque: top
            .as_ref()
            .is_some_and(|top| surface_opaque(state, top.id)),
        fullscreen: top.is_some(),
        // Exact rect equality, not size-only: a same-size window offset from the output leaves a
        // strip uncovered, so the primary plane cannot map 1:1 onto the CRTC. Same rule the
        // borderless cover (`scanout_overlay_veto::scanout_candidate`) and the hidden-layer test
        // (`scanout_hidden_layer::hidden_by_fullscreen`) already use.
        //
        // The window rect is not the drawn surface rect: under Fit/Integer fullscreen scaling the
        // client is letterboxed inside its window, leaving bars, so the primary plane cannot map it
        // 1:1 either. `window_fit` is the one fit decision render, input and the scene already read;
        // only a non-letterboxed fit (or the plain 1:1 path) actually covers the output.
        covers_output: top.as_ref().is_some_and(|top| {
            top.window.rect == output_rect
                && !state.window_fit(top.id).is_some_and(|fit| fit.letterboxed)
        }),
        same_transform: output.current_transform() == Transform::Normal,
        physical_one_to_one: scanout_one_to_one(state, top.as_ref().map(|top| top.id), output),
        // Every item above the candidate in this output's own paint order vetoes scanout:
        // Overlay layers, unmanaged menus/tooltips and popup trees are all included.
        unoccluded: top.as_ref().is_some_and(|top| !top.occluded),
        not_locked: !state.session_locked,
        // Per output: a pending copy vetoes only the output it targets (its exact output name).
        no_screencopy: state.screencopy_pending.is_empty()
            || !screencopy_vetoes_output(
                state
                    .screencopy_pending
                    .iter()
                    .map(|c| Some(c.output.as_str())),
                &output.name(),
            ),
        unfiltered: state.colour_filter == crate::colour_filter::ColourFilter::None
            && state.zoom_level <= ZOOM_LEVEL_MIN,
        // Hardware gamma also applies to direct scanout; a software veil does not.
        blue_light_off: !state.blue_light_veil_for(output),
        no_switcher_overlay: !switcher_over_surface,
        // A software pointer is a scene element (`CursorPath::Software`), so it blocks scanout only while it
        // is actually drawn on this output. The hardware plane and a hidden pointer both leave the buffer clean.
        no_software_cursor: cursor_path == crate::cursor::CursorPath::Hardware
            || !software_cursor_drawn_on(state, output_rect),
    };
    // The key is built from the same `top` and `output_rect` already walked for the eligibility
    // facts, so the paint path walks the scene once per output instead of twice.
    (eligibility, scanout_key(state, top.as_ref(), output_rect))
}

/// Named, observable seam for the per-paint dead-surface sweep. `paint` calls it so a test can
/// assert the helper's effect without inspecting source text.
fn sweep_dead_surface_outputs(mut sweep: impl FnMut()) {
    sweep();
}

/// Full vblank interval of `output`, used to anchor the next cursor refresh deadline.
fn refresh_interval(output: &Output) -> Duration {
    output
        .current_mode()
        .and_then(|mode| u64::try_from(mode.refresh).ok())
        .filter(|&refresh| refresh > 0)
        .map_or(Duration::from_millis(16), |refresh| {
            Duration::from_micros(1_000_000_000 / refresh)
        })
}

fn saturating_ns(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Flip clock mode for an output. VRR bounds apply only when the connector is VRR capable and the
/// CRTC has VRR enabled (`drm::vrr`); otherwise the clock is fixed on the current mode refresh.
fn clock_mode(
    output: &Output,
    vrr_capable: bool,
    vrr_enabled: bool,
    edid_hz: Option<(u32, u32)>,
) -> frame_clock::Mode {
    let mode_refresh_mhz = output
        .current_mode()
        .and_then(|mode| u32::try_from(mode.refresh).ok())
        .filter(|&refresh| refresh > 0)
        .unwrap_or(60_000);
    vrr::clock_mode(&vrr::VrrInputs {
        connector_vrr_capable: Some(u64::from(vrr_capable)),
        crtc_vrr_enabled: Some(u64::from(vrr_enabled)),
        mode_refresh_mhz,
        edid_hz,
    })
}

/// Measures `CLOCK_REALTIME - CLOCK_MONOTONIC` in ns, back to back, for rebasing realtime flip stamps.
fn realtime_offset_now() -> i64 {
    let to_ns = |t: rustix::time::Timespec| {
        i128::from(t.tv_sec) * i128::from(flip_ts::NS_PER_SEC) + i128::from(t.tv_nsec)
    };
    let real = to_ns(rustix::time::clock_gettime(rustix::time::ClockId::Realtime));
    let mono = to_ns(rustix::time::clock_gettime(
        rustix::time::ClockId::Monotonic,
    ));
    i64::try_from(real - mono).unwrap_or(0)
}

/// Keeps the clock's mode in step with the output's mode. A changed mode drops the clock phase
/// (`FrameClock::set_mode`), so the fallback applies until the next real flip.
fn sync_frame_clock(out: &mut OutputSurface) {
    let vrr_capable = matches!(out.vrr_support, Some(VrrSupport::Supported));
    let before = out.frame_clock.interval_ns();
    let before_mode = out.frame_clock.mode();
    out.frame_clock.set_mode(clock_mode(
        &out.output,
        vrr_capable,
        out.vrr_enabled,
        out.edid_hz,
    ));
    // A refresh change or a fixed/VRR toggle at the same interval invalidates the planner's vsync
    // origin and triple-buffer hysteresis (`set_mode` drops the clock phase on any mode change).
    if out.frame_clock.interval_ns() != before || out.frame_clock.mode() != before_mode {
        out.pacing = pacing::PacingState::default();
        // A new mode restarts the flip sequence on this output: the old in-flight count is stale.
        out.pending_frames.reset();
    }
    // Render budget bounds follow the vblank of the mode the output runs in now (2 ms floor,
    // 2 vblanks ceiling). Samples are kept across a refresh change.
    let interval = Duration::from_nanos(out.frame_clock.interval_ns());
    out.render_budget
        .set_bounds(Duration::from_millis(2), interval.saturating_mul(2));
}

/// Feeds one real flip completion into the output's vblank clock. Only a presented flip with
/// DRM metadata counts; a flip without a monotonic timestamp leaves the clock on its fallback.
/// Returns the flip timestamp in monotonic ns when it was accepted.
fn feed_frame_clock(
    out: &mut OutputSurface,
    vblank: Option<DrmEventMetadata>,
    observed: Instant,
) -> Option<u64> {
    sync_frame_clock(out);
    let meta = vblank?;
    // A realtime stamp is rebased to monotonic with the offset measured once per output.
    let ts_ns = match meta.time {
        DrmEventTime::Monotonic(time) => Some(saturating_ns(time)),
        DrmEventTime::Realtime(time) => {
            let realtime_ns = time
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, saturating_ns);
            let offset = *out
                .realtime_offset_ns
                .get_or_insert_with(realtime_offset_now);
            flip_ts::realtime_to_monotonic(realtime_ns, offset)
        }
    };
    let ts_ns = ts_ns.filter(|&ts| ts != 0)?;
    // The DRM vblank sequence is 32-bit and wraps: unwrap it against the last accepted flip.
    // A stale or repeated flip must not move the epoch either: `flip_clock_now_ns` would then map
    // "now" from the wrong flip and under-estimate the clock by up to one interval.
    let late_before = out.frame_clock.late_flips();
    if out.frame_clock.on_flip_u32(meta.sequence, ts_ns) == frame_clock::FlipOutcome::Stale {
        return None;
    }
    if out.frame_clock.late_flips() != late_before {
        slow_frame::note_late_flip();
    }
    out.flip_epoch = Some((observed, ts_ns));
    Some(ts_ns)
}

/// Maps a wall instant into the flip clock's timebase through the last observed flip. `None`
/// before any flip was observed.
fn flip_clock_now_ns(out: &OutputSurface, now: Instant) -> Option<u64> {
    let (observed, ts_ns) = out.flip_epoch?;
    let elapsed = saturating_ns(now.saturating_duration_since(observed));
    Some(ts_ns.saturating_add(elapsed))
}

/// Delay until the render for the next vblank the budget can make should start. `None` before
/// the first real flip, so the caller keeps the fixed fallback. The retry path plans through
/// `clock_retry_at` now; this stays as the pure delay the unit tests pin.
#[cfg_attr(not(test), allow(dead_code))]
fn clock_retry_delay(
    clock: &frame_clock::FrameClock,
    now_ns: u64,
    budget: Duration,
    safety: Duration,
) -> Option<Duration> {
    clock.last_flip()?;
    let plan = clock.plan(now_ns, saturating_ns(budget), saturating_ns(safety));
    Some(Duration::from_nanos(
        plan.render_start_ns.saturating_sub(now_ns),
    ))
}

/// Retry instant for an output that owes a paint: its render start on the vblank clock. A fixed-refresh
/// frame keeps the presentation target it was first planned for: a late wake moves the render start
/// (`rescheduled_render_start`) but not the vblank, so the frame is not pushed a whole interval later.
/// Only an absent or expired target is planned anew. VRR keeps planning from the clock every time.
fn clock_retry_at(out: &mut OutputSurface, now: Instant) -> Option<Instant> {
    let now_ns = flip_clock_now_ns(out, now)?;
    out.frame_clock.last_flip()?;
    let budget = out.render_budget.budget();
    let safety = Duration::from_nanos(out.frame_clock.interval_ns() / 4);
    let fixed = matches!(out.frame_clock.mode(), frame_clock::Mode::Fixed { .. });
    if fixed
        && let Some(target) = out.frame_clock.held_target()
        && let Some(wake_ns) =
            render_budget::rescheduled_render_start(now_ns, target, budget, safety)
    {
        return Some(now + Duration::from_nanos(wake_ns.saturating_sub(now_ns)));
    }
    let plan = out
        .frame_clock
        .plan(now_ns, saturating_ns(budget), saturating_ns(safety));
    out.frame_clock
        .set_held_target(fixed.then_some(plan.present_at_ns));
    Some(now + Duration::from_nanos(plan.render_start_ns.saturating_sub(now_ns)))
}

/// Next vblank of the output's clock as an instant. `None` before the first real flip.
fn clock_next_vblank_at(out: &OutputSurface, now: Instant) -> Option<Instant> {
    let now_ns = flip_clock_now_ns(out, now)?;
    let next_ns = out.frame_clock.next_vblank(now_ns)?;
    Some(now + Duration::from_nanos(next_ns.saturating_sub(now_ns)))
}

/// Next vblank-grid deadline anchored on the last present, from gamescope
/// `src/Utils/VBlankSchedule.h:37 TargetFloor` and `src/Utils/PresentTiming.h:44
/// PredictFixedPresentTime`. A deadline already past is due now, so a delayed frame cannot skip
/// the trailing update by waiting for a stale future grid point.
fn next_refresh_deadline(last: Instant, now: Instant, interval: Duration) -> Instant {
    let due = last.checked_add(interval).unwrap_or(last);
    if now >= due { now } else { due }
}

/// Only a frame that was actually planned may replace its output's target. An Idle/Deferred pass
/// leaves the earlier target alone so a past deadline cannot be fed into the retry guard.
fn planned_target(
    decision: FrameDecision,
    previous: Option<Instant>,
    guarded: Option<Instant>,
) -> Option<Instant> {
    if decision == FrameDecision::Draw {
        guarded
    } else {
        previous
    }
}

/// One shared retry delay from the earliest owed output; no target means the fixed fallback.
/// `cap` bounds the delay: the fallback retry cap, or the longest vblank interval when a clock
/// drives the retry (a clock retry must not fire early and burn its attempt budget).
fn retry_delay_from(
    targets: impl IntoIterator<Item = Instant>,
    now: Instant,
    cap: Duration,
) -> Duration {
    targets
        .into_iter()
        .min()
        .map_or(FRAME_RETRY, |target| target.saturating_duration_since(now))
        .clamp(Duration::from_millis(1), cap)
}

/// Hardware/software cursor update state, from `.vendor/jay/src/output_schedule.rs:20-29`
/// `Change`: a change is scheduled once, applied at latch and forgotten at presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorChange {
    None,
    Scheduled,
    AwaitingLatch,
}

fn note_cursor_change(state: CursorChange) -> CursorChange {
    match state {
        CursorChange::None => CursorChange::Scheduled,
        other => other,
    }
}

fn latch_cursor_change(state: CursorChange) -> CursorChange {
    if state == CursorChange::Scheduled {
        CursorChange::AwaitingLatch
    } else {
        state
    }
}

fn presented_cursor_change(state: CursorChange) -> CursorChange {
    if state == CursorChange::AwaitingLatch {
        CursorChange::None
    } else {
        state
    }
}

/// Logs once per process that overlay-plane scanout was requested through the opt-in. The KMS
/// acceptance of that request is `TEST_ONLY` and unverified, so the line says so.
fn note_overlay_scanout_requested() {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        flamewm_api::diag_eprintln!(
            "flamewm: FLAMEWM_OVERLAY_SCANOUT=1: overlay-plane scanout requested \
             (TEST_ONLY, KMS acceptance unverified)"
        );
    });
}

/// The cursor path one output may actually use. The decided path is a floor: an explicit software
/// decision (environment override) is never widened, and an output whose own probe refused the plane
/// stays software even when another output with a plane decided the shared path.
fn effective_cursor_path(
    decided: crate::cursor::CursorPath,
    verdict: cursor_plane::CursorPlaneVerdict,
) -> crate::cursor::CursorPath {
    use crate::cursor::CursorPath;
    if decided == CursorPath::Software {
        return CursorPath::Software;
    }
    match verdict {
        cursor_plane::CursorPlaneVerdict::Hardware { .. } => CursorPath::Hardware,
        cursor_plane::CursorPlaneVerdict::Software { .. } => CursorPath::Software,
    }
}

/// Stops offering this output's cursor plane after the device reset for this generation did not
/// clear a repeated [`EINVAL`]. The pointer is drawn in the scene instead (software cursor),
/// which is the only optional plane: the primary commit is then the same state minus the refused
/// cursor assignment. The demotion is sticky for the surface generation; a generation change or a
/// rebuilt surface re-probes the plane, so a fresh atomic state may offer it again.
fn demote_cursor_plane(out: &mut OutputSurface) {
    if let cursor_plane::CursorPlaneVerdict::Hardware { .. } = out.cursor_verdict {
        out.cursor_verdict = cursor_plane::CursorPlaneVerdict::Software {
            reason: "atomic-refusal",
        };
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: cursor plane demoted on {} after repeated atomic refusal",
            out.output.name()
        );
    }
}

/// Re-probes a verdict that [`demote_cursor_plane`] set for this surface. A device reset or a
/// session switch starts a new generation with fresh plane state, so a refusal is retried once per
/// generation instead of lasting the surface's life. A verdict the original probe chose software
/// (no plane, no ARGB8888, no cursor size) is not transient and is left alone.
fn reprobe_demoted_cursor(out: &mut OutputSurface, device_cursor_size: (u32, u32)) {
    if !matches!(
        out.cursor_verdict,
        cursor_plane::CursorPlaneVerdict::Software {
            reason: "atomic-refusal"
        }
    ) {
        return;
    }
    let plane = out.compositor.surface().planes().cursor.first();
    let probe = cursor_plane::CursorPlaneProbe {
        plane_present: plane.is_some(),
        formats: plane
            .map(|plane| {
                plane
                    .formats
                    .iter()
                    .map(|format| format.code as u32)
                    .collect()
            })
            .unwrap_or_default(),
        device_cursor_size,
    };
    out.cursor_verdict = cursor_plane::probe_verdict(&probe);
}

/// Render flags for one paint. The primary-plane bit is granted only when `scanout` is true, which
/// needs an eligible fullscreen candidate; every other frame keeps the compositor's rounded corners,
/// backdrops, decorations and colour processing in the primary framebuffer. The overlay-plane bit is
/// granted only when `scanout && overlay`; `overlay` is requested solely behind the
/// `FLAMEWM_OVERLAY_SCANOUT` opt-in (see `scanout_overlay_veto::overlay_plane_requested`). The cursor
/// bit follows the pointer path independently, so hardware cursors survive both fast and composited frames.
pub(super) fn frame_flags(
    path: crate::cursor::CursorPath,
    scanout: bool,
    overlay: bool,
) -> FrameFlags {
    let mut flags = FrameFlags::DEFAULT;
    // COSMIC (`.vendor/cosmic-epoch/cosmic-comp/src/backend/kms/surface/mod.rs:1053-1055`) clears
    // the overlay bit to save a KMS TEST_ONLY per frame. It is cleared by default; the only grant is
    // a fullscreen frame that also asked for overlay scanout through the opt-in.
    flags.remove(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT);
    if scanout && overlay {
        flags.insert(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT);
    }
    if !scanout {
        flags.remove(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT);
    }
    if path == crate::cursor::CursorPath::Software {
        flags.remove(FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT);
    }
    flags
}

/// Delay of the retry armed only for a real sync or buffer error, and the fallback before the
/// output's vblank clock has seen its first real flip.
const FRAME_RETRY: Duration = Duration::from_millis(16);
/// How often one error may be retried before the output is left alone.
const MAX_RETRIES: u32 = 3;
/// `EINVAL`: the kernel refused the atomic state. Smithay's `handle_flip` reports it against the
/// primary plane only, so a refused cursor assignment is indistinguishable from a refused primary.
const EINVAL: i32 = 22;
/// Failed libinput seat assignments that are retried before input is given up for the session.
const INPUT_RETRY_ATTEMPTS: u32 = 5;

/// Delay before the next libinput seat assignment after `failures` failed ones: 250 ms, doubling,
/// for [`INPUT_RETRY_ATTEMPTS`] failures; `None` once the budget is spent. Pure, so the bound is
/// tested without a seat.
pub(super) fn input_retry_delay(failures: u32) -> Option<Duration> {
    if failures == 0 || failures > INPUT_RETRY_ATTEMPTS {
        return None;
    }
    Some(Duration::from_millis(250 << (failures - 1)))
}

/// Copy format for imports queued before any output is named: the allocated format of the first output
/// on the allocator card (S8). Never the plane formats of an arbitrary surface.
#[cfg(feature = "multi-gpu")]
fn anchor_copy_format(surfaces: &[OutputSurface], card: u64) -> Fourcc {
    let outputs: Vec<allocator::OutputFormat> = surfaces
        .iter()
        .map(|out| allocator::OutputFormat {
            dev: card,
            allocated: out.scanout_rung.map(|rung| rung.format),
        })
        .collect();
    // No allocated output yet: the outputs.rs offload default (no plane formats, so Argb8888).
    allocator::anchor_copy_format(&outputs, card).unwrap_or_else(|| offload_copy_format(None))
}

/// Copy format for one output's offload frame: its own allocated rung format, falling back to its plane
/// formats only before allocation (review finding: no output borrows another output's format).
#[cfg(feature = "multi-gpu")]
fn output_copy_format(out: &OutputSurface) -> Fourcc {
    let planes: Vec<Format> = out
        .compositor
        .surface()
        .plane_info()
        .formats
        .iter()
        .copied()
        .collect();
    render::multi_gpu::copy_format_for_output(out.scanout_rung.map(|rung| rung.format), &planes)
}

/// One scanned-out connector. `global` is `None` for the output that is `State::output`.
struct OutputSurface {
    connector: connector::Handle,
    crtc: crtc::Handle,
    output: Output,
    global: Option<GlobalId>,
    /// Saved-scale slot the output was built under: the primary's slot 0, or a secondary's slot.
    scale_slot: usize,
    compositor: Compositor,
    /// Frame scheduling state: in flight, stale, retry owed.
    frames: OutputFrames,
    /// Retry attempts spent by this output only; one bad output cannot starve the others.
    retry_attempts: u32,
    /// A `frame_submitted` failure was logged and no success has cleared it: later vblank failures
    /// stay silent so a persistent error does not flood the log at refresh rate.
    submit_error_logged: bool,
    /// Generation whose exhausted retry already emitted the escalation stage line.
    escalated_generation: Option<u64>,
    /// Changes when this surface is rebuilt or its flip fails; a vblank tagged with an older
    /// generation belongs to a surface that no longer exists.
    generation: u64,
    /// Flips in flight, oldest first, each with the generation that queued it and when. Empty while no
    /// flip is outstanding; the steady-state watchdog measures the oldest one's stall.
    flips: FlipFifo,
    /// The one persistent pageflip watchdog source of this output. It is not inserted or removed per flip:
    /// it stays registered and re-checks its deadline when it fires. Removed only by a surface cancel or
    /// reset, or when it judges a stall.
    stall_token: Option<RegistrationToken>,
    /// When the watchdog next judges the oldest flip in flight. Set by the first flip after idle, moved
    /// forward by the source when the oldest flip is still inside its window. `None` once the source has
    /// found nothing in flight, and on every cancel, reset and stall judgement.
    stall_deadline: Option<Instant>,
    /// Device resets spent on the current stall run; a presented flip starts the count again.
    recoveries: u32,
    /// Cached connector VRR capability. `None` until the first successful query; a failed query is
    /// retried, never guessed as supported.
    vrr_support: Option<VrrSupport>,
    /// Whether VRR was actually accepted by the compositor for this output.
    vrr_enabled: bool,
    /// Transition flag: `vrr_eligible` counts changes into the fast path, not repeated frames.
    vrr_candidate: bool,
    /// Frames VRR is still held on after the last eligible frame (V16-063 item 1).
    vrr_exit_left: u32,
    /// Probe backoff and one-time failure log for this output's VRR state.
    vrr_retry: VrrRetry,
    /// Power property handles looked up once at scan time (V16-063 item 9); empty falls back to a scan.
    power_props: outputs::PowerProps,
    /// CRTC gamma table handles (V16-121 stage 2); empty with `FLAMEWM_GAMMA_LUT=0` or no `GAMMA_LUT`.
    gamma: outputs::GammaProps,
    /// Blue-light table state: the intensity in the table and any remembered commit failure.
    blue_light: gamma::BlueLightLut,
    /// This paint's blue-light path is the hardware table, so the veil is not the tint here.
    blue_light_lut: bool,
    /// A wlr-gamma-control ramp is in this CRTC table. Cleared on resume and rebuild, so it is rewritten.
    external_applied: bool,
    /// Held scanout decision: a menu or notification over a fullscreen game does not drop the fast
    /// path or VRR for the frames it covers.
    scanout_hold: ScanoutHysteresis,
    /// Asynchronous (tearing) page flip for the frame queued next (#556). Only a scanned-out frame whose
    /// fullscreen surface asked for it under `FLAMEWM_TEARING`; set before each `queue_frame`.
    async_flip: bool,
    /// Scheduled cursor update, latched at queue and retired at presentation.
    cursor_change: CursorChange,
    /// One-shot timer that wakes this output on the next vblank grid after a cursor update.
    refresh_token: Option<RegistrationToken>,
    last_present: Option<Instant>,
    /// Per-CRTC vblank clock, fed by real flip metadata in `on_vblank` (render path v2 S1).
    frame_clock: frame_clock::FrameClock,
    /// Adaptive render-time estimate for clock-driven retries, fed by each paint's wall time.
    render_budget: render_budget::RenderBudget,
    /// Last observed flip timestamp (flip clock ns) and the wall instant it was observed at.
    flip_epoch: Option<(Instant, u64)>,
    /// `CLOCK_REALTIME - CLOCK_MONOTONIC` in ns, measured on the first realtime-stamped flip. `None` until then.
    realtime_offset_ns: Option<i64>,
    /// Direct-scanout candidates the kernel refused; cleared on modeset and hotplug.
    failed_scanout: failed_scanout::FailedScanoutCache,
    /// Set once the first painted multi-GPU offload frame has logged its copy route.
    #[cfg(feature = "multi-gpu")]
    offload_copy_logged: bool,
    /// The pointer as this output last showed it; `cursor_plane::plan_update` diffs against it.
    cursor_snapshot: Option<cursor_plane::CursorSnapshot>,
    /// The probe verdict for this CRTC's cursor plane (`outputs.rs`, device cursor size included).
    /// The cursor-only plan site applies `verdict_for_image` to it per frame.
    cursor_verdict: cursor_plane::CursorPlaneVerdict,
    /// Set by the first failed `move_cursor_plane` commit on this output. The render path then owns
    /// this output's pointer for the rest of the session (see `PlaneMoveGates::failed`).
    plane_move_failed: bool,
    /// The primary-plane rung that succeeded at init, reused after resume to rebuild feedback.
    scanout_rung: Option<ScanoutRung>,
    /// Earliest vblank this output may present; late reschedules never push it out.
    frame_target: Option<Instant>,
    /// Vblank planner state (`pacing::plan_frame_if_wanted`); restarted when the refresh interval changes.
    pacing: pacing::PacingState,
    /// The last paint pass held this output until this planner render start (flip clock mapped to
    /// `Instant`). The retry timer wakes it exactly then, not on the vblank clock; cleared on every
    /// paint pass.
    pacing_until: Option<Instant>,
    /// Feedback captured when the watched frame was rendered, moved to its flip by `submit_held_frame`.
    /// Cleared with every watch cancel and when the held frame is not submitted.
    held_feedback: Option<submission_feedback::SubmissionFeedback<OutputPresentationFeedback>>,
    /// Pending-frame tracker: noted on each accepted `queue_frame`, cleared by each vblank. Consulted
    /// by the paint loop only under `FLAMEWM_PENDING_FRAMES=1`.
    pending_frames: pacing::PendingFrameTracker,
    /// Tracks the one frame whose GPU fence is watched on the loop instead of waited on (Mode A).
    render_fence: FenceTracker,
    /// The calloop source of the watched render fence. `Some` while this output waits for its GPU:
    /// it is not painted over, and the source is removed by its readiness or by the surface cancel.
    render_watch: Option<RegistrationToken>,
    /// One-shot repaint of a watched output at its planned deadline, armed when its fence is ready.
    fence_repaint: Option<RegistrationToken>,
    /// Long bound on a live fence watch (`HUNG_FENCE_GUARD`). Removed when the watch resolves.
    render_fence_guard: Option<RegistrationToken>,
    /// When the live fence watch is considered hung. Moved by each new watch; `None` once it resolves.
    render_fence_deadline: Option<Instant>,
    /// The connector's EDID monitor range in whole Hz, read once at build (`drm::edid`). Feeds the VRR range.
    edid_hz: Option<(u32, u32)>,
    /// The connector's EDID blob id at build. A new id means the monitor or its mode set changed,
    /// so `scan_connectors` reconciles this output in place instead of waiting for a replug.
    edid_blob: u64,
    /// Last-good and pending connector state (mode, VRR, power). The rollback path restores the
    /// known-good state after a failed modeset; see `drm/rollback.rs`.
    rollback: rollback::Rollback<DrmMode>,
    /// Temporary-mode lease on this output only (G19). Never shared across outputs; see `drm/lease.rs`.
    #[allow(dead_code)]
    lease: lease::ModeLease<DrmMode>,
    /// The plane exposes source-to-destination scaling (G31). Read by `outputs::scale_path_for`.
    #[allow(dead_code)]
    plane_scaling: bool,
}

type SceneWindowRow = (
    crate::model::WindowId,
    crate::model::Rect,
    (u8, u8),
    bool,
    usize,
    bool,
);

/// The scene element list of the last full paint. Its first `cursor_len` entries are the cursor.
#[derive(Default)]
struct SceneCache {
    elements: Vec<Elem>,
    cursor_len: usize,
    /// Each managed window's client elements, relative to the end of the cursor slice so they survive a
    /// cursor slice of another length (see `render::relative_run`).
    runs: Vec<render::ClientRun>,
    /// True when the build had a window or dock backdrop sampling the scene: a pixel-only patch is unsafe.
    sampled: bool,
    /// Every recorded backdrop sampler (owner, element index, physical rect); a patch outside all
    /// of them, or meeting only a sampler that cannot reach the changed window, stays legal.
    samplers: Vec<render::SceneSampler>,
    /// Output physical size and scale the sampled rects (and the whole element list) were built
    /// under. A mode, resize, scale or hotplug transition that changes either makes those
    /// physical rects stale, so the scene is refused and rebuilt instead of being compared
    /// against another mode's coordinates.
    size: Size<i32, Physical>,
    scale: f64,
    /// Exact snapshot of the output layout (names and logical rects, in order) the rects were
    /// built under, so a hotplug that reflows origins without changing the primary mode or
    /// scale also refuses. Compared element-wise, never hashed: a colliding stamp would
    /// wrongly trust stale physical rects. The `generation` fast path is checked first, but
    /// this exact row compare stays the authority on any generation mismatch.
    layout: Vec<(String, crate::model::Rect)>,
    /// Per-output scales in `State::output_scales` row order (every driven surface, moded or
    /// not; `sync_pointer_layout` fills it in the same `d.surfaces` pass as the layout rows).
    /// `scale` above is the primary's only, and a secondary mode+scale change that keeps its
    /// logical rect (1920x1080@1.0 -> 3840x2160@2.0) leaves `layout`, `size` and the primary
    /// `scale` untouched while the physical geometry and sampled rects built under the old
    /// secondary scale go stale. Exact rows, never hashed.
    scales: Vec<(String, f64)>,
    /// Exact snapshot of the managed stack (bottom to top: id, client rect, material,
    /// minimized, workspace, titlebars) the sampled rects were built under. The output rows
    /// above cannot see a window transition: closing, moving or resizing a backdrop window
    /// (or the pixel window itself) leaves every output row untouched, yet changes which
    /// physical rects the cached scene sampled, or whether a window that now needs a
    /// backdrop sampled at all. Any such change mismatches here and forces a rebuild before
    /// the fast gate can trust the recorded samplers, whatever the scene-dirty classification of
    /// the transition that caused it. Compared element-wise, never hashed, like `layout`.
    windows: Vec<SceneWindowRow>,
    /// Exact snapshot of the sampled Dock tiles (visible rect, corner radius, in
    /// `state.unmanaged` order) the sampled rects were built under. Docks are
    /// unmanaged, so the window rows above cannot see them map, close, move or
    /// resize: those transitions can arrive with no scene request at all (an X11
    /// `configure_notify` for a Dock geometry change only refreshes struts, which
    /// the event-driven path skips), leaving the rows above still matching while
    /// sampler rect. Compared exactly, like `layout`.
    docks: Vec<((i32, i32, i32, i32), u32)>,
    /// `reduceTransparency` (flat glass) at build time. Every recording site is gated on it
    /// (`unmanaged_backdrop_tile` for Dock tiles, `window_needs_backdrop` for window backdrops,
    /// and `refresh_dock_backdrops` for the fallback sites), but neither snapshot above carries
    /// it and a flat flip only requests a redraw (`set_glass_fill` reports the fill, not the
    /// flag), so without this row a flip would leave the sampler rows trusted under the new
    /// recording set. Compared exactly, like `layout`.
    flat: bool,
    /// The shared veil's packed stamp at build time ([`drm_blue_light_stamp`]): intensity in
    /// the low lane, suppressed flag at bit 32. Compared exactly in `stamp_matches_exact`, so
    /// an intensity write that bumped the generation (the settings mirror) cannot pass the
    /// exact re-compare, refresh the generation and then be fast-path trusted with the old
    /// veil colour baked into the cached elements. This lane is also the only record that
    /// survives a deferred build: while it differs from the current packed stamp the cached
    /// list's veil element is stale and no splice or deferred draw may trust it.
    veil_stamp: u64,
    /// `State` stamp generation at build time (output/dock/flat-glass inputs). `Cell` because
    /// the per-paint verdict reads the cache through `&self` (V25-02g verdict cache) and a
    /// passing exact re-compare refreshes it in place.
    generation: Cell<u64>,
    /// `WindowModel` revision at build time, the model-owned stamp inputs' funnel: every
    /// mutator that changes a compared row bumps it exactly once per actual change.
    model_revision: Cell<u64>,
    /// The rubber band's slice and the band it was built from (see `render::ring_plan`).
    ring: render::SceneRing,
}

impl SceneCache {
    /// Whether this scene's physical coordinates still describe the current output state.
    fn stamp_matches(&self, state: &State) -> bool {
        // Fast path: both generation counters still equal the build-time ones, and every
        // compared input below is covered by one of them (model revision for the window
        // rows, state generation for output size/scale, layout rows, Dock rows and the
        // flat-glass flag, each bumped at its assign site). Skip every row compare.
        if self.generation.get() == state.stamp_generation()
            && self.model_revision.get() == state.model.revision()
        {
            return true;
        }
        let matches = self.stamp_matches_exact(state);
        if matches {
            // Spurious-bump tolerance: the exact rows still agree, so re-stamp at the
            // current generations instead of paying the compare on every later paint.
            self.generation.set(state.stamp_generation());
            self.model_revision.set(state.model.revision());
        }
        matches
    }

    /// The exact row-by-row compare `stamp_matches` falls back to on generation mismatch.
    fn stamp_matches_exact(&self, state: &State) -> bool {
        // Allocation-free zip compare over the two rows `sync_pointer_layout` keeps in step:
        // its single `d.surfaces` pass appends name+rect atomically via `push_layout_row`
        // (a modeless output joins neither row), and `scene_layout_snapshot` zips those same
        // rows, so position `i` is the same output in the saved and current forms. A hotplug
        // that removes one output and adds another (equal lengths) shifts rows, and the exact
        // per-position tuple compare then mismatches unless the shifted rows are identical.
        // A length mismatch is a refusal, never a partial (short-zip) match. The scales row
        // gets the same treatment: it is pushed for every surface in that pass, so a secondary
        // scale change is a mismatch even when its logical rect is unchanged.
        self.size == state.physical_output_size()
            && self.scale == state.output_scale()
            && self.layout.len() == state.layout_outputs.len()
            && self.layout.len() == state.pointer_layout.len()
            && self.scales.len() == state.output_scales.len()
            && self
                .layout
                .iter()
                .zip(&state.layout_outputs)
                .zip(&state.pointer_layout)
                .all(|(((saved_name, saved_rect), name), rect)| {
                    saved_name == name && saved_rect == rect
                })
            && self.scales.iter().zip(&state.output_scales).all(
                |((saved_name, saved_scale), (name, scale))| {
                    saved_name == name && saved_scale == scale
                },
            )
            // Window rows: `model.managed()` is bottom-to-top stack order, the same order the
            // snapshot was taken in, so a close (row gone), move/resize (rect changed),
            // material flip (backdrop need appeared/vanished), minimize/workspace change or
            // restack (rows reordered) all mismatch. A pixel-only commit changes none of
            // these, so the fast path keeps its reuse.
            && self.windows.len() == state.model.managed().len()
            && self
                .windows
                .iter()
                .zip(state.model.managed())
                .all(|(saved, window)| {
                    saved.0 == window.id
                        && saved.1 == window.rect
                        && saved.2 == window.material
                        && saved.3 == window.minimized
                        && saved.4 == window.workspace
                        && saved.5 == window.titlebars
                })
            // Dock rows are compared in place (same filter/map as
            // `scene_docks_snapshot`, which still builds the stamped rows at
            // scene-build time): rebuilding that `Vec` here allocated on
            // every per-paint gate check, unlike the allocation-free zips
            // above. A short or long current row set mismatches, never a
            // partial (short-zip) match.
            && {
                let mut rows = 0;
                let mut matches = true;
                for entry in
                    state
                        .unmanaged
                        .iter()
                        .filter(|entry| {
                            !entry.below && entry.strut.is_some() && entry.surface.wl_surface().is_some()
                        })
                {
                    let rect = entry.visible_rect();
                    let current = (
                        (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
                        entry.corner_radius,
                    );
                    if self.docks.get(rows) != Some(&current) {
                        matches = false;
                        break;
                    }
                    rows += 1;
                }
                matches && rows == self.docks.len()
            }
            && self.flat == render::glass_flat()
            && self.veil_stamp == drm_blue_light_stamp(state)
    }
}

/// Packed blue-light veil key for the DRM scene cache, identical in layout to the winit
/// cache's `render::blue_light_stamp` (private to that module, so packed locally here): the
/// intensity occupies the low lane and the suppressed flag sits at bit 32, in disjoint lanes
/// so the packing is injective. The veil element's colour is a pure function of the intensity
/// (`flamewm_api::blue_light::overlay_rgba`), so both lanes must be compared exactly: the
/// generation bump on an intensity write only forces the exact compare, it does not itself
/// prove the cached veil colour still matches. Bits 33 and up carry the output-brightness
/// revision, which moves on every level or gamma-routing change behind the overlay dim.
fn drm_blue_light_stamp(state: &State) -> u64 {
    u64::from(state.blue_light_intensity)
        | if state.blue_light_veil_for(&state.output) {
            1u64 << 32
        } else {
            0
        }
        | (state.output_brightness.revision() & 0x3fff_ffff) << 33
}

/// Owned snapshot of the managed stack in `model.managed()` (bottom-to-top) order, stamped
/// onto a freshly built scene alongside `scene_layout_snapshot`.
fn scene_windows_snapshot(state: &State) -> Vec<SceneWindowRow> {
    state
        .model
        .managed()
        .iter()
        .map(|window| {
            (
                window.id,
                window.rect,
                window.material,
                window.minimized,
                window.workspace,
                window.titlebars,
            )
        })
        .collect()
}

/// Owned snapshot of the Dock tiles that sample the scene, in `state.unmanaged` order.
/// Mirrors the `dock_sites` filter in `render::dock_backdrop` (`!below`, strut present,
/// mapped surface), so the rows cover every tile whose rect can land in a recorded sampler
/// (a recorded Dock tile is `BackdropTile::Dock`, which is `!below` + strut by construction,
/// and the fallback sites come from the same filter); a Dock that gained or lost a strut,
/// moved, resized or closed changes the rows and mismatches the stamp. The remaining
/// recording gates (`capture`, flat glass) only ever remove rects, and flat is stamped
/// separately on `SceneCache`.
fn scene_docks_snapshot(state: &State) -> Vec<((i32, i32, i32, i32), u32)> {
    state
        .unmanaged
        .iter()
        .filter(|entry| {
            !entry.below && entry.strut.is_some() && entry.surface.wl_surface().is_some()
        })
        .map(|entry| {
            let rect = entry.visible_rect();
            (
                (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
                entry.corner_radius,
            )
        })
        .collect()
}

/// Owned snapshot of the logical output layout in row order, stamped onto a freshly built scene.
fn scene_layout_snapshot(state: &State) -> Vec<(String, crate::model::Rect)> {
    state
        .layout_outputs
        .iter()
        .cloned()
        .zip(state.pointer_layout.iter().copied())
        .collect()
}

/// Whether a cached backdrop sampler stacked above `window` can reach `changed`, so splicing only
/// that window's client run would leave the sampler stale. A backdrop captures the scene BENEATH
/// its site (`refresh_dock_backdrops` walks `scene_order[site.index + 1..]`), so the changed
/// window's own sampler, and every sampler below it, stay pixel-identical. Only samplers above it
/// matter: window and titlebar backdrops of windows higher in the bottom-to-top stack, and Dock tiles.
/// (Popup tiles sample the desktop capture, handled below.)
/// Each sampler carries its owner, so the verdict is per exact sampler instead of per overlapping
/// window above; a sampler without an owner stays conservative.
///
/// Popup tiles sample the desktop capture, which holds every managed window, so a window beneath a
/// tile is a real reader. Each tile is recorded as a sampler and checked by its element index here, so
/// a patch inside its rect (padded by the blur reach, see `render::sampler_rect`) refuses. Titlebar
/// tiles blur the scene beneath their window, so they are gated as window samplers.
fn backdrop_above_blocks(
    state: &State,
    scene: &SceneCache,
    window: crate::model::WindowId,
    changed: smithay::utils::Rectangle<i32, Physical>,
) -> bool {
    // A sampler with no recorded rect cannot be localized: keep the whole-scene refusal.
    if scene.samplers.is_empty() {
        return true;
    }
    // The changed window's position in the painted bottom-to-top stack. It left the stack between
    // the build and this paint: nothing can be proven. One borrow serves the rank and every
    // sampler owner lookup below.
    let managed = state.model.managed();
    let Some(rank) = managed.iter().position(|m| m.id == window) else {
        return true;
    };
    let current = state.model.current_workspace();
    // Absolute client-element span of the changed window when the cached scene still holds its
    // run. An element after it is painted behind the client, so its sampler never read the
    // changed pixels; this backs up the owner rows with the recorded paint order.
    let changed_run = scene
        .runs
        .iter()
        .find(|run| run.id == window)
        .map(|run| render::absolute_run(*run, scene.cursor_len));
    for sampler in &scene.samplers {
        let above = match sampler.owner {
            // A window's own backdrop captures the scene beneath it, never its own client.
            render::SamplerOwner::Window(id) | render::SamplerOwner::Titlebar(id)
                if id == window =>
            {
                false
            }
            render::SamplerOwner::Window(id) | render::SamplerOwner::Titlebar(id) => {
                match managed.iter().position(|m| m.id == id) {
                    Some(index) => {
                        let managed = &managed[index];
                        // `managed()` is bottom-to-top: only rows after `window` are stacked
                        // above it, and only a painted one can have emitted a sampler.
                        index > rank
                            && !managed.minimized
                            && managed.workspace == current
                            && state.window_wl_surface(id).is_some()
                    }
                    // The owner left the stack: ambiguous, refuse.
                    None => true,
                }
            }
            // A Dock is painted above the managed stack unless a fullscreen cover holds it back
            // (`below` Docks sit under every window, so they can never reach it; a missing entry
            // is ambiguous and stays conservative).
            render::SamplerOwner::Dock(index) => {
                state.unmanaged.get(index).is_none_or(|entry| !entry.below)
                    && crate::scene::walk_active_cover_on(state, &state.output).is_none()
            }
            // A popup tile is painted above the managed stack unless it is a `below` surface, which sits under
            // every window. Painted order is still checked by the element index in `sampler_reaches`, so a
            // window stacked above the popup never reaches its tile. A missing entry stays conservative.
            render::SamplerOwner::Popup(index) => {
                state.unmanaged.get(index).is_none_or(|entry| !entry.below)
            }
            // A native popup is never `below`, so it may be stacked above the changed window. Whether its
            // tile reaches the changed pixels is decided by the element index in `sampler_reaches`, as for an
            // X11 popup tile.
            render::SamplerOwner::NativePopup => true,
            // No identity and no element index: refuse conservatively.
            render::SamplerOwner::Unknown => true,
        };
        if !above {
            continue;
        }
        if sampler_reaches(sampler, scene.cursor_len, changed_run.as_ref(), changed) {
            return true;
        }
    }
    false
}

/// Whether one sampler reads the `changed` pixels, given that its owner is stacked above the changed window.
/// Painted behind the changed window's client run it read none of them. Sampler element indices are
/// cursor-relative like the runs, so `changed_run` is already absolute and the comparison adds the cursor
/// length. Split out of `backdrop_above_blocks` so the walk-order rule is testable without a `State`.
fn sampler_reaches(
    sampler: &render::SceneSampler,
    cursor_len: usize,
    changed_run: Option<&std::ops::Range<usize>>,
    changed: smithay::utils::Rectangle<i32, Physical>,
) -> bool {
    if let (Some(element), Some(run)) = (sampler.element, changed_run)
        && element.saturating_add(cursor_len) > run.end
    {
        return false;
    }
    sampler.rect.overlaps(changed)
}

pub struct Drm {
    session: LogindSession,
    device: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    renderer: GlowRenderer,
    formats: Vec<Format>,
    /// libinput, started at init. `None` only when the seat could not be assigned.
    libinput: Option<Libinput>,
    /// The libinput thread, when `FLAMEWM_INPUT_THREAD=1` started it. Then `libinput` stays `None`.
    input_thread: Option<input_thread::InputThread>,
    /// Seat name libinput is assigned to.
    seat: String,
    /// libinput keyboards, so Caps/Num/Scroll Lock LEDs follow the seat's xkb state.
    keyboards: Vec<smithay::reexports::input::Device>,
    /// libinput pointers, so the pointer controls reach devices already attached.
    pointers: Vec<smithay::reexports::input::Device>,
    /// Pointer controls last written to `pointers`; `None` until the first write.
    pointer_controls: Option<flamewm_api::pointer_controls::PointerControls>,
    /// LED state last written to `keyboards`.
    leds: smithay::input::keyboard::LedState,
    /// Card name of the scanout GPU, for the first-frame marker's `detail` and the log.
    gpu_name: String,
    /// `dev_t` of the GPU this backend drives; udev change events and resume events for it are ours.
    primary_dev: u64,
    surfaces: Vec<OutputSurface>,
    /// Next generation for a rebuilt or reset scanout surface; late flips of older generations are
    /// fenced instead of being attributed to a new surface on the same CRTC.
    surface_generation: u64,
    /// The DRM notifier source. Removed on the first error of an epoch so a driver that reports an
    /// error on every `process_events` cannot flood the loop; re-registered once on activation.
    drm_event_token: Option<RegistrationToken>,
    drm_error_epoch: u64,
    error_quiesced: bool,
    /// Epoch of the last activation that was allowed to rebuild after a quiesced error.
    rebuild_attempted_epoch: Option<u64>,
    /// The bounded retry timer, kept so an error can cancel it without waiting for it to fire.
    retry_token: Option<RegistrationToken>,
    /// The pending kept-fd resume retry timer (`events::arm_kept_fd_retry`). Tracked so a pause, a DRM
    /// error or a successful resume cancels it, and a newer activation supersedes it instead of
    /// running a second chain with its own budget.
    kept_fd_token: Option<RegistrationToken>,
    /// Render, vblank and device work are no-ops while the session is not ours.
    paused: bool,
    /// Why the render gate was last logged as closed, so each transition is reported once.
    gate: Option<&'static str>,
    retry_scheduled: bool,
    /// A connector rescan a hotplug settle owed while the seat was away (paused or inactive). The next
    /// successful kept-fd resume or device rebuild runs it, since both rescan or resume the outputs.
    rescan_owed: bool,
    /// Last full scene (cursor first), reused by cursor-only paints. `None` until the first paint and
    /// after a session pause, when its textures can no longer be trusted.
    scene: Option<SceneCache>,
    /// Output last given a cursor update. A cursor-only repaint needs only this output and the one
    /// the pointer is on now; every scene change still wakes all outputs.
    cursor_output: Option<String>,
    /// Occluded windows of the last full scene, reused by cursor-only paints: the window stack is
    /// part of the scene, so a paint that reuses the scene can reuse this answer too.
    occluded: Option<Vec<crate::model::WindowId>>,
    /// Per-10 s compositor cost log while a fullscreen window is active.
    fullscreen_cost: fullscreen_cost::FullscreenCost,
    /// CRTC and vblank sequence of the event being handled, read by the callback-before-wait answer
    /// so it shares the per-output prepaint memory. DRM sequences are per CRTC, so the pair is kept:
    /// one output's sequence must never be compared against another output's memory. `None` outside
    /// a vblank.
    vblank_sequence: Option<(u32, u32)>,
    /// The queue/present boundary of this session: what reached KMS and what came back from it. It is
    /// also what the bounded startup deadline asks, and the only source of its counters.
    first_frame: FirstFrameGate,
    /// The one-shot deadline for the first presented frame. Armed at init and after a resume, and
    /// removed by nothing but a presented frame: a queued flip must never disarm it.
    first_frame_deadline: Option<RegistrationToken>,
    /// Per-step startup timings, reported once (first presented frame or failed startup).
    timing: StartupTiming,
    /// A deferred GPU fence and a wedged one are each reported once, not per paint.
    sync_defer_logged: bool,
    sync_fail_logged: bool,
    /// Failed libinput seat assignments so far; bounded by [`input_retry_delay`].
    input_failures: u32,
    /// Relative pointer motion received since the last flush. Applied to the scene once per frame
    /// (or before any non-motion input), so clients see at most one motion per frame.
    motion: input::MotionBatch,
    handle: LoopHandle<'static, State>,
    /// Optional offload pool. `None` selection means the unchanged `GlowRenderer` path owns every
    /// frame; any build/import failure invalidates this and falls back to it.
    #[cfg(feature = "multi-gpu")]
    gpu: render::multi_gpu::GpuRuntime,
    /// Logind devices taken for the pool. Dropped on pause/hotplug, rebuilt when the session is
    /// active again; this is what makes a resume safe after logind revoked the old descriptors.
    #[cfg(feature = "multi-gpu")]
    render_nodes: Vec<render::multi_gpu::RenderNode>,
    /// Connector/CRTC set of the last pool generation. A modeset changes it and fences old frames.
    #[cfg(feature = "multi-gpu")]
    surface_signature: u64,
    /// The startup render plan, kept so a runtime DMA-BUF copy failure can downgrade its route (GS-3).
    #[cfg(feature = "multi-gpu")]
    render_decision: Option<device::RenderDecision>,
    /// Consecutive failing frames per DMA-BUF output connector (GS-3). Cleared by any clean frame.
    #[cfg(feature = "multi-gpu")]
    cross_failure_streaks: std::collections::HashMap<u64, u32>,
    /// Surface generation the streaks were counted under; a new generation starts from zero.
    #[cfg(feature = "multi-gpu")]
    cross_failure_generation: u64,
}

/// Owns the running tty backend. `main` holds it for the whole run and hands it back to
/// [`finish`] on every exit path, including a panic.
pub struct DrmHandle(pub Rc<RefCell<Drm>>);

thread_local! {
    /// Idle repaints already queued to re-attempt a failed retry-timer insert on the current retry
    /// debt. The paint tail increments it per fallback and clears it when the debt clears, a retry
    /// timer arms, or all timers are cancelled. Each pass re-runs the insert, so a transient failure
    /// recovers; a persistent one stops at `RETRY_IDLE_FALLBACK_LIMIT` passes instead of looping.
    static RETRY_IDLE_FALLBACK_PASSES: Cell<u32> = const { Cell::new(0) };
}

/// Idle repaints a single retry debt may spend re-attempting a failed retry-timer insert.
const RETRY_IDLE_FALLBACK_LIMIT: u32 = 64;

/// Clears the spent retry idle fallback, so the next retry debt starts a fresh generation.
fn reset_retry_idle_fallback() {
    RETRY_IDLE_FALLBACK_PASSES.set(0);
}

/// A closed render gate never reaches `settle_pending`, so queued native imports must be released at
/// the gate itself; a long suspend or lock otherwise grows fd/notifier state without bound. The
/// closure is the seam that keeps this decision pure and testable.
fn release_pending_when_gated(gate: Option<&'static str>, release: impl FnOnce()) -> bool {
    if gate.is_some() {
        release();
        true
    } else {
        false
    }
}

/// A new error starts a new epoch: the attempted marker is cleared so this device loss gets its own
/// bounded rebuild. Repeated errors before activation are no-ops.
fn quiesce_drm_error(quiesced: &mut bool, epoch: &mut u64, attempted: &mut Option<u64>) -> bool {
    if *quiesced {
        return false;
    }
    *quiesced = true;
    *epoch = epoch.wrapping_add(1);
    *attempted = None;
    true
}

/// An activation may rebuild once per epoch after a quiesced error. Without a preceding error it
/// leaves the normal resume path alone.
fn allow_drm_rebuild(quiesced: &mut bool, epoch: &mut u64, attempted: &mut Option<u64>) -> bool {
    if !*quiesced || *attempted == Some(*epoch) {
        return false;
    }
    *quiesced = false;
    *attempted = Some(*epoch);
    true
}

/// Removes both timers of one surface from the loop. Calloop 0.14 tokens have no `Drop`, so a token
/// left in a dropped or fenced surface would keep firing against a CRTC that may now be healthy.
fn cancel_surface_timers(handle: &LoopHandle<'static, State>, out: &mut OutputSurface) {
    // Every caller is a teardown or rebuild of the surface set (output removal, `drop_outputs`
    // before a rebuild, the device-reset repaint, a failed vblank's new generation, quiesce):
    // the next retry debt is a fresh generation, so it may spend its own idle fallback if its
    // timer insert fails. Without this, a flag spent on the dropped surfaces' debt survives the
    // rebuild and suppresses the one fallback the new debt is owed.
    RETRY_IDLE_FALLBACK_PASSES.set(0);
    out.stall_deadline = None;
    if let Some(token) = out.stall_token.take() {
        handle.remove(token);
    }
    if let Some(token) = out.refresh_token.take() {
        handle.remove(token);
    }
    // A watched fence source owns its fd: removing it closes the fd exactly once. The tracker's
    // cancel makes any token still held by a caller stale.
    cancel_fence_watch(handle, out);
    if let Some(token) = out.fence_repaint.take() {
        handle.remove(token);
    }
    cancel_throttle_recheck(handle, u32::from(out.crtc));
}

/// Removes one output's render-fence watch and its guard. A cancelled watch's held frame is never
/// submitted afterwards: the source is gone and the tracker token is stale. Used by every reset path
/// that makes the held frame's atomic state invalid.
fn cancel_fence_watch(handle: &LoopHandle<'static, State>, out: &mut OutputSurface) {
    if let Some(token) = out.render_watch.take() {
        handle.remove(token);
    }
    out.render_fence_deadline = None;
    if let Some(token) = out.render_fence_guard.take() {
        handle.remove(token);
    }
    out.render_fence.cancel();
    // The cancelled frame's feedback must not be attributed to a later flip, and its target is stale.
    out.held_feedback = None;
    out.frame_clock.set_held_target(None);
}

/// Watches the render fence of one frame on the loop and returns its source token. The tracker
/// begins a token for this output's generation. Only one watch exists per output: `draw_pass`
/// never paints a watched output, so nothing supersedes a live watch.
fn arm_render_fence_watch(
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    tracker: &mut FenceTracker,
    crtc: u32,
    generation: u64,
    fence: sync::FenceWatch,
) -> Result<RegistrationToken, String> {
    let token = tracker.begin(0, 0);
    let again = Rc::clone(drm);
    let on_poll = move |state: &mut State, poll| {
        on_render_fence(state, &again, crtc, generation, token, poll);
    };
    let watch = match fence {
        sync::FenceWatch::Native(fd) => watch_render_fence(handle, fd, on_poll),
        sync::FenceWatch::Legacy(fence) => sync::watch_legacy_fence(handle, fence, on_poll),
    };
    match watch {
        Ok(watch) => Ok(watch),
        Err(error) => {
            tracker.cancel();
            Err(error)
        }
    }
}

/// Readiness of a watched render fence. The source has already removed itself, so a terminal
/// outcome only clears the output's token and repaints through the planner, which queues the frame
/// at its `FrameClock` deadline and only if the fence is signaled. A fence that errored drops the
/// frame; neither outcome is device evidence, so nothing resets. A callback whose generation or
/// token no longer matches is stale and changes nothing.
fn on_render_fence(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    crtc: u32,
    generation: u64,
    token: FenceToken,
    poll: FencePoll,
) {
    let Ok(mut guard) = drm.try_borrow_mut() else {
        // The device is borrowed on this thread by a paint: an idle callback runs after that paint
        // returns, so re-deliver the same readiness there instead of spinning a 1 ms timer.
        let again = Rc::clone(drm);
        state.loop_handle.insert_idle(move |state| {
            on_render_fence(state, &again, crtc, generation, token, poll);
        });
        return;
    };
    let d = &mut *guard;
    let Some(index) = d
        .surfaces
        .iter()
        .position(|out| u32::from(out.crtc) == crtc && out.generation == generation)
    else {
        return;
    };
    let decision = d.surfaces[index].render_fence.on_fence_event(token, poll);
    if !is_terminal(decision) {
        return;
    }
    {
        let out = &mut d.surfaces[index];
        out.render_watch = None;
        // The guard source stays registered; clearing its deadline makes it drop itself when it fires.
        out.render_fence_deadline = None;
        out.frames.wake_keep_flips(&out.flips);
    }
    // `Lost` is device evidence, not a fence error: keep it distinct so the held frame is
    // dropped without being queued, and the loss stays visible instead of reading as a
    // one-frame glitch the repaint path silently papers over.
    let readiness = match decision {
        Decision::Present => Readiness::Signaled,
        Decision::Lost => Readiness::Lost,
        _ => Readiness::Errored,
    };
    resolve_held_frame(d, index, drm, readiness);
}

/// Decides what a finished watch does with the frame its output still holds: submit it or repaint.
/// The caller has removed the watch source and cleared its deadline. A repaint is the fallback whenever
/// the held frame cannot be submitted, so an output is never left owed nothing.
fn resolve_held_frame(d: &mut Drm, index: usize, drm: &Rc<RefCell<Drm>>, readiness: Readiness) {
    let must_wait = commit_errno::fence_state().must_wait();
    if held_frame_action(readiness, must_wait) == HeldFrame::Queue
        && submit_held_frame(d, index, drm)
    {
        return;
    }
    // Not submitted: this frame's feedback must never be attached to a later flip.
    d.surfaces[index].held_feedback = None;
    arm_fence_repaint(&d.handle, drm, &mut d.surfaces[index]);
}

/// Same-frame submit: queues the frame that the watch held, without rendering again (a re-render would
/// drop it, smithay `render_frame`). Mirrors the success arm of `draw_pass`. Returns `false` when smithay
/// refused the commit or had no frame (`EmptyFrame`); the output is then owed a bounded retry and the
/// caller repaints.
fn submit_held_frame(d: &mut Drm, index: usize, drm: &Rc<RefCell<Drm>>) -> bool {
    let ready = d.first_frame.ready();
    let crtc = u32::from(d.surfaces[index].crtc);
    let submitted = {
        let out = &mut d.surfaces[index];
        // Feedback was captured when this frame was rendered; no held feedback means no frame to submit.
        let Some(feedback) = out.held_feedback.take() else {
            return false;
        };
        out.compositor.set_async_flip(out.async_flip);
        match out.compositor.queue_frame(Some(feedback.into_inner())) {
            Ok(()) => {
                commit_errno::note_queued();
                out.frames.queue();
                out.frame_clock.set_held_target(None);
                let queued_ns = flip_clock_now_ns(out, Instant::now()).unwrap_or(0);
                out.pending_frames.note_queued(queued_ns);
                // The held frame was rendered before its watch ended, so damage that arrived meanwhile is not
                // in it. Keep the output owed a paint: the vblank that presents this frame paints the next one.
                out.frames.dirty = true;
                out.flips.push(out.generation, Instant::now());
                crate::pointer_stats::bump(crate::pointer_stats::Event::FrameQueued);
                // Same gate as the paint pass: the steady-state watchdog starts after the first frame.
                if ready {
                    arm_stall_watchdog(&d.handle, out, drm);
                }
                true
            }
            Err(error) => {
                let errno = commit_errno::frame_errno(&error);
                // A repeated EINVAL after this generation's device reset is not leftover CRTC state:
                // stop offering the one optional plane before the bounded retry respends its budget.
                if errno == Some(EINVAL)
                    && out.retry_attempts >= MAX_RETRIES
                    && out.escalated_generation == Some(out.generation)
                {
                    demote_cursor_plane(out);
                }
                // The watched fence is this frame's in-fence, so the refusal is judged as an in-fence commit.
                let action =
                    commit_errno::decide(errno, true, commit_errno::fence_state().retry_pending);
                commit_errno::note_action(action);
                match action {
                    // Device gone: a counted failure, so the bounded retry escalates.
                    commit_errno::CommitAction::DeviceLost => {
                        // No vblank will come from a lost device: drop the in-flight count with it.
                        out.pending_frames.reset();
                        out.frames.fail();
                    }
                    _ => out.frames.defer_sync(0, &out.flips),
                }
                // Held frames can be rejected on every repaint too. Share the ordinary commit
                // throttle so a persistent refusal cannot flood the session log through this path.
                if let Some(skipped) = commit_errno::take_commit_log(action) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: held frame not queued on {} errno={errno:?} action={action:?} skipped={skipped}: {error}",
                        out.output.name()
                    );
                }
                false
            }
        }
    };
    if submitted {
        d.note_queued(crtc);
    }
    submitted
}

/// Bound on one watched render fence. A fence still unsignaled after this long is a stalled GPU job,
/// not a dead device: the watch is dropped and the output repaints once. The repaint then takes the
/// bounded synchronous wait (`SYNC_WAIT_BUDGET`), so a fence that is merely slow costs at most that
/// wait instead of two seconds of frozen output. Never a DRM reset.
const HUNG_FENCE_GUARD: Duration = Duration::from_secs(2);

/// What an exhausted retry budget does for one output. The device is reset once per surface
/// generation; every later exhaustion re-spends the budget on the paced retry instead of leaving it at
/// the maximum. Left there, each pass would escalate again and request a full redraw, a busy loop that
/// never reaches a paced retry. Each failing commit is still logged, so a real failure stays visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escalation {
    ResetDevice,
    RespendBudget,
}

/// Least time between two device resets. Pause, resume and failed flips each start a new surface
/// generation, so the generation check alone lets every resume blank every screen. Within this window
/// a repeat exhaustion re-spends the budget on the paced retry instead.
const DEVICE_RESET_COOLDOWN: Duration = Duration::from_secs(30);

thread_local! {
    /// When the last device reset ran. Device-wide: a reset disables every plane of every output.
    static LAST_DEVICE_RESET: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Decides [`Escalation`] from whether this surface generation was already reset, and how long ago
/// the device was last reset (`None` when it never was).
fn escalation(
    already_reset_this_generation: bool,
    since_last_device_reset: Option<Duration>,
) -> Escalation {
    let cooling = since_last_device_reset.is_some_and(|since| since < DEVICE_RESET_COOLDOWN);
    if already_reset_this_generation || cooling {
        Escalation::RespendBudget
    } else {
        Escalation::ResetDevice
    }
}

/// The paced wake an escalated output must be given. `escalate_retry` leaves it dirty with no retry
/// debt (`OutputFrames::wake` clears `needs_retry`), and the escalated output is kept out of the owed
/// list of its own pass, so no timer is armed for it. Without this wake nothing paints the output until
/// unrelated input arrives: a black head. The wake spends budget, so a persistent failure escalates
/// again (paced, and device resets stay under the cooldown) instead of stalling.
fn escalated_retry_wake(
    now: Instant,
    crtc: u32,
    generation: u64,
    interval: Duration,
) -> (Instant, u32, u64, bool) {
    (now + interval, crtc, generation, true)
}

/// The retry interval of one output: its real vblank once it has flipped, `FRAME_RETRY` before that.
/// A 240 Hz output retries every 4.17 ms rather than every 16 ms.
fn output_retry_interval(out: &OutputSurface) -> Duration {
    let interval_ns = out.frame_clock.interval_ns();
    if out.frame_clock.last_flip().is_some() && interval_ns > 0 {
        Duration::from_nanos(interval_ns)
    } else {
        FRAME_RETRY
    }
}

/// Arms the long-bound guard for a live fence watch. One guard per watch; the guard is removed when the
/// watch resolves normally, so it only fires for a fence that never signaled.
fn arm_hung_fence_guard(
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    out: &mut OutputSurface,
) {
    // One persistent guard per output: a new watch only moves the deadline. The live source checks it
    // when it fires, so a frame costs no timer insert or remove.
    out.render_fence_deadline = Some(Instant::now() + HUNG_FENCE_GUARD);
    if out.render_fence_guard.is_some() {
        return;
    }
    let crtc = u32::from(out.crtc);
    let generation = out.generation;
    let again = Rc::clone(drm);
    match handle.insert_source(
        Timer::from_duration(HUNG_FENCE_GUARD),
        move |_, (), _state| {
            let Ok(mut guard) = again.try_borrow_mut() else {
                return TimeoutAction::ToDuration(Duration::from_millis(1));
            };
            let d = &mut *guard;
            let Some(index) = d
                .surfaces
                .iter()
                .position(|out| u32::from(out.crtc) == crtc && out.generation == generation)
            else {
                return TimeoutAction::Drop;
            };
            let now = Instant::now();
            let deadline_now = d.surfaces[index].render_fence_deadline;
            match deadline_now {
                // Every watch resolved since the last arm: nothing left to guard.
                None => {
                    d.surfaces[index].render_fence_guard = None;
                    TimeoutAction::Drop
                }
                // A newer watch moved the deadline out: wait out the rest of its bound.
                Some(deadline) if deadline > now => {
                    TimeoutAction::ToDuration(deadline.saturating_duration_since(now))
                }
                Some(_) => {
                    // This source has fired: its token is spent.
                    let out = &mut d.surfaces[index];
                    out.render_fence_guard = None;
                    out.render_fence_deadline = None;
                    if let Some(watch) = out.render_watch.take() {
                        d.handle.remove(watch);
                        out.render_fence.cancel();
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: render fence unsignaled after {}ms on {}; repainting once, held frame dropped (no device reset)",
                            HUNG_FENCE_GUARD.as_millis(),
                            out.output.name()
                        );
                        out.frames.wake_keep_flips(&out.flips);
                        // Hung maps to Repaint: the fence is unsignaled, so queuing would break the in-fence contract.
                        resolve_held_frame(d, index, &again, Readiness::Hung);
                    }
                    TimeoutAction::Drop
                }
            }
        },
    ) {
        Ok(token) => out.render_fence_guard = Some(token),
        Err(error) => {
            // Without the guard a never-signaling fence would leave this watch registered and the
            // output skipped indefinitely, so resolve as hung now: drop the watch and repaint.
            out.render_fence_guard = None;
            out.render_fence_deadline = None;
            if let Some(watch) = out.render_watch.take() {
                handle.remove(watch);
                out.render_fence.cancel();
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: hung-fence guard unavailable on {}: {error}; repainting once, held frame dropped (no device reset)",
                    out.output.name()
                );
                out.frames.wake_keep_flips(&out.flips);
                out.held_feedback = None;
                arm_fence_repaint(handle, drm, out);
            }
        }
    }
}

/// Repaints a watched output at its planned deadline: the frame's target when one is planned, else
/// the next `FrameClock` vblank. A one-shot timer owned by the output (`fence_repaint`), removed by the
/// surface cancel. No retry budget is spent here, so a slow GPU never escalates to a device reset.
fn arm_fence_repaint(
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    out: &mut OutputSurface,
) {
    if out.fence_repaint.is_some() {
        return;
    }
    let now = Instant::now();
    let deadline = out
        .frame_target
        .or_else(|| clock_next_vblank_at(out, now))
        .unwrap_or(now);
    let delay = deadline
        .saturating_duration_since(now)
        .max(Duration::from_millis(1));
    let crtc = u32::from(out.crtc);
    let generation = out.generation;
    let again = Rc::clone(drm);
    let idle_drm = Rc::clone(drm);
    match handle.insert_source(Timer::from_duration(delay), move |_, (), state| {
        let Ok(mut d) = again.try_borrow_mut() else {
            // Keep the source alive: its token stays recorded until it actually fires.
            return TimeoutAction::ToDuration(Duration::from_millis(1));
        };
        let mut render = false;
        if let Some(out) = d
            .surfaces
            .iter_mut()
            .find(|out| u32::from(out.crtc) == crtc)
        {
            render =
                timer_generation_matches((crtc, generation), u32::from(out.crtc), out.generation);
            if render {
                out.fence_repaint = None;
            }
        }
        drop(d);
        if render {
            render_all(state, &again);
        }
        TimeoutAction::Drop
    }) {
        Ok(token) => out.fence_repaint = Some(token),
        Err(error) => {
            // No timer and no watch remain, and `wake_keep_flips` left no retry debt, so the owed
            // repaint would be stranded: a later scene-skipped paint could clear `dirty` with
            // nothing left to re-plan it. Hand the repaint to the bounded retry instead, as the
            // fence-watch arm does when its source cannot be inserted.
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: fence repaint timer unavailable on {}: {error}; bounded retry owes the repaint",
                out.output.name()
            );
            out.frames.defer_sync(0, &out.flips);
            // The retry timer is armed only by a paint tail, and with no flip in flight no
            // vblank will ever cause that paint: the debt above would strand until unrelated
            // input. An idle callback needs no new source, so it cannot fail the way the timer
            // just did; it runs the owed `render_all` after this dispatch, whose tail arms the
            // bounded retry. With a flip in flight its vblank causes that paint instead.
            if out.flips.is_empty() {
                handle.insert_idle(move |state| render_all(state, &idle_drm));
            }
        }
    }
}

/// Arms the bounded pageflip watchdog for the flips in flight. Shared by the paint pass and the vblank
/// that found no submission. One persistent source per output: a flip sets the deadline only when none is
/// pending, and inserts a source only when none is registered. Flips never insert or remove it, so the
/// steady state costs no timer work per frame.
fn arm_stall_watchdog(
    handle: &LoopHandle<'static, State>,
    out: &mut OutputSurface,
    drm: &Rc<RefCell<Drm>>,
) {
    let Some(oldest) = out.flips.oldest() else {
        return;
    };
    // The source checks the oldest flip, so this deadline is never later than that flip's window. A
    // deadline left by an earlier flip is earlier still, and the source moves it when it fires.
    let due = oldest.queued_at + PAGEFLIP_STALL_WINDOW;
    let deadline = *out.stall_deadline.get_or_insert(due);
    if out.stall_token.is_some() {
        return;
    }
    let crtc = u32::from(out.crtc);
    let generation = out.generation;
    let again = Rc::clone(drm);
    let delay = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    match handle.insert_source(Timer::from_duration(delay), move |_, (), state| {
        on_pageflip_stall(state, &again, crtc, generation)
    }) {
        Ok(token) => out.stall_token = Some(token),
        Err(error) => flamewm_api::diag_eprintln!(
            "flamewm-wayland: pageflip watchdog could not be armed: {error}"
        ),
    }
}

/// Starts the tty backend. Registers the session, DRM, udev and redraw-wake sources on `handle` and
/// starts libinput and renders the first frame; vblank events drive the rest.
///
/// On a failed startup the one-shot `startup timing` line is emitted with the steps that completed,
/// so a black session can be localized from the log alone.
///
impl Drm {
    /// GS-3: attributes one frame's cross-GPU copy failures to every DMA-BUF output. A route whose
    /// consecutive count reaches the threshold is downgraded to a CPU upload once, through
    /// `recover_render`. A clean frame, or a new surface generation, resets every count.
    #[cfg(feature = "multi-gpu")]
    fn note_cross_copy_failures(&mut self, failures: u32) {
        if self.cross_failure_generation != self.surface_generation || self.surfaces.is_empty() {
            self.cross_failure_streaks.clear();
            self.cross_failure_generation = self.surface_generation;
        }
        if failures == 0 {
            self.cross_failure_streaks.clear();
            return;
        }
        let connectors: Vec<u64> = match self.render_decision.as_ref() {
            Some(decision) => decision
                .plan
                .routes
                .iter()
                .filter(|route| route.copy == gpu_select::CopyPath::DmaBuf)
                .map(|route| route.connector)
                .collect(),
            None => return,
        };
        for connector in connectors {
            let previous = self
                .cross_failure_streaks
                .get(&connector)
                .copied()
                .unwrap_or(0);
            let consecutive = gpu_failure::next_consecutive(previous, failures);
            let action =
                gpu_failure::copy_failure_action(consecutive, gpu_select::CopyPath::DmaBuf);
            if action == gpu_failure::CopyFailureAction::Downgrade {
                self.cross_failure_streaks.remove(&connector);
                if let Some(decision) = self.render_decision.as_mut() {
                    device::recover_render(decision, gpu_select::Failure::DmaBufCopy { connector });
                }
            } else {
                self.cross_failure_streaks.insert(connector, consecutive);
            }
        }
    }

    /// Claims a fresh generation for a surface built or fenced now.
    fn next_surface_generation(&mut self) -> u64 {
        self.surface_generation = next_generation(self.surface_generation);
        self.surface_generation
    }

    /// Starts a fresh error epoch and clears the consumed rebuild marker.
    fn quiesce_error_epoch(&mut self) -> bool {
        quiesce_drm_error(
            &mut self.error_quiesced,
            &mut self.drm_error_epoch,
            &mut self.rebuild_attempted_epoch,
        )
    }

    /// Consumes the one rebuild allowed for this error epoch. Borrowing the three fields inside the
    /// method avoids multiple mutable borrows through a `RefMut<Drm>` at the call site.
    fn unlock_error_rebuild(&mut self) -> bool {
        allow_drm_rebuild(
            &mut self.error_quiesced,
            &mut self.drm_error_epoch,
            &mut self.rebuild_attempted_epoch,
        )
    }

    /// Cancels the timers of a surface being dropped or fenced. The caller owns the surface, so this
    /// can be used while a drain of `surfaces` is in progress.
    fn cancel_surface_timers(&mut self, out: &mut OutputSurface) {
        cancel_surface_timers(&self.handle, out);
    }

    /// Cancels every timer of the session that can act on scanout: surfaces, startup deadline and
    /// bounded retry. Each token is removed explicitly; calloop 0.14 has no token `Drop`.
    fn cancel_all_timers(&mut self) {
        for out in &mut self.surfaces {
            cancel_surface_timers(&self.handle, out);
        }
        if let Some(token) = self.first_frame_deadline.take() {
            self.handle.remove(token);
        }
        if let Some(token) = self.retry_token.take() {
            self.handle.remove(token);
        }
        if let Some(token) = self.kept_fd_token.take() {
            self.handle.remove(token);
        }
        self.retry_scheduled = false;
        RETRY_IDLE_FALLBACK_PASSES.set(0);
    }

    /// Cancels the render-fence watch of every output. A device-level reset invalidates each held
    /// frame's atomic state, so none of them may be submitted afterwards.
    pub(super) fn cancel_all_fence_watches(&mut self) {
        for out in &mut self.surfaces {
            cancel_fence_watch(&self.handle, out);
        }
    }

    /// The bounded retry budget of one output is spent. Reset its atomic state and restore the last
    /// mode that actually presented, once for this generation, then leave the repaint to the caller.
    fn escalate_retry(&mut self, index: usize) {
        let generation = self.surfaces[index].generation;
        let reset_done = self.surfaces[index].escalated_generation == Some(generation);
        let now = Instant::now();
        let since_reset = LAST_DEVICE_RESET
            .get()
            .map(|at| now.saturating_duration_since(at));
        if escalation(reset_done, since_reset) == Escalation::RespendBudget {
            // No second device reset for this generation. The budget goes back to the paced retry, so
            // the next exhaustion is paced too, not a full redraw on every pass.
            self.surfaces[index].retry_attempts = 0;
            return;
        }
        LAST_DEVICE_RESET.set(Some(now));
        // The device reset disables every plane, so held frames of all outputs die with it.
        self.cancel_all_fence_watches();
        if let Err(error) = self.device.reset_state() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: retry escalation device reset failed: {error}"
            );
        }
        // Every watch is gone, so an output whose held frame died must be owed a fresh render.
        for other in &mut self.surfaces {
            other.frames.wake(&mut other.flips);
            other.vrr_exit_left = 0;
        }
        let out = &mut self.surfaces[index];
        // The device reset above wakes every output into a fresh retry debt; like a surface
        // teardown, it starts a new generation for the idle fallback (see `cancel_surface_timers`).
        RETRY_IDLE_FALLBACK_PASSES.set(0);
        // A rebuilt device re-probes in-fences; a refusal from the dead device must not keep the loop blocking.
        commit_errno::reset_fence_policy();
        out.escalated_generation = Some(generation);
        out.retry_attempts = 0;
        out.vrr_exit_left = 0;
        out.frames.park(&mut out.flips);
        out.frames.wake(&mut out.flips);
        out.flips.clear();
        // The flip the watchdog guarded is gone: remove its source so a later flip can arm its own.
        out.stall_deadline = None;
        if let Some(token) = out.stall_token.take() {
            self.handle.remove(token);
        }
        // A watched frame of the reset state must never be submitted after the reset.
        cancel_fence_watch(&self.handle, out);
        if let Err(error) = out.compositor.reset_state() {
            flamewm_api::diag_eprintln!("flamewm-wayland: retry escalation reset failed: {error}");
        }
        if let Some(good) = out.rollback.abandon()
            && let Err(error) = out.compositor.use_mode(good.mode)
        {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: retry escalation use_mode failed: {error}"
            );
        }
        stage_line(Stage::Drm, StageStatus::Fail, "render_retry_exhausted");
    }

    /// Records the notifier token of a device that was just opened or rebuilt.
    fn set_drm_event_token(&mut self, token: RegistrationToken) {
        self.drm_event_token = Some(token);
    }

    /// Re-registers the notifier after an error removed it. The kept-fd resume has no fresh
    /// `DrmDeviceNotifier` value, so a replacement source is built on the same device fd; the
    /// notifier keeps its internal alive after the temporary device is dropped.
    fn rearm_drm_notifier(&mut self, drm: &Rc<RefCell<Drm>>) -> Result<(), Box<dyn Error>> {
        if self.drm_event_token.is_some() {
            return Ok(());
        }
        let (device, notifier) = DrmDevice::new(self.device.device_fd().clone(), false)?;
        drop(device);
        let again = Rc::clone(drm);
        let token = self
            .handle
            .insert_source(notifier, move |event, metadata, state| {
                let started = Instant::now();
                on_drm_event(state, &again, event, metadata.take());
                slow_frame::note_dispatch("drm", started.elapsed());
            })?;
        self.drm_event_token = Some(token);
        Ok(())
    }

    /// Returns every CRTC with a night-light, brightness or client gamma table to the identity ramp.
    pub(super) fn reset_blue_light(&mut self) {
        for surface in &self.surfaces {
            let carries_tint = surface.external_applied
                || surface
                    .blue_light
                    .applied
                    .is_some_and(|intensity| intensity > 0 || surface.blue_light.gain < 100);
            if carries_tint
                && let Err(step) =
                    outputs::gamma_commit(&self.device, surface.crtc, surface.gamma, None)
            {
                flamewm_api::diag_eprintln!("flamewm-wayland: gamma reset failed at {step}");
            }
        }
    }

    /// Stops every device exactly once and forgets all in-flight frames. Idempotent: a second
    /// pause before a resume does not suspend twice, which makes it safe from both the pause
    /// handler and [`finish`].
    ///
    /// Only a logind `PauseDevice` for the scanout card (or [`finish`]) reaches this.
    fn quiesce(&mut self) {
        // A paused session is intentional: the freeze watchdog must not abort it.
        crate::watchdog::set_suspended(true);
        // Queued imports are failed at the paint gate, which owns `State`; quiesce has no State.
        // Remove the timer too: clearing the flag alone lets a pre-pause retry fire after resume.
        if let Some(token) = self.retry_token.take() {
            self.handle.remove(token);
        }
        // A kept-fd resume retry must not run against a seat that was just paused: it would take master
        // back on a device logind has revoked. The next activation arms a fresh chain.
        if let Some(token) = self.kept_fd_token.take() {
            self.handle.remove(token);
        }
        self.retry_scheduled = false;
        RETRY_IDLE_FALLBACK_PASSES.set(0);
        self.scene = None;
        #[cfg(feature = "multi-gpu")]
        {
            // Drops the pool and fences the dmabuf cache it fed (`GpuRuntime::invalidate`).
            self.gpu.invalidate();
            // Logind revoked render cards with the session: give them back now and take fresh ones
            // on the next active paint. A stale GBM clone must never survive a VT switch.
            self.render_nodes.clear();
        }
        self.cursor_output = None;
        self.occluded = None;
        // The session takes every scanout surface: fence their generations before any flip can
        // come back from the new owner of a CRTC.
        let generation = self.next_surface_generation();
        let cursor_size = self.device.cursor_size();
        for out in &mut self.surfaces {
            out.generation = generation;
            reprobe_demoted_cursor(out, (cursor_size.w, cursor_size.h));
            out.frames.park(&mut out.flips);
            // Pending-frame counter: the flips in flight are gone with the session (resume follows a pause).
            out.pending_frames.reset();
            // The flip is gone with the session, so its stall is not ours to report any more.
            out.flips.clear();
            // A paused session loses planes and VRR state: re-evaluate both on the next paint.
            out.vrr_enabled = false;
            out.vrr_candidate = false;
            out.vrr_exit_left = 0;
            out.cursor_change = CursorChange::None;
            // The snapshot describes the plane as the last owner left it. Resume re-evaluates the planes,
            // so the next pointer pass must not diff against it (a plan of Idle would leave the pointer
            // off this output until the next motion). `None` makes that pass paint through the render path.
            out.cursor_snapshot = None;
            out.last_present = None;
            out.frame_target = None;
            out.retry_attempts = 0;
            cancel_surface_timers(&self.handle, out);
        }
        // A flip that was in flight is gone with the session, so the first-frame gate forgets it: a
        // vblank of the new owner of this CRTC must not be read as our presented frame.
        self.first_frame.pause();
        if self.paused {
            return;
        }
        // Restore desktop modes while the device is still ours (VT switch or suspend; G19/G21).
        self.end_all_mode_leases(lease::EndReason::Vt);
        self.paused = true;
        self.suspend_input();
        self.device.pause();
    }

    /// One scheduling pass: plans every output, paints the ones that need it, writes a pending
    /// dump and sends frame callbacks. Idle outputs paint nothing.
    fn paint(&mut self, state: &mut State, drm: &Rc<RefCell<Drm>>) {
        // Slow-frame pass: closes on every return path. Budget is the first output's frame period.
        let budget = self
            .surfaces
            .first()
            .map(|out| refresh_interval(&out.output));
        let _slow = slow_frame::begin(budget);
        // DPMS hook 5: queued power writes land before this paint's per-output gate reads the registry.
        slow_frame::phase("dpms", || outputs::commit_power(self, state, None));
        // A live shell scale change edits the outputs in place; re-place them and rebuild the layout
        // before this paint reads the pointer rows, output rects or the scale table.
        if outputs::layout_scales_stale(self, state) {
            slow_frame::phase("reflow", || outputs::reflow_after_scale_change(self, state));
        }
        // Not an early return when every output is asleep: the paint still has to run `flush_pending_configure`
        // (client configures are not held by a dark output), consumes `take_scene_dirty` and `take_redraw`, applies
        // pending motion and answers owed dumps. Skipping the scene build here would lose those flags, so the
        // all-asleep case keeps the full pass; the per-output DPMS gate below is what keeps dark outputs silent.
        // Same condition as the gate below: a paint on an active session clears the suspension.
        crate::watchdog::set_suspended(self.paused || !self.session.is_active());
        // The gate is reported on every transition, so a session that was taken away can never look
        // like a silent black screen.
        let gate = if self.paused {
            Some("session-paused")
        } else if !self.session.is_active() {
            Some("session-inactive")
        } else {
            None
        };
        self.log_gate(gate);
        // Readbacks queued by an earlier paint are mapped here once their fence has signalled. Runs
        // with no surfaces too, so copies of an unplugged output are refused.
        if gate.is_none() {
            render::collect_screencopy(state, &mut self.renderer);
        }
        if release_pending_when_gated(gate, || state.release_pending_dmabufs())
            || self.surfaces.is_empty()
        {
            // Rebuild the scene after resuming, when hardware tables may have been reset.
            if !state.blue_light_lut_outputs.is_empty() {
                state.blue_light_lut_outputs.clear();
                state.bump_stamp_generation();
                state.request_paint();
            }
            return;
        }
        #[cfg(feature = "multi-gpu")]
        {
            // Modeset/hotplug/resume topology changes fence pooled renderers: their GBM clones
            // belong to the old connector set. The rebuild happens here, before any frame borrows.
            let signature = self.surfaces.iter().fold(0u64, |hash, out| {
                let mode = out.output.current_mode();
                hash.wrapping_mul(33)
                    .wrapping_add(u64::from(u32::from(out.crtc)))
                    .wrapping_add(
                        mode.map_or(0, |mode| (mode.size.w as u64) << 32 | mode.size.h as u64),
                    )
            });
            let first_signature = self.surface_signature == 0;
            let changed = self.surface_signature != 0 && signature != self.surface_signature;
            self.surface_signature = signature;
            slow_frame::phase("gpu_pool", || {
                render::multi_gpu::refresh(
                    &mut self.gpu,
                    &mut self.render_nodes,
                    &self.session,
                    &self.seat,
                    self.primary_dev,
                    &self.gbm,
                    render::multi_gpu::RefreshConditions {
                        connected: true,
                        topology_changed: changed,
                    },
                );
            });
            // `refresh` invalidates the pool on a topology change or a lost node, and a successful
            // build installs a new one: both fence the dmabuf cache inside `GpuRuntime`.
            // The offload tranche needs the pool's render node, so it is installed once the pool exists
            // and again whenever the surface set changes (audit S3).
            #[cfg(feature = "multi-gpu")]
            if first_signature || changed {
                outputs::refresh_scanout_feedback(self);
            }
        }
        let stats_before = presentation_stats();
        // The protocol global belongs to the live scanout device: create it once, retarget its
        // timelines after a resume/rebuild. Acquire sources are armed by the event loop (main.rs).
        state.ensure_drm_syncobj(self.device.device_fd());
        // Temporary-mode lease requests from the focus and fullscreen paths (G19), default-off.
        slow_frame::phase("mode_lease", || self.apply_mode_leases(state));
        // Settle the hardware path before building each output's scene. An output with a
        // working LUT must never also receive the software veil used by another output.
        let mut veil_changed = false;
        let previous_count = state.blue_light_lut_outputs.len();
        state.blue_light_lut_outputs.retain(|output| {
            self.surfaces
                .iter()
                .any(|surface| &surface.output == output)
        });
        veil_changed |= previous_count != state.blue_light_lut_outputs.len();
        // wlr-gamma-control ramps settle first: a held output's table is its client's, so the built-in
        // pass below leaves it alone.
        outputs::settle_external_ramps(&self.device, &mut self.surfaces, state);
        for out in &mut self.surfaces {
            // A failed write stays failed until a rescan or resume resets the state: clearing it
            // here retried on every paint and flooded the CRTC with commits (EBUSY stalls).
            // One owned name per output per paint (`Output::name` clones a String).
            let name = out.output.name();
            let gain = state.output_brightness.gamma_gain(&name);
            // A held output has no warmth veil: its client's ramp is the tint, and it is in the table.
            let held = state.gamma.holds_output(&name);
            out.blue_light_lut = held
                || outputs::sync_blue_light(
                    &self.device,
                    out.crtc,
                    out.gamma,
                    &mut out.blue_light,
                    state.blue_light_intensity,
                    gain,
                ) == gamma::BlueLightPath::Lut;
            let index = state
                .blue_light_lut_outputs
                .iter()
                .position(|output| output == &out.output);
            match (state.blue_light_intensity > 0 && out.blue_light_lut, index) {
                (true, None) => {
                    state.blue_light_lut_outputs.push(out.output.clone());
                    veil_changed = true;
                }
                (false, Some(index)) => {
                    state.blue_light_lut_outputs.swap_remove(index);
                    veil_changed = true;
                }
                _ => {}
            }
            // An output whose table does not carry its gain gets the overlay dim instead. A client's
            // ramp replaces the built-in curve, so it never carries the brightness gain either.
            state
                .output_brightness
                .record_lut(&name, out.blue_light_lut && !held);
        }
        if veil_changed {
            // Invalidate cached scenes when an output changes between LUT and veil.
            state.bump_stamp_generation();
            // Preserve full damage if every output is deferred and the scene is re-owed.
            state.request_paint();
        }
        // The cached primary scene must also be rebuilt on intensity changes, including
        // changes that occur while a paced rebuild is still pending.
        let veil_stale = self
            .scene
            .as_ref()
            .is_some_and(|scene| scene.veil_stamp != drm_blue_light_stamp(state));
        // Client dmabufs queued by `DmabufHandler` are imported here, where the renderer is.
        #[cfg(feature = "multi-gpu")]
        {
            // Cross-GPU path first. The pool renderer borrows `self.gpu`, so it is dropped before any
            // other `self.gpu` call. A cross-import failure is logged by dmabuf and falls back to Glow.
            // It does not invalidate the pool: only failed offload frames feed the backoff.
            // Only build the pool renderer when an import is actually queued: an idle paint must not
            // construct a MultiRenderer for nothing.
            // Pending imports name no output, so their copy format is the anchor: the allocated format of
            // the first output on the offload card (`allocator::anchor_copy_format`), never the plane
            // formats of an arbitrary surface. Each frame below still copies in its own output's format.
            let anchor = anchor_copy_format(&self.surfaces, self.primary_dev);
            let mut pool = match self.gpu.offload_pair(self.primary_dev) {
                Some((render, output)) if !state.pending_dmabufs.is_empty() => {
                    match self.gpu.renderer(render, output, anchor) {
                        Some(Ok(renderer)) => Some(renderer),
                        _ => None,
                    }
                }
                _ => None,
            };
            let cross_failures = slow_frame::phase("dmabuf_import", || {
                crate::dmabuf::settle_pending_with_pool(
                    state,
                    &mut self.renderer,
                    pool.as_mut(),
                    anchor,
                )
            });
            drop(pool);
            self.note_cross_copy_failures(cross_failures);
        }
        #[cfg(not(feature = "multi-gpu"))]
        slow_frame::phase("dmabuf_import", || {
            crate::dmabuf::settle_pending(state, &mut self.renderer);
        });
        // Same per-paint stale-surface sweep as the nested path (`render/mod.rs:1375`): a client
        // that dies before its role-destroy callback keeps its home output otherwise. Only dead
        // keys are removed, so no live element, geometry or pixel changes. Precedent:
        // `.vendor/smithay-master/src/desktop/space/mod.rs:427` and
        // `.vendor/cosmic-epoch/cosmic-comp/src/shell/mod.rs:1675,2763` retain only live surfaces
        // on each refresh.
        // A paint answers the frame callbacks, and a client that wants another frame commits a
        // buffer, which calls `State::request_redraw` (see `handlers::commit`). The dirty flag is
        // therefore this compositor's "a client frame callback is outstanding" signal, read before
        // the request is consumed. A frame-only commit owes its callback without a repaint, and is
        // recorded as its own debt (`note_frame_callback_owed`), so it counts here too.
        state.flush_pending_configure();
        let callback_debt = state.take_frame_callback_owed();
        let has_callback = state.redraw_pending() || callback_debt;
        // Coalesced: every request since the last paint becomes one frame. The scene flag is read
        // with it so only a pure cursor repaint is ever scoped to fewer outputs; motion applied
        // below is merged back into it.
        let redraw = state.take_redraw();
        // The window whose pixel commits are the only scene request. Read before the scene flag is taken.
        let pixel_window = state.pixel_scene_window();
        // The root surface damage of the same pixel commits; taken here so each paint sees only its own.
        let pixel_damage = take_commit_damage();
        // A fast ring that ended or was deferred owes one full scrub paint (taken by the build below).
        // A veil path flip changes the scene element list, so the cached cursor-only scene must be rebuilt.
        let mut scene_dirty = state.take_scene_dirty()
            || veil_changed
            || veil_stale
            || state.snap_preview.scrub_owed()
            // The rubber band is spliced over its cached slice (`render::ring_plan`), hidden or shown.
            // Only a scene with no recorded band slot needs the full build.
            || self.scene.as_ref().is_some_and(|scene| {
                render::ring_plan(&scene.ring, render::ring_key(state)) == render::RingPlan::Full
            });
        // A mode, resize, scale or hotplug change leaves the cached elements and their physical
        // sampled rects in the old mode's coordinates. Comparing them with a new-mode window
        // rect could wrongly allow a pixel patch over a stale backdrop, so a stamp mismatch
        // forces a full rebuild under the current mode (the fast gate below refuses as well).
        // Both stamp sites in this pass read the same `&State` with no `&mut State`, layout
        // mutation or callback between them (only `scrub_owed`/`paint_scene_damage` reads),
        // so the verdict is computed once here and reused by the fast gate below; a pass that
        // already owed a scene build leaves it `None` and the fast gate computes it as before.
        let stamp_verdict = if scene_dirty {
            None
        } else {
            let verdict = self.scene.as_ref().map(|scene| scene.stamp_matches(state));
            if verdict == Some(false) {
                scene_dirty = true;
            }
            verdict
        };
        // A taken scene change is owed to the outputs even without a redraw request: a paced request
        // (`request_cursor_paint`) sets the scene flag first and the redraw flag only when its timer
        // fires, so a vblank paint in between would otherwise consume the change and draw no output.
        let dirty = owes_frames(redraw, scene_dirty);
        // The bounded damage of that scene paint. A scrub is a whole-scene refresh, so it keeps `None`
        // (every output owed). Read right after `take_scene_dirty`, which is what fills it.
        let scene_damage = paint_damage_with_global_effect(
            state.snap_preview.scrub_owed() || veil_changed || veil_stale,
            state.paint_scene_damage(),
        );
        // Game fast path candidate: a pixel-only request for a window whose client run the cached scene holds,
        // with every gate open, and whose rect overlaps an output. The final decision is made where the cached
        // scene is taken; a fallback wakes every output, so skipping an output here never hides a frame.
        let fast_window = pixel_window
            .filter(|_| {
                let cached = self.scene.as_ref();
                state.game_fast_path_taken(
                    self.motion.is_pending(),
                    cached.is_some(),
                    cached.is_some_and(|scene| {
                        // Stale stamp: the sampled rects belong to another mode/scale, so no
                        // overlap verdict against them is sound; refuse and rebuild. Reuses
                        // the paint-gate verdict above when it ran (same `&State`, see there).
                        !stamp_verdict.unwrap_or_else(|| scene.stamp_matches(state))
                            // Rect-scoped sampling: only a change meeting a sampled backdrop rect
                            // blocks, and only when that sampler is stacked above the window (a
                            // backdrop captures the scene beneath it).
                            || pixel_window.and_then(|id| state.model.get(id)).map_or(
                                scene.sampled,
                                |managed| {
                                    // The commit's own damage bounds the pixels that changed, so a sampler the
                                    // client's damage cannot reach no longer refuses the fast path. Without a
                                    // rect (empty, unknown, or a resized buffer) the whole client rect is the
                                    // changed region, as before.
                                    let changed = match pixel_damage {
                                        CommitDamage::Rect((dx, dy, dw, dh)) => {
                                            render::client_backdrop_rect(
                                                crate::model::Rect::new(
                                                    managed.rect.x + dx,
                                                    managed.rect.y + dy,
                                                    dw,
                                                    dh,
                                                ),
                                                state.output_scale(),
                                            )
                                        }
                                        CommitDamage::Empty | CommitDamage::Unknown => {
                                            render::client_backdrop_rect(
                                                managed.rect,
                                                state.output_scale(),
                                            )
                                        }
                                    };
                                    render::sampled_blocks(
                                        scene.sampled,
                                        &scene.samplers,
                                        changed,
                                    ) && backdrop_above_blocks(
                                        state,
                                        scene,
                                        managed.id,
                                        changed,
                                    )
                                },
                            )
                    }),
                    pixel_window.is_some_and(|id| {
                        cached.is_some_and(|scene| scene.runs.iter().any(|run| run.id == id))
                    }),
                )
            })
            // A veil flip changes the shared veil element, which the pixel splice below would
            // otherwise keep from the cached scene even though `scene_dirty` is set (the build
            // is cursor-only when the fast path is used). Refuse and take the full build.
            .filter(|_| !veil_changed && !veil_stale)
            .filter(|&id| {
                state
                    .layout_outputs
                    .iter()
                    .any(|name| state.output_overlaps_window(name, id))
            });
        // A copy for an output that is asleep (DPMS off, or its power change in flight) can never be served by
        // a paint: the gate below skips that output. It is failed here instead of parking until a wake, and it
        // does not force a Draw. The copies left in `screencopy_pending` are the ones an awake output serves.
        let (servable_copies, dark_copies) = split_copies_by_power(
            std::mem::take(&mut state.screencopy_pending),
            |copy| copy.output.as_str(),
            |name| {
                let missing = name != state.output.name()
                    && !state
                        .output_handles
                        .iter()
                        .any(|output| output.name() == name && output.current_mode().is_some());
                missing
                    || (state.output_power.applied_mode(name).is_some()
                        && !state.output_power.frame_allowed(name))
            },
        );
        state.screencopy_pending = servable_copies;
        crate::screencopy::fail(dark_copies);
        let pending = self.motion.is_pending()
            || state.session_locked
            || state.dump.is_some()
            || !state.screencopy_pending.is_empty()
            || self
                .surfaces
                .iter()
                .any(|out| out.frames.needs_retry || out.frames.sync_waited_ms > 0);
        // The only scene request is a fullscreen window's own pixels, contained in its output: no
        // other output can change, even when this paint takes the full build (mouse motion, scrub).
        let contained = pixel_window.filter(|&id| {
            !veil_changed
                && !veil_stale
                && stamp_verdict != Some(false)
                && self.scene.is_some()
                && state.game_fast_path_overlay_clear()
                && state.contained_fullscreen(id)
        });
        let scope = dirty_scope(dirty, scene_dirty, self.scene.is_some(), pending);
        // The snap ring is a cursor-slice overlay like the marquee: a cursor-only paint wakes the
        // outputs the ring covers now or covered on the last drawn paint, plus the cursor's outputs.
        let scoped = scope == DirtyScope::Cursor;
        let wake_scoped = scoped || fast_window.is_some() || contained.is_some();
        // The rubber band moves in the cursor slice, so it is scoped like the cursor: the outputs it
        // covers now, plus those it covered on the last drawn paint.
        let marquee_now = marquee_outputs(state);
        // Read before `apply_motion` by design: the wake loop below decides which outputs to paint before
        // pending motion is applied. Known gap: a ring that `apply_motion` moves in this same pass is
        // judged on its pre-motion rect, so an output it newly reaches waits for the next paint. Reading
        // after the motion would need the motion moved above the wake loop, which changes the batching.
        let snap_now = snap_outputs(state);
        // One owned name per paint; the previous name is only borrowed until this loop ends.
        let mut cursor_name = state.output_name_under_pointer();
        let previous_cursor = self.cursor_output.as_deref();
        // Frames still owed to windows on any output. A scoped pass wakes an output for its owed
        // callbacks only, so no output is woken for a callback it does not hold.
        let owing = if wake_scoped {
            pending_callback_frames(state)
        } else {
            Vec::new()
        };
        // At most two outputs are woken by a cursor-only request: where the cursor was last drawn
        // and where it is now, plus the rubber band's outputs. All other cases keep the mirrored
        // all-output wake.
        let mut callbacks = Vec::with_capacity(self.surfaces.len());
        // One entry per surface: true while that output is off or its power change is in flight. Every
        // full-scene wake below reads it, so a DPMS-off CRTC is never woken, drawn or answered, except
        // for a lock wake held in `outputs::commit_power`: its cover is drawn before the panel lights up.
        let mut asleep = Vec::with_capacity(self.surfaces.len());
        let mut lock_wake_drawn = false;
        for out in &mut self.surfaces {
            // DPMS gate: an output that is off, or whose power change is in flight, paints nothing and
            // answers no callback until the wake lands. Its stale dirty flag is cleared so draw_pass cannot
            // draw it either. A never-registered output is not gated (`applied_mode` is None), so a missing
            // registration cannot freeze a screen. `callbacks` must still get one entry per surface.
            let out_name = out.output.name();
            let lock_held = outputs::lock_wake_held(state, &out_name);
            let powered_off = !lock_held
                && state.output_power.applied_mode(&out_name).is_some()
                && !state.output_power.frame_allowed(&out_name);
            asleep.push(powered_off);
            if powered_off {
                out.frames.dirty = false;
                callbacks.push(false);
                continue;
            }
            if lock_held {
                // The scanout still shows the desktop the output went dark with: repaint all of it.
                out.frames.dirty = true;
                out.cursor_snapshot = None;
                lock_wake_drawn = true;
            }
            // The first frame after a wake repaints the whole output: its scanout contents are stale.
            if state.output_power.take_full_damage(&out_name) {
                out.frames.dirty = true;
                // Its scanout is stale, so no cursor snapshot describes what it shows: the next cursor pass keeps it.
                out.cursor_snapshot = None;
            }
            // The name comes from this surface, not from `layout_outputs[index]`: that list skips outputs
            // without a mode, so its indices fall out of step with `self.surfaces` after the first one.
            // A window-scoped pixel paint wakes the outputs its window overlaps, and a cursor paint wakes
            // the outputs the cursor left or entered.
            let name = out_name.as_str();
            let overlay = marquee_touches_now_or_drawn(&marquee_now, name)
                || snap_touches_now_or_drawn(&snap_now, name);
            let affected = overlay
                || match fast_window.or(contained) {
                    // A contained window outside the fast path is a full build: the cursor still
                    // wakes its own outputs.
                    Some(id) => {
                        state.output_overlaps_window(name, id)
                            || (fast_window.is_none()
                                && cursor_affected(previous_cursor, &cursor_name, name, false))
                    }
                    None => cursor_affected(
                        previous_cursor,
                        &cursor_name,
                        name,
                        scoped && out.frames.dirty,
                    ),
                };
            // A window on this output still holds a frame callback, judged by its rect on this output.
            // One rect lookup serves both this test and the bounded-damage gate below.
            let output_rect = state.output_rect_on(name);
            // A pending screencopy of this output is served only by its paint, so a bounded scene paint
            // must not skip that output (it would wait for an unrelated repaint).
            let owed = owing.iter().any(|frame| match *frame {
                None => true,
                Some(frame) => rects_overlap(frame, output_rect),
            }) || state
                .screencopy_pending
                .iter()
                .any(|copy| copy.output == out_name);
            // A bounded scene paint skips an output its damage cannot reach, unless the cursor or an
            // overlay touches it or a frame callback is owed there. A clean scene keeps today's behaviour.
            let out_rect = (output_rect.x, output_rect.y, output_rect.w, output_rect.h);
            // The damage rect is in device px and padded by the overflow margin, so it can reach a
            // neighbour that a contained fullscreen window cannot draw on.
            let scene_skip = scene_dirty
                && (contained.is_some_and(|id| !state.output_overlaps_window(name, id))
                    || !crate::state::scene_owed_to_output(true, scene_damage, out_rect));
            // An output may still owe an earlier global effect while its previous
            // flip is in flight. A later bounded paint must not clear that debt.
            if scene_skip && !affected && !owed && !out.frames.dirty {
                // An output that waits on a deferred or watched frame keeps its owed repaint: its
                // retry or fence timer plans from `dirty`, so clearing it here would strand that frame.
                // UNBUILT (V18): static fix from the frame-lifecycle scout.
                if scene_skip_may_clear_dirty(
                    out.frames.needs_retry,
                    out.frames.sync_waited_ms,
                    out.render_watch.is_some(),
                ) {
                    out.frames.dirty = false;
                }
                callbacks.push(false);
                continue;
            }
            if dirty && (!wake_scoped || affected) {
                out.frames.dirty = true;
                if scoped {
                    out.cursor_change = note_cursor_change(out.cursor_change);
                }
            }
            // An output that stays asleep keeps its windows' callbacks: `answer` below only names
            // the woken outputs, so their callbacks wait for their own pass, which `owed` ensures.
            callbacks.push(callback_owes_paint(wake_scoped, affected, owed));
        }
        if lock_wake_drawn {
            // A held lock wake needs the whole scene, not a cursor-only plane update, to put the cover on its scanout.
            scene_dirty = true;
        }
        // Only `Draw` is a reason to build elements: a `Deferred` output has a frame in flight and
        // is planned again by its vblank, and an `Idle` one has nothing to do.
        // A callback request taken by an earlier pass is no longer `has_callback` here, so an output that
        // this pass defers on it keeps its owed answer as dirty; the vblank that clears `queued` draws it.
        let mut decisions: Vec<FrameDecision> = Vec::with_capacity(self.surfaces.len());
        for (out, &callback) in self.surfaces.iter_mut().zip(callbacks.iter()) {
            let wanted = has_callback && callback;
            let decision = out.frames.plan(wanted, self.paused);
            out.frames.keep_callback_for_vblank(decision, wanted);
            decisions.push(decision);
        }
        cadence_diag::record_plans(&decisions);
        if !decisions.contains(&FrameDecision::Draw) {
            // A scene request taken above was not built: every output that could draw it is
            // deferred on an in-flight flip. Re-owe it so the vblank that clears `queued` rebuilds
            // the scene instead of reusing the stale cached one. No ping: that vblank already owes
            // the paint, and pinging here would spin until it.
            if scene_dirty && self.surfaces.iter().any(|out| out.frames.queued) {
                state.reowe_taken_scene(pixel_window);
            }
            // Callback-only outputs are answered here: no scene build, no render, no queue, and no
            // presentation feedback is collected (none is owed without a flip). Deferred and idle
            // outputs are left alone, exactly as before.
            if decisions.contains(&FrameDecision::CallbackOnly) {
                let answering: Vec<bool> = decisions
                    .iter()
                    .map(|decision| *decision == FrameDecision::CallbackOnly)
                    .collect();
                let answer = frame_answer(state, &self.surfaces, wake_scoped, &asleep, &answering);
                let skips = send_frame_callbacks(
                    state,
                    self.occluded.as_deref().unwrap_or_default(),
                    answer.as_deref(),
                );
                settle_throttle_rechecks(
                    &self.handle,
                    drm,
                    &self.surfaces,
                    state,
                    answer.as_deref(),
                    &skips,
                );
            }
            return;
        }

        // Pointer motion reaches the scene here, once per frame that is drawn. A motion that arrives
        // while a flip is in flight is not applied by the deferred pass above, so it stays batched for
        // the vblank that draws. The request the motion itself made is satisfied by this frame, which
        // already shows the new pointer position, so it is consumed instead of costing a second paint.
        if let Some(motion) = self.motion.take() {
            input::apply_motion(state, motion);
            // Recompute only for the frame that actually moved the pointer, keeping the cached
            // cursor name on the final position rather than the one the wake was scoped with.
            cursor_name = state.output_name_under_pointer();
            let _ = state.take_redraw();
            // The scoped wake was judged before the motion: wake the output the pointer entered.
            if contained.is_some() {
                for (index, out) in self.surfaces.iter_mut().enumerate() {
                    let name = out.output.name();
                    if !asleep[index]
                        && cursor_affected(
                            self.cursor_output.as_deref(),
                            &cursor_name,
                            &name,
                            false,
                        )
                    {
                        out.frames.dirty = true;
                        callbacks[index] = true;
                    }
                }
            }
            // Entering a hovered control changes the scene: undo the cursor-only wake so the
            // full mirror still paints the new decoration on every output.
            if state.take_scene_dirty() {
                scene_dirty = true;
                // An unscoped change: every output is owed the scene.
                wake_awake_outputs(&mut self.surfaces, &mut callbacks, &asleep);
            }
        }
        // The snap ring is judged by the outputs it covers now. Motion just moved it, so an output it newly
        // reaches was not woken by the scoped decision above: the next paint wakes it, and this one asks for it.
        // The ring is a cursor-slice overlay (appended below on every pass), so this is a cursor-only request:
        // a full request would rebuild the whole scene and wake every output for a ring crossing.
        let snap_after = snap_outputs(state);
        if snap_after != snap_now {
            state.request_cursor_paint();
        }

        // A map, unmap, move or relayout under a still pointer changes its target with no motion to
        // deliver enter/hover. The revision pair decides; an idle frame is one compare.
        if state.refocus_under_cursor() {
            scene_dirty = true;
            wake_awake_outputs(&mut self.surfaces, &mut callbacks, &asleep);
        }

        // Cursor first: it is the topmost element and the one the cursor plane can take. It is rebuilt
        // on every paint, since its position is the common reason to paint at all.
        let mut cursor = state.cursors.elements(
            &mut self.renderer,
            &state.cursor_status,
            state.pointer,
            state.output_scale(),
        );
        // The pointer as it is now, before the snap ring joins the list: the ring is not the pointer.
        let pointer_next = pointer_snapshot(state, cursor.as_slice());
        // The snap ring rides right after the cursor, so a ring move is a cursor-only paint.
        render::append_snap_preview(state, &mut self.renderer, &mut cursor);
        // The launch badge rides with the cursor too; a bounce is therefore a cursor-only paint.
        render::append_launch_badge(state, &mut self.renderer, &mut cursor);
        let cached = self.scene.take();
        // Same rule as `scene_build`: a cached scene and no scene change makes this a cursor-only paint.
        let cursor_only = cached.is_some() && !scene_dirty;
        // Cursor routing: each output plans its pointer change. Only a cursor-only paint can be idle, since
        // a scene change repaints every output anyway. An idle output is not repainted, so pointer motion
        // that changes nothing on it costs no composition. A plane move or reload stays a cursor-only paint,
        // so the cached game scene is reused and never recomposed.
        // The pointer scale is constant for this pass: read it once instead of per output.
        let output_scale = state.output_scale();
        if cursor_only {
            let path = state.cursors.path();
            // Only a pass with no overlay, marquee or game fast candidate may clear a dirty flag here: those
            // outputs are woken by the loop above for reasons this plan does not see.
            // A bouncing launch badge changes pixels every frame, so a plane move would leave it stale.
            let badge_shown = state.launch_badge.borrow().is_visible();
            let clear_ok = fast_window.is_none()
                && snap_now.is_empty()
                && !snap_drawn_any()
                && marquee_now.is_empty()
                && !badge_shown
                && MARQUEE_OUTPUTS.with(|cell| cell.borrow().is_empty());
            let paused = self.paused;
            for (index, out) in self.surfaces.iter_mut().enumerate() {
                // The pointer as this output shows it: hidden unless it overlaps this output, so an output
                // the pointer never touches plans Idle and is not repainted for this motion.
                let rect = state.output_rect_of_handle(&out.output);
                // The pointer origin is physical at the pointer scale, so the output rectangle is brought to the
                // same physical space before the overlap test (identical at scale 1).
                let here = pointer_next.clipped_to(cursor_plane::physical_rect(
                    cursor_plane::Rect {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w,
                        h: rect.h,
                    },
                    output_scale,
                ));
                let path = effective_cursor_path(path, out.cursor_verdict);
                // The probe verdict with this frame's image size: an oversize pointer is software, logged once.
                // The same verdict picks the path that is planned, so an oversize pointer never plans a plane move.
                let out_path = match pointer_next.image {
                    Some(image) => match cursor_plane::verdict_for_image(out.cursor_verdict, image)
                    {
                        cursor_plane::CursorPlaneVerdict::Software { reason } => {
                            cursor_plane::log_software_reason_once(&out.output.name(), reason);
                            crate::cursor::CursorPath::Software
                        }
                        cursor_plane::CursorPlaneVerdict::Hardware { .. } => path,
                    },
                    None => path,
                };
                // Record the path this pointer is shown with, so the next diff sees a hardware/software switch.
                let here = here.on_path(out_path);
                // A flip still in flight owns the snapshot: it describes what is scanned out, not what was
                // requested. Advancing it here and clearing `dirty` on the next idle compare would leave the
                // screen on the old pointer position until another motion (V12 lost-demand bug).
                // Depth>=2: keep the single flag; defer_sync/park clear it while FIFO entries may remain.
                if out.frames.queued {
                    continue;
                }
                // An output with no tracked snapshot (new, woken, or redrawn by a scene paint) keeps the dirty
                // flag it was given: its pixels are not known to match the snapshot the plan would compare.
                // The snapshot advances only when the plan can be applied: a skipped plan must leave the
                // old snapshot so the next diff still sees the move.
                if !clear_ok {
                    continue;
                }
                let Some(previous) = out.cursor_snapshot.replace(here) else {
                    continue;
                };
                let plan = cursor_plane::plan_update(out_path, &previous, &here);
                // Opt-in (`FLAMEWM_CURSOR_PLANE_MOVE=1`): a hardware plane move is written with one
                // atomic commit and needs no repaint. `false` keeps the render path and the dirty flag. `Err`
                // also keeps it, and disables plane moves on this output for the rest of the session.
                let mut plane_moved = false;
                if let cursor_plane::CursorPlan::PlaneMove { origin } = plan {
                    let identity = out.output.current_transform() == Transform::Normal;
                    // A pending VRR transition (wanted and accepted state differ) is a guard, not a fact to ignore.
                    let vrr_changing = out.vrr_candidate != out.vrr_enabled;
                    // The plane takes output-local physical pixels: the global origin less this output's
                    // logical origin, at this output's own scale (see `cursor_plane::output_local_origin`).
                    let out_name = out.output.name();
                    let effective_scale = crate::output_layout::scale_for_output(
                        &state.output_scales,
                        Some(out_name.as_str()),
                        output_scale,
                    );
                    // Any flip in flight blocks a plane move at every depth: a cursor commit beside a queued flip is unproven.
                    let gates = cursor_plane::PlaneMoveGates {
                        enabled: cursor_plane::plane_move_enabled(),
                        identity_transform: identity,
                        frame_in_flight: out.frames.queued,
                        vrr_changing,
                        paused,
                        screencopy_pending: !state.screencopy_pending.is_empty(),
                        scale_matches: effective_scale == output_scale,
                        failed: out.plane_move_failed,
                        badge_visible: badge_shown,
                    };
                    if cursor_plane::plane_move_may_bypass(gates, path, &plan) {
                        let local = cursor_plane::output_local_origin(
                            origin,
                            output_scale,
                            cursor_plane::Rect {
                                x: rect.x,
                                y: rect.y,
                                w: rect.w,
                                h: rect.h,
                            },
                            effective_scale,
                        );
                        let location = Point::<i32, Physical>::from(local);
                        match out.compositor.move_cursor_plane(location) {
                            Ok(moved) => plane_moved = moved,
                            Err(error) => {
                                out.plane_move_failed = true;
                                cursor_plane::log_plane_move_error_once(&out_name, &error);
                            }
                        }
                    }
                }
                // The snapshot stays at the new pose even when the plan goes to the render path: that repaint draws
                // `state.pointer`. Restoring `previous` made a return to the older pose plan Idle with the screen
                // still showing the newer one (stuck cursor).
                // A pose that needs no plane write is not in flight: drop the change so
                // `arm_cursor_refresh` cannot re-arm its bounded timer at every vblank for a static
                // pointer (V25-02ai). A bypassed plane move was already written synchronously.
                if plan == cursor_plane::CursorPlan::Idle || plane_moved {
                    out.cursor_change = CursorChange::None;
                }
                // An output still owed a callback or a retry keeps its paint: skipping it would stall the
                // client waiting on that frame callback.
                if (plan == cursor_plane::CursorPlan::Idle || plane_moved)
                    && !callbacks.get(index).copied().unwrap_or(true)
                    && !out.frames.needs_retry
                {
                    out.frames.dirty = false;
                }
            }
        } else {
            // A scene paint redraws every output from scratch: the next cursor-only pass must not trust these.
            for out in &mut self.surfaces {
                out.cursor_snapshot = None;
            }
        }
        // Game fast path: the window's new client elements, with their absolute range in the cached list.
        // A replacement of another length cannot be spliced in place, so it falls back to the full build.
        let mut fast = fast_window.and_then(|id| {
            let scene = cached.as_ref()?;
            let run = scene.runs.iter().copied().find(|run| run.id == id)?;
            let range = render::absolute_run(run, scene.cursor_len);
            let mut replacement = Vec::with_capacity(range.len());
            if !render::rebuild_window_client_run(
                state,
                &mut self.renderer,
                id,
                &mut replacement,
                // Same rule as the full walk, so both emit the same wrappers.
                range.start == 0,
            ) {
                return None;
            }
            (replacement.len() == range.len()).then_some((range, replacement))
        });
        let fast_used = fast.is_some();
        if fast_window.is_some() && !fast_used {
            // The window-scoped wake only served the fast path: a full build paints every output
            // the window can reach.
            for (out, callback) in self.surfaces.iter_mut().zip(callbacks.iter_mut()) {
                if contained.is_some_and(|id| !state.output_overlaps_window(&out.output.name(), id))
                {
                    continue;
                }
                out.frames.dirty = true;
                *callback = true;
            }
        }
        // One output-mode lookup serves both the backdrop capture and the screencopy readback.
        let output_size = state.physical_output_size();
        // A full build produces about as many elements as the last one: sizing the list once
        // avoids moving the (large) elements on every capacity doubling.
        let previous_len = cached.as_ref().map_or(0, |scene| scene.elements.len());
        #[allow(clippy::single_match_else)] // two large arms read better as a match
        let scene = match (
            scene_build(cached.is_some(), scene_dirty && !fast_used),
            cached,
        ) {
            (SceneBuild::CursorOnly, Some(mut scene)) => {
                // Pointer motion: the window, decoration and backdrop elements are still valid, so
                // only the cursor slice of the cached list is swapped.
                crate::pointer_stats::bump(crate::pointer_stats::Event::PaintCursorOnly);
                if let Some((range, replacement)) = fast.take() {
                    // Game fast path: the window's client run is the only new pixels. It sits behind the cursor
                    // slice, so it is spliced first, while the cached cursor length still indexes it.
                    scene.elements.splice(range, replacement).for_each(drop);
                    crate::pointer_stats::bump(crate::pointer_stats::Event::GameFastPaint);
                }
                // The rubber band moved, resized, appeared or hid: only its slice is rebuilt, in place, and
                // the runs behind it shift. The cursor slice is swapped after, while its length still indexes.
                let ring_now = render::ring_key(state);
                if render::ring_plan(&scene.ring, ring_now) == render::RingPlan::Splice {
                    let replacement = render::ring_elements(state, &mut self.renderer);
                    render::splice_ring(
                        &mut scene.elements,
                        scene.cursor_len,
                        &mut scene.ring,
                        &mut scene.runs,
                        &mut scene.samplers,
                        replacement,
                        ring_now,
                    );
                }
                if state.snap_preview.is_visible() {
                    crate::pointer_stats::bump(crate::pointer_stats::Event::RingCursorOnly);
                }
                let count = cursor.len();
                scene
                    .elements
                    .splice(0..scene.cursor_len, cursor)
                    .for_each(drop);
                scene.cursor_len = count;
                scene
            }
            (_, _) => {
                // The full build is the expensive part of a paint, and it is never refused: a scene
                // change is built on the paint that sees it, so the screen never shows an older scene.
                let started = Instant::now();
                // Same blurred desktop capture as the winit path, so DRM menus and titlebars match.
                crate::pointer_stats::bump(crate::pointer_stats::Event::PaintFullScene);
                if state.snap_preview.is_visible() {
                    crate::pointer_stats::bump(crate::pointer_stats::Event::RingFullScene);
                }
                state.snap_preview.clear_scrub();
                // The stale-surface sweep walks every tracked surface, so it runs only when the scene is
                // rebuilt; a cursor-only paint draws the cached list and cannot see a dead key.
                sweep_dead_surface_outputs(|| state.prune_dead_surface_outputs());
                if let Err(error) = slow_frame::phase("desktop_backdrop", || {
                    render::refresh_desktop_backdrop(state, &mut self.renderer, output_size)
                }) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: desktop backdrop failed: {error}"
                    );
                }
                // Each secondary output has its own capture, drawn from its own scene in the
                // draw pass. Outputs with no translucent reader drop theirs and cost nothing.
                for out in &self.surfaces {
                    if out.output == state.output {
                        continue;
                    }
                    if let Err(error) = slow_frame::phase("output_backdrop", || {
                        render::refresh_output_backdrop(state, &mut self.renderer, &out.output)
                    }) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: desktop backdrop failed on {}: {error}",
                            out.output.name()
                        );
                    }
                }
                if let Err(error) = slow_frame::phase("dock_backdrop", || {
                    render::refresh_dock_backdrops(state, &mut self.renderer)
                }) {
                    flamewm_api::diag_eprintln!("flamewm-wayland: dock backdrop failed: {error}");
                }
                let cursor_len = cursor.len();
                let mut elements = cursor;
                elements.reserve(previous_len.saturating_sub(cursor_len));
                let built = slow_frame::phase("scene_build", || {
                    render::build_elements_recorded(
                        state,
                        &mut self.renderer,
                        &mut elements,
                        cursor_len,
                    )
                });
                state.game_note_full(started);
                let ring = built.scene_ring(cursor_len, render::ring_key(state));
                SceneCache {
                    elements,
                    cursor_len,
                    runs: built
                        .runs
                        .into_iter()
                        .map(|run| render::relative_run(run, cursor_len))
                        .collect(),
                    sampled: built.sampled,
                    samplers: built.samplers,
                    size: output_size,
                    scale: state.output_scale(),
                    layout: scene_layout_snapshot(state),
                    scales: state.output_scales.clone(),
                    windows: scene_windows_snapshot(state),
                    docks: scene_docks_snapshot(state),
                    flat: render::glass_flat(),
                    veil_stamp: drm_blue_light_stamp(state),
                    generation: Cell::new(state.stamp_generation()),
                    model_revision: Cell::new(state.model.revision()),
                    ring,
                }
            }
        };
        let elements = &scene.elements;

        // Screencopy readback shares the frame's elements; it runs before the dump so a dump
        // request and a capture of the same frame see identical pixels.
        let primary_output = state.output.clone();
        // What the main screen shows, in its own framebuffer coordinates (see the draw pass).
        // Built only for a capture or dump of this frame: otherwise it is an allocation per paint.
        let capturing = !state.screencopy_pending.is_empty() || state.dump.is_some();
        let shifted: Option<Vec<_>> =
            primary_scene_origin(state)
                .filter(|_| capturing)
                .map(|origin| {
                    elements
                        .iter()
                        .map(|element| output_scene_element(element, origin))
                        .collect()
                });
        slow_frame::phase("screencopy", || match &shifted {
            None => render::serve_screencopy_frame(
                state,
                &mut self.renderer,
                &primary_output,
                elements,
                scene.cursor_len,
                output_size,
            ),
            Some(local) => render::serve_screencopy_frame(
                state,
                &mut self.renderer,
                &primary_output,
                local,
                scene.cursor_len,
                output_size,
            ),
        });
        slow_frame::phase("switcher_thumbs", || {
            render::serve_switcher_thumbs(state, &mut self.renderer);
        });

        // `FLAMEWM_WAYLAND_DUMP`: one readback of the primary output. Taking the path makes a set
        // request be consumed exactly once, and `state.dumped` stops main.rs's re-arming timer.
        if let Some(path) = state.dump.take() {
            let size = state.physical_output_size();
            let Some(first) = self.surfaces.first() else {
                flamewm_api::diag_eprintln!("flamewm-wayland: dump skipped: no output surface");
                return;
            };
            let dumped = match &shifted {
                None => {
                    render::dump_offscreen(&mut self.renderer, &first.output, elements, size, &path)
                }
                Some(local) => {
                    render::dump_offscreen(&mut self.renderer, &first.output, local, size, &path)
                }
            };
            match dumped {
                Ok(()) => {
                    state.dumped = true;
                    if state.exit_after_dump {
                        state.loop_signal.stop();
                    }
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-wayland: frame dump failed: {error}");
                }
            }
        }

        let fullscreen_active = state
            .model
            .fullscreen_windows()
            .any(|window| window.fullscreen_phase != crate::model::FullscreenPhase::Suspended);
        self.fullscreen_cost
            .begin(&mut self.renderer, fullscreen_active);
        // Covered skips the in-loop callback-before-wait sends left pending, across every draw pass of this
        // paint. The final callback pass below merges them in before it settles the rechecks.
        let (draw_rejected, mut early_skips, mut queued_this_pass) =
            self.draw_pass(state, elements, &callbacks, &asleep, cursor_only, drm);
        if draw_rejected {
            // The kernel rejected an atomic state. That is a leftover from whoever owned the CRTCs
            // before us rather than an unusable output, so the device state is reset and the pass
            // is repeated once, exactly like anvil's `render_surface`. It cannot loop: the second
            // pass either succeeds or hands the output to the bounded retry below.
            flamewm_api::diag_eprintln!("flamewm-wayland: retry detail=device-reset");
            match self.device.reset_state() {
                Ok(()) => {
                    // Every flip of the old atomic state is stale: fence its generation so a late
                    // vblank cannot be attributed to the repaint that follows.
                    let generation = self.next_surface_generation();
                    let cursor_size = self.device.cursor_size();
                    for out in &mut self.surfaces {
                        out.frames.wake(&mut out.flips);
                        out.generation = generation;
                        reprobe_demoted_cursor(out, (cursor_size.w, cursor_size.h));
                        out.flips.clear();
                        cancel_surface_timers(&self.handle, out);
                        // The reset drops plane and VRR state: the cached flag would keep the next
                        // pass from re-applying VRR to the fresh atomic state.
                        out.vrr_enabled = false;
                        out.vrr_candidate = false;
                        out.vrr_exit_left = 0;
                        // Scanout refusals survive this reset on purpose: they expire on their own (FAILURE_WINDOW,
                        // 2 s), and clearing them here re-offered the same refused buffer in the repeat pass,
                        // so every refused frame cost a second device reset and a second full pass.
                        // A held fence frame belongs to the old atomic state: cancel its watch first.
                        cancel_fence_watch(&self.handle, out);
                        if let Err(error) = out.compositor.reset_state() {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: reset failed on {}: {error}",
                                out.output.name()
                            );
                        }
                    }
                    let (retry_rejected, retry_skips, retry_queued) =
                        self.draw_pass(state, elements, &callbacks, &asleep, cursor_only, drm);
                    merge_throttle_skips(&mut early_skips, retry_skips);
                    // Union: a flip queued by either pass is on its way to a vblank.
                    queued_this_pass.extend(retry_queued);
                    if retry_rejected {
                        // Refused twice: nothing is queued, so no vblank will come. Hand the still-owed outputs
                        // to the bounded retry instead of leaving them waiting for the next input event.
                        for out in &mut self.surfaces {
                            // `queued` is true while any flip is in flight, so a vblank still answers this at depth>=2.
                            if out.frames.dirty && !out.frames.queued {
                                out.frames.needs_retry = true;
                            }
                        }
                    }
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-wayland: device reset failed: {error}");
                }
            }
        }
        self.fullscreen_cost
            .end(&mut self.renderer, queued_this_pass.len());

        if lock_wake_drawn {
            // The lock cover is queued on each held output (or drawing failed): its power-on may land now.
            outputs::commit_power(self, state, Some(queued_this_pass.as_slice()));
        }

        // Steady-state pageflip watchdog: each output keeps one persistent stall source once a flip is in
        // flight after the first presented frame. Before that the first-frame deadline is the bound.
        if self.first_frame.ready() {
            for out in &mut self.surfaces {
                arm_stall_watchdog(&self.handle, out, drm);
            }
        }
        // A deferred GPU fence owes the bounded retry too: the output is still dirty, so the retry
        // pass is what paints it again once the fence has had time to signal. That timer is a
        // *retry*, never a substitute for synchronizing: no frame is ever queued over an unfinished
        // buffer (see [`frame_sync_wait`]).
        let now = Instant::now();
        // Each output owns its retry budget: the shared timer only coalesces the earliest owed
        // target and increments the counter of the surface it was armed for.
        // (wake instant, crtc, generation, spends retry budget when it wakes)
        let mut owed_targets: Vec<(Instant, u32, u64, bool)> = Vec::new();
        let mut escalations = Vec::new();
        for (index, out) in self.surfaces.iter_mut().enumerate() {
            sync_frame_clock(out);
            let proposed = next_refresh_deadline(
                out.last_present.unwrap_or(now),
                now,
                refresh_interval(&out.output),
            );
            let (owed, target) = retry_owed_not_before(
                out.frames.needs_retry,
                out.frames.dirty,
                out.frames.sync_waited_ms,
                self.paused,
                out.frame_target,
                proposed,
            );
            let first_owed = self.first_frame.queued_count() == 0 && out.frames.dirty;
            if let Some(held_until) = out.pacing_until.filter(|_| !self.paused) {
                // Held by the vblank planner: wake at the planner's own render start. The clock's
                // budget-based render start ignores the hold, so it is not used here. Not a failed
                // paint, so it spends no retry attempt and never escalates.
                owed_targets.push((
                    held_until,
                    u32::from(out.crtc),
                    out.generation,
                    pacing::retry_spends_budget(true),
                ));
                continue;
            }
            if owed || first_owed {
                out.frame_target = target;
                if out.retry_attempts < MAX_RETRIES {
                    // Clock first: render start for the next vblank the budget can make. Without a
                    // real flip yet, the paced target, then the fallback at this output's own interval.
                    let retry_at = clock_retry_at(out, now)
                        .or(target)
                        .unwrap_or(now + output_retry_interval(out));
                    owed_targets.push((
                        retry_at,
                        u32::from(out.crtc),
                        out.generation,
                        // A busy wait (`EBUSY`, bounded by `MAX_BUSY_WAITS`) is not a failed paint: it does
                        // not spend the budget. A sync defer with no busy refusal still does.
                        pacing::retry_spends_budget(false)
                            && !(out.frames.sync_waited_ms == 0
                                && commit_errno::last_refusal_was_busy()),
                    ));
                } else {
                    escalations.push(index);
                }
            }
        }
        let escalated = !escalations.is_empty();
        for index in escalations {
            self.escalate_retry(index);
            // Re-arm the escalated output: without a timer it stays dirty and unpainted (black head).
            let out = &self.surfaces[index];
            owed_targets.push(escalated_retry_wake(
                now,
                u32::from(out.crtc),
                out.generation,
                output_retry_interval(out),
            ));
        }
        if escalated {
            state.request_full_redraw();
        }
        // A clock-driven retry may sit up to one vblank out. The cap is the slowest flipped output's
        // real vblank (no 16 ms floor, so a 240 Hz panel is not held four frames); 1 ms is the clamp floor.
        let retry_cap = self
            .surfaces
            .iter()
            .filter(|out| out.frame_clock.last_flip().is_some())
            .map(output_retry_interval)
            .max()
            .unwrap_or(FRAME_RETRY)
            .max(Duration::from_millis(1));
        let retry_delay =
            retry_delay_from(owed_targets.iter().map(|(at, _, _, _)| *at), now, retry_cap);
        if owed_targets.is_empty() {
            // No debt remains (presented, or escalated above): the next debt is a new
            // generation and may spend its own idle fallback if its timer insert fails.
            RETRY_IDLE_FALLBACK_PASSES.set(0);
        }
        if !owed_targets.is_empty() && !self.retry_scheduled {
            self.retry_scheduled = true;
            // The timer is armed for the earliest owed output; only that output's wake may spend its
            // retry budget, and only when that wake is a failed-paint retry, never a pacing hold.
            let (_, crtc, generation, spends_budget) = owed_targets
                .iter()
                .min_by_key(|(at, _, _, _)| *at)
                .copied()
                .unwrap();
            let timer = (crtc, generation);
            let again = Rc::clone(drm);
            let recheck = retry_delay.max(Duration::from_millis(1));
            match self.handle.insert_source(
                Timer::from_duration(retry_delay),
                move |_, (), state| {
                    // The device is borrowed on this thread, so the bookkeeping cannot run yet. Keep
                    // this source alive and look again: dropping it here would leave `retry_scheduled`
                    // stuck at true with no timer left to clear it.
                    let Ok(mut d) = again.try_borrow_mut() else {
                        return TimeoutAction::ToDuration(recheck);
                    };
                    d.retry_scheduled = false;
                    d.retry_token = None;
                    if let Some(out) = d.surfaces.iter_mut().find(|out| {
                        timer_generation_matches(timer, u32::from(out.crtc), out.generation)
                    }) && spends_budget
                    {
                        out.retry_attempts = out.retry_attempts.saturating_add(1);
                    }
                    // The borrow must end before `render_all`, which borrows the device itself.
                    drop(d);
                    render_all(state, &again);
                    TimeoutAction::Drop
                },
            ) {
                Ok(token) => {
                    self.retry_token = Some(token);
                    // The timer owns the debt now; a later failed insert is a new generation.
                    RETRY_IDLE_FALLBACK_PASSES.set(0);
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: retry timer could not be armed: {error}"
                    );
                    self.retry_scheduled = false;
                    // The debt is still owed but nothing is armed to repay it. An idle callback needs no
                    // new source and runs one more `render_all` after this dispatch, which re-attempts
                    // the insert. The pass count bounds the chain, so a persistent failure cannot spin.
                    let passes = RETRY_IDLE_FALLBACK_PASSES.get();
                    if passes < RETRY_IDLE_FALLBACK_LIMIT {
                        RETRY_IDLE_FALLBACK_PASSES.set(passes + 1);
                        let idle_drm = Rc::clone(drm);
                        self.handle
                            .insert_idle(move |state| render_all(state, &idle_drm));
                    } else if passes == RETRY_IDLE_FALLBACK_LIMIT {
                        // Spent: no timer and no idle left. Log once, and reset the stuck outputs through the
                        // escalation path so they are not left black. Later paint events still retry the insert.
                        RETRY_IDLE_FALLBACK_PASSES.set(passes + 1);
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: ERROR retry timer unavailable after {RETRY_IDLE_FALLBACK_LIMIT} passes"
                        );
                        stage_line(Stage::Drm, StageStatus::Fail, "retry_timer_unavailable");
                        let stuck: Vec<usize> = self
                            .surfaces
                            .iter()
                            .enumerate()
                            .filter(|(_, out)| {
                                owed_targets.iter().any(|(_, crtc, generation, _)| {
                                    *crtc == u32::from(out.crtc) && *generation == out.generation
                                })
                            })
                            .map(|(index, _)| index)
                            .collect();
                        for index in stuck {
                            self.escalate_retry(index);
                        }
                    }
                }
            }
        }
        self.scene = Some(scene);
        // The occlusion cover test is O(windows²). Stack and geometry changes set `scene_dirty`;
        // a plain buffer/retry/VRR paint keeps the cached answer, so only those passes avoid it.
        if (scene_dirty && !fast_used) || self.occluded.is_none() {
            self.occluded = Some(occluded_windows(state));
        }
        // The callbacks this pass answers: a scoped pass answers exactly the outputs it woke (affected
        // or owing), and a full mirror answers every output. A row list that does not line up with the
        // surfaces cannot name its outputs, so it answers all.
        // Built from the surfaces the callbacks were pushed for, so the two lists line up by construction.
        // A full mirror answers everything only while every output is awake. With an output asleep the
        // answer names the awake outputs, so a window homed on the dark one keeps its callback owed.
        // An output with a flip still in flight that did not queue one this pass keeps its callback:
        // answering it now would let a callback-locked output pipeline past depth 1. `!queued` means no
        // vblank is coming to answer it later (an empty render, a depth-0 failed commit), so it is
        // answered now; a queued output that queued is answered because its frame is on the way.
        // The row is cleared in place and restored after the answer instead of cloned: the common
        // pass has nothing deferred, so it allocates nothing here.
        let mut wake_scoped = wake_scoped;
        let mut restored: Vec<usize> = Vec::new();
        for (index, (out, callback)) in self.surfaces.iter().zip(callbacks.iter_mut()).enumerate() {
            if out.frames.queued && !queued_this_pass.contains(&u32::from(out.crtc)) && *callback {
                *callback = false;
                wake_scoped = true;
                restored.push(index);
            }
        }
        // A narrowed answer must name its outputs: `None` would answer every window, including the
        // deferred output's.
        let answer = frame_answer(state, &self.surfaces, wake_scoped, &asleep, &callbacks);
        for index in restored {
            callbacks[index] = true;
        }
        let mut skips = send_frame_callbacks(
            state,
            self.occluded.as_deref().unwrap_or_default(),
            answer.as_deref(),
        );
        // Skips the in-loop sends recorded are still pending covered callbacks: settle them with this pass's,
        // so a recheck armed earlier is not cancelled as "visited with no skip". Empty in the default path.
        merge_throttle_skips(&mut skips, early_skips);
        settle_throttle_rechecks(
            &self.handle,
            drm,
            &self.surfaces,
            state,
            answer.as_deref(),
            &skips,
        );
        // Remember where the cursor was drawn so the next cursor-only request can clear it when
        // the pointer has moved to another output. Motion was applied above, so read the final
        // position, not the one the wake was scoped with.
        self.cursor_output = Some(cursor_name);
        MARQUEE_OUTPUTS.with(|cell| *cell.borrow_mut() = marquee_now);
        remember_snap_outputs(snap_after);
        let stats_after = presentation_stats();
        if presentation_worth_logging(&stats_before, &stats_after) {
            flamewm_api::diag_eprintln!("{}", presentation_line(&stats_after));
        }
    }

    /// Reports the render gate exactly once per transition.
    fn log_gate(&mut self, closed: Option<&'static str>) {
        if self.gate == closed {
            return;
        }
        match closed {
            Some(detail) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: render gate closed detail={detail}");
            }
            None => flamewm_api::diag_eprintln!("flamewm-wayland: render gate open"),
        }
        self.gate = closed;
    }

    /// One pass over every output that wants a frame right now.
    ///
    /// Returns true when the kernel rejected an atomic state for one of them (`DrmError::TestFailed`
    /// inside the render error): that output stays dirty instead of being handed to the retry timer,
    /// because `paint` resets the device state and repeats the pass once.
    ///
    /// The second value is the covered-callback skips the in-loop callback-before-wait sends left pending.
    /// They are returned rather than settled here, because the final callback pass of `paint` is what
    /// settles the rechecks, and it may not visit an output this pass already answered.
    ///
    /// The third value is the crtc of every flip this pass handed to KMS. The final callback answer
    /// uses it to tell an output whose frame is on the way from one that kept a callback for a later
    /// vblank.
    fn draw_pass(
        &mut self,
        state: &mut State,
        elements: &[Elem],
        callbacks: &[bool],
        asleep: &[bool],
        cursor_only: bool,
        drm: &Rc<RefCell<Drm>>,
    ) -> (bool, ThrottleSkips, Vec<u32>) {
        let mut test_failed = false;
        let mut early_skips = ThrottleSkips::new();
        // One entry per flip handed to KMS in this pass: the queue boundary, recorded after the loop
        // so the gate is never mutated while an output is borrowed.
        let mut queued: Vec<u32> = Vec::new();
        let mut last_error: Option<String> = None;
        let mut deferred = 0u32;
        let mut wedged = 0u32;
        // The cursor path is fixed once the first output decides it; plane permissions are decided
        // per output from that output's fullscreen candidate.
        let cursor_path = state.cursors.path();
        let now = Instant::now();
        // Tearing (#556) is per output; both inputs are the same for every output this pass.
        let tearing_policy = state.tearing_policy;
        let single_output = self.surfaces.len() == 1;
        for (index, out) in self.surfaces.iter_mut().enumerate() {
            // Recomputed on every pass: a stale wait must never reach the retry timer.
            out.pacing_until = None;
            // DPMS: a dark CRTC is never rendered, whatever dirty flag a wake left on it. Its power
            // change lands on a later paint, which replans it.
            if asleep.get(index).copied().unwrap_or(false) {
                continue;
            }
            // A frame is waiting on this output's GPU fence. Its watch repaints the output when the
            // fence is ready, so nothing paints over the buffer the GPU is still writing.
            if out.render_watch.is_some() {
                continue;
            }
            // Under VRR the panel flips when a frame is ready: render on dirty, no predicted grid.
            let vrr = out.vrr_enabled;
            let proposed = if vrr {
                now
            } else {
                next_refresh_deadline(
                    out.last_present.unwrap_or(now),
                    now,
                    refresh_interval(&out.output),
                )
            };
            // Only an output owed a paint is planned; an idle output costs nothing here.
            // Queued-frame gate: one flip in flight by default. Only `FLAMEWM_PENDING_FRAMES>=2` lets a second be
            // planned while the pending counter is under its cap; the default (cap 1) is unchanged.
            let queue_open = !out.frames.queued
                || (pacing::pending_frames_max() >= 2
                    && out
                        .pending_frames
                        .can_start_with(pacing::pending_frames_max()));
            let wanted = out.frames.dirty && queue_open && !self.paused;
            if let Some(flip_now) = flip_clock_now_ns(out, now)
                .filter(|_| wanted && !vrr && sync::pacing_hold_enabled())
            {
                let interval_ns = out.frame_clock.interval_ns().max(1);
                let input = pacing::PacingInput {
                    now_ns: flip_now,
                    vblank_ns: interval_ns,
                    mode: pacing::PresentationMode::VSync,
                    present_not_before_ns: None,
                    last_target_ns: out.frame_target.map_or(0, |t| {
                        flip_now.saturating_add(saturating_ns(t.saturating_duration_since(now)))
                    }),
                    expected_render_ns: saturating_ns(out.render_budget.budget()),
                    max_pending_frames: 2,
                    pending: None,
                };
                let decision = pacing::plan_frame_if_wanted(&mut out.pacing, input, wanted);
                if let Some(wait_ns) = pacing::wait_for_render_start(decision, flip_now) {
                    // Held until the planner's render start; the retry timer wakes it exactly then.
                    let held_until = now + Duration::from_nanos(wait_ns);
                    // The held frame is the one this target was planned for. Keeping it as
                    // `plan_frame`'s `last_target_ns` counts that vblank twice
                    // (`round((target - last) / vblank) + 1`), so each hold pushes the target one
                    // more vblank out and the frame is never planned for the next vblank. Dropping
                    // it lets the retry re-plan from the presentation clock instead.
                    out.frame_target = None;
                    out.pacing_until = Some(held_until);
                    continue;
                }
            }
            // `Deferred` is not a reason to paint: a frame is still in flight, so this output is
            // re-planned by the vblank that clears `queued`, and painting now would queue over it.
            // `callbacks` is the per-output share of the global callback debt prepared in `paint`.
            let (decision, target) = plan_frame_not_before(
                !queue_open,
                out.frames.dirty,
                callbacks[index],
                self.paused,
                out.frame_target,
                proposed,
            );
            out.frame_target = planned_target(decision, out.frame_target, target);
            if decision != FrameDecision::Draw {
                continue;
            }
            // Opt-in pending-frame gate (`FLAMEWM_PENDING_FRAMES=1`). Skipped paint keeps `dirty` and takes
            // the retry debt, so the bounded retry repaints once the vblank clears the tracker. Off: no effect.
            if pacing::pending_frames_enabled()
                && !out
                    .pending_frames
                    .can_start_with(pacing::pending_frames_max())
            {
                out.frames.needs_retry = true;
                continue;
            }
            let already_waited = out.frames.sync_waited_ms;
            // Explicit sync is handled by the commit blocker: the surface's pending state is not
            // applied until its acquire timeline signals, so every buffer reaching render_frame is
            // already safe to scan out. No per-frame cached-state poll or early deferral here.
            // The effective path is this output's decided path lowered by its own plane verdict, the
            // same value `frame_flags` consumes below: eligibility must not grant scanout while the
            // pointer is composited by software on this output.
            let effective_cursor = effective_cursor_path(cursor_path, out.cursor_verdict);
            // Without the opt-in nothing may scan out, so the scene walk and layer scan behind the
            // candidate are skipped and only the reason is counted.
            let (overlay_requested, candidate_key, ineligible) =
                if let Err(reason) = scanout_opt_in() {
                    note_rejection(reason);
                    (false, None, Some(reason))
                } else {
                    let (candidate, candidate_key) =
                        scanout_candidate(state, &out.output, effective_cursor);
                    let overlay_requested = candidate.overlay_plane_requested;
                    if overlay_requested {
                        note_overlay_scanout_requested();
                    }
                    // `None` when the frame may scan out, else the reason it may not (the hysteresis
                    // keeps it as the exit reason, so no string is built on this path).
                    let ineligible =
                        if candidate_key.is_some_and(|key| out.failed_scanout.contains(&key)) {
                            // The kernel already refused this exact candidate: composite instead of
                            // asking again.
                            note_rejection("failed_scanout_cached");
                            Some("failed_scanout_cached")
                        } else {
                            match scanout_eligible(candidate) {
                                Ok(()) => {
                                    note_stats(|stats| stats.scanout_eligible += 1);
                                    None
                                }
                                Err(reason) => {
                                    note_rejection(reason);
                                    Some(reason)
                                }
                            }
                        };
                    (overlay_requested, candidate_key, ineligible)
                };
            // The decision drives both the plane permission and VRR. Ineligibility drops both on this
            // frame; only re-entry waits for SCANOUT_ENTER_FRAMES.
            let before = out.scanout_hold;
            let scanout = out.scanout_hold.update(ineligible, now);
            record_scanout_transition(&before, &out.scanout_hold);
            let flags = frame_flags(effective_cursor, scanout, overlay_requested);
            if scanout {
                note_stats(|stats| stats.scanout_attempted += 1);
            }
            // Asynchronous flip only for a scanned-out frame; any other frame goes back to vsync.
            out.async_flip = scanout
                && tearing_flip_mode(
                    state,
                    &out.output,
                    tearing_policy,
                    single_output,
                    out.compositor.async_flip_refused(),
                ) == FlipMode::Async;
            // VRR is per connector and only for an eligible frame. A failed capability probe is
            // retried next pass; `vrr_enabled` records what the compositor actually accepted.
            // A failed probe backs off (2, 4, 8 ... passes) instead of re-querying every pass.
            if out.vrr_support.is_none() && out.vrr_retry.probe_due() {
                match out.compositor.vrr_supported(out.connector) {
                    Ok(support) => {
                        out.vrr_support = Some(support);
                        out.vrr_retry.probe_succeeded();
                    }
                    Err(_) => out.vrr_retry.probe_failed(),
                }
            }
            // Held for `vrr::vrr_exit_frames()` frames after the last eligible one (V16-063 item 1).
            let want_vrr = vrr::vrr_with_exit_hold(
                vrr_decision(out.vrr_support, scanout),
                &mut out.vrr_exit_left,
                vrr::vrr_exit_frames(),
            );
            // Count the transition into the fast path, not every frame spent in it.
            if want_vrr && !out.vrr_candidate {
                note_stats(|stats| stats.vrr_eligible += 1);
            }
            out.vrr_candidate = want_vrr;
            if want_vrr != out.vrr_enabled {
                match out.compositor.use_vrr(want_vrr) {
                    Ok(()) => {
                        out.vrr_enabled = want_vrr;
                        note_stats(|stats| stats.vrr_enabled += 1);
                    }
                    // Logged once per output; the toggle is still attempted on later passes.
                    Err(error) => {
                        if out.vrr_retry.first_toggle_failure() {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: vrr {} failed on {}: {error}",
                                want_vrr,
                                out.output.name()
                            );
                        }
                    }
                }
            }
            // While locked each output shows its own lock surface, or nothing: never the shared
            // desktop scene, which `elements` holds.
            let lock_frame = state
                .session_locked
                .then(|| render::output_lock_elements(state, &out.output, &mut self.renderer));
            // `render_frame` is generic in renderer and element type. Defining the shared body here
            // keeps every local it captures in scope at the definition site, so the offload and Glow
            // expansions type-check independently without changing the Glow branch.
            macro_rules! render_and_record {
                ($renderer:expr, $elements:expr) => {{
                    let render_started = Instant::now();
                    // Gated scene-ready boundary: no clock read while profiling is off.
                    let scene_ready = crate::profile::phase_start();
                    let rendered = {
                        slow_frame::note_output(index, render_started);
                        let rendered = out
                            .compositor
                            .render_frame($renderer, $elements, CLEAR, flags);
                        slow_frame::note_render(render_started.elapsed());
                        rendered
                    };
                    match rendered {
                        Ok(result) => {
                            note_frame_result(&result);
                            if result.cursor_element.is_some() {
                                out.cursor_change = latch_cursor_change(out.cursor_change);
                            } else if out.cursor_change == CursorChange::Scheduled {
                                // Nothing reached the cursor plane: a software cursor is drawn in the
                                // scene and a refused assignment is composited into the primary, so
                                // no plane update is in flight for the refresh timer to wait on.
                                out.cursor_change = CursorChange::None;
                            }
                            if scanout {
                                match &result.primary_element {
                                    PrimaryPlaneElement::Element(_) => {
                                        note_stats(|stats| stats.scanout_succeeded += 1);
                                    }
                                    PrimaryPlaneElement::Swapchain(_) => {
                                        note_rejection("plane_not_assigned");
                                        // The kernel did not take the buffer: the frame was composited. The
                                        // re-entry debounce restarts, so the next scanout needs a full hold again.
                                        let before = out.scanout_hold;
                                        out.scanout_hold.refuse("plane_not_assigned");
                                        record_scanout_transition(&before, &out.scanout_hold);
                                        // Remember this refusal like an atomic test failure, so the next
                                        // frame's `contains` check does not re-offer the same buffer every
                                        // re-entry. The key includes the buffer, so a new buffer retries.
                                        if let Some(key) = candidate_key {
                                            out.failed_scanout.record(key, now);
                                        }
                                    }
                                }
                            }
                            if result.is_empty {
                                out.frames.empty(false, &out.flips);
                                // Nothing to present: no planned target survives into the next frame.
                                out.frame_clock.set_held_target(None);
                                // Only reached while no flip was ever queued this session (`queued_count` is the
                                // lifetime count, and flips are pushed only with a queue). So this output's FIFO
                                // is empty and `wake_keep_flips` equals `empty` plus dirty: keep depth-1 behaviour.
                                if self.first_frame.queued_count() == 0 {
                                    self.first_frame.note_empty();
                                    out.frames.wake_keep_flips(&out.flips);
                                }
                            } else {
                                // Read before feedback collection so the render-budget sample is the paint alone,
                                // not paint plus the feedback tree walk (the walk is not render work).
                                let paint_elapsed = render_started.elapsed();
                                // Feeds the per-output adaptive retry budget (the clock's render reserve).
                                out.render_budget.record(paint_elapsed);
                                // Health line: this output painted; the scene damage of this paint bounds the painted area.
                                let rect = state.output_rect_of_handle(&out.output);
                                crate::health::note_paint(
                                    &out.output.name(),
                                    paint_elapsed,
                                    state.paint_scene_damage(),
                                    (rect.x, rect.y, rect.w, rect.h),
                                );
                                // Captured at render time, before any fence wait: a client commit handled while
                                // the fence is pending must not join this frame's presentation feedback.
                                let feedback = submission_feedback::SubmissionFeedback::new(
                                    presentation_scale::collect_feedback(state, &out.output),
                                );
                                // DMA-BUF feedback follows what KMS actually did, per output.
                                if let Some(mode) = out.output.current_mode() {
                                    let identity = scanout_identity(
                                        out.connector,
                                        &out.output,
                                        u32::try_from(mode.size.w).unwrap_or(0),
                                        u32::try_from(mode.size.h).unwrap_or(0),
                                    );
                                    match &result.primary_element {
                                        PrimaryPlaneElement::Element(_) => {
                                            crate::dmabuf::note_scanout_candidate(identity);
                                        }
                                        PrimaryPlaneElement::Swapchain(_) => {
                                            crate::dmabuf::note_composited_frame(identity);
                                        }
                                    }
                                }
                                // G2 / legacy wait cap: time to the next flip deadline, only read when either flag is on.
                                let flip_now = Instant::now();
                                let until_flip = if sync::early_callback_enabled() || sync::legacy_wait_cap_enabled() {
                                    clock_next_vblank_at(out, flip_now)
                                        .map(|at| at.saturating_duration_since(flip_now))
                                } else {
                                    None
                                };
                                let budget = sync::render_budget(
                                    &mut out.frames.render_times,
                                    paint_elapsed,
                                    refresh_interval(&out.output),
                                    until_flip,
                                );
                                // Mode A: an unsignaled GPU fence is watched on the loop, never waited on. The
                                // frame is not queued (an atomic commit cannot be retracted once it carries a
                                // fence); the output repaints when the fence is ready, at its planned deadline.
                                if let FenceGate::Watch(fence) = fence_gate(&result) {
                                    deferred += 1;
                                    slow_frame::note_deferred();
                                    match arm_render_fence_watch(
                                        &self.handle,
                                        drm,
                                        &mut out.render_fence,
                                        u32::from(out.crtc),
                                        out.generation,
                                        fence,
                                    ) {
                                        Ok(watch) => {
                                            out.render_watch = Some(watch);
                                            out.held_feedback = Some(feedback);
                                            arm_hung_fence_guard(&self.handle, drm, out);
                                            out.frames.wake_keep_flips(&out.flips);
                                            // The watched frame is not waited on here, so an owed callback is answered
                                            // now rather than at the final pass. Same per-sequence and output checks.
                                            let own_sequence = own_vblank_sequence(
                                                self.vblank_sequence,
                                                u32::from(out.crtc),
                                            );
                                            let answered_this_sequence = own_sequence.is_some()
                                                && own_sequence == out.frames.prepaint_vblank;
                                            let owed = callbacks.get(index).copied().unwrap_or(false);
                                            if callback_before_wait_due(
                                                callback_before_wait_enabled(),
                                                true,
                                                answered_this_sequence,
                                                owed,
                                            ) {
                                                let rect = state.output_rect_of_handle(&out.output);
                                                let answered = send_frame_callbacks(
                                                    state,
                                                    self.occluded.as_deref().unwrap_or_default(),
                                                    Some(&[rect]),
                                                );
                                                merge_throttle_skips(&mut early_skips, answered);
                                                if let Some(sequence) = own_sequence {
                                                    out.frames.prepaint_vblank = Some(sequence);
                                                }
                                            }
                                        }
                                        Err(error) => {
                                            // No loop source: the bounded retry repaints this output instead.
                                            flamewm_api::diag_eprintln!(
                                                "flamewm-wayland: render fence watch not armed on {}: {error}",
                                                out.output.name()
                                            );
                                            out.frames.defer_sync(0, &out.flips);
                                        }
                                    }
                                    // This output's frame is decided: the Glow fallback must not render again.
                                    continue;
                                }
                                // Ready or legacy: `frame_sync_wait` returns at once when nothing is outstanding;
                                // only an unexportable fence still blocks, bounded by `budget`.
                                // On by default (`FLAMEWM_CALLBACK_BEFORE_WAIT=0` disables): answer this output's
                                // owed callbacks before that blocking wait. The send consumes them, so the
                                // answer at the end of the pass sends nothing twice; feedback stays on the flip.
                                let legacy_would_block = match &result.primary_element {
                                    PrimaryPlaneElement::Swapchain(element) => {
                                        result.needs_sync() && !element.sync.is_reached()
                                    }
                                    PrimaryPlaneElement::Element(_) => false,
                                };
                                let own_sequence =
                                    own_vblank_sequence(self.vblank_sequence, u32::from(out.crtc));
                                let answered_this_sequence = own_sequence.is_some()
                                    && own_sequence == out.frames.prepaint_vblank;
                                let owed = callbacks.get(index).copied().unwrap_or(false);
                                if callback_before_wait_due(
                                    callback_before_wait_enabled(),
                                    legacy_would_block,
                                    answered_this_sequence,
                                    owed,
                                ) {
                                    let rect = state.output_rect_of_handle(&out.output);
                                    let answered = send_frame_callbacks(
                                        state,
                                        self.occluded.as_deref().unwrap_or_default(),
                                        Some(&[rect]),
                                    );
                                    merge_throttle_skips(&mut early_skips, answered);
                                    if let Some(sequence) = own_sequence {
                                        out.frames.prepaint_vblank = Some(sequence);
                                    }
                                }
                                let (decision, waited) =
                                    frame_sync_wait(&result, already_waited, budget);
                                slow_frame::note_fence(waited.saturating_sub(already_waited));
                                cadence_diag::record_draw(
                                    paint_elapsed,
                                    waited.saturating_sub(already_waited),
                                    || refresh_interval(&out.output),
                                );
                                match decision {
                                    SyncWait::Wait => {
                                        // Read after the bounded wait: a signaled frame carries no in-fence.
                                        let carried_in_fence = sync::in_fence_carried(&result);
                                        let direct = matches!(
                                            result.primary_element,
                                            PrimaryPlaneElement::Element(_)
                                        );
                                        let on_plane =
                                            scanout && (direct || !result.overlay_elements.is_empty());
                                        let submitted = {
                                            let submit_started = Instant::now();
                                            out.compositor.set_async_flip(out.async_flip);
                                            let result = out
                                                .compositor
                                                .queue_frame(Some(feedback.into_inner()));
                                            slow_frame::note_submit(submit_started.elapsed());
                                            result
                                        };
                                        match submitted {
                                        Ok(()) => {
                                            commit_errno::note_queued();
                                            crate::profile::phase_between(
                                                "scene_flip",
                                                scene_ready,
                                                crate::profile::phase_start(),
                                            );
                                            out.frames.queue();
                                            out.frame_clock.set_held_target(None);
                                            out.flips.push(out.generation, Instant::now());
                                            let queued_ns =
                                                flip_clock_now_ns(out, Instant::now()).unwrap_or(0);
                                            out.pending_frames.note_queued(queued_ns);
                                            cadence_diag::on_queued(index, render_started, || {
                                                refresh_interval(&out.output)
                                            });
                                            queued.push(u32::from(out.crtc));
                                            crate::pointer_stats::bump(
                                                crate::pointer_stats::Event::FrameQueued,
                                            );
                                            if cursor_only {
                                                crate::pointer_stats::bump(
                                                    crate::pointer_stats::Event::FrameQueuedCursorOnly,
                                                );
                                            }
                                        }
                                        Err(error) => {
                                            // A frame that still carried an unsignaled fence gets one fence-free retry
                                            // (`RetryWithoutInFence`), then the fence is disabled device-wide.
                                            let errno = commit_errno::frame_errno(&error);
                                            // A repeated EINVAL after this generation's device reset is not
                                            // leftover CRTC state: stop offering the one optional plane
                                            // before the bounded retry respends its budget on it.
                                            if errno == Some(EINVAL)
                                                && out.retry_attempts >= MAX_RETRIES
                                                && out.escalated_generation == Some(out.generation)
                                            {
                                                demote_cursor_plane(out);
                                            }
                                            let retried = commit_errno::fence_state().retry_pending;
                                            let action =
                                                commit_errno::decide(errno, carried_in_fence, retried);
                                            // A busy wait is bounded: past the bound it is an ordinary dropped
                                            // frame, which spends the budget and reaches the escalation.
                                            let action = match action {
                                                commit_errno::CommitAction::WaitForVblank
                                                | commit_errno::CommitAction::NotMaster
                                                    if !commit_errno::busy_wait_open() =>
                                                {
                                                    commit_errno::CommitAction::DropFrame
                                                }
                                                other => other,
                                            };
                                            // A commit the kernel refused with a client buffer on a plane
                                            // (`render_frame` only tested it) must not be offered again: the
                                            // retry composites. VT loss and a busy CRTC say nothing about the
                                            // buffer.
                                            if on_plane
                                                && !matches!(
                                                    action,
                                                    commit_errno::CommitAction::WaitForVblank
                                                        | commit_errno::CommitAction::NotMaster
                                                )
                                            {
                                                note_rejection("atomic_test_failed");
                                                let before = out.scanout_hold;
                                                out.scanout_hold.refuse("atomic_test_failed");
                                                record_scanout_transition(&before, &out.scanout_hold);
                                                if let Some(key) = candidate_key {
                                                    out.failed_scanout.record(key, now);
                                                }
                                            }
                                            commit_errno::note_action(action);
                                            match action {
                                                // Device gone: a counted failure, so the bounded retry escalates.
                                                commit_errno::CommitAction::DeviceLost => {
                                                    // Lost device: no vblank will come, drop the count.
                                                    out.pending_frames.reset();
                                                    out.frames.fail();
                                                }
                                                // VT not master or a refused commit: skip the frame, keep the output.
                                                _ => out.frames.defer_sync(0, &out.flips),
                                            }
                                            // Logging is throttled (`take_commit_log`): one line per run of `EACCES`
                                            // (VT away), at most one per second for every other refusal. The
                                            // action above is never throttled; only the lines are.
                                            let logged = commit_errno::take_commit_log(action);
                                            if let Some(skipped) = logged {
                                                flamewm_api::diag_eprintln!(
                                                    "flamewm-wayland: commit errno={errno:?} action={action:?} output={} skipped={skipped}",
                                                    out.output.name()
                                                );
                                            }
                                            last_error = Some(format!(
                                                "queue_frame {}: {error}",
                                                out.output.name()
                                            ));
                                            if logged.is_some() {
                                                flamewm_api::diag_eprintln!(
                                                    "flamewm-wayland: queue_frame failed on {}: {error}",
                                                    out.output.name()
                                                );
                                            }
                                        }
                                    }
                                    }
                                    SyncWait::Defer | SyncWait::Fail => {
                                        if decision == SyncWait::Fail {
                                            wedged += 1;
                                        } else {
                                            deferred += 1;
                                        }
                                        out.frames
                                            .defer_sync(waited.saturating_sub(already_waited), &out.flips);
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            // A failed render supplies no completion sample: only successful paints
                            // may tighten this output's fence budget.
                            if is_test_failed(&error) {
                                test_failed = true;
                                if scanout {
                                    note_rejection("atomic_test_failed");
                                    // Remember the refused buffer so the next frame does not offer it again. A new
                                    // buffer on the same surface is retried until the surface's budget runs out.
                                    if let Some(key) = candidate_key {
                                        out.failed_scanout.record(key, now);
                                    }
                                }
                                flamewm_api::diag_eprintln!(
                                    "flamewm-wayland: render rejected on {} detail=test-failed",
                                    out.output.name()
                                );
                                out.frames.wake_keep_flips(&out.flips);
                                continue;
                            }
                            out.frames.fail();
                            last_error = Some(format!("render {}: {error}", out.output.name()));
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: render failed on {}: {error}",
                                out.output.name()
                            );
                        }
                    }
                }};
            }
            #[cfg(feature = "multi-gpu")]
            let mut offload_painted = false;
            #[cfg(not(feature = "multi-gpu"))]
            let offload_painted = false;
            #[cfg(feature = "multi-gpu")]
            let mut offload_failed = false;
            #[cfg(feature = "multi-gpu")]
            if let Some((render, output)) = self.gpu.offload_pair(self.primary_dev)
                && !state.session_locked
                // Readback needs the Glow scene for the requested output.
                && !state.screencopy_pending.iter().any(|copy| copy.output == out.output.name())
            {
                let copy = output_copy_format(out);
                match self.gpu.renderer(render, output, copy) {
                    Some(Ok(mut renderer)) => {
                        // Only client surfaces use the multi renderer: its element textures are
                        // MultiTexture, not Glow's GlesTexture. An empty list means the frame needs
                        // Glow-only chrome/cursor/lock elements, so it falls back to the old path.
                        let offload =
                            render::multi_gpu::offload_elements(&mut renderer, state, &out.output);
                        if !offload.is_empty() {
                            render_and_record!(&mut renderer, &offload);
                            offload_painted = true;
                            // Once per output: names the copy route; smithay INFO lines say which.
                            if !out.offload_copy_logged {
                                out.offload_copy_logged = true;
                                flamewm_api::diag_eprintln!(
                                    "flamewm-wayland: offload copy output={} render_node={render} \
                                     copy_format={copy:?} detail=see \
                                     smithay::backend::renderer::multigpu INFO lines \
                                     (dma-copy set or cpu-copy fallback)",
                                    out.output.name()
                                );
                            }
                        }
                    }
                    Some(Err(error)) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: multi_gpu renderer failed: {error}"
                        );
                        offload_failed = true;
                    }
                    None => {}
                }
            }
            // A painted offload frame clears the rebuild backoff; a failed one records it (and invalidates).
            #[cfg(feature = "multi-gpu")]
            if offload_painted {
                self.gpu.note_offload_success();
            }
            #[cfg(feature = "multi-gpu")]
            if offload_failed {
                // Drops the pool and fences the dmabuf cache it fed (`GpuRuntime::invalidate`).
                self.gpu.note_offload_failure(Instant::now());
                self.render_nodes.clear();
            }
            if !offload_painted {
                if let Some(lock) = lock_frame.as_deref() {
                    // Lock elements are already output-local and use the output's own scale.
                    render_and_record!(&mut self.renderer, lock);
                } else if out.output == state.output {
                    match primary_scene_origin(state) {
                        None => render_and_record!(&mut self.renderer, elements),
                        // A layout with another screen higher or further left puts this one away from
                        // the top-left: its picture must not move with it.
                        Some(origin) => {
                            let local: Vec<_> = elements
                                .iter()
                                .map(|element| output_scene_element(element, origin))
                                .collect();
                            render_and_record!(&mut self.renderer, &local);
                        }
                    }
                } else {
                    // The retained scene belongs to the primary output. A secondary has its own
                    // layer map, fullscreen visibility and scale, so build it for this output.
                    // The Smithay DRM compositor expects physical coordinates relative to its
                    // framebuffer, while window geometry is in global layout coordinates.
                    let scale = out.output.current_scale().fractional_scale();
                    let rect = state.output_rect_of_handle(&out.output);
                    let origin = output_scene_origin(rect, scale);
                    let mut local = state.cursors.elements(
                        &mut self.renderer,
                        &state.cursor_status,
                        state.pointer,
                        scale,
                    );
                    if state.snap_preview.fast() {
                        local.extend(state.snap_preview.elements(&mut self.renderer, scale));
                    }
                    let cursor_len = local.len();
                    render::build_elements_on_output(
                        state,
                        &mut self.renderer,
                        &out.output,
                        &mut local,
                    );
                    let local: Vec<_> = local
                        .into_iter()
                        .map(|element| output_scene_element(element, origin))
                        .collect();
                    if let Some(mode) = out.output.current_mode() {
                        render::serve_screencopy_frame(
                            state,
                            &mut self.renderer,
                            &out.output,
                            &local,
                            cursor_len,
                            mode.size,
                        );
                    }
                    render_and_record!(&mut self.renderer, &local);
                }
            }
        }
        if let Some(error) = last_error {
            self.first_frame.note_error(error);
        }
        if deferred > 0 {
            self.first_frame.note_deferred(u64::from(deferred));
        }
        // Logged once each, not once per paint: a wedged GPU would otherwise flood the log that a
        // hardware diagnosis depends on.
        if deferred > 0 && !self.sync_defer_logged {
            self.sync_defer_logged = true;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: frame sync detail=deferred outputs={deferred} detail=not_queued"
            );
        }
        if wedged > 0 && !self.sync_fail_logged {
            self.sync_fail_logged = true;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: frame sync detail=wedged outputs={wedged} detail=needs_retry"
            );
        }
        // The queue boundary, recorded after the loop so the gate is never mutated while an output is
        // borrowed. A queue is a diagnostic only: it starts nothing and disarms nothing.
        for &crtc in &queued {
            self.note_queued(crtc);
        }
        (test_failed, early_skips, queued)
    }

    /// The **queue** boundary: a flip was handed to KMS.
    ///
    /// This is a diagnostic and nothing else. `stage=firstframe status=ok code=7` says the pipeline
    /// got as far as submitting a frame, which is worth having in a hardware log — but a queued flip
    /// can still fail to complete, so this must not start libinput (that would grab the keyboard in
    /// front of a possibly black panel) and must not cancel the startup deadline (that would disarm
    /// the only way out of a flip that never comes back).
    fn note_queued(&mut self, crtc: u32) {
        if !self.first_frame.queued(crtc) {
            return;
        }
        self.timing.queue_ms = self.first_frame.queued_ms();
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: first frame queued on {} crtc={crtc} detail=not_presented",
            self.gpu_name
        );
        stage_line(Stage::Firstframe, StageStatus::Ok, &self.gpu_name);
    }

    /// The **present** boundary: the flip we queued is on the panel. This is readiness.
    ///
    /// `stage=presented status=ok code=8` is emitted once, followed immediately by the one-shot
    /// `startup timing` summary, and only here is the bounded deadline disarmed. A vblank that does not
    /// belong to a queued flip of this output (`FirstFrameGate::presented` refuses it) changes nothing.
    fn note_presented(&mut self, crtc: u32) {
        // The guard first: only the CRTC of an output that has a flip in flight can present one.
        if !self.first_frame.presented_for(crtc) {
            return;
        }
        if !self.first_frame.presented(crtc) {
            return;
        }
        self.timing.present_ms = self.first_frame.presented_ms();
        if let Some(token) = self.first_frame_deadline.take() {
            self.handle.remove(token);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: first frame presented, startup deadline cancelled"
            );
        }
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: first frame presented gpu={} crtc={crtc} t={}ms",
            self.gpu_name,
            elapsed_ms()
        );
        stage_line(
            Stage::Presented,
            StageStatus::Ok,
            &format!("{} crtc={crtc}", self.gpu_name),
        );
        self.timing.emit();
    }

    /// Arms the one bounded deadline for the first presented frame.
    ///
    /// Called once from [`init`] (before the first paint) and again after a resume, because a pause
    /// takes the session — and with it the deadline it consumed — away. It is never called from a
    /// queue, and it refuses to arm when the gate is already satisfied.
    fn arm_first_frame_deadline(&mut self, drm: &Rc<RefCell<Drm>>) {
        if self.first_frame.ready() || self.first_frame_deadline.is_some() {
            return;
        }
        let armed = Rc::clone(drm);
        match self.handle.insert_source(
            Timer::from_duration(FIRST_FRAME_DEADLINE),
            move |_, (), state| on_first_frame_deadline(state, &armed),
        ) {
            Ok(token) => self.first_frame_deadline = Some(token),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: first-frame deadline could not be armed: {error}"
                );
            }
        }
    }

    /// Brings up libinput on the seat. Called once from [`init`], and again on each seat retry.
    ///
    /// With `FLAMEWM_INPUT_THREAD=1` libinput runs on its own thread; any failure to start that falls
    /// back to the in-loop path, which is the default.
    fn start_input(
        &mut self,
        drm: &Rc<RefCell<Drm>>,
        controls: flamewm_api::pointer_controls::PointerControls,
    ) {
        if self.libinput.is_some() || self.input_thread.is_some() {
            return;
        }
        if input_thread::enabled() {
            // The live controls, so a device the thread configures at add time matches the in-loop path.
            match input_thread::spawn(drm, &self.handle, self.seat.clone(), controls, self.leds) {
                Ok(thread) => {
                    self.input_thread = Some(thread);
                    return;
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: libinput thread not started ({error}); in-loop input"
                    );
                }
            }
        }
        self.start_input_in_loop(drm);
    }

    /// Stops the libinput thread, if any, and brings libinput up on the main loop instead.
    fn fall_back_to_in_loop_input(&mut self, drm: &Rc<RefCell<Drm>>) {
        self.input_thread = None;
        self.start_input_in_loop(drm);
    }

    /// Suspends libinput, on the thread or in the loop, releasing every input device.
    fn suspend_input(&mut self) {
        if let Some(thread) = self.input_thread.as_ref() {
            thread.send(input_thread::Command::Suspend);
        } else if let Some(libinput) = self.libinput.as_mut() {
            libinput.suspend();
        }
    }

    /// Brings libinput up on the main loop and registers its event source.
    fn start_input_in_loop(&mut self, drm: &Rc<RefCell<Drm>>) {
        if self.libinput.is_some() {
            return;
        }
        let step = Instant::now();
        let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LogindSession>>(
            self.session.clone().into(),
        );
        if libinput.udev_assign_seat(&self.seat).is_err() {
            // No device is grabbed: libinput only takes the ones it could open. The VT keyboard is
            // already off (`TakeControl`), so without input nothing reaches the session at all; the
            // assignment is retried on a bounded backoff instead of being given up at the first error.
            stage_line(Stage::Libinput, StageStatus::Fail, "seat_assign");
            self.schedule_input_retry(drm);
            return;
        }
        let elapsed = step.elapsed().as_millis();
        let input_backend = LibinputInputBackend::new(libinput.clone());
        self.libinput = Some(libinput);
        let input_drm = Rc::clone(drm);
        let seat = self.seat.clone();
        if let Err(error) = self
            .handle
            .insert_source(input_backend, move |event, (), state| {
                let started = Instant::now();
                slow_frame::note_input();
                input::handle_input(state, &input_drm, event);
                // Paint runs only from vblank, and an output that is off has none: commit a queued DPMS
                // wake here, or it waits until some other output paints.
                if state.output_power.has_pending() {
                    outputs::commit_power(&mut input_drm.borrow_mut(), state, None);
                }
                slow_frame::note_dispatch("input", started.elapsed());
            })
        {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: input source registration failed: {error}; releasing the seat"
            );
            if let Some(libinput) = self.libinput.as_mut() {
                libinput.suspend();
            }
            stage_line(Stage::Libinput, StageStatus::Fail, "source_register");
            return;
        }
        stage_line(
            Stage::Libinput,
            StageStatus::Ok,
            &format!("{seat} devices elapsed_{elapsed}ms"),
        );
    }

    /// Arms the next libinput seat assignment on the [`input_retry_delay`] backoff. Past the budget
    /// the failure stays logged and input is off for the session, which is the reported state.
    fn schedule_input_retry(&mut self, drm: &Rc<RefCell<Drm>>) {
        self.input_failures += 1;
        let Some(delay) = input_retry_delay(self.input_failures) else {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: libinput seat assignment failed {} times; input stays off for this session",
                self.input_failures
            );
            return;
        };
        let again = Rc::clone(drm);
        if let Err(error) =
            self.handle
                .insert_source(Timer::from_duration(delay), move |_, (), state| {
                    // A paint or input handler never holds the borrow across a timer, so this only waits
                    // for the current callback; if it is busy the retry is skipped and reported.
                    match again.try_borrow_mut() {
                        Ok(mut d) => d.start_input(&again, state.pointer_controls),
                        Err(_) => flamewm_api::diag_eprintln!(
                            "flamewm-wayland: input retry skipped: drm busy"
                        ),
                    }
                    TimeoutAction::Drop
                })
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: input retry could not be armed: {error}");
        }
    }

    /// Reopens the input devices logind handed back after a pause.
    ///
    /// A no-op when libinput could not be started.
    fn resume_input(&mut self) {
        if let Some(thread) = self.input_thread.as_ref() {
            thread.send(input_thread::Command::Resume);
            return;
        }
        let Some(libinput) = self.libinput.as_mut() else {
            return;
        };
        if libinput.resume().is_err() {
            flamewm_api::diag_eprintln!("flamewm-wayland: libinput resume failed");
        }
    }

    /// A vblank arrived for `crtc`.
    ///
    /// `DrmCompositor::frame_submitted` answers `Some(..)` when the atomic commit this output queued
    /// completed — that is the *present* boundary (`smithay-0.7.0/src/backend/drm/compositor/mod.rs:2604`:
    /// "Needs to be called, after the vblank event of the matching `DrmDevice` was received after
    /// calling `queue_frame`"). `None` means no flip of ours was pending, so this event is not
    /// evidence that anything was presented and must not satisfy the gate. The vblank also releases
    /// the output, so the next plan sees requests that arrived while the frame was in flight.
    fn on_vblank(
        &mut self,
        state: &mut State,
        crtc: crtc::Handle,
        drm: &Rc<RefCell<Drm>>,
        vblank: Option<DrmEventMetadata>,
    ) {
        let Some(index) = self.surfaces.iter().position(|out| out.crtc == crtc) else {
            return;
        };
        // C4 lost: read before `apply_vblank` below, so the flip state is the one this vblank met.
        // Also feeds the slow-frame missed-vblank count, so it is read on every vblank.
        let lost = {
            let out = &self.surfaces[index];
            out.flips.is_empty() && (out.frames.dirty || out.frames.needs_retry)
        };
        if lost {
            slow_frame::note_missed_vblank();
        }
        cadence_diag::on_vblank(vblank.map(|m| m.sequence), || lost);
        // Every vblank (and a failed submission, which carries no sequence) clears the tracker, so a
        // skipped paint is re-armed by the retry debt set in `draw_pass`. Bookkeeping only when off.
        self.surfaces[index]
            .pending_frames
            .note_vblank(vblank.map(|m| m.sequence));
        let (feedback, disposition) = {
            let out = &mut self.surfaces[index];
            match out.compositor.frame_submitted() {
                Ok(submitted) => {
                    out.submit_error_logged = false;
                    let submission = if submitted.is_some() {
                        VblankSubmission::Completed
                    } else {
                        VblankSubmission::None
                    };
                    let disposition =
                        apply_vblank(&mut out.frames, &mut out.flips, out.generation, submission);
                    (submitted.flatten(), disposition)
                }
                Err(error) => {
                    if !out.submit_error_logged {
                        out.submit_error_logged = true;
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: frame_submitted failed on {}: {error}",
                            out.output.name()
                        );
                    }
                    cadence_diag::on_failed();
                    // A failed submission carries no completed flip: nothing left to wait for.
                    out.pending_frames.reset();
                    let disposition = apply_vblank(
                        &mut out.frames,
                        &mut out.flips,
                        out.generation,
                        VblankSubmission::Failed,
                    );
                    (None, disposition)
                }
            }
        };
        // G1 (FLAMEWM_EARLY_CALLBACK): answer this output's owed frame callbacks at the vblank, before the
        // paint of this pass, so the client gets the whole period to commit. Off by default.
        if sync::early_callback_enabled() && matches!(disposition, VblankDisposition::Presented) {
            let rect = state.output_rect_of_handle(&self.surfaces[index].output);
            let vblank_time = match vblank.map(|m| m.time) {
                Some(DrmEventTime::Monotonic(time)) => Some(time),
                _ => None,
            };
            let covered = self.occluded.as_deref().unwrap_or_default();
            let skips = send_frame_callbacks_at_vblank(&*state, covered, &[rect], vblank_time);
            settle_throttle_rechecks(
                &self.handle,
                drm,
                &self.surfaces,
                &*state,
                Some(&[rect]),
                &skips,
            );
            if sync::early_callback_log_due() {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: early frame callbacks sent output={} rect_w={}",
                    self.surfaces[index].output.name(),
                    rect.w
                );
            }
        }
        match disposition {
            VblankDisposition::Presented => {
                cadence_diag::on_presented(vblank.map(|m| m.sequence));
                // A held ext-session-lock answer counts this completed flip toward its covered frames.
                let presented_name = self.surfaces[index].output.name();
                state.lock_output_presented(&presented_name);
                // C7: kernel vblank stamp to this handler, the skew the handler adds to the flip clock.
                cadence_diag::note_kernel_stamp(|| match vblank.map(|m| m.time) {
                    Some(DrmEventTime::Monotonic(time)) => Some(time),
                    _ => None,
                });
                let presented_ts =
                    feed_frame_clock(&mut self.surfaces[index], vblank, Instant::now());
                // Only the flip that completed retires the watchdog and restarts the stall count.
                {
                    let out = &mut self.surfaces[index];
                    // Same metadata guard as the vblank clock: no timestamp, no planner origin.
                    if let Some(ts_ns) = presented_ts {
                        out.pacing.record_presentation(ts_ns);
                    }
                    out.recoveries = 0;
                    out.retry_attempts = 0;
                    out.last_present = Some(Instant::now());
                    out.frame_target = None;
                    out.cursor_change = presented_cursor_change(out.cursor_change);
                    // The mode the flip actually completed in is the new last-good state.
                    let completed = rollback::ConnectorState {
                        mode: out.compositor.current_mode(),
                        vrr: out.vrr_enabled,
                        powered: true,
                    };
                    out.rollback.begin(completed);
                    out.rollback.commit_succeeded();
                }
                // B07: the flip completed in the compositor's current mode. When the stored
                // geometry still describes a different mode - a committed mode change, or a
                // lease release that restored the hardware without `State` - re-apply the
                // shared geometry once. It updates the stored mode, so the next vblank takes
                // the equal-field path and does no work. A still-different mode is logged and
                // left alone, never retried in this event.
                // The compositor reports the DRM mode; the output and shared geometry use
                // smithay's output Mode (size + refresh), which converts from it.
                let mode =
                    smithay::output::Mode::from(self.surfaces[index].compositor.current_mode());
                if self.surfaces[index].output.current_mode() != Some(mode) {
                    apply_mode_geometry(self, state, index, mode);
                    let stored = self.surfaces[index].output.current_mode();
                    if stored != Some(mode) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: output {} geometry did not reconcile to {}x{}@{} (stored {:?})",
                            self.surfaces[index].output.name(),
                            mode.size.w,
                            mode.size.h,
                            mode.refresh,
                            stored
                        );
                    }
                }
                // The stall source is not touched per flip: it stays registered for the life of the surface.
                // When it fires it re-reads the oldest flip in flight and moves its deadline
                // (`on_pageflip_stall`), so a completed flip costs no insert or remove.
                if let Some(feedback) = feedback {
                    let time = match vblank.map(|m| m.time) {
                        Some(DrmEventTime::Monotonic(time)) => Some(time),
                        _ => None,
                    };
                    let sequence = vblank.map(|m| m.sequence);
                    presentation_scale::presented_on_vblank(
                        feedback,
                        &self.surfaces[index].output,
                        time,
                        sequence,
                    );
                }
                self.note_presented(u32::from(crtc));
            }
            VblankDisposition::Ignored => {
                // No submission of this generation completed: the flip stays in flight and only its
                // bounded watchdog is re-armed. Nothing may satisfy the first-frame gate here.
                if self.first_frame.ready() {
                    arm_stall_watchdog(&self.handle, &mut self.surfaces[index], drm);
                }
            }
            VblankDisposition::Failed => {
                let generation = self.next_surface_generation();
                let cursor_size = self.device.cursor_size();
                let out = &mut self.surfaces[index];
                out.generation = generation;
                reprobe_demoted_cursor(out, (cursor_size.w, cursor_size.h));
                // The reset invalidates the held fence frame: cancel its watch before the reset.
                cancel_fence_watch(&self.handle, out);
                if let Err(error) = out.compositor.reset_state() {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: reset_state failed on {}: {error}",
                        out.output.name()
                    );
                }
                cancel_surface_timers(&self.handle, out);
            }
        }
        self.arm_cursor_refresh(drm, index);
        // Prepaint answer (off by default; `FLAMEWM_PREPAINT_CALLBACK=1` enables it): send this output's
        // owed frame callbacks at the vblank, before the paint, so a callback-driven client can commit in
        // time for the next one. Same output/visibility filtering as the paint path.
        let prepaint_sequence = vblank.map(|m| m.sequence);
        self.vblank_sequence = prepaint_sequence.map(|sequence| (u32::from(crtc), sequence));
        let prepaint_presented = matches!(disposition, VblankDisposition::Presented);
        if self.surfaces[index]
            .frames
            .prepaint_due(prepaint_presented, prepaint_sequence)
        {
            let rect = state.output_rect_of_handle(&self.surfaces[index].output);
            let vblank_time = match vblank.map(|m| m.time) {
                Some(DrmEventTime::Monotonic(time)) => Some(time),
                _ => None,
            };
            let covered = self.occluded.as_deref().unwrap_or_default();
            let skips = send_frame_callbacks_at_vblank(&*state, covered, &[rect], vblank_time);
            settle_throttle_rechecks(
                &self.handle,
                drm,
                &self.surfaces,
                &*state,
                Some(&[rect]),
                &skips,
            );
        }
        self.paint(state, drm);
        // The field is set for this vblank only: the paint above is the last reader.
        self.vblank_sequence = None;
    }

    /// Schedules one bounded wake on the output's vblank grid while a cursor update is in flight.
    /// The deadline helper is now part of production scheduling, not just a unit test.
    fn arm_cursor_refresh(&mut self, drm: &Rc<RefCell<Drm>>, index: usize) {
        let Some(out) = self.surfaces.get(index) else {
            return;
        };
        if out.cursor_change == CursorChange::None || out.refresh_token.is_some() {
            return;
        }
        let now = Instant::now();
        // The guarded frame target is authoritative: a late reschedule has already been refused a
        // later deadline by `plan_frame_not_before`/`present_not_before`.
        // The clock's next vblank is the grid point; the last-present grid is the fallback.
        let deadline = out
            .frame_target
            .or_else(|| clock_next_vblank_at(out, now))
            .unwrap_or_else(|| {
                next_refresh_deadline(
                    out.last_present.unwrap_or(now),
                    now,
                    refresh_interval(&out.output),
                )
            });
        let delay = deadline
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        let crtc = u32::from(out.crtc);
        let generation = out.generation;
        let again = Rc::clone(drm);
        match self
            .handle
            .insert_source(Timer::from_duration(delay), move |_, (), state| {
                let mut render = false;
                match again.try_borrow_mut() {
                    Ok(mut d) => {
                        if let Some(out) = d
                            .surfaces
                            .iter_mut()
                            .find(|out| u32::from(out.crtc) == crtc)
                        {
                            // Check the generation before touching the token: a stale timer from an
                            // unplugged surface must not clear the live token of a replugged one.
                            render = timer_generation_matches(
                                (crtc, generation),
                                u32::from(out.crtc),
                                out.generation,
                            );
                            if render {
                                out.refresh_token = None;
                            }
                        }
                    }
                    // A borrow held elsewhere must not strand `refresh_token` as Some forever:
                    // keep this source alive and retry shortly.
                    Err(_) => return TimeoutAction::ToDuration(Duration::from_millis(1)),
                }
                if render {
                    render_all(state, &again);
                }
                TimeoutAction::Drop
            }) {
            Ok(token) => self.surfaces[index].refresh_token = Some(token),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: cursor refresh timer unavailable: {error}"
            ),
        }
    }
}

/// Synchronizes with the GPU fence of a frame that `render_frame` reported as `needs_sync`, bounded.
///
/// This is Smithay's documented contract, not an optimisation: `DrmCompositor::queue_frame` says
/// "it is your responsibility to synchronize rendering if the `RenderFrameResult` returned by the
/// previous `render_frame` call returns `true` on `RenderFrameResult::needs_sync`"
/// (`smithay-0.7.0/src/backend/drm/compositor/mod.rs:2424`), and `RenderFrameResult::needs_sync` says
/// the same for the swapchain element (`.../compositor/frame_result.rs:59`). `anvil` implements it by
/// waiting on the element's sync point (`anvil/src/udev.rs:1641-1643`).
///
/// The APIs used here, all from the pinned `smithay` 0.7.0:
/// * `RenderFrameResult::needs_sync` — `.../drm/compositor/frame_result.rs:60`;
/// * `PrimaryPlaneElement::Swapchain(PrimarySwapchainElement { sync, .. })` — same file, `:182`, `:435`;
/// * `SyncPoint::is_reached`/`get::<EGLFence>` — `.../renderer/sync/mod.rs:77` and `:70`;
/// * `EGLFence::client_wait(Some(timeout), flush)` (`eglClientWaitSyncKHR`) —
///   `.../egl/fence.rs:157`, the only fence wait in this version that accepts a timeout.
///
/// `already_waited` is the cumulative time this output has spent on fences since it last queued a
/// frame; it is what makes repeated passes end in `SyncWait::Fail` instead of waiting forever.
#[cfg(test)]
mod tests {
    use crate::state::plan_frame as plan_output_frame;

    use super::{
        CursorChange, DirtyScope, FRAME_RETRY, FrameDecision, FrameFlags, REJECTION_REASONS,
        REJECTION_SLOTS, RenderTimeJournal, ScanoutEligibility, SyncWait, VrrSupport,
        callback_owes_paint, cursor_affected, dirty_scope, frame_flags, latch_cursor_change,
        marquee_touches, next_refresh_deadline, note_cursor_change, note_rejection, note_stats,
        opaque_candidate, pauses_scanout, plan_frame_not_before, planned_target, presentation_line,
        presentation_stats, presented_cursor_change, region_covers, retry_delay_from,
        retry_owed_not_before, scanout_eligible, screencopy_vetoes_output,
        sweep_dead_surface_outputs, sync_wait_budget, sync_wait_decision_with_budget, vrr_decision,
    };
    use crate::state::{SYNC_WAIT_BUDGET, present_not_before};
    use smithay::reexports::rustix::fs::makedev;
    use smithay::wayland::compositor::{RectangleKind, RegionAttributes};
    use std::time::{Duration, Instant};

    #[test]
    fn output_scene_places_windows_in_each_framebuffer_at_its_scale() {
        use smithay::backend::renderer::element::{
            Element, Id, Kind, solid::SolidColorRenderElement,
        };
        use smithay::utils::{Rectangle, Scale};

        // The same window crosses the boundary between two differently scaled outputs.
        // Its global logical x=1300 is 60 logical pixels left of the right output.
        for (output, scale, expected_x, expected_y, width) in [
            (crate::model::Rect::new(0, 0, 1360, 768), 1.0, 1300, 20, 120),
            (
                crate::model::Rect::new(1360, 0, 1066, 600),
                1.5,
                -90,
                30,
                180,
            ),
            (
                crate::model::Rect::new(-1280, 100, 1280, 720),
                1.25,
                3225,
                -100,
                150,
            ),
        ] {
            let start = super::render::physical_point(1300, 20, scale);
            // Smithay keeps the geometry it is given: the element's physical size is the scaled one.
            let size = super::render::physical_point(width, 50, scale);
            let element = SolidColorRenderElement::new(
                Id::new(),
                Rectangle::new(start, (size.x, size.y).into()),
                smithay::backend::renderer::utils::CommitCounter::from(0usize),
                [1.0, 1.0, 1.0, 1.0],
                Kind::Unspecified,
            );
            let origin = super::output_scene_origin(output, scale);
            let local = super::output_scene_element(element, origin).geometry(Scale::from(scale));
            assert_eq!(
                (local.loc.x, local.loc.y, local.size.w),
                (expected_x, expected_y, size.x)
            );
        }
    }

    /// Only a pure cursor repaint with a cached scene is scoped. Any scene, motion, lock,
    /// readback or sync debt keeps the mirrored all-output wake, and no request means no wake.
    #[test]
    fn dirty_classification_scopes_only_pure_cursor_repaints() {
        let pure = |scene, cached, pending| dirty_scope(true, scene, cached, pending);
        assert_eq!(pure(false, true, false), DirtyScope::Cursor);
        assert_eq!(pure(true, true, false), DirtyScope::Full);
        assert_eq!(pure(false, false, false), DirtyScope::Full);
        assert_eq!(pure(false, true, true), DirtyScope::Full);
        assert_eq!(dirty_scope(false, false, true, false), DirtyScope::Idle);
        // A scene change consumed before its paced redraw request still reaches the outputs.
        assert!(super::owes_frames(false, true));
        assert!(!super::owes_frames(false, false));
        assert_eq!(dirty_scope(true, false, true, true), DirtyScope::Full);
    }

    /// A cursor-only wake touches at most the old and the new output; unrelated mirrors keep their
    /// cached frame and still receive frame callbacks.
    #[test]
    fn cursor_scope_and_callback_accounting() {
        assert!(cursor_affected(Some("DP-1"), "DP-2", "DP-1", false));
        assert!(cursor_affected(Some("DP-1"), "DP-2", "DP-2", false));
        assert!(!cursor_affected(Some("DP-1"), "DP-2", "DP-3", false));
        assert!(!cursor_affected(None, "DP-2", "DP-1", false));
        assert!(
            callback_owes_paint(false, false, false),
            "unscoped paints owe every output"
        );
        assert!(callback_owes_paint(true, true, false));
        assert!(!callback_owes_paint(true, false, false));
        // A sleeping output is woken only for a callback it holds, never for the cursor elsewhere.
        assert!(callback_owes_paint(true, false, true));
    }

    /// The rubber band's outputs are the ones it covers now plus the ones it covered on the last drawn
    /// paint, so a band that leaves an output still repaints it and no other output wakes.
    #[test]
    fn marquee_wakes_only_the_outputs_it_touches_now_or_last_paint() {
        let now = vec!["DP-2".to_owned()];
        let drawn = vec!["DP-1".to_owned()];
        assert!(marquee_touches(&now, &drawn, "DP-2"), "current band output");
        assert!(
            marquee_touches(&now, &drawn, "DP-1"),
            "band left this output"
        );
        assert!(
            !marquee_touches(&now, &drawn, "DP-3"),
            "untouched output stays asleep"
        );
        assert!(!marquee_touches(&[], &[], "DP-1"), "no band, nothing woken");
    }

    /// After an output change the previous cursor name is only borrowed while the wake loop runs,
    /// and the newly computed name is moved into the cache so both outputs stay affected.
    #[test]
    fn cursor_output_cache_follows_an_output_change() {
        let previous = Some("DP-1".to_owned());
        let current = "HDMI-1".to_owned();
        assert!(cursor_affected(
            previous.as_deref(),
            &current,
            "DP-1",
            false
        ));
        assert!(cursor_affected(
            previous.as_deref(),
            &current,
            "HDMI-1",
            false
        ));
        assert!(!cursor_affected(
            previous.as_deref(),
            &current,
            "eDP-1",
            false
        ));
        let cached = Some(current);
        assert_eq!(cached.as_deref(), Some("HDMI-1"));
    }

    /// A queued flip cannot consume the leaving output's cursor repaint. Once the owner cache has
    /// advanced, that output is still selected by its dirty debt and gets a later erase paint.
    #[test]
    fn cursor_crossing_keeps_dirty_output_after_owner_cache_advances() {
        let previous = Some("HDMI-1");
        let current = "eDP-1";
        let output = "HDMI-1";
        assert!(cursor_affected(previous, current, output, false));
        // A cursor redraw while HDMI-1 is queued must set dirty; queued+clean would plan Idle.
        assert_eq!(
            plan_output_frame(true, false, false, false),
            FrameDecision::Idle
        );
        assert_eq!(
            plan_output_frame(true, true, false, false),
            FrameDecision::Deferred
        );
        // After the owner cache advances, dirty debt keeps HDMI-1 in the wake set until vblank replans it.
        assert!(cursor_affected(Some(current), current, output, true));
        assert!(!cursor_affected(Some(current), current, output, false));
    }

    /// JAY-03/GAMESCOPE-07 precheck: every compositing escape hatch vetoes direct scanout, and a
    /// rejected candidate never grants plane flags.
    #[test]
    fn direct_scanout_precheck_rejects_every_composited_case() {
        let eligible = ScanoutEligibility {
            topmost_is_buffer: true,
            opaque: true,
            fullscreen: true,
            covers_output: true,
            same_transform: true,
            physical_one_to_one: true,
            unoccluded: true,
            not_locked: true,
            no_screencopy: true,
            unfiltered: true,
            blue_light_off: true,
            no_switcher_overlay: true,
            no_software_cursor: true,
            overlay_veto: None,
            overlay_plane_requested: false,
        };
        assert_eq!(scanout_eligible(eligible), Ok(()));
        let cases = [
            (
                ScanoutEligibility {
                    no_software_cursor: false,
                    ..eligible
                },
                "software_cursor",
            ),
            (
                ScanoutEligibility {
                    blue_light_off: false,
                    ..eligible
                },
                "blue_light",
            ),
            (
                ScanoutEligibility {
                    overlay_veto: Some("lock_cover"),
                    ..eligible
                },
                "lock_cover",
            ),
            (
                ScanoutEligibility {
                    topmost_is_buffer: false,
                    ..eligible
                },
                "topmost_not_buffer",
            ),
            (
                ScanoutEligibility {
                    opaque: false,
                    ..eligible
                },
                "translucent",
            ),
            (
                ScanoutEligibility {
                    fullscreen: false,
                    ..eligible
                },
                "not_fullscreen",
            ),
            (
                ScanoutEligibility {
                    covers_output: false,
                    ..eligible
                },
                "partial_coverage",
            ),
            (
                ScanoutEligibility {
                    same_transform: false,
                    ..eligible
                },
                "transform_or_mirror",
            ),
            (
                ScanoutEligibility {
                    physical_one_to_one: false,
                    ..eligible
                },
                "scaling",
            ),
            (
                ScanoutEligibility {
                    unoccluded: false,
                    ..eligible
                },
                "occluded",
            ),
            (
                ScanoutEligibility {
                    not_locked: false,
                    ..eligible
                },
                "session_locked",
            ),
            (
                ScanoutEligibility {
                    no_screencopy: false,
                    ..eligible
                },
                "screencopy_pending",
            ),
            (
                ScanoutEligibility {
                    unfiltered: false,
                    ..eligible
                },
                "colour_postprocess",
            ),
            (
                ScanoutEligibility {
                    no_switcher_overlay: false,
                    ..eligible
                },
                "switcher_overlay",
            ),
        ];
        for (candidate, reason) in cases {
            assert_eq!(scanout_eligible(candidate), Err(reason));
        }
        // No fullscreen window: buffer and opacity facts are false too, and must not be blamed.
        let no_top = ScanoutEligibility {
            topmost_is_buffer: false,
            opaque: false,
            fullscreen: false,
            covers_output: false,
            ..eligible
        };
        assert_eq!(scanout_eligible(no_top), Err("not_fullscreen"));
        let flags = frame_flags(crate::cursor::CursorPath::Hardware, false, true);
        assert!(!flags.intersects(
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT
        ));
    }

    /// A pending copy vetoes only the output it targets; an unknown target or any copy on the
    /// queue reaching the output keeps the veto, and an empty queue vetoes nothing.
    #[test]
    fn screencopy_veto_is_per_output() {
        let none: [Option<&str>; 0] = [];
        assert!(!screencopy_vetoes_output(none, "DP-1"));
        assert!(screencopy_vetoes_output([Some("DP-1")], "DP-1"));
        assert!(!screencopy_vetoes_output([Some("DP-1")], "DP-2"));
        assert!(screencopy_vetoes_output(
            [Some("DP-2"), Some("DP-1")],
            "DP-1"
        ));
        // An unknown target (`None`) vetoes every output.
        assert!(screencopy_vetoes_output([None], "DP-2"));
        assert!(screencopy_vetoes_output([None], "DP-1"));
        // Mixed queue: the targeted output stays vetoed, the other is not unless a `None` is present.
        assert!(screencopy_vetoes_output(
            [Some("DP-1"), Some("DP-2")],
            "DP-2"
        ));
        assert!(!screencopy_vetoes_output([Some("DP-1")], "DP-2"));
    }

    /// A translucent buffer or a backdrop/blur must never be granted plane flags, even when the
    /// model says the window is fullscreen and opaque.
    #[test]
    fn physical_one_to_one_is_exact_for_a_fit_that_maps_the_buffer_onto_the_mode() {
        use crate::fullscreen_stretch::fullscreen_fit_scaled;
        use crate::presentation::AspectPolicy;
        let target = (0.0, 0.0, 1536.0, 864.0);
        let drawn_of = |fit: Option<crate::presentation::FullscreenFit>| {
            fit.map(|fit| (fit.rect.size.w, fit.rect.size.h))
        };
        // 1920x1080 on 1536x864 logical at 125%: stretch 0.8, physical 1.0, no bars.
        let exact = fullscreen_fit_scaled(
            true,
            Some((1920, 1080)),
            target,
            AspectPolicy::Stretch,
            1.25,
        );
        assert!(super::physical_one_to_one(
            (1920.0, 1080.0),
            drawn_of(exact).unwrap(),
            1.25,
            (1920, 1080)
        ));
        // 1280x720 stretched to the same target draws at 1.5 physical: a resample, not 1:1.
        let resampled =
            fullscreen_fit_scaled(true, Some((1280, 720)), target, AspectPolicy::Stretch, 1.25);
        assert!(!super::physical_one_to_one(
            (1280.0, 720.0),
            drawn_of(resampled).unwrap(),
            1.25,
            (1920, 1080)
        ));
        // Integer 1280x720 at 125% is letterboxed: the drawn rect is smaller than the mode.
        let bars =
            fullscreen_fit_scaled(true, Some((1280, 720)), target, AspectPolicy::Integer, 1.25);
        assert!(bars.is_some_and(|fit| fit.letterboxed));
        assert!(!super::physical_one_to_one(
            (1280.0, 720.0),
            drawn_of(bars).unwrap(),
            1.25,
            (1920, 1080)
        ));
    }

    #[test]
    fn physical_one_to_one_without_a_fit_needs_the_buffer_at_the_mode_size() {
        // Client fills the output at 1x: buffer, drawn size and mode all 1920x1080.
        assert!(super::physical_one_to_one(
            (1920.0, 1080.0),
            (1920.0, 1080.0),
            1.0,
            (1920, 1080)
        ));
        // A 1280x720 buffer viewport-stretched to 1920x1080 is upscaled: never 1:1.
        assert!(!super::physical_one_to_one(
            (1280.0, 720.0),
            (1920.0, 1080.0),
            1.0,
            (1920, 1080)
        ));
        // At 125% a 1536x864 buffer drawn at 1536x864 logical lands at 1920 physical: a resample.
        assert!(!super::physical_one_to_one(
            (1536.0, 864.0),
            (1536.0, 864.0),
            1.25,
            (1920, 1080)
        ));
    }

    #[test]
    fn physical_one_to_one_needs_the_drawn_size_to_cover_the_mode() {
        // Drawn size times scale is 1920x1080 but the output mode is larger: partial coverage.
        assert!(!super::physical_one_to_one(
            (1920.0, 1080.0),
            (1536.0, 864.0),
            1.25,
            (2560, 1440)
        ));
        // HiDPI client at scale 2: 3840x2160 buffer drawn at 1920x1080 logical is exact on a 3840 mode.
        assert!(super::physical_one_to_one(
            (3840.0, 2160.0),
            (1920.0, 1080.0),
            2.0,
            (3840, 2160)
        ));
        // The same buffer on a 1x output is downscaled by half.
        assert!(!super::physical_one_to_one(
            (3840.0, 2160.0),
            (1920.0, 1080.0),
            1.0,
            (1920, 1080)
        ));
        // A non-finite output scale never passes.
        assert!(!super::physical_one_to_one(
            (1920.0, 1080.0),
            (1920.0, 1080.0),
            f64::NAN,
            (1920, 1080)
        ));
    }

    #[test]
    fn translucent_buffer_and_backdrop_are_not_scanout_eligible() {
        assert!(opaque_candidate(Some(false), false, 100, 0));
        assert!(!opaque_candidate(Some(true), false, 100, 0));
        assert!(!opaque_candidate(None, false, 100, 0));
        assert!(!opaque_candidate(Some(false), false, 99, 0));
        assert!(!opaque_candidate(Some(false), false, 100, 40));
    }

    /// An alpha-capable (ARGB) buffer is opaque for scanout only when its `wl_surface` opaque region
    /// covers the whole surface. Holes, a partial region, an unknown format or a backdrop keep it out.
    #[test]
    fn opaque_region_covering_the_surface_makes_an_argb_buffer_opaque() {
        use smithay::utils::{Logical, Rectangle};
        let full: Rectangle<i32, Logical> = Rectangle::new((0, 0).into(), (100, 50).into());
        let partial: Rectangle<i32, Logical> = Rectangle::new((0, 0).into(), (100, 49).into());
        let hole: Rectangle<i32, Logical> = Rectangle::new((10, 10).into(), (5, 5).into());
        let covering = RegionAttributes {
            rects: vec![(RectangleKind::Add, full)],
        };
        assert!(region_covers(&covering, 100, 50));
        assert!(!region_covers(&covering, 101, 50));
        let short = RegionAttributes {
            rects: vec![(RectangleKind::Add, partial)],
        };
        assert!(!region_covers(&short, 100, 50));
        let holed = RegionAttributes {
            rects: vec![(RectangleKind::Add, full), (RectangleKind::Subtract, hole)],
        };
        assert!(!region_covers(&holed, 100, 50));
        assert!(opaque_candidate(Some(true), true, 100, 0));
        assert!(!opaque_candidate(Some(true), false, 100, 0));
        assert!(!opaque_candidate(None, true, 100, 0));
        assert!(!opaque_candidate(Some(true), true, 99, 0));
    }

    /// The rejection table has a slot for every reason the paint path can record, and none is dropped.
    #[test]
    fn rejection_table_holds_every_reason() {
        assert_eq!(REJECTION_SLOTS, REJECTION_REASONS.len());
        let mut seen = std::collections::HashSet::new();
        assert!(REJECTION_REASONS.iter().all(|reason| seen.insert(*reason)));
        let before = presentation_stats().scanout_rejected;
        for reason in REJECTION_REASONS {
            note_rejection(reason);
        }
        let after = presentation_stats();
        assert_eq!(
            after.scanout_rejected,
            before + REJECTION_REASONS.len() as u64
        );
        for reason in REJECTION_REASONS {
            assert!(
                after
                    .rejections
                    .iter()
                    .any(|(name, count)| name == reason && *count >= 1),
                "reason {reason} was not counted"
            );
        }
    }

    /// GAMESCOPE-05: VRR follows both the connector capability and the fullscreen eligibility, so
    /// leaving fullscreen returns the output to fixed refresh without waiting for another output.
    #[test]
    fn vrr_transitions_are_capability_and_eligibility_gated() {
        assert!(!vrr_decision(None, true));
        assert!(!vrr_decision(Some(VrrSupport::NotSupported), true));
        assert!(!vrr_decision(Some(VrrSupport::RequiresModeset), true));
        assert!(!vrr_decision(Some(VrrSupport::Supported), false));
        assert!(vrr_decision(Some(VrrSupport::Supported), true));
    }

    /// Every rejection reason is counted exactly once, with a bounded table that cannot grow.
    #[test]
    fn counters_record_eligibility_attempts_and_rejections() {
        let before = presentation_stats();
        note_stats(|stats| stats.scanout_eligible += 1);
        note_stats(|stats| stats.scanout_attempted += 1);
        note_rejection("atomic_test_failed");
        note_rejection("atomic_test_failed");
        note_rejection("plane_not_assigned");
        note_stats(|stats| stats.vrr_eligible += 1);
        note_stats(|stats| stats.vrr_enabled += 1);
        let after = presentation_stats();
        assert_eq!(after.scanout_eligible, before.scanout_eligible + 1);
        assert_eq!(after.scanout_attempted, before.scanout_attempted + 1);
        assert_eq!(after.scanout_rejected, before.scanout_rejected + 3);
        assert_eq!(after.vrr_eligible, before.vrr_eligible + 1);
        assert_eq!(after.vrr_enabled, before.vrr_enabled + 1);
        assert_eq!(
            after
                .rejections
                .iter()
                .find(|(reason, _)| *reason == "atomic_test_failed")
                .map(|(_, count)| *count),
            Some(2)
        );
        assert!(presentation_line(&after).contains("reasons=atomic_test_failed=2"));
    }

    /// Vblank-grid deadlines are anchored on the last present and never schedule a stale future
    /// tick once the interval has already elapsed, so the trailing update still lands.
    #[test]
    fn refresh_deadline_is_anchored_and_due_now_when_overdue() {
        let start = Instant::now();
        let interval = Duration::from_millis(16);
        assert_eq!(
            next_refresh_deadline(start, start + Duration::from_millis(5), interval),
            start + interval
        );
        assert_eq!(
            next_refresh_deadline(start, start + interval, interval),
            start + interval
        );
        assert_eq!(
            next_refresh_deadline(start, start + Duration::from_millis(40), interval),
            start + Duration::from_millis(40)
        );
    }

    /// JAY-07 cursor state: a burst coalesces into one scheduled update, latch and present retire it.
    #[test]
    fn cursor_change_coalesces_until_latch_and_present() {
        assert_eq!(
            note_cursor_change(CursorChange::None),
            CursorChange::Scheduled
        );
        assert_eq!(
            note_cursor_change(CursorChange::Scheduled),
            CursorChange::Scheduled
        );
        assert_eq!(
            latch_cursor_change(CursorChange::Scheduled),
            CursorChange::AwaitingLatch
        );
        assert_eq!(
            note_cursor_change(CursorChange::AwaitingLatch),
            CursorChange::AwaitingLatch
        );
        assert_eq!(
            presented_cursor_change(CursorChange::AwaitingLatch),
            CursorChange::None
        );
        assert_eq!(
            presented_cursor_change(CursorChange::Scheduled),
            CursorChange::Scheduled
        );
    }

    #[test]
    fn only_the_scanout_card_pauses_scanout() {
        let card = makedev(226, 1);
        assert!(pauses_scanout(card, 226, 1));
        assert!(!pauses_scanout(card, 226, 0), "another card");
        assert!(
            !pauses_scanout(card, 13, 64),
            "an evdev node released by libinput"
        );
    }

    /// The named seam invoked by `paint` has an observable effect on the object it sweeps, so the
    /// test can fail on a real regression instead of matching source text.
    #[test]
    fn paint_sweep_helper_runs_its_dead_surface_sweep() {
        struct Swept(usize);
        let mut swept = Swept(0);
        sweep_dead_surface_outputs(|| swept.0 += 1);
        assert_eq!(swept.0, 1);
    }

    /// The `scene_build` decision that selects `paint`'s cursor-only arm must keep that arm away
    /// from the named sweep seam; only the full-rebuild arm calls it (positive test above). The
    /// counter is a behavior seam, so a regression moving the call into the cursor-only arm fails
    /// without source-text matching.
    #[test]
    fn cursor_only_paints_do_not_sweep_but_full_rebuilds_do() {
        fn sweep_when_paint_rebuilds(cached: bool, scene_dirty: bool, sweep: impl FnMut()) {
            if super::scene_build(cached, scene_dirty) == super::SceneBuild::Full {
                sweep_dead_surface_outputs(sweep);
            }
        }

        let mut sweeps = 0;
        sweep_when_paint_rebuilds(true, false, || sweeps += 1);
        assert_eq!(sweeps, 0, "reused scene must not walk dead surface tags");
        sweep_when_paint_rebuilds(true, true, || sweeps += 1);
        assert_eq!(sweeps, 1, "the next full rebuild sweeps once");
    }

    /// A paused or inactive gate must release queued imports once; an open gate must leave them to
    /// `settle_pending` on the next real paint.
    #[test]
    fn closed_gate_releases_pending_imports_but_open_gate_does_not() {
        let mut failed = 0;
        assert!(super::release_pending_when_gated(
            Some("session-paused"),
            || failed += 1
        ));
        assert!(!super::release_pending_when_gated(None, || failed += 1));
        assert_eq!(failed, 1);
    }

    /// Cursor state machine and the vblank-grid deadline are wired into production scheduling.
    #[cfg(feature = "drm")]
    #[test]
    fn cursor_scheduling_helpers_are_live_in_the_drm_path() {
        let now = Instant::now();
        let interval = Duration::from_millis(16);
        assert_eq!(
            next_refresh_deadline(now, now + interval, interval),
            now + interval
        );
        let change = latch_cursor_change(note_cursor_change(CursorChange::None));
        assert_eq!(change, CursorChange::AwaitingLatch);
        assert_eq!(presented_cursor_change(change), CursorChange::None);
    }

    /// A late reschedule never moves the target vblank out, and the render-time journal only ever
    /// tightens the fixed fence budget within its bounds.
    #[test]
    fn late_reschedule_and_bounded_sync_wait() {
        let target = Instant::now() + Duration::from_millis(10);
        let late = target + Duration::from_millis(5);
        assert_eq!(present_not_before(Some(target), late), target);
        let (decision, kept) = plan_frame_not_before(false, true, false, false, Some(target), late);
        assert_eq!(decision, FrameDecision::Draw);
        assert_eq!(kept, Some(target));
        let (owed, kept) = retry_owed_not_before(true, false, 0, false, Some(target), late);
        assert!(owed);
        assert_eq!(kept, Some(target));
        assert_eq!(sync_wait_budget(None), SYNC_WAIT_BUDGET);
        let mut journal = RenderTimeJournal::default();
        journal.add(Duration::from_millis(5));
        let budget = sync_wait_budget(journal.estimate(Duration::from_millis(16), false));
        assert!(budget >= Duration::from_millis(2) && budget <= SYNC_WAIT_BUDGET);
        assert_eq!(
            sync_wait_decision_with_budget(true, budget.as_millis(), budget.as_millis()),
            SyncWait::Defer
        );
    }

    /// Idle/Deferred passes keep the earlier target; once the frame is owed, the shared retry
    /// timer follows the earliest owed target instead of a stale past deadline.
    #[test]
    fn idle_keeps_target_and_owed_retry_uses_earliest_future_target() {
        let now = Instant::now();
        let target = now + Duration::from_millis(12);
        assert_eq!(
            planned_target(FrameDecision::Idle, Some(target), Some(now)),
            Some(target)
        );
        assert_eq!(
            planned_target(FrameDecision::Draw, Some(now), Some(target)),
            Some(target)
        );
        let later = target + Duration::from_millis(8);
        assert_eq!(
            retry_delay_from([later, target], now, FRAME_RETRY),
            Duration::from_millis(12).clamp(Duration::from_millis(1), FRAME_RETRY)
        );
        assert_eq!(retry_delay_from([], now, FRAME_RETRY), FRAME_RETRY);
    }

    /// Clock-driven retries: 60 Hz, first flip at 16.67 ms. The render start always lands before
    /// the vblank it targets, and a missing flip keeps the fallback.
    mod frame_clock_retry {
        use super::*;
        use crate::drm::frame_clock::{FrameClock, Mode};
        use crate::drm::{clock_retry_delay, saturating_ns};
        use std::time::Instant;

        const VBLANK_NS: u64 = 16_666_666;
        const BUDGET: Duration = Duration::from_millis(4);

        fn clock_with_flip() -> FrameClock {
            let mut clock = FrameClock::new(Mode::Fixed {
                refresh_mhz: 60_000,
            });
            clock.on_flip(1, VBLANK_NS);
            clock
        }

        #[test]
        fn no_flip_seen_falls_back() {
            let clock = FrameClock::new(Mode::Fixed {
                refresh_mhz: 60_000,
            });
            assert_eq!(clock_retry_delay(&clock, 20_000_000, BUDGET, BUDGET), None);
        }

        #[test]
        fn retry_starts_render_before_next_vblank() {
            let clock = clock_with_flip();
            let now_ns = 20_000_000;
            let delay = clock_retry_delay(&clock, now_ns, BUDGET, BUDGET).unwrap();
            let next = clock.next_vblank(now_ns).unwrap();
            assert!(delay > Duration::ZERO);
            assert!(now_ns + saturating_ns(delay) < next);
            // Render budget (clamped plus safety) reserved before the vblank: 4 ms + 4 ms.
            let reserved = next - (now_ns + saturating_ns(delay));
            assert!(reserved >= saturating_ns(BUDGET));
        }

        #[test]
        fn late_render_moves_to_following_vblank() {
            let clock = clock_with_flip();
            // 0.33 ms before the vblank at 33.33 ms: 8 ms (budget plus safety) cannot be met, so the
            // render start moves to the vblank at 50.0 ms: start at 42.0 ms, after the missed one.
            let now_ns = 33_000_000;
            let delay = clock_retry_delay(&clock, now_ns, BUDGET, BUDGET).unwrap();
            let start = now_ns + saturating_ns(delay);
            assert!(start > 33_333_332);
            assert!(start < 49_999_998);
            assert_eq!(start, 41_999_998);
        }

        #[test]
        fn mode_change_drops_phase_back_to_fallback() {
            let mut clock = clock_with_flip();
            clock.set_mode(Mode::Fixed {
                refresh_mhz: 144_000,
            });
            assert_eq!(clock_retry_delay(&clock, 20_000_000, BUDGET, BUDGET), None);
        }

        #[test]
        fn retry_cap_allows_one_vblank_interval() {
            // A 60 Hz clock retry at 16.67 ms is not clipped to the 16 ms fallback.
            let delay = retry_delay_from(
                [Instant::now() + Duration::from_micros(16_500)],
                Instant::now(),
                Duration::from_nanos(VBLANK_NS),
            );
            assert!(delay >= Duration::from_millis(15));
        }
    }
}

#[cfg(test)]
mod input_retry_tests {
    use super::{
        FRAME_RETRY, FrameDecision, INPUT_RETRY_ATTEMPTS, MAX_RETRIES, allow_drm_rebuild,
        input_retry_delay, plan_frame_not_before, quiesce_drm_error, retry_delay_from,
        retry_owed_not_before, timer_generation_matches,
    };
    use std::time::{Duration, Instant};

    /// Failures before the first assignment are not a delay: the first try is immediate in `start_input`.
    #[test]
    fn no_delay_without_a_failure() {
        assert_eq!(input_retry_delay(0), None);
    }

    /// The backoff doubles from 250 ms and stays inside the budget, so a flaky seat recovers within a
    /// few seconds and a dead one stops retrying instead of looping forever.
    #[test]
    fn backoff_doubles_then_stops_at_the_budget() {
        let delays: Vec<Duration> = (1..=INPUT_RETRY_ATTEMPTS)
            .map(|failure| input_retry_delay(failure).expect("inside the budget"))
            .collect();
        assert_eq!(
            delays,
            [250, 500, 1000, 2000, 4000]
                .map(Duration::from_millis)
                .to_vec()
        );
        assert_eq!(input_retry_delay(INPUT_RETRY_ATTEMPTS + 1), None);
        assert_eq!(input_retry_delay(u32::MAX), None);
    }

    /// Each distinct error starts a new epoch and gets one bounded rebuild; repeated errors in that
    /// epoch are silent and a second activation without a new error gets no second attempt.
    #[test]
    fn error_quiesces_once_per_epoch_then_allows_rebuild() {
        let mut quiesced = false;
        let mut epoch = 0u64;
        let mut attempted = None;
        assert!(quiesce_drm_error(&mut quiesced, &mut epoch, &mut attempted));
        assert_eq!(epoch, 1);
        assert_eq!(attempted, None);
        assert!(!quiesce_drm_error(
            &mut quiesced,
            &mut epoch,
            &mut attempted
        ));
        assert!(allow_drm_rebuild(&mut quiesced, &mut epoch, &mut attempted));
        assert_eq!(attempted, Some(1));
        assert!(!allow_drm_rebuild(
            &mut quiesced,
            &mut epoch,
            &mut attempted
        ));
        // A later error in the same epoch starts epoch 2 and frees the consumed marker.
        assert!(quiesce_drm_error(&mut quiesced, &mut epoch, &mut attempted));
        assert_eq!(epoch, 2);
        assert_eq!(attempted, None);
        assert!(!quiesce_drm_error(
            &mut quiesced,
            &mut epoch,
            &mut attempted
        ));
        assert!(allow_drm_rebuild(&mut quiesced, &mut epoch, &mut attempted));
        assert_eq!(attempted, Some(2));
    }

    /// A stale watchdog fires on a reused CRTC but must not forget the current surface's live token.
    #[test]
    fn stale_timer_does_not_clear_current_token() {
        let current_token = Some(42u64);
        assert!(!timer_generation_matches((4, 1), 4, 2));
        let after = if timer_generation_matches((4, 1), 4, 2) {
            None
        } else {
            current_token
        };
        assert_eq!(after, Some(42));
    }

    /// The retry budget belongs to one output: exhausting it escalates there while the other output
    /// keeps a full budget and its own deadline.
    #[test]
    fn retry_escalation_after_three_failures_does_not_touch_other_output() {
        let now = Instant::now();
        let target = now + Duration::from_millis(5);
        let mut attempts = [0u32; 2];
        let mut escalated = [false; 2];
        for _ in 0..=MAX_RETRIES {
            let (owed, kept) = retry_owed_not_before(true, false, 1, false, Some(target), now);
            assert!(owed);
            let (decision, _) = plan_frame_not_before(false, true, false, false, Some(target), now);
            assert_eq!(decision, FrameDecision::Draw);
            assert!(retry_delay_from([kept.unwrap()], now, FRAME_RETRY) <= FRAME_RETRY);
            if attempts[0] >= MAX_RETRIES {
                escalated[0] = true;
            } else {
                attempts[0] += 1;
            }
        }
        assert_eq!(attempts[0], MAX_RETRIES);
        assert!(escalated[0]);
        assert_eq!(attempts[1], 0);
        assert!(!escalated[1]);
        let (owed, kept) = retry_owed_not_before(true, false, 1, false, None, now);
        assert!(owed);
        let (decision, _) = plan_frame_not_before(false, true, false, false, None, now);
        assert_eq!(decision, FrameDecision::Draw);
        assert!(retry_delay_from([kept.unwrap()], now, FRAME_RETRY) <= FRAME_RETRY);
        assert!(attempts[1] < MAX_RETRIES);
    }
}

#[cfg(test)]
mod scene_skip_dirty_tests {
    use super::scene_skip_may_clear_dirty;

    #[test]
    fn all_clear_may_clear_dirty() {
        assert!(scene_skip_may_clear_dirty(false, 0, false));
    }

    #[test]
    fn needs_retry_blocks_clearing() {
        assert!(!scene_skip_may_clear_dirty(true, 0, false));
    }

    #[test]
    fn sync_wait_blocks_clearing() {
        assert!(!scene_skip_may_clear_dirty(false, 1, false));
        assert!(!scene_skip_may_clear_dirty(false, u128::MAX, false));
    }

    #[test]
    fn watched_fence_blocks_clearing() {
        assert!(!scene_skip_may_clear_dirty(false, 0, true));
    }

    #[test]
    fn any_combination_blocks_clearing() {
        assert!(!scene_skip_may_clear_dirty(true, 5, false));
        assert!(!scene_skip_may_clear_dirty(true, 0, true));
        assert!(!scene_skip_may_clear_dirty(false, 5, true));
        assert!(!scene_skip_may_clear_dirty(true, 5, true));
    }
}

#[cfg(test)]
mod dpms_wake_tests {
    use super::{awake_mask, needs_answer_list};

    #[test]
    fn a_full_mirror_answers_everything_only_while_every_output_is_awake() {
        assert!(
            !needs_answer_list(false, &[false, false]),
            "all awake: answer None, as before"
        );
        assert!(
            needs_answer_list(false, &[false, true]),
            "a sleeping output needs an awake-only answer"
        );
        assert!(
            needs_answer_list(true, &[false]),
            "a scoped pass always names its outputs"
        );
        assert!(
            needs_answer_list(false, &[true, true]),
            "all asleep answers nothing"
        );
    }

    #[test]
    fn full_scene_wakes_skip_dark_outputs() {
        assert_eq!(awake_mask(&[false, true, false]), vec![true, false, true]);
        assert_eq!(awake_mask(&[]), Vec::<bool>::new());
    }

    #[test]
    fn a_copy_for_a_dark_output_does_not_force_a_full_paint() {
        use super::{DirtyScope, dirty_scope};
        // Arguments: redraw, scene_dirty, cached, pending. A clean cached repaint with no pending
        // debt is a cursor repaint.
        assert_eq!(dirty_scope(true, false, true, false), DirtyScope::Cursor);
        assert_eq!(dirty_scope(true, false, true, true), DirtyScope::Full);
        assert_eq!(dirty_scope(false, false, true, false), DirtyScope::Idle);
    }

    #[test]
    fn copies_for_dark_outputs_are_split_out_in_order() {
        use super::split_copies_by_power;
        let pending = vec![("a", 1), ("b", 2), ("a", 3)];
        let (servable, dark) = split_copies_by_power(pending, |copy| copy.0, |name| name == "b");
        assert_eq!(servable, vec![("a", 1), ("a", 3)]);
        assert_eq!(dark, vec![("b", 2)]);
        let (servable, dark) = split_copies_by_power(vec![("a", 1)], |copy| copy.0, |_| false);
        assert_eq!(servable, vec![("a", 1)]);
        assert_eq!(dark, Vec::new());
    }
}

#[cfg(test)]
mod presentation_log_tests {
    use super::{PresentationStats, presentation_worth_logging};

    #[test]
    fn a_plain_flip_does_not_log_but_a_new_rejection_reason_does() {
        let before = PresentationStats::EMPTY;
        let mut flipped = before;
        flipped.frames_composited += 1;
        assert!(!presentation_worth_logging(&before, &flipped));
        let mut rejected = flipped;
        rejected.scanout_rejected += 1;
        rejected.rejections[0] = ("not_fullscreen", 1);
        assert!(presentation_worth_logging(&flipped, &rejected));
    }

    #[test]
    fn a_repeated_steady_rejection_reason_stays_silent() {
        // Every desktop frame is `not_fullscreen`: 133k identical lines in one session before this gate.
        let mut before = PresentationStats::EMPTY;
        before.scanout_rejected = 5;
        before.rejections[0] = ("not_fullscreen", 5);
        let mut after = before;
        after.scanout_rejected += 1;
        after.rejections[0].1 += 1;
        assert!(!presentation_worth_logging(&before, &after));
    }

    #[test]
    fn steady_direct_scanout_frames_stay_silent() {
        // A fullscreen game frame bumps eligible, attempted, succeeded and direct-presented each time.
        let before = PresentationStats::EMPTY;
        let mut after = before;
        after.scanout_eligible += 1;
        after.scanout_attempted += 1;
        after.scanout_succeeded += 1;
        after.frames_directly_presented += 1;
        assert!(!presentation_worth_logging(&before, &after));
        // A real transition still logs, and the line carries the per-frame counts.
        let mut entered = after;
        entered.scanout_enters += 1;
        assert!(presentation_worth_logging(&after, &entered));
    }
}

#[cfg(test)]
mod vrr_retry_tests {
    use super::VrrRetry;

    #[test]
    fn failed_probe_waits_then_retries_with_doubling_pause() {
        let mut retry = VrrRetry::default();
        assert!(retry.probe_due(), "first probe runs at once");
        retry.probe_failed();
        assert!(!retry.probe_due(), "first failure pauses two passes");
        assert!(!retry.probe_due(), "first failure pauses two passes");
        assert!(retry.probe_due(), "then the probe is retried");
        retry.probe_failed();
        let skipped = (0..4).filter(|_| !retry.probe_due()).count();
        assert_eq!(skipped, 4, "second failure pauses four passes");
    }

    #[test]
    fn pause_is_capped_and_success_clears_it() {
        let mut retry = VrrRetry::default();
        for _ in 0..40 {
            retry.probe_failed();
        }
        assert_eq!(retry.probe_pause, super::VRR_PROBE_MAX_PAUSE);
        retry.probe_succeeded();
        assert_eq!(retry, VrrRetry::default());
        assert!(retry.probe_due());
    }

    #[test]
    fn toggle_failure_is_reported_once_per_output() {
        let mut retry = VrrRetry::default();
        assert!(retry.first_toggle_failure());
        assert!(!retry.first_toggle_failure());
        assert!(!retry.first_toggle_failure());
        let mut other = VrrRetry::default();
        assert!(
            other.first_toggle_failure(),
            "a second output logs its own failure"
        );
    }
}

#[cfg(test)]
mod scanout_enter_frames_tests {
    use super::*;

    #[test]
    fn unset_or_garbage_keeps_the_default() {
        assert_eq!(parse_scanout_enter_frames(None), 8);
        assert_eq!(parse_scanout_enter_frames(Some("")), 8);
        assert_eq!(parse_scanout_enter_frames(Some("fast")), 8);
        assert_eq!(parse_scanout_enter_frames(Some("2.5")), 8);
    }

    #[test]
    fn valid_values_are_used_with_whitespace_trimmed() {
        assert_eq!(parse_scanout_enter_frames(Some("2")), 2);
        assert_eq!(parse_scanout_enter_frames(Some(" 16 ")), 16);
        assert_eq!(parse_scanout_enter_frames(Some("1")), 1);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        assert_eq!(parse_scanout_enter_frames(Some("0")), 1);
        assert_eq!(parse_scanout_enter_frames(Some("-5")), 1);
        assert_eq!(parse_scanout_enter_frames(Some("17")), 16);
        assert_eq!(parse_scanout_enter_frames(Some("99999999999999999999")), 16);
    }
}

#[cfg(test)]
mod scanout_hysteresis_tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn enter(state: &mut ScanoutHysteresis, base: Instant) {
        for frame in 0..SCANOUT_ENTER_FRAMES {
            state.update(None, at(base, u64::from(frame)));
        }
        assert!(state.held());
    }

    #[test]
    fn starts_out_of_scanout_and_needs_consecutive_eligible_frames() {
        let base = Instant::now();
        let mut state = ScanoutHysteresis::default();
        for frame in 0..SCANOUT_ENTER_FRAMES - 1 {
            assert!(!state.update(None, at(base, u64::from(frame))));
        }
        // An ineligible frame restarts the count.
        assert!(!state.update(Some("translucent"), at(base, 100)));
        for frame in 0..SCANOUT_ENTER_FRAMES - 1 {
            assert!(!state.update(None, at(base, 200 + u64::from(frame))));
        }
        assert!(state.update(None, at(base, 300)));
    }

    #[test]
    fn ineligible_frame_leaves_scanout_at_once() {
        let base = Instant::now();
        let mut state = ScanoutHysteresis::default();
        enter(&mut state, base);
        // Any ineligibility composites on the same frame: no hold window.
        assert!(!state.update(Some("translucent"), at(base, 1_000)));
        assert!(!state.held());
    }

    #[test]
    fn re_entry_needs_consecutive_eligible_frames_again() {
        let base = Instant::now();
        let mut state = ScanoutHysteresis::default();
        enter(&mut state, base);
        assert!(!state.update(Some("translucent"), at(base, 1_000)));
        for frame in 0..SCANOUT_ENTER_FRAMES - 1 {
            assert!(!state.update(None, at(base, 2_000 + u64::from(frame))));
        }
        assert!(state.update(None, at(base, 2_100)));
        assert!(state.held());
    }

    #[test]
    fn exit_records_reason_and_held_frames_then_resets_the_count() {
        let base = Instant::now();
        let mut state = ScanoutHysteresis::default();
        enter(&mut state, base);
        assert_eq!(state.held_frames, 1);
        state.update(None, at(base, 1_000));
        state.update(None, at(base, 1_001));
        assert_eq!(state.held_frames, 3);
        assert!(!state.update(Some("occluded"), at(base, 1_002)));
        assert_eq!(state.last_exit, "occluded");
        assert_eq!(state.held_frames, 0);
        // A refused frame leaves through the same path and keeps the reason it was given.
        enter(&mut state, at(base, 2_000));
        state.refuse("plane_not_assigned");
        assert_eq!(state.last_exit, "plane_not_assigned");
        assert!(!state.held());
    }

    #[test]
    fn transition_mirror_counts_enters_and_exits_process_wide() {
        let base = Instant::now();
        let mut state = ScanoutHysteresis::default();
        for frame in 0..SCANOUT_ENTER_FRAMES {
            let before = state;
            state.update(None, at(base, u64::from(frame)));
            record_scanout_transition(&before, &state);
        }
        let mid = presentation_stats();
        assert_eq!(mid.scanout_enters, 1);
        assert_eq!(mid.scanout_exits, 0);
        for _ in 0..3 {
            let before = state;
            state.update(None, base);
            record_scanout_transition(&before, &state);
        }
        let before = state;
        state.update(Some("screencopy_pending"), base);
        record_scanout_transition(&before, &state);
        let stats = presentation_stats();
        assert_eq!(stats.scanout_enters, 1);
        assert_eq!(stats.scanout_exits, 1);
        assert_eq!(stats.last_scanout_exit, "screencopy_pending");
        assert_eq!(stats.last_exit_held_frames, 4);
        // A frame that leaves the state unchanged counts nothing.
        let before = state;
        state.update(Some("occluded"), base);
        record_scanout_transition(&before, &state);
        assert_eq!(presentation_stats().scanout_exits, 1);
    }
}

#[cfg(test)]
mod frame_flag_tests {
    use super::*;
    use crate::cursor::CursorPath;

    #[test]
    fn hardware_allows_the_cursor_plane_and_software_does_not() {
        let hardware = frame_flags(CursorPath::Hardware, true, false);
        assert!(hardware.contains(FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT));
        assert!(hardware.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
        assert!(!hardware.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
        let software = frame_flags(CursorPath::Software, true, false);
        assert!(!software.contains(FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT));
        assert!(software.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
        assert!(!software.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
    }

    #[test]
    fn ineligible_frames_keep_compositing_and_the_hardware_cursor() {
        let flags = frame_flags(CursorPath::Hardware, false, false);
        assert!(!flags.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
        assert!(!flags.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
        assert!(flags.contains(FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT));
    }

    /// Direct scanout drops the overlay fallback (one fewer KMS `TEST_ONLY` per frame), while the
    /// unspecialized default still carries it: only the fullscreen fast path is gated.
    #[test]
    fn fullscreen_scanout_drops_the_overlay_plane_fallback() {
        assert!(FrameFlags::DEFAULT.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
        for path in [CursorPath::Hardware, CursorPath::Software] {
            let flags = frame_flags(path, true, false);
            assert!(!flags.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
            assert!(flags.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
        }
    }

    /// Overlay scanout is granted only when the frame is a scanout frame AND was requested. A request
    /// on a composited frame, or a scanout frame without a request, keeps the overlay bit cleared.
    #[test]
    fn overlay_bit_needs_scanout_and_an_explicit_request() {
        for path in [CursorPath::Hardware, CursorPath::Software] {
            let granted = frame_flags(path, true, true);
            assert!(granted.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
            assert!(granted.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
            let composited = frame_flags(path, false, true);
            assert!(!composited.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
            assert!(!composited.contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT));
            let not_requested = frame_flags(path, true, false);
            assert!(!not_requested.contains(FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT));
        }
    }
}

#[cfg(test)]
mod escalation_tests {
    use super::*;

    #[test]
    fn first_exhaustion_resets_the_device_and_later_ones_respend_the_budget() {
        assert_eq!(escalation(false, None), Escalation::ResetDevice);
        assert_eq!(escalation(true, None), Escalation::RespendBudget);
    }

    #[test]
    fn a_new_generation_after_pause_does_not_reset_again_within_the_cooldown() {
        // Resume starts a new generation; the device was reset moments ago, so no second blanking.
        assert_eq!(
            escalation(false, Some(Duration::from_secs(5))),
            Escalation::RespendBudget
        );
        assert_eq!(
            escalation(
                false,
                Some(
                    DEVICE_RESET_COOLDOWN
                        .checked_sub(Duration::from_millis(1))
                        .expect("cooldown exceeds one millisecond"),
                )
            ),
            Escalation::RespendBudget
        );
    }

    #[test]
    fn escalated_output_is_rewoken_on_the_paced_retry_and_spends_budget() {
        let now = Instant::now();
        let (at, crtc, generation, spends_budget) = escalated_retry_wake(now, 35, 7, FRAME_RETRY);
        assert_eq!(at, now + FRAME_RETRY);
        assert_eq!((crtc, generation), (35, 7));
        assert!(
            spends_budget,
            "a persistent failure must keep escalating, not stall"
        );
    }

    #[test]
    fn escalated_wake_follows_the_output_vblank_not_a_fixed_16ms() {
        let now = Instant::now();
        let vblank_240 = Duration::from_nanos(4_166_667);
        let (at, ..) = escalated_retry_wake(now, 35, 7, vblank_240);
        assert_eq!(at, now + vblank_240);
    }

    #[test]
    fn a_reset_is_allowed_again_once_the_cooldown_has_passed() {
        assert_eq!(
            escalation(false, Some(DEVICE_RESET_COOLDOWN)),
            Escalation::ResetDevice
        );
        assert_eq!(
            escalation(false, Some(Duration::from_secs(3600))),
            Escalation::ResetDevice
        );
    }

    #[test]
    fn the_same_generation_never_resets_twice_even_after_the_cooldown() {
        assert_eq!(
            escalation(true, Some(Duration::from_secs(3600))),
            Escalation::RespendBudget
        );
    }

    #[test]
    fn hung_fence_guard_is_a_long_bound_so_slow_fences_stay_asynchronous() {
        // A short guard cancels a slow-but-live fence and re-renders behind a blocking wait.
        assert!(HUNG_FENCE_GUARD >= Duration::from_secs(1));
    }
}

#[cfg(test)]
mod sampler_walk_order_tests {
    use super::sampler_reaches;
    use crate::render::{SamplerOwner, SceneSampler};
    use smithay::utils::{Physical, Rectangle};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// A popup tile sampler at `element` (cursor-relative) covering a 100x100 area at the origin.
    fn tile(element: Option<usize>) -> SceneSampler {
        SceneSampler {
            owner: SamplerOwner::Popup(0),
            element,
            rect: rect(0, 0, 100, 100),
        }
    }

    #[test]
    fn a_tile_in_front_of_a_window_client_reaches_the_window_pixels() {
        // Element 2 is before the window's client run (10..20): the tile blurs the window beneath it.
        let window = 10..20;
        assert!(sampler_reaches(
            &tile(Some(2)),
            0,
            Some(&window),
            rect(50, 50, 10, 10)
        ));
    }

    #[test]
    fn a_tile_painted_behind_the_window_client_reads_none_of_its_pixels() {
        let window = 10..20;
        assert!(!sampler_reaches(
            &tile(Some(25)),
            0,
            Some(&window),
            rect(50, 50, 10, 10)
        ));
    }

    #[test]
    fn the_cursor_slice_length_shifts_the_relative_tile_index() {
        // Cursor 3: relative 2 is absolute 5 (before the run 4..8, so it reaches); relative 6 is absolute 9 (after it).
        let window = 4..8;
        assert!(sampler_reaches(
            &tile(Some(2)),
            3,
            Some(&window),
            rect(50, 50, 10, 10)
        ));
        assert!(!sampler_reaches(
            &tile(Some(6)),
            3,
            Some(&window),
            rect(50, 50, 10, 10)
        ));
    }

    #[test]
    fn a_tile_outside_the_changed_rect_never_reaches_it() {
        let window = 10..20;
        assert!(!sampler_reaches(
            &tile(Some(2)),
            0,
            Some(&window),
            rect(200, 200, 5, 5)
        ));
    }

    #[test]
    fn without_a_run_or_an_element_index_only_the_rect_decides() {
        let overlapping = rect(50, 50, 10, 10);
        let window = 10..20;
        assert!(sampler_reaches(&tile(Some(25)), 0, None, overlapping));
        assert!(sampler_reaches(&tile(None), 0, Some(&window), overlapping));
    }
}
