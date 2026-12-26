//! Dock backdrop: the scene beneath a translucent strut surface (the Dock), blurred and cached.
//!
//! A translucent Dock blends over whatever lies beneath it, windows included. For each Dock the
//! compositor renders the scene elements below the Dock's rect into a Dock-sized target, reduces
//! and blurs that image, and places it beneath the Dock surface. The result is cached under a
//! [`BackdropKey`]. A recapture runs only when the rect, the material, the scale, the corner radius
//! or the scene stamp changes; the stamp is the physical rect and commit counter of each element
//! beneath the Dock that overlaps it, so a window moving, resizing, restacking or committing under
//! the Dock is a change and nothing else is. A static scene costs one allocation-free cheap stamp
//! comparison per frame, read from surface state before any element is built: no element build,
//! render, readback or blur. When the cheap stamp has no source (window chrome, a fitted client)
//! the element stamp remains the authority. Opaque material captures nothing.

use super::backdrop::{
    BlurOutcome, ReadbackState, ReducedReadback, capture_retry_wait, defer_stalled_capture,
    issue_reduced_gpu, read_back_reduced, schedule_fence_poll, start_blur,
};
use super::backing_element::RoundedMemoryElement;
use super::*;
use crate::state::Grab;
use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
use smithay::backend::renderer::utils::{
    DamageSnapshot, RendererSurfaceStateUserData, SurfaceView,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Buffer, Point, Scale, Size, Transform};
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Instant;

thread_local! {
    static RELOCATED: RefCell<Vec<RelocateRenderElement<Elem>>> = const { RefCell::new(Vec::new()) };
    static UNMANAGED_POSITIONS: RefCell<HashMap<usize, usize>> = RefCell::new(HashMap::new());
    static MANAGED_POSITIONS: RefCell<HashMap<WindowId, usize>> = RefCell::new(HashMap::new());
    /// Cheap scene stamp, refilled per site and reused so a steady frame allocates nothing.
    static CHEAP_STAMP: RefCell<Vec<CheapProbe>> = const { RefCell::new(Vec::new()) };
    /// Pooled front-to-back scene order for one refresh. Taken out while in use (a nested refresh
    /// finds it empty and allocates its own) and cleared on both take and give, so a resize or
    /// restack is always seen from a freshly walked order, never a stale one.
    static SCENE_ORDER: RefCell<Vec<crate::scene::SceneItem>> = const { RefCell::new(Vec::new()) };
    /// Dock capture damage tracker, kept across captures and rebuilt when the target size changes.
    /// Each capture renders at age 0, so no damage state carries over; only its buffers are reused.
    static DOCK_TRACKER: RefCell<Option<(TrackerKey, OutputDamageTracker)>> =
        const { RefCell::new(None) };
}

/// Reuse key of an output damage tracker: the mode size, scale and transform it was built for.
/// Equal keys mean the cached tracker still describes the output; any change rebuilds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TrackerKey {
    size: (i32, i32),
    /// Fractional scale as its IEEE bits, so the key stays `PartialEq` without float compares.
    scale: u64,
    transform: Transform,
}

/// Builds the reuse key for an output's mode size, fractional scale and transform.
pub(super) fn tracker_key(size: (i32, i32), scale: f64, transform: Transform) -> TrackerKey {
    TrackerKey {
        size,
        scale: scale.to_bits(),
        transform,
    }
}

/// Whether a cached buffer or tracker built for `have` serves a request for `want`. Sizes are
/// compared exactly: a buffer of a different texel size has a different byte length.
pub(super) fn same_size<T: PartialEq>(have: T, want: T) -> bool {
    have == want
}

const MAX_POSITION_CAPACITY: usize = 256;

/// Dock `opacity` and `blur` percents, as the shared settings resolve them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DockMaterial {
    pub(crate) opacity: u8,
    pub(crate) blur: u8,
}

impl DockMaterial {
    /// Opaque material hides whatever lies beneath, so it captures nothing. Same rule as the X11
    /// `backdrop_needed`: translucent or blurred material needs the scene.
    pub(crate) fn needs_backdrop(self) -> bool {
        self.opacity < 100 || self.blur > 0
    }
}

/// A rect as `(x, y, w, h)`, logical for a Dock site and physical inside a capture.
pub(super) type RectKey = (i32, i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum BackdropSite {
    Dock(RectKey),
    Window(WindowId),
}

pub(super) fn window_needs_backdrop(
    visible: bool,
    covered: bool,
    material: DockMaterial,
    flat: bool,
) -> bool {
    visible && !covered && material.needs_backdrop() && !flat
}

/// What a scene item above a window can contribute to covering it, judged from its bounds alone.
#[derive(Clone, Copy)]
pub(super) enum OccluderBound {
    /// Paints nothing this frame, so it can never cover anything.
    Nothing,
    /// Paints only inside this physical rect.
    Within(Rectangle<i32, Physical>),
    /// No cheap bound is known, so it may cover anything.
    Unknown,
}

/// Whether any of `bounds` may cover `client`. Only a `Nothing` item or a `Within` rect that misses
/// `client` is proven harmless; one `Unknown` keeps the exact scene build.
pub(super) fn may_occlude(
    bounds: impl IntoIterator<Item = OccluderBound>,
    client: Rectangle<i32, Physical>,
) -> bool {
    bounds.into_iter().any(|bound| match bound {
        OccluderBound::Nothing => false,
        OccluderBound::Within(rect) => rect.overlaps(client),
        OccluderBound::Unknown => true,
    })
}

/// The occluder bound of one scene item above a managed window. A managed window's elements all sit
/// inside its frame (titlebar and outline included), so the frame is a safe bound. Layer surfaces,
/// popups and unmanaged surfaces have no cheap bound here and stay `Unknown`.
fn occluder_bound(state: &State, item: &crate::scene::SceneItem, scale: f64) -> OccluderBound {
    match item {
        crate::scene::SceneItem::Managed(id) => match state.model.get(*id) {
            Some(managed) => OccluderBound::Within(client_backdrop_rect(managed.frame(), scale)),
            None => OccluderBound::Nothing,
        },
        _ => OccluderBound::Unknown,
    }
}

/// Locked sessions and flat material drop cached captures instead of reading the scene beneath docks.
fn dock_backdrop_blocked(session_locked: bool, flat: bool) -> bool {
    session_locked || flat
}

/// Everything a cached Dock backdrop was built from. Equal keys mean the cached pixels are current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BackdropKey {
    pub(super) site: BackdropSite,
    pub(super) rect: RectKey,
    /// Dock corner radius in device pixels, as published by the Dock.
    pub(super) radius: u32,
    pub(super) window_radii: [u8; 4],
    /// Output scale in thousandths, so a scale change recaptures at the new resolution.
    pub(super) scale_milli: u32,
    pub(super) material: DockMaterial,
    /// Scene generation: the physical rect and commit counter of each element beneath the Dock that
    /// overlaps it, front to back.
    pub(super) scene: Vec<(RectKey, CommitCounter)>,
}

/// A cached site backdrop: the key it was captured under and the rendered buffer.
pub(super) struct DockBacking {
    pub(super) key: BackdropKey,
    /// Cheap stamp the cached pixels were built under, read from surface state without building
    /// elements. `None` when the scene beneath had no cheap source, so only [`BackdropKey`] decides.
    pub(super) cheap: Option<Vec<CheapEntry>>,
    pub(super) buffer: MemoryRenderBuffer,
    /// Pixel size of `buffer`, the reduced capture the GPU upscales.
    pub(super) reduced: (usize, usize),
    pub(super) captured_at: Instant,
    /// Consecutive frames this capture was reused while its window moved.
    pub(super) reused: std::cell::Cell<u8>,
    /// Wall time the capture took; a content-only refresh waits a multiple of it (see `refresh_due`).
    pub(super) cost: std::time::Duration,
}

/// Dock material from the committed settings, packed as `opacity << 8 | blur`. The default is
/// opaque, so nothing is captured before the first settings sync.
static DOCK_MATERIAL: AtomicU16 = AtomicU16::new(100 << 8);

/// Records the Dock material. Returns whether it changed, so the caller requests a redraw.
pub(crate) fn set_dock_material(material: DockMaterial) -> bool {
    let packed = (u16::from(material.opacity) << 8) | u16::from(material.blur);
    DOCK_MATERIAL.swap(packed, Ordering::Relaxed) != packed
}

fn current_dock_material() -> DockMaterial {
    let packed = DOCK_MATERIAL.load(Ordering::Relaxed);
    DockMaterial {
        opacity: (packed >> 8) as u8,
        blur: (packed & 0xff) as u8,
    }
}

/// Refresh policy. A recapture is needed unless the cached backdrop was built under exactly the
/// key that is wanted now. Opaque material never reaches this check: the caller drops the cache.
pub(super) fn needs_capture(wanted: &BackdropKey, cached: Option<&BackdropKey>) -> bool {
    cached != Some(wanted)
}

/// A moving window reuses its capture for up to 50 ms, or for `MAX_STALE_FRAMES` consecutive frames
/// when frames are slower than that (software GL, loaded GPU), so the saving holds at any frame rate.
const MAX_STALE_FRAMES: u8 = 2;

fn reuse_while_moving(cached: &DockBacking, wanted: &BackdropKey, now: Instant) -> bool {
    let key = &cached.key;
    key.site == wanted.site
        && matches!(key.site, BackdropSite::Window(_))
        && key.rect.2 == wanted.rect.2
        && key.rect.3 == wanted.rect.3
        && (key.rect.0 != wanted.rect.0 || key.rect.1 != wanted.rect.1)
        && key.radius == wanted.radius
        && key.window_radii == wanted.window_radii
        && key.scale_milli == wanted.scale_milli
        && key.material == wanted.material
        && (now.saturating_duration_since(cached.captured_at)
            < std::time::Duration::from_millis(50)
            || cached.reused.get() < MAX_STALE_FRAMES)
}

