//! Pure policy behind the external-facing Wayland protocols (toplevel listing, gamma control).
//!
//! The protocol wiring lives in the compositor binary; these units hold the decisions so they can
//! be tested without a display, a seat or a GPU.

pub mod ext_workspace;
pub mod gamma;
pub mod gamma_wire;
pub mod output_management;
pub mod security_context;
pub mod tearing;
pub mod toplevel;
pub mod virtual_input;
