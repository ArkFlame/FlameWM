//! Dock surface geometry and document projection. The layout is pure: slot,
//! dot, separator and label rectangles are computed in surface CSS px, then
//! written into the single `dock.html` template with absolute positions, so one
//! template serves every edge.

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_control_core::ControlRequest;
use flamewm_shell_core::dock::{
    merge_dock, DockEntry, DockEntryState, DockIndicator, DockLayout, DockMenuAction, Edge,
    MAX_PREVIEW_CARDS, MAX_VISIBLE_PINS, OVERFLOW_SLOT_ID, TRASH_SLOT_ID,
};
use flamewm_ui_document::UiDocumentAccess;

/// Typed `dock.*` settings. Missing keys take the spec defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct DockSettings {
    pub enabled: bool,
    pub edge: Edge,
    pub icon_size: f32,
    pub pinned: Vec<String>,
    pub show_running: bool,
    /// `dock.showTrash`: the Trash slot after the dock apps.
    pub show_trash: bool,
    /// `dock.hoverScale`: the hovered icon grows by `HOVER_SCALE` (subtle mode).
    pub hover_scale: bool,
    /// `dock.autoHideCovered`: with auto-hide on, hide only while a window covers the dock.
    pub auto_hide_covered: bool,
    /// `dock.launchBounce`: the icon of a pending launch hops until its first window.
    pub launch_bounce: bool,
    /// `dock.autoHide`: the dock slides away when idle and reveals at its edge.
    pub auto_hide: bool,
    /// `dock.cornerStyle` is `squared`: the dock pill takes zero corner radius. Read-only here; the
    /// radius is chosen in `pill_corner_radius` and the bar's `corner_radius` document call.
    pub squared_corners: bool,
    /// `dock.reserveSpace`: the bar keeps windows clear. Only effective while auto-hide is off.
    pub reserve_space: bool,
}

/// Whether the dock is enabled, without parsing and allocating the full settings.
#[must_use]
pub fn dock_enabled(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        matches!(
            snapshot.values.get("dock.enabled"),
            Some(SettingValue::Boolean(true))
        )
    })
}

/// `dock.autoHide`, without parsing and allocating the full settings. Every shell turn reads
/// it before deciding whether the dock needs any work at all.
#[must_use]
pub fn dock_auto_hide(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        matches!(
            snapshot.values.get("dock.autoHide"),
            Some(SettingValue::Boolean(true))
        )
    })
}

/// `dock.hoverScale`, without the allocating settings pass; hover transitions are hot.
#[must_use]
pub fn dock_hover_scale(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        matches!(
            snapshot.values.get("dock.hoverScale"),
            Some(SettingValue::Boolean(true))
        )
    })
}

/// `dock.launchBounce`, without the allocating settings pass; every dock click reads it.
#[must_use]
pub fn dock_launch_bounce(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        matches!(
            snapshot.values.get("dock.launchBounce"),
            Some(SettingValue::Boolean(true))
        )
    })
}

#[must_use]
pub fn dock_settings(snapshot: Option<&SettingsSnapshot>) -> DockSettings {
    let Some(snapshot) = snapshot else {
        return DockSettings {
            enabled: false,
            edge: Edge::Bottom,
            icon_size: 32.0,
            pinned: Vec::new(),
            show_running: true,
            show_trash: true,
            hover_scale: false,
            auto_hide_covered: false,
            launch_bounce: false,
            auto_hide: false,
            squared_corners: false,
            reserve_space: false,
        };
    };
    let text = |key: &str| match snapshot.values.get(key) {
        Some(SettingValue::Text(value)) => Some(value.as_str()),
        _ => None,
    };
    let enabled = matches!(
        snapshot.values.get("dock.enabled"),
        Some(SettingValue::Boolean(true))
    );
    let show_running = !matches!(
        snapshot.values.get("dock.showRunning"),
        Some(SettingValue::Boolean(false))
    );
    let show_trash = !matches!(
        snapshot.values.get("dock.showTrash"),
        Some(SettingValue::Boolean(false))
    );
    let hover_scale = matches!(
        snapshot.values.get("dock.hoverScale"),
        Some(SettingValue::Boolean(true))
    );
    let auto_hide_covered = matches!(
        snapshot.values.get("dock.autoHideCovered"),
        Some(SettingValue::Boolean(true))
    );
    let launch_bounce = matches!(
        snapshot.values.get("dock.launchBounce"),
        Some(SettingValue::Boolean(true))
    );
    let edge = match text("dock.position") {
        Some("left") => Edge::Left,
        Some("right") => Edge::Right,
        Some("top") => Edge::Top,
        _ => Edge::Bottom,
    };
    let icon_size = match snapshot.values.get("dock.iconSize") {
        Some(SettingValue::Integer(px)) => (*px).clamp(24, 96) as f32,
        _ => 32.0,
    };
    // Missing `dock.autoHide` is the default (off); the settings file always writes the key.
    let auto_hide = matches!(
        snapshot.values.get("dock.autoHide"),
        Some(SettingValue::Boolean(true))
    );
    let squared_corners = text("dock.cornerStyle") == Some("squared");
    let reserve_space = matches!(
        snapshot.values.get("dock.reserveSpace"),
        Some(SettingValue::Boolean(true))
    );
    let mut pinned: Vec<String> = Vec::new();
    for id in text("dock.pinned").unwrap_or("").split(',').map(str::trim) {
        if !id.is_empty()
            // Every stored pin is kept (the platform cap is `DOCK_PINNED_MAX`); the entries that
            // do not fit the output end in the `+N` cell, so no pin is dropped on the next write.
            && pinned.len() < flamewm_platform::settings::DOCK_PINNED_MAX
            && flamewm_platform::settings::is_valid_dock_app_id(id)
            && !pinned.iter().any(|known| known == id)
        {
            pinned.push(id.to_owned());
        }
    }
    DockSettings {
        enabled,
        edge,
        icon_size,
        pinned,
        show_running,
        show_trash,
        hover_scale,
        auto_hide_covered,
        launch_bounce,
        auto_hide,
        squared_corners,
        reserve_space,
    }
}

