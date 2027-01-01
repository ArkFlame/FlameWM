//! Frame composition: layer surfaces, windows with server-side titlebars, popups, frame callbacks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::colour_filter::{ColourFilter, effective_matrix};
use flamewm_api::settings::ZOOM_LEVEL_MIN;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::{GlesMapping, GlesTexProgram, GlesTexture};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::utils::{CommitCounter, RendererSurfaceStateUserData};
use smithay::backend::renderer::{Bind, ExportMem, Offscreen};
use smithay::backend::winit::WinitGraphicsBackend;
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::desktop::{PopupManager, layer_map_for_output};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::render_elements;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::Layer;

mod backdrop;
mod backdrop_tiles;
mod backing_element;
#[cfg(test)]
mod bench_elements;
mod blue_light_element;
mod blur;
mod dock_backdrop;
mod gpu_blur;
pub(crate) use dock_backdrop::backdrop_captures;
pub(crate) mod stage_timers;

/// Smithay `GpuManager`/`MultiRenderer` facade for multi-GPU setups; the single-GPU
/// GlowRenderer path stays the default and is unchanged without the `drm` feature.
#[cfg(feature = "drm")]
pub(crate) mod multi_gpu;

/// Whether the scene can be painted by the multi renderer. Glow-only chrome (backdrop, outline,
/// dock, popup-tile textures) keeps the frame on `GlowRenderer`. Per-window titlebars are not
/// checked here: `multi_gpu::offload_elements` walks the visible windows and bails only when one
/// would draw a titlebar (audit S1), so a chrome-free output offloads even while other windows
/// still hold cached bars.
#[cfg(feature = "multi-gpu")]
pub(crate) fn offload_scene_safe(state: &crate::state::State) -> bool {
    let decorations = state.decorations.borrow();
    decorations.desktops.is_empty()
        && decorations.surfaces.is_empty()
        && decorations.docks.is_empty()
        && decorations.rings.is_empty()
        && !decorations.shadows.is_enabled()
}

mod overview_paint;
mod screencopy_readback;
mod shadow;
mod switcher_thumbs;
mod titlebar;
mod transition_overlay;
pub use screencopy_readback::collect_screencopy;
pub(crate) use screencopy_readback::{fail_screencopy_in_flight, screencopy_in_flight};
pub use switcher_thumbs::serve_switcher_thumbs;
pub(crate) use titlebar::{premultiplied_argb_bytes, put};

pub(crate) use backdrop::*;
pub(crate) use dock_backdrop::*;
pub use titlebar::*;

use crate::chrome_buttons::Feedback;
use crate::clip::RoundedSurfaceElement;
use crate::model::{Button, Hit, Managed, Mode, Rect, TITLEBAR_HEIGHT, WindowId};
use crate::session_lock::Screen;
use crate::state::State;
use crate::state::transition;
use flamewm_image_core::blur::{BlurScratch, frosted_backdrop_append};
use flamewm_image_core::{Rect as ImageRect, RgbaImage};
use flamewm_render_core::outline;
use flamewm_skin::recipes::decoration::DecorationStyle;
use flamewm_skin::recipes::window_chrome::{self as chrome, WindowControlRole};

render_elements! {
    pub Elem<=GlowRenderer>;
    Solid=SolidColorRenderElement,
    BlueLight=blue_light_element::BlueLightElement,
    Surface=WaylandSurfaceRenderElement<GlowRenderer>,
    Rounded=RoundedSurfaceElement,
    Memory=MemoryRenderBufferRenderElement<GlowRenderer>,
    Backing=backing_element::RoundedMemoryElement,
    GpuBackdrop=gpu_blur::GpuBackdropElement,
    Translucent=backdrop::TranslucentPopupElement,
    Animated=transition_overlay::AnimatedSurface,
}

/// Monotonic scene generation of the nested winit paint path. Every path that changes the scene
/// below the cursor funnels through `State::request_paint`, which sets `scene_dirty`; the frame
/// that observes the flag bumps this counter once. A cursor-only paint reuses the previous element
/// list only while its cached generation still matches. The counter lives here rather than in
/// `State` because the render module does not own that type.
static SCENE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn bump_scene_generation() -> u64 {
    SCENE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

fn scene_generation() -> u64 {
    SCENE_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// The last full desktop scene. The first `cursor_len` entries are the topmost cursor elements,
/// replaced on every paint; the rest are window, decoration, backdrop and overlay elements from
/// the frame that last bumped [`SCENE_GENERATION`].
struct SceneCache {
    generation: u64,
    /// `WindowModel` revision at build time (`state.model.revision()`): the DRM cache's
    /// model-owned stamp input, bumped by every model mutator that actually changed
    /// window/workspace state. Checked even when `scene_dirty` is clear, so a mutation
    /// that reached the paint loop without setting that flag cannot be spliced into by
    /// a cursor-only frame (the DRM `stamp_matches` precedent in `drm/mod.rs`).
    model_revision: u64,
    /// `State` stamp generation at build time (`state.stamp_generation()`): output size,
    /// layout/scale rows, Dock rows and the flat-glass flag are bumped into it at their
    /// assign sites. Checked like `model_revision` above.
    stamp_generation: u64,
    /// Flat-glass flag at build time; compared exactly as a backstop if the stamp
    /// generation site is ever missed (the DRM exact-compare row).
    flat: bool,
    /// Blue-light veil key at build time ([`blue_light_stamp`]): the veil is a cached-scene
    /// element whose colour derives from settings state written outside the model/stamp
    /// funnels, so it is compared exactly like `flat` rather than trusting `scene_dirty`.
    veil: u64,
    size: Size<i32, Physical>,
    scale: f64,
    host_draws_pointer: bool,
    cursor_len: usize,
    elements: Vec<Elem>,
    /// The rubber band's slice, so a band move splices it instead of rebuilding the scene.
    ring: SceneRing,
}

thread_local! {
    /// The nested event loop is single-threaded. A thread-local keeps the cache out of `State`,
    /// which this module does not own. Frames that are not a desktop composite drop it.
    static WINIT_SCENE: RefCell<Option<SceneCache>> = const { RefCell::new(None) };
}

/// Opaque black: the never-white colour of the first frames, before any wallpaper surface exists.
pub(crate) const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// Opaque colour of the compositor's stand-in lock cover. An output without a client surface
/// clears to this tone, so no window behind the lock can show through.
const LOCK_COVER: [f32; 4] = CLEAR;

/// Which logical solid a stable element stands for. The key decides element identity across scene
/// builds: the same key keeps the same smithay `Id`, so an unchanged rect is not fully damaged.
#[derive(Clone, PartialEq, Eq, Hash)]
enum SolidKey {
    /// The frame body painted under one decorated window.
    Backdrop(WindowId),
    /// The rows of that body inside the top corner arcs, inset so the arcs stay transparent.
    BackdropTop(WindowId),
    /// Likewise for the bottom corner arcs.
    BackdropBottom(WindowId),
    /// The stand-in lock cover of an output, keyed by its connector and physical size.
    LockCover(String, i32, i32),
    /// The blue-light veil of an output, keyed by its connector and physical size.
    BlueLight(String, i32, i32),
    /// The brightness overlay dim of an output without a gamma table, keyed like the veil.
    VeilDim(String, i32, i32),
    /// One letterbox bar of a fitted fullscreen window, by its index in `window_letterbox_bars`.
    Letterbox(WindowId, u8),
    /// The Present Windows overview's dim backdrop, keyed by the output's physical size.
    OverviewBackdrop(i32, i32),
    /// One edge of the highlight ring around an overview thumbnail: its grid index and the edge (0..4).
    OverviewRing(usize, u8),
}

/// Upper bound on cached solid identities. A decorated window owns three keys (body plus two arc
/// strips) and each output adds a lock-cover and a blue-light key. 128 leaves room for roughly forty
/// decorated windows and many transient output sizes, while keeping this per-thread map small.
const MAX_SOLID_SLOTS: usize = 128;

/// Identity and commit counter of one stable solid, kept between scene builds.
struct SolidSlot {
    id: Id,
    commit: CommitCounter,
    geometry: Rectangle<i32, Physical>,
    color: [f32; 4],
    /// Monotonic stamp of the last `stable_solid` call for this key, used for LRU eviction.
    last_used: u64,
}

/// The slot map and the access clock that stamps each `stable_solid` call.
struct SolidSlotCache {
    slots: HashMap<SolidKey, SolidSlot>,
    seq: u64,
}

thread_local! {
    /// Stable solids, one slot per key. The compositor paints on one thread, as `WINIT_SCENE` does.
    static SOLID_SLOTS: RefCell<SolidSlotCache> =
        RefCell::new(SolidSlotCache { slots: HashMap::new(), seq: 0 });
}

/// A solid element that keeps its `Id` for as long as its key lives. The commit counter advances only
/// when the geometry or colour differs from the last build, so an unchanged solid reports no damage;
/// a changed one reports its whole rect, as a fresh element did before. Pixels are unchanged. The
/// cache is bounded: an evicted key is simply re-created on its next use by this same path.
fn stable_solid(
    key: SolidKey,
    geometry: Rectangle<i32, Physical>,
    color: [f32; 4],
) -> SolidColorRenderElement {
    SOLID_SLOTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        // A u64 stamp cannot realistically run out, so the clock only saturates.
        cache.seq = cache.seq.saturating_add(1);
        let seq = cache.seq;
        let slots = &mut cache.slots;
        let (id, commit) = {
            let slot = slots.entry(key).or_insert_with(|| SolidSlot {
                id: Id::new(),
                commit: CommitCounter::default(),
                geometry,
                color,
                last_used: seq,
            });
            slot.last_used = seq;
            if slot.geometry != geometry || slot.color != color {
                slot.commit.increment();
                slot.geometry = geometry;
                slot.color = color;
            }
            (slot.id.clone(), slot.commit)
        };
        // Evict only after a new key crosses the bound. Hits refresh `last_used` above, preserving
        // hot identities under churn; an evicted key is recreated with the same pixels next time.
        if slots.len() > MAX_SOLID_SLOTS {
            let lru = slots
                .iter()
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| key.clone());
            if let Some(lru) = lru {
                slots.remove(&lru);
            }
        }
        SolidColorRenderElement::new(id, geometry, commit, color, Kind::Unspecified)
    })
}

/// One opaque full-area element. Used for outputs the lock client did not give a surface for.
/// Takes the name by value so a caller that already owns `Output::name()`'s `String` moves it
/// into the cache key instead of allocating a second copy per painted frame.
fn solid_lock_cover(output: impl Into<String>, rect: Rectangle<i32, Physical>) -> Elem {
    Elem::Solid(stable_solid(
        SolidKey::LockCover(output.into(), rect.size.w, rect.size.h),
        rect,
        LOCK_COVER,
    ))
}

/// Physical rectangle an opaque cover fills on one output. Falls back to the compositor's output
/// size until the output advertises a mode. Pure so the every-output rule is unit-tested.
fn lock_placeholder_rect(
    mode_size: Option<Size<i32, Physical>>,
    fallback: Size<u32, Logical>,
    scale: f64,
) -> Rectangle<i32, Physical> {
    let size: Size<i32, Physical> = mode_size.unwrap_or_else(|| {
        Size::from((
            (f64::from(fallback.w) * scale).round() as i32,
            (f64::from(fallback.h) * scale).round() as i32,
        ))
    });
    Rectangle::from_size(size)
}

/// The cover an output shows when no live lock surface is bound to it.
fn lock_cover_placeholder(state: &State, output: &smithay::output::Output) -> Elem {
    let scale = output.current_scale().fractional_scale();
    solid_lock_cover(
        output.name(),
        lock_placeholder_rect(
            output.current_mode().map(|mode| mode.size),
            state.lock_size(),
            scale,
        ),
    )
}

// Shared Xephyr skin metrics and palette, never per-backend coloured-square placeholders.
/// Titlebar fill from `surface::titlebar_fill`, packed as `alpha << 24 | rgb`. Opaque until the committed
/// settings arrive, so nothing paints translucent first; then `reduceTransparency` (default off) decides.
static TITLEBAR_FILL: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0xff00_0000 | flamewm_ui_core::glass::STANDARD_RGB);
/// Desktop blur percent from `surface::surface_blur_percent`; 0 when flat.
static DESKTOP_BLUR_PERCENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// `reduceTransparency` as last committed. When set, no desktop blur is captured and no surface
/// takes a backdrop: every material is opaque, so the blur has nothing to show. It starts `true` only
/// until the first settings commit (see the opaque-before-settings rule above). The default is off.
static GLASS_FLAT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Blur radius at 100% surface blur. Same value as the X11 `MAX_BLUR_RADIUS_PX` (render-x11).
const MAX_BLUR_RADIUS_PX: f32 = 24.0;
/// Corner radius, logical px, of a native `xdg_popup`'s blurred tile. An `xdg_popup` cannot publish a
/// radius the way an X11 menu does (`_FLAMEWM_DOCK_CORNER_RADIUS`, the one atom the WM reads for every
/// override-redirect window), so the WM supplies the shipped Rounded
/// popup radius. A client whose corners are rounder than this would show blur past its own arc.
const NATIVE_POPUP_RADIUS_PX: u32 = 12;

/// `appearance=light` from the committed settings snapshot, written by `sync_chrome_settings`.
/// Read by the titlebar paint path so the material and its ink follow one appearance.
static TITLEBAR_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records the snapshot's appearance. Returns whether it changed, so the caller drops cached bars.
pub(crate) fn set_titlebar_light(light: bool) -> bool {
    TITLEBAR_LIGHT.swap(light, std::sync::atomic::Ordering::Relaxed) != light
}

/// `titlebarButtonStyle` is square, from the committed settings snapshot (`sync_chrome_settings`).
/// Unset or any other value is the circle default, as on X11.
static TITLEBAR_SQUARE_BUTTONS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Records the button style. Returns whether it changed, so the caller drops cached bars.
pub(crate) fn set_titlebar_button_shape(
    shape: flamewm_skin::recipes::decoration::ButtonShape,
) -> bool {
    let square = shape == flamewm_skin::recipes::decoration::ButtonShape::Square;
    TITLEBAR_SQUARE_BUTTONS.swap(square, std::sync::atomic::Ordering::Relaxed) != square
}

/// Button shape the titlebar paint path draws, as last committed.
pub(crate) fn titlebar_button_shape() -> flamewm_skin::recipes::decoration::ButtonShape {
    if TITLEBAR_SQUARE_BUTTONS.load(std::sync::atomic::Ordering::Relaxed) {
        flamewm_skin::recipes::decoration::ButtonShape::Square
    } else {
        flamewm_skin::recipes::decoration::ButtonShape::Circle
    }
}

/// Titlebar material for one appearance: the shipped Dark glass, or the Light panel token.
pub(crate) const fn titlebar_material(light: bool) -> u32 {
    if light {
        flamewm_skin::palette::LIGHT_PANEL.0
    } else {
        flamewm_skin::recipes::decoration::DEFAULT_SURFACE_RGB.0
    }
}

/// Title and control ink for one appearance's titlebar material, picked by contrast like the X11
/// frame (`ChromeTokens::ink`).
pub(crate) fn ink_for_material(light: bool) -> flamewm_skin::palette::Palette {
    flamewm_skin::palette::ink_palette_on(flamewm_skin::palette::Rgb(titlebar_material(light)))
}

/// Whether a window's titlebar element is drawn into a scene. A desktop capture leaves it out: each
/// bar samples that capture beneath itself, so a copy of its own fill inside the capture is tinted
/// again on top, which is why the bar read darker than the window body.
pub(crate) const fn titlebar_joins_scene(capture: bool) -> bool {
    !capture
}

/// Window casts stay in the live scene but must not enter a desktop capture: a titlebar's own
/// shadow is otherwise blurred back over the translucent bar from its client-edge side.
pub(crate) const fn shadow_joins_scene(capture: bool) -> bool {
    !capture
}

/// Material the bar paints right now.
pub(crate) fn current_titlebar_material() -> u32 {
    titlebar_fill().0
}

/// Records the shared glass fill, blur percent and flat flag. Returns whether the fill or the blur
/// percent changed, so the caller invalidates the cached bars and repaints. A blur-only change used to
/// return `false`, which skipped that repaint.
pub(crate) fn set_glass_fill(rgb: u32, alpha: u8, blur_percent: u8, flat: bool) -> bool {
    let packed = (u32::from(alpha) << 24) | (rgb & 0x00ff_ffff);
    let fill_changed = TITLEBAR_FILL.swap(packed, std::sync::atomic::Ordering::Relaxed) != packed;
    let blur_changed = DESKTOP_BLUR_PERCENT
        .swap(blur_percent, std::sync::atomic::Ordering::Relaxed)
        != blur_percent;
    GLASS_FLAT.store(flat, std::sync::atomic::Ordering::Relaxed);
    fill_changed || blur_changed
}

/// Titlebar `(rgb, alpha)` as committed by `set_glass_fill`.
pub(crate) fn titlebar_fill() -> (u32, u8) {
    let packed = TITLEBAR_FILL.load(std::sync::atomic::Ordering::Relaxed);
    (packed & 0x00ff_ffff, (packed >> 24) as u8)
}

/// Whether `reduceTransparency` is on, making glass flat. Off is the schema default.
pub(crate) fn glass_flat() -> bool {
    GLASS_FLAT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Exact blue-light veil key for the primary scene cache: intensity and veil presence.
/// colour is a pure function of the intensity (`flamewm_api::blue_light::overlay_rgba`), and
/// the settings mirror writes the intensity straight into `State` with no model-revision or
/// stamp-generation bump, so the reuse gate compares this key exactly (the `flat` backstop
/// precedent) instead of trusting that every write also funnels through `scene_dirty`.
///
/// The intensity and presence flag occupy disjoint lanes.
fn blue_light_stamp(state: &State) -> u64 {
    u64::from(state.blue_light_intensity)
        | if state.blue_light_veil_for(&state.output) {
            1u64 << 32
        } else {
            0
        }
        | (state.output_brightness.revision() & 0x3fff_ffff) << 33
}

/// Title and control ink for the titlebar material this backend paints now.
pub(crate) fn titlebar_ink() -> flamewm_skin::palette::Palette {
    ink_for_material(TITLEBAR_LIGHT.load(std::sync::atomic::Ordering::Relaxed))
}

/// Warms the titlebar glyph cache once per (glyph edge, titlebar material), so the first hover, press
/// or theme switch never rasterises an SVG on the frame path. Repeated frames find the key unchanged
/// and do no work.
fn prewarm_chrome_glyphs() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static WARMED: AtomicU64 = AtomicU64::new(u64::MAX);
    let edge = crate::chrome_buttons::glyph_edge();
    let key = (u64::from(edge) << 1) | u64::from(TITLEBAR_LIGHT.load(Ordering::Relaxed));
    if WARMED.swap(key, Ordering::Relaxed) != key {
        // The SVG rasterisation runs on a worker, like the titlebar font; a glyph the worker has not
        // reached yet is still rasterised on demand, so a frame never waits on the worker.
        let spawned = std::thread::Builder::new()
            .name("chrome-glyph-prewarm".to_owned())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                crate::chrome_buttons::prewarm_glyphs(edge);
            });
        if spawned.is_err() {
            crate::chrome_buttons::prewarm_glyphs(edge);
        }
    }
}

const BORDER: u32 = flamewm_skin::recipes::window_chrome::WINDOW_CHROME.border.0;

/// Physical pixel of a logical coordinate at `scale`; identity at 1.0.
pub(crate) fn physical_point(x: i32, y: i32, scale: f64) -> Point<i32, Physical> {
    (
        (f64::from(x) * scale).round() as i32,
        (f64::from(y) * scale).round() as i32,
    )
        .into()
}

/// Project a layout-space point into an output before rounding to device pixels.
#[cfg(feature = "multi-gpu")]
pub(crate) fn output_local_point(x: i32, y: i32, output: Rect, scale: f64) -> Point<i32, Physical> {
    physical_point(
        x.saturating_sub(output.x),
        y.saturating_sub(output.y),
        scale,
    )
}

/// A logical corner radius in physical pixels at `scale`; identity at 1.0.
fn physical_radius(radius: u8, scale: f64) -> u8 {
    (f64::from(radius) * scale).round().min(f64::from(u8::MAX)) as u8
}

/// The rounded silhouette radii of a managed client's root surface, in physical pixels at `scale`.
/// Shared by the window walk and the minimize path, so both clip the same corners.
fn client_silhouette_radii(managed: &Managed, scale: f64) -> [u8; 4] {
    let radii = if managed.client_side {
        // The client draws its own rounded frame, but its backdrop must still leave
        // those corner squares transparent for the scene behind it to show through.
        client_corner_radii_for(
            managed.mode,
            false,
            managed.rect.w,
            managed.rect.h,
            DecorationStyle::Rounded,
        )
    } else {
        client_corner_radii(managed, managed.titlebars)
    };
    radii.map(|radius| physical_radius(radius, scale))
}

/// A floating taskbar's band `(x, y, w, h)` in X pixels, as element-local physical pixels. `scale` is the
/// factor the element is drawn at per X pixel (`output scale / XWayland client scale`). The Dock's element
/// origin is its window origin, so the band needs no offset.
pub(crate) fn dock_band_physical(band: [u32; 4], scale: f64) -> [i32; 4] {
    band.map(|value| (f64::from(value) * scale).round() as i32)
}

/// Physical rectangle of a decorated client's body: the logical client rect rounded like surfaces.
pub(crate) fn client_backdrop_rect(rect: Rect, scale: f64) -> Rectangle<i32, Physical> {
    let origin = physical_point(rect.x, rect.y, scale);
    let end = physical_point(rect.x + rect.w, rect.y + rect.h, scale);
    Rectangle::new(origin, (end.x - origin.x, end.y - origin.y).into())
}

