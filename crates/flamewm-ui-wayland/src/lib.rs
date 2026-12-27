//! Wayland UI backend: one xdg-toplevel window presented from CPU pixels.
//!
//! [`run_window`] connects to the compositor named by `WAYLAND_DISPLAY`, creates the window, and
//! runs a calloop loop until the compositor closes it. Pixels come from a [`PaintFn`]; the shared
//! painter is [`paint::paint_document`], the same one `flamewm-lock` presents, and [`shm`] puts the
//! frame in a bounded ring of shared-memory buffers. Fractional scale renders at device pixels when
//! the compositor offers `wp_viewporter`; otherwise the buffer stays at logical size.
//!
//! Not here yet: keyboard, pointer buttons, text input, drag and drop, popups, layer shell, and
//! cursor themes (cursor-shape only). No `unsafe`.

pub mod paint;
pub mod shm;

mod conn;
mod window;

pub use paint::Frame;
pub use shm::ShmError;

/// What the window asks the compositor for. Sizes are logical; the compositor may override them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowSpec {
    pub title: String,
    pub app_id: String,
    pub width: u32,
    pub height: u32,
}

/// Produces one frame: `(physical width, physical height, scale)`. The scale is the device scale
/// the buffer was sized for, so a `1.0` frame is already at logical size.
pub type PaintFn = Box<dyn FnMut(u32, u32, f32) -> Result<Frame, String>>;

/// Why the window could not run.
#[derive(Debug)]
pub enum WindowError {
    /// No Wayland connection: `WAYLAND_DISPLAY` is unset or the socket refused.
    Connect(String),
    /// The compositor does not offer a global the window cannot run without.
    MissingGlobal(&'static str),
    /// The protocol exchange or the event loop failed.
    Protocol(String),
    /// A frame could not be painted or sized.
    Paint(String),
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(message) => write!(f, "connect to Wayland: {message}"),
            Self::MissingGlobal(name) => write!(f, "compositor does not offer {name}"),
            Self::Protocol(message) => write!(f, "Wayland protocol: {message}"),
            Self::Paint(message) => write!(f, "paint window: {message}"),
        }
    }
}

impl std::error::Error for WindowError {}

impl From<ShmError> for WindowError {
    fn from(error: ShmError) -> Self {
        match error {
            ShmError::Paint(message) => Self::Paint(message),
            ShmError::Protocol(message) => Self::Protocol(message),
        }
    }
}

/// Opens the window and runs until the compositor asks it to close.
///
/// # Errors
/// Returns [`WindowError`] when the connection, a required global, the protocol, or a paint fails.
/// A missing optional global (fractional scale, decorations, cursor shape) is not an error.
pub fn run_window(spec: WindowSpec, paint: PaintFn) -> Result<(), WindowError> {
    conn::run(spec, paint)
}
