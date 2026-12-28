//! Backend-neutral window events, pointer and key input, drag-and-drop, and window roles.
//!
//! Every UI backend builds these from its own protocol (X11 events today, Wayland next), so apps
//! match one set of types. Moved here from `flamewm-ui-x11` unchanged; that crate re-exports them.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct UiActionEvent {
    pub action: String,
    pub phase: UiActionPhase,
    pub inside: bool,
    pub button: u32,
    pub modifiers: u32,
    pub x: f32,
    pub y: f32,
    pub text: Option<String>,
}

impl UiActionEvent {
    #[must_use]
    pub const fn ctrl_down(&self) -> bool {
        self.modifiers & (1 << 2) != 0
    }

    #[must_use]
    pub const fn shift_down(&self) -> bool {
        self.modifiers & (1 << 0) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiKeyPhase {
    Press,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiKeyEvent {
    pub phase: UiKeyPhase,
    pub modifiers: Vec<String>,
    pub key: String,
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiActionPhase {
    Press,
    Hover,
    Motion,
    Release,
}

/// Files dragged over, or dropped on, an XDND-enabled window. Positions are window-relative
/// logical px. `Enter`/`Over` carry no paths: the data is only converted on drop.
#[derive(Clone, Debug, PartialEq)]
pub enum UiDragEvent {
    Enter {
        x: f32,
        y: f32,
    },
    Over {
        x: f32,
        y: f32,
    },
    Leave,
    Drop {
        x: f32,
        y: f32,
        /// Local paths for `DropPayload::Uris`; empty for the other payloads.
        paths: Vec<PathBuf>,
        action: UiDragAction,
        payload: DropPayload,
    },
}

/// What a drop carries. `Uris` data is in `Drop::paths`. The Ark payload asks the owner to
/// extract the source's selection into the window's current folder over `DBus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropPayload {
    /// Literal dragged text.
    Text(String),
    Uris,
    ArkExtract {
        service: String,
        path: String,
    },
}

/// The action the drag source requested for a drop. A move is only a request: the owner decides
/// whether to perform it (the desktop asks for confirmation first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiDragAction {
    Copy,
    Move,
    Link,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiControllerEvent {
    Action(UiActionEvent),
    Key(UiKeyEvent),
    /// XDND drop-target traffic (only for windows opted in with `with_file_drop_target`).
    Drag(UiDragEvent),
    /// The window's client size settled (logical px). Emitted once per settled size.
    Resized {
        width: u32,
        height: u32,
    },
    /// The window became fully obscured (`true`) or was uncovered (`false`). Every role.
    Visibility {
        obscured: bool,
    },
    /// The window lost keyboard focus (real focus loss only, not grabs or child-window focus).
    FocusLost,
    /// The window gained keyboard focus (real focus gain only, not grabs or child-window focus).
    /// The exact counterpart of [`Self::FocusLost`].
    FocusGained,
}

/// Role of a window. Backends map it to their own window type (X11 window type, `xdg_toplevel`,
/// `xdg_popup`, `zwlr_layer_surface`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWindowRole {
    Normal,
    Desktop,
    Dock,
    /// Override-redirect popup: no WM frame or titlebar, not managed by the WM.
    PopupMenu,
}

/// Whether a caller-owned readable descriptor stays registered after one drain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWakeDrain {
    /// Keep watching the descriptor.
    Keep,
    /// Stop watching. The caller has already queued the failure for `on_wake`.
    Retire,
}