/// Device px a blurred backdrop reads beyond its own rect, at the strongest blur (100%, the cap of
/// `blur_percent_from_px`). The frosted pass pads `2 * radius` stored texels, and one stored texel spans
/// `DESKTOP_SCALE` device px. One more stored texel covers the edge block the reduction averages in.
pub(crate) fn blur_reach_px(scale: f64) -> i32 {
    let stored = 2.0 * f64::from(MAX_BLUR_RADIUS_PX) * scale / backdrop::DESKTOP_SCALE as f64;
    (stored.ceil() as i32 + 1) * backdrop::DESKTOP_SCALE as i32
}

/// The physical rect a backdrop sampler reads: its device rect grown by the blur reach on every side.
/// A blurred tile is built from capture texels beyond its own rect, so a pixel change in that margin
/// makes the tile stale, and the pixel-only patch gate must see it.
pub(crate) fn sampler_rect(rect: Rect, scale: f64) -> Rectangle<i32, Physical> {
    let device = client_backdrop_rect(rect, scale);
    let reach = blur_reach_px(scale);
    Rectangle::new(
        (device.loc.x - reach, device.loc.y - reach).into(),
        (device.size.w + 2 * reach, device.size.h + 2 * reach).into(),
    )
}

/// Layout-space physical origin of the desktop capture: the primary output's top-left. The capture
/// texture is one primary-sized frame, so a layout-space device point minus this origin is a texel
/// of it. It is the same origin the scene is relocated by when the capture is rendered
/// (`backdrop::start_capture`), so the two always agree.
pub(crate) fn capture_origin(primary: Rect, scale: f64) -> Point<i32, Physical> {
    physical_point(primary.x, primary.y, scale)
}

/// Layout-space physical rect the desktop capture covers: the primary output, `size` physical px.
/// A consumer rect outside it has no texel to read.
pub(crate) fn capture_bounds(
    primary: Rect,
    scale: f64,
    size: Size<i32, Physical>,
) -> Rectangle<i32, Physical> {
    Rectangle::new(capture_origin(primary, scale), size)
}

/// Device rect of a layout-space logical `rect` in the desktop capture's texel frame (see
/// [`capture_origin`]). A rect on another output lands outside the primary-sized capture.
#[cfg(test)]
pub(crate) fn capture_local_rect(
    rect: Rect,
    primary: Rect,
    scale: f64,
) -> Rectangle<i32, Physical> {
    let device = client_backdrop_rect(rect, scale);
    let origin = capture_origin(primary, scale);
    Rectangle::new(
        (device.loc.x - origin.x, device.loc.y - origin.y).into(),
        device.size,
    )
}

/// The extent the frame body covers: the client's committed size when it is smaller than the
/// configured rect. A cell-grid client (foot at 125%) draws its grid and leaves the rest of the
/// configured rect empty; a body painted to the configured extent showed an opaque band below and
/// right of the window. Never grows past the rect, and keeps the rect before the first buffer.
fn body_extent(rect: Rect, drawn: Option<(i32, i32)>) -> Rect {
    match drawn {
        Some((w, h)) => Rect {
            w: rect.w.min(w),
            h: rect.h.min(h),
            ..rect
        },
        None => rect,
    }
}

/// The rect a window's blurred backdrop covers: the committed body, like the frame body painted
/// under the client (see [`body_extent`]), not the configured rect. A blur over the configured rect
/// read the desktop behind space the client never drew.
fn window_backdrop_rect(rect: Rect, surface: &WlSurface) -> Rect {
    body_extent(rect, drawn_surface_size(surface))
}

/// Solid frame body in the window material, painted under a client that may not fill its rect.
///
/// The body is cut out of the rounded corner squares (`radii`: top-left, top-right, bottom-right,
/// bottom-left, physical px): a full rectangle painted black pixels outside the arcs, where the
/// windows and desktop behind the frame must show through. The client's own rounded clip covers
/// the arcs themselves. `body` is the extent from [`window_backdrop_rect`], already mapped to the
/// pose while a transition runs, so its size is taken as it is drawn.
fn client_backdrop(id: WindowId, body: Rect, scale: f64, radii: [u8; 4], out: &mut Vec<Elem>) {
    let rgb = current_titlebar_material() & 0x00ff_ffff;
    let channel = |shift: u32| f32::from(((rgb >> shift) & 0xff) as u8) / 255.0;
    let color = [channel(16), channel(8), channel(0), 1.0];
    let full = client_backdrop_rect(body, scale);
    let [tl, tr, br, bl] = radii.map(i32::from);
    let top = tl.max(tr).min(full.size.h);
    let bottom = bl.max(br).min(full.size.h - top);
    let strip = |y: i32, h: i32, left: i32, right: i32| {
        Rectangle::new(
            (full.loc.x + left, full.loc.y + y).into(),
            ((full.size.w - left - right).max(0), h).into(),
        )
    };
    out.push(Elem::Solid(stable_solid(
        SolidKey::Backdrop(id),
        strip(top, full.size.h - top - bottom, 0, 0),
        color,
    )));
    if top > 0 {
        out.push(Elem::Solid(stable_solid(
            SolidKey::BackdropTop(id),
            strip(0, top, tl, tr),
            color,
        )));
    }
    if bottom > 0 {
        out.push(Elem::Solid(stable_solid(
            SolidKey::BackdropBottom(id),
            strip(full.size.h - bottom, bottom, bl, br),
            color,
        )));
    }
}

fn surface_elements(
    renderer: &mut GlowRenderer,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    x: i32,
    y: i32,
    scale: f64,
) -> Vec<Elem> {
    let location = physical_point(x, y, scale);
    // Collect straight into `Elem` (smithay's `From<WaylandSurfaceRenderElement>` maps each
    // element to `Elem::Surface`), so there is one Vec instead of a render Vec plus a mapped copy.
    render_elements_from_surface_tree::<_, Elem>(
        renderer,
        surface,
        location,
        scale,
        1.0,
        Kind::Unspecified,
    )
}

/// An `XWayland` surface at logical `(x, y)` on an output at `scale`. Its buffer is drawn at
/// `client_scale` device pixels per logical pixel (`XWayland` renders at the largest output scale),
/// so the element is scaled by `scale / client_scale`: one device pixel per X pixel when the output
/// runs at the client scale, and the logical size on any other output. Equal to [`surface_elements`]
/// when the client scale is 1.0. Using `scale` here would apply the output scale to a buffer that
/// already holds device pixels, so the surface came out 1.25x too large and resampled.
fn x11_surface_elements(
    renderer: &mut GlowRenderer,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    x: i32,
    y: i32,
    scale: f64,
    client_scale: f64,
) -> Vec<Elem> {
    render_elements_from_surface_tree::<_, Elem>(
        renderer,
        surface,
        physical_point(x, y, scale),
        smithay::utils::Scale::from(scale / client_scale),
        1.0,
        Kind::Unspecified,
    )
}

/// The logical size smithay draws for a surface tree's root: the `wp_viewport` destination when one is
/// set, else the buffer size. Smithay's element geometry is `view.dst * scale`, so this is the only
/// size a stretch has to be measured against. `None` before the first buffer (no view yet).
pub(crate) fn drawn_surface_size(surface: &WlSurface) -> Option<(i32, i32)> {
    with_states(surface, |states| {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
        let state = data.lock().ok()?;
        state.surface_size().map(|size| (size.w, size.h))
    })
}

/// The per-axis stretch a fullscreen X11 client needs in this frame, measured from what smithay will
/// draw (`drawn_surface_size`), not from the X11 geometry. A viewport already maps the client to the
/// output size (`XWayland`'s emulated resolution), so stretching against the X11 size as well applied
/// the scale twice. `None` for every window that is not fullscreen or already fills its rect.
fn client_stretch(
    state: &State,
    id: crate::model::WindowId,
    _surface: &WlSurface,
    _rect: Rect,
) -> Option<(f64, f64)> {
    // The one fit decision (`State::window_fit`, under `fullscreenScaling`) that pointer input reads too.
    state.window_stretch(id)
}

// Solid black letterbox bars of a fitted fullscreen window. Opaque, painted behind the client rect
// (the client never overlaps them), and keyed per bar so element identity is stable across frames.
thread_local! {
    /// Bar rects of the window being built. Cleared and refilled per window, so the buffer keeps its
    /// capacity across frames instead of allocating a fresh Vec for every fitted window.
    static LETTERBOX_BARS: RefCell<Vec<(i32, i32, i32, i32)>> = const { RefCell::new(Vec::new()) };
}

fn letterbox_elements(state: &State, id: crate::model::WindowId, scale: f64) -> Vec<Elem> {
    const LETTERBOX_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    LETTERBOX_BARS.with(|cell| {
        let mut bars = cell.borrow_mut();
        state.window_letterbox_bars_into(id, &mut bars);
        bars.iter()
            .enumerate()
            .map(|(index, &(x, y, w, h))| {
                let origin = physical_point(x, y, scale);
                let end = physical_point(x + w, y + h, scale);
                let geometry = Rectangle::new(origin, (end.x - origin.x, end.y - origin.y).into());
                let key = SolidKey::Letterbox(id, u8::try_from(index).unwrap_or(u8::MAX));
                Elem::Solid(stable_solid(key, geometry, LETTERBOX_COLOR))
            })
            .collect()
    })
}

/// The output the client elements are drawn into: render space is the layout space, so the origin is
/// (0,0) and the transform is identity. `mode_px` only feeds the transform, which is identity here,
/// so a 1x1 placeholder is exact; the device scale is the render scale.
fn render_output_spec(scale: f64) -> crate::presentation::OutputSpec {
    crate::presentation::OutputSpec {
        origin: crate::presentation::Point::new(0.0, 0.0),
        mode_px: (1, 1),
        scale,
        transform: smithay::utils::Transform::Normal,
    }
}

/// A managed window's client elements. A fullscreen X11 client is stretched over its output rect
/// (per axis, `fullscreen_stretch`) from the size smithay draws, so the scale is applied exactly once;
/// every other client is drawn 1:1. The stretch is the same one input maps through.
fn managed_client_elements(
    state: &State,
    id: crate::model::WindowId,
    renderer: &mut GlowRenderer,
    surface: &WlSurface,
    rect: Rect,
    scale: f64,
) -> Vec<Elem> {
    let Some((sx, sy)) = client_stretch(state, id, surface, rect) else {
        let (gx, gy) = crate::handlers::xdg_window_geometry_offset(surface);
        let client_scale = state.xwayland_client_scale();
        if client_scale != 1.0 && state.is_x11_surface(surface) {
            // XWayland buffers are device pixels: draw them at `scale / client_scale`, 1:1 on the
            // output that runs at the client scale, never resampled.
            return x11_surface_elements(
                renderer,
                surface,
                rect.x - gx,
                rect.y - gy,
                scale,
                client_scale,
            );
        }
        return surface_elements(renderer, surface, rect.x - gx, rect.y - gy, scale);
    };
    // G06 hunk 2: the element origin is the canonical presentation's client (0,0) in device px. Render
    // space is the layout space, so the output sits at the origin and is untransformed; the fallback
    // is the legacy rounding, so the placement is unchanged when no presentation can be built.
    let output = render_output_spec(scale);
    let (ox, oy) = state
        .window_presentation(id, &output)
        .and_then(|presentation| {
            crate::presentation::to_device_px(presentation.client_origin_physical())
        })
        .unwrap_or_else(|| {
            let legacy = physical_point(rect.x, rect.y, scale);
            (legacy.x, legacy.y)
        });
    let location: smithay::utils::Point<i32, smithay::utils::Physical> = (ox, oy).into();
    let bars = letterbox_elements(state, id, scale);
    let tree = render_elements_from_surface_tree::<_, Elem>(
        renderer,
        surface,
        location,
        smithay::utils::Scale::from((scale * sx, scale * sy)),
        1.0,
        Kind::Unspecified,
    );
    // An unfitted or stretch-only window has no bars: the tree's Vec is the answer. Extending an empty
    // bar Vec would allocate a second buffer and copy every element into it, for the same sequence.
    if bars.is_empty() {
        return tree;
    }
    let mut elements = bars;
    elements.extend(tree);
    elements
}

/// Front-to-back element list: Smithay draws the first element on top. Input consumes the same
/// `scene::front_to_back` traversal, so every surface that can visually cover another is tested
/// before the covered owner receives pointer input.
/// Elements for the live lock surface covering `output`, placed at the output's origin. An output
/// without a live surface still gets an opaque placeholder, so every output is covered and none
/// falls back to the desktop while the lock is held.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn output_lock_elements(
    state: &State,
    output: &smithay::output::Output,
    renderer: &mut GlowRenderer,
) -> Vec<Elem> {
    let elements = match state.lock_surface_on(output) {
        Some(surface) => surface_elements(
            renderer,
            surface.wl_surface(),
            0,
            0,
            output.current_scale().fractional_scale(),
        ),
        None => vec![lock_cover_placeholder(state, output)],
    };
    under_veil(brightness_veil(state, output, Point::default()), elements)
}

/// Runs the dead-surface sweep only on a full scene rebuild. Cursor-only paints reuse the cached
/// element list and cannot observe a dead output tag, so they skip the walk exactly as the DRM path
/// does (`drm/mod.rs:931-933`); a later rebuild sees the tag and drops it.
fn sweep_dead_surface_outputs(full_rebuild: bool, sweep: impl FnOnce()) {
    if full_rebuild {
        sweep();
    }
}

/// One managed window's client elements inside a built element list. `start..end` are absolute indices
/// when recorded; a cached scene stores them relative to the end of its cursor slice (see `relative_run`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClientRun {
    pub(crate) id: crate::model::WindowId,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// Who emitted a scene sampler. The owner is the stack identity the fast-path gate compares: a
/// backdrop samples only the scene beneath its site, so only a sampler owned by something stacked
/// above the changed window can reach it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SamplerOwner {
    /// A managed window's own backdrop, noted right after its client run.
    Window(crate::model::WindowId),
    /// A managed window's titlebar blur. It is pushed after the titlebar element, one slot past the client
    /// run, so it is not held to the run's span the way a window backdrop is. It gates like `Window`.
    Titlebar(crate::model::WindowId),
    /// A Dock tile, by index into `State::unmanaged`.
    Dock(usize),
    /// An override-redirect popup's blurred-desktop tile, by index into `State::unmanaged`. The tile
    /// sits above every window it covers, so a commit beneath it must refuse the pixel-only fast path.
    Popup(usize),
    /// A native `xdg_popup`'s blurred-desktop tile. It is always in the popup layer, never `below`, so it
    /// sits above every window it covers; the element index decides which commits beneath it reach it.
    NativePopup,
    /// A capture-built site the walk did not note (no stack identity available).
    Unknown,
}

/// One recorded backdrop sampler: who owns it, where its elements start in the built list (relative to the
/// end of the cursor slice, like [`ClientRun`]; `None` when a capture-built site recorded only a rect), and
/// the physical rect it samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SceneSampler {
    pub(crate) owner: SamplerOwner,
    pub(crate) element: Option<usize>,
    pub(crate) rect: Rectangle<i32, Physical>,
}

/// What a full build records next to its elements: each window's client run, and whether anything in the
/// scene samples the scene beneath it (a window or dock backdrop), with the owner, element index and
/// physical rect of each such sampler. A pixel patch is unsafe only when the changed window's rect meets
/// a sampler that can reach it (or when a sampler was recorded without a rect, the conservative
/// fallback): a side-by-side change far from every reachable sampler leaves each cached backdrop
/// pixel-identical, so the patch stays legal.
#[derive(Default, Debug)]
pub(crate) struct SceneRuns {
    pub(crate) runs: Vec<ClientRun>,
    pub(crate) sampled: bool,
    pub(crate) samplers: Vec<SceneSampler>,
    /// Cursor slice length at build time. Sampler element indices are stored relative to it (like
    /// `ClientRun`), so a cursor-only paint that swaps a cursor slice of another length keeps them
    /// aligned with `absolute_run`.
    cursor_len: usize,
    /// Absolute index range of the rubber band's slot: the band's elements when one was emitted, else an
    /// empty range at the point it would take (hidden or locked). `None` when the walk placed no slot.
    pub(crate) ring: Option<std::ops::Range<usize>>,
}

impl SceneRuns {
    /// The band slice this walk recorded, relative to the cursor slice, as a cached scene keeps it.
    /// A hidden walk still yields a placed slot, so the band can splice in later.
    pub(crate) fn scene_ring(&self, cursor_len: usize, key: Option<RingKey>) -> SceneRing {
        match &self.ring {
            Some(slot) => SceneRing {
                span: relative_span(slot.clone(), cursor_len),
                key,
                placed: true,
            },
            None => SceneRing {
                key,
                ..SceneRing::default()
            },
        }
    }
}

thread_local! {
    /// Set only for the duration of `build_elements_recorded`; the walk notes into it.
    static SCENE_RUNS: RefCell<Option<SceneRuns>> = const { RefCell::new(None) };
}

fn note_ring(start: usize, end: usize) {
    SCENE_RUNS.with(|slot| {
        if let Some(recorded) = slot.borrow_mut().as_mut() {
            recorded.ring = Some(start..end);
        }
    });
}

fn note_client_run(id: crate::model::WindowId, start: usize, end: usize) {
    SCENE_RUNS.with(|slot| {
        if let Some(recorded) = slot.borrow_mut().as_mut() {
            recorded.runs.push(ClientRun { id, start, end });
        }
    });
}

fn note_scene_sampled(owner: SamplerOwner, element: usize, rect: Rectangle<i32, Physical>) {
    SCENE_RUNS.with(|slot| {
        if let Some(recorded) = slot.borrow_mut().as_mut() {
            let cursor_len = recorded.cursor_len;
            recorded.sampled = true;
            recorded.samplers.push(SceneSampler {
                owner,
                // Relative to the cursor slice, exactly like `ClientRun`: a cursor-only paint may
                // splice a cursor slice of another length in front of every other element.
                element: Some(element.saturating_sub(cursor_len)),
                rect,
            });
        }
    });
}

/// Popup blur tiles held back while the walk is still inside the popup layer. A tile must sit above the
/// windows beneath its popup and below every popup beneath it: a submenu's opaque tile pushed straight
/// after its own elements would cover its parent menu. The walk is front to back and stacking order is
/// the walk order, so every lower popup comes before the first non-popup item and every window beneath
/// the popup comes after it. Releasing at that item puts each tile exactly between the two.
/// Known limit: a window stacked between two popups releases the upper tile above the lower popup, so the
/// lower popup is covered where the upper tile overlaps it. Only a clipped tile could keep both.
struct PopupTiles<T> {
    held: Vec<(SamplerOwner, Rectangle<i32, Physical>, T)>,
}

impl<T> Default for PopupTiles<T> {
    fn default() -> Self {
        Self { held: Vec::new() }
    }
}

impl<T> PopupTiles<T> {
    fn hold(&mut self, owner: SamplerOwner, rect: Rectangle<i32, Physical>, tile: T) {
        self.held.push((owner, rect, tile));
    }

    /// Pushes every held tile in the order it was held, recording each sampler at the slot it takes.
    fn release(&mut self, out: &mut Vec<T>) {
        for (owner, rect, tile) in self.held.drain(..) {
            note_scene_sampled(owner, out.len(), rect);
            out.push(tile);
        }
    }
}

/// Whether a pixel change inside `changed` (physical px) can reach a pixel a sampled scene build
/// read. `sampled` with no recorded samplers keeps the old whole-scene refusal.
pub(crate) fn sampled_blocks(
    sampled: bool,
    samplers: &[SceneSampler],
    changed: Rectangle<i32, Physical>,
) -> bool {
    sampled
        && (samplers.is_empty()
            || samplers.iter().any(|sampler| {
                let rect = sampler.rect;
                changed.loc.x < rect.loc.x + rect.size.w
                    && rect.loc.x < changed.loc.x + changed.size.w
                    && changed.loc.y < rect.loc.y + rect.size.h
                    && rect.loc.y < changed.loc.y + changed.size.h
            }))
}

/// Converts an absolute run into one relative to the end of the cursor slice, so it stays valid when a
/// cursor-only paint swaps a cursor slice of a different length.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn relative_run(run: ClientRun, cursor_len: usize) -> ClientRun {
    ClientRun {
        start: run.start.saturating_sub(cursor_len),
        end: run.end.saturating_sub(cursor_len),
        ..run
    }
}

/// The absolute index range of a relative run, given the cursor slice length in front of it now.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn absolute_run(run: ClientRun, cursor_len: usize) -> std::ops::Range<usize> {
    cursor_len + run.start..cursor_len + run.end
}

/// What the rubber band looked like when a scene was built: its shown rect and the desktop origin it
/// sits over. A cached scene compares it with the band now, so a move, resize or hide splices only the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RingKey {
    pub(crate) rect: crate::model::Rect,
    pub(crate) origin: (i32, i32),
}

/// The rubber band's slice of a cached scene. `span` is stored relative to the end of the cursor slice,
/// like [`ClientRun`]; it is empty when no band element was built, and then its start is the slot the
/// band takes when it appears. `placed` is true once a walk recorded that slot; only a default ring is
/// unplaced. `key` is `None` while hidden.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SceneRing {
    pub(crate) span: std::ops::Range<usize>,
    pub(crate) key: Option<RingKey>,
    pub(crate) placed: bool,
}

/// What a cached scene needs for the band as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingPlan {
    /// The cached slice already shows the band as it is now.
    Keep,
    /// Only the band changed (moved, resized, shown or hidden): its elements are rebuilt and spliced
    /// over the cached slice, and every later run shifts with the length change.
    Splice,
    /// The band appeared where the cached scene holds no slice: only a full build can place it.
    Full,
}

/// The band as it must be drawn now. `None` while hidden or under the session lock, the same
/// condition the scene walk uses to emit it.
pub(crate) fn ring_key(state: &State) -> Option<RingKey> {
    let rect = state.desktop_marquee.shown_rect()?;
    (!state.session_locked).then(|| RingKey {
        rect,
        origin: crate::marquee::desktop_origin(state),
    })
}

