use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::mem::MaybeUninit;
use std::ptr;
use std::rc::Rc;

use flamewm_api::graphics::{
    DisplayProtocol, GraphicsProvider, choose_provider, provider_request, provider_request_variable,
};
use flamewm_render_core::{
    ActionEvent, ActionPhase, ChangeMark, Color, CursorKind, InteractionState, LayoutEngine,
    LayoutResult, PaintCommand, PointerButton, Rect, RuntimeDocument, SurfaceDamage,
    build_paint_commands_with_scroll,
};

use std::os::raw::{c_int, c_ulong};

use super::config::{X11Config, X11WindowRole};
use super::native::cursor::{DeferredNativeLibraryHandles, NativeCursorSession, XcursorBackend};
use super::native::surface_format::{SurfaceAlphaMode, fallback_mode, validate_argb32_visual};
use super::native::target::{
    GeometryCommit, NativeSurfaceTarget, PresentationState, presenter_error,
};
use super::native::xresource::{
    X11ResourceAllocator, refresh_backbuffer_gauge, refresh_image_gauge,
};
use super::xft::XftBackend;
use super::xlib::*;
use super::xrender::XRenderBackend;
use super::xshape::XShapeBridge;
use super::*;
use crate::device_scale::{to_x, to_x_u};
use crate::external_drawable::match_argb32_visual;
use crate::ffi::dynamic_library::DynamicLibrary;
use crate::surface_controller::{RawPressSelection, xi_raw_press_opcode};
use cursor::cursor_shape;
use cursor_theme::{SurfaceCursor, share_surface_cursor};

mod clip;
// Region planner and counters; the live redraw path adopts them once region clipping is enabled.
mod backbuffer_pool;
mod color;
mod cursor;
mod cursor_theme;
mod damage_plan;
mod events;
mod geometry;
mod gpu_frame;
mod images;
mod paranoid_damage;
mod xdnd;
pub(crate) use images::{upload_argb32_image, upload_opaque_argb32_image};
mod input;
mod layout_helpers;
pub(crate) mod live_backdrop;
mod primitives;
mod raw_press;
mod render;
mod scroll;
mod surface_backdrop;
mod text_input;
mod window_backdrop;
mod window_material;
mod window_properties;

pub(crate) use input::{pointer_button_from_raw, slider_value_from_pointer, wheel_scroll_delta};
pub(crate) use window_properties::{
    apply_dock_strut, apply_pager_cells, apply_window_icon_geometry,
};
use window_properties::{set_startup_id, set_window_identity, set_window_role};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ImageCacheKey {
    node: u32,
    asset: u16,
    width: u32,
    height: u32,
    revision: u64,
    treatment: u8,
    fg_r: u8,
    fg_g: u8,
    fg_b: u8,
    fg_a: u8,
}

#[derive(Clone, Copy)]
struct CachedImage {
    pixmap: Pixmap,
    picture: u64,
    mask: Pixmap,
    mask_bytes: usize,
    bytes: usize,
    /// `X11App::image_use_clock` stamp of the last insert or hit; smallest is evicted first.
    last_used: u64,
}

/// Retained paint cache entry: commands rendered once per document mark;
/// frames borrow without cloning.
/// Inputs that determine retained layout geometry. The canonical document `ChangeMark`
/// classifies since-capture mutations through `RuntimeDocument::change_since`: paint-only
/// edits (colors) stay layout-equal, isolated geometry moves only advance geometry, and
/// layout or font changes force a full compute. The font stamp covers the family setters,
/// which bump neither revision (`set_ui_font_family` bumps nothing); a per-node family
/// (`set_text_family`) changes measured advances, so it is a font-stamp change too.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutKey {
    pub(crate) mark: ChangeMark,
    pub(crate) viewport: (u32, u32),
    pub(crate) scale_bits: u32,
    /// `RuntimeDocument::font_layout_stamp` over the live font inputs at capture time.
    pub(crate) font_stamp: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedPaint {
    pub(crate) commands: Vec<PaintCommand>,
    /// Contiguous node output ranges; equal generations with equal shapes emit identical commands.
    pub(crate) spans: Vec<scroll::Span>,
    pub(crate) mark: ChangeMark,
    pub(crate) interaction: InteractionState,
    pub(crate) scroll_fingerprint: u64,
}

/// Coverage-relevant projection of one paint command: exactly the fields
/// `native::coverage` reads, so equal projections produce equal shape spans.
#[derive(Clone, Copy, PartialEq)]
enum CoverageItem {
    Rect { rect: Rect, radius: f32 },
    Clip(Rect),
    PopClip,
}

impl CoverageItem {
    fn of(command: &PaintCommand) -> Option<Self> {
        match command {
            PaintCommand::FillRect {
                rect,
                color,
                radius,
            }
            | PaintCommand::StrokeRect {
                rect,
                color,
                radius,
                ..
            } => (color.a != 0).then_some(Self::Rect {
                rect: *rect,
                radius: *radius,
            }),
            PaintCommand::Image { rect, .. }
            | PaintCommand::ScrollbarTrack { rect, .. }
            | PaintCommand::ScrollbarThumb { rect, .. } => Some(Self::Rect {
                rect: *rect,
                radius: 0.0,
            }),
            PaintCommand::PushClip { rect } => Some(Self::Clip(*rect)),
            PaintCommand::PopClip => Some(Self::PopClip),
            PaintCommand::Text { .. }
            | PaintCommand::TextShadow { .. }
            | PaintCommand::NodeBackdrop { .. } => None,
        }
    }
}

/// Exact inputs of the last coverage-derived bounding mask. `build_coverage_scaled` reads only
/// the fields kept in `items`, so an equal projection means the spans are unchanged: a hover
/// that recolours a row skips coverage rasterization and the XShape request. `applied` ties the
/// entry to the hash latched by `shape_needs_apply`; any other shape writer resets that latch.
#[derive(Default)]
pub(crate) struct CoverageMaskCache {
    items: Vec<CoverageItem>,
    width: u32,
    height: u32,
    scale_bits: u32,
    applied: u64,
}

impl CoverageMaskCache {
    /// Whether `commands` at `width` x `height` x `scale` rasterize to the mask latched as
    /// `applied`.
    pub(crate) fn matches(
        &self,
        commands: &[PaintCommand],
        width: u32,
        height: u32,
        scale: f32,
        applied: Option<u64>,
    ) -> bool {
        if applied != Some(self.applied)
            || self.width != width
            || self.height != height
            || self.scale_bits != scale.to_bits()
        {
            return false;
        }
        let mut items = self.items.iter();
        for command in commands {
            let Some(item) = CoverageItem::of(command) else {
                continue;
            };
            if items.next() != Some(&item) {
                return false;
            }
        }
        items.next().is_none()
    }

    /// Records `commands` as the inputs of the spans latched as `applied`.
    pub(crate) fn store(
        &mut self,
        commands: &[PaintCommand],
        width: u32,
        height: u32,
        scale: f32,
        applied: u64,
    ) {
        self.width = width;
        self.height = height;
        self.scale_bits = scale.to_bits();
        self.applied = applied;
        self.items.clear();
        self.items
            .extend(commands.iter().filter_map(CoverageItem::of));
    }
}

unsafe fn free_cached_image(
    display: *mut Display,
    allocator: &mut X11ResourceAllocator,
    image: CachedImage,
) {
    unsafe {
        let _ = image.picture;
        allocator.free_pixmap(
            display,
            image.pixmap,
            image.bytes.saturating_sub(image.mask_bytes),
        );
        if image.mask != 0 {
            allocator.free_pixmap(display, image.mask, image.mask_bytes);
        }
    }
}

/// Pure SymbolicForeground math: eff_a = round(sa*fa/255),
/// premul channel = round(fg*eff_a/255). Testable without X.
pub(crate) fn symbolic_foreground_argb32(
    pixels: &[u8],
    src_w: u32,
    src_h: u32,
    width: u32,
    height: u32,
    fg: Color,
) -> Vec<u32> {
    let (sw, dh) = (src_w.max(1), height.max(1));
    let mut out = Vec::with_capacity((width.max(1) * dh) as usize);
    // Filtered resample (area-average down / bilinear up) of the premultiplied
    // foreground shape; nearest-neighbour dropped most source texels when a large
    // glyph/icon was shrunk to taskbar size.
    crate::native::image::resample_premultiplied_into(
        &mut out,
        src_w,
        src_h,
        width,
        height,
        |x, y| {
            let sa = u32::from(pixels[(y as usize * sw as usize + x as usize) * 4 + 3]);
            let eff_a = (sa * u32::from(fg.a) + 127) / 255;
            let prem = |c: u8| (u32::from(c) * eff_a + 127) / 255;
            (eff_a, prem(fg.r), prem(fg.g), prem(fg.b))
        },
    );
    out
}