/// An interactive resize changes the window rect every motion, so the exact-key and move-reuse
/// paths both miss and a full render, readback and blur would run on each paced paint. The cached
/// blur is still a valid backdrop of the scene it was captured from: keep painting it stretched to
/// the new rect for the same bounded budget as a move. Every reuse requests another frame and the
/// budget is capped, so a fresh capture lands at the final geometry and the settled frame is
/// pixel-identical to the uncached path. The caller gates this on `Grab::Resize`; every other size
/// change recaptures at once.
fn reuse_while_resizing(cached: &DockBacking, wanted: &BackdropKey, now: Instant) -> bool {
    let key = &cached.key;
    key.site == wanted.site
        && matches!(key.site, BackdropSite::Window(_))
        && (key.rect.2 != wanted.rect.2 || key.rect.3 != wanted.rect.3)
        && key.radius == wanted.radius
        && key.window_radii == wanted.window_radii
        && key.scale_milli == wanted.scale_milli
        && key.material == wanted.material
        && (now.saturating_duration_since(cached.captured_at)
            < std::time::Duration::from_millis(50)
            || cached.reused.get() < MAX_STALE_FRAMES)
}

/// Whether the cached key was built from the same rect, radii, scale and material as `wanted`. The
/// exact scene-stamp and content-refresh paths only run when this holds.
fn same_visual_fields(cached: &BackdropKey, wanted: &BackdropKey) -> bool {
    cached.rect == wanted.rect
        && cached.radius == wanted.radius
        && cached.window_radii == wanted.window_radii
        && cached.scale_milli == wanted.scale_milli
        && cached.material == wanted.material
}

/// Outcome of the element-free reuse decision for one site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reuse {
    /// The cached backdrop stands without the scene beneath: skip the element build entirely.
    SkipBuild,
    /// The scene beneath is needed: for the exact stamp, the content refresh or a fresh capture.
    NeedElements,
}

/// Decides whether a site can reuse its cached backdrop using only its fields, never the scene.
/// Only a window whose rect or size changed under a brief move (or resize grab) skips the build: the
/// exact-stamp path mutates the stored commit counters and needs the elements, and so does a Dock.
fn reuse_decision(
    cached: Option<&DockBacking>,
    wanted: &BackdropKey,
    resizing: bool,
    now: Instant,
) -> Reuse {
    let Some(backing) = cached else {
        return Reuse::NeedElements;
    };
    if same_visual_fields(&backing.key, wanted) {
        return Reuse::NeedElements;
    }
    let moving = reuse_while_moving(backing, wanted, now);
    let resized = resizing && reuse_while_resizing(backing, wanted, now);
    if moving || resized {
        Reuse::SkipBuild
    } else {
        Reuse::NeedElements
    }
}

/// A capture whose window did not move but whose scene beneath changed (a terminal printing, a
/// video) is refreshed at most once per `CONTENT_REFRESH_FACTOR` x its own capture cost, so capture
/// work stays under about a third of wall time at any speed (a CPU-blurred capture is the most
/// expensive stage of a frame). The caller requests another frame while it waits, so the latest
/// scene is always captured once the interval has passed.
const CONTENT_REFRESH_FACTOR: u32 = 2;
/// Longest wait however slow a capture was.
const CONTENT_REFRESH_CAP: std::time::Duration = std::time::Duration::from_millis(250);

/// Whether a content-only refresh is due now. The paths use `refresh_wait`; this names the test contract.
#[cfg(test)]
fn refresh_due(captured_at: Instant, cost: std::time::Duration, now: Instant) -> bool {
    refresh_wait(captured_at, cost, now).is_zero()
}

/// Time left before a content-only refresh of a capture is due; zero when it is due now.
fn refresh_wait(
    captured_at: Instant,
    cost: std::time::Duration,
    now: Instant,
) -> std::time::Duration {
    // `Duration * u32` panics on overflow, which aborts the compositor (panic = "abort").
    let wait = cost
        .saturating_mul(CONTENT_REFRESH_FACTOR)
        .min(CONTENT_REFRESH_CAP);
    wait.saturating_sub(now.saturating_duration_since(captured_at))
}

/// Arms one timer that paints again when a Dock capture's refresh budget reopens, so the trailing
/// refresh lands without a redraw every frame while the scene beneath keeps changing. The paint is a full
/// scene build, which is what runs the refresh path. Idempotent while armed.
fn schedule_dock_refresh(state: &State, decorations: &mut Decorations, wait: std::time::Duration) {
    if decorations.dock_wake_armed {
        return;
    }
    decorations.dock_wake_armed = true;
    let armed = state.loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(wait),
        |_, (), state| {
            state.decorations.borrow_mut().dock_wake_armed = false;
            state.request_redraw();
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        },
    );
    if armed.is_err() {
        decorations.dock_wake_armed = false;
    }
}

/// A mapped strut surface that may be a translucent Dock.
struct DockSite {
    index: usize,
    site: BackdropSite,
    rect: RectKey,
    radius: u32,
    /// Client corner radii for a window site, computed once and reused by `site_parameters`.
    window_radii: [u8; 4],
}

fn dock_sites(state: &State) -> Vec<DockSite> {
    state
        .unmanaged
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.below && entry.strut.is_some())
        .filter_map(|(index, entry)| {
            entry.surface.wl_surface()?;
            // A floating taskbar blurs only under its bar, the same rect the dock tile is drawn in.
            let geometry = entry.visible_rect();
            Some(DockSite {
                index,
                site: BackdropSite::Dock((
                    geometry.loc.x,
                    geometry.loc.y,
                    geometry.size.w,
                    geometry.size.h,
                )),
                rect: (
                    geometry.loc.x,
                    geometry.loc.y,
                    geometry.size.w,
                    geometry.size.h,
                ),
                radius: entry.corner_radius,
                window_radii: [0; 4],
            })
        })
        .collect()
}

fn rect_key(rect: Rectangle<i32, Physical>) -> RectKey {
    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
}

/// Physical pixels of a logical Dock rect at `scale`. The origin rounds the same way the element
/// location does, so the captured region lines up with where the Dock is drawn.
fn physical_rect(rect: RectKey, scale: f64) -> Rectangle<i32, Physical> {
    let origin = physical_point(rect.0, rect.1, scale);
    let size = Size::from((
        (f64::from(rect.2) * scale).round() as i32,
        (f64::from(rect.3) * scale).round() as i32,
    ));
    Rectangle::new(origin, size)
}

/// The scene elements that overlap `region`, built from `below`: the items beneath the site, front to
/// back, as the caller sliced them from one `front_to_back` walk. Built in capture mode, so no Dock or
/// menu backdrop is produced inside another backdrop's scene.
fn scene_beneath(
    state: &State,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    below: &[crate::scene::SceneItem],
    region: Rectangle<i32, Physical>,
    scale: f64,
) -> Vec<Elem> {
    // Built straight into a pooled buffer and filtered in place: same elements, same order, and no
    // intermediate Vec. The caller hands the buffer back when the cached backdrop is reused.
    let mut elements = take_scene_buffer();
    scene_elements_into(
        state,
        renderer,
        decorations,
        below.iter().cloned(),
        true,
        &mut elements,
    );
    elements.retain(|element| region.overlaps(element.geometry(Scale::from(scale))));
    elements
}

/// The stamp of `elements`: the physical rect and commit counter of each one overlapping `region`,
/// in the order they are drawn. Produced only when a capture is due.
fn scene_stamp(
    elements: &[Elem],
    region: Rectangle<i32, Physical>,
    scale: f64,
) -> Vec<(RectKey, CommitCounter)> {
    // Every element is an upper bound: only the overlapping ones are kept.
    let mut stamp = Vec::with_capacity(elements.len());
    for element in elements {
        let geometry = element.geometry(Scale::from(scale));
        if region.overlaps(geometry) {
            stamp.push((rect_key(geometry), element.current_commit()));
        }
    }
    stamp
}

/// Identity of one scene owner in a cheap stamp. The stamp follows the same front-to-back slice as
/// the element build, so the sequence records stacking and the owner records which window or
/// surface an entry belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheapOwner {
    Managed(WindowId),
    Unmanaged(usize),
    Layer,
    Popup,
}

/// One entry of a cheap stamp: an owner, a physical rect and the commit counter of one surface in
/// its tree. Comparable without any element, texture or allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CheapEntry {
    owner: CheapOwner,
    rect: RectKey,
    commit: CommitCounter,
}

/// A cheap stamp entry read this frame: [`CheapEntry`] plus the damage history and mapping needed
/// to tell a commit that misses the site from one that reaches it.
struct CheapProbe {
    owner: CheapOwner,
    rect: RectKey,
    commit: CommitCounter,
    location: Point<f64, Physical>,
    buffer_size: Size<i32, Buffer>,
    buffer_scale: i32,
    buffer_transform: Transform,
    view: Option<SurfaceView>,
    damage: DamageSnapshot<i32, Buffer>,
}

impl CheapProbe {
    fn entry(&self) -> CheapEntry {
        CheapEntry {
            owner: self.owner,
            rect: self.rect,
            commit: self.commit,
        }
    }
}

