//! The one window-loop contract every UI backend implements.
//!
//! Apps build a [`WindowSession`] from neutral types and pass it to a [`UiBackend`]. Nothing here
//! names a display connection, an event loop or a compositor object: those live inside the backend
//! (`flamewm-ui-x11` today, `flamewm-ui-wayland` next). This file is the agreement between the
//! backends, so change it only with both of them in view.

use std::os::fd::RawFd;

use flamewm_ui_document::{UiDocument, UiDocumentView};

use crate::{UiBackendKind, UiControllerEvent, UiWakeDrain, UiWindowRole};

/// Client identity: `WM_CLASS` on X11, `app_id` on Wayland. A backend that cannot use it ignores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowIdentity {
    pub instance: String,
    pub class: String,
}

/// Neutral window request. `x` and `y` are advisory: a Wayland compositor places windows itself, so
/// a backend that cannot honour them ignores them and logs why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowConfig {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub title: String,
    pub identity: Option<WindowIdentity>,
}

/// A caller-owned readable descriptor that wakes the window loop. The backend registers it with its
/// own event loop and keeps it registered until `drain` returns [`UiWakeDrain::Retire`]. The caller
/// keeps the descriptor open for as long as the loop runs.
pub struct WakeSource {
    pub fd: RawFd,
    /// Only queues data; document access happens in the session's `on_wake`.
    pub drain: Box<dyn FnMut() -> UiWakeDrain>,
}

/// Everything one window needs. The callbacks run on the backend's loop thread, in event order.
/// An `Err` from either callback ends the loop and is returned from [`UiBackend::run_window`].
pub struct WindowSession<'a> {
    pub document: UiDocument,
    pub config: WindowConfig,
    pub role: UiWindowRole,
    /// Descriptors that wake the loop, registered in this order. Empty: the loop runs on window
    /// events alone.
    pub wake: Vec<WakeSource>,
    /// Receives each window event with mutable access to the document view.
    pub on_event: &'a mut dyn for<'v> FnMut(
        &UiControllerEvent,
        &mut UiDocumentView<'v>,
    ) -> Result<(), String>,
    /// Runs on every reactor pass that the wake sources drive.
    pub on_wake: &'a mut dyn for<'v> FnMut(&mut UiDocumentView<'v>) -> Result<(), String>,
}

/// A UI backend. Each implementation opens windows on its own protocol and reports its kind, which
/// the app logs with the selection reason so a fallback is never silent.
pub trait UiBackend {
    /// The backend this value opens windows on.
    fn kind(&self) -> UiBackendKind;

    /// Opens the window described by `session` and runs its loop until the window closes. Returns
    /// `Ok(())` on a normal close, or the first error from a callback.
    fn run_window(&mut self, session: WindowSession<'_>) -> Result<(), String>;
}