/// Original-treatment ARGB32 words. A tint carries the group/node alpha (see `paint.rs`), applied
/// to the premultiplied channels so faded images match faded backgrounds and text.
pub(crate) fn original_argb32(
    pixels: &[u8],
    src_w: u32,
    src_h: u32,
    width: u32,
    height: u32,
    alpha: Option<Color>,
) -> Vec<u32> {
    // Filtered resample in premultiplied space (area-average down / bilinear up)
    // instead of nearest-neighbour: NN downscale of a large icon discarded most
    // texels, aliasing thin strokes and shifting colours.
    let sw = src_w.max(1);
    let mut words = Vec::with_capacity((width.max(1) * height.max(1)) as usize);
    crate::native::image::resample_premultiplied_into(
        &mut words,
        src_w,
        src_h,
        width,
        height,
        |x, y| {
            let off = (y as usize * sw as usize + x as usize) * 4;
            let a = u32::from(pixels[off + 3]);
            let prem = |c: u8| (u32::from(c) * a + 127) / 255;
            (
                a,
                prem(pixels[off]),
                prem(pixels[off + 1]),
                prem(pixels[off + 2]),
            )
        },
    );
    if let Some(alpha) = alpha.filter(|color| color.a < 255) {
        let scale = |channel: u32| (channel * u32::from(alpha.a) + 127) / 255;
        for word in &mut words {
            let [a, r, g, b] = [
                *word >> 24,
                (*word >> 16) & 0xff,
                (*word >> 8) & 0xff,
                *word & 0xff,
            ];
            *word = (scale(a) << 24) | (scale(r) << 16) | (scale(g) << 8) | scale(b);
        }
    }
    words
}

pub(crate) struct X11App {
    pub(crate) display: *mut Display,
    pub(crate) screen: i32,
    pub(crate) depth: i32,
    pub(crate) window: Window,
    /// Native window role decides whether a background click should own focus.
    pub(crate) role: X11WindowRole,
    pub(crate) backbuffer: Pixmap,
    pub(crate) gc: GC,
    pub(crate) colormap: Colormap,
    /// `colormap` was created for this surface (ARGB32 composited path), so Drop frees it.
    owns_colormap: bool,
    pub(crate) colors: HashMap<Color, u64>,
    images: HashMap<ImageCacheKey, CachedImage>,
    /// Monotonic stamp source for `CachedImage::last_used` (LRU eviction order).
    image_use_clock: u64,
    pub(crate) allocator: X11ResourceAllocator,
    backbuffer_bytes: usize,
    /// Pixel capacity of `backbuffer` (>= window size); see `backbuffer_pool`.
    pub(crate) backbuffer_cap: (u32, u32),
    pub(crate) cursors: HashMap<CursorKind, Cursor>,
    pub(crate) current_cursor: Option<CursorKind>,
    pub(crate) xcursor: Option<Rc<RefCell<SurfaceCursor>>>,
    /// Core X fonts by size bucket. Loaded on the first core-text draw (`font_for_size`), so a
    /// window that paints through Xft never pays the server round trips for them.
    pub(crate) fonts: std::cell::OnceCell<HashMap<u8, *mut XFontStructHead>>,
    pub(crate) xft: Option<XftBackend>,
    /// Xft (fontconfig, FreeType, HarfBuzz) loads on the first text draw, so a surface that never
    /// draws text never pays for those libraries.
    xft_pending: bool,
    pub(crate) xrender: Option<XRenderBackend>,
    pub(crate) xshape: Option<XShapeBridge>,
    /// Floating dock corner radius in window px. Non-zero keeps the coverage refresh from
    /// replacing the rounded dock mask; zero leaves the coverage mask in charge.
    pub(crate) dock_corner_radius: u32,
    /// Floating taskbar window: the edge its bar touches and the bar thickness in window px. The
    /// bounding shape, input shape and pointer routing then follow the bar band (see
    /// `panel_band`). `None` for every other window.
    pub(crate) dock_band: Option<(crate::config::DockEdge, u32)>,
    /// Last `_FLAMEWM_DOCK_BAND` value sent for this window (window px); `None` = unknown. Kept
    /// only while the window is mapped: a deletion, an unmap/remap or a failed request clears it.
    pub(crate) dock_band_published: std::cell::Cell<Option<(u32, u32, u32, u32)>>,
    /// Opt-in (shell only): a wheel tick also reaches the node under the pointer.
    pub(crate) node_wheel_targets: bool,
    /// Per-pixel alpha silhouette for an XShape-backed overlay without an ARGB compositor.
    pub(crate) shape_override: Option<Vec<(u32, u32, u32)>>,
    pub(crate) visual: *mut Visual,
    /// The server's visual set is immutable for this Display; avoid XMatchVisualInfo for each
    /// image upload/text shadow in a busy desktop surface.
    pub(crate) argb_visual: Option<*mut Visual>,
    pub(crate) alpha_mode: SurfaceAlphaMode,
    pub(crate) surface: Option<NativeSurfaceTarget>,
    pub(crate) wm_delete: Atom,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) presentation: PresentationState,
    pub(crate) clip_stack: Vec<Rect>,
    /// Last clip applied by `apply_clip_stack` (`Some(None)` = cleared); `None` = unknown.
    pub(crate) gc_clip: Option<Option<(i16, i16, u16, u16)>>,
    pub(crate) range_drag: Option<(u32, f32, f32, f32, f32)>,
    /// Overlay scrollbar thumb drag: node, axis, and press grab inside the thumb.
    pub(crate) scrollbar_drag: Option<input::ScrollbarDrag>,
    pub(crate) interaction: InteractionState,
    /// Retained layout+paint cache: reuse while the document mark, viewport,
    /// interaction and scroll fingerprint are unchanged. No frame clones.
    pub(crate) layout: Option<LayoutResult>,
    pub(crate) cached_paint: Option<CachedPaint>,
    /// Per-node paint memo behind `cached_paint`; re-emits only nodes whose inputs changed.
    pub(crate) paint_nodes: scroll::PaintNodeCache,
    /// Retained whole-frame scratch of the GPU paint path: the RGBA8 scene and the ARGB32 words
    /// packed from it. Reused between frames so a steady surface does not fault fresh pages.
    pub(crate) gpu_frame_rgba: Vec<u8>,
    pub(crate) gpu_frame_words: Vec<u32>,
    pub(crate) cached_layout_key: Option<LayoutKey>,
    /// Hover node whose `:hover` style the retained layout was built with. A hover move that
    /// changes a box or text measure relayouts; colour-only hover keeps the layout.
    pub(crate) cached_layout_hover: Option<u32>,
    /// Focus node whose `:focus-visible` style the retained layout was built with. A focus move
    /// onto or away from a layout-changing focus relayouts; colour-only focus keeps the layout.
    pub(crate) cached_layout_focus: Option<u32>,
    /// Pressed node whose `:active` style the retained layout was built with. A press/release
    /// onto or away from a layout-changing active relayouts; colour-only active keeps the layout.
    pub(crate) cached_layout_active: Option<u32>,
    /// Hash of the bounding-shape spans last applied to `window` (None = unknown/clipped).
    pub(crate) shape_applied: std::cell::Cell<Option<u64>>,
    /// Hash of the input-shape spans last applied to `window` (None = unknown). Any other writer
    /// of the window's input shape resets it so a stale hash can never skip a required apply.
    pub(crate) input_applied: std::cell::Cell<Option<u64>>,
    /// Fixed dock/ring shape applied to this window. A paint does not change its geometry;
    /// avoid rebuilding and sorting thousands of coverage spans on every unrelated repaint.
    pub(crate) static_shape_applied: std::cell::Cell<Option<render::StaticShapeKey>>,
    /// Exact paint inputs of the last coverage-derived bounding mask: hover rebuilds the
    /// command list but rarely its geometry, so the spans and XShape request are kept.
    pub(crate) coverage_mask: RefCell<CoverageMaskCache>,
    pub(crate) pending_damage: SurfaceDamage,
    /// Expose rectangles latched since the last redraw, merged like damage. Consumed once by
    /// `redraw`: painted as exact rects over the restored backdrop when the planning base is
    /// valid, otherwise folded into a Full repaint.
    pub(crate) pending_expose: Option<SurfaceDamage>,
    /// Region painting for the opaque subset. **Opt-in** (`FLAMEWM_RENDER_REGION=1`): the live path
    /// paints Full, plus `RedrawPlan::Skip` when nothing changed. The incremental path is not safe
    /// for real content yet — Xft has no XRender clip, so text is cropped by hand, and a stale region
    /// leaves partial windows. Enabling it by default silently activated that path for every app and
    /// dropped terminal updates, clipped windows and left selection rectangles behind.
    pub(crate) region_paint: bool,
    /// A Full damage latch was consumed into the next redraw.
    pub(crate) region_force_full: bool,
    /// The backbuffer holds the last fully presented frame (region base). Expose-only latch: a
    /// region paint clears it so Expose repaints instead of restoring a mixed backbuffer.
    pub(crate) region_base_valid: bool,
    /// Planning base: the backbuffer equals the last rebuilt command list. Stays true across Region
    /// frames so consecutive motion frames keep planning Region.
    pub(crate) region_plan_base_valid: bool,
    /// This redraw was requested by input alone: no document damage and no revision change, so
    /// interaction is the only thing that can differ. Only then may an unchanged command list skip.
    pub(crate) skip_eligible: bool,
    /// Region being repainted: Xft text is clipped to it. None on the Full path.
    pub(crate) region_text_clip: Option<damage_plan::PixelRegion>,
    /// An input event was handled and the next redraw must run through the planner.
    pub(crate) input_repaint: bool,
    pub(crate) render_counters: damage_plan::RedrawCounters,
    /// Pixmap currently bound via XSetWindowBackgroundPixmap (0 = none).
    /// Only ever a fully painted backbuffer; never an unpainted replacement.
    pub(crate) background_bound: Pixmap,
    /// Window size of the last frame presented from the bound backbuffer.
    pub(crate) presented_size: Option<(u32, u32)>,
    /// Desktop surfaces only: the present serial last published on the root.
    pub(crate) published_desktop_frame: Option<u32>,
    /// Payload identity of that publish. A repaint into the same backbuffer at the same origin
    /// and size (cursor, hover, marquee, selection toggles) does not create a new framebuffer,
    /// so the root property is left untouched.
    pub(crate) published_desktop_frame_identity: Option<(Pixmap, i32, i32, u32, u32)>,
    /// Root-relative origin of the window, reused across desktop publishes. Cleared by every
    /// ConfigureNotify (a move always sends one); `None` means query on the next publish.
    pub(crate) root_origin: Option<(i32, i32)>,
    /// Interned [`crate::backdrop::DESKTOP_FRAME_PROPERTY`]; 0 until first use.
    pub(crate) desktop_frame_atom: Atom,
    /// Stale backbuffer kept alive across resize until the replacement is
    /// painted and bound. (pixmap, bytes).
    pub(crate) retired_backbuffer: Option<(Pixmap, usize)>,
    /// Pseudo-transparency snapshot laid under translucent fills (None = transparent clear).
    pub(crate) surface_backdrop: Option<surface_backdrop::SurfaceBackdrop>,
    /// Whole-window wallpaper snapshot for a Normal window with translucent fills.
    pub(crate) window_backdrop_pixmap: Option<surface_backdrop::SurfaceBackdrop>,
    pub(crate) window_backdrop: Option<window_backdrop::WindowBackdropState>,
    /// Root compositor-backdrop support, sampled once when this app is created.
    pub(crate) compositor_backdrop: bool,
    /// Last material property value written by this app.
    pub(crate) published_window_material: Option<[u32; 2]>,
    /// Title this window last published (creation title until a UI request changes it).
    pub(crate) window_title: String,
    /// Latest client size from ConfigureNotify, reported once the X queue drains.
    pub(crate) pending_window_resize: Option<(u32, u32)>,
    /// Combined obscuration change, dispatched before returning from the event loop.
    pub(crate) pending_visibility: Option<bool>,
    /// Whether the initial visibility state was reported, so a window mapped visible still emits once.
    pub(crate) visibility_announced: bool,
    pub(crate) visibility_fully_obscured: bool,
    pub(crate) state_hidden: bool,
    pub(crate) net_wm_state: Atom,
    pub(crate) net_wm_state_hidden: Atom,
    /// Last real focus change of this loop turn (not a grab): `Some(true)` gained, `Some(false)`
    /// lost. One slot keeps the newest event when both arrive in one batch, so the delivered
    /// action always matches the final focus state.
    pub(crate) pending_focus: Option<bool>,
    /// When a throttled live window backdrop refresh is due.
    pub(crate) backdrop_deadline: Option<std::time::Instant>,
    /// Reused ARGB upload target for text shadows: (pixmap, capacity width, capacity height, bytes).
    pub(crate) shadow_pixmap: Option<(Pixmap, u32, u32, usize)>,
    /// Finished premultiplied text-shadow images, byte-bounded LRU (see `text_shadow_cache`).
    pub(crate) shadow_images: crate::text_shadow_cache::TextShadowCache,
    /// Window backdrop generation the backbuffer was last painted over (`window_backdrop`).
    pub(crate) window_backdrop_painted: Option<u64>,
    /// Surface backdrop pixmap the backbuffer was last painted over (`None` when no surface
    /// backdrop). A region paint may reuse the backbuffer's backdrop only while it matches the
    /// installed one. Stale values are harmless: every paint records the current pixmap.
    pub(crate) surface_backdrop_painted: Option<Pixmap>,
    /// Reused region-rect buffer for the redraw planner (stroke strips, then the paint clips).
    /// Taken with `mem::take` at the top of `redraw` and handed back on every path.
    pub(crate) region_strips_scratch: Vec<damage_plan::PixelRegion>,
    /// Second reused buffer: the tile-damage fill, swapped with the stroke buffer on success.
    pub(crate) tile_strips_scratch: Vec<damage_plan::PixelRegion>,
    pub(crate) node_backdrops: surface_backdrop::NodeBackdropCache,
    /// Initial stand-alone window stays unmapped until the first complete scene copy.
    initial_map_pending: bool,
    pub(crate) pointer_button: Option<u32>,
    /// Last pointer position inside this window (window px). Re-tested after relayout/scroll so
    /// hover follows the item under a still pointer. None when the pointer is outside.
    pub(crate) pointer_pos: Option<(i32, i32)>,
    /// Hover change found by a post-layout re-test, owed to the owners on the next event-loop
    /// turn (that turn holds the action callback). Folded with `HoverChange::then`.
    pub(crate) pending_hover: flamewm_render_core::hover::HoverChange,
    pub(crate) pointer_grabbed: bool,
    /// Input focus displaced when this popup took it (window, revert_to).
    pub(crate) saved_input_focus: Option<(Window, c_int)>,
    pub(crate) super_chord_used: bool,
    pub(crate) last_title_press: Option<(u32, u64)>,
    pub(crate) single_event: bool,
    pub(crate) close_requested: bool,
    /// Root-press observer selection; armed only while the app asks for it.
    pub(crate) press_selection: RawPressSelection,
    press_observed: bool,
    raw_presses: Vec<RawPress>,
    /// XDND state; `Some` only for windows created with `X11Config::file_drag`.
    pub(crate) xdnd: Option<xdnd::XdndState>,
    /// Input method context of `window`: dead keys, Compose and IME text (see `text_input`).
    pub(crate) text_input: text_input::TextInput,
}
impl X11App {
    /// # Safety
    ///
    /// `display` must be a live Xlib display owned by the caller and remain
    /// open until the returned app has been dropped.
    pub(crate) unsafe fn new(display: *mut Display, config: &X11Config) -> Result<Self, String> {
        unsafe { Self::new_surface(display, config, config.x, config.y, true) }
    }

