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
/// Thickness of the reveal strip left on the edge while the dock is hidden, in CSS px.
pub const REVEAL_PX: f32 = 3.0;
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

/// Thin strip on `edge` of `output` spanning the dock's shown extent. It is the only
/// pointer target while the dock is unmapped.
#[must_use]
pub fn reveal_rect(
    placed: (i32, i32, u32, u32),
    output: (i32, i32, i32, i32),
    edge: Edge,
    scale: f32,
) -> (i32, i32, u32, u32) {
    let (x, y, w, h) = placed;
    let (ox, oy, ow, oh) = output;
    let px = device_px(REVEAL_PX, scale).max(1);
    match edge {
        Edge::Bottom => (x, oy + oh - px, w, px as u32),
        Edge::Top => (x, oy, w, px as u32),
        Edge::Left => (ox, y, px as u32, h),
        Edge::Right => (ox + ow - px, y, px as u32, h),
    }
}

fn rect_to_css(rect: Rect) -> (f32, f32, f32, f32) {
    (rect.x, rect.y, rect.w, rect.h)
}

/// Inner highlight of the pill: a 1 px line just inside the bar's top edge (its left edge when the
/// bar is vertical), inset by the rounded ends so it follows the curve.
fn highlight_css(bar: Rect) -> (f32, f32, f32, f32) {
    let radius = bar.w.min(bar.h) / 2.0;
    if bar.w >= bar.h {
        (
            bar.x + radius,
            bar.y + 1.0,
            (bar.w - 2.0 * radius).max(0.0),
            1.0,
        )
    } else {
        (
            bar.x + 1.0,
            bar.y + radius,
            1.0,
            (bar.h - 2.0 * radius).max(0.0),
        )
    }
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
    let (hx, hy, hw, hh) = highlight_css(frame.bar);
    document.position("dock-highlight", hx, hy)?;
    document.size("dock-highlight", hw, hh)?;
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
mod tests {
    use super::*;
    use flamewm_api::{DesktopAppId, OutputId, Rect, WindowRef, WorkspaceRef};

    fn click_window(id: u64, app: &str, state: WindowState, focused: bool) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::new(app),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state,
            sticky: false,
            focused,
            workspace: WorkspaceRef::new(0, 1),
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }
    }

    #[test]
    fn dock_click_minimizes_the_focused_window_then_restores_it() {
        let focused = click_window(1, "app", WindowState::Normal, true);
        let windows = [focused.clone()];
        let request = click_request("app", &windows, Some(focused.reference));
        let expected = ControlRequest::MinimizeWindow(WindowRef::new(1, 1));
        assert_eq!(request, expected);
        // Second click: the window is minimised, so nothing held focus at press.
        let mut minimized = focused;
        minimized.state = WindowState::Minimized;
        minimized.focused = false;
        let request = click_request("app", &[minimized], None);
        let expected = ControlRequest::RestoreWindow(WindowRef::new(1, 1));
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_minimizes_the_press_time_window_of_a_multi_window_app() {
        // The press focused window 2; by release the shell reports window 1 focused.
        let windows = [
            click_window(1, "app", WindowState::Normal, true),
            click_window(2, "app", WindowState::Normal, false),
        ];
        let request = click_request("app", &windows, Some(WindowRef::new(2, 1)));
        let expected = ControlRequest::MinimizeWindow(WindowRef::new(2, 1));
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_without_press_focus_never_minimizes_a_focused_window() {
        // Focus that appeared between press and release is not a minimise request.
        let windows = [click_window(1, "app", WindowState::Normal, true)];
        let request = click_request("app", &windows, None);
        let expected = ControlRequest::ActivateWindow(WindowRef::new(1, 1));
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_restores_a_minimized_window_before_activating_a_visible_one() {
        let windows = [
            click_window(1, "app", WindowState::Normal, false),
            click_window(2, "app", WindowState::Minimized, false),
        ];
        let request = click_request("app", &windows, None);
        let expected = ControlRequest::RestoreWindow(WindowRef::new(2, 1));
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_activates_an_unfocused_visible_window() {
        let windows = [click_window(1, "app", WindowState::Normal, false)];
        let request = click_request("app", &windows, None);
        let expected = ControlRequest::ActivateWindow(WindowRef::new(1, 1));
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_launches_when_no_window_matches() {
        let windows = [click_window(1, "other", WindowState::Normal, true)];
        let request = click_request("app", &windows, Some(WindowRef::new(1, 1)));
        let expected = ControlRequest::LaunchApplication {
            app: DesktopAppId::new("app"),
            options: ApplicationLaunchOptions::default(),
        };
        assert_eq!(request, expected);
    }

    #[test]
    fn dock_click_matches_desktop_id_aliases_and_launches_hidden_windows() {
        let windows = [click_window(
            1,
            "Firefox.desktop",
            WindowState::Normal,
            false,
        )];
        assert_eq!(
            click_request("firefox", &windows, None),
            ControlRequest::ActivateWindow(WindowRef::new(1, 1))
        );
        let hidden = click_window(2, "app", WindowState::Hidden, false);
        assert_eq!(
            click_request("app", &[hidden], None),
            ControlRequest::LaunchApplication {
                app: DesktopAppId::new("app"),
                options: ApplicationLaunchOptions::default(),
            }
        );
    }

    #[test]
    fn dock_click_never_merges_ambiguous_reverse_dns_aliases() {
        let windows = [
            click_window(1, "org.a.foo.desktop", WindowState::Normal, false),
            click_window(2, "org.b.foo.desktop", WindowState::Normal, false),
        ];
        assert_eq!(
            click_request("foo", &windows, None),
            ControlRequest::LaunchApplication {
                app: DesktopAppId::new("foo"),
                options: ApplicationLaunchOptions::default(),
            }
        );
    }

    #[test]
    fn dock_defaults_are_32_px_without_auto_hide_and_rounded() {
        let defaults = dock_settings(None);
        assert_eq!(defaults.icon_size, 32.0);
        assert!(!defaults.auto_hide);
        assert!(!defaults.squared_corners);
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot.values.insert(
            "dock.cornerStyle".into(),
            SettingValue::Text("squared".into()),
        );
        let squared = dock_settings(Some(&snapshot));
        assert!(squared.squared_corners);
        assert!(!squared.auto_hide, "a missing dock.autoHide is off");
        assert_eq!(squared.icon_size, 32.0);
    }

    fn with_dock(pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(1);
        for (key, value) in pairs {
            snapshot.values.insert((*key).into(), value.clone());
        }
        snapshot
    }

    #[test]
    fn reserve_space_defaults_off_and_reads_the_switch() {
        assert!(!dock_settings(None).reserve_space);
        assert!(!dock_settings(Some(&with_dock(&[]))).reserve_space);
        let on = with_dock(&[("dock.reserveSpace", SettingValue::Boolean(true))]);
        assert!(dock_settings(Some(&on)).reserve_space);
    }

    #[test]
    fn only_unhidden_reserved_dock_reserves_its_bar_thickness() {
        // 32 px icon + 2*(6+3) padding/gap + 8 px margin at 1x = 58 px.
        assert_eq!(reserve_thickness(true, false, 50.0, 1.0), 58);
        assert_eq!(reserve_thickness(true, false, 50.0, 2.0), 116);
        assert_eq!(reserve_thickness(false, false, 50.0, 1.0), 0, "default off");
        assert_eq!(
            reserve_thickness(true, true, 50.0, 1.0),
            0,
            "auto-hide reserves nothing"
        );
        assert_eq!(reserve_thickness(false, true, 50.0, 1.0), 0);
    }

    #[test]
    fn squared_style_is_radius_zero_and_rounded_is_half_the_bar() {
        assert_eq!(dock_corner_radius(62.0, 1.0, true), 0);
        assert_eq!(dock_corner_radius(62.0, 2.0, true), 0);
        assert_eq!(dock_corner_radius(62.0, 1.0, false), 31);
        assert_eq!(dock_corner_radius(62.0, 2.0, false), 62);
        assert_eq!(
            dock_bar_radius(62.0, 62.0, true),
            0.0,
            "CSS radius follows the style"
        );
        assert_eq!(dock_bar_radius(62.0, 40.0, false), 20.0);
    }

    #[test]
    fn trash_slot_is_last_after_a_separator_and_follows_the_setting() {
        let mut settings = DockSettings {
            enabled: true,
            edge: Edge::Bottom,
            icon_size: 44.0,
            pinned: vec!["term".to_owned()],
            show_running: false,
            show_trash: true,
            hover_scale: false,
            auto_hide_covered: false,
            launch_bounce: false,
            auto_hide: false,
            squared_corners: false,
            reserve_space: false,
        };
        let layout = layout_for(&settings, &[], MAX_SLOTS);
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, ["term", TRASH_SLOT_ID]);
        assert_eq!(layout.separator_after, None);
        assert_eq!(layout.trash_separator_after, Some(0));
        assert!(!layout.entries[1].pinned && !layout.entries[1].running);
        settings.show_trash = false;
        assert_eq!(layout_for(&settings, &[], MAX_SLOTS).entries.len(), 1);
    }

    fn dock_settings_with_pins(pinned: Vec<String>, show_trash: bool) -> DockSettings {
        DockSettings {
            enabled: true,
            edge: Edge::Bottom,
            icon_size: 44.0,
            pinned,
            show_running: false,
            show_trash,
            hover_scale: false,
            auto_hide_covered: false,
            launch_bounce: false,
            auto_hide: false,
            squared_corners: false,
            reserve_space: false,
        }
    }

    #[test]
    fn full_dock_keeps_trash_as_the_last_slot() {
        // 23 pins (the UI limit) plus Trash fill all 24 slots.
        let pins: Vec<String> = (0..MAX_VISIBLE_PINS).map(|i| format!("app{i}")).collect();
        let layout = layout_for(&dock_settings_with_pins(pins, true), &[], MAX_SLOTS);
        assert_eq!(layout.entries.len(), MAX_SLOTS);
        assert_eq!(layout.entries.last().unwrap().app_id, TRASH_SLOT_ID);
        assert_eq!(layout.trash_separator_after, Some(MAX_SLOTS - 2));
    }

    #[test]
    fn cut_pins_are_kept_as_hidden_pins() {
        // Capacity 10 with Trash leaves 9 room: 8 pins, the `+N` cell, then Trash.
        let pins: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
        let layout = layout_for(&dock_settings_with_pins(pins.clone(), true), &[], 10);
        assert_eq!(layout.entries.len(), 10);
        assert_eq!(layout.hidden_pins, pins[8..]);
        assert_eq!(layout.overflow, 22);
    }

    #[test]
    fn overflowing_entries_end_in_a_count_cell_before_trash() {
        // 30 pins in a 24-slot dock with Trash: 22 pins, the `+N` cell, Trash. The cell counts the
        // 8 entries it replaces. (The loader keeps every stored pin up to `DOCK_PINNED_MAX`; this
        // checks the layout alone.)
        let stored: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
        let layout = layout_for(&dock_settings_with_pins(stored, true), &[], MAX_SLOTS);
        assert_eq!(layout.entries.len(), MAX_SLOTS);
        assert_eq!(layout.entries[MAX_SLOTS - 2].app_id, OVERFLOW_SLOT_ID);
        assert_eq!(
            layout.entries[MAX_SLOTS - 3].app_id,
            format!("app{}", MAX_SLOTS - 3)
        );
        assert_eq!(layout.entries.last().unwrap().app_id, TRASH_SLOT_ID);
        assert_eq!(layout.overflow, 30 - (MAX_SLOTS - 2));
        assert_eq!(layout.trash_separator_after, Some(MAX_SLOTS - 2));
        // Exactly the slots available, with Trash: no cell.
        let fits: Vec<String> = (0..MAX_SLOTS - 1).map(|i| format!("app{i}")).collect();
        let layout = layout_for(&dock_settings_with_pins(fits, true), &[], MAX_SLOTS);
        assert_eq!(layout.overflow, 0);
        assert!(layout.entries.iter().all(|e| e.app_id != OVERFLOW_SLOT_ID));
    }

    #[test]
    fn removing_a_visible_pin_keeps_the_pins_hidden_behind_the_count_cell() {
        // 30 stored pins in a 24-slot dock with Trash: 22 show, 8 wait behind the `+N` cell. The
        // menu and drag writes start from the stored list, so the hidden pins must survive.
        let stored: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
        let snapshot = with_dock(&[("dock.pinned", SettingValue::Text(stored.join(",")))]);
        let mut settings = dock_settings(Some(&snapshot));
        settings.show_trash = true;
        assert_eq!(settings.pinned, stored);
        assert_eq!(layout_for(&settings, &[], MAX_SLOTS).overflow, 8);
        let mut ids = settings.pinned;
        assert!(flamewm_shell_core::dock::unpin_app(&mut ids, "app3"));
        assert_eq!(ids.len(), 29);
        let after = layout_for(
            &DockSettings {
                pinned: ids.clone(),
                ..settings
            },
            &[],
            MAX_SLOTS,
        );
        // 29 pins: 22 visible and the `+7` cell, and the last stored pin is still kept.
        assert_eq!(after.overflow, 7);
        assert_eq!(after.entries[MAX_SLOTS - 2].app_id, OVERFLOW_SLOT_ID);
        assert_eq!(ids.last().map(String::as_str), Some("app29"));
    }

    #[test]
    fn layout_respects_a_smaller_capacity_and_drops_no_trash() {
        let pins = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        let layout = layout_for(&dock_settings_with_pins(pins.clone(), true), &[], 2);
        // One slot is left beside Trash, and it becomes the `+3` cell for the three pins.
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, [OVERFLOW_SLOT_ID, TRASH_SLOT_ID]);
        assert_eq!(layout.overflow, 3);
        assert_eq!(layout.trash_separator_after, Some(0));
        // Zero capacity fits nothing, so Trash is not forced in either.
        let none = layout_for(&dock_settings_with_pins(pins, true), &[], 0);
        assert_eq!(none.entries.len(), 0);
    }

    #[test]
    fn slot_capacity_fits_the_output_on_its_edge() {
        // 1920 px wide at 96 px icons: (1920 - 2*8 - 2*6) / (96 + 6) = 1892 / 102 = 18.5 -> 18.
        let bottom = slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 1.0, 96.0, 0.0);
        assert_eq!(bottom, 18);
        let frame = dock_frame(&vec![true; bottom], None, None, 96.0, Edge::Bottom);
        assert!(frame.width <= 1920.0 - 2.0 * DOCK_MARGIN);
        // Vertical docks fit against the output height instead.
        assert_eq!(
            slot_capacity((0, 0, 1920, 1080), Edge::Left, 1.0, 96.0, 0.0),
            10
        );
        // A status strip takes room from the same length.
        assert!(slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 1.0, 96.0, 400.0) < bottom);
        // Scale maps device px to CSS px: 2x scale halves the CSS length.
        assert_eq!(
            slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 2.0, 96.0, 0.0),
            9
        );
        assert_eq!(
            slot_capacity((0, 0, 100, 100), Edge::Bottom, 1.0, 96.0, 0.0),
            0
        );
        assert_eq!(
            slot_capacity((0, 0, 100_000, 100), Edge::Bottom, 1.0, 24.0, 0.0),
            MAX_SLOTS
        );
    }

    #[test]
    fn dock_bar_fits_its_output_after_capacity_fit() {
        // 24 slots at 96 px would be 2460 CSS px on a 1920 px output: the capacity cut keeps the
        // bar on screen, so the frame placed from it lies inside the output.
        let output = (0, 0, 1920, 1080);
        let count = slot_capacity(output, Edge::Bottom, 1.0, 96.0, 0.0);
        let frame = dock_frame(&vec![true; count], None, None, 96.0, Edge::Bottom);
        let (x, _, w, _) = place(&frame, output, 1.0, 0);
        assert!(
            x >= 0 && x + w as i32 <= 1920,
            "bar {x}..{} leaves the output",
            x + w as i32
        );
    }

    #[test]
    fn place_pulls_an_oversized_bar_back_onto_its_output() {
        // Backstop only: a bar wider than the output cannot fit, but its start stays on screen.
        let frame = dock_frame(&[true; MAX_SLOTS], None, None, 96.0, Edge::Bottom);
        let (x, _, _, _) = place(&frame, (0, 0, 1920, 1080), 1.0, 0);
        assert_eq!(x, 0);
    }

    #[test]
    fn window_is_exactly_the_bar_and_labels_sit_outside_it() {
        let frame = dock_frame(&[true, false], None, None, 44.0, Edge::Bottom);
        // slot = 44 + 2*3 = 50, main = 2*50 + 2*6 = 112, cross = 50 + 12 = 62.
        assert_eq!(frame.width, 112.0);
        assert_eq!(frame.height, 62.0);
        assert_eq!(frame.bar.y, 0.0);
        // Bottom label sits above the bar, outside the window, and clears the bar by the gap.
        let label = frame.labels[0];
        assert_eq!(label.y + label.h + LABEL_GAP, frame.bar.y);
        assert!(label.y < 0.0);
        let top = dock_frame(&[true], None, None, 44.0, Edge::Top);
        assert_eq!(top.labels[0].y, top.bar.y + top.bar.h + LABEL_GAP);
        assert_eq!(frame.slots[1].x, PAD + 50.0);
        assert!(frame.pills[0].primary.is_some() && frame.pills[1].primary.is_none());
    }

    #[test]
    fn vertical_bar_runs_down_the_edge_without_labels() {
        let frame = dock_frame(&[false, false, false], None, None, 44.0, Edge::Left);
        assert_eq!(frame.width, 62.0);
        assert_eq!(frame.height, 3.0 * 50.0 + 12.0);
        assert_eq!(frame.slots[2].y, PAD + 100.0);
        assert!(frame.labels.iter().all(|l| l.w == 0.0));
    }

    #[test]
    fn dock_css_takes_no_hardcoded_colour() {
        const CSS: &str = include_str!("../../../ui/shell/flamewm.css");
        for selector in [".dock-bar {", ".dock-highlight {"] {
            let start = CSS
                .find(selector)
                .unwrap_or_else(|| panic!("{selector} rule"));
            let rule = &CSS[start..start + CSS[start..].find('}').expect("rule end")];
            assert!(
                !rule.contains('#'),
                "{selector} must not hardcode colour: {rule}"
            );
            assert!(
                !rule.contains("var(--dock-"),
                "{selector} must use shared tokens: {rule}"
            );
        }
    }

    #[test]
    fn highlight_follows_the_pill_top_edge_inside_the_rim() {
        let horizontal = super::Rect {
            x: 100.0,
            y: 700.0,
            w: 300.0,
            h: 60.0,
        };
        // Top line, 1 px inside the rim, inset by the 30 px rounded ends.
        assert_eq!(highlight_css(horizontal), (130.0, 701.0, 240.0, 1.0));
        let vertical = super::Rect {
            x: 8.0,
            y: 100.0,
            w: 60.0,
            h: 300.0,
        };
        assert_eq!(highlight_css(vertical), (9.0, 130.0, 1.0, 240.0));
    }

    #[test]
    #[allow(clippy::assert_is_empty)]
    fn separator_sits_on_group_boundary_only() {
        let split = dock_frame(&[true, true, false], Some(1), None, 44.0, Edge::Bottom);
        let sep = split.separators.first().copied().expect("separator");
        assert!((sep.x - (PAD + 2.0 * 50.0 - 0.5)).abs() < 1e-3);
        assert!(dock_frame(&[true], None, None, 44.0, Edge::Bottom)
            .separators
            .is_empty());
        assert!(dock_frame(&[true], Some(0), None, 44.0, Edge::Bottom)
            .separators
            .is_empty());
    }

    #[test]
    fn group_and_trash_separators_are_both_drawn() {
        // Same steps as `layout_for`: merge the pinned and running groups, then append Trash.
        let mut layout =
            flamewm_shell_core::dock::merge_dock(&["term".to_owned()], &["mail".to_owned()], true);
        layout.trash_separator_after = layout.entries.len().checked_sub(1);
        layout.entries.push(DockEntry {
            app_id: TRASH_SLOT_ID.to_owned(),
            pinned: false,
            running: false,
        });
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, ["term", "mail", TRASH_SLOT_ID]);
        assert_eq!(layout.separator_after, Some(0));
        assert_eq!(layout.trash_separator_after, Some(1));
        let running: Vec<bool> = layout.entries.iter().map(|e| e.running).collect();
        let frame = dock_frame(
            &running,
            layout.separator_after,
            layout.trash_separator_after,
            44.0,
            Edge::Bottom,
        );
        assert_eq!(frame.separators.len(), 2);
        // Group boundary after slot 0, trash boundary after slot 1.
        assert!((frame.separators[0].x - (PAD + 50.0 - 0.5)).abs() < 1e-3);
        assert!((frame.separators[1].x - (PAD + 2.0 * 50.0 - 0.5)).abs() < 1e-3);
    }

    #[test]
    fn slot_count_is_capped() {
        let running = vec![false; MAX_SLOTS + 5];
        assert_eq!(
            dock_frame(&running, None, None, 44.0, Edge::Bottom)
                .slots
                .len(),
            MAX_SLOTS
        );
    }

    #[test]
    fn placement_floats_margin_from_its_edge() {
        let frame = dock_frame(&[true], None, None, 44.0, Edge::Bottom);
        let (x, y, w, h) = place(&frame, (0, 0, 1000, 800), 1.0, 44);
        assert_eq!((w, h), (62, 62));
        assert_eq!(x, (1000 - 62) / 2);
        assert_eq!(y, 800 - h as i32 - 44 - DOCK_MARGIN as i32);
        let vertical = dock_frame(&[true], None, None, 44.0, Edge::Right);
        let (vx, _, _, _) = place(&vertical, (0, 0, 1000, 800), 1.0, 0);
        assert_eq!(vx, 1000 - 62 - DOCK_MARGIN as i32);
        let top = dock_frame(&[true], None, None, 44.0, Edge::Top);
        assert_eq!(place(&top, (0, 0, 1000, 800), 1.0, 0).1, DOCK_MARGIN as i32);
        let left = dock_frame(&[true], None, None, 44.0, Edge::Left);
        assert_eq!(place(&left, (0, 0, 1000, 800), 2.0, 0).0, 16);
    }

    #[test]
    fn slide_moves_the_dock_fully_past_its_edge() {
        let output = (0, 0, 1000, 800);
        let placed = (100, 700, 500, 90);
        let extent = slide_extent(placed, Edge::Bottom, output);
        assert_eq!(extent, 100);
        // Fully hidden: the top edge sits exactly on the screen bottom (800).
        assert_eq!(slide_rect(placed, Edge::Bottom, extent).1, 800);
        assert_eq!(slide_rect(placed, Edge::Bottom, 0), placed);
        // Above a taskbar inset the hidden point is still the screen edge, not the bar edge.
        let inset = (100, 656, 500, 90);
        assert_eq!(slide_extent(inset, Edge::Bottom, output), 144);
        assert_eq!(slide_rect(inset, Edge::Bottom, 144).1, 800);
        let right = (900, 300, 62, 200);
        let right_extent = slide_extent(right, Edge::Right, output);
        assert_eq!(right_extent, 100);
        assert_eq!(slide_rect(right, Edge::Right, right_extent).0, 1000);
        let top = (100, 8, 500, 90);
        assert_eq!(
            slide_rect(top, Edge::Top, slide_extent(top, Edge::Top, output)).1,
            -90
        );
        assert_eq!(slide_rect(right, Edge::Left, 10).0, 890);
    }

    #[test]
    fn reveal_strip_hugs_the_edge_across_the_shown_extent() {
        let output = (0, 0, 1000, 800);
        assert_eq!(
            reveal_rect((100, 700, 500, 90), output, Edge::Bottom, 1.0),
            (100, 797, 500, 3)
        );
        assert_eq!(
            reveal_rect((0, 300, 62, 200), output, Edge::Left, 2.0),
            (0, 300, 6, 200)
        );
        assert_eq!(
            reveal_rect((938, 300, 62, 200), output, Edge::Right, 1.0),
            (997, 300, 3, 200)
        );
        assert_eq!(
            reveal_rect((100, 8, 500, 90), output, Edge::Top, 1.0),
            (100, 0, 500, 3)
        );
    }
}