/// Unique app ids of the windows listed in the task surfaces, in window order.
#[must_use]
pub fn running_apps(windows: &[WindowSnapshot]) -> Vec<String> {
    let mut apps: Vec<String> = Vec::with_capacity(windows.len());
    // Every app is listed, not just the slots that fit: the `+N` overflow cell counts the rest.
    for window in windows.iter().filter(|window| {
        !window.skip_taskbar && window.state != flamewm_api::window::WindowState::Hidden
    }) {
        let id = window.app_id.as_str();
        // A taskbar lists at most a couple of dozen apps, so a linear scan over the result
        // beats allocating and hashing a `HashSet` on every layout pass.
        if !id.is_empty() && !apps.iter().any(|known| known.as_str() == id) {
            apps.push(id.to_owned());
        }
    }
    apps
}

/// Whether a running app id can be pinned. `dock.pinned` only stores ids that
/// `is_valid_dock_app_id` accepts; the settings write rejects the whole list otherwise.
#[must_use]
pub fn can_keep_in_dock(app_id: &str) -> bool {
    flamewm_platform::settings::is_valid_dock_app_id(app_id)
}

/// Whether the right-click menu offers Keep in dock: the id must be one the settings store
/// accepts, and the stored list (hidden pins included) must have room under the visible pin cap,
/// the same limit `pin_app` enforces when the pin is written.
#[must_use]
pub fn keep_offered(app_id: &str, stored_len: usize) -> bool {
    stored_len < MAX_VISIBLE_PINS && can_keep_in_dock(app_id)
}

#[cfg(test)]
mod keep_in_dock_tests {
    use super::{can_keep_in_dock, keep_offered};
    use flamewm_shell_core::dock::MAX_VISIBLE_PINS;

    #[test]
    fn keep_is_not_offered_once_the_visible_pin_cap_is_full() {
        assert!(keep_offered("firefox", MAX_VISIBLE_PINS - 1));
        assert!(!keep_offered("firefox", MAX_VISIBLE_PINS));
        assert!(!keep_offered("Minecraft Launcher", 0));
    }

    #[test]
    fn keep_offers_only_ids_the_settings_store_accepts() {
        assert!(can_keep_in_dock("org.gnome.Nautilus"));
        assert!(can_keep_in_dock("firefox_esr-1"));
        assert!(!can_keep_in_dock(""));
        assert!(!can_keep_in_dock("Minecraft Launcher"));
        assert!(!can_keep_in_dock("a,b"));
        assert!(!can_keep_in_dock("chrome-example.com/app"));
        assert!(!can_keep_in_dock(&"x".repeat(129)));
    }
}

/// Dock layout for the current settings and windows, cut to `capacity` slots (see
/// [`slot_capacity`]). Pinned entries are kept first, then running apps, and Trash always keeps
/// the last slot. When entries do not fit, the slot before Trash becomes the [`OVERFLOW_SLOT_ID`]
/// `+N` cell, which counts every entry that is not shown.
#[must_use]
pub fn layout_for(
    settings: &DockSettings,
    windows: &[WindowSnapshot],
    capacity: usize,
) -> DockLayout {
    let capacity = capacity.min(MAX_SLOTS);
    // `merge_dock` ignores the running list when `show_running` is off, so skip scanning the
    // window list (and cloning app ids) entirely in that case.
    let running = if settings.show_running {
        running_apps(windows)
    } else {
        Vec::new()
    };
    let mut layout = merge_dock(&settings.pinned, &running, settings.show_running);
    let trash = settings.show_trash && capacity > 0;
    let room = capacity - usize::from(trash);
    let total = layout.entries.len();
    if total > room {
        // The cell takes one slot, so it only fits when at least one slot is left for it.
        let keep = room.saturating_sub(1);
        layout.hidden_pins = layout.entries[keep..]
            .iter()
            .filter(|entry| entry.pinned)
            .map(|entry| entry.app_id.clone())
            .collect();
        layout.entries.truncate(keep);
        if room > 0 {
            layout.overflow = total - keep;
            layout.entries.push(DockEntry {
                app_id: OVERFLOW_SLOT_ID.to_owned(),
                pinned: false,
                running: false,
            });
        }
    }
    layout.separator_after = layout
        .separator_after
        .filter(|after| after + 1 < layout.entries.len());
    if trash {
        // Trash is the last slot, after its own separator (drawn in addition to any group separator).
        layout.trash_separator_after = layout.entries.len().checked_sub(1);
        layout.entries.push(DockEntry {
            app_id: TRASH_SLOT_ID.to_owned(),
            pinned: false,
            running: false,
        });
    }
    layout
}