    /// # Safety
    ///
    /// `display` must be a live Xlib display owned by the caller and remain
    /// open until the returned app has been dropped.
    pub(crate) unsafe fn new_surface(
        display: *mut Display,
        config: &X11Config,
        x: i32,
        y: i32,
        initially_visible: bool,
    ) -> Result<Self, String> {
        let _span = flamewm_profiler::start("render.window.create");
        let result = unsafe { Self::new_surface_inner(display, config, x, y, initially_visible) };
        if result.is_err() {
            // No app exists to drop, so no Drop-time purge will run; the
            // caller closes this display next and a reused address must
            // not inherit entries cached here.
            forget_visual_alpha_masks_for_display(display);
        }
        result
    }

    unsafe fn new_surface_inner(
        display: *mut Display,
        config: &X11Config,
        x: i32,
        y: i32,
        initially_visible: bool,
    ) -> Result<Self, String> {
        // Every app display gets the non-fatal protocol handler: a BadWindow from a reply to a
        // vanished peer (XDND source) must not exit the process. Idempotent per process.
        install_x_protocol_error_handler();
        crate::xlib::return_large_frees_to_system();
        let screen = unsafe { XDefaultScreen(display) };
        let root = unsafe { XRootWindow(display, screen) };
        // Validate the title before any X resource is created: the error path must not
        // leak a colormap/window it cannot reach its cleanup block for.
        let title = CString::new(config.title.as_str())
            .map_err(|_| "window title contains NUL".to_string())?;
        // A requested size larger than the screen (a small or scaled display) would only fail the
        // root-bounded backbuffer below, so the window starts at most screen-sized.
        // Config sizes are logical; the window and the root clamp are device pixels (issue #501).
        let (root_w, root_h) = display_extent(display, screen);
        let width = to_x_u(config.width).clamp(1, root_w.max(1));
        let height = to_x_u(config.height).clamp(1, root_h.max(1));
        // Canonical scene creation: prefer a depth-32 TrueColor ARGB visual
        // validated by native/surface_format; fall back to the default visual
        // (opaque or shape-backed) only when no real alpha channel exists.
        let argb_visual = cached_argb32_visual(display, screen);
        // Genuine per-pixel alpha requires a compositing manager for Dock and Overlay surfaces.
        let (compositor_backdrop, compositor) =
            unsafe { compositor_detection(display, screen, root) };
        let supported_argb = argb_visual.and_then(|visual| {
            let mask = unsafe { visual_alpha_mask(display, visual) };
            match validate_argb32_visual(32, TRUE_COLOR_CLASS, mask) {
                Ok(mode) => Some((visual, mode)),
                Err(error) => {
                    // A matched depth-32 TrueColor candidate whose alpha mask
                    // is unavailable (no XRender format, including the cached
                    // FindFn-resolution failure) degrades to the shape/opaque
                    // fallback below; log that once instead of swallowing the
                    // validate error silently. The default-visual fallback
                    // intentionally never queries a mask.
                    static ARGB_MASK_LOG: std::sync::Once = std::sync::Once::new();
                    ARGB_MASK_LOG.call_once(|| {
                        eprintln!(
                            "FLAMEWM_RENDER_ALPHA_MASK unavailable reason={error}; \
                             falling back to default visual (opaque/shape)"
                        );
                    });
                    None
                }
            }
        });
        // Core X11 cannot blend an ARGB dock surface: choose an opaque visual up front
        // rather than producing a transparent/black panel after disabling XRender.
        // One read decides both the visual and the provider, so the two rules cannot disagree.
        let provider_request = provider_request(
            flamewm_api::graphics::X11_PROVIDER_VARIABLE,
            flamewm_api::graphics::LEGACY_PROVIDER_VARIABLE,
        );
        let core_requested = provider_request.as_deref() == Some("core");
        let supported_argb = composited_argb_for_surface(
            config.role,
            compositor,
            compositor_backdrop,
            core_requested,
            supported_argb,
        );
        let (visual, depth, mut alpha_mode) = supported_argb.map_or_else(
            || unsafe {
                (
                    XDefaultVisual(display, screen),
                    XDefaultDepth(display, screen),
                    fallback_mode(shape_available(display)),
                )
            },
            |(visual, mode)| (visual, 32, mode),
        );
        if visual.is_null() {
            return Err("no usable visual for native surface".to_string());
        }
        let owns_argb_colormap = depth == 32 && alpha_mode == SurfaceAlphaMode::CompositedArgb32;
        let colormap = if owns_argb_colormap {
            let cmap = unsafe { XCreateColormap(display, root, visual, ALLOC_NONE) };
            if cmap == 0 {
                return Err("XCreateColormap failed for ARGB32 surface".to_string());
            }
            cmap
        } else {
            unsafe { XDefaultColormap(display, screen) }
        };
        let mut attributes = XSetWindowAttributes {
            background_pixmap: 0,
            background_pixel: render::surface_clear_pixel(config.role, depth),
            border_pixmap: 0,
            border_pixel: 0,
            bit_gravity: 0,
            win_gravity: 0,
            backing_store: 0,
            backing_planes: 0,
            backing_pixel: 0,
            save_under: 0,
            event_mask: 0,
            do_not_propagate_mask: 0,
            override_redirect: 0,
            colormap,
            cursor: 0,
        };
        // Border pixel is mandatory when the window depth differs from the root's (ARGB32 on a
        // 24-bit root); strict servers such as XWayland reject the window with BadMatch otherwise.
        let mut valuemask = CW_BACK_PIXEL | CW_BORDER_PIXEL | CW_COLORMAP;
        let override_redirect = matches!(
            config.role,
            X11WindowRole::PopupMenu | X11WindowRole::DropdownMenu | X11WindowRole::Overlay
        );
        if override_redirect {
            attributes.override_redirect = 1;
            valuemask |= CW_OVERRIDE_REDIRECT;
        }
        let window = unsafe {
            XCreateWindow(
                display,
                root,
                to_x(x),
                to_x(y),
                width,
                height,
                0,
                depth,
                INPUT_OUTPUT_CLASS,
                visual,
                valuemask,
                &mut attributes,
            )
        };
        if window == 0 {
            if owns_argb_colormap {
                unsafe { XFreeColormap(display, colormap) };
            }
            return Err("XCreateWindow failed for native surface".to_string());
        }
        const PROPERTY_CHANGE_MASK: std::ffi::c_long = 1 << 22;
        let event_mask = window_event_mask()
            | if config.role == X11WindowRole::Desktop {
                PROPERTY_CHANGE_MASK
            } else {
                0
            };
        unsafe {
            XSelectInput(display, window, event_mask);
        }
        unsafe {
            XStoreName(display, window, title.as_ptr());
        }
        set_window_identity(
            display,
            window,
            config.title.as_str(),
            config.identity.as_ref(),
        );
        if config.role == X11WindowRole::Normal {
            set_startup_id(display, window);
        }
        set_window_role(display, window, config.role);
        if config.role == X11WindowRole::Dock {
            apply_dock_strut(
                display,
                window,
                root_w,
                root_h,
                None,
                None,
                to_x(x),
                to_x(y),
                width,
                height,
            );
        }
        let gc = unsafe { XCreateGC(display, window, 0, ptr::null_mut()) };
        if gc.is_null() {
            if owns_argb_colormap {
                unsafe { XFreeColormap(display, colormap) };
            }
            unsafe {
                XDestroyWindow(display, window);
            }
            return Err("XCreateGC failed".to_string());
        }
        // Image painting uses many XCopyArea requests. The Xlib default is to
        // request GraphicsExpose/NoExpose events for each copy, which creates
        // useless event-queue traffic for a retained-mode UI renderer.
        unsafe {
            XSetGraphicsExposures(display, gc, 0);
        }
        let backbuffer = {
            let _span = flamewm_profiler::start("render.window.backbuffer");
            let mut owned = X11ResourceAllocator::new();
            let created = unsafe {
                owned.create_pixmap(display, window, width, height, depth as u32, root_w, root_h)
            };
            match created {
                Ok((pixmap, bytes)) => {
                    refresh_backbuffer_gauge(bytes as u64);
                    (owned, pixmap, bytes)
                }
                Err(error) => {
                    unsafe {
                        XFreeGC(display, gc);
                        if owns_argb_colormap {
                            XFreeColormap(display, colormap);
                        }
                        XDestroyWindow(display, window);
                    }
                    return Err(format!("retained backbuffer: {error}"));
                }
            }
        };
        let (allocator, backbuffer, backbuffer_bytes) = backbuffer;
        // Core fonts are not loaded here: `font_for_size` loads them on the first core-text draw,
        // which sets the GC font itself, so an Xft window needs no GC font at creation.
        let mut xrender = match unsafe { XRenderBackend::new(display, backbuffer, visual) } {
            Ok(backend) => Some(backend),
            Err(error) => {
                eprintln!("FLAMEWM_RENDER_ALPHA_BACKEND opaque-fallback reason={error}");
                None
            }
        };
        let provider = match choose_provider(
            DisplayProtocol::X11,
            provider_request.as_deref(),
            xrender.is_some(),
        ) {
            Ok(provider) => provider,
            Err(error) => {
                // A user-requested unavailable provider is an observable configuration failure,
                // never a claim that GPU drawing was enabled.
                let variable = provider_request_variable(
                    flamewm_api::graphics::X11_PROVIDER_VARIABLE,
                    flamewm_api::graphics::LEGACY_PROVIDER_VARIABLE,
                )
                .unwrap_or("FLAMEWM_RENDER_PROVIDER");
                eprintln!("FLAMEWM_RENDER_PROVIDER_ERROR {variable}: {error}; using core fallback");
                GraphicsProvider::XCore
            }
        };
        if provider == GraphicsProvider::XCore {
            xrender = None;
            // Do not ask the renderer to produce translucent XRender operations when the
            // selected provider has no compositing backend. Shape masks still work.
            alpha_mode = SurfaceAlphaMode::OpaqueFallback;
        }
        // Banners describe process-wide configuration; every app repeats them, so log once.
        static PROVIDER_LOG: std::sync::Once = std::sync::Once::new();
        PROVIDER_LOG.call_once(|| {
            eprintln!(
                "FLAMEWM_RENDER_PROVIDER {} paint=cpu-side (GPU only for blur via renderAcceleration=gpu)",
                provider.name()
            );
        });
        // Shape bridge is render-owned: popup/menu rounded corners. Failure is
        // explicit degraded-rectangle mode, never a silent transparency claim.
        let xshape = match unsafe { XShapeBridge::new(display) } {
            Ok(bridge) => Some(bridge),
            Err(error) => {
                eprintln!("FLAMEWM_RENDER_SHAPE_BACKEND fallback-rectangle reason={error}");
                None
            }
        };
        let wm_delete = intern_atom(display, "WM_DELETE_WINDOW");
        if wm_delete != 0 {
            let mut protocol = wm_delete;
            unsafe {
                XSetWMProtocols(display, window, &mut protocol, 1);
            }
        }
        let hover_only = config.file_drag_hover_only;
        let xdnd = config.file_drag.clone().map(|slot| {
            // SAFETY: display and window are this app's live resources.
            let mut state = unsafe { xdnd::XdndState::setup(display, window, slot) };
            state.set_hover_only(hover_only);
            state
        });

        let mut cursors = HashMap::new();
        for kind in [
            CursorKind::Default,
            CursorKind::Pointer,
            CursorKind::Text,
            CursorKind::Move,
            CursorKind::Grabbing,
            CursorKind::ResizeHorizontal,
            CursorKind::ResizeVertical,
            CursorKind::ResizeNorthWestSouthEast,
            CursorKind::ResizeNorthEastSouthWest,
        ] {
            let cursor = unsafe { XCreateFontCursor(display, cursor_shape(kind)) };
            if cursor != 0 {
                cursors.insert(kind, cursor);
            }
        }
        if let Some(cursor) = cursors.get(&CursorKind::Default).copied() {
            unsafe {
                XDefineCursor(display, window, cursor);
            }
        }
        let xcursor = {
            let theme = std::env::var("XCURSOR_THEME").ok();
            let size = std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|value| value.parse::<std::os::raw::c_int>().ok());
            let backend = unsafe { XcursorBackend::with_theme(display, theme.as_deref(), size) };
            let uses_xcursor = backend.uses_xcursor();
            let session = NativeCursorSession::wrap(backend);
            static CURSOR_THEME_LOG: std::sync::Once = std::sync::Once::new();
            CURSOR_THEME_LOG.call_once(|| {
                eprintln!(
                    "FLAMEWM_RENDER_CURSOR_THEME theme={} size={} backend={}",
                    theme.as_deref().unwrap_or("unset"),
                    size.map(|size| size.to_string())
                        .unwrap_or_else(|| "unset".to_string()),
                    if uses_xcursor {
                        "xcursor"
                    } else {
                        "core-font-cursor"
                    },
                );
            });
            share_surface_cursor(
                SurfaceCursor {
                    session,
                    window,
                    kind: CursorKind::Default,
                },
                theme,
            )
        };
        let presentation = if initially_visible {
            PresentationState::Projected
        } else {
            PresentationState::CreatedHidden
        };