/// The band's elements now, as the scene walk would emit them. Empty while [`ring_key`] is `None`.
pub(crate) fn ring_elements(state: &State, renderer: &mut GlowRenderer) -> Vec<Elem> {
    if ring_key(state).is_none() {
        return Vec::new();
    }
    state.desktop_marquee.elements(
        renderer,
        state.output_scale(),
        crate::marquee::desktop_origin(state),
    )
}

/// The plan for a cached scene's band slice given the band now. Equal keys keep the slice. A change
/// splices into the placed slot, whether that slot holds a drawn band or is empty (a band that was
/// hidden, or is now hidden). Only an unplaced ring, which no walk recorded, needs a full build,
/// because only the walk knows where the desktop layer starts.
pub(crate) fn ring_plan(cached: &SceneRing, now: Option<RingKey>) -> RingPlan {
    if cached.key == now {
        RingPlan::Keep
    } else if cached.placed || now.is_none() {
        RingPlan::Splice
    } else {
        RingPlan::Full
    }
}

/// Converts an absolute span (as recorded) into one relative to the end of the cursor slice.
pub(crate) fn relative_span(
    span: std::ops::Range<usize>,
    cursor_len: usize,
) -> std::ops::Range<usize> {
    span.start.saturating_sub(cursor_len)..span.end.saturating_sub(cursor_len)
}

/// Replaces the band slice of a cached list with `replacement` in place. The prefix (cursor and
/// everything before the band) and the suffix keep their elements and so their element `Id`s. Runs
/// and sampler element indices at or after the band's end move by the change in length, because they
/// are stored relative to the cursor slice like the band span. `ring` is updated to match and is placed.
pub(crate) fn splice_ring<T>(
    elements: &mut Vec<T>,
    cursor_len: usize,
    ring: &mut SceneRing,
    runs: &mut [ClientRun],
    samplers: &mut [SceneSampler],
    replacement: Vec<T>,
    now: Option<RingKey>,
) {
    let old = cursor_len + ring.span.start..cursor_len + ring.span.end;
    debug_assert!(old.end <= elements.len(), "band slice past the cached list");
    let new_len = replacement.len();
    let grown = new_len as isize - old.len() as isize;
    let end = ring.span.end;
    elements.splice(old, replacement).for_each(drop);
    if grown != 0 {
        for run in runs.iter_mut().filter(|run| run.start >= end) {
            run.start = shift_offset(run.start, grown);
            run.end = shift_offset(run.end, grown);
        }
        for sampler in samplers.iter_mut() {
            if let Some(element) = sampler.element.filter(|element| *element >= end) {
                sampler.element = Some(shift_offset(element, grown));
            }
        }
    }
    ring.span = ring.span.start..ring.span.start + new_len;
    ring.key = now;
    ring.placed = true;
}

fn shift_offset(value: usize, delta: isize) -> usize {
    usize::try_from(value as isize + delta).unwrap_or(0)
}

/// Logical side of the corner squares a client-decorated window keeps blended.
const CLIENT_CORNER: f64 = 16.0;

/// Whether a window's root surface element may skip its `TranslucentPopupElement` wrapper. The
/// precomputed facts come from the element and its surface; the rule itself is
/// [`backdrop::skip_translucent_wrapper`]. Only the root is ever eligible: subsurfaces keep the wrapper.
fn root_skips_wrapper(
    inner: &smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlowRenderer>,
    surface: &WlSurface,
    scale: f64,
    visible: Rectangle<i32, Physical>,
    fullscreen: bool,
    unclipped: bool,
    nothing_above: bool,
) -> bool {
    let scale = smithay::utils::Scale::from((scale, scale));
    let geometry = inner.geometry(scale);
    let opaque = inner.opaque_regions(scale);
    backdrop::skip_translucent_wrapper(backdrop::WrapperSkip {
        fullscreen,
        alpha: inner.alpha(),
        unclipped,
        buffer_has_alpha: backdrop::surface_buffer_has_alpha(surface),
        opaque_covers_geometry: backdrop::opaque_covers(&opaque, geometry),
        covers_output: physical_rect(geometry).covers(physical_rect(visible)),
        nothing_above,
    })
}

/// The coordinate system and occlusion state of the output being built.
#[derive(Clone, Copy)]
struct ClientRunProjection {
    scale: f64,
    visible: Rectangle<i32, Physical>,
    nothing_above: bool,
}

/// Append a managed window's client elements and return the corner radii for its backdrop.
/// The full walk and the game fast path share this implementation; both pass `nothing_above` for a run
/// that opens the element list, so the fullscreen root keeps the same (un)wrapped form in both.
fn managed_client_run_into(
    state: &State,
    id: crate::model::WindowId,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    out: &mut Vec<Elem>,
    projection: ClientRunProjection,
) -> Option<[u8; 4]> {
    let ClientRunProjection {
        scale,
        visible,
        nothing_above,
    } = projection;
    let managed = state.holds.presented(state.model.get(id)?);
    let managed = &*managed;
    let radii = client_silhouette_radii(managed, scale);
    let program = if radii.iter().any(|radius| *radius > 0) {
        decorations.clip_program(renderer)
    } else {
        None
    };
    // Only the toplevel's own surface carries the window silhouette: a subsurface is
    // clipped by its parent's rounded edge, not by arcs around its own smaller rect.
    let root = Id::from_wayland_resource(surface);
    // Front to back: anything seen before the root in this run is stacked above it.
    let fullscreen = managed.mode == Mode::Fullscreen;
    let unclipped = program.is_none();
    let mut seen_other = false;
    let elements = managed_client_elements(state, id, renderer, surface, managed.rect, scale);
    let elements =
        transition_overlay::animate_run(renderer, id, managed.rect, scale, &root, radii, elements);
    out.extend(elements.into_iter().map(|element| {
        let is_root = matches!(&element, Elem::Surface(inner) if inner.id() == &root);
        let root_free = nothing_above && !seen_other;
        if !is_root {
            seen_other = true;
        }
        match (element, &program) {
            (Elem::Surface(inner), Some(program))
                if inner.id() == &root && RoundedSurfaceElement::clippable(&inner) =>
            {
                Elem::Rounded(RoundedSurfaceElement::new(inner, program, radii))
            }
            // A client drawing its own rounded corners may declare an opaque
            // region that includes them; honouring it paints their zero-alpha
            // pixels black instead of blending the scene behind. A fullscreen root whose
            // buffer has no alpha channel cannot have such pixels, so it keeps its direct
            // (scanout-eligible) form.
            (Elem::Surface(inner), _)
                if managed.client_side
                    && !(is_root
                        && root_skips_wrapper(
                            &inner, surface, scale, visible, fullscreen, unclipped, root_free,
                        )) =>
            {
                Elem::Translucent(backdrop::TranslucentPopupElement::window(
                    inner,
                    (CLIENT_CORNER * scale).ceil() as i32,
                ))
            }
            (element, _) => element,
        }
    }));
    Some(radii)
}

/// Rebuilds one window's client run for a game fast-path paint. `false` when the window has no surface
/// or model entry; the caller then falls back to a full build.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn rebuild_window_client_run(
    state: &State,
    renderer: &mut GlowRenderer,
    id: crate::model::WindowId,
    out: &mut Vec<Elem>,
    nothing_above: bool,
) -> bool {
    let Some(surface) = state.window_wl_surface(id) else {
        return false;
    };
    let mut decorations = state.decorations.borrow_mut();
    let scale = state.output_scale();
    let projection = ClientRunProjection {
        scale,
        visible: client_backdrop_rect(state.output_rect(), scale),
        nothing_above,
    };
    managed_client_run_into(
        state,
        id,
        renderer,
        &mut decorations,
        &surface,
        out,
        projection,
    )
    .is_some()
}

/// Builds the frame's scene like `build_elements_into` and also reports each managed window's client run
/// and whether the scene samples the desktop beneath it.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn build_elements_recorded(
    state: &State,
    renderer: &mut GlowRenderer,
    out: &mut Vec<Elem>,
    cursor_len: usize,
) -> SceneRuns {
    SCENE_RUNS.with(|slot| {
        *slot.borrow_mut() = Some(SceneRuns {
            cursor_len,
            ..SceneRuns::default()
        });
    });
    build_elements_into(state, renderer, out);
    let mut recorded = SCENE_RUNS
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    // Lock the walk's ordering invariant before the capture-built fallback samplers (element: None)
    // are appended below: they carry no element index, so only the walk-recorded ones are checked.
    #[cfg(debug_assertions)]
    debug_check_walk_samplers(&recorded, out.len());
    // A dock or translucent window keeps its backdrop texture (the scene beneath it) in the decorations.
    // Sites the walk did not note (a capture-built dock) contribute their site rects here, so the
    // sampled verdict stays rect-scoped instead of falling back to whole-scene refusal.
    let scale = state.output_scale();
    let decorations = state.decorations.borrow();
    if !decorations.docks.is_empty() {
        recorded.sampled = true;
        for site in decorations.docks.keys() {
            let (owner, rect) = match site {
                BackdropSite::Dock((x, y, w, h)) => {
                    (SamplerOwner::Unknown, Some(Rect::new(*x, *y, *w, *h)))
                }
                BackdropSite::Window(id) => (
                    SamplerOwner::Window(*id),
                    state.model.get(*id).map(|managed| {
                        state
                            .window_wl_surface(*id)
                            .map_or(managed.rect, |surface| {
                                window_backdrop_rect(managed.rect, &surface)
                            })
                    }),
                ),
            };
            if let Some(rect) = rect {
                recorded.samplers.push(SceneSampler {
                    owner,
                    // A capture-built site is not in the walked element list: no index to prove
                    // its stack position, so the gate falls back to the owner row alone.
                    element: None,
                    rect: client_backdrop_rect(rect, scale),
                });
            }
        }
    }
    drop(decorations);
    recorded
}

/// Debug-only invariant of a completed walk. Samplers are noted in the same front-to-back order as
/// the elements, so each walk-recorded sampler has a tail index (relative to the cursor slice, like
/// [`ClientRun`]) in range and nondecreasing. A window sampler is noted right after its client run,
/// so its owner must have a run containing that index. Runs are indexed by owner id in one pass, so
/// the check is O(samplers + runs) and does not assume zero-length runs are distinct. Capture-built
/// fallback samplers are appended with `element: None` after this check, so every sampler seen here
/// was noted by the walk itself.
#[cfg(debug_assertions)]
fn debug_check_walk_samplers(recorded: &SceneRuns, element_len: usize) {
    let cursor_len = recorded.cursor_len;
    let tail_len = element_len.saturating_sub(cursor_len);
    let mut previous = 0;
    for sampler in &recorded.samplers {
        let element = sampler
            .element
            .expect("a walk-recorded sampler has a tail element index");
        debug_assert!(
            element <= tail_len,
            "sampler element {element} past the scene tail {tail_len}"
        );
        debug_assert!(
            element >= previous,
            "samplers are recorded front-to-back: {element} after {previous}"
        );
        previous = element;
    }
    let runs: std::collections::HashMap<_, _> = recorded
        .runs
        .iter()
        .map(|run| (run.id, relative_run(*run, cursor_len)))
        .collect();
    for sampler in &recorded.samplers {
        let (SamplerOwner::Window(id), Some(element)) = (sampler.owner, sampler.element) else {
            continue;
        };
        let run = runs
            .get(&id)
            .expect("a window sampler follows its client run");
        debug_assert!(
            run.start <= element && element <= run.end,
            "window sampler {element} outside its run {}..{}",
            run.start,
            run.end
        );
    }
}

/// Appends the frame's scene elements to `out`, so a frame builder keeps one element buffer instead of
/// allocating a second Vec and copying every element into it on each painted frame.
pub fn build_elements_into(state: &State, renderer: &mut GlowRenderer, out: &mut Vec<Elem>) {
    let scale = state.output_scale();
    let mut decorations = state.decorations.borrow_mut();
    decorations.retain(|window| state.model.get(window).is_some());
    // Kill switch only: the fast ring lives in the cursor slice (`append_snap_preview`) instead.
    if !state.snap_preview.fast() {
        // Topmost: the snap preview is drawn over every window while a grab targets a snap.
        out.extend(state.snap_preview.elements(renderer, scale));
    }
    // Visit the scene directly instead of materialising `front_to_back(state)`: that Vec cloned a
    // LayerSurface/WlSurface per owner on every painted frame, only to be iterated once. The same
    // append body runs, so element order, identities and damage behaviour are unchanged.
    scene_elements_walk_into(state, renderer, &mut decorations, false, out);
}

/// Build an output's scene in layout coordinates at that output's scale. Used by the DRM frame path
/// and by the nested debug dump (`debug_outputs::dump_pngs`), so both paint one element list.
/// Layer-shell origins are output-local and must be lifted into layout space
/// before the native renderer translates the scene back to this output.
pub(crate) fn build_elements_on_output(
    state: &State,
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    out: &mut Vec<Elem>,
) {
    let scale = output.current_scale().fractional_scale();
    let rect = state.output_rect_of_handle(output);
    let mut decorations = state.decorations.borrow_mut();
    decorations.retain(|window| state.model.get(window).is_some());
    if !state.snap_preview.fast() {
        out.extend(state.snap_preview.elements(renderer, scale));
    }
    scene_elements_with(
        state,
        renderer,
        &mut decorations,
        false,
        out,
        Some((output, rect, scale)),
        |append| {
            crate::scene::walk_front_to_back_on::<()>(state, output, |item| {
                let item = match item {
                    crate::scene::SceneItem::Layer { surface, origin } => {
                        crate::scene::SceneItem::Layer {
                            surface,
                            origin: layer_origin_on_layout(origin, rect),
                        }
                    }
                    other => other,
                };
                append(item);
                None
            });
        },
    );
}

/// Layer-shell geometry is relative to its output, unlike window geometry.
fn layer_origin_on_layout(origin: Point<i32, Logical>, output: Rect) -> Point<i32, Logical> {
    (
        origin.x.saturating_add(output.x),
        origin.y.saturating_add(output.y),
    )
        .into()
}

#[cfg(all(test, feature = "drm"))]
mod output_layer_origin_tests {
    use super::{Rect, layer_origin_on_layout};
    #[cfg(feature = "multi-gpu")]
    use super::{output_local_point, physical_point};

    #[cfg(feature = "multi-gpu")]
    #[test]
    fn local_projection_rounds_after_subtracting_the_output_origin() {
        let output = Rect::new(1001, -1001, 800, 600);
        let local = output_local_point(1002, -1000, output, 1.25);
        assert_eq!((local.x, local.y), (1, 1));
        let global = physical_point(1002, -1000, 1.25);
        let origin = physical_point(output.x, output.y, 1.25);
        assert_ne!(
            (global.x - origin.x, global.y - origin.y),
            (local.x, local.y)
        );
        let edge = output_local_point(output.x, output.y, output, 1.25);
        assert_eq!((edge.x, edge.y), (0, 0));
    }

    #[test]
    fn layer_origins_are_lifted_from_each_output() {
        let layer = (10, 24).into();
        assert_eq!(
            layer_origin_on_layout(layer, Rect::new(0, 0, 1360, 768)),
            (10, 24).into()
        );
        assert_eq!(
            layer_origin_on_layout(layer, Rect::new(1360, 0, 1600, 900)),
            (1370, 24).into()
        );
        assert_eq!(
            layer_origin_on_layout(layer, Rect::new(-1280, 100, 1280, 720)),
            (-1270, 124).into()
        );
    }
}

/// Appends the snap-preview ring to the cursor slice, directly after the cursor elements. The ring
/// is topmost above the windows and below the cursor, the same z-order the scene walk gave it.
/// Living in the cursor slice lets a ring move repaint the cursor alone instead of the scene.
pub fn append_snap_preview(state: &State, renderer: &mut GlowRenderer, out: &mut Vec<Elem>) {
    if state.snap_preview.fast() {
        out.extend(state.snap_preview.elements(renderer, state.output_scale()));
    }
}

/// The launch badge beside the pointer, while a launch is pending. Hidden over a fullscreen window on
/// the pointer's output. A visible badge asks for the next frame itself, so it bounces at frame rate
/// until it retires; with nothing pending this adds nothing and asks for nothing.
pub fn append_launch_badge(state: &State, renderer: &mut GlowRenderer, out: &mut Vec<Elem>) {
    let now = Instant::now();
    let pointer_output =
        crate::output_layout::output_at(&state.pointer_layout, state.pointer.x, state.pointer.y)
            .and_then(|index| state.layout_outputs.get(index));
    let (rect, covered) = match pointer_output {
        Some(name) => {
            let output = state.output_handle(name);
            (
                state.output_rect_on(name),
                crate::scene::fullscreen_cover_on(state, &output).is_some(),
            )
        }
        None => (state.output_rect(), false),
    };
    let keep_frames = {
        let mut badge = state.launch_badge.borrow_mut();
        if !badge.retire(now) || covered {
            return;
        }
        out.extend(badge.elements(
            renderer,
            state.pointer,
            state.cursors.size(),
            state.output_scale(),
            rect,
            now,
        ));
        badge.is_animated()
    };
    if keep_frames {
        state.request_cursor_paint();
    }
}

/// Whether the desktop rubber band is drawn this frame: shown, and never under the session lock.
fn marquee_in_scene(shown: bool, locked: bool) -> bool {
    shown && !locked
}

/// Whether a scene owner starts the desktop layer, the first point the rubber band may be drawn at.
/// Bottom panels are emitted before it, so they stay above the band; wallpaper and desktop icons
/// come at or after it, so they stay below it. Every window, popup and Top/overlay panel precedes it.
fn marquee_slot_starts(layer: Option<Layer>, below: Option<bool>) -> bool {
    layer == Some(Layer::Background) || below == Some(true)
}

/// Whether an override-redirect entry is a popup: neither a Dock (strut) nor a desktop (`below`) surface.
fn popup_entry(entry: &crate::xwayland::Unmanaged) -> bool {
    entry.strut.is_none() && !entry.below
}

/// Whether `item` is in the popup layer: a native popup, or an override-redirect popup entry. Its blur
/// tile, if any, is held by [`PopupTiles`] until the walk leaves the layer.
fn popup_layer_item(item: &crate::scene::SceneItem, state: &State) -> bool {
    use crate::scene::SceneItem;
    match item {
        SceneItem::Popup { .. } => true,
        SceneItem::Unmanaged(index) => state.unmanaged.get(*index).is_some_and(popup_entry),
        _ => false,
    }
}

/// The logical rect a native popup's blurred tile covers: its xdg window geometry, placed where its
/// buffer is drawn (`origin`, as `surface_elements` places it). The tile must follow the geometry, not
/// the buffer, because a client may draw a shadow margin outside it. A client that set no geometry is
/// covered by its surface tree's bounding box, which is the protocol's own fallback.
fn native_popup_rect(surface: &WlSurface, origin: Point<i32, Logical>) -> Rect {
    let geometry = with_states(surface, |states| {
        let mut cached = states
            .cached_state
            .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
        let current = cached.current();
        current.geometry
    });
    if let Some(geometry) = geometry {
        Rect::new(
            origin.x + geometry.loc.x,
            origin.y + geometry.loc.y,
            geometry.size.w,
            geometry.size.h,
        )
    } else {
        let bbox = smithay::desktop::utils::bbox_from_surface_tree(surface, origin);
        Rect::new(bbox.loc.x, bbox.loc.y, bbox.size.w, bbox.size.h)
    }
}

/// Whether `item` is where the desktop rubber band goes (see [`marquee_slot_starts`]).
fn marquee_slot_at(item: &crate::scene::SceneItem, state: &State) -> bool {
    use crate::scene::SceneItem;
    match item {
        SceneItem::Layer { surface, .. } => marquee_slot_starts(Some(surface.layer()), None),
        SceneItem::Unmanaged(index) => {
            marquee_slot_starts(None, state.unmanaged.get(*index).map(|entry| entry.below))
        }
        _ => false,
    }
}

/// Largest element capacity kept in the pooled scene buffer; a bigger one is dropped on return so a
/// one-off dense scene does not pin its allocation for the rest of the session.
const MAX_SCENE_BUFFER_CAPACITY: usize = 256;

thread_local! {
    /// Pooled element buffer for dock backdrop builds. It is taken out while in use, so a nested
    /// build finds it empty and allocates its own: no `RefCell` borrow is held across a build.
    static SCENE_BUFFER: RefCell<Vec<Elem>> = const { RefCell::new(Vec::new()) };
}

/// Takes the pooled element buffer, empty but with its retained capacity. Pair with
/// [`give_scene_buffer`] so steady-state frames reuse one allocation.
fn take_scene_buffer() -> Vec<Elem> {
    SCENE_BUFFER.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

/// Returns a buffer taken by [`take_scene_buffer`]. The elements are dropped before the pool is
/// borrowed, and the larger of the pooled and returned capacities is kept within the cap.
fn give_scene_buffer(mut buffer: Vec<Elem>) {
    buffer.clear();
    if buffer.capacity() > MAX_SCENE_BUFFER_CAPACITY {
        return;
    }
    SCENE_BUFFER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if buffer.capacity() > slot.capacity() {
            *slot = buffer;
        }
    });
}