/// Slots that fit along the length of `edge` on `output` (device px), at `scale` device px per
/// CSS px, after the screen margins, padding and status strip. Counts the Trash slot too.
/// Clamped to `0..=MAX_SLOTS`.
#[must_use]
pub fn slot_capacity(
    output: (i32, i32, i32, i32),
    edge: Edge,
    scale: f32,
    icon: f32,
    status_width: f32,
) -> usize {
    let (_, _, ow, oh) = output;
    let length = if edge.is_vertical() { oh } else { ow };
    let css_length = length as f32 / scale;
    let room = css_length - 2.0 * DOCK_MARGIN - 2.0 * PAD - status_width.max(0.0);
    let fit = room / (icon + 2.0 * GAP);
    (fit.max(0.0) as usize).min(MAX_SLOTS)
}

/// `$XDG_DATA_HOME` or `~/.local/share`: the base of the freedesktop Trash folder.
#[must_use]
pub fn trash_data_home() -> std::path::PathBuf {
    flamewm_api::paths::XdgDirs::from_env()
        .data_dir()
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

/// The Trash `files/` folder the Trash slot opens.
#[must_use]
pub fn trash_files_dir() -> std::path::PathBuf {
    trash_data_home().join("Trash/files")
}

/// Click on an app slot. The window that held focus when the dock press arrived is minimised; a
/// minimised window is restored; a visible one is activated; an app with no window is launched.
///
/// `focus_before` is the press-time focus. The release must not decide from the focus it finds
/// now, because the press may already have changed it. Without press-time focus on this app a
/// click never minimises, so only a press that found the window focused can minimise it.
#[must_use]
pub fn click_request(
    app_id: &str,
    windows: &[WindowSnapshot],
    focus_before: Option<flamewm_api::WindowRef>,
) -> ControlRequest {
    let mut focused = None;
    let mut minimized = None;
    let mut fallback = None;
    let known: Vec<&str> = std::iter::once(app_id)
        .chain(windows.iter().map(|window| window.app_id.as_str()))
        .collect();
    for window in windows.iter().filter(|w| {
        !w.skip_taskbar
            // A withdrawn/hidden window has no mapped surface to raise or restore;
            // treat it like a closed window so the click launches the app again.
            && w.state != WindowState::Hidden
            && flamewm_api::app_identity::same_identity_among(
                app_id,
                w.app_id.as_str(),
                &known,
            )
    }) {
        if focus_before == Some(window.reference) {
            return minimize_or_restore(window);
        }
        if focused.is_none() && window.focused {
            focused = Some(window);
        }
        if minimized.is_none() && window.state == WindowState::Minimized {
            minimized = Some(window);
        }
        if fallback.is_none() {
            fallback = Some(window);
        }
    }
    focused.or(minimized).or(fallback).map_or_else(
        || ControlRequest::LaunchApplication {
            app: flamewm_api::DesktopAppId::new(app_id),
            options: ApplicationLaunchOptions::default(),
        },
        activate_or_restore,
    )
}

fn minimize_or_restore(window: &WindowSnapshot) -> ControlRequest {
    if window.state == WindowState::Minimized {
        ControlRequest::RestoreWindow(window.reference)
    } else {
        ControlRequest::MinimizeWindow(window.reference)
    }
}

fn activate_or_restore(window: &WindowSnapshot) -> ControlRequest {
    if window.state == WindowState::Minimized {
        ControlRequest::RestoreWindow(window.reference)
    } else {
        ControlRequest::ActivateWindow(window.reference)
    }
}

/// Document slots available in `dock.html`; entries beyond this are not shown.
pub const MAX_SLOTS: usize = 24;
// One slot is always left for Trash, so every pin the UI accepts can be shown.
const _: () = assert!(MAX_VISIBLE_PINS < MAX_SLOTS);
const PAD: f32 = 6.0;
const GAP: f32 = 3.0;
/// Gap between the bar and the screen edge it floats above, in CSS px.
pub const DOCK_MARGIN: f32 = 8.0;
/// Hover label size and its gap above (bottom) or below (top) the bar, in CSS px. The label is
/// its own popup surface, so the dock window is exactly the bar.
pub const LABEL_W: f32 = 160.0;
pub const LABEL_H: f32 = 22.0;
const LABEL_GAP: f32 = 4.0;
/// Dock window preview popup sizes, in CSS px. Must match `dock-preview.html` and
/// `.dock-preview` in `ui/shell/flamewm.css`.
pub const PREVIEW_WIDTH: f32 = 240.0;
pub const PREVIEW_CARD_H: f32 = 48.0;
pub const PREVIEW_GAP: f32 = 4.0;
pub const PREVIEW_PAD: f32 = 8.0;
const PREVIEW_BORDER: f32 = 2.0;
const PREVIEW_DOCK_GAP: f32 = 4.0;

/// Device-px popup size for `cards` preview cards.
#[must_use]
pub fn preview_popup_size(cards: usize, scale: f32) -> (u32, u32) {
    let cards = cards.clamp(1, MAX_PREVIEW_CARDS);
    let height = PREVIEW_PAD * 2.0
        + PREVIEW_BORDER
        + cards as f32 * PREVIEW_CARD_H
        + (cards.saturating_sub(1)) as f32 * PREVIEW_GAP;
    (
        (PREVIEW_WIDTH * scale).round().max(1.0) as u32,
        (height * scale).round().max(1.0) as u32,
    )
}

/// Device-px popup origin and size anchored beside the dock slot at `slot_index` on `frame.edge`.
/// Bottom docks open above the bar, top docks below, and vertical docks toward the screen interior.
#[must_use]
pub fn preview_popup_rect(
    frame: &DockFrame,
    placed: (i32, i32, u32, u32),
    slot_index: usize,
    cards: usize,
    scale: f32,
) -> (i32, i32, u32, u32) {
    let (w, h) = preview_popup_size(cards, scale);
    let slot = frame.slots.get(slot_index).copied().unwrap_or(frame.bar);
    let bar = frame.bar;
    let gap = (PREVIEW_DOCK_GAP * scale).round() as i32;
    let slot_center_x = placed.0 + ((slot.x + slot.w / 2.0) * scale).round() as i32;
    let slot_center_y = placed.1 + ((slot.y + slot.h / 2.0) * scale).round() as i32;
    let (x, y) = match frame.edge {
        Edge::Bottom => (
            slot_center_x - w as i32 / 2,
            placed.1 + (bar.y * scale).round() as i32 - h as i32 - gap,
        ),
        Edge::Top => (
            slot_center_x - w as i32 / 2,
            placed.1 + ((bar.y + bar.h) * scale).round() as i32 + gap,
        ),
        Edge::Left => (
            placed.0 + ((bar.x + bar.w) * scale).round() as i32 + gap,
            slot_center_y - h as i32 / 2,
        ),
        Edge::Right => (
            placed.0 + (bar.x * scale).round() as i32 - w as i32 - gap,
            slot_center_y - h as i32 / 2,
        ),
    };
    (x, y, w, h)
}

/// Indicator pill rectangles and style for one dock slot.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DockPills {
    pub primary: Option<Rect>,
    pub secondary: Option<Rect>,
    pub accent: bool,
    pub dim: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DockFrame {
    /// Surface size in CSS px.
    pub width: f32,
    pub height: f32,
    pub bar: Rect,
    /// One per visible entry, in surface coordinates.
    pub slots: Vec<Rect>,
    pub icons: Vec<Rect>,
    /// Underline pills per visible entry (Windows 11 style activity indicators).
    pub pills: Vec<DockPills>,
    pub labels: Vec<Rect>,
    /// Group and trash separators, in slot order; at most two.
    pub separators: Vec<Rect>,
    /// Status strip (volume, network, Bluetooth, battery, clock) appended after the slots when
    /// the taskbar is disabled; `None` when the taskbar owns the status tray.
    pub status: Option<Rect>,
    pub edge: Edge,
}

/// Lays out `running.len()` slots (one per dock entry, `running[i]` drives the
/// dot) on `edge`. `icon` is the icon edge in CSS px.
#[must_use]
pub fn dock_frame(
    running: &[bool],
    separator_after: Option<usize>,
    trash_separator_after: Option<usize>,
    icon: f32,
    edge: Edge,
) -> DockFrame {
    dock_frame_with_status(
        running,
        separator_after,
        trash_separator_after,
        icon,
        edge,
        0.0,
    )
}

/// [`dock_frame`] with a status strip of `status_width` CSS px appended after the slots. The dock
/// uses this when the taskbar is disabled, so the same status items keep a home; a zero width
/// lays out the app-only bar.
#[must_use]
pub fn dock_frame_with_status(
    running: &[bool],
    separator_after: Option<usize>,
    trash_separator_after: Option<usize>,
    icon: f32,
    edge: Edge,
    status_width: f32,
) -> DockFrame {
    let states: Vec<DockEntryState> = running
        .iter()
        .map(|running| DockEntryState {
            windows: usize::from(*running),
            ..DockEntryState::default()
        })
        .collect();
    dock_frame_with_state_status(
        &states,
        separator_after,
        trash_separator_after,
        icon,
        edge,
        status_width,
    )
}

/// Dock frame with full per-entry window state powering the activity pills.
#[must_use]
pub fn dock_frame_with_state_status(
    states: &[DockEntryState],
    separator_after: Option<usize>,
    trash_separator_after: Option<usize>,
    icon: f32,
    edge: Edge,
    status_width: f32,
) -> DockFrame {
    let status_width = status_width.max(0.0);
    let count = states.len().min(MAX_SLOTS);
    let slot = icon + 2.0 * GAP;
    let vertical = edge.is_vertical();
    let main = count as f32 * slot + 2.0 * PAD + status_width;
    let cross = slot + 2.0 * PAD;
    let status = (status_width > 0.0).then(|| {
        let along = PAD + count as f32 * slot;
        if vertical {
            Rect {
                x: 0.0,
                y: along,
                w: cross,
                h: status_width,
            }
        } else {
            Rect {
                x: along,
                y: 0.0,
                w: status_width,
                h: cross,
            }
        }
    });
    let (width, height, bar) = if vertical {
        (
            cross,
            main,
            Rect {
                x: 0.0,
                y: 0.0,
                w: cross,
                h: main,
            },
        )
    } else {
        (
            main,
            cross,
            Rect {
                x: 0.0,
                y: 0.0,
                w: main,
                h: cross,
            },
        )
    };
    // Maps a bar-local (along, across) pair to surface coordinates for a rect of the given size.
    let map = |along: f32, across: f32, w: f32, h: f32| -> Rect {
        if vertical {
            Rect {
                x: bar.x + across,
                y: bar.y + along,
                w,
                h,
            }
        } else {
            Rect {
                x: bar.x + along,
                y: bar.y + across,
                w,
                h,
            }
        }
    };
    let mut slots = Vec::with_capacity(count);
    let mut icons = Vec::with_capacity(count);
    let mut pills = Vec::with_capacity(count);
    let mut labels = Vec::with_capacity(count);
    // Invariants across slots: the label row and both centred insets depend only on the bar.
    let label_y = if edge == Edge::Bottom {
        bar.y - LABEL_GAP - LABEL_H
    } else {
        bar.y + bar.h + LABEL_GAP
    };
    let label_inset = slot / 2.0 - LABEL_W / 2.0;
    for (i, state) in states.iter().take(count).enumerate() {
        let along = PAD + i as f32 * slot;
        let s = map(along, PAD, slot, slot);
        slots.push(s);
        icons.push(Rect {
            x: s.x + GAP,
            y: s.y + GAP,
            w: icon,
            h: icon,
        });
        pills.push(pill_layout(s, icon, *state, vertical));
        labels.push(if vertical {
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            }
        } else {
            // Window-space rect: above the bar on bottom, below it on top (outside the window).
            Rect {
                x: s.x + label_inset,
                y: label_y,
                w: LABEL_W,
                h: LABEL_H,
            }
        });
    }
    let separators = [separator_after, trash_separator_after]
        .into_iter()
        .flatten()
        .filter(|after| *after + 1 < count)
        .map(|after| {
            let at = PAD + (after + 1) as f32 * slot - 0.5;
            if vertical {
                Rect {
                    x: bar.x + PAD + 4.0,
                    y: bar.y + at,
                    w: cross - 2.0 * (PAD + 4.0),
                    h: 1.0,
                }
            } else {
                Rect {
                    x: bar.x + at,
                    y: bar.y + PAD + 4.0,
                    w: 1.0,
                    h: cross - 2.0 * (PAD + 4.0),
                }
            }
        })
        .collect();
    DockFrame {
        width,
        height,
        bar,
        slots,
        icons,
        pills,
        labels,
        separators,
        status,
        edge,
    }
}