/// Appends one probe per mapped surface in `surface`'s subtree at `location`, in the order the
/// renderer emits elements. Surfaces that paint nothing, or whose rect misses `region`, cannot
/// change the captured pixels and are skipped.
fn probe_tree(
    surface: &WlSurface,
    location: Point<f64, Physical>,
    owner: CheapOwner,
    scale: f64,
    region: Rectangle<i32, Physical>,
    out: &mut Vec<CheapProbe>,
) {
    with_surface_tree_downward(
        surface,
        location,
        |_, states, location| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return TraversalAction::SkipChildren;
            };
            let Ok(data) = data.lock() else {
                return TraversalAction::SkipChildren;
            };
            match data.view() {
                Some(view) => {
                    let mut location = *location;
                    location += view.offset.to_f64().to_physical(scale);
                    TraversalAction::DoChildren(location)
                }
                None => TraversalAction::SkipChildren,
            }
        },
        |_, states, location| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return;
            };
            let Ok(data) = data.lock() else { return };
            let Some(view) = data.view() else { return };
            if data.buffer().is_none() {
                return;
            }
            let Some(logical_size) = data.buffer_size() else {
                return;
            };
            let buffer_scale = data.buffer_scale();
            let buffer_transform = data.buffer_transform();
            let mut location = *location;
            location += view.offset.to_f64().to_physical(scale);
            let rect =
                Rectangle::new(location, view.dst.to_f64().to_physical(scale)).to_i32_round();
            if !region.overlaps(rect) {
                return;
            }
            out.push(CheapProbe {
                owner,
                rect: rect_key(rect),
                commit: data.current_commit(),
                location,
                buffer_size: logical_size.to_buffer(buffer_scale, buffer_transform),
                buffer_scale,
                buffer_transform,
                view: Some(view),
                damage: data.damage(),
            });
        },
        |_, _, _| true,
    );
}

/// Appends the cheap stamp of every owner beneath a site, read from surface state without building
/// one element. Returns `false` when an owner has no cheap commit source (window chrome, a fitted
/// fullscreen client), so the element build stays the only authority.
fn cheap_stamp(
    state: &State,
    decorations: &Decorations,
    below: &[crate::scene::SceneItem],
    region: Rectangle<i32, Physical>,
    scale: f64,
    out: &mut Vec<CheapProbe>,
) -> bool {
    use crate::scene::SceneItem;
    let outlines = decorations.outline.is_some();
    for item in below {
        match item {
            SceneItem::Layer { surface, origin } => {
                probe_tree(
                    surface.wl_surface(),
                    physical_point(origin.x, origin.y, scale).to_f64(),
                    CheapOwner::Layer,
                    scale,
                    region,
                    out,
                );
            }
            SceneItem::Unmanaged(index) => {
                let Some(entry) = state.unmanaged.get(*index) else {
                    continue;
                };
                let Some(wl) = entry.surface.wl_surface() else {
                    continue;
                };
                // A stretched fullscreen surface scales its tree by more than `scale`, which the
                // probe rect does not model.
                if entry.placed_stretch().is_some() {
                    return false;
                }
                let geometry = entry.placed_geometry();
                probe_tree(
                    &wl,
                    physical_point(geometry.loc.x, geometry.loc.y, scale).to_f64(),
                    CheapOwner::Unmanaged(*index),
                    scale,
                    region,
                    out,
                );
            }
            SceneItem::Popup { surface, origin } => {
                probe_tree(
                    surface,
                    physical_point(origin.x, origin.y, scale).to_f64(),
                    CheapOwner::Popup,
                    scale,
                    region,
                    out,
                );
            }
            SceneItem::Managed(id) => {
                let (Some(managed), Some(surface)) =
                    (state.model.get(*id), state.window_wl_surface(*id))
                else {
                    continue;
                };
                // The frame bound includes the titlebar and outline bands.
                if !client_backdrop_rect(managed.frame(), scale).overlaps(region) {
                    continue;
                }
                // Titlebar and outline elements are memory/solid elements with their own commit
                // counters, and a fitted client's letterbox bars move with the output: only the
                // client surface tree has a cheap commit source.
                if managed.decorated() || outlines || state.window_stretch(*id).is_some() {
                    return false;
                }
                probe_tree(
                    &surface,
                    physical_point(managed.rect.x, managed.rect.y, scale).to_f64(),
                    CheapOwner::Managed(*id),
                    scale,
                    region,
                    out,
                );
            }
        }
    }
    true
}

/// Maps one buffer-space damage rect of a probed surface to output physical coordinates, the way
/// its render element places the surface. `None` when the viewport crops the damage away.
fn map_probe_damage(
    rect: Rectangle<i32, Buffer>,
    buffer_size: Size<i32, Buffer>,
    buffer_scale: i32,
    buffer_transform: Transform,
    view: Option<SurfaceView>,
    location: Point<f64, Physical>,
    output_scale: f64,
) -> Option<Rectangle<i32, Physical>> {
    let mut logical = rect.to_f64().to_logical(
        f64::from(buffer_scale),
        buffer_transform,
        &buffer_size.to_f64(),
    );
    if let Some(view) = view {
        logical = logical.intersection(view.src)?;
        if view.src.size.w <= 0.0 || view.src.size.h <= 0.0 {
            return None;
        }
        let scale = Scale::from((
            f64::from(view.dst.w) / view.src.size.w,
            f64::from(view.dst.h) / view.src.size.h,
        ));
        logical.loc -= view.src.loc;
        logical = logical.upscale(scale);
    }
    let physical = logical.to_physical(output_scale);
    let mapped = Rectangle::new(physical.loc + location, physical.size).to_i32_up();
    (mapped.size.w > 0 && mapped.size.h > 0).then_some(mapped)
}

/// Physical damage a probed surface committed since `cached`, in output coordinates.
fn probe_damage(
    probe: &CheapProbe,
    cached: CommitCounter,
    output_scale: f64,
    regions: &[Rectangle<i32, Physical>],
) -> StampDamage {
    let Some(damage) = probe.damage.damage_since(Some(cached)) else {
        return StampDamage::Unknown;
    };
    let mut ignored = Vec::new();
    for rect in damage.iter().filter_map(|rect| {
        map_probe_damage(
            *rect,
            probe.buffer_size,
            probe.buffer_scale,
            probe.buffer_transform,
            probe.view,
            probe.location,
            output_scale,
        )
    }) {
        if regions.iter().any(|region| region.overlaps(rect)) {
            return StampDamage::Unknown;
        }
        ignored.push(rect);
    }
    StampDamage::Rects(ignored)
}

/// Whether `current` still matches `cached`: same owners and rects in order, and every advanced
/// commit either changed no pixels or damaged only outside `regions`. Advanced cached commits are
/// refreshed in place, mirroring [`stamp_matches_damage`].
fn cheap_matches(
    regions: &[Rectangle<i32, Physical>],
    cached: &mut [CheapEntry],
    current: impl Iterator<Item = CheapEntry>,
    mut damage_since: impl FnMut(usize, CommitCounter) -> StampDamage,
) -> bool {
    let mut seen = 0;
    for now in current {
        let Some(entry) = cached.get_mut(seen) else {
            return false;
        };
        if entry.owner != now.owner || entry.rect != now.rect {
            return false;
        }
        if entry.commit != now.commit {
            match damage_since(seen, entry.commit) {
                StampDamage::None => {}
                StampDamage::Rects(rects) => {
                    if rects
                        .iter()
                        .any(|damage| regions.iter().any(|region| region.overlaps(*damage)))
                    {
                        return false;
                    }
                }
                StampDamage::Unknown => return false,
            }
            entry.commit = now.commit;
        }
        seen += 1;
    }
    seen == cached.len()
}

/// Whether `wanted` is exactly the cached stamp, in order and length.
#[cfg(test)]
fn stamp_matches(
    wanted: impl Iterator<Item = (RectKey, CommitCounter)>,
    cached: &[(RectKey, CommitCounter)],
) -> bool {
    let mut seen = 0;
    for entry in wanted {
        if cached.get(seen) != Some(&entry) {
            return false;
        }
        seen += 1;
    }
    seen == cached.len()
}

/// Whether an element's damage since `cached` reaches the capture region.
fn stamp_damage(
    element: &Elem,
    scale: f64,
    cached: CommitCounter,
    region: Rectangle<i32, Physical>,
) -> StampDamage {
    let geometry = element.geometry(Scale::from(scale));
    if damage_overlaps(
        element.damage_since(Scale::from(scale), Some(cached)),
        geometry.loc,
        region,
    ) {
        StampDamage::Unknown
    } else {
        StampDamage::None
    }
}

fn damage_overlaps(
    damage: impl IntoIterator<Item = Rectangle<i32, Physical>>,
    origin: Point<i32, Physical>,
    region: Rectangle<i32, Physical>,
) -> bool {
    damage.into_iter().any(|mut rect| {
        rect.loc += origin;
        region.overlaps(rect)
    })
}

static CAPTURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Backdrop captures so far; read by the nested scripted-drag measurement.
pub(crate) fn backdrop_captures() -> u64 {
    CAPTURES.load(Ordering::Relaxed)
}

/// A dock capture from the moment its scene is queued until its blurred result is installed.
struct DockCapture {
    site: BackdropSite,
    key: BackdropKey,
    dims: (usize, usize),
    /// Cheap stamp recorded with the capture, so later frames can skip the element build.
    cheap: Option<Vec<CheapEntry>>,
    /// Render-thread time spent issuing the capture. Sets the next recapture cadence, as the desktop does.
    cost: std::time::Duration,
}

/// Where a dock capture is. A queued readback waits for its fence; a blur runs on the worker.
enum DockStage {
    Readback(ReducedReadback),
    Blur(std::sync::mpsc::Receiver<Vec<u8>>),
}

/// The one dock capture in flight. Only one runs at a time: the scratch texture and the damage tracker
/// are shared, so a second site waits for this one to land and keeps its stale backdrop meanwhile.
struct DockPending {
    capture: DockCapture,
    stage: DockStage,
}

