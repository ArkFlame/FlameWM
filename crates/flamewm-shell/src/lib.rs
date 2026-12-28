//! Runtime shell adapter. Product state arrives as snapshots; UI actions leave as controls.

pub mod assistant_popover;
pub mod async_projection;
pub mod bus_offline;
pub mod calendar;
pub mod clipboard_list;
pub mod control_actions;
pub mod cursor_theme;
pub mod dock;
pub mod effect_deps;
pub mod focus_keys;
pub mod game_mode;
pub mod icon_loader;
pub(crate) mod input_trace;
pub mod launcher;
#[cfg(test)]
pub(crate) mod test_recorder;
use flamewm_debug::log_limit;
pub mod bluetooth_dialog;
pub mod notification_center;
pub mod osd;
pub mod polkit_answer;
pub mod polkit_dialog;
pub mod popup_controller;
pub mod popup_role;
pub mod power_alerts;
pub mod projection;
pub mod quick_controls;
pub mod recents;
pub mod runtime;
pub mod settings_projection;
pub mod start;
pub mod surface_backdrop;
pub mod switcher;
pub mod taskbar_scale;
pub mod tray_host;
pub mod usage_host;
pub mod weather_auto;
pub mod weather_host;
mod weather_provider;

/// The active taskbar status projection is compiled without activating stale
/// taskbar controllers that target an older control contract.
pub mod taskbar {
    #[path = "context_menu.rs"]
    pub mod context_menu;
    #[path = "drag_hover.rs"]
    #[cfg_attr(not(test), allow(dead_code))]
    pub mod drag_hover;
    #[path = "hover_preview.rs"]
    pub mod hover_preview;
    #[path = "intent.rs"]
    pub mod intent;
    #[path = "popup_machine.rs"]
    pub mod popup_machine;
    #[path = "show_desktop.rs"]
    pub mod show_desktop;
    #[path = "status/mod.rs"]
    pub mod status;
    #[path = "tasks/mod.rs"]
    pub mod tasks;
    #[path = "tooltip.rs"]
    pub mod tooltip;
    #[path = "workspaces/mod.rs"]
    pub mod workspaces;
}

pub use runtime::{
    ChangedDomains, ContextMenuKind, ContextMenuState, ProjectionKind, ShellControl, ShellDirty,
    ShellRuntime, ShellSnapshot, ShellSurfaces, TaskSlotTarget,
};

extern crate self as flamewm_shell;

/// The application entry point, compiled into this library so the multi-call `flamewm-apps`
/// executable can run it; `src/main.rs` is a one-line wrapper around it.
#[doc(hidden)]
#[path = "main.rs"]
pub mod entry;