/// Underline pill rectangles inside one slot, sized from the icon edge so every dock scale keeps
/// the same visual weight. Not running draws nothing; focused is wider and accent; minimized is
/// dim; two or more windows draw a second pill beside the first.
fn pill_layout(slot: Rect, icon: f32, state: DockEntryState, vertical: bool) -> DockPills {
    let indicator = state.indicator();
    if indicator == DockIndicator::None {
        return DockPills::default();
    }
    let accent = indicator == DockIndicator::Focused;
    let dim = indicator == DockIndicator::Minimized;
    let thickness = (icon * 0.09).round().clamp(2.0, 6.0);
    let along_len = if vertical { slot.h } else { slot.w };
    let max_len = (along_len - 2.0).max(2.0);
    let short = (icon * 0.30).round().clamp(8.0, 28.0).min(max_len);
    let wide = (short * 1.9)
        .max(icon * 0.55)
        .clamp(short, 44.0)
        .min(max_len);
    let gap = (thickness * 0.75).max(2.0);
    let cross_inset = (icon * 0.04).clamp(1.0, 3.0);
    let make = |start: f32, len: f32| -> Rect {
        if vertical {
            Rect {
                x: slot.x + cross_inset,
                y: slot.y + start,
                w: thickness,
                h: len,
            }
        } else {
            Rect {
                x: slot.x + start,
                y: slot.y + slot.h - thickness - cross_inset,
                w: len,
                h: thickness,
            }
        }
    };
    if state.multiple() {
        let second = short;
        let first_max = (max_len - gap - second).max(short.min(max_len));
        let first = if accent { wide } else { short }.min(first_max);
        let total = first + gap + second;
        let start = (along_len - total).max(0.0) / 2.0;
        DockPills {
            primary: Some(make(start, first)),
            secondary: Some(make(start + first + gap, second)),
            accent,
            dim,
        }
    } else {
        let len = if accent { wide } else { short };
        let start = (along_len - len).max(0.0) / 2.0;
        DockPills {
            primary: Some(make(start, len)),
            secondary: None,
            accent,
            dim,
        }
    }
}