        // Never expose the default black X11 window background before first paint.
        // Controller-managed popups are created hidden and mapped by their owner.
        unsafe { XFlush(display) };
        let picture =
            u64::from(alpha_mode == SurfaceAlphaMode::CompositedArgb32 && xrender.is_some());
        let mut surface = NativeSurfaceTarget::create_plan(
            u64::from(window),
            visual as u64,
            depth as u32,
            alpha_mode,
            GeometryCommit::new(width, height).map_err(|e| presenter_error(&e))?,
        );
        surface
            .bind_handles(
                u64::from(colormap),
                u64::from(backbuffer),
                gc as u64,
                picture,
            )
            .map_err(|e| presenter_error(&e))?;
        // XRender backend owns the live destination picture; the plan records
        // presence (1) only when composited + xrender is live.

        let mut app = Self {
            display,
            screen,
            depth,
            window,
            role: config.role,
            backbuffer,
            gc,
            colormap,
            owns_colormap: owns_argb_colormap,
            colors: HashMap::new(),
            images: HashMap::new(),
            image_use_clock: 0,
            allocator,
            backbuffer_bytes,
            backbuffer_cap: (width, height),
            cursors,
            current_cursor: None,
            xcursor: Some(xcursor),
            fonts: std::cell::OnceCell::new(),
            xft: None,
            xft_pending: true,
            xrender,
            xshape,
            dock_corner_radius: 0,
            dock_band: None,
            dock_band_published: std::cell::Cell::new(None),
            node_wheel_targets: false,
            shape_override: None,
            visual,
            argb_visual,
            alpha_mode,
            surface: Some(surface),
            wm_delete,
            width,
            height,
            presentation,
            clip_stack: Vec::new(),
            gc_clip: None,
            range_drag: None,
            scrollbar_drag: None,
            interaction: InteractionState::default(),
            layout: None,
            cached_paint: None,
            paint_nodes: Default::default(),
            gpu_frame_rgba: Vec::new(),
            gpu_frame_words: Vec::new(),
            cached_layout_key: None,
            cached_layout_hover: None,
            cached_layout_focus: None,
            cached_layout_active: None,
            shape_applied: std::cell::Cell::new(None),
            input_applied: std::cell::Cell::new(None),
            static_shape_applied: std::cell::Cell::new(None),
            coverage_mask: RefCell::new(CoverageMaskCache::default()),
            pending_damage: SurfaceDamage::Full,
            pending_expose: None,
            // Region paint: opt-in through `FLAMEWM_RENDER_REGION` (see `region_paint_enabled`),
            // and on by default for the desktop (a moving marquee otherwise repaints the whole
            // wallpaper), menus (a hover change touches one row) and the dock (a hover-scale write
            // touches two icon rects). Any unsupported command falls back to a full frame.
            region_paint: damage_plan::region_paint_enabled(
                damage_plan::region_paint_role_default(config.role),
                std::env::var_os("FLAMEWM_RENDER_REGION")
                    .and_then(|value| value.to_str().map(str::to_owned))
                    .as_deref(),
            ),
            region_force_full: false,
            region_base_valid: false,
            region_plan_base_valid: false,
            skip_eligible: false,
            region_text_clip: None,
            input_repaint: false,
            render_counters: damage_plan::RedrawCounters::default(),
            background_bound: 0,
            presented_size: None,
            published_desktop_frame: None,
            published_desktop_frame_identity: None,
            root_origin: None,
            desktop_frame_atom: 0,
            retired_backbuffer: None,
            surface_backdrop: None,
            window_backdrop_pixmap: None,
            compositor_backdrop,
            published_window_material: None,
            window_title: config.title.clone(),
            pending_window_resize: None,
            pending_visibility: None,
            visibility_announced: false,
            visibility_fully_obscured: false,
            state_hidden: false,
            net_wm_state: if config.role == X11WindowRole::Desktop {
                intern_atom(display, "_NET_WM_STATE")
            } else {
                0
            },
            net_wm_state_hidden: if config.role == X11WindowRole::Desktop {
                intern_atom(display, "_NET_WM_STATE_HIDDEN")
            } else {
                0
            },
            pending_focus: None,
            backdrop_deadline: None,
            shadow_pixmap: None,
            shadow_images: Default::default(),
            window_backdrop_painted: None,
            surface_backdrop_painted: None,
            region_strips_scratch: Vec::new(),
            tile_strips_scratch: Vec::new(),
            window_backdrop: config
                .backdrop
                .clone()
                .map(window_backdrop::WindowBackdropState::new),
            node_backdrops: Default::default(),
            initial_map_pending: initially_visible,
            pointer_button: None,
            pointer_pos: None,
            pending_hover: Default::default(),
            pointer_grabbed: false,
            saved_input_focus: None,
            super_chord_used: false,
            last_title_press: None,
            single_event: false,
            close_requested: false,
            press_selection: RawPressSelection::new(unsafe { xi_raw_press_opcode(display) }),
            press_observed: false,
            raw_presses: Vec::new(),
            xdnd,
            // SAFETY: `display` is the live connection and `window` was created on it above.
            text_input: unsafe { text_input::TextInput::open(display, window) },
        };
        // The initial backdrop comes from the config, not a later request, so announce its
        // material to a compositor-drawn backdrop here (no-op when opaque).
        let material = app.window_backdrop.as_ref().and_then(|state| {
            window_material::material_words(state.spec.opacity_percent, state.spec.blur_percent)
        });
        // SAFETY: the display and window were created above on this thread.
        unsafe {
            window_material::publish_window_material(
                app.display,
                app.window,
                &mut app.published_window_material,
                material,
            );
        }
        Ok(app)
    }

    pub(crate) fn ensure_xft(&mut self) {
        if !self.xft_pending {
            return;
        }
        self.xft_pending = false;
        let _span = flamewm_profiler::start("render.window.xft_open");
        // SAFETY: display, backbuffer, visual and colormap are live resources owned by `self`.
        match unsafe {
            XftBackend::new(
                self.display,
                self.screen,
                self.backbuffer,
                self.visual,
                self.colormap,
            )
        } {
            Ok(backend) => {
                static TEXT_BACKEND_LOG: std::sync::Once = std::sync::Once::new();
                TEXT_BACKEND_LOG.call_once(|| {
                    eprintln!("FLAMEWM_RENDER_TEXT_BACKEND xft preferred=IBM_Plex_Sans");
                });
                self.xft = Some(backend);
            }
            Err(error) => {
                static TEXT_FALLBACK_LOG: std::sync::Once = std::sync::Once::new();
                TEXT_FALLBACK_LOG.call_once(|| {
                    eprintln!("FLAMEWM_RENDER_TEXT_BACKEND core-x11 reason={error}");
                });
            }
        }
    }

    pub(crate) fn root_extent(&self) -> (u32, u32) {
        display_extent(self.display, self.screen)
    }

    /// Transfer all dynamically loaded backend handles to the display owner.
    /// Backend X resources are released while the display is live; the typed
    /// owner must be retained until after `XCloseDisplay`.
    pub(crate) unsafe fn take_deferred_native_libraries(&mut self) -> DeferredNativeLibraryHandles {
        // The registry holds only a weak handle, so the app's strong handle is unique here.
        // A shared handle is leaked rather than dropped, keeping the cursor library alive.
        let xcursor = self
            .xcursor
            .take()
            .and_then(|live| match Rc::try_unwrap(live) {
                Ok(cell) => Some(cell.into_inner().into_session()),
                Err(shared) => {
                    std::mem::forget(shared);
                    None
                }
            });
        unsafe {
            DeferredNativeLibraryHandles::from_backends(
                xcursor,
                self.xft.take(),
                self.xrender.take(),
                self.xshape.take(),
            )
        }
    }
}