/// The model rect for a physical-space rectangle, so physical callers use [`Rect::covers`] and its
/// overflow-safe edge math rather than a copy of it.
fn physical_rect(rect: Rectangle<i32, Physical>) -> Rect {
    Rect::new(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
}

/// Whether a managed window's frame can contribute a pixel to `visible`.
///
/// A window dragged fully past an output edge, or placed outside this output's rect, is clipped
/// away entirely. `scene_elements_into` skips its elements for exactly that reason; the frame
/// callback is skipped with the same predicate, because a callback is what unblocks the client's
/// next commit and would otherwise keep an invisible window rasterising at the refresh rate.
fn frame_reaches_output(frame: Rect, scale: f64, visible: Rectangle<i32, Physical>) -> bool {
    client_backdrop_rect(frame, scale).overlaps(visible)
}

/// Collects the opaque areas the just-built elements of one owner paint, so a lower window that
/// is fully covered can skip building its own surface, decoration and backdrop elements.
///
/// Memory elements (titlebar and outline strips) are never treated as occluders: they carry
/// rounded, antialiased and translucent chrome, so a buffer that claims its whole rect would
/// wrongly hide a window behind a glass bar. Solid bodies and client surfaces report their true
/// opaque regions, which is exactly what the renderer may rely on.
/// Bounded so a frame with many windows cannot grow the list without limit; a scene past the cap
/// simply keeps building the lowest windows, which is only a missed optimisation.
pub(super) const MAX_OCCLUDERS: usize = 64;

thread_local! {
    /// One occluder buffer per thread, reused by every element build. Clearing keeps the capacity
    /// reserved on the first frame, so steady-state paints allocate no Vec here. Element builds do
    /// not nest: backdrop captures refresh before the scene build, never from inside its visitor.
    static OCCLUDER_SCRATCH: RefCell<Vec<Rectangle<i32, Physical>>> =
        RefCell::new(Vec::with_capacity(MAX_OCCLUDERS));
}

fn collect_occluders(elements: &[Elem], scale: f64, occluders: &mut Vec<Rectangle<i32, Physical>>) {
    for element in elements {
        if occluders.len() >= MAX_OCCLUDERS {
            return;
        }
        let regions = match element {
            Elem::Solid(solid) => solid.opaque_regions(scale.into()),
            Elem::Surface(surface) => surface.opaque_regions(scale.into()),
            Elem::Rounded(rounded) => rounded.opaque_regions(scale.into()),
            Elem::Memory(_)
            | Elem::BlueLight(_)
            | Elem::Backing(_)
            | Elem::GpuBackdrop(_)
            | Elem::Translucent(_)
            | Elem::Animated(_)
            | Elem::_GenericCatcher(_) => continue,
        };
        // `Element::opaque_regions` is element-local, as the renderer expects: shift each region
        // by this element's placed geometry so the stored rects are in output space.
        let origin = element.geometry(scale.into()).loc;
        for mut region in regions {
            if region.size.w > 0 && region.size.h > 0 {
                region.loc += origin;
                occluders.push(region);
            }
        }
    }
}

/// [`scene_elements`] appending into `out`, so a frame builder reuses its element buffer. Capture
/// callers pass their own item lists; the painted frame uses `scene_elements_walk_into`.
fn scene_elements_into(
    state: &State,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    items: impl IntoIterator<Item = crate::scene::SceneItem>,
    capture: bool,
    out: &mut Vec<Elem>,
) {
    scene_elements_with(state, renderer, decorations, capture, out, None, |append| {
        for item in items {
            append(item);
        }
    });
}

/// Painted-frame entry point: feed owners straight from the scene visitor, with no intermediate
/// `Vec<SceneItem>` and no cloned layer or popup handles. Both entry points share `append` below, so
/// element sequences (order, `Id`, commit counters, clipping) are identical by construction. A unit
/// test comparing actual `Elem` sequences would need a live `GlowRenderer` plus mapped surfaces:
/// there is no such fixture here, and the test-only `compose_front_to_back` covers item ordering.
fn scene_elements_walk_into(
    state: &State,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    capture: bool,
    out: &mut Vec<Elem>,
) {
    scene_elements_with(state, renderer, decorations, capture, out, None, |append| {
        crate::scene::walk_front_to_back::<()>(state, |item| {
            append(item);
            None
        });
    });
}

/// Add the veil before scene traversal, preserving the existing cursor prefix.
/// Smithay expects front-to-back element order.
fn append_blue_light_veil<T>(out: &mut Vec<T>, veil: Option<T>) {
    out.extend(veil);
}

/// The black overlay that carries an output's brightness, idle dim included, when its gamma table
/// cannot. Lock frames draw it too, so locking never brightens a dimmed screen.
fn brightness_veil(
    state: &State,
    output: &smithay::output::Output,
    loc: Point<i32, Physical>,
) -> Option<Elem> {
    // The store check keeps the name lookup off the frame when no output is dimmed.
    if !state.output_brightness.any_veil_dim() {
        return None;
    }
    let connector = output.name();
    let percent = state.output_brightness.veil_dim_percent(&connector);
    (percent > 0).then(|| {
        let size = output
            .current_mode()
            .map_or_else(|| state.physical_output_size(), |mode| mode.size);
        Elem::Solid(stable_solid(
            SolidKey::VeilDim(connector, size.w, size.h),
            Rectangle::new(loc, (size.w, size.h).into()),
            [0.0, 0.0, 0.0, f32::from(percent) / 100.0],
        ))
    })
}

/// Puts `veil` in front of `elements`; Smithay draws front-to-back, so the first element is topmost.
fn under_veil<T>(veil: Option<T>, mut elements: Vec<T>) -> Vec<T> {
    if let Some(veil) = veil {
        elements.insert(0, veil);
    }
    elements
}

/// RGB carries multiplicative gains. Alpha stays below one so Smithay keeps blending enabled.
fn blue_light_color(intensity: u8) -> [f32; 4] {
    let kelvin = flamewm_api::blue_light::kelvin_for_intensity(intensity);
    let [red, green, blue] = flamewm_api::blue_light::temperature_gains(kelvin);
    [red as f32, green as f32, blue as f32, 0.5]
}

#[cfg(test)]
mod blue_light_order_tests {
    use super::blue_light_color;

    #[test]
    fn gains_preserve_red_and_reduce_blue() {
        assert_eq!(blue_light_color(0), [1.0, 1.0, 1.0, 0.5]);
        for intensity in [1, 40, 50, 100] {
            let [r, g, b, a] = blue_light_color(intensity);
            assert_eq!(r, 1.0);
            assert!(b <= g && g <= r && a < 1.0);
        }
    }
}

/// Physical scene rect of a transition envelope (logical space). The titlebar sits above the client
/// rect and moves with it, so the envelope grows up by that bar first. Rounded outward, then grown
/// like a window's rect, so the shadow falls inside it too.
fn transition_damage(state: &State, envelope: transition::Quad) -> crate::state::SceneRect {
    let x = envelope.x.floor() as i32;
    let y = envelope.y.floor() as i32 - TITLEBAR_HEIGHT;
    let w = (envelope.x + envelope.w).ceil() as i32 - x;
    let h = (envelope.y + envelope.h).ceil() as i32 - y;
    let scale = state.output_scale_for_rect(Rect::new(x, y, w, h)).get();
    crate::state::scoped_window_rect((x, y, w, h), scale)
}

/// Where a frame or body rectangle `rect` of window `id` is drawn this frame. At rest that is `rect`.
/// While a transition runs it follows the client run: the same map `transition_overlay::animated`
/// applies to a surface, taken from `shown` (the window's model rect) to the pose. A fading pose has
/// no alpha of its own for the frame, so this is `None` and the frame stays out until the transition ends.
fn posed_rect(id: crate::model::WindowId, shown: Rect, rect: Rect) -> Option<Rect> {
    let Some(pose) = transition::pose_of(id) else {
        return Some(rect);
    };
    if pose.alpha < 1.0 {
        return None;
    }
    let sx = if shown.w > 0 {
        pose.rect.w / f64::from(shown.w)
    } else {
        1.0
    };
    let sy = if shown.h > 0 {
        pose.rect.h / f64::from(shown.h)
    } else {
        1.0
    };
    let x = pose.rect.x + (f64::from(rect.x) - f64::from(shown.x)) * sx;
    let y = pose.rect.y + (f64::from(rect.y) - f64::from(shown.y)) * sy;
    Some(Rect::new(
        x.round() as i32,
        y.round() as i32,
        (f64::from(rect.w) * sx).round() as i32,
        (f64::from(rect.h) * sy).round() as i32,
    ))
}

/// Shared element body. `walk` drives one append callback either from an owned item list (capture)
/// or from the scene visitor (paint); both paths therefore emit identical elements in identical order.
fn scene_elements_with(
    state: &State,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    capture: bool,
    out: &mut Vec<Elem>,
    target: Option<(&smithay::output::Output, Rect, f64)>,
    walk: impl FnOnce(&mut dyn FnMut(crate::scene::SceneItem)),
) {
    use crate::scene::SceneItem;

    let scale = target.map_or_else(|| state.output_scale(), |(_, _, scale)| scale);
    // A running window transition owes the next frame: the scene is rebuilt from the model, so ask
    // for one more paint while any transition is still in flight. Idle desktops start none.
    let output_rect = target.map_or_else(|| state.output_rect(), |(_, rect, _)| rect);
    if transition::advance(
        state.model.managed(),
        std::time::Instant::now(),
        transition::Quad::from_rect(output_rect),
    ) {
        // The paint that follows takes its output selection from damage recorded now, before it
        // builds its pose. So the request covers the envelope of every running transition (the hull
        // of its endpoints, holding every old and new pose), not this step's pose alone.
        match transition::envelope() {
            Some(envelope) => state.request_paint_in(transition_damage(state, envelope)),
            None => state.request_paint(),
        }
    }
    // The Dock strip samples the primary-only Dock pipeline, so only the primary's scene reads it.
    // Window backdrops are cut from the layout-space dock capture at the primary's scale and drawn
    // at each output's own scale, so every output's scene reads them. Titlebars and popup tiles
    // sample their own output's desktop capture (see `Decorations::desktops`).
    let sampled_backdrops = target.is_none();
    let mut hovered_button = None;
    // Physical area this output shows. A managed window whose whole frame misses it (another
    // output of the layout, or dragged past the edge) cannot contribute a pixel, so its element
    // list is skipped rather than built and clipped away by the renderer.
    let visible = client_backdrop_rect(
        target.map_or_else(|| state.output_rect(), |(_, rect, _)| rect),
        scale,
    );
    // A capture (dock, window or occluder scene) is laid out in layout space and must hold the
    // windows beneath a backdrop wherever they sit, including on another output. The primary's
    // frame keeps `visible`.
    let admitted = if target.is_none() && capture {
        client_backdrop_rect(state.move_bounds(), scale)
    } else {
        visible
    };
    let output = target.map_or(&state.output, |(output, _, _)| output);
    // The Present Windows overview shows on the primary output only: its windows leave the walk below
    // and `overview_paint` draws their thumbnails. A capture keeps the real windows.
    let overview_here = !capture && state.overview_covers(output);
    // The capture this scene's translucent tiles sample: named by its output, absent while capturing
    // (a capture never samples a capture).
    let backdrop_name = (!capture).then(|| output.name());
    let veil = if !capture && state.blue_light_veil_for(output) {
        let size = output
            .current_mode()
            .map_or_else(|| state.physical_output_size(), |mode| mode.size);
        Some(Elem::BlueLight(blue_light_element::BlueLightElement(
            stable_solid(
                SolidKey::BlueLight(output.name(), size.w, size.h),
                Rectangle::new(visible.loc, (size.w, size.h).into()),
                blue_light_color(state.blue_light_intensity),
            ),
        )))
    } else {
        None
    };
    append_blue_light_veil(out, veil);
    out.extend(
        (!capture)
            .then(|| brightness_veil(state, output, visible.loc))
            .flatten(),
    );
    // The overview's thumbnails, ring and backdrop sit above the walk, below the veils.
    if overview_here {
        overview_paint::append_overview(state, renderer, out, scale, visible);
    }
    // Minimizing windows are hidden from the walk, so they are drawn here, under the veils.
    transition_overlay::append_minimizing(state, renderer, out, scale);
    // Opaque areas already drawn in front of the current item. The traversal is front to back, so
    // a window whose frame fits inside one of these is fully hidden and needs no element work.
    // The bounded buffer is reused across frames: clearing keeps its capacity, and the list is
    // rebuilt in the same order but never exceeds `MAX_OCCLUDERS`.
    OCCLUDER_SCRATCH.with(|cell| {
        let mut occluders = cell.borrow_mut();
        occluders.clear();
        // The desktop rubber band joins the scene at the desktop layer (inside the walk, so it is
        // above the wallpaper and icons and below every window, panel and popup).
        // A backdrop capture never carries the band: the blurred desktop under a window then
        // does not change when the band moves, so a move never has to recapture backdrops.
        // Every walk records the band's slot, shown or not, so a band that appears later splices
        // into this scene (`ring_plan`) instead of forcing a full build. Only a shown band emits.
        let marquee_shown =
            !capture && marquee_in_scene(state.desktop_marquee.is_visible(), state.session_locked);
        let place_marquee = |renderer: &mut GlowRenderer, out: &mut Vec<Elem>| {
            let start = out.len();
            if marquee_shown {
                out.extend(state.desktop_marquee.elements(
                    renderer,
                    scale,
                    crate::marquee::desktop_origin(state),
                ));
            }
            if crate::marquee::trace_on() {
                flamewm_api::diag_eprintln!(
                    "flamewm: marquee-trace walk shown={marquee_shown} at={start} elems={} rect={:?} origin={:?} scale={scale}",
                    out.len() - start,
                    state.desktop_marquee.shown_rect(),
                    crate::marquee::desktop_origin(state)
                );
            }
            note_ring(start, out.len());
        };
        let mut slot_pending = true;
        // Popup tiles wait here until the walk leaves the popup layer; see `PopupTiles`.
        let mut popup_tiles = PopupTiles::default();
        let mut append = |item: SceneItem| {
            if !popup_layer_item(&item, state) {
                popup_tiles.release(out);
            }
            if slot_pending && marquee_slot_at(&item, state) {
                slot_pending = false;
                place_marquee(renderer, out);
            }
            // The overview replaces the windows, popups and override-redirect surfaces of the primary output
            // with its thumbnails (`overview_paint`). Layers (panels, dock, desktop icons) stay in the walk.
            if overview_here && !matches!(item, SceneItem::Layer { .. }) {
                return;
            }
            match item {
                SceneItem::Layer { surface, origin } => {
                    // `walk_front_to_back` holds the layer-map guard while it visits, so read the origin
                    // it already resolved instead of calling `layer_map_for_output` again here.
                    out.extend(surface_elements(
                        renderer,
                        surface.wl_surface(),
                        origin.x,
                        origin.y,
                        scale,
                    ));
                }
                SceneItem::Unmanaged(index) => {
                    let Some(entry) = state.unmanaged.get(index) else {
                        return;
                    };
                    if let Some(surface) = entry.surface.wl_surface() {
                        // A fullscreen override-redirect game is placed on its output and
                        // stretched once (same rule as `managed_client_elements`).
                        let geometry = entry.placed_geometry();
                        // Every unmanaged entry is an XWayland surface, so its buffer is in device pixels
                        // at the client scale; `scale / client_scale` draws it once, not twice.
                        let client_scale = state.xwayland_client_scale();
                        let elements = match entry.placed_stretch() {
                            // Straight into `Elem` (the same `From` that `surface_elements` uses), so the
                            // stretched game path builds one Vec instead of a tree Vec plus a mapped copy.
                            Some((sx, sy)) => render_elements_from_surface_tree::<_, Elem>(
                                renderer,
                                &surface,
                                physical_point(geometry.loc.x, geometry.loc.y, scale),
                                smithay::utils::Scale::from((
                                    scale * sx / client_scale,
                                    scale * sy / client_scale,
                                )),
                                1.0,
                                Kind::Unspecified,
                            ),
                            None => x11_surface_elements(
                                renderer,
                                &surface,
                                geometry.loc.x,
                                geometry.loc.y,
                                scale,
                                client_scale,
                            ),
                        };
                        // A Dock's published pill radius clips its corners in the shader. The X11 buffer
                        // may be XRGB (software XWayland), whose corner pixels carry no alpha and would
                        // otherwise composite as opaque black.
                        // The published radius is in X pixels too: convert it with the same factor as the band.
                        let radius = physical_radius(
                            u8::try_from(entry.corner_radius).unwrap_or(u8::MAX),
                            scale / client_scale,
                        );
                        // A floating taskbar draws only its bar: the strip beside it is transparent, so
                        // the clip band (element-local physical px) is applied through the same program.
                        // The band is in X pixels, and the X11 element is drawn at `scale / client_scale`
                        // device px per X px, so the clip uses that same factor (not the output scale).
                        let band = entry
                            .dock_band
                            .map(|band| dock_band_physical(band, scale / client_scale));
                        let program = (radius > 0 || band.is_some())
                            .then(|| decorations.clip_program(renderer))
                            .flatten();
                        // A popup (not a Dock, not a desktop surface) is translucent by design: its
                        // declared opaque region is ignored so the windows beneath it are never culled.
                        let popup = popup_entry(entry);
                        // Stretched placement means fullscreen (a game or an OR fullscreen). The
                        // root may skip the wrapper only when nothing precedes it in `out`, which
                        // holds the cursor, snap ring and earlier windows in front-to-back order.
                        let fullscreen = entry.placed_stretch().is_some();
                        let unclipped = program.is_none();
                        let nothing_above = out.is_empty();
                        let root = Id::from_wayland_resource(&surface);
                        let mut seen_other = false;
                        out.extend(elements.into_iter().map(|element| {
                            let is_root =
                                matches!(&element, Elem::Surface(inner) if inner.id() == &root);
                            let root_free = nothing_above && !seen_other;
                            if !is_root {
                                seen_other = true;
                            }
                            match (element, &program) {
                                (Elem::Surface(inner), Some(program))
                                    if RoundedSurfaceElement::clippable(&inner) =>
                                {
                                    let rounded =
                                        RoundedSurfaceElement::new(inner, program, [radius; 4]);
                                    Elem::Rounded(match band {
                                        Some(band) => rounded.with_band(band),
                                        None => rounded,
                                    })
                                }
                                (Elem::Surface(inner), _)
                                    if popup
                                        && !(is_root
                                            && root_skips_wrapper(
                                                &inner, &surface, scale, visible, fullscreen,
                                                unclipped, root_free,
                                            )) =>
                                {
                                    Elem::Translucent(backdrop::TranslucentPopupElement::new(inner))
                                }
                                (element, _) => element,
                            }
                        }));
                        // Translucent X11 menus and tooltips blur the scene beneath them, windows included. The
                        // tile is held (`PopupTiles`) and released below the popup layer, so it sits above every
                        // window beneath the popup but under every lower popup, which stays visible. Its corners
                        // are masked to the published radius and show the scene beneath. A Dock (strut) blends
                        // over the scene beneath it instead, captured by `dock_backdrop`.
                        // `placed_geometry` is logical for X11 too (native X pixels are converted by the
                        // client scale there), so the tile is scaled once below, covering the body's device px.
                        let rect = Rect::new(
                            geometry.loc.x,
                            geometry.loc.y,
                            geometry.size.w,
                            geometry.size.h,
                        );
                        match unmanaged_backdrop_tile(
                            entry.below,
                            capture,
                            glass_flat(),
                            entry.strut.is_some(),
                            radius,
                        ) {
                            // Docks are primary-only: a secondary scene leaves its strip unblurred.
                            BackdropTile::Dock if !sampled_backdrops => {}
                            BackdropTile::Dock => {
                                // The blurred scene is only needed under the bar, not the strip.
                                let bar = entry.visible_rect();
                                note_scene_sampled(
                                    SamplerOwner::Dock(index),
                                    out.len(),
                                    sampler_rect(
                                        Rect::new(bar.loc.x, bar.loc.y, bar.size.w, bar.size.h),
                                        scale,
                                    ),
                                );
                                out.extend(decorations.dock_backdrop(
                                    renderer,
                                    (bar.loc.x, bar.loc.y, bar.size.w, bar.size.h),
                                    scale,
                                ));
                            }
                            BackdropTile::Popup(radius) => {
                                if let Some(name) = backdrop_name.as_deref()
                                    && let Some(tile) = decorations.surface_backdrop(
                                        renderer,
                                        name,
                                        rect,
                                        scale,
                                        u32::from(radius),
                                    )
                                {
                                    // Recorded when it is released, at the slot it takes in the front-to-back list.
                                    popup_tiles.hold(
                                        SamplerOwner::Popup(index),
                                        sampler_rect(rect, scale),
                                        tile,
                                    );
                                }
                            }
                            BackdropTile::None => {}
                        }
                    }
                }
                SceneItem::Popup { surface, origin } => {
                    // Native xdg_popup: translucent by design, so its declared opaque region is ignored.
                    out.extend(
                        surface_elements(renderer, &surface, origin.x, origin.y, scale)
                            .into_iter()
                            .map(|element| match element {
                                Elem::Surface(inner) => {
                                    Elem::Translucent(backdrop::TranslucentPopupElement::new(inner))
                                }
                                other => other,
                            }),
                    );
                    // Blurred desktop under a translucent native popup, held like an X11 menu's tile so it sits
                    // above the windows beneath and below every popup above it (see `PopupTiles`). It covers the
                    // popup's window geometry masked to `NATIVE_POPUP_RADIUS_PX`: a client whose own corners are
                    // rounder than that would show blur past its arc, so that radius is the known limit. An opaque
                    // XRGB buffer has nothing to show through, so it gets none.
                    if let Some(name) = backdrop_name.as_deref()
                        && !glass_flat()
                        && backdrop::surface_buffer_has_alpha(&surface) != Some(false)
                    {
                        let rect = native_popup_rect(&surface, origin);
                        let radius = (f64::from(NATIVE_POPUP_RADIUS_PX) * scale).round() as u32;
                        if let Some(tile) =
                            decorations.surface_backdrop(renderer, name, rect, scale, radius)
                        {
                            popup_tiles.hold(
                                SamplerOwner::NativePopup,
                                sampler_rect(rect, scale),
                                tile,
                            );
                        }
                    }
                }
                SceneItem::Managed(id) => {
                    // Borrow, never clone: this runs once per visible window on every painted frame, and
                    // `Managed` carries a dozen rects and modes. Nothing below mutates the window model.
                    let Some(model) = state.model.get(id) else {
                        return;
                    };
                    let Some(surface) = state.window_wl_surface(id) else {
                        return;
                    };
                    let shown = state.holds.presented(model);
                    let managed = &*shown;
                    if !capture {
                        state
                            .holds
                            .note_drawn(id, crate::geometry_hold::Geom::of(managed));
                    }
                    let frame = managed.frame();
                    let frame_rect = client_backdrop_rect(frame, scale);
                    // `frame_rect` is exactly `client_backdrop_rect(frame, scale)`: reuse it instead
                    // of letting `frame_reaches_output` recompute the same mapping.
                    let frame_model = physical_rect(frame_rect);
                    if !frame_rect.overlaps(admitted)
                        || occluders
                            .iter()
                            .any(|outer| physical_rect(*outer).covers(frame_model))
                    {
                        // The window draws nothing, but its cast can still reach past a visible edge.
                        // A transitioning window keeps its frame out of the scene, so its cast goes too.
                        if transition::pose_of(id).is_none() {
                            decorations.shadow_elements_into(renderer, managed, scale, out);
                        }
                        return;
                    }
                    // A window whose transition runs moves its client run (see `transition_overlay`), and its
                    // frame moves with it: the frame is drawn at the pose (`posed_rect`). A fading pose has
                    // no alpha for the frame, so the frame stays out until that transition ends.
                    let animating = transition::pose_of(id).is_some();
                    let frame_now = posed_rect(id, managed.rect, frame);
                    // A transforming window draws no blur (`dock_backdrop::backing_element`), and recapturing
                    // it at every pose is wasted work, so the solid client backdrop stands in while it moves.
                    let window_backdrop = !capture
                        && !animating
                        && window_needs_backdrop(
                            true,
                            false,
                            DockMaterial {
                                opacity: managed.material.0,
                                blur: managed.material.1,
                            },
                            glass_flat(),
                        );
                    let first = out.len();
                    let mut dl = stage_timers::Lap::detail(!capture);
                    // Front-to-back list: the outline comes first in this window's group, so the ring
                    // sits above the client and the titlebar and above every window behind it.
                    if let Some(frame_now) = frame_now
                        && outline_allowed(managed.mode, managed.borderless_cover())
                    {
                        decorations.outline_elements_into(
                            renderer,
                            id,
                            frame_now,
                            outline_radius(managed),
                            scale,
                            out,
                        );
                    }
                    dl.mark(stage_timers::Stage::Outline);
                    // The client run is shared with the game fast path (`managed_client_run_into`), so its
                    // element order and wrappers stay identical to what a fast-path rebuild emits.
                    let run_start = out.len();
                    // Nothing is stacked above this run only when the list is still empty here:
                    // the cursor, snap ring, outline and decorations all precede it in `out`.
                    let nothing_above = run_start == 0;
                    let Some(radii) = managed_client_run_into(
                        state,
                        id,
                        renderer,
                        &mut *decorations,
                        &surface,
                        out,
                        ClientRunProjection {
                            scale,
                            visible,
                            nothing_above,
                        },
                    ) else {
                        return;
                    };
                    if !capture {
                        note_client_run(id, run_start, out.len());
                    }
                    dl.mark(stage_timers::Stage::Surface);
                    if window_backdrop {
                        let body = window_backdrop_rect(managed.rect, &surface);
                        // A window backdrop samples the scene beneath it: a pixel-only patch whose
                        // rect meets this sampler's rect would leave it stale.
                        note_scene_sampled(
                            SamplerOwner::Window(id),
                            out.len(),
                            sampler_rect(body, scale),
                        );
                        out.extend(decorations.window_backdrop(
                            renderer,
                            id,
                            (body.x, body.y, body.w, body.h),
                            scale,
                        ));
                    }
                    dl.mark(stage_timers::Stage::WindowBackdrop);
                    if managed.decorated()
                        && let Some(frame_now) = frame_now
                    {
                        let hovered_button = *hovered_button.get_or_insert_with(|| {
                            state.model.hit(state.pointer.x, state.pointer.y)
                        });
                        // A cell-grid client may commit a buffer shorter than its configured size. Paint
                        // the frame body behind the client over its full extent, so no desktop shows
                        // through the gap (KWin and xfwm4 paint a decorated window's body the same way).
                        // Pushed after the surface, so it sits below the client and the titlebar.
                        if !window_backdrop
                            && let Some(body) = posed_rect(
                                id,
                                managed.rect,
                                window_backdrop_rect(managed.rect, &surface),
                            )
                        {
                            client_backdrop(id, body, scale, radii, out);
                        }
                        let focused = state.focused == Some(id);
                        let titlebar =
                            Rect::new(frame_now.x, frame_now.y, frame_now.w, TITLEBAR_HEIGHT);
                        let hovered = match hovered_button {
                            Some(Hit::Button(hit, button)) if hit == id => Some(button),
                            _ => None,
                        };
                        // Pressed only while the pointer is still on the control that was pressed.
                        let pressed = match state.pressed_hit {
                            // The hover result is shared by every decorated window in this build.
                            Some(hit) if hovered_button == Some(hit) => hovered,
                            _ => None,
                        };
                        let title = state.window_title(id);
                        // Left out of a capture: the bar samples that capture beneath itself, so its own
                        // tint inside the blur would be applied a second time (darker than the body).
                        if titlebar_joins_scene(capture)
                            && let Some(element) = decorations.element(
                                renderer,
                                id,
                                titlebar,
                                (
                                    focused,
                                    managed.mode == Mode::Maximized,
                                    managed.mode.rounded_frame(),
                                ),
                                Feedback {
                                    hover: hovered,
                                    pressed,
                                },
                                title,
                                scale,
                            )
                        {
                            out.push(element);
                        }
                        // The blurred desktop goes beneath the bar (front-to-back order: after it).
                        // Never while capturing: the backdrop would sample the previous capture into itself.
                        if let Some(backdrop) = backdrop_name.as_deref().and_then(|name| {
                            decorations.titlebar_backdrop(renderer, name, id, titlebar, scale)
                        }) {
                            // It samples the scene beneath its window, so a pixel patch under it must refuse
                            // too. It is noted at the slot it is pushed into, one past the client run.
                            note_scene_sampled(
                                SamplerOwner::Titlebar(id),
                                out.len(),
                                sampler_rect(titlebar, scale),
                            );
                            out.push(backdrop);
                        }
                        dl.mark(stage_timers::Stage::Titlebar);
                    }
                    // Everything this window paints is now in `out`; its opaque areas hide whatever
                    // lower windows are fully behind it.
                    collect_occluders(&out[first..], scale, &mut occluders);
                    // The cast goes beneath the whole group: after its elements, so it sits under the frame
                    // and over the windows behind. It is pushed after the occluder scan, so it hides nothing.
                    if shadow_joins_scene(capture) && !animating {
                        decorations.shadow_elements_into(renderer, managed, scale, out);
                    }
                }
            }
        };
        walk(&mut append);
        drop(append);
        // Tiles still held here belong to a popup stack with no non-popup item beneath it. They go last, so
        // the rubber band (placed after them below) stays under the popups, as in the walk.
        popup_tiles.release(out);
        if slot_pending {
            place_marquee(renderer, out);
        }
    });
}

/// Elements of one layer surface in the frame's output. `desktop_elements` in `backdrop.rs` still
/// uses this for its capture path; the painted frame feeds `SceneItem::Layer.origin` straight into
/// `surface_elements`, since the scene walk already holds the layer-map guard.
#[allow(dead_code)] // kept for the next stage; no live caller yet
fn layer_elements(
    state: &State,
    renderer: &mut GlowRenderer,
    layer: &smithay::desktop::LayerSurface,
) -> Vec<Elem> {
    let Some(geometry) = layer_map_for_output(&state.output).layer_geometry(layer) else {
        return Vec::new();
    };
    surface_elements(
        renderer,
        layer.layer_surface().wl_surface(),
        geometry.loc.x,
        geometry.loc.y,
        state.output_scale(),
    )
}

pub fn render_frame(state: &mut State) {
    let _span = crate::profile::render();
    // The host handed out a frame opportunity whether or not this turn paints, so the pacing
    // interval starts here. Stamping only after the scene gate left `winit_frame_at` stale on a
    // skipped frame, and the next burst of requests then saw `elapsed >= WINIT_FRAME_INTERVAL` and
    // bypassed the gate on every one of them.
    state.note_winit_frame();
    // A host-drawn pointer means the host window draws the cursor itself, so a pointer-motion
    // request only sets the redraw flag (`request_cursor_paint`), never the scene flag. Painting
    // then rebuilt the whole element list, re-checked both backdrop captures and submitted a
    // byte-identical frame. Consume the scene flag and skip that paint: every path that changes
    // pixels calls `request_paint`/`request_redraw` and sets it again. A dump arms its own scene
    // flag through `request_redraw`, and the lock screen never takes this path.
    // A fast ring that ended owes one full scrub paint (`snap_preview::scrub_due`).
    // Nested pointer refocus: a map, unmap, move or relayout under a still cursor re-resolves focus
    // and owes a scene paint when the hover target changed. Idle frames stop at one compare.
    if state.refocus_under_cursor() {
        state.request_paint();
    }
    let scene_dirty = state.take_scene_dirty() || state.snap_preview.scrub_owed();
    // A frame-only commit (no pixels) still owes its client a callback, which only a paint sends.
    let frame_owed = state.take_frame_only_owed();
    // The gate now comes from the typed frame-pacing facade shared with the tty backend. Its inputs
    // are the ones the inline condition read, plus the frame-callback debt, so a frame-only commit paints.
    if crate::state::nested_frame(
        scene_dirty,
        state.dump.is_some(),
        state.session_locked,
        State::host_draws_pointer_status(&state.cursor_status),
        frame_owed,
    ) == crate::state::NestedFrame::Idle
    {
        return;
    }
    // Only a pass that paints can draw the chrome buttons: an idle frame opportunity does no work.
    prewarm_chrome_glyphs();
    let Some(mut backend) = state.backend.take() else {
        // Taking the scene flag transfers the repaint obligation to this frame. If the
        // backend is temporarily unavailable, put the obligation back rather than dropping
        // the newest scene state before the next present opportunity.
        if scene_dirty {
            state.request_paint();
        }
        return;
    };
    state.flush_pending_configure();
    if let Err(error) = render_into(state, &mut backend, scene_dirty) {
        // A persistent failure prints when its text changes, not on every paint pass.
        static FRAME_FAILED: std::sync::Mutex<flamewm_api::repeat_log::RepeatLog> =
            std::sync::Mutex::new(flamewm_api::repeat_log::RepeatLog::new());
        let text = error.to_string();
        let fresh = FRAME_FAILED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .should_emit(&text);
        if fresh {
            flamewm_api::diag_eprintln!("flamewm-wayland: frame failed: {text}");
        }
    }
    // The first submit has now bound and presented the surface. One query decides whether the
    // swapchain can take damage at all; a refusal is latched by `note_winit_buffer_age` and never
    // queried again, keeping the full-repaint fallback for drivers without damage swaps.
    if FIRST_FRAME_SUBMITTED.load(std::sync::atomic::Ordering::Relaxed) {
        note_winit_buffer_age(backend.buffer_age());
    }
    state.backend = Some(backend);
    // Work finished during the paint (a switcher thumbnail, a screencopy readback) calls
    // `request_redraw` while `backend` is taken, so `request_winit_frame` found no window to ask
    // and its frame request was skipped. The scene flag is set again, so ask for that frame now
    // instead of leaving the new pixels waiting for an unrelated host event.
    if state.take_scene_dirty() {
        state.request_paint();
    }
}

fn render_into(
    state: &mut State,
    backend: &mut WinitGraphicsBackend<GlowRenderer>,
    scene_dirty: bool,
) -> Result<(), Box<dyn Error>> {
    let size = backend.window_size();
    collect_screencopy(state, backend.renderer());
    // One bump per observed scene change; a cursor-only frame leaves the generation untouched.
    if scene_dirty {
        bump_scene_generation();
        // The full rebuild below clears any ring ghost; the scrub is paid by this paint.
        state.snap_preview.clear_scrub();
    }
    let generation = scene_generation();
    let scene_scale = state.output_scale();
    let host_draws_pointer = State::host_draws_pointer_status(&state.cursor_status);
    let mut lap = stage_timers::Lap::start();
    // Backdrops are scene content: a paint that reuses the cached scene cannot read a new
    // capture, so both refreshes run only when the scene will be rebuilt, exactly as the tty
    // path does. Each refresh already requests its own redraw when a capture becomes due.
    let cached = WINIT_SCENE.with(|slot| slot.borrow_mut().take());
    if scene_dirty {
        // A full scene rebuild may outlive the renderer that created its cached solid identities.
        SOLID_SLOTS.with(|cache| {
            *cache.borrow_mut() = SolidSlotCache {
                slots: HashMap::new(),
                seq: 0,
            }
        });
    }
    if scene_dirty || cached.is_none() {
        refresh_desktop_backdrop(state, backend.renderer(), size)?;
        lap.mark(stage_timers::Stage::DesktopBackdrop);
        if let Err(error) = refresh_dock_backdrops(state, backend.renderer()) {
            static DOCK_BACKDROP_FAILED: std::sync::Mutex<flamewm_api::repeat_log::RepeatLog> =
                std::sync::Mutex::new(flamewm_api::repeat_log::RepeatLog::new());
            let text = error.to_string();
            let fresh = DOCK_BACKDROP_FAILED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_emit(&text);
            if fresh {
                flamewm_api::diag_eprintln!("flamewm-wayland: dock backdrop failed: {text}");
            }
        }
    }
    lap.mark(stage_timers::Stage::DockBackdrops);
    // While locked, the lock client owns the screen: painting the desktop behind it would put
    // other clients' content back on the output the lock exists to cover. A dead locker leaves an
    // opaque cover (`screen_for`), it never reveals the desktop.
    crate::session_lock::prune_dead_locks(state);
    // Dead surface-output tags are swept only on a full rebuild, inside the Desktop arm below.
    // A lock screen owns the output; its elements (or the opaque cover) must never be reused as a
    // desktop scene once the lock is gone.
    let (elements, cache_key) =
        match crate::session_lock::screen_for(state.session_locked, state.lock_surface()) {
            Screen::Lock(surface) => (
                under_veil(
                    brightness_veil(state, &state.output, Point::default()),
                    surface_elements(backend.renderer(), surface.wl_surface(), 0, 0, scene_scale),
                ),
                None,
            ),
            Screen::Blank => (
                under_veil(
                    brightness_veil(state, &state.output, Point::default()),
                    vec![solid_lock_cover(
                        state.output.name(),
                        Rectangle::from_size(size),
                    )],
                ),
                None,
            ),
            Screen::Desktop => {
                // The host window draws a named pointer itself (see `State::sync_host_cursor`).
                // Cursor elements stay first (topmost) and are rebuilt on every paint, exactly as
                // the tty backend does it (see `drm/mod.rs` and `frame_pacing::SceneBuild`).
                let cursor = if host_draws_pointer {
                    Vec::new()
                } else {
                    state.cursors.elements(
                        backend.renderer(),
                        &state.cursor_status,
                        state.pointer,
                        scene_scale,
                    )
                };
                // The drag icon rides in the same topmost prefix, so cursor-only paints rebuild it.
                let cursor = {
                    let mut elements = cursor;
                    elements.extend(crate::dnd_icon::elements(
                        &mut state.dnd_icon,
                        backend.renderer(),
                        state.pointer,
                        scene_scale,
                        state.session_locked,
                    ));
                    append_snap_preview(state, backend.renderer(), &mut elements);
                    append_launch_badge(state, backend.renderer(), &mut elements);
                    elements
                };
                let cursor_len = cursor.len();
                // Guards for reuse: no scene change since the cached frame, unchanged output
                // geometry/scale and pointer owner, no readback that needs freshly built elements,
                // and a well-formed cursor slice. Anything else takes the full-build path.
                let model_revision = state.model.revision();
                let stamp_generation = state.stamp_generation();
                let flat = glass_flat();
                let veil = blue_light_stamp(state);
                let reuse = cached.filter(|cache| {
                    !scene_dirty
                        && cache.generation == generation
                        && cache.model_revision == model_revision
                        && cache.stamp_generation == stamp_generation
                        && cache.flat == flat
                        && cache.veil == veil
                        && cache.size == size
                        && cache.scale == scene_scale
                        && cache.host_draws_pointer == host_draws_pointer
                        && cache.cursor_len <= cache.elements.len()
                        && state.dump.is_none()
                        && state.screencopy_pending.is_empty()
                        // A cache with no band slot recorded has nowhere to splice the band: full build.
                        && ring_plan(&cache.ring, ring_key(state)) != RingPlan::Full
                });
                // The sweep walks every tracked surface, so it runs only when the scene is really
                // rebuilt; a cursor-only paint draws the cached list and cannot see a dead key.
                // Same gate as the DRM full-build branch (`drm/mod.rs:931-933`).
                let full_rebuild = reuse.is_none();
                sweep_dead_surface_outputs(full_rebuild, || state.prune_dead_surface_outputs());
                if let Some(mut cache) = reuse {
                    // The band moved, resized, appeared or hid: only its slice is rebuilt, before the cursor
                    // slice is swapped (the cached cursor length still indexes it).
                    let ring_now = ring_key(state);
                    if ring_plan(&cache.ring, ring_now) == RingPlan::Splice {
                        let replacement = ring_elements(state, backend.renderer());
                        splice_ring(
                            &mut cache.elements,
                            cache.cursor_len,
                            &mut cache.ring,
                            &mut [],
                            &mut [],
                            replacement,
                            ring_now,
                        );
                    }
                    if cache.cursor_len == cursor_len {
                        // Same slot count: each cursor element overwrites its slot. No splice, so
                        // the scene tail is not moved.
                        let slots = cache.elements[..cursor_len].iter_mut();
                        for (slot, element) in slots.zip(cursor) {
                            *slot = element;
                        }
                    } else {
                        cache
                            .elements
                            .splice(0..cache.cursor_len, cursor)
                            .for_each(drop);
                    }
                    (
                        cache.elements,
                        Some((
                            cursor_len,
                            generation,
                            scene_scale,
                            cache.ring,
                            model_revision,
                            stamp_generation,
                            flat,
                            veil,
                        )),
                    )
                } else {
                    let mut elements = cursor;
                    let built = build_elements_recorded(
                        state,
                        backend.renderer(),
                        &mut elements,
                        cursor_len,
                    );
                    let ring = built.scene_ring(cursor_len, ring_key(state));
                    (
                        elements,
                        Some((
                            cursor_len,
                            generation,
                            scene_scale,
                            ring,
                            model_revision,
                            stamp_generation,
                            flat,
                            veil,
                        )),
                    )
                }
            }
        };
    lap.mark(stage_timers::Stage::Elements);
    // Lock and blank frames have no cache key, so their cursor prefix is unknown and taken as 0:
    // their copies keep every element, as before.
    let cursor_prefix = cache_key.as_ref().map_or(0, |key| key.0);
    let output = state.output.clone();
    serve_screencopy_frame(
        state,
        backend.renderer(),
        &output,
        &elements,
        cursor_prefix,
        size,
    );
    // The nested winit backend paints one window. Its optional virtual outputs have no
    // independent framebuffer, so refuse their requests instead of leaving clients waiting.
    crate::screencopy::fail(std::mem::take(&mut state.screencopy_pending));
    serve_switcher_thumbs(state, backend.renderer());
    lap.mark(stage_timers::Stage::Readbacks);
    // Partial repaint: when the driver reports a valid swapchain age, the damage tracker only
    // touches the rectangles that changed (the pointer is the common case), instead of clearing
    // and redrawing the full output on every motion event. Some nested software-EGL drivers return
    // no age; zero remains the safe full-repaint fallback.
    // Software renderers are latched at startup (see `log_gl_renderer`): the nested winit EGL
    // surface answers EGL_BAD_SURFACE to BUFFER_AGE, which smithay logs as an ERROR per query.
    // A refusal from any other driver is latched on its first answer and repainted in full.
    // The first frame is never queried: before its first submit the nested EGL surface is not
    // yet bound and presented, so the query answers EGL_BAD_SURFACE and latches a full repaint.
    // Cursor-only motion is the one case where a real swapchain age is not needed: the scene is
    // unchanged, so the frame on screen differs from the next one only in the old and new cursor
    // rectangles. Smithay's tracker computes exactly those from the moved element (its previous
    // geometry plus its current one) when age is 1, with no stale older frames added. This is used
    // only after a post-present query proved the surface can swap with damage; without that proof
    // a partial draw would present an undrawn back buffer, so age 0 stays mandatory.
    let filter = state.colour_filter;
    let zoom = state.zoom_level;
    // The composite pass serves both the colour filter and the magnifier; the default (no filter,
    // zoom 1) draws the window tracker path unchanged.
    let composite = filter != ColourFilter::None || zoom > ZOOM_LEVEL_MIN;
    let damage_swap = WINIT_DAMAGE_SWAP.load(std::sync::atomic::Ordering::Relaxed);
    // The nested backend has no hardware cursor plane, so the cursor path is the overlay damage path
    // exactly when nothing forces a scene paint and the winit swap proved damage-capable.
    let pointer_path = cursor_path(
        scene_dirty || state.dump.is_some() || state.session_locked || composite,
        false,
        damage_swap,
    );
    let cursor_only = pointer_path == CursorPath::OverlayDamage;
    let fallback_age = if buffer_age_probe_allowed(
        FIRST_FRAME_SUBMITTED.load(std::sync::atomic::Ordering::Relaxed),
        BUFFER_AGE_REFUSED.load(std::sync::atomic::Ordering::Relaxed),
    ) {
        backend.buffer_age().unwrap_or_else(|| {
            BUFFER_AGE_REFUSED.store(true, std::sync::atomic::Ordering::Relaxed);
            0
        })
    } else {
        0
    };
    let age = frame_age(cursor_only, damage_swap, fallback_age);
    // A retained texture + full blit was measured slower than direct window damage under llvmpipe
    // (marquee 142% vs 89% CPU, one run each), so the window path stays the only one.
    if composite && state.colour_program.is_none() {
        state.colour_program = Some(match crate::colour_pass::compile(backend.renderer()) {
            Ok(program) => Ok(program),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: colour filter shader failed: {error}"
                );
                Err(())
            }
        });
    }
    let composite_program = match &state.colour_program {
        Some(Ok(program)) if composite => Some(program.clone()),
        _ => None,
    };
    let matrix = effective_matrix(filter);
    let scale = state.output_scale();
    // The pointer is followed in the frame of the output under it (layout space to output space).
    let primary = [state.output_rect()];
    let outputs = crate::output_layout::pointer_layout(&state.pointer_layout, &primary);
    let (px, py) =
        crate::output_layout::relative_to_output(outputs, state.pointer.x, state.pointer.y);
    let view = crate::zoom::viewport(
        state.zoom_follow,
        (f64::from(size.w), f64::from(size.h)),
        zoom,
        (px * scale, py * scale),
        state.zoom_origin,
    );
    state.zoom_origin = Some((view.x, view.y));
    let source = crate::colour_pass::source_rect(view, f64::from(size.h));
    if let Some(path) = state.dump.take() {
        // Readback goes through an offscreen texture: copying from the window surface target
        // left the GL context lost for the next swap (EGL_BAD_ALLOC), so the window path stays
        // readback-free. A filtered dump reads back the filtered pixels, so the runtime proof
        // compares what the filter actually produces.
        match &composite_program {
            Some(program) => {
                let pixels = crate::colour_pass::composite_pixels(
                    backend.renderer(),
                    program,
                    &matrix,
                    source,
                    &state.output,
                    &elements,
                    size,
                )?;
                write_ppm(&path, size, &pixels, readback_is_flipped(&state.output))?;
            }
            None => dump_offscreen(backend.renderer(), &state.output, &elements, size, &path)?,
        }
        // Same frame, every virtual output: `FLAMEWM_DEBUG_OUTPUT_DUMP=<dir>` writes `<dir>/<name>.png`.
        crate::debug_outputs::dump_pngs(state, backend.renderer());
        state.dumped = true;
        if state.exit_after_dump {
            state.loop_signal.stop();
        }
    }
    // Nested equivalent of the DRM scene_ready -> queue_frame pair: scene elements are built,
    // the frame is about to be drawn and submitted to the host window. Gated, so no clock is
    // read and no phase exists while profiling is off.
    let scene_ready = crate::profile::phase_start();
    let damage = if let Some(program) = &composite_program {
        // The composite pass repaints the full output with a fresh tracker, so the window tracker's
        // partial-repaint state is left intact for when the composite is off again.
        // The tracker is kept across frames and rebuilt only when the drawn size, scale or
        // transform changes. draw_composite renders at age 0, so no damage state carries over.
        thread_local! {
            static COMPOSITE_TRACKER: RefCell<
                Option<(dock_backdrop::TrackerKey, OutputDamageTracker)>,
            > = const { RefCell::new(None) };
        }
        // Keyed and sized by the drawn window size (the composite target), not the output mode.
        let key = dock_backdrop::tracker_key(
            (size.w, size.h),
            state.output.current_scale().fractional_scale(),
            state.output.current_transform(),
        );
        let cached = COMPOSITE_TRACKER.with(|slot| slot.borrow_mut().take());
        let mut tracker = match cached {
            Some((tracked, tracker)) if tracked == key => tracker,
            _ => OutputDamageTracker::new(
                size,
                state.output.current_scale().fractional_scale(),
                state.output.current_transform(),
            ),
        };
        let drawn = crate::colour_pass::draw_composite(
            backend,
            program,
            &matrix,
            source,
            &mut tracker,
            &elements,
            size,
        );
        COMPOSITE_TRACKER.with(|slot| *slot.borrow_mut() = Some((key, tracker)));
        drawn?;
        None
    } else {
        let (renderer, mut framebuffer) = backend.bind()?;
        let result =
            state
                .damage
                .render_output(renderer, &mut framebuffer, age, &elements, CLEAR)?;
        let mut damage = result.damage.cloned();
        if cursor_only && damage.is_none() {
            // A repeated motion at the same pixel produces no element damage, so smithay skipped
            // the draw. Repeating with age 0 forces a full draw and full damage, so the swap can
            // never present an undrawn back buffer. Pixels and downstream callbacks stay identical.
            damage = state
                .damage
                .render_output(renderer, &mut framebuffer, 0, &elements, CLEAR)?
                .damage
                .cloned();
        }
        damage
    };
    let feedback = crate::presentation_scale::collect_feedback(state, &state.output);
    lap.mark(stage_timers::Stage::Draw);
    backend.submit(damage.as_deref())?;
    // A held `ext-session-lock` answer waits for a covered frame: this swap presented one.
    if state.session_locked {
        let name = state.output.name();
        state.lock_output_swapped(&name);
    }
    // Only a successful submit is a presented/queued frame: a failed swap records no sample.
    crate::profile::phase_between("scene_flip", scene_ready, crate::profile::phase_start());
    lap.mark(stage_timers::Stage::Submit);
    if !FIRST_FRAME_SUBMITTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let (status, detail) =
            crate::startup_diag::presented_report(crate::startup_diag::ReadyBackend::Winit);
        crate::stage_line(crate::Stage::Presented, status, detail);
    }
    crate::presentation_scale::presented(feedback, &state.output);
    send_frame_callbacks(state);
    lap.mark(stage_timers::Stage::Callbacks);
    // The band's slice rides with the list: a later band change splices it, a window change rebuilds.
    if let Some((
        cursor_len,
        generation,
        scale,
        ring,
        model_revision,
        stamp_generation,
        flat,
        veil,
    )) = cache_key
    {
        WINIT_SCENE.with(|slot| {
            *slot.borrow_mut() = Some(SceneCache {
                generation,
                model_revision,
                stamp_generation,
                flat,
                veil,
                size,
                scale,
                host_draws_pointer,
                cursor_len,
                elements,
                ring,
            });
        });
    }
    Ok(())
}