#[cfg(test)]
mod status_layout_tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn status_strip_extends_the_bar_after_the_slots() {
        let app_only = dock_frame(&[true], None, None, 32.0, Edge::Bottom);
        let with_status = dock_frame_with_status(&[true], None, None, 32.0, Edge::Bottom, 100.0);
        assert_eq!(app_only.status, None);
        assert_eq!(with_status.status, Some(rect(44.0, 0.0, 100.0, 50.0)));
        assert_eq!(with_status.width, app_only.width + 100.0);
        assert_eq!(with_status.height, app_only.height);
        assert_eq!(with_status.bar.w, with_status.width);
    }

    #[test]
    fn a_vertical_status_strip_grows_the_bar_downward() {
        let frame = dock_frame_with_status(&[true], None, None, 32.0, Edge::Left, 100.0);
        assert_eq!(frame.width, 50.0);
        assert_eq!(frame.height, 150.0);
        assert_eq!(frame.status, Some(rect(0.0, 44.0, 50.0, 100.0)));
    }

    #[test]
    fn a_zero_width_strip_keeps_the_app_only_frame() {
        let plain = dock_frame(&[true, false], Some(0), None, 32.0, Edge::Right);
        let zero = dock_frame_with_status(&[true, false], Some(0), None, 32.0, Edge::Right, 0.0);
        assert_eq!(plain, zero);
        assert_eq!(zero.status, None);
    }

    #[test]
    fn status_items_stack_in_writing_order_without_gaps() {
        let status = rect(10.0, 2.0, 100.0, 40.0);
        let rects = status_item_rects(status, [30.0, 0.0, 30.0, 0.0, 40.0], false);
        assert_eq!(rects[0], Some(rect(10.0, 2.0, 30.0, 40.0)));
        assert_eq!(rects[1], None);
        assert_eq!(rects[2], Some(rect(40.0, 2.0, 30.0, 40.0)));
        assert_eq!(rects[3], None);
        assert_eq!(rects[4], Some(rect(70.0, 2.0, 40.0, 40.0)));
    }

    #[test]
    fn a_vertical_status_strip_stacks_items_down_the_bar() {
        let status = rect(0.0, 10.0, 40.0, 100.0);
        let rects = status_item_rects(status, [30.0, 0.0, 30.0, 0.0, 40.0], true);
        assert_eq!(rects[0], Some(rect(0.0, 10.0, 40.0, 30.0)));
        assert_eq!(rects[1], None);
        assert_eq!(rects[2], Some(rect(0.0, 40.0, 40.0, 30.0)));
        assert_eq!(rects[3], None);
        assert_eq!(rects[4], Some(rect(0.0, 70.0, 40.0, 40.0)));
    }

    #[test]
    fn snapped_icon_edge_matches_the_device_snapped_rect_at_fractional_scales() {
        let icon = rect(12.0, 12.0, 32.0, 32.0);
        assert_eq!(snapped_icon_edge(icon, 1.0), 32);
        assert_eq!(snapped_icon_edge(icon, 1.05), 33);
        assert_eq!(snapped_icon_edge(icon, 1.25), 40);
        // The origin's fractional part decides the rounded edge; both axes share
        // the larger snapped extent so a square raster is never upscaled.
        let offset = rect(12.4, 12.0, 32.0, 32.0);
        assert_eq!(snapped_icon_edge(offset, 1.05), 34);
        let tiny = rect(0.0, 0.0, 0.1, 0.1);
        assert_eq!(snapped_icon_edge(tiny, 1.0), 1);
    }

    #[test]
    fn no_enabled_status_item_leaves_the_dock_without_a_strip() {
        let items = crate::projection::TaskbarItems {
            volume: false,
            network: false,
            bluetooth: false,
            battery: false,
            clock: false,
            ..crate::projection::TaskbarItems::default()
        };
        let system = flamewm_api::system::SystemSnapshot::default();
        let width = crate::projection::dock_status_width(&system, items);
        assert_eq!(width, 0.0);
    }
}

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
mod menu_label_tests {
    use super::*;