fn shape_available(display: *mut Display) -> bool {
    unsafe { XShapeBridge::new(display).is_ok() }
}

fn composited_argb_for_surface<T>(
    role: X11WindowRole,
    compositor: bool,
    compositor_backdrop: bool,
    core_requested: bool,
    supported_argb: Option<T>,
) -> Option<T> {
    if !core_requested
        && ((compositor && matches!(role, X11WindowRole::Dock | X11WindowRole::Overlay))
            || compositor_backdrop)
    {
        supported_argb
    } else {
        None
    }
}

/// Live root window size of `screen` (`XGetGeometry`), clamped to at least 1x1. The single owner
/// of root-size reads: Xlib's cached screen size is not refreshed by a RandR mode change, so it is
/// only the fallback when the query fails.
pub(crate) fn display_extent(display: *mut Display, screen: i32) -> (u32, u32) {
    let root = unsafe { XRootWindow(display, screen) };
    let (mut root_return, mut x, mut y) = (0, 0, 0);
    let (mut width, mut height, mut border, mut depth) = (0u32, 0u32, 0u32, 0u32);
    let status = unsafe {
        crate::xlib_ext::XGetGeometry(
            display,
            root,
            &mut root_return,
            &mut x,
            &mut y,
            &mut width,
            &mut height,
            &mut border,
            &mut depth,
        )
    };
    let (cached_w, cached_h) = unsafe {
        (
            XDisplayWidth(display, screen),
            XDisplayHeight(display, screen),
        )
    };
    live_extent_or_cached(status != 0, (width, height), (cached_w, cached_h))
}