/// One cached offscreen target: its texture key, tracker key, texture and the damage tracker that
/// rendered it. An entry is only ever handed back for the exact key it was stored under.
struct OffscreenEntry {
    key: crate::colour_pass::TargetKey,
    tracker_key: dock_backdrop::TrackerKey,
    texture: GlesTexture,
    tracker: OutputDamageTracker,
}

/// How many offscreen targets the cache keeps. Alternating readback sizes (PPM dumps, screencopy,
/// switcher thumbnails) each keep their own texture, so none reallocates on every call.
const OFFSCREEN_CAPACITY: usize = 3;

thread_local! {
    /// The most recently used offscreen targets, most recent first, at most `OFFSCREEN_CAPACITY`.
    static OFFSCREEN: RefCell<Vec<OffscreenEntry>> = const { RefCell::new(Vec::new()) };
}

/// Removes and returns the cached entry whose keys match `key` and `tracker_key`, if any.
fn take_offscreen_entry(
    entries: &mut Vec<OffscreenEntry>,
    key: &crate::colour_pass::TargetKey,
    tracker_key: dock_backdrop::TrackerKey,
) -> Option<OffscreenEntry> {
    let index = entries.iter().position(|entry| {
        crate::colour_pass::may_reuse(Some(&entry.key), key) && entry.tracker_key == tracker_key
    })?;
    Some(entries.remove(index))
}