thread_local! {
    static DOCK_PENDING: RefCell<Option<DockPending>> = const { RefCell::new(None) };
}

/// Whether a dock capture is queued or blurring. Another site then builds no scene and waits.
fn dock_capture_in_flight() -> bool {
    DOCK_PENDING.with_borrow(Option::is_some)
}

/// Fence state of a queued dock readback, read by the shared fence-poll timer.
pub(super) fn dock_readback_state(now: Instant) -> Option<ReadbackState> {
    DOCK_PENDING.with_borrow(|slot| match slot {
        Some(DockPending {
            stage: DockStage::Readback(readback),
            ..
        }) => Some(readback.poll_state(now)),
        _ => None,
    })
}

/// Whether a dock capture may be taken and shown right now: the gate the refresh applies.
fn dock_capture_permitted(state: &State) -> bool {
    !dock_backdrop_blocked(state.session_locked, glass_flat())
        && !crate::scene::backdrop_hidden_by_cover(state)
}

/// Renders the scene beneath a Dock into a Dock-sized target and queues its reduced readback. The render
/// thread does not wait: the readback's fence covers the render, and [`advance_dock_readback`] maps the
/// result once that fence has signalled.
fn issue_dock_capture(
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    mut elements: Vec<Elem>,
    region: Rectangle<i32, Physical>,
    dims: (usize, usize),
    scale: f64,
) -> Result<ReducedReadback, Box<dyn Error>> {
    CAPTURES.fetch_add(1, Ordering::Relaxed);
    let target_size = Size::<i32, Physical>::from((dims.0 as i32, dims.1 as i32));
    let texture = match take_scratch(&mut decorations.dock_scratch, dims) {
        Some(texture) => texture,
        None => match renderer.create_buffer(
            Fourcc::Abgr8888,
            Size::<i32, Buffer>::from((dims.0 as i32, dims.1 as i32)),
        ) {
            Ok(texture) => texture,
            Err(error) => {
                give_scene_buffer(elements);
                return Err(error.into());
            }
        },
    };
    let mut texture: GlesTexture = texture;
    // The scene is positioned in output space; shift it so the Dock region starts at the origin.
    let mut shifted = RELOCATED.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    shifted.extend(elements.drain(..).map(|element| {
        RelocateRenderElement::from_element(
            element,
            (-region.loc.x, -region.loc.y),
            Relocate::Relative,
        )
    }));
    give_scene_buffer(elements);
    let rendered = (|| -> Result<(), Box<dyn Error>> {
        let mut target = renderer.bind(&mut texture)?;
        let key = tracker_key((target_size.w, target_size.h), scale, Transform::Normal);
        let cached = DOCK_TRACKER.with(|slot| slot.borrow_mut().take());
        let mut tracker = match cached {
            Some((tracked, tracker)) if tracked == key => tracker,
            // The elements are sized by the render scale, so it must be the output's: at 1.0
            // every surface drew at its logical size and the blur showed a shrunk desktop.
            _ => OutputDamageTracker::new(target_size, scale, Transform::Normal),
        };
        // The render result borrows the tracker, so it is dropped before the tracker is stored.
        let queued = tracker
            .render_output(renderer, &mut target, 0, &shifted, CLEAR)
            .map(drop);
        DOCK_TRACKER.with(|slot| *slot.borrow_mut() = Some((key, tracker)));
        queued?;
        Ok(())
    })();
    shifted.clear();
    if shifted.capacity() <= MAX_SCENE_BUFFER_CAPACITY {
        RELOCATED.with(|cell| {
            let mut slot = cell.borrow_mut();
            if shifted.capacity() > slot.capacity() {
                *slot = shifted;
            }
        });
    }
    let readback = rendered.and_then(|()| issue_reduced_gpu(renderer, &mut texture, dims));
    // The queued copies read the texture's pixels at issue, so it is free for the next capture now.
    decorations.dock_scratch = Some((dims, texture));
    readback
}

/// Builds a Dock's render buffer from its blurred reduced image, recoloured in place. Reuses the site's
/// previous buffer (GL texture included) when the reduced size matches, with the whole image as damage.
fn dock_buffer(
    mut reduced: Vec<u8>,
    (sw, sh): (usize, usize),
    spare: Option<(MemoryRenderBuffer, (usize, usize))>,
) -> MemoryRenderBuffer {
    // Straight RGBA in, little-endian BGRA with an opaque alpha out.
    for px in reduced.as_chunks_mut::<4>().0 {
        *px = [px[2], px[1], px[0], 255];
    }
    match spare {
        // The length guard keeps `copy_from_slice` from panicking if the blur output ever disagrees with the
        // reduced size; such a frame allocates a fresh buffer instead.
        Some((mut buffer, previous))
            if same_size(previous, (sw, sh)) && reduced.len() == sw * sh * 4 =>
        {
            let full = Rectangle::<i32, Buffer>::from_size(Size::from((sw as i32, sh as i32)));
            let mut ctx = buffer.render();
            let _ = ctx.draw(|mem| {
                mem.copy_from_slice(&reduced);
                Ok::<_, std::convert::Infallible>(vec![full])
            });
            drop(ctx);
            buffer
        }
        _ => MemoryRenderBuffer::from_slice(
            &reduced,
            Fourcc::Argb8888,
            (sw as i32, sh as i32),
            1,
            Transform::Normal,
            None,
        ),
    }
}

/// Stores a finished dock capture for its site. The old backing stays on screen until this runs.
fn install_dock(state: &State, capture: DockCapture, blurred: Vec<u8>) {
    let DockCapture {
        site,
        key,
        dims,
        cheap,
        cost,
    } = capture;
    // The blurred capture stays at its reduced size: the GPU upscales it to the element size and the
    // `clip` program rounds the silhouette (see `backing_element`), so no full-size copy is written.
    let reduced = stored_size(dims);
    let mut decorations = state.decorations.borrow_mut();
    let spare = decorations
        .docks
        .remove(&site)
        .map(|old| (old.buffer, old.reduced));
    let buffer = dock_buffer(blurred, reduced, spare);
    decorations.docks.insert(
        site,
        DockBacking {
            key,
            cheap,
            buffer,
            reduced,
            captured_at: Instant::now(),
            cost,
            reused: std::cell::Cell::new(0),
        },
    );
}

/// Maps a dock readback whose fence has signalled and hands its bytes to the blur. Runs on the render
/// thread at the start of every dock refresh.
fn advance_dock_readback(renderer: &mut GlowRenderer, state: &State) -> Result<(), Box<dyn Error>> {
    match dock_readback_state(Instant::now()) {
        Some(ReadbackState::Expired) => {
            // Dropping the mapping queues PBO cleanup on the renderer's owner thread.
            DOCK_PENDING.with_borrow_mut(|slot| *slot = None);
            defer_stalled_capture(state);
            return Ok(());
        }
        Some(ReadbackState::Pending) => schedule_fence_poll(state),
        _ => (),
    }
    let taken = DOCK_PENDING.with_borrow_mut(|slot| match slot {
        Some(DockPending {
            stage: DockStage::Readback(readback),
            ..
        }) if readback.ready() => slot.take(),
        _ => None,
    });
    let Some(DockPending {
        capture,
        stage: DockStage::Readback(readback),
    }) = taken
    else {
        return Ok(());
    };
    let parts = read_back_reduced(renderer, &readback)?;
    drop(readback);
    let (dims, blur_percent) = (capture.dims, capture.key.material.blur);
    let scale = f64::from(capture.key.scale_milli) / 1000.0;
    match start_blur(state, dims, scale, blur_percent, parts)? {
        BlurOutcome::Done(blurred) => install_dock(state, capture, blurred),
        BlurOutcome::Queued(result) => DOCK_PENDING.with_borrow_mut(|slot| {
            *slot = Some(DockPending {
                capture,
                stage: DockStage::Blur(result),
            });
        }),
    }
    Ok(())
}

/// Installs a dock blur the worker has finished. Runs on the render loop from the calloop ping. A result
/// that the lock, flat glass or an opaque cover no longer allows is dropped, so a locked session never
/// shows the old Dock backdrop. A job that failed drops its reply and only triggers a redraw here.
pub(super) fn finish_pending_dock(state: &mut State) {
    let received = DOCK_PENDING.with_borrow_mut(|slot| {
        let received = match slot.as_ref() {
            Some(DockPending {
                stage: DockStage::Blur(result),
                ..
            }) => result.try_recv(),
            _ => return None,
        };
        match received {
            Ok(pixels) => slot.take().map(|pending| (pending.capture, pixels)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *slot = None;
                None
            }
        }
    });
    if let Some((capture, pixels)) = received
        && dock_capture_permitted(state)
    {
        install_dock(state, capture, pixels);
    }
    state.request_redraw();
}

/// Corner radii and material a site is captured under: a Dock uses the shared Dock material, a
/// managed window its own published material. `window_radii` is the window's radii already
/// resolved by the caller, so this does not recompute them per site.
fn site_parameters(
    state: &State,
    site: BackdropSite,
    dock: DockMaterial,
    window_radii: [u8; 4],
) -> ([u8; 4], DockMaterial) {
    match site {
        BackdropSite::Dock(_) => ([0; 4], dock),
        BackdropSite::Window(id) => state.model.get(id).map_or(
            (
                [0; 4],
                DockMaterial {
                    opacity: 100,
                    blur: 0,
                },
            ),
            |m| {
                (
                    window_radii,
                    DockMaterial {
                        opacity: m.material.0,
                        blur: m.material.1,
                    },
                )
            },
        ),
    }
}