/// Rectangles of up to five status items inside `status`, in writing order: volume, network,
/// Bluetooth, battery, clock. `extents` are the item lengths along the bar (CSS px); zero hides
/// the item. The items span the bar's full cross axis, so a status button is as easy to hit as a
/// dock slot. Pure so the layout is testable without a document.
#[must_use]
pub fn status_item_rects(status: Rect, extents: [f32; 5], vertical: bool) -> [Option<Rect>; 5] {
    let mut along = 0.0;
    extents.map(|extent| {
        if extent <= 0.0 {
            return None;
        }
        let rect = if vertical {
            Rect {
                x: status.x,
                y: status.y + along,
                w: status.w,
                h: extent,
            }
        } else {
            Rect {
                x: status.x + along,
                y: status.y,
                w: extent,
                h: status.h,
            }
        };
        along += extent;
        Some(rect)
    })
}

/// Device-px placement of a dock surface on `output` (device px). `inset` is
/// the reserved strip on the dock's edge (for example the taskbar height when
/// both sit on the same edge). Centred along the edge, floating `DOCK_MARGIN`
/// away from the screen edge.
#[must_use]
pub fn place(
    frame: &DockFrame,
    output: (i32, i32, i32, i32),
    scale: f32,
    inset: i32,
) -> (i32, i32, u32, u32) {
    let w = (frame.width * scale).round() as i32;
    let h = (frame.height * scale).round() as i32;
    let margin = device_px(DOCK_MARGIN, scale);
    let (ox, oy, ow, oh) = output;
    let (x, y) = match frame.edge {
        Edge::Bottom => (ox + (ow - w) / 2, oy + oh - h - inset - margin),
        Edge::Top => (ox + (ow - w) / 2, oy + inset + margin),
        Edge::Left => (ox + inset + margin, oy + (oh - h) / 2),
        Edge::Right => (ox + ow - w - inset - margin, oy + (oh - h) / 2),
    };
    // A bar larger than its output is pulled back onto it, so no dock window maps partly
    // off-screen (`slot_capacity` keeps well-sized bars inside, this is the backstop).
    let x = fit_within(x, ox, ow, w);
    let y = fit_within(y, oy, oh, h);
    (x, y, w.max(1) as u32, h.max(1) as u32)
}