/// Puts `entry` at the front of the cache and drops the least recently used entries beyond the
/// capacity. The entry is stored under its own keys, so no entry can hold a texture of another key.
fn store_offscreen_entry(entries: &mut Vec<OffscreenEntry>, entry: OffscreenEntry) {
    entries.insert(0, entry);
    entries.truncate(OFFSCREEN_CAPACITY);
}

/// Drops every cached offscreen target. Called after the renderer is replaced on a device resume.
pub(crate) fn drop_offscreen_cache() {
    let _ = OFFSCREEN.try_with(|slot| slot.borrow_mut().clear());
    switcher_thumbs::drop_in_flight();
    screencopy_readback::fail_screencopy_in_flight();
}

/// Renders `elements` into an offscreen texture and hands its readback to `read` as RGBA rows
/// (`Abgr8888` bytes, memory order R, G, B, A). The one readback path shared by PPM dumps and
/// screencopy. The bytes are borrowed from the GPU mapping, not copied: `read` runs while the
/// mapping is alive, so it must not keep the slice past its return.
pub fn with_offscreen_pixels<R, E: RenderElement<GlowRenderer>>(
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    elements: &[E],
    size: Size<i32, Physical>,
    read: impl FnOnce(&[u8]) -> R,
) -> Result<R, Box<dyn Error>> {
    let mut entry = draw_offscreen(renderer, output, elements, size)?;
    // The mapping borrows the GPU readback buffer and is dropped at the end of this block, before
    // the texture goes back into the slot. `read` gets the mapped slice directly: no copy.
    let out = {
        let target = renderer.bind(&mut entry.texture)?;
        let mapping = renderer.copy_framebuffer(
            &target,
            Rectangle::from_size(Size::from((size.w, size.h))),
            Fourcc::Abgr8888,
        )?;
        let pixels: &[u8] = renderer.map_texture(&mapping)?;
        read(pixels)
    };
    keep_offscreen(entry);
    Ok(out)
}

/// Draws `elements` offscreen and queues the readback without waiting. The returned fence signals
/// once the copy has landed; mapping before that would block the event loop. The texture can be
/// reused at once: the GPU orders later draws after the queued copy.
fn issue_readback<E: RenderElement<GlowRenderer>>(
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    elements: &[E],
    size: Size<i32, Physical>,
) -> Result<(GlesMapping, SyncPoint), Box<dyn Error>> {
    use smithay::backend::renderer::{Frame as _, Renderer as _};
    let mut entry = draw_offscreen(renderer, output, elements, size)?;
    let queued = {
        let mut target = renderer.bind(&mut entry.texture)?;
        let mapping = renderer.copy_framebuffer(
            &target,
            Rectangle::from_size(Size::from((size.w, size.h))),
            Fourcc::Abgr8888,
        )?;
        // The fence goes last (no draw calls), so it signals only after the copy above.
        let sync = renderer
            .render(&mut target, size, Transform::Normal)?
            .finish()?;
        (mapping, sync)
    };
    keep_offscreen(entry);
    Ok(queued)
}

/// Draws `elements` into a cached offscreen target. The caller reads it and hands it back to
/// [`keep_offscreen`]; an entry dropped on an error is allocated again by the next call.
fn draw_offscreen<E: RenderElement<GlowRenderer>>(
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    elements: &[E],
    size: Size<i32, Physical>,
) -> Result<OffscreenEntry, Box<dyn Error>> {
    // The texture and tracker survive between calls (screencopy runs every frame while a client
    // waits). Each cache entry is keyed by the texture target and by the output's scale and
    // transform, so a rebuilt renderer or a changed output never reuses them. Rendering is at age 0:
    // full repaint.
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let key = crate::colour_pass::TargetKey::new(renderer, size, Fourcc::Abgr8888);
    let tracker_key = dock_backdrop::tracker_key(
        (size.w, size.h),
        output.current_scale().fractional_scale(),
        output.current_transform(),
    );
    let cached = crate::colour_pass::cached_slot_value(
        OFFSCREEN.try_with(|slot| take_offscreen_entry(&mut slot.borrow_mut(), &key, tracker_key)),
    );
    let (mut texture, mut tracker) = match cached {
        Some(entry) => (entry.texture, entry.tracker),
        None => (
            renderer.create_buffer(Fourcc::Abgr8888, buffer_size)?,
            // Sized to the texture actually bound (not the output mode), so the whole target repaints.
            OutputDamageTracker::new(
                size,
                output.current_scale().fractional_scale(),
                output.current_transform(),
            ),
        ),
    };
    {
        let mut target = renderer.bind(&mut texture)?;
        // Clear first: a cached tracker keyed by the same size always repaints the full target.
        crate::colour_pass::clear_target(renderer, &mut target, size)?;
        tracker.render_output(renderer, &mut target, 0, elements, CLEAR)?;
    }
    Ok(OffscreenEntry {
        key,
        tracker_key,
        texture,
        tracker,
    })
}

fn keep_offscreen(entry: OffscreenEntry) {
    // A slot that cannot be reached drops the texture, so the next call allocates.
    let _ = OFFSCREEN.try_with(|slot| store_offscreen_entry(&mut slot.borrow_mut(), entry));
}

pub fn dump_offscreen<E: RenderElement<GlowRenderer>>(
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    elements: &[E],
    size: Size<i32, Physical>,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let flipped = readback_is_flipped(output);
    with_offscreen_pixels(renderer, output, elements, size, |pixels| {
        write_ppm(path, size, pixels, flipped)
    })?
}

/// Whether a readback of `output` must reverse its rows (flipped transforms).
#[must_use]
pub fn readback_is_flipped(output: &smithay::output::Output) -> bool {
    matches!(
        output.current_transform(),
        Transform::Flipped | Transform::Flipped180
    )
}

/// The copies that name `output`, and the rest. Copies for another output cannot be read back
/// from this output, so the caller fails the rest. Order is kept within each side.
fn split_for_output<T>(
    pending: Vec<T>,
    output_of: impl Fn(&T) -> &str,
    output: &str,
) -> (Vec<T>, Vec<T>) {
    pending
        .into_iter()
        .partition(|item| output_of(item) == output)
}

/// The elements one readback draws. The first `cursor_len` entries are the cursor prefix (cursor,
/// drag icon, snap ring); a copy that asks for the cursor gets the whole list, any other copy the
/// list after that prefix.
fn readback_elements<T>(elements: &[T], cursor_len: usize, overlay_cursor: bool) -> &[T] {
    if overlay_cursor {
        elements
    } else {
        elements.get(cursor_len..).unwrap_or(&[])
    }
}

/// `FLAMEWM_SCREENCOPY_DIAG=1` prints one line per screencopy readback: the output, its element
/// counts and the mean colour of the frame it read back. Read once and off by default, so the paint
/// path pays a cached bool and nothing else.
fn screencopy_diag() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("FLAMEWM_SCREENCOPY_DIAG").is_some_and(|value| value != "0")
    })
}

/// Mean `R`, `G`, `B` (0..=255) and the share of pixels with a non-zero colour channel, over one
/// RGBA readback. An all-black capture reads back as zero means and a zero share.
fn readback_summary(rgba: &[u8]) -> (u64, u64, u64, f64) {
    let (mut r, mut g, mut b, mut lit) = (0_u64, 0_u64, 0_u64, 0_u64);
    let pixels = rgba.as_chunks::<4>().0;
    for px in pixels {
        r += u64::from(px[0]);
        g += u64::from(px[1]);
        b += u64::from(px[2]);
        lit += u64::from((px[0] | px[1] | px[2]) != 0);
    }
    let count = pixels.len() as u64;
    if count == 0 {
        return (0, 0, 0, 0.0);
    }
    (r / count, g / count, b / count, lit as f64 / count as f64)
}

/// Answers queued screencopy requests from one readback of the frame about to be shown, for a frame
/// whose elements start with `cursor_len` cursor entries. Does nothing (no GPU work) when no client
/// asked for a copy. Copies
/// for other outputs stay queued; the rest split by `overlay_cursor` into one readback each, so a frame
/// with only cursor-carrying copies still takes one readback.
pub fn serve_screencopy_frame<E: RenderElement<GlowRenderer>>(
    state: &mut State,
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
    elements: &[E],
    cursor_len: usize,
    size: Size<i32, Physical>,
) {
    if state.screencopy_pending.is_empty() {
        return;
    }
    // Dead frames are dropped before any readback: they get no event and take no pixels, and none
    // stays queued, so the scanout `no_screencopy` veto clears with the queue. A frame that dies
    // during the readback is still filtered by `serve`/`fail`.
    let pending = crate::screencopy::live_copies(std::mem::take(&mut state.screencopy_pending));
    if pending.is_empty() {
        return;
    }
    let (mine, others) = split_for_output(pending, |copy| copy.output.as_str(), &output.name());
    state.screencopy_pending = others;
    if mine.is_empty() {
        return;
    }
    let (with_cursor, without_cursor): (
        Vec<crate::screencopy::PendingCopy>,
        Vec<crate::screencopy::PendingCopy>,
    ) = mine.into_iter().partition(|copy| copy.overlay_cursor);
    let width = size.w.max(0) as u32;
    let height = size.h.max(0) as u32;
    for (overlay_cursor, group) in [(true, with_cursor), (false, without_cursor)] {
        if group.is_empty() {
            continue;
        }
        let draw = readback_elements(elements, cursor_len, overlay_cursor);
        let diag = screencopy_diag().then(|| {
            format!(
                "flamewm-screencopy-diag: output={} size={width}x{height} copies={} \
                 overlay_cursor={overlay_cursor} cursor_prefix={cursor_len} elements={} drawn={}",
                output.name(),
                group.len(),
                elements.len(),
                draw.len(),
            )
        });
        let stamp = crate::screencopy::timestamp();
        match issue_readback(renderer, output, draw, size) {
            Ok((mapping, sync)) => screencopy_readback::push_in_flight(
                state,
                screencopy_readback::InFlight {
                    copies: group,
                    mapping,
                    sync,
                    issued: Instant::now(),
                    stamp,
                    output: output.name(),
                    announced: state.screencopy_capture_size(&output.name()),
                    width,
                    height,
                    diag,
                },
            ),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: screencopy readback failed: {error}");
                crate::screencopy::fail(group);
            }
        }
    }
}

/// Callback interval for a window fully covered by one above it (see `send_frame_callbacks`).
const OCCLUDED_FRAME_INTERVAL: Duration = Duration::from_secs(1);

/// The current refresh of `output` in millihertz, 60 Hz when no mode is set.
pub(crate) fn output_millihertz(output: &smithay::output::Output) -> i32 {
    output
        .current_mode()
        .map_or(60_000, |mode| mode.refresh.max(1))
}

/// The throttle for a refresh in millihertz (`60_000` is 60 Hz): nine tenths of one vblank period.
/// smithay sends when the last callback is strictly more than the throttle old, and timestamps have
/// millisecond precision, so a full period could skip a vblank; the slack keeps one per vblank.
pub(crate) fn throttle_for_millihertz(millihertz: i32) -> Duration {
    let period_ns = 1_000_000_000_000 / u64::try_from(millihertz.max(1)).unwrap_or(60_000);
    Duration::from_nanos(period_ns * 9 / 10)
}

#[cfg(test)]
mod frame_callback_cadence_tests {
    use super::{OCCLUDED_FRAME_INTERVAL, throttle_for_millihertz};
    use std::time::Duration;

    /// Runs one simulated second of vblank passes at `millihertz` and counts the callbacks smithay
    /// would send. A pass at `k * period` sends when nothing was sent yet or the last send is strictly
    /// more than `throttle` old. Returns `(sent, passes)`.
    fn one_second(millihertz: i32, throttle: Duration) -> (usize, usize) {
        let period_ns = 1_000_000_000_000u64 / u64::try_from(millihertz).unwrap_or(60_000);
        let throttle_ns = u64::try_from(throttle.as_nanos()).unwrap_or(u64::MAX);
        let mut last: Option<u64> = None;
        let (mut sent, mut passes) = (0, 0);
        for k in 0u64.. {
            let t = k * period_ns;
            if t >= 1_000_000_000 {
                break;
            }
            passes += 1;
            let due = match last {
                None => true,
                Some(prev) => t - prev > throttle_ns,
            };
            if due {
                last = Some(t);
                sent += 1;
            }
        }
        (sent, passes)
    }

    #[test]
    fn visible_window_is_answered_on_every_vblank_of_its_own_output() {
        for millihertz in [60_000, 144_000, 240_000] {
            let (sent, passes) = one_second(millihertz, throttle_for_millihertz(millihertz));
            assert_eq!(sent, passes, "{millihertz} mHz must answer each vblank");
        }
    }

    #[test]
    fn fixed_16ms_throttle_would_halve_a_144hz_output() {
        // The regression this change removes: the old fixed 16 ms throttle answers about one vblank
        // in three at 144 Hz (48 of 145) and about one in four at 240 Hz.
        let (sent, passes) = one_second(144_000, Duration::from_millis(16));
        assert!(sent * 2 < passes, "fixed 16 ms sent {sent} of {passes}");
        let (sent, passes) = one_second(240_000, Duration::from_millis(16));
        assert!(sent * 3 < passes, "fixed 16 ms sent {sent} of {passes}");
    }

    #[test]
    fn covered_window_gets_one_callback_per_second_at_any_refresh() {
        for millihertz in [60_000, 144_000, 240_000] {
            let (sent, _) = one_second(millihertz, OCCLUDED_FRAME_INTERVAL);
            assert_eq!(sent, 1, "{millihertz} mHz covered window");
        }
    }
}

type SurfaceCallback = (
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    Option<Duration>,
);

/// Scratch reused by every painted frame on this thread. Clearing a `Vec`, `HashMap` or `HashSet`
/// keeps its allocation, so a steady-state frame pays for none of these containers. Inner group Vecs
/// move between `groups` and `pool` instead of being dropped each frame.
#[derive(Default)]
struct CallbackScratch {
    order: Vec<(crate::model::WindowId, crate::model::Rect)>,
    on_output: std::collections::HashSet<crate::model::WindowId>,
    occlusion: OcclusionCache,
    layout: Vec<(crate::model::Rect, String)>,
    /// Bumped only when `layout` is rebuilt with different contents. Keys the primary-output cache
    /// in `scene`, which then compares one integer per window instead of the whole layout.
    layout_stamp: u64,
    groups: HashMap<usize, Vec<SurfaceCallback>>,
    pool: Vec<Vec<SurfaceCallback>>,
}

/// The covered windows of the last callback pass, keyed by the exact `(id, frame)` list they were
/// computed from. `occlusion::occluded_into` (production) is a pure function of that list, so an
/// equal list yields an equal set. The allocating `occlusion::occluded` is test-only. Keying by the content rather than by the scene generation is exact: a frame, stacking
/// or visibility change always alters the list, and a cursor-only paint leaves it identical.
#[derive(Default)]
struct OcclusionCache {
    key: Vec<WindowFrame>,
    covered: std::collections::HashSet<crate::model::WindowId>,
    /// Reused scratch for `occlusion::occluded_into`, so a recompute allocates nothing.
    covers_seen: Vec<crate::model::Rect>,
    covered_ids: Vec<crate::model::WindowId>,
}