/// Picks the live query result when it succeeded with a non-empty size, else the cached size.
/// Both results are clamped to at least 1x1.
fn live_extent_or_cached(queried: bool, live: (u32, u32), cached: (i32, i32)) -> (u32, u32) {
    let (w, h) = if queried && live.0 > 0 && live.1 > 0 {
        live
    } else {
        (cached.0.max(0) as u32, cached.1.max(0) as u32)
    };
    (w.max(1), h.max(1))
}

thread_local! {
    /// Atom ids per display address, then per name. Only non-zero ids are stored: once the server
    /// has an id it never changes, while a `0` answer may turn non-zero later.
    static ATOM_CACHE: RefCell<HashMap<usize, HashMap<String, Atom>>> =
        RefCell::new(HashMap::new());
}

/// Interns a static atom name; `0` when the server refuses it.
fn intern_atom(display: *mut Display, name: &str) -> Atom {
    intern_cached(display, name, false)
}

/// Interns `name` on `display` (`only_if_exists` as in `XInternAtom`), answering from the cache
/// after the first lookup on this thread. Property writers call this on every window and every
/// show, so a cached id saves one server round trip per name.
///
/// The cache is keyed by the display's address: a connection to a different server that reuses a
/// closed display's address would see stale ids unless the owner purges it first
/// (`forget_atoms_for_display`, called from `X11App::drop`).
pub(crate) fn intern_cached(display: *mut Display, name: &str, only_if_exists: bool) -> Atom {
    let key = display as usize;
    let cached = ATOM_CACHE.with(|cache| {
        cache
            .borrow()
            .get(&key)
            .and_then(|names| names.get(name))
            .copied()
    });
    if let Some(atom) = cached {
        return atom;
    }
    let Ok(c_name) = CString::new(name) else {
        return 0;
    };
    let atom = unsafe { XInternAtom(display, c_name.as_ptr(), c_int::from(only_if_exists)) };
    if atom != 0 {
        ATOM_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .entry(key)
                .or_default()
                .insert(name.to_owned(), atom);
        });
    }
    atom
}

/// Drops this thread's cached atom ids for `display`. `X11App::drop` calls it before the owner
/// closes the connection, so a Display address reused by a later connection starts empty. A missed
/// purge costs one `XInternAtom` per name, never a wrong id.
pub(crate) fn forget_atoms_for_display(display: *mut Display) {
    let key = display as usize;
    let _ = ATOM_CACHE.try_with(|cache| cache.borrow_mut().remove(&key));
}

/// Replaces `property` on `window` with `nelements` items of `format` bits (PROP_MODE_REPLACE).
///
/// # Safety
///
/// `data` must point to `nelements * format / 8` readable bytes, and `display` must be live.
unsafe fn replace_property(
    display: *mut Display,
    window: Window,
    property: Atom,
    type_: Atom,
    format: c_int,
    data: *const u8,
    nelements: c_int,
) {
    unsafe {
        XChangeProperty(
            display,
            window,
            property,
            type_,
            format,
            PROP_MODE_REPLACE,
            data,
            nelements,
        );
    }
}

#[repr(C)]
struct XRenderDirectProbe {
    red: u16,
    red_mask: u16,
    green: u16,
    green_mask: u16,
    blue: u16,
    blue_mask: u16,
    alpha: u16,
    alpha_mask: u16,
}

#[repr(C)]
struct XRenderFormatProbe {
    pict_type: i32,
    depth: i32,
    direct: XRenderDirectProbe,
    colormap: c_ulong,
}

static MASK_BY_VISUAL: std::sync::OnceLock<std::sync::Mutex<HashMap<(usize, c_ulong), u32>>> =
    std::sync::OnceLock::new();

fn visual_mask_cache() -> &'static std::sync::Mutex<HashMap<(usize, c_ulong), u32>> {
    MASK_BY_VISUAL.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Per-display generation counters fencing all these caches against a
/// purge racing a probe. A probe captures its display's generation before
/// querying X (`visual_alpha_mask` / `compositor_detection`); the purge
/// bumps it while retaining. The probe inserts only if the generation is
/// unchanged, so a value queried before a concurrent same-display purge
/// is returned to its caller but never stored — without the fence it
/// would re-insert after the retain and survive into address reuse.
/// `X11App` is `!Send` (the `Rc<RefCell<_>>` xcursor field), so in-repo
/// owners serialize create/drop on one thread; the fence covers the
/// remaining static-constructor path, where `new_surface` takes the raw
/// display pointer and a second creator on the same live display can
/// overlap another app's drop. Entries are never removed (removal would
/// reset an address to generation 0 and re-open the race); one small
/// entry per distinct display address is the cost. Only the purge
/// inserts an entry (`entry(..).or_insert` in
/// `forget_visual_alpha_masks_for_display`, reached from `X11App::drop`
/// and the `new_surface` error path); probes only read via
/// `cache_generation_for`, and this module never opens a display
/// (`new_surface` takes a caller-owned raw display), so repeated
/// surfaces on one display reuse the single entry and growth is bounded
/// by the distinct displays a process ever purges — one entry, reused.
/// Lock order:
/// generations before either cache lock, and the purge holds it across
/// bump + retain so check-and-insert is atomic against both.
static CACHE_GENERATIONS: std::sync::OnceLock<std::sync::Mutex<HashMap<usize, u64>>> =
    std::sync::OnceLock::new();

fn cache_generations() -> &'static std::sync::Mutex<HashMap<usize, u64>> {
    CACHE_GENERATIONS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn cache_generation_for(display_key: usize) -> u64 {
    cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&display_key)
        .copied()
        .unwrap_or(0)
}

/// Drop every cached alpha mask for `display`.
///
/// The cache keys on the raw Display pointer. Every owner drops its
/// `X11App` before `XCloseDisplay` (runtime close sites and
/// `SurfaceController::drop` both do), so purging here — plus on the
/// `new_surface` error path, where no app exists to drop — runs before
/// the address can be reused by a different server's Display, whose
/// visual IDs could otherwise hit a stale format. Clearing while other
/// apps still share the display is harmless: masks are only read during
/// surface creation, so a later surface re-queries XRender. The same
/// purge drops cached compositor detection, so a later surface also
/// re-checks selection ownership and the backdrop property, and the
/// cached ARGB visual match, so it re-scans the visual list. Mutex-only;
/// safe on the broken-connection drop path.
pub(crate) fn forget_visual_alpha_masks_for_display(display: *mut Display) {
    let key = display as usize;
    // Bump first, under the generation lock held across both retains:
    // a probe that captured the old generation cannot insert after this.
    let mut generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let generation = generations.entry(key).or_insert(0);
    *generation = generation.wrapping_add(1);
    // 0 is reserved for an absent entry (never-purged display), so a
    // wrapping bump must skip it rather than alias that default. The
    // only callers are `X11App::drop` and the `new_surface` error path
    // above (one bump per drop/failed creation, no loop in this file),
    // so reaching `u64::MAX` is unreachable in a process lifetime; a
    // full `2^64`-purge cycle back to a captured value remains
    // theoretical for the same reason.
    if *generation == 0 {
        *generation = 1;
    }
    visual_mask_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
    compositor_detection_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
    argb_visual_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
}

/// ARGB32 visual lookup cached per `(display, screen)`.
type ArgbVisualCache = HashMap<(usize, i32), Option<usize>>;

static ARGB_VISUAL_BY_DISPLAY_SCREEN: std::sync::OnceLock<std::sync::Mutex<ArgbVisualCache>> =
    std::sync::OnceLock::new();

fn argb_visual_cache() -> &'static std::sync::Mutex<ArgbVisualCache> {
    ARGB_VISUAL_BY_DISPLAY_SCREEN.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// `match_argb32_visual` for `screen`, cached per display.
///
/// The server's visual set is fixed for a connection's lifetime (libX11
/// scans the list it recorded at `XOpenDisplay`, no roundtrip), and the
/// matched `Visual` points into that list, so both the match and a
/// `None` are display-static. Without this cache every surface creation
/// re-scans the list via `XMatchVisualInfo`; with it the scan runs once
/// per (display, screen), the lock is held only for lookup/insertion
/// (never across the scan), and the purge above drops the entry before
/// the display address can be reused. Stored as `usize` because
/// `*mut Visual` is not `Send`; the pointer is only dereferenced by
/// callers while the display is live, as with the raw match.
pub(crate) fn cached_argb32_visual(display: *mut Display, screen: i32) -> Option<*mut Visual> {
    if display.is_null() {
        return None;
    }
    let key = (display as usize, screen);
    let generation = cache_generation_for(key.0);
    let cache = argb_visual_cache();
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if let Some(visual) = cached {
        return visual.map(|address| address as *mut Visual);
    }
    let visual = match_argb32_visual(display, screen);
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key, visual.map(|address| address as usize));
    }
    visual
}