/// Takes the pooled scene order, empty but with its retained capacity, and refills it from the
/// same walk [`crate::scene::front_to_back`] collects. Pair with [`give_scene_order`].
fn pooled_front_to_back(state: &State) -> Vec<crate::scene::SceneItem> {
    let mut order = SCENE_ORDER.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    order.clear();
    crate::scene::walk_front_to_back::<()>(state, |item| {
        order.push(item);
        None
    });
    order
}

/// Returns a buffer taken by [`pooled_front_to_back`]. Cleared before pooling, and dropped rather
/// than pooled past the same 256-item cap as the position maps, so a one-off dense scene does not
/// pin its allocation for the rest of the session.
fn give_scene_order(mut order: Vec<crate::scene::SceneItem>) {
    order.clear();
    if order.capacity() > MAX_POSITION_CAPACITY {
        return;
    }
    SCENE_ORDER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if order.capacity() > slot.capacity() {
            *slot = order;
        }
    });
}

/// Refreshes the cached backdrop of every translucent Dock for this frame. Called before the frame
/// elements are built, by the winit and DRM paths. While nothing beneath a Dock changes it costs
/// one element build and an allocation-free stamp comparison: no stamp vector, render, readback or
/// blur.
pub(crate) fn refresh_dock_backdrops(
    state: &State,
    renderer: &mut GlowRenderer,
) -> Result<(), Box<dyn Error>> {
    // Defense in depth: a locked session must not read the scene beneath docks or glass.
    if dock_backdrop_blocked(state.session_locked, glass_flat()) {
        state.decorations.borrow_mut().drop_docks();
        return Ok(());
    }
    // An opaque fullscreen cover hides every Dock on this output (scene walk skips them), so no
    // Dock capture is read. Sites rebuild from scratch once the cover ends.
    if crate::scene::backdrop_hidden_by_cover(state) {
        state.decorations.borrow_mut().drop_docks();
        return Ok(());
    }
    // A readback whose fence has signalled since the last frame is mapped now, before any site is judged.
    advance_dock_readback(renderer, state)?;
    let material = current_dock_material();
    let mut decorations = state.decorations.borrow_mut();
    let mut sites = if material.needs_backdrop() && !glass_flat() {
        dock_sites(state)
    } else {
        Vec::new()
    };
    // Flat material reads no backdrop: the Dock sites and the window loop below both stay empty or
    // skipped, and the function returns at `glass_flat()`. Skip the per-paint traversal allocation then.
    let scene_order = if glass_flat() {
        Vec::new()
    } else {
        pooled_front_to_back(state)
    };
    // Position of each scene item, built on first use: the scans below otherwise walked the
    // whole scene once per site and once per translucent window (O(sites * scene)).
    let mut unmanaged_positions =
        UNMANAGED_POSITIONS.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    if !sites.is_empty() {
        unmanaged_positions.extend(scene_order.iter().enumerate().filter_map(
            |(position, item)| match item {
                crate::scene::SceneItem::Unmanaged(index) => Some((*index, position)),
                _ => None,
            },
        ));
    }
    for site in &mut sites {
        if let Some(position) = unmanaged_positions.get(&site.index) {
            site.index = *position;
        }
    }
    unmanaged_positions.clear();
    if unmanaged_positions.capacity() <= MAX_POSITION_CAPACITY {
        UNMANAGED_POSITIONS.with(|cell| *cell.borrow_mut() = unmanaged_positions);
    }
    if !glass_flat() {
        let scale = state.output_scale();
        let visible = client_backdrop_rect(state.output_rect(), scale);
        let mut managed_positions =
            MANAGED_POSITIONS.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
        let mut positions_built = false;
        // Reused by every window: only one window's occluders are examined at a time.
        let mut occluders = Vec::with_capacity(MAX_OCCLUDERS);
        for id in state.model.visible_top_first_iter() {
            let Some(managed) = state.model.get(id) else {
                continue;
            };
            let material = DockMaterial {
                opacity: managed.material.0,
                blur: managed.material.1,
            };
            if !window_needs_backdrop(
                client_backdrop_rect(managed.rect, scale).overlaps(visible),
                false,
                material,
                false,
            ) || state.window_wl_surface(id).is_none()
            {
                continue;
            }
            if !positions_built {
                managed_positions.extend(scene_order.iter().enumerate().filter_map(
                    |(position, item)| match item {
                        crate::scene::SceneItem::Managed(id) => Some((*id, position)),
                        _ => None,
                    },
                ));
                positions_built = true;
            }
            let Some(index) = managed_positions.get(&id).copied() else {
                continue;
            };
            let client = client_backdrop_rect(managed.rect, scale);
            // Cheap bounds first: the front scene is built only when an item above may reach this
            // window's client. Otherwise no occluder can cover it and the build would find none.
            let above = &scene_order[..index];
            if may_occlude(
                above.iter().map(|item| occluder_bound(state, item, scale)),
                client,
            ) {
                let mut front = take_scene_buffer();
                scene_elements_into(
                    state,
                    renderer,
                    &mut decorations,
                    above.iter().cloned(),
                    true,
                    &mut front,
                );
                occluders.clear();
                collect_occluders(&front, scale, &mut occluders);
                give_scene_buffer(front);
                // `physical_rect` here is this module's RectKey helper; the render-level one is qualified.
                let client_rect = super::physical_rect(client);
                if occluders
                    .iter()
                    .any(|outer| super::physical_rect(*outer).covers(client_rect))
                {
                    continue;
                }
            }
            let rect = managed.rect;
            let rect = (rect.x, rect.y, rect.w, rect.h);
            // Resolve the four corner radii once: the key needs their maximum and the capture
            // needs the array itself.
            let window_radii = client_corner_radii(managed, managed.titlebars);
            sites.push(DockSite {
                index,
                site: BackdropSite::Window(id),
                rect,
                radius: u32::from(window_radii.iter().copied().max().unwrap_or(0)),
                window_radii,
            });
        }
        managed_positions.clear();
        if managed_positions.capacity() <= MAX_POSITION_CAPACITY {
            MANAGED_POSITIONS.with(|cell| *cell.borrow_mut() = managed_positions);
        }
    }
    // Flat (`reduceTransparency`) material is opaque and an opaque Dock hides the scene beneath it.
    if glass_flat() {
        give_scene_order(scene_order);
        decorations.drop_docks();
        return Ok(());
    }
    let scale = state.output_scale();
    let scale_milli = (scale * 1000.0).round() as u32;
    let resizing = matches!(state.grab, Some(Grab::Resize { .. }));
    let now = Instant::now();
    let mut live = Vec::with_capacity(sites.len());
    for site in sites {
        let region = physical_rect(site.rect, scale);
        let (window_radii, site_material) =
            site_parameters(state, site.site, material, site.window_radii);
        // The reuse checks compare fields only, never the scene stamp: the stamp stays empty so no
        // cached Vec is cloned on every moving frame.
        let wanted = BackdropKey {
            site: site.site,
            rect: site.rect,
            radius: site.radius,
            window_radii,
            scale_milli,
            material: site_material,
            scene: Vec::new(),
        };
        // Element-free decision first: a brief window move or resize reuses its capture without the
        // scene beneath being built at all.
        let cached = decorations.docks.get(&site.site);
        if reuse_decision(cached, &wanted, resizing, now) == Reuse::SkipBuild {
            if let Some(backing) = cached {
                backing.reused.set(backing.reused.get().saturating_add(1));
            }
            // The window may stop moving or resizing now: guarantee a later frame that recaptures
            // at the final rect once the reuse limit passes, instead of leaving a stale backdrop
            // on screen.
            state.request_redraw();
            live.push(site.site);
            continue;
        }
        // The scene beneath, front to back: the site's own item is skipped, so only what lies
        // beneath it is walked. A hover commit on the Dock/taskbar itself is therefore never in
        // either stamp below, and a commit beneath whose exact damage misses `region` only
        // advances the stored commit (both stamps check damage per rect against `region`): no
        // recapture runs until a rect, material, scale or radius in `wanted` changes, or damage
        // actually reaches the region. Ignored damage needs no `PendingDamage` set here: the
        // region is fixed for a given key, so damage that missed it cannot reach a later
        // consumer of this capture without a key change that recaptures anyway.
        let below = scene_order.get(site.index + 1..).unwrap_or_default();
        // Cheap stamp first: surface state alone proves a static scene unchanged, so the element
        // build, render, readback and blur are all skipped.
        let mut probes = CHEAP_STAMP.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
        probes.clear();
        let cheap_known = cheap_stamp(state, &decorations, below, region, scale, &mut probes);
        let mut cheap_reused = false;
        if cheap_known
            && let Some(backing) = decorations.docks.get_mut(&site.site)
            && same_visual_fields(&backing.key, &wanted)
            && let Some(cheap) = backing.cheap.as_mut()
        {
            cheap_reused = cheap_matches(
                std::slice::from_ref(&region),
                cheap,
                probes.iter().map(CheapProbe::entry),
                |index, cached| {
                    probe_damage(&probes[index], cached, scale, std::slice::from_ref(&region))
                },
            );
        }
        if cheap_reused {
            CHEAP_STAMP.with(|slot| *slot.borrow_mut() = probes);
            live.push(site.site);
            continue;
        }
        // The scene beneath changed, the window is unchanged and the capture is inside its cost budget: keep
        // the stale capture without building the scene beneath. The trailing refresh is a timer, so the
        // element build runs only on the paint that refreshes.
        let stale_wait = decorations
            .docks
            .get(&site.site)
            .filter(|backing| same_visual_fields(&backing.key, &wanted))
            .map(|backing| refresh_wait(backing.captured_at, backing.cost, Instant::now()));
        if let Some(wait) = stale_wait.filter(|wait| !wait.is_zero()) {
            schedule_dock_refresh(state, &mut decorations, wait);
            CHEAP_STAMP.with(|slot| *slot.borrow_mut() = probes);
            live.push(site.site);
            continue;
        }
        // One dock capture at a time: while another is in flight this site keeps its stale backdrop and
        // builds no scene. The in-flight capture's completion wakes the loop, which then runs this site.
        if dock_capture_in_flight() {
            CHEAP_STAMP.with(|slot| *slot.borrow_mut() = probes);
            live.push(site.site);
            continue;
        }
        let elements = scene_beneath(state, renderer, &mut decorations, below, region, scale);
        let mut reused = false;
        if let Some(backing) = decorations.docks.get_mut(&site.site) {
            let same_fields = same_visual_fields(&backing.key, &wanted);
            // Check the static exact-key path next. A commit whose damage misses the Dock
            // rect (the marquee line moving elsewhere under it) only advances the stored
            // commit, so it no longer forces a recapture.
            if same_fields {
                reused = stamp_matches_damage(
                    std::slice::from_ref(&region),
                    &mut backing.key.scene,
                    elements.iter().map(|element| {
                        (
                            rect_key(element.geometry(Scale::from(scale))),
                            element.current_commit(),
                        )
                    }),
                    |index, cached| stamp_damage(&elements[index], scale, cached, region),
                )
                .is_some();
                // The cheap stamp is current now too; keeping it fresh avoids a rebuild next frame
                // when a commit outside the Dock only advanced a cached commit.
                if reused && cheap_known {
                    backing.cheap = Some(probes.iter().map(CheapProbe::entry).collect());
                }
            }
        }
        if reused {
            // The cached backdrop stands, so the beneath scene is not needed: return its buffer.
            give_scene_buffer(elements);
            CHEAP_STAMP.with(|slot| *slot.borrow_mut() = probes);
            live.push(site.site);
            continue;
        }
        let key = BackdropKey {
            scene: scene_stamp(&elements, region, scale),
            ..wanted
        };
        if capture_retry_wait(Instant::now()).is_none()
            && needs_capture(
                &key,
                decorations
                    .docks
                    .get(&site.site)
                    .map(|backing| &backing.key),
            )
        {
            // The render is queued now and blurred once its fence signals; the site's previous backing
            // stays on screen until that result is installed.
            let dims = (region.size.w.max(1) as usize, region.size.h.max(1) as usize);
            let started = Instant::now();
            let readback = match issue_dock_capture(
                renderer,
                &mut decorations,
                elements,
                region,
                dims,
                state.output.current_scale().fractional_scale(),
            ) {
                Ok(readback) => readback,
                Err(error) => {
                    give_scene_order(scene_order);
                    return Err(error);
                }
            };
            let capture = DockCapture {
                site: site.site,
                key,
                dims,
                cheap: cheap_known.then(|| probes.iter().map(CheapProbe::entry).collect()),
                cost: started.elapsed(),
            };
            DOCK_PENDING.with_borrow_mut(|slot| {
                *slot = Some(DockPending {
                    capture,
                    stage: DockStage::Readback(readback),
                });
            });
            schedule_fence_poll(state);
        } else {
            give_scene_buffer(elements);
        }
        CHEAP_STAMP.with(|slot| *slot.borrow_mut() = probes);
        live.push(site.site);
    }
    decorations.docks.retain(|site, _| live.contains(site));
    give_scene_order(scene_order);
    Ok(())
}

