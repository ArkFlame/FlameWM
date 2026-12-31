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
    ActionEvent, ActionPhase, Color, CursorKind, InteractionState, LayoutEngine, LayoutResult,
    PaintCommand, PointerButton, Rect, RuntimeDocument, SurfaceDamage,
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
use crate::surface_controller::{RawPressSelection, xi_raw_press_opcode};
use cursor::cursor_shape;
use cursor_theme::{SurfaceCursor, share_surface_cursor};

mod clip;
// Region planner and counters; the live redraw path adopts them once region clipping is enabled.
mod backbuffer_pool;
mod color;
pub(crate) mod cursor;
mod cursor_theme;
mod damage_plan;
mod events;
mod geometry;
mod gpu_frame;
mod images;
mod paranoid_damage;
mod xdnd;
pub(crate) use images::{upload_argb32_image, upload_opaque_argb32_image};
pub use xdnd::pointer_over_foreign_window;
mod caches;
mod coverage_mask;
mod input;
mod layout_helpers;
pub(crate) mod live_backdrop;
mod primitives;
mod raw_press;
mod render;
mod scroll;
mod surface_backdrop;
mod text_input;
mod tint;
mod visual_cache;
mod window_backdrop;
mod window_material;
mod window_properties;
mod xlib_util;

use caches::{CachedImage, CachedPaint, ImageCacheKey, LayoutKey, free_cached_image};
use coverage_mask::CoverageMaskCache;
pub(crate) use input::{pointer_button_from_raw, slider_value_from_pointer, wheel_scroll_delta};
use tint::{original_argb32, symbolic_foreground_argb32};
pub(crate) use visual_cache::{cached_argb32_visual, forget_visual_alpha_masks_for_display};
use visual_cache::{compositor_detection, visual_alpha_mask};
pub(crate) use window_properties::{
    apply_dock_strut, apply_pager_cells, apply_window_icon_geometry,
};
use window_properties::{set_startup_id, set_window_identity, set_window_role};
use xlib_util::{
    composited_argb_for_surface, intern_atom, load_core_fonts, replace_property, shape_available,
};
pub(crate) use xlib_util::{display_extent, forget_atoms_for_display, intern_cached};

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
    /// Mirrors `X11Config::follow_device_scale`: a root device-scale change relayouts this window.
    pub(crate) follow_device_scale: bool,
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
    /// Set by `commit_geometry` while it paints the new-size frame: the window still has its old
    /// geometry, so the paint stays in the backbuffer (no copy, map, shape or flush).
    defer_window_output: bool,
    pub(crate) pointer_button: Option<u32>,
    /// Last pointer position inside this window (window px). Re-tested after relayout/scroll so
    /// hover follows the item under a still pointer. None when the pointer is outside.
    pub(crate) pointer_pos: Option<(i32, i32)>,
    /// Hover change found by a post-layout re-test, owed to the owners on the next event-loop
    /// turn (that turn holds the action callback). Folded with `HoverChange::then`.
    pub(crate) pending_hover: flamewm_render_core::hover::HoverChange,
    pub(crate) pointer_grabbed: bool,
    /// Set while this surface holds input focus as a keyboard handoff (a card). A primary press on
    /// the surface takes that focus back, so a click elsewhere cannot leave typed input behind.
    pub(crate) keyboard_focus_held: bool,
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
        // `_NET_WM_PID` marks the window as this process's. The window manager's session exit keeps
        // FlameWM's own components out of the close requests only when it can read this property.
        let net_wm_pid = intern_atom(display, "_NET_WM_PID");
        if net_wm_pid != 0 {
            // Format 32 is one `long` per value on Xlib, so the pid is written as a 64-bit value.
            let pid = u64::from(std::process::id());
            unsafe {
                replace_property(
                    display,
                    window,
                    net_wm_pid,
                    XA_CARDINAL,
                    32,
                    &pid as *const u64 as *const u8,
                    1,
                );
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
            let size = unsafe { cursor::resource_cursor_size(display) }
                .and_then(|size| std::os::raw::c_int::try_from(size).ok())
                .or_else(|| {
                    std::env::var("XCURSOR_SIZE")
                        .ok()
                        .and_then(|value| value.parse::<std::os::raw::c_int>().ok())
                });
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
        // Define the themed default immediately; otherwise an idle desktop keeps the
        // initial core-font cursor until its first pointer-kind change.
        xcursor.borrow_mut().define(CursorKind::Default);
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
            follow_device_scale: config.follow_device_scale,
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
            defer_window_output: false,
            pointer_button: None,
            pointer_pos: None,
            pending_hover: Default::default(),
            pointer_grabbed: false,
            keyboard_focus_held: false,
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
mod coverage_mask_tests;
#[cfg(test)]
mod live_extent_tests;
#[cfg(test)]
mod original_alpha_tests;
#[cfg(test)]
mod region_equivalence_tests;
#[cfg(test)]
mod surface_visual_selection_tests;
#[cfg(test)]
mod window_event_mask_tests;
