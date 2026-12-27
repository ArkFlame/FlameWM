//! Typed pseudo-transparency facade: the desktop layer and window backdrops for product shells.

pub use flamewm_render_x11::backdrop::{
    DesktopSource, LiveSurfaceFrame, WindowBackdrop, backdrop_needed, desktop_source,
    recompose_needed,
};