/// `(compositor_backdrop, compositor)` cached per `(display, screen)`.
type CompositorCache = HashMap<(usize, i32), (bool, bool)>;

static COMPOSITOR_BY_DISPLAY_SCREEN: std::sync::OnceLock<std::sync::Mutex<CompositorCache>> =
    std::sync::OnceLock::new();

fn compositor_detection_cache() -> &'static std::sync::Mutex<CompositorCache> {
    COMPOSITOR_BY_DISPLAY_SCREEN.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// `(compositor_backdrop, compositor)` for `screen`.
///
/// Asymmetric staleness: a `true` component is sticky for this display's
/// lifetime and cleared only by the purge in
/// `forget_visual_alpha_masks_for_display` (on app drop / `new_surface`
/// error), so a compositor stopping after detection is not noticed until
/// then — accepted, as for the visual-mask cache. A `false` component is
/// not trusted: it is re-probed on every surface creation and merged
/// monotonically (`cached | fresh`), so a compositor or backdrop that
/// starts after the first surface is picked up by the next surface
/// instead of stranding it on the opaque/shape fallback. Surface
/// creation is rare (never per frame), so the re-probe cost when a
/// component is still false — one property read plus one selection-owner
/// query, each at most a couple of roundtrips — is negligible; once both
/// components are `true` no query runs at all.
///
/// # Safety
///
/// `display` must be live and `root` must be its root window for `screen`.
unsafe fn compositor_detection(display: *mut Display, screen: i32, root: Window) -> (bool, bool) {
    if display.is_null() {
        return (false, false);
    }
    let key = (display as usize, screen);
    // Captured before the queries below; see `CACHE_GENERATIONS`.
    let generation = cache_generation_for(key.0);
    let cache = compositor_detection_cache();
    // Scoped so the guard drops before the queries below: concurrent
    // first surfaces may then both query and race to insert the same
    // value, which is benign (same pattern as `visual_alpha_mask`).
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if cached == Some((true, true)) {
        return (true, true);
    }
    // No lock is held across the queries below: `cache_generation_for`
    // dropped the generation guard on return and the lookup block above
    // dropped the cache guard, so a concurrent purge or surface creation
    // is not blocked for the duration of these X roundtrips.
    // SAFETY: forwarded from this function's contract.
    let backdrop = unsafe { window_material::read_compositor_backdrop(display, root) };
    let name =
        CString::new(format!("_NET_WM_CM_S{screen}")).expect("static compositor atom without NUL");
    let atom = unsafe { XInternAtom(display, name.as_ptr(), 1) };
    let compositor =
        atom != 0 && unsafe { crate::xlib_ext::XGetSelectionOwner(display, atom) } != 0;
    // Monotone per component: a previously observed `true` stays cached
    // (see the staleness note above); a `false` yields to the fresh probe.
    let (cached_backdrop, cached_compositor) = cached.unwrap_or((false, false));
    let detection = (cached_backdrop || backdrop, cached_compositor || compositor);
    // Merge under the lock too: a concurrent probe may have stored a
    // `true` component after our snapshot, and overwriting it would
    // regress a sticky component.
    // Generation check and insert under the generation lock (lock order:
    // generations before the cache), so a purge cannot slip its retain
    // between them. On a raced purge the fresh result is still returned,
    // just not cached; the next surface re-probes.
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
        let entry = guard.entry(key).or_insert((false, false));
        *entry = (entry.0 || detection.0, entry.1 || detection.1);
        *entry
    } else {
        detection
    }
}

unsafe fn visual_alpha_mask(display: *mut Display, visual: *mut Visual) -> u32 {
    // A null display cannot be queried (libXrender would dereference it);
    // like a null visual, return 0 uncached before any cache or X query.
    if display.is_null() || visual.is_null() {
        return 0;
    }
    // Per-visual results are cached process-wide: VisualIDs are assigned by
    // the server, stable for the connection's lifetime, and only finitely
    // many visuals exist per connection. The display pointer is part of
    // the key so formats from one connection are never reused for a visual
    // of another, and entries are purged when the display's apps drop (see
    // `forget_visual_alpha_masks_for_display`) so a reused Display address
    // cannot inherit them. A null format
    // (a visual with no alpha) is cached as a 0 entry, distinct from a
    // function-resolution failure below, which is process-wide, logged
    // once, and not stored per visual. The lock is held only for lookup
    // and insertion, never across the XRender call.
    #[repr(C)]
    struct VisualProbe {
        visualid: c_ulong,
    }
    // SAFETY: `visual` is a valid `Visual` for `display` (the only caller
    // passes a visual matched/defaulted from that display); `visualid` is
    // the first field of libX11's documented `Visual` layout.
    let visual_id = unsafe { (*(visual as *const VisualProbe)).visualid };
    let key = (display as usize, visual_id);
    // Captured before the XRender query below; see `CACHE_GENERATIONS`.
    let generation = cache_generation_for(key.0);
    let cache = visual_mask_cache();
    // Scoped so the guard is dropped before the query below, not merely
    // after the `if let`: two threads may then both query the same visual
    // and race to insert the same mask, which is benign.
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if let Some(mask) = cached {
        return mask;
    }
    // `open_nodelete` loads libXrender with explicit
    // `RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE` (retaining the handle instead
    // where NODELETE is unavailable): NOW resolves relocations at load, LOCAL
    // avoids interposing libXrender internals, and NODELETE keeps it mapped
    // after the handle drops. That retention is required because calling
    // XRenderFindVisualFormat registers an XESetCloseDisplay hook on
    // `display` that jumps into libXrender, so unmapping it before
    // XCloseDisplay would SIGSEGV. `symbol` validates the name, null/dlerror
    // result and pointer size before any transmute. Any load/lookup failure
    // yields mask 0, as the previous raw-dlopen loop did.
    //
    // The resolution itself is cached process-wide (address, or 0 on
    // failure): `new_surface` is the only caller, so on a healthy install
    // this saves one dlopen/dlsym pair per surface, and on a broken install
    // (libXrender missing) it replaces a silent dlopen retry on every
    // surface with one logged failure. Per-visual results are cached
    // above, so the format query below runs at most once per visual.
    type FindFn = unsafe extern "C" fn(*mut Display, *mut Visual) -> *mut XRenderFormatProbe;
    static FIND_VISUAL_FORMAT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let address = *FIND_VISUAL_FORMAT.get_or_init(|| {
        let resolve = || -> Result<FindFn, String> {
            let library = DynamicLibrary::open_nodelete(&["libXrender.so.1", "libXrender.so"])?;
            // SAFETY: the name is a static NUL-terminated string naming a
            // function and `FindFn` is its exact C signature. `library` is
            // dropped at the end of this closure, but `open_nodelete`
            // retains it mapped (NODELETE/retention), so the returned
            // pointer stays callable for the process lifetime.
            unsafe { library.symbol::<FindFn>(b"XRenderFindVisualFormat\0") }
        };
        match resolve() {
            Ok(func) => func as usize,
            Err(error) => {
                eprintln!("FLAMEWM_RENDER_ALPHA_MASK unavailable reason={error}; mask=0");
                0
            }
        }
    });
    if address == 0 {
        return 0;
    }
    // SAFETY: `address` is nonzero only after `symbol` validated a
    // pointer-sized result for `FindFn`'s exact C signature, and the
    // library stays mapped as above. `usize` is also pointer-sized.
    let func: FindFn = unsafe { std::mem::transmute_copy(&address) };
    let format = unsafe { func(display, visual) };
    let mask = if format.is_null() {
        0
    } else {
        unsafe { u32::from((*format).direct.alpha_mask) }
    };
    // Generation check and insert under the generation lock (lock order:
    // generations before the cache), so a purge cannot slip its retain
    // between them. On a raced purge the queried mask is still returned
    // to this caller, just not cached; the next surface re-queries.
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key, mask);
    }
    mask
}

/// Loads the core X bitmap fonts used by the core-text fallback, keyed by size bucket. A missing
/// face is skipped; a server with none of them falls back to `fixed` at bucket 13.
///
/// # Safety
///
/// `display` must be a live Xlib display that outlives the returned font handles.
unsafe fn load_core_fonts(display: *mut Display) -> HashMap<u8, *mut XFontStructHead> {
    let mut fonts = HashMap::new();
    for (bucket, name) in [
        (10u8, "6x10"),
        (13u8, "6x13"),
        (15u8, "9x15"),
        (20u8, "10x20"),
    ] {
        let name = CString::new(name).expect("static font name contains no NUL");
        // SAFETY: `display` is live per this function's contract; `name` outlives the call.
        let font = unsafe { XLoadQueryFont(display, name.as_ptr()) };
        if !font.is_null() {
            fonts.insert(bucket, font);
        }
    }
    if fonts.is_empty() {
        let fixed = CString::new("fixed").expect("static font name contains no NUL");
        // SAFETY: same contract as the loop above.
        let font = unsafe { XLoadQueryFont(display, fixed.as_ptr()) };
        if !font.is_null() {
            fonts.insert(13, font);
        }
    }
    if fonts.is_empty() {
        eprintln!(
            "flamewm-render-x11: no core X font available; skipping core text; blast_radius=works:non-text-ui|degraded:core-text"
        );
    }
    fonts
}