/// `start` moved so a span of `size` lies inside `[origin, origin + length)`. A span wider than
/// `length` stays at `origin`.
fn fit_within(start: i32, origin: i32, length: i32, size: i32) -> i32 {
    let last = (origin + length - size).max(origin);
    start.clamp(origin, last)
}

fn device_px(css: f32, scale: f32) -> i32 {
    (css * scale).round() as i32
}

/// Device-pixel raster edge for one laid-out CSS icon rect, matching the renderer's
/// edge snapping (`round(far) - round(origin)` in device space, at least one pixel).
/// The raster is square: when the two snapped axes differ by rounding (possible with
/// fractional scale and a fractional origin), use the larger edge so paint never has to
/// upscale a smaller bitmap (which blurs instead of sharpening).
#[must_use]
pub fn snapped_icon_edge(rect: Rect, scale: f32) -> u32 {
    let snap = |origin: f32, extent: f32| {
        let start = (origin * scale).round();
        let end = ((origin + extent) * scale).round();
        (end - start).max(1.0) as u32
    };
    snap(rect.x, rect.w).max(snap(rect.y, rect.h))
}

/// Device-px distance from `placed` to the point where it sits wholly past its screen edge on
/// `output`. The taskbar inset is part of the distance, so a hidden dock clears the taskbar too.
#[must_use]
pub fn slide_extent(placed: (i32, i32, u32, u32), edge: Edge, output: (i32, i32, i32, i32)) -> i32 {
    let (x, y, w, h) = placed;
    let (ox, oy, ow, oh) = output;
    match edge {
        Edge::Bottom => oy + oh - y,
        Edge::Top => y + h as i32 - oy,
        Edge::Left => x + w as i32 - ox,
        Edge::Right => ox + ow - x,
    }
}

