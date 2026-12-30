//! `FlameWM` Settings application library: markup binding and control transport.
//! Split: `consts`, `pager`, `hotkeys`, `actions`, `input`, `sliders`, `tables`,
//! `nav`, `nodes`, `location`, `labels`, and `app_impl_*` (the `SettingsApplication` impl).

mod file_manager;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Instant;

pub mod control;
mod display_canvas;
mod display_layout;
mod display_prompt;
mod display_prompt_window;
mod display_steps;
pub mod file_chooser;
mod fixture_transport;
pub mod runtime;
pub mod theme_picker;
pub mod view;

#[cfg(test)]
mod controller;
#[cfg(test)]
mod projection;
#[cfg(test)]
mod ui_contract;

/// Source of the split application module tree, for source-scanning tests.
#[cfg(test)]
pub(crate) const APP_SOURCE: &str = concat!(
    include_str!("lib.rs"),
    include_str!("consts.rs"),
    include_str!("actions.rs"),
    include_str!("nav.rs"),
    include_str!("app_impl_1.rs"),
    include_str!("app_impl_1/canvas.rs"),
    include_str!("app_impl_1/defaults_text.rs"),
    include_str!("app_impl_1/drag.rs"),
    include_str!("app_impl_1/execute.rs"),
    include_str!("app_impl_1/key.rs"),
    include_str!("app_impl_1/pages.rs"),
    include_str!("app_impl_1/poll.rs"),
    include_str!("app_impl_1/refresh.rs"),
    include_str!("app_impl_2.rs"),
    include_str!("app_impl_3.rs"),
);

mod actions;
mod app_impl_1;
mod app_impl_2;
mod app_impl_3;
mod consts;
mod default_apps_page;
mod dock_page;
mod exclusions_editor;
mod hotkeys;
mod input;
mod installed_fonts;
mod labels;
mod location;
mod nav;
mod nodes;
mod output_hold;
mod pager;
mod probe_worker;
mod render_backend_row;
mod search_field;
mod settings_jobs;
mod sliders;
mod startup_extras;
mod startup_page;
mod tables;
mod xdg_cache;

use actions::*;
use consts::*;
use hotkeys::*;
use input::*;
use labels::*;
use location::*;
use nav::*;
use nodes::*;
use pager::*;
use search_field::*;
use sliders::*;
use tables::*;

pub use labels::display_mode_label;
pub use labels::font_size_label;
pub use labels::panel_edge_label;
pub use pager::normal_window_config;

use flamewm_api::panels::PanelEdge;
use flamewm_api::session::SessionAction;
use flamewm_api::settings::SettingValue;
use flamewm_api::{ModeId, OutputId};
use flamewm_control_core::{ControlError, ControlRequest};
use flamewm_integrations_linux::media_store::{MediaKind, MediaStore, import_for_setting};
use flamewm_settings_core::{
    ControlTransport, DISPLAY_MODE_SLOTS, DISPLAY_SCALE_MAX, DISPLAY_SCALE_MIN, DISPLAY_SCALE_STEP,
    SettingsClient, SettingsPage,
};
use flamewm_ui_core::glass;
use flamewm_ui_x11::{
    UiActionEvent, UiActionPhase, UiColor, UiDocumentAccess, UiKeyEvent, UiKeyPhase, UiWindowConfig,
};