impl Drop for X11App {
    fn drop(&mut self) {
        // Owners drop the app before XCloseDisplay; purge this display's
        // cached alpha masks now so the freed address cannot be reused
        // with stale entries. Mutex-only, safe on the broken path below.
        forget_visual_alpha_masks_for_display(self.display);
        // The same address reuse applies to the atom and XI opcode caches.
        forget_atoms_for_display(self.display);
        crate::surface_controller::forget_raw_press_opcode_for_display(self.display);
        if x_io_broken() || x_error_seen() {
            // Broken-connection backstop mirrors SurfaceController::drop:
            // either latch (IO-error handler or an observed X failure) means
            // X calls may touch dead state, so leak X-backed backends instead
            // of issuing protocol calls on a dead Display. The normal path
            // below is unchanged.
            let xft = self.xft.take();
            let xrender = self.xrender.take();
            std::mem::forget(xft);
            std::mem::forget(xrender);
            return;
        }
        // Release backend-owned X resources before core X resources. Normal
        // display owners call `take_deferred_native_libraries` first and keep
        // its dynamic handles alive through XCloseDisplay.
        let _deferred = unsafe { self.take_deferred_native_libraries() };
        if self.published_desktop_frame.is_some() {
            unsafe { self.withdraw_desktop_frame() };
        }
        self.clear_surface_backdrop();
        self.clear_window_backdrop();
        self.clear_node_backdrops();
        if let Some((pixmap, _, _, bytes)) = self.shadow_pixmap.take() {
            self.free_pixmap_tracked(pixmap, bytes);
        }
        let shadows = self.shadow_images.take_all();
        self.free_shadow_images(shadows);
        unsafe {
            if self.pointer_grabbed {
                XUngrabPointer(self.display, CURRENT_TIME);
                crate::surface_controller::popup_restore_focus(self.display, self);
                self.pointer_grabbed = false;
            }
            for image in self.images.values().copied() {
                free_cached_image(self.display, &mut self.allocator, image);
            }
            refresh_image_gauge(0);
            for cursor in self.cursors.values().copied() {
                XFreeCursor(self.display, cursor);
            }
            if let Some(fonts) = self.fonts.take() {
                for font in fonts.into_values() {
                    XFreeFont(self.display, font);
                }
            }
            if self.backbuffer != 0 {
                self.allocator
                    .free_pixmap(self.display, self.backbuffer, self.backbuffer_bytes);
                refresh_backbuffer_gauge(0);
                self.backbuffer = 0;
            }
            if let Some((pixmap, bytes)) = self.retired_backbuffer.take()
                && pixmap != 0
                && pixmap != self.background_bound
            {
                self.allocator.free_pixmap(self.display, pixmap, bytes);
            }
            if !self.gc.is_null() {
                XFreeGC(self.display, self.gc);
            }
            if self.window != 0 {
                XDestroyWindow(self.display, self.window);
            }
            // The ARGB32 composited path created its own colormap (the default one is not
            // ours to free); nothing else releases it once the window is gone.
            if self.owns_colormap {
                XFreeColormap(self.display, self.colormap);
            }
        }
    }
}

/// Every native window selects visibility changes, so non-desktop apps can pause idle work while obscured.
/// Only the events are new; the other masks are unchanged.
fn window_event_mask() -> std::ffi::c_long {
    EXPOSURE_MASK
        | STRUCTURE_NOTIFY_MASK
        | POINTER_MOTION_MASK
        | ENTER_WINDOW_MASK
        | LEAVE_WINDOW_MASK
        | BUTTON_PRESS_MASK
        | BUTTON_RELEASE_MASK
        | KEY_PRESS_MASK
        | KEY_RELEASE_MASK
        | VISIBILITY_CHANGE_MASK
        | FOCUS_CHANGE_MASK
}

#[cfg(test)]
mod live_extent_tests {
    use super::live_extent_or_cached;

    #[test]
    fn live_size_wins_after_xrandr_shrink() {
        // Cached Xlib size still reports the pre-resize 1280x800; the server says 1024x768.
        assert_eq!(
            live_extent_or_cached(true, (1024, 768), (1280, 800)),
            (1024, 768)
        );
    }

    #[test]
    fn cached_size_only_when_query_fails_or_is_empty() {
        assert_eq!(
            live_extent_or_cached(false, (1024, 768), (1280, 800)),
            (1280, 800)
        );
        assert_eq!(
            live_extent_or_cached(true, (0, 768), (1280, 800)),
            (1280, 800)
        );
        assert_eq!(live_extent_or_cached(false, (0, 0), (-1, 0)), (1, 1));
    }
}

#[cfg(test)]
mod window_event_mask_tests {
    use super::*;

    #[test]
    fn every_window_selects_visibility_changes_and_keeps_the_input_masks() {
        let mask = window_event_mask();
        assert_ne!(mask & VISIBILITY_CHANGE_MASK, 0);
        for required in [
            EXPOSURE_MASK,
            STRUCTURE_NOTIFY_MASK,
            BUTTON_PRESS_MASK,
            KEY_PRESS_MASK,
        ] {
            assert_eq!(mask & required, required);
        }
    }
}

#[cfg(test)]
mod original_alpha_tests {
    use super::*;

    #[test]
    fn original_words_scale_premultiplied_channels_by_tint_alpha() {
        let opaque_white = [255u8, 255, 255, 255];
        let half = Color {
            r: 255,
            g: 255,
            b: 255,
            a: 128,
        };
        assert_eq!(
            original_argb32(&opaque_white, 1, 1, 1, 1, None),
            vec![0xffff_ffff]
        );
        assert_eq!(
            original_argb32(&opaque_white, 1, 1, 1, 1, Some(half)),
            vec![0x8080_8080]
        );
        // Fully opaque tint is a no-op.
        let full = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        assert_eq!(
            original_argb32(&opaque_white, 1, 1, 1, 1, Some(full)),
            vec![0xffff_ffff]
        );
    }
}

#[cfg(test)]
mod surface_visual_selection_tests {
    use super::*;

    #[test]
    fn overlay_uses_argb_only_with_compositor_supported_visual_and_non_core_provider() {
        let supported_visual = Some(());
        assert_eq!(
            composited_argb_for_surface(
                X11WindowRole::Overlay,
                true,
                false,
                false,
                supported_visual
            ),
            supported_visual
        );
        assert_eq!(
            composited_argb_for_surface(
                X11WindowRole::Overlay,
                false,
                false,
                false,
                supported_visual
            ),
            None,
            "without a compositor, keep the existing fallback"
        );
        assert_eq!(
            composited_argb_for_surface(
                X11WindowRole::Overlay,
                true,
                false,
                true,
                supported_visual
            ),
            None,
            "the core-provider request must keep the existing fallback"
        );
        assert_eq!(
            composited_argb_for_surface(X11WindowRole::Overlay, true, false, false, None::<()>),
            None,
            "without a validated ARGB visual, keep the existing fallback"
        );
        assert_eq!(
            composited_argb_for_surface(X11WindowRole::Dock, true, false, false, supported_visual),
            supported_visual,
            "preserve Dock ARGB selection"
        );
        assert_eq!(
            composited_argb_for_surface(
                X11WindowRole::Normal,
                true,
                false,
                false,
                supported_visual
            ),
            None,
            "other roles keep the existing default visual"
        );
    }

    #[test]
    fn compositor_backdrop_grants_argb_to_every_role() {
        assert_eq!(
            composited_argb_for_surface(X11WindowRole::Normal, false, true, false, Some(())),
            Some(())
        );
    }
}

#[cfg(test)]
mod coverage_mask_tests {
    use super::*;

    fn fill(x: f32, alpha: u8) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect::new(x, 0.0, 10.0, 4.0),
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: alpha,
            },
            radius: 2.0,
        }
    }

    fn text() -> PaintCommand {
        PaintCommand::Text {
            x: 0.0,
            y: 0.0,
            color: Color::rgb(0, 0, 0),
            size: 12.0,
            weight: 400,
            text: "hi".into(),
            family: None,
        }
    }

    #[test]
    fn coverage_projection_ignores_colour_and_text_but_not_geometry() {
        let mut cache = CoverageMaskCache::default();
        let commands = vec![
            fill(0.0, 255),
            text(),
            PaintCommand::PushClip {
                rect: Rect::new(0.0, 0.0, 8.0, 4.0),
            },
            PaintCommand::PopClip,
        ];
        cache.store(&commands, 20, 10, 1.0, 7);
        assert!(cache.matches(&commands, 20, 10, 1.0, Some(7)));

        // A recoloured fill still covers the same rows.
        let mut recoloured = commands.clone();
        recoloured[0] = fill(0.0, 128);
        assert!(cache.matches(&recoloured, 20, 10, 1.0, Some(7)));

        // A fully transparent fill drops out of coverage, so the projection differs.
        let mut transparent = commands.clone();
        transparent[0] = fill(0.0, 0);
        assert!(!cache.matches(&transparent, 20, 10, 1.0, Some(7)));

        // Geometry, scale and the applied latch are all part of the key.
        let mut moved = commands.clone();
        moved[0] = fill(1.0, 255);
        assert!(!cache.matches(&moved, 20, 10, 1.0, Some(7)));
        assert!(!cache.matches(&commands, 20, 10, 1.5, Some(7)));
        assert!(!cache.matches(&commands, 20, 10, 1.0, Some(8)));
    }
}

#[cfg(test)]
mod region_equivalence_tests;