/// `placed` moved `offset` device px toward its screen edge. Offset 0 is shown; the full
/// `slide_extent` is hidden.
#[must_use]
pub fn slide_rect(placed: (i32, i32, u32, u32), edge: Edge, offset: i32) -> (i32, i32, u32, u32) {
    let (x, y, w, h) = placed;
    match edge {
        Edge::Bottom => (x, y + offset, w, h),
        Edge::Top => (x, y - offset, w, h),
        Edge::Left => (x - offset, y, w, h),
        Edge::Right => (x + offset, y, w, h),
    }
}

/// The resting dock and its outer margin form the reveal target. When a taskbar shares
/// the edge, the target stops at the taskbar instead of covering its input region.
#[must_use]
pub fn reveal_rect(
    placed: (i32, i32, u32, u32),
    output: (i32, i32, i32, i32),
    edge: Edge,
    scale: f32,
) -> (i32, i32, u32, u32) {
    let (x, y, w, h) = placed;
    let (ox, oy, ow, oh) = output;
    let margin = device_px(DOCK_MARGIN, scale).max(0);
    match edge {
        Edge::Bottom => {
            let extra = (oy + oh - (y + h as i32)).clamp(0, margin);
            (x, y, w, h + extra as u32)
        }
        Edge::Top => {
            let extra = (y - oy).clamp(0, margin);
            (x, y - extra, w, h + extra as u32)
        }
        Edge::Left => {
            let extra = (x - ox).clamp(0, margin);
            (x - extra, y, w + extra as u32, h)
        }
        Edge::Right => {
            let extra = (ox + ow - (x + w as i32)).clamp(0, margin);
            (x, y, w + extra as u32, h)
        }
    }
}

fn rect_to_css(rect: Rect) -> (f32, f32, f32, f32) {
    (rect.x, rect.y, rect.w, rect.h)
}

/// Stable document node ids for the fixed dock slot count, built once. A
/// projection then borrows `&'static str` instead of allocating strings per slot.
pub(crate) struct DockNodeIds {
    slot: [String; MAX_SLOTS],
    pub(crate) icon: [String; MAX_SLOTS],
    pill: [String; MAX_SLOTS],
    pill_accent: [String; MAX_SLOTS],
    pill_second: [String; MAX_SLOTS],
    pill_second_accent: [String; MAX_SLOTS],
}

pub(crate) fn dock_node_ids() -> &'static DockNodeIds {
    static IDS: std::sync::OnceLock<DockNodeIds> = std::sync::OnceLock::new();
    IDS.get_or_init(|| DockNodeIds {
        slot: std::array::from_fn(|i| format!("dock-slot-{}", i + 1)),
        icon: std::array::from_fn(|i| format!("dock-slot-{}-icon", i + 1)),
        pill: std::array::from_fn(|i| format!("dock-slot-{}-dot", i + 1)),
        pill_accent: std::array::from_fn(|i| format!("dock-slot-{}-dot-accent", i + 1)),
        pill_second: std::array::from_fn(|i| format!("dock-slot-{}-dot-2", i + 1)),
        pill_second_accent: std::array::from_fn(|i| format!("dock-slot-{}-dot-2-accent", i + 1)),
    })
}

/// Cached `dock-slot-N-icon` id for a 0-based slot index, or `None` past `MAX_SLOTS`.
/// Public because the shell binary (`app/dock.rs`) is a separate crate from this library.
#[must_use]
pub fn icon_node_id(index: usize) -> Option<&'static str> {
    dock_node_ids().icon.get(index).map(String::as_str)
}

/// Shows the `+N` overflow cell (`dock-overflow`) over the slot at `index`, the layout's
/// [`OVERFLOW_SLOT_ID`] entry, and hides that slot's app button. `None` hides the cell. Call after
/// [`project_dock`], which shows every slot.
pub fn project_overflow(
    document: &mut impl UiDocumentAccess,
    frame: &DockFrame,
    index: Option<usize>,
    hidden: usize,
) -> Result<(), String> {
    let Some((index, slot)) = index.and_then(|i| frame.slots.get(i).map(|slot| (i, *slot))) else {
        return document.visible("dock-overflow", false);
    };
    document.visible(dock_node_ids().slot[index].as_str(), false)?;
    let (x, y, w, h) = rect_to_css(slot);
    document.position("dock-overflow", x, y)?;
    document.size("dock-overflow", w, h)?;
    document.text_ref("dock-overflow-label", &format!("+{hidden}"))?;
    document.visible("dock-overflow", true)
}

/// Shows one pill variant (normal or accent) at `rect`, hiding the other, with the minimized
/// dim applied through node opacity.
fn project_pill(
    document: &mut impl UiDocumentAccess,
    slot: Rect,
    normal_id: &str,
    accent_id: &str,
    pill: Option<Rect>,
    accent: bool,
    dim: bool,
) -> Result<(), String> {
    let Some(rect) = pill else {
        document.visible(normal_id, false)?;
        return document.visible(accent_id, false);
    };
    let (show, hide) = if accent {
        (accent_id, normal_id)
    } else {
        (normal_id, accent_id)
    };
    document.visible(hide, false)?;
    document.visible(show, true)?;
    document.position(show, rect.x - slot.x, rect.y - slot.y)?;
    document.size(show, rect.w, rect.h)?;
    document.opacity(show, if dim { 0.45 } else { 1.0 })
}

