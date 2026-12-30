use std::fmt::Write as _;

#[cfg(test)]
use chrono::Local;
use flamewm_api::applications::DesktopApplication;
use flamewm_api::session::SessionCapabilities;
use flamewm_api::settings::SettingsSnapshot;
use flamewm_integrations_linux::icons::{IconResolver, IconSize};
use flamewm_ui_x11::{RuntimeImage, UiColor, UiDocumentAccess};

use crate::start::{StartCategory, PRESENTATION_CATEGORIES};
use crate::taskbar::workspaces::{
    cell_left, pager_cell, pager_columns, pager_width, PAGER_CELLS, PAGER_CELL_GAP,
    PAGER_CELL_HEIGHT, PAGER_CELL_WIDTH, PAGER_COLUMNS,
};
use crate::taskbar_scale::{self, scaled};
use crate::ShellSnapshot;
#[cfg(test)]
use flamewm_shell_core::start_menu::bucket_for_application;
use flamewm_shell_core::start_menu::StartBucket;
use flamewm_shell_core::{task_visual_states_on_output_and_workspace, StartModel};

/// Opaque neutral fill of the active popup tab: one owner for the audio, calendar and
/// polkit tab strips (previously defined in `calendar` and reached across modules).
pub(crate) const ACTIVE_TAB_FILL: UiColor = UiColor {
    r: 64,
    g: 68,
    b: 72,
    a: 255,
};

/// Paint one popup tab strip cell: [`ACTIVE_TAB_FILL`] on the selected tab, cleared otherwise.
/// One owner for the audio, calendar and polkit tab strips.
pub(crate) fn paint_active_tab(
    document: &mut impl UiDocumentAccess,
    id: &str,
    active: bool,
) -> Result<(), String> {
    if active {
        document.background(id, ACTIVE_TAB_FILL)
    } else {
        document.background_clear(id)
    }
}

/// Idle task underline tint: the stylesheet's `--c-87919b` running-line token
/// (`flamewm_skin::shell_tones`), shared by the sync panel and async task-slot projections.
pub(crate) const TASK_LINE_IDLE: UiColor = UiColor {
    r: 0x87,
    g: 0x91,
    b: 0x9b,
    a: 0xff,
};

#[cfg(test)]
macro_rules! forward {
    ($($method:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {
        $(fn $method(&mut self, $($arg: $ty),*) -> Result<(), String> {
            UiDocumentAccess::$method(self.document, $($arg),*)
        })*
    };
}

mod audio;
mod bluetooth;
mod calendar;
mod clock;
mod context_menu;
mod media;
mod network;
mod panel;
mod polkit;
mod start;
mod task_menu;
mod usage;
mod weather;

pub use audio::{
    project_audio_focus, project_audio_full, project_audio_icons, project_equalizer,
    reset_audio_projection_cache, AudioIcons, EqualizerView, EQ_LANE_HEIGHT, EQ_LANE_TOP,
    EQ_PICKER_ROWS,
};
pub use bluetooth::project_bluetooth;
pub use calendar::project_calendar;
use clock::month_name;
pub use clock::{
    clock_time_text, local_date, project_clock, project_clock_at, project_clock_time_at,
    ClockDisplay,
};
pub use context_menu::project_context_menu;
pub use media::{project_media, project_media_focus, MEDIA_STOP_IDS};
pub(crate) use network::bluetooth_link_action;
pub use network::{
    airplane_active, bluetooth_row_status, bluetooth_trust_action, captive_portal_url,
    project_bluetooth_devices, project_bluetooth_popup, project_bluetooth_power,
    project_bluetooth_row, project_network, project_network_details, project_network_focus,
    project_network_full, project_network_status, project_vpn_rows, vpn_toggle_action,
    BluetoothPage,
};
pub(crate) use panel::pager_active_fill;
pub(crate) use panel::{app_name_index, task_label_from_index};
pub(crate) use panel::{apply_tray_state, tray_state, TrayState};
pub use panel::{
    brightness_step_action, for_each_panel_record, power_profile_cycle_action, project,
    project_battery_menu, project_battery_tray, project_brightness_row, project_power_profile_row,
    reapply_element_backgrounds, set_task_accent, set_taskbar_surface, task_icon_device_px,
    task_icon_px, taskbar_css_height, taskbar_css_width, PanelView, TaskbarItems,
    BATTERY_PROGRESS_HEIGHT,
};
pub use panel::{dock_status_width, project_dock_status, DockStatusCache};
pub(crate) use panel::{
    last_tray_button_budget, panel_usage_fits, project_element_backgrounds, project_pager,
    project_pager_visibility, project_task_line, project_task_overflow, project_task_progress,
    project_task_slots_extent, project_taskbar_height, project_tray_button, project_window_title,
    record_tray_button_budget, set_taskbar_border, task_accent, task_label,
    task_slot_capacity_for_panel, task_slot_capacity_for_view, task_slot_split,
    taskbar_is_vertical, tray_any_visible, tray_button_budget, workspace_pager_visible,
    TASK_ATTENTION, TASK_NOT_RESPONDING,
};
#[cfg(test)]
pub(crate) use panel::{panel_globals_test_lock, project_panel};
pub(crate) use panel::{record_element_inputs, taskbar_border, taskbar_surface};
pub use polkit::project_polkit;
pub use start::{
    next_selectable_slot, project_start, project_start_error, selected_row_edge, selected_row_wash,
    start_application_for_slot, start_application_name_for_slot, start_category_visible,
    start_program_row_at, start_program_row_count, start_program_rows, start_row_fill,
    start_row_ring, start_scroll_max, start_scroll_step, start_selectable_window,
    start_visible_categories, start_visible_results, view_after_back, ProgramRow,
    START_SEARCH_RESULTS_NODE, START_STATUS_NODE, START_WHEEL_ROWS,
};
pub use usage::{project_usage, row_values};
pub use weather::{project_weather_popup, project_weather_tray};

/// Paint the popup focus ring on one control: the live accent border when focused, cleared
/// otherwise. Shared by the popup focus projections so every popup draws the same ring.
pub(crate) fn paint_focus_ring(
    document: &mut impl UiDocumentAccess,
    id: &str,
    focused: bool,
) -> Result<(), String> {
    if focused {
        document.border(id, task_accent())
    } else {
        document.border_clear(id)
    }
}

/// Paint the on-state fill of a toggle track. The shared toggle recipe paints a fixed skin
/// red, so an on track follows the live accent; an off track keeps the recipe fill and is
/// left untouched. Shared by the popup toggle projections so every on track is the same paint.
pub(crate) fn paint_toggle_fill(
    document: &mut impl UiDocumentAccess,
    track: &str,
    on: bool,
) -> Result<(), String> {
    if on {
        document.background(track, task_accent())?;
    }
    Ok(())
}

#[must_use]
pub(crate) fn session_available(session: SessionCapabilities) -> bool {
    session.lock
        || session.logout
        || session.suspend
        || session.hibernate
        || session.reboot
        || session.shutdown
}

fn resolve_icon(
    resolver: &mut IconResolver,
    icon_name: &str,
    size: IconSize,
) -> Result<RuntimeImage, String> {
    let raster = resolver.prepare_name(icon_name, size).or_else(|error| {
        resolver.prepare_name("", size).map_err(|fallback| {
            format!("icon '{icon_name}' failed: {error}; generic fallback failed: {fallback}")
        })
    })?;
    Ok(RuntimeImage::from(raster))
}