impl Decorations {
    /// Frees every Dock backdrop and the capture texture, for opaque or flat material.
    pub(super) fn drop_docks(&mut self) {
        self.docks.clear();
        self.dock_scratch = None;
        // A capture in flight belongs to a backing that is now gone; its result is discarded when it lands.
        DOCK_PENDING.with_borrow_mut(|slot| *slot = None);
    }

    /// The cached backdrop of the Dock at `rect`, placed beneath the Dock surface. `None` when no
    /// backdrop was captured for it (opaque material, or no mapped Dock there).
    pub(super) fn dock_backdrop(
        &mut self,
        renderer: &mut GlowRenderer,
        rect: RectKey,
        scale: f64,
    ) -> Option<Elem> {
        self.backing_element(BackdropSite::Dock(rect), renderer, rect, scale)
    }

    pub(super) fn window_backdrop(
        &mut self,
        renderer: &mut GlowRenderer,
        id: WindowId,
        rect: RectKey,
        scale: f64,
    ) -> Option<Elem> {
        self.backing_element(BackdropSite::Window(id), renderer, rect, scale)
    }

    /// Whether a window has a captured backing at all. The refresh replaces it in place, so a present
    /// backing may be stale; a missing one means the window's first backdrop is still to land.
    pub(super) fn window_backing_present(&self, id: WindowId) -> bool {
        self.docks.contains_key(&BackdropSite::Window(id))
    }

    /// The reduced capture drawn at `rect`'s size: the GPU filter upscales it and the clip program
    /// rounds the silhouette (a Dock's pill outline, or a window's corner radii).
    fn backing_element(
        &mut self,
        site: BackdropSite,
        renderer: &mut GlowRenderer,
        rect: RectKey,
        scale: f64,
    ) -> Option<Elem> {
        let program = self.clip_program(renderer)?;
        let backing = self.docks.get(&site)?;
        let (w, h) = (rect.2.max(1) as usize, rect.3.max(1) as usize);
        let radii = match site {
            BackdropSite::Dock(_) => [u8::try_from(backing.key.radius).unwrap_or(u8::MAX); 4],
            BackdropSite::Window(_) => backing
                .key
                .window_radii
                .map(|radius| super::physical_radius(radius, scale)),
        };
        let origin = physical_point(rect.0, rect.1, scale);
        let inner = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::from((f64::from(origin.x), f64::from(origin.y))),
            &backing.buffer,
            None,
            Some(super::backing_element::source_rect(
                (0, 0),
                w,
                h,
                scale,
                DESKTOP_SCALE,
            )),
            Some(Size::from((w as i32, h as i32))),
            Kind::Unspecified,
        )
        .ok()?;
        Some(Elem::Backing(RoundedMemoryElement::new(
            inner,
            &program,
            radii,
            backing.reduced,
        )))
    }
}

#[cfg(test)]
mod reuse_key_tests {
    use super::*;

    #[test]
    fn tracker_key_is_equal_only_for_the_same_size_scale_and_transform() {
        let base = tracker_key((1920, 1080), 1.0, Transform::Normal);
        assert_eq!(base, tracker_key((1920, 1080), 1.0, Transform::Normal));
        assert_ne!(base, tracker_key((1280, 1080), 1.0, Transform::Normal));
        assert_ne!(base, tracker_key((1920, 1080), 1.25, Transform::Normal));
        assert_ne!(base, tracker_key((1920, 1080), 1.0, Transform::_90));
    }