/// Writes one frame into `dock.html`. Hover labels are separate popups (`sync_dock_label`).
pub fn project_dock(
    document: &mut impl UiDocumentAccess,
    frame: &DockFrame,
    squared: bool,
) -> Result<(), String> {
    let ids = dock_node_ids();
    let count = frame.slots.len().min(MAX_SLOTS);
    for i in 0..count {
        let slot = frame.slots[i];
        let slot_id = ids.slot[i].as_str();
        let icon_id = ids.icon[i].as_str();
        let (x, y, w, h) = rect_to_css(slot);
        document.visible(slot_id, true)?;
        document.position(slot_id, x, y)?;
        document.size(slot_id, w, h)?;
        // Icon and pills are children of the slot button, so their
        // positions are slot-local.
        let local = |r: Rect| (r.x - slot.x, r.y - slot.y, r.w, r.h);
        let (ix, iy, iw, ih) = local(frame.icons[i]);
        document.visible(icon_id, true)?;
        document.position(icon_id, ix, iy)?;
        document.size(icon_id, iw, ih)?;
        let pills = frame.pills[i];
        project_pill(
            document,
            slot,
            ids.pill[i].as_str(),
            ids.pill_accent[i].as_str(),
            pills.primary,
            pills.accent,
            pills.dim,
        )?;
        project_pill(
            document,
            slot,
            ids.pill_second[i].as_str(),
            ids.pill_second_accent[i].as_str(),
            pills.secondary,
            pills.accent,
            pills.dim,
        )?;
    }
    // Hide the unused slot buttons only: effective visibility walks ancestors, so hiding the
    // slot hides its icon and dot with two fewer document writes per empty slot.
    for slot in &ids.slot[count..MAX_SLOTS] {
        document.visible(slot.as_str(), false)?;
    }
    let (bx, by, bw, bh) = rect_to_css(frame.bar);
    document.position("dock-bar", bx, by)?;
    document.size("dock-bar", bw, bh)?;
    let radius = dock_bar_radius(frame.bar.w, frame.bar.h, squared);
    document.corner_radius("dock-bar", radius)?;
    for (id, sep) in [
        ("dock-separator", frame.separators.first()),
        ("dock-separator-2", frame.separators.get(1)),
    ] {
        match sep {
            Some(sep) => {
                let (x, y, w, h) = rect_to_css(*sep);
                document.visible(id, true)?;
                document.position(id, x, y)?;
                document.size(id, w, h)?;
            }
            None => document.visible(id, false)?,
        }
    }
    // The status items are projected separately when the dock bar has a status strip. Without
    // one (the taskbar owns them) the dock document must not keep a stale status from before a
    // taskbar toggle.
    if frame.status.is_none() {
        for id in [
            "tray-volume",
            "tray-network",
            "tray-bluetooth",
            "tray-battery",
            "clock-button",
        ] {
            document.visible(id, false)?;
        }
    }
    Ok(())
}

/// Window corner radius (device px) of the stadium pill: half the bar thickness.
#[must_use]
pub fn pill_corner_radius(bar_css: f32, scale: f32) -> u32 {
    (bar_css * scale / 2.0).round() as u32
}

/// CSS radius (px) of the `dock-bar` pill, the layout twin of [`dock_corner_radius`].
#[must_use]
pub fn dock_bar_radius(bar_w: f32, bar_h: f32, squared: bool) -> f32 {
    if squared {
        0.0
    } else {
        bar_w.min(bar_h) / 2.0
    }
}

/// Window corner radius (device px) of the dock: `dock.cornerStyle=squared` is zero, otherwise the pill.
#[must_use]
pub fn dock_corner_radius(bar_css: f32, scale: f32, squared: bool) -> u32 {
    if squared {
        0
    } else {
        pill_corner_radius(bar_css, scale)
    }
}

/// Bar thickness (window px) the dock reserves in the work area, or 0. Only `dock.reserveSpace`
/// on with `dock.autoHide` off reserves; an auto-hidden or unreserved dock reserves nothing.
#[must_use]
pub fn reserve_thickness(reserve_space: bool, auto_hide: bool, bar_css: f32, scale: f32) -> u32 {
    if reserve_space && !auto_hide {
        ((bar_css + DOCK_MARGIN) * scale).round() as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod status_layout_tests;

/// Visible label for one right-click menu item.
#[must_use]
pub fn menu_label(action: DockMenuAction) -> &'static str {
    match action {
        DockMenuAction::KeepInDock => "Keep in dock",
        DockMenuAction::RemoveFromDock => "Remove from dock",
        DockMenuAction::Open => "Open",
        DockMenuAction::CloseWindows => "Close windows",
    }
}

#[cfg(test)]
mod menu_label_tests;

#[cfg(test)]
mod preview_layout_tests;