pub struct SettingsApplication<T: ControlTransport> {
    client: SettingsClient<T>,
    wallpaper_chooser: Option<file_chooser::WallpaperChooserWorker>,
    /// The setting the open file chooser writes when it completes.
    chooser_target: ChooserTarget,
    pending_open: Option<Receiver<Result<(), String>>>,
    /// True only between a hotkey row capture and its committing key release.
    /// Gates key events so a stale capture armed by the core cannot commit later.
    hotkey_armed: bool,
    error: Option<String>,
    /// True while the window is fully obscured. Authoritative state keeps arriving from the
    /// reactor, but document writes are deferred to the first frame after the window is uncovered.
    obscured: bool,
    pages: DisplayPages,
    themes: theme_picker::ThemeRegistry,
    /// The open theme picker, if any.
    theme_picker: Option<theme_picker::PickerKind>,
    color_picker: Option<ColorPicker>,
    theme_scan: Option<Receiver<theme_picker::ThemeRegistry>>,
    theme_install: Option<Receiver<theme_picker::InstallOutcome>>,
    theme_status: Option<String>,
    appearance_tab: AppearanceTab,
    /// Resolved cursor theme last loaded into this window's live cursor owners.
    applied_cursor_theme: Option<String>,
    /// The `cursorTheme` value whose resolution produced `applied_cursor_theme`. While the
    /// requested value matches it, the resolve probe (theme-directory stats) is skipped.
    applied_cursor_request: Option<String>,
    /// Pointer origin for an output card; motion remains local, only release
    /// causes a native `RandR` request.
    monitor_drag: Option<(usize, f32, u64, OutputId)>,
    /// Non-authoritative drag preview, bound to the original output and generation.
    scale_drag: Option<(OutputId, u64, u16)>,
    /// Brightness drag in progress for the selected external output: its connector.
    brightness_drag: Option<String>,
    /// Brightness released on an external output, shown until the WM publishes that output again.
    brightness_hold: Option<output_hold::OutputHold<String, u8>>,
    /// Scale released on an output, shown until the WM publishes that output again.
    scale_hold: Option<output_hold::OutputHold<OutputId, u16>>,
    /// Arrow keys affect scale only after the slider is focused by pointer.
    scale_slider_focused: bool,
    /// Installed font families, scanned once per window and again on "Rescan fonts" (fontconfig is slow and
    /// the set rarely changes).
    font_scan: Option<installed_fonts::FontScan>,
    /// The background font scan in flight, if any; installed into `font_scan` when it finishes.
    font_scan_job: Option<installed_fonts::FontScanJob>,
    /// Filter text of the installed-font picker, the page it shows, and whether typed text goes to it.
    font_query: String,
    font_search_focused: bool,
    font_page: usize,
    /// Sidebar search text and whether the search field takes typed text.
    nav_query: String,
    nav_search_focused: bool,
    /// Edit buffer for `assistant.apiKey`; `Some` while the field takes typed text.
    api_key_draft: Option<ApiKeyDraft>,
    /// Game-mode exclusions text being typed; `Some` while the field takes typed text.
    exclusions_draft: Option<exclusions_editor::ExclusionsDraft>,
    /// Custom startup command being typed; `Some` while the field takes typed text.
    startup_command: Option<startup_extras::StartupCommandDraft>,
    /// Result line of the last Rendering "Check" child probe; `None` until the button is pressed.
    render_probe: Option<String>,
    /// Index of the installed application offered by the Startup picker.
    startup_pick: usize,
    file_manager_label: String,
    /// Background `mimeapps.list` read behind `file_manager_label`; refreshes never read it inline.
    file_manager_probe: probe_worker::ProbeWorker<Result<String, String>>,
    /// Background Rendering "Check" child; `render_probe` shows its line once it lands.
    render_probe_worker: probe_worker::ProbeWorker<String>,
    /// Planned arrangement sent to the WM; persisted only when its transaction is kept.
    pending_arrangement: Option<display_layout::Arrangement>,
    /// Output rotated in the pending transaction; the WM snapshot does not report rotation.
    pending_rotation: Option<(flamewm_api::OutputId, flamewm_api::display::Rotation)>,
    /// The separate managed confirmation window for this Settings instance.
    display_prompt: Option<display_prompt::DisplayPrompt>,
    /// Pointer drag on a canvas node, between press and release.
    canvas_drag: Option<display_canvas::CanvasDrag>,
    /// Live hint for the canvas status line while dragging.
    canvas_hint: Option<String>,
    /// Neighbour the dragged node is attached to, highlighted while dragging.
    canvas_snap: Option<usize>,
    /// Keyboard arrangement canvas; `None` until the first arrow, Tab or Escape press.
    display_canvas: Option<display_canvas::CanvasLayout>,
    /// Coalesces live slider writes: the key of the last write and its monotonic millisecond.
    drag_write: Option<(&'static str, u64)>,
    /// Value a live slider drag shows on its own nodes before the next coalesced write lands.
    drag_preview: Option<(&'static str, i64)>,
    /// Off-thread writer for live drags; `None` when it could not start, or after a fallback.
    drag_writer: Option<control::DragWriter>,
    /// Latest drag value per key that the writer has not acknowledged yet, in arrival order.
    drag_pending: Vec<(String, SettingValue)>,
    /// Discrete writes waiting for the drag writer to acknowledge `drag_pending`, in arrival order.
    /// They are submitted to the control worker, in this order, once no drag write is in flight.
    deferred_writes:
        std::collections::VecDeque<(flamewm_settings_core::SettingsJob, settings_jobs::JobFollow)>,
    /// When the first deferred write started waiting on the drag writer; a silent writer is dropped
    /// after `DRAG_FLUSH_TIMEOUT` on the next poll.
    drag_flush_started: Option<Instant>,
    /// Authoritative settings read in flight on its worker; `None` when no read is running.
    settings_refresh: Option<Receiver<Result<flamewm_api::settings::SettingsSnapshot, String>>>,
    /// A settings wake arrived while a read was in flight; one more read runs after it lands.
    settings_refresh_stale: bool,
    /// The snapshot last successfully projected into the document. An identical read is skipped
    /// only while this matches the cache, so a failed settle retries on the next read. Kept as the
    /// full snapshot: `SettingsSnapshot` has no `Hash`, and one clone per successful settle is
    /// cheaper than a parallel hash surface.
    settled_settings: Option<flamewm_api::settings::SettingsSnapshot>,
    /// Long-lived settings read worker with one control connection; `None` until the first read.
    settings_refresher: Option<control::SettingsRefresher>,
    /// Control worker for writes and reactive reads. `None` in fixture runs and before a live window
    /// starts it; `settings_worker_enabled` lets a worker that stopped be started again.
    settings_worker: Option<control::SettingsWorker>,
    settings_worker_enabled: bool,
    /// Jobs queued on the worker whose replies have not landed, oldest first.
    pending_jobs: std::collections::VecDeque<settings_jobs::PendingJob>,
    /// Setting values that queued writes will set, keyed by the job that carries them, so reads
    /// made before the reply (a step, a cycle) build on the value being written.
    queued_settings: Vec<(u64, String, flamewm_api::settings::SettingValue)>,
    job_seq: u64,
    /// Picker whose rows the last projection left visible. A closed picker hides its rows once
    /// instead of rewriting all slots on every settle.
    open_picker_rows: std::cell::Cell<Option<theme_picker::PickerKind>>,
    /// Last-projected state of each theme picker row, so unchanged rows issue no document write.
    theme_rows: std::cell::RefCell<theme_picker::ThemeRowCache>,
    /// Settings revision whose appearance tokens were last projected into the document.
    token_revision: std::cell::Cell<Option<u64>>,
    /// Settings revision each settings-only section last projected (see `keyed_section`). A
    /// section is skipped while its revision matches; `sync` clears every key on a recorded write failure.
    section_revisions: std::cell::RefCell<std::collections::HashMap<&'static str, u64>>,
    /// Startup/Defaults XDG projections, reused across repaints until their stamp moves.
    xdg_cache: std::cell::RefCell<xdg_cache::XdgCache>,
    /// Selected MIME row per Default Applications group. The template has one shared choice
    /// list per group, so the last clicked MIME row owns it.
    selected_mime: [usize; default_apps_page::GROUPS.len()],
    /// Default Applications group whose dropdown is open.
    defaults_menu: Option<usize>,
}

/// Typed API key text not yet saved, with the inline message for the last Enter.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ApiKeyDraft {
    buffer: String,
    error: Option<String>,
}

#[cfg(test)]
mod accent_node_tests;
#[cfg(test)]
mod card_fill_tests;
#[cfg(test)]
mod cursor_reload_tests;
#[cfg(test)]
mod display_pager_fixture_tests;
#[cfg(test)]
mod font_scan_gate_tests;
#[cfg(test)]
mod nav_focus_reveal_tests;
#[cfg(test)]
mod nav_indicator_layout_tests;
#[cfg(test)]
mod settings_write_gate_tests;
#[cfg(test)]
mod test_transport;
#[cfg(test)]
mod time_zone_label_tests;
#[cfg(test)]
mod value_text_tests;

extern crate self as flamewm_settings;

/// The application entry point, compiled into this library so the multi-call `flamewm-apps`
/// executable can run it; `src/main.rs` is a one-line wrapper around it.
#[doc(hidden)]
#[path = "main.rs"]
pub mod entry;