    #[test]
    fn same_size_compares_exact_texel_sizes() {
        assert!(same_size((64usize, 8usize), (64, 8)));
        assert!(!same_size((64usize, 8usize), (63, 8)));
        assert!(!same_size((64usize, 8usize), (64, 9)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_overlap_uses_output_coordinates() {
        let region = Rectangle::<i32, Physical>::new((10, 20).into(), (10, 10).into());
        let hit = Rectangle::<i32, Physical>::new((2, 3).into(), (2, 2).into());
        let miss = Rectangle::<i32, Physical>::new((30, 30).into(), (2, 2).into());
        assert!(!damage_overlaps([], (10, 20).into(), region));
        assert!(!damage_overlaps([miss], (10, 20).into(), region));
        assert!(damage_overlaps([miss, hit], (10, 20).into(), region));
        assert!(!damage_overlaps([hit], (0, 0).into(), region));
    }

    fn key(
        rect: RectKey,
        radius: u32,
        opacity: u8,
        blur: u8,
        scene: &[(RectKey, CommitCounter)],
    ) -> BackdropKey {
        BackdropKey {
            site: BackdropSite::Dock(rect),
            rect,
            radius,
            window_radii: [0; 4],
            scale_milli: 1000,
            material: DockMaterial { opacity, blur },
            scene: scene.to_vec(),
        }
    }

    #[test]
    fn occluder_gate_needs_an_item_that_may_reach_the_client() {
        let client = Rectangle::<i32, Physical>::new((100, 100).into(), (50, 50).into());
        let far = Rectangle::<i32, Physical>::new((400, 400).into(), (50, 50).into());
        let touching = Rectangle::<i32, Physical>::new((120, 120).into(), (10, 10).into());
        assert!(!may_occlude(Vec::<OccluderBound>::new(), client));
        assert!(!may_occlude([OccluderBound::Nothing], client));
        assert!(!may_occlude([OccluderBound::Within(far)], client));
        assert!(may_occlude([OccluderBound::Within(touching)], client));
        assert!(may_occlude([OccluderBound::Within(client)], client));
        assert!(may_occlude([OccluderBound::Unknown], client));
        assert!(may_occlude(
            [
                OccluderBound::Nothing,
                OccluderBound::Within(far),
                OccluderBound::Within(touching),
            ],
            client,
        ));
    }

    #[test]
    fn resizing_window_reuses_only_brief_size_changes() {
        let now = Instant::now();
        let make = |key: BackdropKey| DockBacking {
            key,
            cheap: None,
            reduced: (1, 1),
            buffer: MemoryRenderBuffer::from_slice(
                &[0, 0, 0, 0],
                Fourcc::Argb8888,
                (1, 1),
                1,
                Transform::Normal,
                None,
            ),
            captured_at: now,
            cost: std::time::Duration::ZERO,
            reused: std::cell::Cell::new(0),
        };
        let mut cached = key((10, 20, 300, 40), 20, 80, 50, &[]);
        cached.site = BackdropSite::Window(1);
        let backing = make(cached.clone());
        let mut wanted = cached.clone();
        wanted.rect.2 += 8;
        assert!(reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(49)
        ));
        // A budget-exhausted resize recaptures, so the final size lands a fresh blur.
        backing.reused.set(MAX_STALE_FRAMES);
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(51)
        ));
        // A resize slower than the time budget stops reusing too.
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1000)
        ));
        backing.reused.set(0);
        // Position-only changes belong to the move path, not this one.
        wanted = cached.clone();
        wanted.rect.0 += 1;
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        // An unchanged rect is handled by the exact-key path, not by stale reuse.
        wanted = cached.clone();
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        // Docks never reuse a stale capture, resize or otherwise.
        let dock_cached = key((10, 20, 300, 40), 20, 80, 50, &[]);
        let dock_backing = make(dock_cached.clone());
        let mut dock_wanted = dock_cached;
        dock_wanted.rect.2 += 8;
        assert!(!reuse_while_resizing(
            &dock_backing,
            &dock_wanted,
            now + std::time::Duration::from_millis(1)
        ));
        // Any visual parameter change still forces a real capture.
        wanted = cached.clone();
        wanted.rect.3 += 8;
        wanted.material.blur += 1;
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted = cached.clone();
        wanted.rect.3 += 8;
        wanted.window_radii[0] += 1;
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted = cached.clone();
        wanted.rect.3 += 8;
        wanted.scale_milli += 1;
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        // A different window never borrows another window's blur.
        wanted = cached.clone();
        wanted.rect.2 += 8;
        wanted.site = BackdropSite::Window(2);
        assert!(!reuse_while_resizing(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
    }

    #[test]
    fn moving_window_reuses_only_brief_position_changes() {
        let now = Instant::now();
        let mut cached = key((10, 20, 300, 40), 20, 80, 50, &[]);
        cached.site = BackdropSite::Window(1);
        let backing = DockBacking {
            key: cached.clone(),
            cheap: None,
            reduced: (1, 1),
            buffer: MemoryRenderBuffer::from_slice(
                &[0, 0, 0, 0],
                Fourcc::Argb8888,
                (1, 1),
                1,
                Transform::Normal,
                None,
            ),
            captured_at: now,
            cost: std::time::Duration::ZERO,
            reused: std::cell::Cell::new(0),
        };
        let mut wanted = cached.clone();
        wanted.rect.0 += 1;
        assert!(reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(49)
        ));
        // Slower than 50 ms: still reused for the first MAX_STALE_FRAMES frames, then recaptured.
        let slow = now + std::time::Duration::from_millis(80);
        assert!(reuse_while_moving(&backing, &wanted, slow));
        backing.reused.set(MAX_STALE_FRAMES);
        assert!(!reuse_while_moving(&backing, &wanted, slow));
        backing.reused.set(0);
        wanted.rect.2 += 1;
        assert!(!reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted = cached.clone();
        wanted.rect.0 += 1;
        wanted.material.blur += 1;
        assert!(!reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted.material = cached.material;
        wanted.radius += 1;
        assert!(!reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted = cached.clone();
        wanted.rect.0 += 1;
        wanted.window_radii[0] += 1;
        assert!(!reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        wanted = cached.clone();
        wanted.rect.0 += 1;
        wanted.scale_milli += 1;
        assert!(!reuse_while_moving(
            &backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
        cached.site = BackdropSite::Dock(cached.rect);
        wanted.site = cached.site;
        let dock_backing = DockBacking {
            key: cached,
            ..backing
        };
        assert!(!reuse_while_moving(
            &dock_backing,
            &wanted,
            now + std::time::Duration::from_millis(1)
        ));
    }

    #[test]
    fn content_refresh_waits_twice_the_capture_cost_up_to_the_cap() {
        let at = Instant::now();
        let cost = std::time::Duration::from_millis(30);
        assert!(!refresh_due(
            at,
            cost,
            at + std::time::Duration::from_millis(59)
        ));
        assert!(refresh_due(
            at,
            cost,
            at + std::time::Duration::from_millis(60)
        ));
        // A slow capture never waits past the cap.
        let slow = std::time::Duration::from_secs(2);
        assert!(refresh_due(
            at,
            slow,
            at + std::time::Duration::from_millis(250)
        ));
        // A free capture (cost 0) refreshes at once; a backwards clock never counts as due.
        assert!(refresh_due(at, std::time::Duration::ZERO, at));
        assert!(!refresh_due(
            at + std::time::Duration::from_secs(1),
            cost,
            at
        ));
        // The remaining wait counts down to zero at the same point the due check flips.
        assert_eq!(
            refresh_wait(at, cost, at + std::time::Duration::from_millis(20)),
            std::time::Duration::from_millis(40)
        );
        assert!(refresh_wait(at, cost, at + std::time::Duration::from_millis(60)).is_zero());
    }

    #[test]
    fn locked_session_blocks_dock_backdrop_refresh() {
        // The lock client owns the screen: no Dock or glass capture is read while locked.
        assert!(dock_backdrop_blocked(true, false));
        assert!(dock_backdrop_blocked(true, true));
        // Unlocked behavior is unchanged: only flat material blocks capture.
        assert!(!dock_backdrop_blocked(false, false));
        assert!(dock_backdrop_blocked(false, true));
    }

    fn backing_at(key: BackdropKey, captured_at: Instant) -> DockBacking {
        DockBacking {
            key,
            cheap: None,
            reduced: (1, 1),
            buffer: MemoryRenderBuffer::from_slice(
                &[0, 0, 0, 0],
                Fourcc::Argb8888,
                (1, 1),
                1,
                Transform::Normal,
                None,
            ),
            captured_at,
            cost: std::time::Duration::ZERO,
            reused: std::cell::Cell::new(0),
        }
    }

    #[test]
    fn reuse_decision_skips_the_build_only_for_brief_window_moves_and_resizes() {
        let now = Instant::now();
        let soon = now + std::time::Duration::from_millis(1);
        let mut window = key((10, 20, 300, 40), 20, 80, 50, &[]);
        window.site = BackdropSite::Window(1);
        let backing = backing_at(window.clone(), now);

        // No cached backdrop: the first frame always needs the scene.
        let mut moved = window.clone();
        moved.rect.0 += 1;
        assert_eq!(
            reuse_decision(None, &moved, false, soon),
            Reuse::NeedElements
        );
        // A brief move reuses the capture without building the scene beneath.
        assert_eq!(
            reuse_decision(Some(&backing), &moved, false, soon),
            Reuse::SkipBuild
        );
        // An unchanged window runs the exact stamp, which needs the elements.
        assert_eq!(
            reuse_decision(Some(&backing), &window, false, soon),
            Reuse::NeedElements
        );
        // A size change outside a resize grab recaptures at once.
        let mut sized = window.clone();
        sized.rect.2 += 8;
        assert_eq!(
            reuse_decision(Some(&backing), &sized, false, soon),
            Reuse::NeedElements
        );
        // During a resize grab the same brief size change is reused.
        assert_eq!(
            reuse_decision(Some(&backing), &sized, true, soon),
            Reuse::SkipBuild
        );
        // A visual parameter change under a move forces a real capture.
        let mut blurred = moved.clone();
        blurred.material.blur += 1;
        assert_eq!(
            reuse_decision(Some(&backing), &blurred, false, soon),
            Reuse::NeedElements
        );
        // Once the staleness budget is spent, a slow move recaptures.
        backing.reused.set(MAX_STALE_FRAMES);
        let slow = now + std::time::Duration::from_millis(80);
        assert_eq!(
            reuse_decision(Some(&backing), &moved, false, slow),
            Reuse::NeedElements
        );
    }

    #[test]
    fn reuse_decision_never_skips_the_build_for_a_dock() {
        let now = Instant::now();
        let soon = now + std::time::Duration::from_millis(1);
        let dock = key((10, 20, 300, 40), 20, 80, 50, &[]);
        let backing = backing_at(dock.clone(), now);
        // A Dock moved under the cache has no bounded-reuse path: it captures.
        let mut moved = dock.clone();
        moved.rect.0 += 1;
        assert_eq!(
            reuse_decision(Some(&backing), &moved, true, soon),
            Reuse::NeedElements
        );
        // An unchanged Dock runs the exact stamp or the content refresh, both of which need the scene.
        assert_eq!(
            reuse_decision(Some(&backing), &dock, false, soon),
            Reuse::NeedElements
        );
    }

    fn committed(times: usize) -> CommitCounter {
        let mut commit = CommitCounter::default();
        for _ in 0..times {
            commit.increment();
        }
        commit
    }

    #[test]
    fn opaque_material_without_blur_needs_no_backdrop() {
        assert!(
            !DockMaterial {
                opacity: 100,
                blur: 0
            }
            .needs_backdrop()
        );
        assert!(
            DockMaterial {
                opacity: 99,
                blur: 0
            }
            .needs_backdrop()
        );
        assert!(
            DockMaterial {
                opacity: 100,
                blur: 40
            }
            .needs_backdrop()
        );
    }

    #[test]
    fn material_round_trips_through_the_packed_static() {
        let translucent = DockMaterial {
            opacity: 80,
            blur: 55,
        };
        set_dock_material(translucent);
        assert_eq!(current_dock_material(), translucent);
        assert!(
            !set_dock_material(translucent),
            "same value is not a change"
        );
        set_dock_material(DockMaterial {
            opacity: 100,
            blur: 0,
        });
    }

    #[test]
    fn first_frame_and_every_key_field_recapture() {
        let scene = vec![((0, 0, 100, 100), committed(1))];
        let base = key((10, 20, 300, 40), 20, 80, 50, &scene);
        assert!(needs_capture(&base, None), "no cached backdrop yet");
        assert!(
            !needs_capture(&base, Some(&base)),
            "identical key reuses the cache"
        );

        let moved = key((11, 20, 300, 40), 20, 80, 50, &scene);
        assert!(needs_capture(&moved, Some(&base)), "dock rect changed");
        let material = key((10, 20, 300, 40), 20, 70, 50, &scene);
        assert!(needs_capture(&material, Some(&base)), "opacity changed");
        let blur = key((10, 20, 300, 40), 20, 80, 60, &scene);
        assert!(needs_capture(&blur, Some(&base)), "blur changed");
        let radius = key((10, 20, 300, 40), 16, 80, 50, &scene);
        assert!(needs_capture(&radius, Some(&base)), "corner radius changed");
        let mut rescaled = key((10, 20, 300, 40), 20, 80, 50, &scene);
        rescaled.scale_milli = 2000;
        assert!(
            needs_capture(&rescaled, Some(&base)),
            "output scale changed"
        );
    }

    #[test]
    fn site_identity_material_and_skip_policy_are_distinct() {
        let rect = (1, 2, 30, 40);
        assert_ne!(BackdropSite::Dock(rect), BackdropSite::Window(1));
        let dock = key(rect, 0, 80, 20, &[]);
        let mut window = dock.clone();
        window.site = BackdropSite::Window(1);
        assert!(needs_capture(&window, Some(&dock)));
        let material = DockMaterial {
            opacity: 80,
            blur: 0,
        };
        assert!(window_needs_backdrop(true, false, material, false));
        assert!(!window_needs_backdrop(false, false, material, false));
        assert!(!window_needs_backdrop(true, true, material, false));
        assert!(!window_needs_backdrop(true, false, material, true));
        assert!(!window_needs_backdrop(
            true,
            false,
            DockMaterial {
                opacity: 100,
                blur: 0
            },
            false
        ));
    }

    #[test]
    fn scene_changes_under_the_dock_recapture_and_nothing_else_does() {
        let base = key(
            (0, 0, 200, 40),
            0,
            80,
            50,
            &[((0, 0, 100, 100), committed(1))],
        );
        // A commit on a window beneath the dock.
        let committed_again = key(
            (0, 0, 200, 40),
            0,
            80,
            50,
            &[((0, 0, 100, 100), committed(2))],
        );
        assert!(needs_capture(&committed_again, Some(&base)));
        // The same window moved under the dock.
        let moved = key(
            (0, 0, 200, 40),
            0,
            80,
            50,
            &[((5, 0, 100, 100), committed(1))],
        );
        assert!(needs_capture(&moved, Some(&base)));
        // A window restacked above another beneath the dock changes the order.
        let two = key(
            (0, 0, 200, 40),
            0,
            80,
            50,
            &[
                ((0, 0, 50, 50), committed(0)),
                ((0, 0, 100, 100), committed(1)),
            ],
        );
        let swapped = key(
            (0, 0, 200, 40),
            0,
            80,
            50,
            &[
                ((0, 0, 100, 100), committed(1)),
                ((0, 0, 50, 50), committed(0)),
            ],
        );
        assert!(needs_capture(&swapped, Some(&two)));
        // A static scene reuses the cache across a full second at 60 frames per second.
        let mut recaptures = 0;
        for _ in 0..60 {
            if needs_capture(&base, Some(&base)) {
                recaptures += 1;
            }
        }
        assert_eq!(recaptures, 0, "a static scene never recaptures");
    }

    #[test]
    fn a_commit_damaging_outside_the_dock_keeps_the_cached_backdrop() {
        let region: Rectangle<i32, Physical> = Rectangle::from_size((200, 40).into());
        let mut cached = vec![((0, 0, 200, 40), committed(1))];
        // The marquee line moves across the desktop beneath the Dock but never inside it.
        let matched = stamp_matches_damage(
            std::slice::from_ref(&region),
            &mut cached,
            std::iter::once(((0, 0, 200, 40), committed(2))),
            |_, _| StampDamage::Rects(vec![Rectangle::new((0, 100).into(), (10, 10).into())]),
        );
        assert!(matched.is_some(), "outside damage must not recapture");
        assert_eq!(cached[0].1, committed(2));
        // The same commit with damage inside the Dock recaptures.
        assert!(
            stamp_matches_damage(
                std::slice::from_ref(&region),
                &mut cached,
                std::iter::once(((0, 0, 200, 40), committed(3))),
                |_, _| StampDamage::Rects(vec![Rectangle::new((10, 10).into(), (10, 10).into())]),
            )
            .is_none()
        );
    }

    #[test]
    fn stamp_matches_needs_the_same_entries_in_the_same_order() {
        let cached = vec![
            ((0, 0, 10, 10), committed(1)),
            ((20, 0, 10, 10), committed(2)),
        ];
        // A cache hit is an exact, ordered match; no allocation is needed to decide it.
        assert!(stamp_matches(cached.iter().copied(), &cached));
        assert!(
            !stamp_matches(cached.iter().copied().take(1), &cached),
            "a missing entry recaptures"
        );
        assert!(
            !stamp_matches(
                cached
                    .iter()
                    .copied()
                    .chain(std::iter::once(((0, 0, 1, 1), committed(3)))),
                &cached
            ),
            "an extra entry recaptures"
        );
        let swapped = [
            ((20, 0, 10, 10), committed(2)),
            ((0, 0, 10, 10), committed(1)),
        ];
        assert!(
            !stamp_matches(swapped.iter().copied(), &cached),
            "restacking recaptures"
        );
        let recommitted = [
            ((0, 0, 10, 10), committed(2)),
            ((20, 0, 10, 10), committed(2)),
        ];
        assert!(
            !stamp_matches(recommitted.iter().copied(), &cached),
            "a commit recaptures"
        );
    }

    fn cheap(owner: CheapOwner, rect: RectKey, times: usize) -> CheapEntry {
        CheapEntry {
            owner,
            rect,
            commit: committed(times),
        }
    }

    #[test]
    fn cheap_stamp_requires_the_same_owners_and_rects_in_order() {
        let region = [Rectangle::<i32, Physical>::new(
            (0, 0).into(),
            (100, 40).into(),
        )];
        let cached = [cheap(CheapOwner::Managed(1), (0, 0, 100, 100), 1)];
        // An identical stamp needs no build.
        let mut stored = cached;
        assert!(cheap_matches(
            &region,
            &mut stored,
            cached.iter().copied(),
            |_, _| StampDamage::None
        ));
        // A moved window changes its rect.
        let mut stored = cached;
        let moved = [cheap(CheapOwner::Managed(1), (10, 0, 100, 100), 1)];
        assert!(!cheap_matches(
            &region,
            &mut stored,
            moved.iter().copied(),
            |_, _| StampDamage::None
        ));
        // Another window at the same rect is not the same owner.
        let mut stored = cached;
        let other = [cheap(CheapOwner::Managed(2), (0, 0, 100, 100), 1)];
        assert!(!cheap_matches(
            &region,
            &mut stored,
            other.iter().copied(),
            |_, _| StampDamage::None
        ));
        // An entry added or removed changes the stamp.
        let mut stored = cached;
        assert!(!cheap_matches(
            &region,
            &mut stored,
            std::iter::empty(),
            |_, _| StampDamage::None
        ));
        let mut stored = cached;
        assert!(!cheap_matches(
            &region,
            &mut stored,
            cached.iter().copied().chain(std::iter::once(cheap(
                CheapOwner::Unmanaged(0),
                (0, 0, 10, 10),
                1
            ))),
            |_, _| StampDamage::None
        ));
        // Restacking swaps owners between positions.
        let mut stored = [
            cached[0],
            cheap(CheapOwner::Unmanaged(0), (0, 0, 10, 10), 1),
        ];
        let swapped = [stored[1], stored[0]];
        assert!(!cheap_matches(
            &region,
            &mut stored,
            swapped.into_iter(),
            |_, _| StampDamage::None
        ));
    }

    #[test]
    fn cheap_stamp_ignores_damage_outside_the_site_and_captures_unknown_damage() {
        let region = [Rectangle::<i32, Physical>::new(
            (0, 0).into(),
            (100, 40).into(),
        )];
        let cached = [cheap(CheapOwner::Unmanaged(0), (0, 0, 100, 100), 1)];
        let recommitted = [cheap(CheapOwner::Unmanaged(0), (0, 0, 100, 100), 2)];
        // A commit whose damage misses the site only advances the stored commit.
        let mut stored = cached;
        assert!(cheap_matches(
            &region,
            &mut stored,
            recommitted.iter().copied(),
            |_, _| StampDamage::Rects(vec![Rectangle::new((0, 100).into(), (10, 10).into())])
        ));
        assert_eq!(stored[0].commit, committed(2));
        // Damage reaching the site needs a capture.
        let mut stored = cached;
        assert!(!cheap_matches(
            &region,
            &mut stored,
            recommitted.iter().copied(),
            |_, _| StampDamage::Rects(vec![Rectangle::new((10, 10).into(), (10, 10).into())])
        ));
        // An unknown damage history is never assumed to miss.
        let mut stored = cached;
        assert!(!cheap_matches(
            &region,
            &mut stored,
            recommitted.iter().copied(),
            |_, _| StampDamage::Unknown
        ));
        assert_eq!(
            stored[0].commit,
            committed(1),
            "a failed check does not advance"
        );
        // A commit that changed no pixels advances without a capture.
        let mut stored = cached;
        assert!(cheap_matches(
            &region,
            &mut stored,
            recommitted.iter().copied(),
            |_, _| StampDamage::None
        ));
        assert_eq!(stored[0].commit, committed(2));
    }
}
