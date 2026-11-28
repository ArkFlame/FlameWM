//! Magnifier geometry for the composite pass. The math (follow modes, viewport, zoom steps) lives
//! in `flamewm_api::zoom`, shared with the X11 backend; this module keeps the Wayland-facing path.
//! The DRM path does not apply the magnifier yet (not covered).

pub use flamewm_api::zoom::{FollowMode, Viewport, after_action, viewport};
