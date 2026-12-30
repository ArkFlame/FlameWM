// Xlib ids are `c_ulong`: 32-bit on i686, 64-bit on x86_64. Widening conversions are identities on
// x86_64 and required on i686, so both lints would fire on one target or the other.
#![allow(
    clippy::unnecessary_cast,
    clippy::useless_conversion,
    clippy::unnecessary_fallible_conversions
)]

mod accel;
mod device_scale;
mod lamp;
mod overlay;
mod panel_band;
mod text_mask_cache;
mod text_shadow_cache;
mod warp;
mod xcomposite;
mod xft;
pub use xft::install_default_layout_measure;
mod xinput;
mod xlib;
mod xlib_ext;
mod xrender;
mod xrender_aa;
mod xrender_transform;
mod xshape;

pub use accel::{
    AccelerationStatus, PixelOp, RENDER_ACCELERATION_SETTING, RenderAcceleration,
    apply_render_backend_setting, blur_rgba, fill_rounded_rect, paint_batch, probe_gpu_renderer,
    release_if_stale, render_acceleration, render_acceleration_status, render_backend_status,
    serve_gpu_helper, set_render_acceleration, stroke_rounded_rect,
};
pub use device_scale::{device_scale, from_x, from_x_u, to_x, to_x_u};
pub use lamp::PanelEdge;
pub use outline_overlay::OutlineOverlay;
pub use overlay::{TransitionDirection, TransitionStyle, WarpOverlay, fade_alpha};
pub use warp::WarpRect;
pub use xcomposite::CapturedImage;
pub use xlib::{release_free_heap, return_large_frees_to_system};

pub mod backdrop;
pub mod outline_overlay;

use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::ptr;

use flamewm_reactor::{FdAction, Reactor};
use flamewm_render_core::RuntimeDocument;
pub use flamewm_render_core::{ActionEvent, ActionPhase, ControllerEvent};

mod app;
pub use app::live_backdrop::set_live_backdrop_paused;
pub use app::pointer_over_foreign_window;
mod config;
mod external_decoration;
mod external_drawable;
mod ffi;
mod native;
mod xdnd;
pub use native::xresource::ResourceLedger;
mod runtime;
mod surface_controller;

use app::X11App;
pub use config::*;
pub use external_decoration::{
    ExternalDecorationRenderer, FlushError, apply_cursor_appearance, apply_cursor_theme,
};
pub use external_drawable::{
    ExternalDrawableSession, ExternalDrawableTarget, NativeDrawableRenderer,
    external_font_pattern_order, external_pixmap_byte_estimate, external_release_order,
    external_rounded_row_inset, external_rounded_row_inset_bottom, external_symbolic_argb,
    external_text_measure,
};
pub use native::target::GeometryCommit;
pub use native::{PresentationState, presenter_error};
pub use runtime::*;
pub use surface_controller::*;
pub use xdnd::{
    encode_uri_list, parse_uri_list, safe_file_name, valid_bus_name, valid_object_path,
};
