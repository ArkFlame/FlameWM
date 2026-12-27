//! Backend-neutral lock frame painter.
//!
//! The painter lives in `flamewm_ui_wayland::paint`, shared with the Wayland UI backend, so the
//! lock and the apps paint the same pixels. This module keeps the lock's import path.

pub use flamewm_ui_wayland::paint::{Frame, paint_document};