/// One toplevel as the occlusion pass sees it: its id and the frame it occupies.
type WindowFrame = (crate::model::WindowId, crate::model::Rect);

impl OcclusionCache {
    /// Recomputes the covered set only when `order` differs from the cached key. Returns whether it
    /// recomputed. `occluded` is a parameter so tests can count recomputations; production passes
    /// `occlusion::occluded_into`, which fills the cache's own scratch buffers.
    fn refresh(
        &mut self,
        order: &[WindowFrame],
        occluded: impl FnOnce(
            &[WindowFrame],
            &mut Vec<crate::model::Rect>,
            &mut Vec<crate::model::WindowId>,
        ),
    ) -> bool {
        if self.key.as_slice() == order {
            return false;
        }
        self.key.clear();
        self.key.extend_from_slice(order);
        occluded(order, &mut self.covers_seen, &mut self.covered_ids);
        self.covered.clear();
        self.covered.extend(self.covered_ids.iter().copied());
        true
    }

    fn is_covered(&self, id: crate::model::WindowId) -> bool {
        self.covered.contains(&id)
    }
}

thread_local! {
    static CALLBACK_SCRATCH: RefCell<CallbackScratch> =
        RefCell::new(CallbackScratch::default());
}

/// Appends to `groups[index]`, recycling a previously used Vec from `pool` when the group is new.
fn push_group<T>(
    groups: &mut HashMap<usize, Vec<T>>,
    pool: &mut Vec<Vec<T>>,
    index: usize,
    value: T,
) {
    let group = groups.entry(index).or_insert_with(|| {
        let mut recycled = pool.pop().unwrap_or_default();
        recycled.clear();
        recycled
    });
    group.push(value);
}

fn send_frame_callbacks(state: &State) {
    // Frame callback `done` stamps and smithay's per-surface throttle both need a monotonic clock:
    // `SurfaceFrameThrottlingState::update` subtracts the last stamp, so a wall-clock step backwards
    // stalls throttled callbacks. Read the same CLOCK_MONOTONIC base `presentation_scale` reports
    // through `wp_presentation`, keeping callbacks and presentation stamps on one clock for every
    // output. Realtime ms since the epoch also wrapped this u32 stamp about every 49 days.
    let time: Duration = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
        .now()
        .into();
    // Visible windows are paced to this output's own refresh, as on the DRM path. A fixed 16 ms
    // throttle answered a 144 Hz output at 48 Hz and a 240 Hz one at about 60 Hz.
    let throttle = Some(throttle_for_millihertz(output_millihertz(&state.output)));
    let output = &state.output;
    let scale = state.output_scale();
    // Same visible area the frame builder culls against, so a window whose elements are skipped
    // also gets no callback.
    let visible = client_backdrop_rect(state.output_rect(), scale);
    // A window fully inside one on-output window above it is not seen: its client gets one callback
    // per second instead of one per refresh. Uncovered windows keep the refresh pacing, so a window
    // revealed by a raise is never held behind a recent timestamp. Same rule as the DRM path.
    CALLBACK_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let CallbackScratch {
            order,
            on_output,
            occlusion,
            layout,
            layout_stamp,
            groups,
            pool,
        } = &mut *scratch;
        // Recycle last frame's group Vecs and clear the other scratch containers. Their allocations
        // stay live, so a steady-state frame allocates none of these four collections.
        for (_, values) in groups.drain() {
            pool.push(values);
        }
        order.clear();
        order.extend(
            state
                .model
                .visible_top_first_iter()
                .filter_map(|id| {
                    let managed = state.model.get(id)?;
                    Some((id, state.holds.presented(managed).frame()))
                })
                .filter(|(_, frame)| frame_reaches_output(*frame, scale, visible)),
        );
        // Steady-state frames with an unchanged window stack reuse the covered set outright.
        occlusion.refresh(order.as_slice(), crate::model::occlusion::occluded_into);
        // Every non-hidden toplevel that reaches the output is already in `order`: reuse that set
        // instead of re-projecting each window's frame through `frame_reaches_output` below.
        on_output.clear();
        on_output.extend(order.iter().map(|(id, _)| *id));
        let throttle_for = |id: crate::model::WindowId| {
            if occlusion.is_covered(id) {
                Some(OCCLUDED_FRAME_INTERVAL)
            } else {
                throttle
            }
        };
        // Primary outputs of the surfaces, in `pointer_layout` order. Rebuild only when the layout
        // actually changes; steady-state frames borrow the cached pairs without cloning any name.
        let changed = layout.len() != state.pointer_layout.len()
            || layout.len() != state.layout_outputs.len()
            || layout
                .iter()
                .zip(state.pointer_layout.iter().zip(state.layout_outputs.iter()))
                .any(|((rect, name), (live_rect, live_name))| {
                    *rect != *live_rect || name.as_str() != live_name.as_str()
                });
        if changed {
            // The stamp moves with the contents, so the scene cache drops its homes exactly when the
            // layout it was computed against is replaced.
            *layout_stamp = layout_stamp.wrapping_add(1);
            // Same rows as the zipped `extend` this replaces (length is the shorter of the two lists),
            // but each existing name buffer is reused through `clone_from` instead of being dropped and
            // reallocated. Only a layout change reaches this branch.
            let rows = state.pointer_layout.len().min(state.layout_outputs.len());
            layout.resize_with(rows, || {
                (crate::model::Rect::new(0, 0, 0, 0), String::new())
            });
            for (row, (rect, name)) in layout
                .iter_mut()
                .zip(state.pointer_layout.iter().zip(state.layout_outputs.iter()))
            {
                row.0 = *rect;
                row.1.clone_from(name);
            }
        }
        // One group per output. A surface straddling two outputs is attributed to the one holding most
        // of it, so it gets one callback per frame rather than one from each output it touches.
        for (id, top) in &state.toplevels {
            // A hidden window (other workspace, minimised) gets no frame callback: the callback is what
            // unblocks the client's next commit, so it would keep rasterising off screen at the refresh
            // rate. The first frame after the window is shown resumes its pipeline.
            if state.model.is_hidden(*id) {
                continue;
            }
            // Off-output window: fully clipped, so its element list is skipped and any callback would
            // only drive rasterisation nobody can see.
            let home = state.model.get(*id);
            if home.is_some_and(|_| !on_output.contains(id)) {
                continue;
            }
            let frame = home.map_or(
                crate::model::Rect::new(0, 0, 0, 0),
                crate::model::Managed::frame,
            );
            let surface = top.wl_surface();
            let index = crate::scene::primary_output_for(
                smithay::reexports::wayland_server::Resource::id(surface),
                *layout_stamp,
                layout.as_slice(),
                frame,
            );
            let window_throttle = throttle_for(*id);
            push_group(
                &mut *groups,
                &mut *pool,
                index,
                (surface.clone(), window_throttle),
            );
            // Popups inherit their parent's output: they are placed beside the parent frame and were
            // already dispatched with the parent's throttle.
            for (popup, _) in PopupManager::popups_for_surface(surface) {
                push_group(
                    &mut *groups,
                    &mut *pool,
                    index,
                    (popup.wl_surface().clone(), window_throttle),
                );
            }
        }
        // XWayland presents only after its previous frame callback: without these, an X11 client
        // keeps the first (usually blank) buffer on screen. Hidden managed windows are skipped for the
        // same reason as hidden Wayland toplevels above, and an off-output frame is skipped too;
        // unmanaged ones (docks, menus) are always drawn.
        for (id, window) in &state.x11 {
            if state.model.is_hidden(*id) {
                continue;
            }
            let home = state.model.get(*id);
            if home.is_some_and(|_| !on_output.contains(id)) {
                continue;
            }
            let Some(surface) = window.wl_surface() else {
                continue;
            };
            let frame = home.map_or_else(
                || {
                    let g = window.geometry();
                    crate::model::Rect::new(g.loc.x, g.loc.y, g.size.w, g.size.h)
                },
                crate::model::Managed::frame,
            );
            let index = crate::scene::primary_output_for(
                smithay::reexports::wayland_server::Resource::id(&surface),
                *layout_stamp,
                layout.as_slice(),
                frame,
            );
            push_group(
                &mut *groups,
                &mut *pool,
                index,
                (surface, throttle_for(*id)),
            );
        }
        for entry in &state.unmanaged {
            let Some(surface) = entry.surface.wl_surface() else {
                continue;
            };
            let g = entry.visible_rect();
            let rect = crate::model::Rect::new(g.loc.x, g.loc.y, g.size.w, g.size.h);
            let index = crate::scene::primary_output_for(
                smithay::reexports::wayland_server::Resource::id(&surface),
                *layout_stamp,
                layout.as_slice(),
                rect,
            );
            push_group(&mut *groups, &mut *pool, index, (surface, throttle));
        }
        // Scoped so the per-output layer map lock is released before the cursor callback, never held
        // across unrelated work (smithay deadlocks on a second guard for the same output).
        {
            let map = layer_map_for_output(output);
            for layer in map.layers() {
                let surface = layer.layer_surface().wl_surface().clone();
                // A layer belongs to the output whose map holds it; `surface_outputs` is the owner's
                // record of that assignment, with the primary as the single-output fallback.
                let index = state
                    .surface_outputs
                    .output_of(&smithay::reexports::wayland_server::Resource::id(&surface))
                    .and_then(|name| state.layout_outputs.iter().position(|n| n == name))
                    .unwrap_or(crate::scene::PRIMARY_OUTPUT);
                push_group(&mut *groups, &mut *pool, index, (surface, throttle));
            }
        }
        for (index, surfaces) in groups.iter() {
            let target = if *index == crate::scene::PRIMARY_OUTPUT {
                &state.output
            } else {
                // scene indices are layout-output indices; debug/virtual modes prepend a primary
                // row without a handle, so resolve through the cached layout name.
                state
                    .layout_outputs
                    .get(*index)
                    .map_or(&state.output, |name| state.output_handle_ref(name))
            };
            for (surface, window_throttle) in surfaces {
                send_frames_surface_tree(surface, target, time, *window_throttle, |_, _| {
                    Some(target.clone())
                });
            }
        }
        // Final callbacks: the cursor is not a scene owner, so it keeps the primary output.
        send_cursor_frame(state, time);
    });
}

/// Frame callback for the client's cursor surface, so an animated cursor keeps committing.
pub fn send_cursor_frame(state: &State, time: Duration) {
    if let smithay::input::pointer::CursorImageStatus::Surface(surface) = &state.cursor_status {
        let output = &state.output;
        send_frames_surface_tree(surface, output, time, None, |_, _| Some(output.clone()));
    }
    // The drag icon keeps committing (animated icons) for as long as the drag holds it.
    if let Some(icon) = crate::dnd_icon::surface(state.dnd_icon.as_ref()) {
        let output = &state.output;
        send_frames_surface_tree(icon, output, time, None, |_, _| Some(output.clone()));
    }
}

/// Writes a framebuffer readback as binary PPM (P6), converting BGRA rows to RGB.
///
/// `flip_rows` reverses the row order. A GL readback starts at the bottom row, so it is upright
/// for a `Transform::Normal` output and upside down once the surface flip is in the transform.
fn write_ppm(
    path: &Path,
    size: Size<i32, Physical>,
    pixels: &[u8],
    flip_rows: bool,
) -> Result<(), Box<dyn Error>> {
    let row = size.w.max(0) as usize * 4;
    // `chunks_exact(0)` panics; an empty or negative-width frame has nothing to write.
    if row == 0 {
        return Err("frame has no pixels to write".into());
    }
    let mut out = format!("P6\n{} {}\n255\n", size.w, size.h).into_bytes();
    let mut lines: Vec<&[u8]> = pixels.chunks_exact(row).collect();
    if flip_rows {
        lines.reverse();
    }
    for line in lines {
        for px in line.as_chunks::<4>().0 {
            out.extend_from_slice(&px[..3]);
        }
    }
    std::fs::write(path, out)?;
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: wrote frame {}x{} to {}",
        size.w,
        size.h,
        path.display()
    );
    Ok(())
}

pub(crate) fn packaged_root() -> std::path::PathBuf {
    flamewm_api::paths::packaged_root(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .as_path(),
    )
}

/// Serializes tests that mutate or compare frames against the process-wide glass statics.
#[cfg(test)]
pub(crate) static GLASS_STATICS: std::sync::Mutex<()> = std::sync::Mutex::new(());

mod gl_probe;
pub use gl_probe::*;

#[cfg(test)]
mod body_extent_tests {
    use super::{Rect, body_extent};

    #[test]
    fn body_follows_a_smaller_committed_client_and_never_grows() {
        let configured = Rect::new(10, 20, 640, 420);
        // foot at 125%: the grid is 640x408 logical; the configured rect is 420 tall.
        assert_eq!(
            body_extent(configured, Some((640, 408))),
            Rect::new(10, 20, 640, 408)
        );
        // A client larger than the rect is clipped by the client's own clip, not stretched here.
        assert_eq!(body_extent(configured, Some((700, 500))), configured);
        // Before the first buffer there is no drawn size: the configured rect stands.
        assert_eq!(body_extent(configured, None), configured);
    }
}

#[cfg(test)]
mod physical_point_guard {
    use super::physical_point;

    #[test]
    fn outline_offsets_round_like_surfaces_at_fractional_scale() {
        // 10 logical * 1.25 = 12.5 must round to 13 (surface rule), not stay fractional.
        let p = physical_point(0, 10, 1.25);
        assert_eq!((p.x, p.y), (0, 13));
        assert_eq!(physical_point(-30, -50, 1.5).x, -45);
    }
}

#[cfg(test)]
mod lock_cover_placeholder_tests {
    use super::*;

    #[test]
    fn the_veil_sits_in_front_of_the_lock_frame() {
        assert_eq!(under_veil(Some("veil"), vec!["lock"]), ["veil", "lock"]);
        assert_eq!(under_veil(None, vec!["lock"]), ["lock"]);
    }

    #[test]
    fn a_placeholder_fills_the_reported_output_mode() {
        let mode = Size::<i32, Physical>::from((2560, 1440));
        let rect = lock_placeholder_rect(Some(mode), Size::from((1280u32, 720u32)), 1.25);
        assert_eq!(rect.size, mode);
        assert_eq!(rect.loc, Point::from((0, 0)));
    }

    #[test]
    fn a_placeholder_falls_back_to_the_scaled_output_size() {
        let rect = lock_placeholder_rect(None, Size::from((1280u32, 720u32)), 1.5);
        assert_eq!(rect.size, Size::<i32, Physical>::from((1920, 1080)));
    }

    #[test]
    fn a_placeholder_is_an_opaque_solid_cover() {
        let rect = Rectangle::from_size(Size::<i32, Physical>::from((640, 480)));
        assert!(matches!(solid_lock_cover("DP-1", rect), Elem::Solid(_)));
        assert_eq!(LOCK_COVER[3], 1.0);
    }
}

#[cfg(test)]
mod solid_slot_cache_tests {
    use super::*;

    fn reset() {
        SOLID_SLOTS.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.slots.clear();
            cache.seq = 0;
        });
    }

    fn rect() -> Rectangle<i32, Physical> {
        Rectangle::from_size(Size::<i32, Physical>::from((640, 480)))
    }

    fn holds(key: SolidKey) -> bool {
        SOLID_SLOTS.with(|cache| cache.borrow().slots.contains_key(&key))
    }

    #[test]
    fn the_solid_slot_map_never_exceeds_its_bound() {
        reset();
        for n in 0..(MAX_SOLID_SLOTS as u64 + 64) {
            let _ = stable_solid(SolidKey::Backdrop(n), rect(), CLEAR);
        }
        assert_eq!(
            SOLID_SLOTS.with(|cache| cache.borrow().slots.len()),
            MAX_SOLID_SLOTS,
            "one eviction per insertion over the bound keeps the exact bound"
        );
        assert!(holds(SolidKey::Backdrop(MAX_SOLID_SLOTS as u64 + 63)));
    }

    #[test]
    fn eviction_drops_the_least_recently_used_solid_not_an_fifo_oldest() {
        reset();
        for n in 0..(MAX_SOLID_SLOTS as u64) {
            let _ = stable_solid(SolidKey::Backdrop(n), rect(), CLEAR);
        }
        // Make the oldest key fresh again before crossing the bound: key 1 is now the LRU.
        let _ = stable_solid(SolidKey::Backdrop(0), rect(), CLEAR);
        let _ = stable_solid(SolidKey::Backdrop(MAX_SOLID_SLOTS as u64), rect(), CLEAR);
        assert!(holds(SolidKey::Backdrop(0)), "the touched key survives");
        assert!(!holds(SolidKey::Backdrop(1)), "the true LRU is evicted");
        assert!(holds(SolidKey::Backdrop(MAX_SOLID_SLOTS as u64)));
    }

    #[test]
    fn an_evicted_lock_cover_keeps_its_opaque_pixels_and_reuse_signal() {
        reset();
        let key = SolidKey::LockCover("DP-1".into(), 640, 480);
        let first = stable_solid(key.clone(), rect(), LOCK_COVER);
        let reused = stable_solid(key.clone(), rect(), LOCK_COVER);
        let (_, commit) = SOLID_SLOTS.with(|cache| {
            let cache = cache.borrow();
            let slot = &cache.slots[&key];
            (slot.id.clone(), slot.commit)
        });
        assert_eq!(
            first.id(),
            reused.id(),
            "an unchanged key reuses its identity"
        );
        assert_eq!(
            commit,
            CommitCounter::default(),
            "an unchanged cover has no new damage"
        );

        for n in 0..(MAX_SOLID_SLOTS as u64) {
            let _ = stable_solid(SolidKey::Backdrop(n), rect(), CLEAR);
        }
        assert!(!holds(key.clone()), "the cover slot was reclaimed");
        let recreated = stable_solid(key.clone(), rect(), LOCK_COVER);
        let (geometry, color) = SOLID_SLOTS.with(|cache| {
            let cache = cache.borrow();
            let slot = &cache.slots[&key];
            (slot.geometry, slot.color)
        });
        assert_eq!(geometry, rect(), "the recreated cover fills the same area");
        assert_eq!(color, LOCK_COVER, "the recreated cover stays opaque black");
        assert_ne!(
            recreated.id(),
            first.id(),
            "a recreated slot gets a fresh identity"
        );
    }
}

#[cfg(test)]
mod dead_surface_sweep_tests {
    use super::sweep_dead_surface_outputs;

    #[test]
    fn cursor_only_paints_do_not_sweep_but_full_rebuilds_do() {
        let mut sweeps = 0;
        sweep_dead_surface_outputs(false, || sweeps += 1);
        assert_eq!(sweeps, 0, "reused scene must not walk dead surface tags");
        sweep_dead_surface_outputs(true, || sweeps += 1);
        assert_eq!(sweeps, 1, "the next full rebuild sweeps once");
    }
}

#[cfg(test)]
mod client_run_tests {
    use super::{ClientRun, absolute_run, relative_run};

    #[test]
    fn a_relative_run_follows_a_cursor_slice_that_changed_length() {
        // Absolute 10..14 behind a 2-element cursor slice.
        let stored = relative_run(
            ClientRun {
                id: 3,
                start: 10,
                end: 14,
            },
            2,
        );
        assert_eq!(absolute_run(stored, 2), 10..14);
        // The cursor slice grew by three: the same run now sits 13..17.
        assert_eq!(absolute_run(stored, 5), 13..17);
    }
}

#[cfg(test)]
mod ring_slice_tests {
    use super::{
        ClientRun, RingKey, RingPlan, SCENE_RUNS, SamplerOwner, SceneRing, SceneRuns, SceneSampler,
        absolute_run, note_ring, relative_span, ring_plan, splice_ring,
    };
    use crate::model::Rect;

    const BAND: Rect = Rect {
        x: 10,
        y: 20,
        w: 200,
        h: 100,
    };

    fn key(rect: Rect) -> Option<RingKey> {
        Some(RingKey {
            rect,
            origin: (0, 0),
        })
    }

    #[test]
    fn a_hidden_band_records_an_empty_slot_at_its_place() {
        // The walk reaches the desktop layer with the band hidden: it records the slot, empty.
        SCENE_RUNS.with(|slot| *slot.borrow_mut() = Some(SceneRuns::default()));
        note_ring(5, 5);
        let recorded = SCENE_RUNS.with(|slot| slot.borrow_mut().take()).unwrap();
        assert_eq!(recorded.ring, Some(5..5));
        let ring = recorded.scene_ring(2, None);
        assert!(ring.placed);
        assert_eq!(ring.span, 3..3, "relative to the cursor slice");
        assert_eq!(ring.key, None);
        // A walk that placed no slot yields an unplaced ring, which needs a full build later.
        assert_eq!(
            SceneRuns::default().scene_ring(2, None),
            SceneRing::default()
        );
    }

    #[test]
    fn a_drawn_band_records_its_absolute_span() {
        SCENE_RUNS.with(|slot| *slot.borrow_mut() = Some(SceneRuns::default()));
        note_ring(4, 6);
        let recorded = SCENE_RUNS.with(|slot| slot.borrow_mut().take()).unwrap();
        assert_eq!(recorded.ring, Some(4..6));
        // Outside a recording a note is dropped, so a capture never writes a stale span.
        note_ring(9, 12);
        assert!(SCENE_RUNS.with(|slot| slot.borrow().is_none()));
    }

    #[test]
    fn the_plan_keeps_an_unchanged_band_and_splices_a_moved_or_hidden_one() {
        let cached = SceneRing {
            span: 0..3,
            key: key(BAND),
            placed: true,
        };
        assert_eq!(ring_plan(&cached, key(BAND)), RingPlan::Keep);
        let moved = Rect { x: 15, ..BAND };
        assert_eq!(ring_plan(&cached, key(moved)), RingPlan::Splice);
        assert_eq!(ring_plan(&cached, None), RingPlan::Splice, "hide");
    }