    #[test]
    fn menu_labels_are_distinct_and_non_empty() {
        let labels = [
            menu_label(DockMenuAction::KeepInDock),
            menu_label(DockMenuAction::RemoveFromDock),
            menu_label(DockMenuAction::Open),
            menu_label(DockMenuAction::CloseWindows),
        ];
        for (i, label) in labels.iter().enumerate() {
            assert_ne!(label.len(), 0);
            assert!(!labels[..i].contains(label), "duplicate label {label}");
        }
    }

    #[test]
    fn pill_corner_radius_is_half_bar_in_device_px() {
        assert_eq!(pill_corner_radius(62.0, 1.0), 31);
        assert_eq!(pill_corner_radius(62.0, 2.0), 62);
        assert_eq!(pill_corner_radius(0.0, 1.0), 0);
    }
}

#[cfg(test)]
mod preview_layout_tests {
    use super::*;

    fn state(windows: usize, focused: bool, minimized: bool) -> DockEntryState {
        DockEntryState {
            windows,
            focused,
            minimized,
        }
    }

    #[test]
    fn pill_geometry_distinguishes_running_focused_minimized_and_multiple() {
        let running = dock_frame_with_state_status(
            &[state(1, false, false)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        let running_pill = running.pills[0];
        let running_len = running_pill.primary.expect("running pill").w;
        assert!(!running_pill.accent && !running_pill.dim);
        assert!(running_pill.secondary.is_none());

        let focused = dock_frame_with_state_status(
            &[state(1, true, false)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        let focused_pill = focused.pills[0];
        assert!(focused_pill.accent);
        assert!(focused_pill.primary.expect("focused pill").w > running_len);

        let minimized = dock_frame_with_state_status(
            &[state(1, false, true)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        assert!(minimized.pills[0].dim);

        let multiple = dock_frame_with_state_status(
            &[state(2, false, false)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        let both = multiple.pills[0];
        assert!(both.primary.is_some() && both.secondary.is_some());
        let (first, second) = (both.primary.unwrap(), both.secondary.unwrap());
        assert!(second.x > first.x + first.w, "two pills stay separated");

        let idle = dock_frame_with_state_status(
            &[state(0, false, false)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        assert!(idle.pills[0].primary.is_none());
    }

    #[test]
    fn vertical_dock_pills_and_preview_use_the_vertical_axis() {
        let frame = dock_frame_with_state_status(
            &[state(1, false, false)],
            None,
            None,
            32.0,
            Edge::Left,
            0.0,
        );
        let pill = frame.pills[0].primary.expect("vertical pill");
        assert!(pill.h > pill.w);
        let placed = place(&frame, (0, 0, 1000, 800), 1.0, 0);
        let (x, _y, w, h) = preview_popup_rect(&frame, placed, 0, 2, 1.0);
        assert!(
            x >= placed.0 + placed.2 as i32,
            "vertical preview opens inward"
        );
        assert!(w > 0 && h > 0);
    }

    #[test]
    fn bottom_dock_preview_opens_above_the_bar_and_grows_with_cards() {
        let frame = dock_frame_with_state_status(
            &[state(1, false, false)],
            None,
            None,
            32.0,
            Edge::Bottom,
            0.0,
        );
        let placed = place(&frame, (0, 0, 1000, 800), 1.0, 0);
        let (_, one_y, _, one_h) = preview_popup_rect(&frame, placed, 0, 1, 1.0);
        let (_, two_y, _, two_h) = preview_popup_rect(&frame, placed, 0, 2, 1.0);
        assert!(one_y + one_h as i32 <= placed.1);
        assert!(two_h > one_h && two_y < one_y);
    }
}