    #[test]
    fn a_hidden_slot_splices_the_band_in_on_its_first_show() {
        // The cached scene was built with the band hidden: its empty slot takes the band on show.
        let hidden = SceneRing {
            span: 3..3,
            key: None,
            placed: true,
        };
        assert_eq!(
            ring_plan(&hidden, key(BAND)),
            RingPlan::Splice,
            "first show"
        );
        assert_eq!(ring_plan(&hidden, None), RingPlan::Keep);
    }

    #[test]
    fn a_band_with_no_recorded_slot_needs_a_full_build() {
        let none = SceneRing::default();
        assert_eq!(ring_plan(&none, key(BAND)), RingPlan::Full);
        assert_eq!(ring_plan(&none, None), RingPlan::Keep);
    }

    #[test]
    fn a_band_splice_keeps_prefix_and_suffix_ids_and_shifts_later_runs() {
        // Cursor 1,2 · band 10,11,12 · window 20..23 (its run sits behind the band).
        let mut elements = vec![1, 2, 10, 11, 12, 20, 21, 22, 23];
        let mut ring = SceneRing {
            span: relative_span(2..5, 2),
            key: key(BAND),
            placed: true,
        };
        let mut runs = [ClientRun {
            id: 7,
            start: 3,
            end: 7,
        }];
        assert_eq!(absolute_run(runs[0], 2), 5..9);

        // Shrink the band to two elements: the window run moves one slot forward.
        splice_ring(
            &mut elements,
            2,
            &mut ring,
            &mut runs,
            &mut [],
            vec![30, 31],
            key(BAND),
        );
        assert_eq!(elements, vec![1, 2, 30, 31, 20, 21, 22, 23]);
        assert_eq!(ring.span, 0..2);
        assert_eq!(absolute_run(runs[0], 2), 4..8);
        assert_eq!(&elements[absolute_run(runs[0], 2)], &[20, 21, 22, 23]);

        // Grow it to four: the run moves two slots back.
        splice_ring(
            &mut elements,
            2,
            &mut ring,
            &mut runs,
            &mut [],
            vec![40, 41, 42, 43],
            key(BAND),
        );
        assert_eq!(elements, vec![1, 2, 40, 41, 42, 43, 20, 21, 22, 23]);
        assert_eq!(&elements[absolute_run(runs[0], 2)], &[20, 21, 22, 23]);

        // Same length: prefix, suffix and runs are untouched.
        splice_ring(
            &mut elements,
            2,
            &mut ring,
            &mut runs,
            &mut [],
            vec![50, 51, 52, 53],
            key(BAND),
        );
        assert_eq!(&elements[..2], &[1, 2]);
        assert_eq!(&elements[6..], &[20, 21, 22, 23]);
        assert_eq!(absolute_run(runs[0], 2), 6..10);
    }

    #[test]
    fn a_first_show_splice_into_an_empty_slot_shifts_later_runs_and_samplers() {
        // Cursor 1,2 · hidden band slot at 2 · window 20..24 (run relative 0..4, sampler at its first element).
        let mut elements = vec![1, 2, 20, 21, 22, 23];
        let mut ring = SceneRing {
            span: relative_span(2..2, 2),
            key: None,
            placed: true,
        };
        let mut runs = [ClientRun {
            id: 7,
            start: 0,
            end: 4,
        }];
        let sampler_rect: smithay::utils::Rectangle<i32, smithay::utils::Physical> =
            smithay::utils::Rectangle::new((0, 0).into(), (1, 1).into());
        let mut samplers = [SceneSampler {
            owner: SamplerOwner::Unknown,
            element: Some(0),
            rect: sampler_rect,
        }];
        splice_ring(
            &mut elements,
            2,
            &mut ring,
            &mut runs,
            &mut samplers,
            vec![30, 31, 32],
            key(BAND),
        );
        assert_eq!(elements, vec![1, 2, 30, 31, 32, 20, 21, 22, 23]);
        assert_eq!(ring.span, 0..3);
        assert!(ring.placed);
        assert_eq!(&elements[absolute_run(runs[0], 2)], &[20, 21, 22, 23]);
        assert_eq!(
            samplers[0].element,
            Some(3),
            "the sampler moves with the window"
        );
    }

    #[test]
    fn a_hide_splices_the_band_out_and_a_later_run_follows_it() {
        let mut elements = vec![1, 2, 10, 11, 12, 20, 21, 22, 23];
        let mut ring = SceneRing {
            span: relative_span(2..5, 2),
            key: key(BAND),
            placed: true,
        };
        let mut runs = [ClientRun {
            id: 7,
            start: 3,
            end: 7,
        }];
        splice_ring(
            &mut elements,
            2,
            &mut ring,
            &mut runs,
            &mut [],
            Vec::new(),
            None,
        );
        assert_eq!(elements, vec![1, 2, 20, 21, 22, 23]);
        assert_eq!(ring.span.len(), 0);
        assert_eq!(ring.key, None);
        assert!(
            ring.placed,
            "the hidden slot stays placed for the next show"
        );
        assert_eq!(&elements[absolute_run(runs[0], 2)], &[20, 21, 22, 23]);
    }

    #[test]
    fn a_splice_with_the_cursor_slice_at_another_length_keeps_the_band() {
        // The cursor grew by one between the build and the splice: the band's relative span still maps it.
        let mut elements = vec![1, 2, 3, 10, 11, 12, 20];
        let mut ring = SceneRing {
            span: relative_span(2..5, 2),
            key: key(BAND),
            placed: true,
        };
        splice_ring(
            &mut elements,
            3,
            &mut ring,
            &mut [],
            &mut [],
            vec![30],
            key(BAND),
        );
        assert_eq!(elements, vec![1, 2, 3, 30, 20]);
    }
}

#[cfg(test)]
mod marquee_slot_tests {
    use super::{Layer, marquee_in_scene, marquee_slot_starts};

    #[test]
    fn a_locked_session_draws_no_rubber_band() {
        assert!(marquee_in_scene(true, false));
        assert!(!marquee_in_scene(true, true), "locked => none");
        assert!(!marquee_in_scene(false, false));
    }

    #[test]
    fn the_band_starts_at_wallpaper_or_desktop_and_never_before_panels() {
        // Wallpaper layer and the desktop unmanaged surface start the band's slot.
        assert!(marquee_slot_starts(Some(Layer::Background), None));
        assert!(marquee_slot_starts(None, Some(true)));
        // Overlay/Top/Bottom panels and ordinary (non-below) unmanaged windows come earlier in the walk.
        assert!(!marquee_slot_starts(Some(Layer::Overlay), None));
        assert!(!marquee_slot_starts(Some(Layer::Top), None));
        assert!(!marquee_slot_starts(Some(Layer::Bottom), None));
        assert!(!marquee_slot_starts(None, Some(false)));
    }
}

#[cfg(test)]
mod scene_buffer_tests {
    use super::{give_scene_buffer, take_scene_buffer};

    #[test]
    fn a_returned_scene_buffer_keeps_its_capacity_for_the_next_take() {
        let mut buffer = take_scene_buffer();
        assert_eq!(buffer.len(), 0);
        buffer.reserve(32);
        let capacity = buffer.capacity();
        give_scene_buffer(buffer);
        let again = take_scene_buffer();
        assert_eq!(again.len(), 0);
        assert!(
            again.capacity() >= capacity,
            "steady state reuses the allocation"
        );
    }
}

#[cfg(test)]
mod occluder_scratch_tests {
    use super::{MAX_OCCLUDERS, OCCLUDER_SCRATCH};
    use smithay::utils::{Physical, Rectangle};

    #[test]
    fn steady_state_element_builds_reuse_the_occluder_buffer() {
        OCCLUDER_SCRATCH.with(|cell| {
            {
                let mut first = cell.borrow_mut();
                first.push(Rectangle::<i32, Physical>::new(
                    (0, 0).into(),
                    (10, 10).into(),
                ));
            }
            let capacity = cell.borrow().capacity();
            assert!(capacity >= MAX_OCCLUDERS);
            for _ in 0..3 {
                let mut reused = cell.borrow_mut();
                reused.clear();
                assert_eq!(reused.len(), 0, "each build starts with an empty list");
                assert_eq!(reused.capacity(), capacity, "no new allocation on reuse");
            }
        });
    }
}

#[cfg(test)]
mod decoration_tests;

#[cfg(test)]
mod occluder_tests {
    use super::physical_rect;
    use smithay::utils::{Physical, Rectangle};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn covers(outer: Rectangle<i32, Physical>, inner: Rectangle<i32, Physical>) -> bool {
        physical_rect(outer).covers(physical_rect(inner))
    }

    #[test]
    fn a_larger_rect_covers_a_smaller_one() {
        assert!(covers(rect(0, 0, 100, 80), rect(10, 10, 40, 40)));
    }

    #[test]
    fn an_equal_rect_covers_itself() {
        assert!(covers(rect(5, 7, 30, 20), rect(5, 7, 30, 20)));
    }

    #[test]
    fn a_partial_overlap_is_not_coverage() {
        // One pixel of the inner rect sticks out on the right and bottom.
        assert!(!covers(rect(0, 0, 101, 60), rect(10, 10, 92, 40)));
        assert!(!covers(rect(0, 0, 100, 80), rect(10, 10, 40, 80)));
    }

    #[test]
    fn a_disjoint_rect_is_not_covered() {
        assert!(!covers(rect(0, 0, 50, 50), rect(60, 60, 10, 10)));
    }

    #[test]
    fn an_empty_rect_is_never_culled() {
        assert!(!covers(rect(0, 0, 100, 100), rect(10, 10, 0, 0)));
    }
}

#[cfg(test)]
mod flat_default_tests;

#[cfg(test)]
mod frame_reaches_output_tests {
    use super::{Rect, frame_reaches_output};
    use smithay::utils::{Physical, Rectangle, Size};

    fn visible() -> Rectangle<i32, Physical> {
        Rectangle::from_size(Size::from((1280, 800)))
    }

    #[test]
    fn a_frame_inside_the_output_reaches_it() {
        assert!(frame_reaches_output(
            Rect::new(100, 100, 400, 300),
            1.0,
            visible()
        ));
    }

    #[test]
    fn a_frame_dragged_past_the_right_edge_is_culled() {
        assert!(!frame_reaches_output(
            Rect::new(1280, 100, 400, 300),
            1.0,
            visible()
        ));
    }

    #[test]
    fn a_frame_straddling_the_edge_still_reaches_it() {
        assert!(frame_reaches_output(
            Rect::new(1200, 100, 400, 300),
            1.0,
            visible()
        ));
    }

    #[test]
    fn the_scale_is_applied_before_the_check() {
        // 1024 logical * 1.25 = 1280 physical: the first column past the output, so it is culled
        // even though the same frame would fit at scale 1.0.
        let frame = Rect::new(1024, 100, 256, 300);
        assert!(!frame_reaches_output(frame, 1.25, visible()));
        assert!(frame_reaches_output(frame, 1.0, visible()));
    }
}

#[cfg(test)]
mod outline_tests;

#[cfg(test)]
mod titlebar_text_tests;

#[cfg(test)]
mod screencopy_routing_tests {
    use super::{readback_elements, readback_summary, split_for_output};

    #[test]
    fn readback_summary_reports_mean_and_lit_share_of_an_rgba_frame() {
        // Two pixels: (255, 0, 0, 255) and (0, 0, 0, 255). Mean red 127, lit share one half.
        let frame = [255, 0, 0, 255, 0, 0, 0, 255];
        assert_eq!(readback_summary(&frame), (127, 0, 0, 0.5));
    }

    #[test]
    fn readback_summary_of_a_black_frame_is_zero_and_empty_input_is_zero() {
        // A black readback (the symptom under investigation) must read as exactly zero, not NaN.
        let black = [0, 0, 0, 255].repeat(16);
        assert_eq!(readback_summary(&black), (0, 0, 0, 0.0));
        assert_eq!(readback_summary(&[]), (0, 0, 0, 0.0));
    }

    #[test]
    fn copies_for_other_outputs_are_split_off_in_order() {
        let pending = vec![("DP-1", true), ("HDMI-A-1", false), ("DP-1", false)];
        let (mine, others) = split_for_output(pending, |copy| copy.0, "DP-1");
        assert_eq!(mine, vec![("DP-1", true), ("DP-1", false)]);
        assert_eq!(others, vec![("HDMI-A-1", false)]);
    }

    #[test]
    fn a_copy_without_the_cursor_reads_the_list_after_the_cursor_prefix() {
        let elements = [1, 2, 3, 4, 5];
        assert_eq!(readback_elements(&elements[..], 2, true), &elements[..]);
        assert_eq!(readback_elements(&elements[..], 2, false), &[3, 4, 5][..]);
        assert_eq!(readback_elements(&elements[..], 9, false), &[] as &[i32]);
    }
}

#[cfg(test)]
mod renderer_class_tests;

#[cfg(test)]
mod occlusion_cache_tests {
    use super::{OcclusionCache, WindowFrame};
    use crate::model::{
        Rect, WindowId,
        occlusion::{occluded, occluded_into},
    };
    use std::cell::Cell;

    const BIG: Rect = Rect::new(0, 0, 1000, 800);
    const SMALL: Rect = Rect::new(100, 100, 200, 200);

    #[test]
    fn an_unchanged_stack_reuses_the_covered_set_without_recomputing() {
        let mut cache = OcclusionCache::default();
        let calls = Cell::new(0);
        let order: [WindowFrame; 2] = [(2, BIG), (1, SMALL)];
        let count = |o: &[WindowFrame], s: &mut Vec<Rect>, out: &mut Vec<WindowId>| {
            calls.set(calls.get() + 1);
            occluded_into(o, s, out);
        };
        assert!(cache.refresh(&order, count), "first frame computes");
        assert!(!cache.refresh(&order, count));
        assert_eq!(calls.get(), 1);
        assert!(cache.is_covered(1));
        assert!(!cache.is_covered(2));
    }

    #[test]
    fn a_moved_or_restacked_window_invalidates_the_cache() {
        let mut cache = OcclusionCache::default();
        cache.refresh(&[(2, BIG), (1, SMALL)], occluded_into);
        assert!(cache.is_covered(1));
        // The same windows, with the small one moved out past the big one's edge.
        let moved = Rect::new(900, 100, 200, 200);
        assert!(cache.refresh(&[(2, BIG), (1, moved)], occluded_into));
        assert!(!cache.is_covered(1));
        // The same frames with the stacking swapped: the small one now sits on top, and the big one
        // is not inside it, so neither window is covered.
        assert!(cache.refresh(&[(1, SMALL), (2, BIG)], occluded_into));
        assert!(!cache.is_covered(1));
        assert!(!cache.is_covered(2));
    }

    #[test]
    fn a_window_leaving_the_list_is_no_longer_covered() {
        let mut cache = OcclusionCache::default();
        cache.refresh(&[(2, BIG), (1, SMALL)], occluded_into);
        assert!(cache.refresh(&[(2, BIG)], occluded_into));
        assert!(!cache.is_covered(1));
    }

    #[test]
    fn an_empty_stack_covers_nothing_and_a_repeat_is_not_a_recompute() {
        let mut cache = OcclusionCache::default();
        assert!(
            !cache.refresh(&[], occluded_into),
            "empty key matches the default cache"
        );
        assert!(!cache.is_covered(1));
        assert!(cache.refresh(&[(1, SMALL)], occluded_into));
        assert!(!cache.refresh(&[(1, SMALL)], occluded_into));
    }

    #[test]
    fn cached_membership_matches_a_fresh_occluded_pass() {
        let stack: [WindowFrame; 4] = [
            (4, BIG),
            (3, SMALL),
            (2, Rect::new(120, 120, 50, 50)),
            (1, Rect::new(950, 10, 40, 40)),
        ];
        let mut cache = OcclusionCache::default();
        cache.refresh(&stack, occluded_into);
        let fresh = occluded(&stack);
        for id in 1..=4 {
            assert_eq!(cache.is_covered(id), fresh.contains(&id), "window {id}");
        }
    }
}

#[cfg(test)]
mod scale_tests;

#[cfg(test)]
mod callback_scratch_tests {
    use super::push_group;
    use std::collections::HashMap;

    #[test]
    fn reused_groups_match_a_fresh_map_and_keep_within_group_order() {
        let mut fresh: HashMap<usize, Vec<u32>> = HashMap::new();
        let mut groups: HashMap<usize, Vec<u32>> = HashMap::new();
        let mut pool: Vec<Vec<u32>> = Vec::new();
        for scene in [
            vec![(usize::MAX, 10), (0, 11), (usize::MAX, 12), (1, 13)],
            vec![(0, 20), (usize::MAX, 21)],
            vec![],
        ] {
            // Both maps describe one frame. `groups` was drained at the end of the previous frame;
            // the fresh reference must be cleared too, or it still holds those earlier callbacks.
            fresh.clear();
            for (index, value) in scene {
                fresh.entry(index).or_default().push(value);
                push_group(&mut groups, &mut pool, index, value);
            }
            assert_eq!(groups, fresh, "same grouping and per-group callback order");
            for (_, values) in groups.drain() {
                pool.push(values);
            }
        }
    }
}

#[cfg(test)]
mod capture_frame_tests;
#[cfg(test)]
mod surface_backdrop_tests;

#[cfg(test)]
mod popup_tile_sampler_tests {
    use super::{
        PopupTiles, Rect, SCENE_RUNS, SamplerOwner, SceneRuns, blur_reach_px, note_scene_sampled,
        sampled_blocks, sampler_rect,
    };
    use smithay::utils::{Physical, Rectangle};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Installs the recorder, runs `build`, and returns what it recorded.
    fn recorded_by(build: impl FnOnce()) -> SceneRuns {
        SCENE_RUNS.with(|slot| *slot.borrow_mut() = Some(SceneRuns::default()));
        build();
        SCENE_RUNS
            .with(|slot| slot.borrow_mut().take())
            .expect("the recorder stays installed for the whole build")
    }

    #[test]
    fn popup_tile_sampler_records_its_walk_slot_and_gates_patches_under_it() {
        let recorded =
            recorded_by(|| note_scene_sampled(SamplerOwner::Popup(3), 5, rect(10, 10, 20, 20)));
        assert!(recorded.sampled);
        assert_eq!(recorded.samplers.len(), 1);
        assert!(matches!(recorded.samplers[0].owner, SamplerOwner::Popup(3)));
        assert_eq!(
            recorded.samplers[0].element,
            Some(5),
            "no cursor slice: the index is absolute"
        );
        assert!(sampled_blocks(true, &recorded.samplers, rect(12, 12, 4, 4)));
        assert!(!sampled_blocks(
            true,
            &recorded.samplers,
            rect(200, 200, 4, 4)
        ));
    }

    #[test]
    fn held_popup_tiles_land_above_the_windows_beneath_and_below_every_popup_above_them() {
        // Front to back: popup A's element, popup B's element (B is beneath A), then the window both cover.
        // Each tile is held where its popup is walked and released at the first item below the popup layer.
        let mut out: Vec<u32> = Vec::new();
        let mut held = PopupTiles::default();
        let recorded = recorded_by(|| {
            out.push(10);
            held.hold(SamplerOwner::Popup(0), rect(0, 0, 8, 8), 100);
            out.push(11);
            held.hold(SamplerOwner::Popup(1), rect(4, 4, 8, 8), 101);
            held.release(&mut out);
            out.push(12);
        });
        // A's tile sits after B's element, so B stays visible over it; both tiles sit above the window.
        assert_eq!(out, vec![10, 11, 100, 101, 12]);
        let elements: Vec<_> = recorded
            .samplers
            .iter()
            .map(|sampler| sampler.element)
            .collect();
        assert_eq!(
            elements,
            vec![Some(2), Some(3)],
            "each tile records the slot it took"
        );
        assert!(matches!(recorded.samplers[0].owner, SamplerOwner::Popup(0)));
        assert!(matches!(recorded.samplers[1].owner, SamplerOwner::Popup(1)));
    }

    #[test]
    fn releasing_with_nothing_held_adds_no_element_and_no_sampler() {
        let mut out: Vec<u32> = vec![1];
        let mut held: PopupTiles<u32> = PopupTiles::default();
        let recorded = recorded_by(|| held.release(&mut out));
        assert_eq!(out, vec![1]);
        assert!(recorded.samplers.is_empty());
    }

    #[test]
    fn blur_reach_covers_the_frosted_pad_and_the_edge_block() {
        // 100% blur pads 2 * 24 * scale device px in stored texels: 12 * scale, one texel per 4 device px,
        // plus one stored texel for the edge block the reduction averages in.
        assert_eq!(blur_reach_px(1.0), 52);
        assert_eq!(blur_reach_px(2.0), 100);
    }

    #[test]
    fn a_patch_in_the_blur_margin_of_a_sampler_refuses_and_one_beyond_it_is_legal() {
        let body = Rect::new(100, 100, 20, 20);
        let reach = blur_reach_px(1.0);
        let padded = sampler_rect(body, 1.0);
        assert_eq!(padded.loc.x, 100 - reach);
        assert_eq!(padded.loc.y, 100 - reach);
        assert_eq!(padded.size.w, 20 + 2 * reach);
        assert_eq!(padded.size.h, 20 + 2 * reach);
        let recorded = recorded_by(|| note_scene_sampled(SamplerOwner::Window(1), 0, padded));
        // The first texel inside the margin refuses; the texel just beyond the margin is legal.
        assert!(sampled_blocks(
            true,
            &recorded.samplers,
            rect(100 - reach, 110, 1, 1)
        ));
        assert!(!sampled_blocks(
            true,
            &recorded.samplers,
            rect(100 - reach - 1, 110, 1, 1)
        ));
        // Likewise past the far edge: the sampler ends at body end + reach (exclusive).
        assert!(sampled_blocks(
            true,
            &recorded.samplers,
            rect(120 + reach - 1, 110, 1, 1)
        ));
        assert!(!sampled_blocks(
            true,
            &recorded.samplers,
            rect(120 + reach, 110, 1, 1)
        ));
    }
}
