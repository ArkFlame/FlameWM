//! Taskbar panel projection: task slots, pager, tray, element backgrounds and battery.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use super::TASK_LINE_IDLE;
use super::*;

const TASK_SLOT_COUNT: usize = 24;
/// Bar height in CSS px used when the panel snapshot carries no logical size.
/// Matches the `.taskbar` height in ui/shell/flamewm.css.
const TASKBAR_DEFAULT_HEIGHT: f32 = 44.0;
/// Logical edge of a taskbar task icon, before the output's shell scale.
const TASK_ICON_LOGICAL_PX: f32 = 25.0;
/// `.task-slot` width in CSS px (`ui/shell/flamewm.css`).
const TASK_SLOT_WIDTH: f32 = 42.0;
/// Fixed chrome beside the task cells, in CSS px: start capsule (44), workspace pager (51) and clock
/// (74). The tray width is added per projection from the visible tray buttons (`tray_button_budget`).
const TASK_CHROME_RESERVED_PX: f32 = 44.0 + 51.0 + 74.0;
/// Tray budget used until the first element pass records the real count: the six-button reserve
/// the task capacity used before the tray was counted.
const TASK_LEGACY_TRAY_BUTTONS: usize = 6;
/// Tray buttons the latest async geometry pass counted; the task-overflow menu reads it.
static TRAY_BUTTON_BUDGET: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(TASK_LEGACY_TRAY_BUTTONS);
/// Cells that can fit: every task slot plus the overflow cell.
const TASK_CELL_CAPACITY_MAX: usize = TASK_SLOT_COUNT + 1;
/// Effective `.underline` track width, heights and bottom inset in CSS px from
/// `ui/shell/flamewm.css` (the later same-specificity rule at line 288 wins: 24 px wide, 2 px above
/// the slot bottom, 3 px tall; a focused slot raises the height to 4 px). Heights of 3 and 4 px
/// give the 1.5 px and 2 px radii a visible rounded corner. The projection re-applies them scaled
/// and centered on the slot so the line cannot drift from the icon at another `taskbarHeight`.
const TASK_LINE_WIDTH: f32 = 24.0;
const TASK_LINE_HEIGHT: f32 = 3.0;
const TASK_LINE_FOCUSED_HEIGHT: f32 = 4.0;
const TASK_LINE_BOTTOM: f32 = 2.0;
/// Vertical taskbar line length along the edge (`.panel-vertical .underline` height).
const TASK_LINE_VERTICAL_LENGTH: f32 = 28.0;
/// `.tray-button` width in CSS px.
const TRAY_BUTTON_WIDTH: f32 = 30.0;
/// `.tray-button img` edge in CSS px.
const TRAY_ICON_LOGICAL_PX: f32 = 17.0;
/// `.clock` width in CSS px.
const CLOCK_WIDTH: f32 = 74.0;
/// Clock time and date font sizes in CSS px.
const CLOCK_TIME_FONT: f32 = 14.0;
const CLOCK_DATE_FONT: f32 = 10.0;
/// `.workspace-button` and `.tray-weather-temp` font sizes in CSS px.
const PAGER_CELL_FONT: f32 = 9.0;
const TRAY_WEATHER_FONT: f32 = 9.0;
/// Weather condition glyph edge in CSS px (`.tray-weather img`); smaller than the other tray
/// glyphs so the temperature pill fits below it inside the entry.
const TRAY_WEATHER_GLYPH_PX: f32 = 14.0;
/// Tray glyph nodes (the `img` children of tray buttons) that share `.tray-button img` sizing.
const TRAY_GLYPH_IDS: &[&str] = &[
    "tray-play-icon",
    "tray-pause-icon",
    "tray-volume-icon",
    "tray-volume-medium-icon",
    "tray-volume-low-icon",
    "tray-volume-muted-icon",
    "tray-wifi",
    "tray-bluetooth-icon",
    "tray-battery-caution",
    "tray-battery-caution-charging",
    "tray-battery-020",
    "tray-battery-020-charging",
    "tray-battery-030",
    "tray-battery-030-charging",
    "tray-battery-040",
    "tray-battery-040-charging",
    "tray-battery-050",
    "tray-battery-050-charging",
    "tray-battery-060",
    "tray-battery-060-charging",
    "tray-battery-070",
    "tray-battery-070-charging",
    "tray-battery-080",
    "tray-battery-080-charging",
    "tray-battery-090",
    "tray-battery-090-charging",
    "tray-battery-100",
    "tray-battery-100-charging",
];
/// Weather condition glyph nodes; sized by `TRAY_WEATHER_GLYPH_PX`, not `TRAY_ICON_LOGICAL_PX`.
const TRAY_WEATHER_GLYPH_IDS: &[&str] = &[
    "tray-weather-clear",
    "tray-weather-few-clouds",
    "tray-weather-fog",
    "tray-weather-none-available",
    "tray-weather-overcast",
    "tray-weather-showers",
    "tray-weather-showers-scattered",
    "tray-weather-snow",
    "tray-weather-storm",
];

/// Taskbar task icon raster edge in device pixels. The icon node is laid out
/// in logical px and scaled by the panel's UI scale, so requesting only 25 px
/// upscales it blurrily on `HiDPI` outputs; requesting the scaled edge matches
/// how desktop entries request icons.
#[must_use]
pub fn task_icon_px(output: Option<&flamewm_api::display::OutputSnapshot>) -> u32 {
    let scale = crate::runtime::panel_ui_scale(crate::runtime::output_x_scale_percent(output));
    (TASK_ICON_LOGICAL_PX * scale).round() as u32
}

/// Output device-scale bits for the tray retained key: the scale stage of
/// [`task_icon_px`], i.e. `runtime::panel_ui_scale` of the output's
/// `shell_scale_percent`. `None` (no output in view) is 100%, identical to
/// the legacy `1.0f32.to_bits()` the no-output entry point passes.
#[must_use]
fn tray_device_scale_bits(output: Option<&flamewm_api::display::OutputSnapshot>) -> u32 {
    crate::runtime::panel_ui_scale(crate::runtime::output_x_scale_percent(output)).to_bits()
}

/// Effective shell-scale percent for `scale_percent`, derived from
/// [`crate::runtime::panel_ui_scale`] so the 100..=200% in 5% steps guard
/// (malformed values fall back to 100%) has this one owner in projection
/// code. The float round-trip is exact for every input: `panel_ui_scale`
/// yields `percent / 100.0` for an integer percent in 100..=200 or exactly
/// `1.0` otherwise, and the correctly-rounded divide and multiply each err
/// by under 2^-24 relative (at most ~1.2e-5 absolute at 200), far below the
/// 0.5 needed for [`f32::round`] to restore the integer percent.
#[must_use]
fn effective_scale_percent(scale_percent: u16) -> u16 {
    (crate::runtime::panel_ui_scale(scale_percent) * 100.0).round() as u16
}

/// Packs a UI colour into the ARGB word shared by the projection statics.
fn pack_argb(color: UiColor) -> u32 {
    (u32::from(color.a) << 24)
        | (u32::from(color.r) << 16)
        | (u32::from(color.g) << 8)
        | u32::from(color.b)
}

/// Unpacks one ARGB word written by [`pack_argb`].
fn unpack_argb(packed: u32) -> UiColor {
    UiColor {
        a: (packed >> 24) as u8,
        r: (packed >> 16) as u8,
        g: (packed >> 8) as u8,
        b: packed as u8,
    }
}

/// Maps the panel's logical (settings) height to the CSS height of the bar.
/// A zero logical size falls back to the stylesheet default so 100% output
/// stays identical to the 44px layout.
/// Accent used for the focused task underline (ARGB), fed by the settings projection so the
/// underline follows `accent`/`accentOpacity` instead of a fixed colour.
static TASK_ACCENT_ARGB: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0xFF7F_878E);

/// Records the accent colour the focused task underline uses from the next task projection on.
pub fn set_task_accent(color: UiColor) {
    TASK_ACCENT_ARGB.store(pack_argb(color), std::sync::atomic::Ordering::Relaxed);
}

/// Status-line tint for a task whose window missed its ping: the existing `--c-ef4048` fixed tone
/// (`flamewm_skin::shell_tones::FIXED_TONES`), not a new colour. Pinned by a test.
pub(crate) const TASK_NOT_RESPONDING: UiColor = UiColor {
    r: 0xef,
    g: 0x40,
    b: 0x48,
    a: 0xff,
};

/// Status-line tint for a task whose window asked for attention: the existing `--c-f39c12` amber
/// (`flamewm_skin::shell_tones::FIXED_TONES`, already the `swatch-amber` token). Pinned by a test.
pub(crate) const TASK_ATTENTION: UiColor = UiColor {
    r: 0xf3,
    g: 0x9c,
    b: 0x12,
    a: 0xff,
};

pub(crate) fn task_accent() -> UiColor {
    unpack_argb(TASK_ACCENT_ARGB.load(std::sync::atomic::Ordering::Relaxed))
}

/// Surface fill each separate-mode element capsule paints, fed by the settings projection.
/// Default matches `ProductSettings::default()`: surfaceColor `#333333` at 65% opacity.
static TASKBAR_SURFACE_ARGB: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0xA533_3333);

/// Records the surface fill used by the separate-taskbar capsules.
pub fn set_taskbar_surface(color: UiColor) {
    TASKBAR_SURFACE_ARGB.store(pack_argb(color), std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn taskbar_surface() -> UiColor {
    unpack_argb(TASKBAR_SURFACE_ARGB.load(std::sync::atomic::Ordering::Relaxed))
}

/// Shared inner contour applied to the separate-panel capsules.
/// The panel settings projection supplies the same token as popup and frame borders.
static TASKBAR_BORDER_ARGB: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0x3fff_ffff);

pub(crate) fn set_taskbar_border(color: UiColor) {
    TASKBAR_BORDER_ARGB.store(pack_argb(color), std::sync::atomic::Ordering::Relaxed);
}

/// Current separate-capsule contour colour; part of the panel geometry key so a border change
/// invalidates the retained geometry pass.
pub(crate) fn taskbar_border() -> UiColor {
    unpack_argb(TASKBAR_BORDER_ARGB.load(std::sync::atomic::Ordering::Relaxed))
}

/// Serializes every test that writes the process-wide panel colours above (`TASKBAR_SURFACE_ARGB`,
/// `TASKBAR_BORDER_ARGB`, `TASK_ACCENT_ARGB`). A settings `project(.., Panel)` writes them and
/// reads the surface back in the same call, so an unlocked test running in between leaks its
/// fill into the reader (observed: alpha 191 where 20 was expected).
#[cfg(test)]
pub(crate) fn panel_globals_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Same 8px rounding the taskbar elements use on hover (`ui/shell/flamewm.css`), so a
/// separate-mode capsule and its hover highlight share one shape.
const ELEMENT_RADIUS: f32 = 8.0;
const TRANSPARENT_FILL: UiColor = UiColor {
    r: 0,
    g: 0,
    b: 0,
    a: 0,
};

/// Separate mode: every element paints its own rounded capsule and the bar root paints none,
/// so the raw wallpaper shows between them. The blur is per node, never over the whole bar.
/// Unified mode clears the capsules and the root keeps the single surface fill.
pub(crate) fn project_element_backgrounds(
    document: &mut impl UiDocumentAccess,
    items: TaskbarItems,
    rendered_slots: usize,
    tray_visible: bool,
    clock_visible: bool,
) -> Result<(), String> {
    record_element_inputs(rendered_slots, tray_visible);
    let fill = if items.separate {
        taskbar_surface()
    } else {
        TRANSPARENT_FILL
    };
    let blur = items.separate.then_some(items.blur_percent);
    let stroke = taskbar_border();
    let contour = |shown: bool| {
        if items.separate && shown {
            stroke
        } else {
            TRANSPARENT_FILL
        }
    };
    // The capsules own the background; start/clock buttons keep their CSS hover on top.
    document.background("start-capsule", fill)?;
    document.visible("start-capsule", items.start_button)?;
    document.border("start-capsule", contour(true))?;
    document.corner_radius("start-capsule", ELEMENT_RADIUS)?;
    document.node_backdrop("start-capsule", blur)?;
    // A capsule with no icons inside is not painted at all.
    let capsule = |shown: bool| if shown { fill } else { TRANSPARENT_FILL };
    let capsule_blur = |shown: bool| (items.separate && shown).then_some(items.blur_percent);
    document.background("tray-group", capsule(tray_visible))?;
    document.border("tray-group", contour(tray_visible))?;
    document.corner_radius("tray-group", ELEMENT_RADIUS)?;
    document.node_backdrop("tray-group", capsule_blur(tray_visible))?;
    document.background("clock-capsule", capsule(clock_visible))?;
    document.border("clock-capsule", contour(clock_visible))?;
    document.corner_radius("clock-capsule", ELEMENT_RADIUS)?;
    document.node_backdrop("clock-capsule", capsule_blur(clock_visible))?;
    // The pager is a single capsule, just like Start, tasks, tray and clock.
    // Its existing individual workspace cells still own their active/hover fills.
    document.background("workspace-pager", capsule(items.workspaces))?;
    document.border("workspace-pager", contour(items.workspaces))?;
    document.corner_radius("workspace-pager", ELEMENT_RADIUS)?;
    document.node_backdrop("workspace-pager", capsule_blur(items.workspaces))?;
    let slots = if rendered_slots > 0 {
        fill
    } else {
        TRANSPARENT_FILL
    };
    document.background("task-slots", slots)?;
    document.border("task-slots", contour(rendered_slots > 0))?;
    document.corner_radius("task-slots", ELEMENT_RADIUS)?;
    document.node_backdrop(
        "task-slots",
        (items.separate && rendered_slots > 0).then_some(items.blur_percent),
    )?;
    Ok(())
}

/// Whether the grouped tray renders any icon; the settings path reuses the last state value.
pub(crate) fn tray_any_visible(
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
) -> bool {
    let status = crate::taskbar::status::views(system);
    let media = items.media
        && status.media.visible
        && matches!(
            system.media.playback,
            flamewm_api::system::PlaybackState::Playing
                | flamewm_api::system::PlaybackState::Paused
        );
    media
        || (status.audio.visible && items.volume)
        || (status.network.visible && items.network)
        || (crate::taskbar::status::bluetooth::tray_visible(&system.bluetooth) && items.bluetooth)
        || crate::taskbar::status::battery::tray_visible(
            &system.power,
            items.battery,
            items.battery_only_when_relevant,
        )
        // Weather is projected by its own provider; the setting is the only signal here.
        || items.weather
        || notification_tray_visible(items)
        || crate::tray_host::sni_shown()
}

/// Window buttons the last element projection rendered; a settings change reuses it so the
/// task-slots capsule is not cleared when only the surface colour/opacity changed.
static RENDERED_SLOTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TRAY_VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Stores the slot count and tray visibility of the latest element pass. Every pass that leaves
/// the capsules as they are (a retained geometry skip) must call this too, so the statics always
/// hold the values the last pass would have stored. Without the skip-side call a skipped pass
/// would leave another output's values behind.
pub(crate) fn record_element_inputs(rendered_slots: usize, tray_visible: bool) {
    RENDERED_SLOTS.store(rendered_slots, std::sync::atomic::Ordering::Relaxed);
    TRAY_VISIBLE.store(tray_visible, std::sync::atomic::Ordering::Relaxed);
}

/// Re-applies the element capsules from a settings snapshot without a panel state pass.
/// The slot count and tray visibility come from the latest element pass of any panel document
/// (process-wide, last writer wins), which matches the behaviour before geometry skipping.
pub fn reapply_element_backgrounds(
    document: &mut impl UiDocumentAccess,
    items: TaskbarItems,
) -> Result<(), String> {
    project_element_backgrounds(
        document,
        items,
        RENDERED_SLOTS.load(std::sync::atomic::Ordering::Relaxed),
        TRAY_VISIBLE.load(std::sync::atomic::Ordering::Relaxed),
        items.clock,
    )
}

/// Active pager cell fill: the live accent at the stylesheet's `--accent-soft` alpha.
pub(crate) fn pager_active_fill() -> UiColor {
    let accent = task_accent();
    UiColor {
        a: ((u16::from(flamewm_platform::chrome::ACCENT_SOFT_ALPHA) * u16::from(accent.a)) / 255)
            as u8,
        ..accent
    }
}

/// Inactive pager cell fill (matches the `.workspace-button` background): 50% black.
const PAGER_IDLE_FILL: UiColor = UiColor {
    r: 0,
    g: 0,
    b: 0,
    a: 128,
};

/// Composite the taskbar's subtle white hover overlay over the cell's own fill.
fn pager_hover_fill(fill: UiColor) -> UiColor {
    const OVERLAY_ALPHA: u32 = 21;
    let remaining = 255 - OVERLAY_ALPHA;
    let alpha = OVERLAY_ALPHA * 255 + u32::from(fill.a) * remaining;
    let channel = |value: u8| {
        ((u32::from(value) * u32::from(fill.a) * remaining + 255 * OVERLAY_ALPHA * 255 + alpha / 2)
            / alpha) as u8
    };
    UiColor {
        r: channel(fill.r),
        g: channel(fill.g),
        b: channel(fill.b),
        a: ((alpha + 127) / 255) as u8,
    }
}

/// Pager columns, box and cell visibility for `shown`; no labels or fills.
///
/// `workspace-column-j` is an absolutely positioned child of the pager, so
/// hidden columns consume no space and the visible ones keep the screen
/// positions of the box they replaced: column `j` (1-based) starts at
/// `cell_left(j - 1)` inside the pager content box.
fn project_pager_layout(
    document: &mut impl UiDocumentAccess,
    snapshot: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
    shown: &[bool],
    single_row: bool,
) -> Result<(), String> {
    let count = snapshot.map_or(0, |snapshot| snapshot.count);
    let columns = pager_columns(count);
    // One row: each column keeps its top cell and its bottom cell moves `columns` to the right,
    // which preserves the row-major workspace order without renumbering cell ids.
    let (rows_shown, column_top) = if single_row {
        (1.0, f32::midpoint(PAGER_CELL_HEIGHT, PAGER_CELL_GAP))
    } else {
        (2.0, 0.0)
    };
    document.size(
        "workspace-pager",
        scaled(pager_width(if single_row { count } else { columns })),
        taskbar_scale::node_height(taskbar_scale::factor()),
    )?;
    // One reused buffer for every column and cell id: the layout pass runs on each panel
    // projection and no longer allocates a `String` per node.
    let mut id = String::with_capacity(24);
    for column in 0..PAGER_COLUMNS {
        id.clear();
        let _ = write!(id, "workspace-column-{}", column + 1);
        if column < columns {
            document.position(&id, scaled(cell_left(column)), scaled(column_top))?;
            document.size(
                &id,
                scaled(PAGER_CELL_WIDTH),
                scaled(rows_shown * PAGER_CELL_HEIGHT + (rows_shown - 1.0) * PAGER_CELL_GAP),
            )?;
            document.visible(&id, true)?;
        } else {
            document.visible(&id, false)?;
        }
    }
    for cell in 1..=PAGER_CELLS {
        id.clear();
        let _ = write!(id, "workspace-{cell}");
        document.visible(&id, shown.get(cell).copied().unwrap_or(false))?;
        // Cells are numbered column by column: odd on top, even below.
        let (left, top) = match (cell % 2 == 0, single_row) {
            (false, _) => (0.0, 0.0),
            (true, false) => (0.0, PAGER_CELL_HEIGHT + PAGER_CELL_GAP),
            (true, true) => (cell_left(columns), 0.0),
        };
        document.position(&id, scaled(left), scaled(top))?;
    }
    Ok(())
}

/// The pager is decorative when fewer than two workspaces exist: the workspace
/// projection deliberately emits no cells in that case. Hide its entire node
/// (including its separate-taskbar capsule) instead of leaving an empty border.
/// Reused by the synchronous and asynchronous panel paths.
/// The focused window title (`taskbarShowWindowTitle`); hidden when off, on a vertical bar or when
/// no window is focused. The stylesheet ellipsizes it.
pub(crate) fn project_window_title(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    items: TaskbarItems,
    vertical: bool,
) -> Result<(), String> {
    let title = snapshot
        .windows
        .iter()
        .find(|window| window.focused)
        .map_or("", |window| window.title.as_str());
    let shown = items.window_title && !vertical && !title.is_empty();
    document.text_ref("window-title-label", if shown { title } else { "" })?;
    document.visible("window-title", shown)
}

pub(crate) fn workspace_pager_visible(
    items: TaskbarItems,
    snapshot: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
) -> bool {
    items.workspaces && snapshot.is_some_and(|workspaces| workspaces.count > 1)
}

/// Occupied pager cells for `snapshot`: derived from the workspace indices instead of building
/// every `WorkspaceView` (labels and names). Shared by the geometry-only and full pager passes.
fn pager_shown(
    snapshot: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
) -> [bool; PAGER_CELLS + 1] {
    let mut shown = [false; PAGER_CELLS + 1];
    if let Some(snapshot) = snapshot.filter(|snapshot| snapshot.count >= 2) {
        for index in 0..snapshot.count {
            if let Some(cell) = pager_cell(index, snapshot.count) {
                if let Some(slot) = shown.get_mut(cell) {
                    *slot = true;
                }
            }
        }
    }
    shown
}

/// Pager columns, box and cell visibility for the live snapshot; no labels or
/// fills (the `PanelsChanged` geometry pass uses this alone).
pub(crate) fn project_pager_visibility(
    document: &mut impl UiDocumentAccess,
    snapshot: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
    single_row: bool,
) -> Result<(), String> {
    project_pager_layout(document, snapshot, &pager_shown(snapshot), single_row)
}

/// Pager pass: columns, box, cell visibility, labels and fills.
///
/// Single owner of the pager document projection so the sync panel pass and
/// the async pager pass cannot show different topologies; both call here.
pub(crate) fn project_pager(
    document: &mut impl UiDocumentAccess,
    snapshot: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
    single_row: bool,
) -> Result<(), String> {
    // Cells derive directly from snapshot indices, as in
    // `project_pager_visibility`: building a `WorkspaceView` per workspace on
    // every pass allocated a label `String`, a name `String` (cloned, or a
    // fresh `vec![String::new(); count]`) and the views `Vec`, while this
    // pass only ever read the index-derived label (`index + 1`) and active state.
    project_pager_layout(document, snapshot, &pager_shown(snapshot), single_row)?;
    let Some(snapshot) = snapshot.filter(|snapshot| snapshot.count >= 2) else {
        return Ok(());
    };
    let mut cell_id = String::with_capacity(16);
    let mut label = String::with_capacity(2);
    for index in 0..snapshot.count {
        let Some(cell) = pager_cell(index, snapshot.count) else {
            continue;
        };
        cell_id.clear();
        let _ = write!(cell_id, "workspace-{cell}");
        document.size(
            &cell_id,
            scaled(PAGER_CELL_WIDTH),
            scaled(PAGER_CELL_HEIGHT),
        )?;
        document.font_size(&cell_id, scaled(PAGER_CELL_FONT))?;
        label.clear();
        let _ = write!(label, "{}", index + 1);
        document.text_ref(&cell_id, &label)?;
        let fill = if index == snapshot.active_index {
            pager_active_fill()
        } else {
            PAGER_IDLE_FILL
        };
        document.background(&cell_id, fill)?;
        document.hover_background(&cell_id, pager_hover_fill(fill))?;
    }
    Ok(())
}

#[must_use]
pub fn taskbar_css_height(logical_size: u16) -> f32 {
    if logical_size == 0 {
        TASKBAR_DEFAULT_HEIGHT
    } else {
        f32::from(logical_size)
    }
}

/// Panel width in CSS px. `geometry.width` is device pixels; the document
/// lays out in CSS px at `scale_percent`, so dividing by the scale keeps the
/// bar exactly one window wide. Unsupported scales fall back to 100%, as the
/// panel surface does when it applies its UI scale.
#[must_use]
pub fn taskbar_css_width(device_width: i32, scale_percent: u16) -> f32 {
    let percent = effective_scale_percent(scale_percent);
    device_width.max(0) as f32 * 100.0 / f32::from(percent)
}

/// Sizes the `taskbar` node to the panel's logical width and height so the
/// painted bar fills the panel window instead of leaving an undrawn band.
/// A device-pixel width here pushed the pager, tray and clock past the
/// layout viewport at 125% scale.
pub(crate) fn project_taskbar_height(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
) -> Result<(), String> {
    let logical_size = view.panel.map_or(0, |panel| panel.logical_size);
    taskbar_scale::set_factor(taskbar_scale::scale_for_height(logical_size));
    let Some(panel) = view.panel else {
        return Ok(());
    };
    let scale_percent = crate::runtime::output_x_scale_percent(view.output);
    let (width, height) = taskbar_css_size(panel, scale_percent);
    document.size("taskbar", width, height)?;
    let (left, top) = taskbar_css_offset(panel, scale_percent);
    document.position("taskbar", left, top)?;
    project_taskbar_metrics(document, !panel.edge.is_horizontal())
}

/// Offset of the `#taskbar` node inside the panel window, in CSS px. The window extends the bar by
/// the floating margin toward the screen edge; the bar sits on the far side of that strip, so it
/// is offset by the gap on Top and Left and stays at the origin on Bottom and Right. Painted
/// pixels therefore keep their screen position while the strip stays transparent.
#[must_use]
pub fn taskbar_css_offset(
    panel: &flamewm_api::panels::PanelSnapshot,
    scale_percent: u16,
) -> (f32, f32) {
    let percent = effective_scale_percent(scale_percent);
    let to_css = |device: i32| device.max(0) as f32 * 100.0 / f32::from(percent);
    let gap_x = (panel.geometry.x - panel.window.x).max(0);
    let gap_y = (panel.geometry.y - panel.window.y).max(0);
    (to_css(gap_x), to_css(gap_y))
}

/// True when the taskbar runs down a Left/Right edge: its slots, clock and spacer stack on the
/// vertical axis and their fixed sizes swap axes.
#[must_use]
pub(crate) fn taskbar_is_vertical(view: &PanelView<'_>) -> bool {
    view.panel.is_some_and(|panel| !panel.edge.is_horizontal())
}

/// `#taskbar` border-box size in CSS px for `panel`. A horizontal edge spans the window width
/// with `logical_size` as its height. A vertical edge (Left/Right) spans the window height with
/// `logical_size` as its width, so the bar fills the whole panel window on every edge.
#[must_use]
pub fn taskbar_css_size(
    panel: &flamewm_api::panels::PanelSnapshot,
    scale_percent: u16,
) -> (f32, f32) {
    let thickness = taskbar_css_height(panel.logical_size);
    if panel.edge.is_horizontal() {
        (
            taskbar_css_width(panel.geometry.width, scale_percent),
            thickness,
        )
    } else {
        (
            thickness,
            taskbar_css_width(panel.geometry.height, scale_percent),
        )
    }
}

/// Sizes the fixed-px taskbar nodes and fonts by the taskbar factor, so the contents track the
/// `taskbarHeight` setting along with the bar itself.
fn project_taskbar_metrics(
    document: &mut impl UiDocumentAccess,
    vertical: bool,
) -> Result<(), String> {
    let factor = taskbar_scale::factor();
    // Snap the icon edge to a whole even number of logical px. At the reference
    // height the slot (42 px) and the inner node height (40 px) are even, so the
    // authored odd 25 px edge left half-pixel centring offsets ((42-25)/2 = 8.5,
    // (40-25)/2 = 7.5) and the raster was resampled at a half-pixel shift. An
    // even edge keeps both offsets whole; the flex centre is unchanged, so the
    // status line stays centred on the icon. The raster request derives from
    // this same even edge (`task_icon_css_edge`), so it matches the snapped
    // device-px rect instead of a 25 px basis that can differ by 2 px.
    let icon = task_icon_css_edge();
    let node = taskbar_scale::node_height(factor);
    // Children of a bordered capsule fill its content box, never its border box.
    let inner = taskbar_scale::inner_node_height(factor);
    let start = taskbar_scale::start_edge(factor);
    // Explicit sizes are border-box: the capsule is a node_height square and its button the inner one.
    document.size("start-capsule", node, node)?;
    document.size("task-start", start, start)?;
    document.size("task-start-icon", icon, icon)?;
    if vertical {
        // Vertical bar: the cross axis (width) is the bar thickness; the main axis stacks.
        document.size("taskbar-spacer", node, 0.0)?;
        document.size("clock-button", inner, scaled(CLOCK_WIDTH))?;
    } else {
        document.size("taskbar-spacer", 0.0, node)?;
        document.size("clock-button", scaled(CLOCK_WIDTH), inner)?;
    }
    document.font_size("clock-time", scaled(CLOCK_TIME_FONT))?;
    document.font_size("clock-date", scaled(CLOCK_DATE_FONT))?;
    document.font_size("tray-weather-temp", scaled(TRAY_WEATHER_FONT))?;
    document.font_size("tray-battery-percent", scaled(TRAY_WEATHER_FONT))?;
    let slot_size = if vertical {
        (inner, scaled(TASK_SLOT_WIDTH))
    } else {
        (scaled(TASK_SLOT_WIDTH), inner)
    };
    // One reused id buffer for the icon suffix; slot roots borrow the shared table.
    let mut icon_id = String::with_capacity("task-slot-".len() + "-icon".len() + 2);
    for (index, slot_id) in PanelView::TASK_SLOT_IDS.iter().enumerate() {
        icon_id.clear();
        let _ = write!(icon_id, "task-slot-{}-icon", index + 1);
        document.size(slot_id, slot_size.0, slot_size.1)?;
        document.size(&icon_id, icon, icon)?;
    }
    let glyph = scaled(TRAY_ICON_LOGICAL_PX);
    for id in TRAY_GLYPH_IDS {
        document.size(id, glyph, glyph)?;
    }
    let weather_glyph = scaled(TRAY_WEATHER_GLYPH_PX);
    for id in TRAY_WEATHER_GLYPH_IDS {
        document.size(id, weather_glyph, weather_glyph)?;
    }
    Ok(())
}

/// CSS-px edge of a task icon node at the current taskbar factor: the
/// `scaled(25)` edge snapped to a whole even number (see
/// `project_taskbar_metrics`, the only other caller). Paint snaps the laid-out
/// rect in device space (`round(far) - round(origin)`), so this even edge —
/// not the raw 25 px basis — is the size the raster must match.
fn task_icon_css_edge() -> f32 {
    (scaled(TASK_ICON_LOGICAL_PX) / 2.0).round_ties_even() * 2.0
}

/// Raster edge for a task icon on `output` at the current taskbar factor: the
/// even-snapped CSS edge above scaled to device px, i.e. the snapped device
/// rect width. The previous 25-px-basis double rounding
/// (`round(round(25 * scale) * factor)`) diverged from that width whenever
/// the even snap moved the edge: at factor 1.0 the CSS edge is 24 (not 25),
/// giving snapped widths 24/36/48 at scale 1.0/1.5/2.0 against raster
/// requests 25/38/50 (+1/+2/+2, a paint-time down-resample); at factor 1.65
/// the CSS edge is 42, giving 42/63/84 against 41/63/83 (−1/0/−1). This
/// request matches the snapped width in every one of those cells. Where
/// `css_edge * scale` is fractional (other factor/scale pairs), the snapped
/// width also depends on the laid-out origin's fractional part, which this
/// signature does not receive; the nearest width is requested then, off by
/// at most 1 px — exact per-rect sizing would need the laid-out CSS origin.
#[must_use]
pub fn task_icon_device_px(output: Option<&flamewm_api::display::OutputSnapshot>) -> u32 {
    let scale = crate::runtime::panel_ui_scale(crate::runtime::output_x_scale_percent(output));
    (task_icon_css_edge() * scale).round() as u32
}

/// Borrowed single-panel view. `output` and `panel` are the record's own
/// entries (or the first panel for full-snapshot callers); everything else
/// is read from the shared snapshot without cloning it.
#[derive(Clone, Copy)]
pub struct PanelView<'a> {
    pub snapshot: &'a ShellSnapshot,
    pub output: Option<&'a flamewm_api::display::OutputSnapshot>,
    pub panel: Option<&'a flamewm_api::panels::PanelSnapshot>,
    pub items: TaskbarItems,
    pub task_progress: &'a [flamewm_api::panels::TaskProgressEntry],
}

impl PanelView<'_> {
    /// Root ids of the task slots, in slot order. Shared by the sync
    /// projection, the async geometry pass and the icon-geometry publisher, so
    /// none of them formats a slot id per output/slot.
    pub(crate) const TASK_SLOT_IDS: [&'static str; TASK_SLOT_COUNT] = [
        "task-slot-1",
        "task-slot-2",
        "task-slot-3",
        "task-slot-4",
        "task-slot-5",
        "task-slot-6",
        "task-slot-7",
        "task-slot-8",
        "task-slot-9",
        "task-slot-10",
        "task-slot-11",
        "task-slot-12",
        "task-slot-13",
        "task-slot-14",
        "task-slot-15",
        "task-slot-16",
        "task-slot-17",
        "task-slot-18",
        "task-slot-19",
        "task-slot-20",
        "task-slot-21",
        "task-slot-22",
        "task-slot-23",
        "task-slot-24",
    ];
}

/// Taskbar item settings. Each flag is the setting alone; the
/// projection ANDs it with the item's availability. Defaults match
/// `ProductSettings::default()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarItems {
    pub weather: bool,
    pub volume: bool,
    pub network: bool,
    /// Bluetooth tray button: advertised and enabled (`tray_visible`), gated by the setting.
    pub bluetooth: bool,
    /// Media indicator; the entry also needs a player in a playable state.
    pub media: bool,
    /// Notification-centre indicator.
    pub notifications: bool,
    pub notifications_only_when_relevant: bool,
    pub notifications_present: bool,
    /// Brain button: `assistant.enabled` and `assistant.taskbarIcon` both on.
    pub assistant: bool,
    pub battery: bool,
    pub battery_percentage: bool,
    /// `taskbarHideBatteryPercentageWhenIdle`: no percentage in Full or Not charging.
    pub battery_percentage_hide_when_idle: bool,
    pub battery_only_when_relevant: bool,
    pub clock: bool,
    pub workspaces: bool,
    pub start_button: bool,
    pub pinned_apps: bool,
    /// `taskbarShowWindowTitle`: the focused window title follows the task slots.
    pub window_title: bool,
    /// `taskbarShowAppNames`: titles render beside task icons.
    pub app_names: bool,
    /// `taskbarSingleRowWorkspaces`: the pager draws one row instead of two.
    pub single_row_workspaces: bool,
    /// `taskbarShowDesktopButton`: the show-desktop strip at the bar end.
    pub desktop_button: bool,
    /// `taskbarActivities`: the running-window area renders at all.
    pub activities: bool,
    /// `taskbarSeparate`: one rounded background per element instead of a unified bar.
    pub separate: bool,
    /// `surfaceBlurPercent`: blur applied behind each separate-mode capsule.
    pub blur_percent: u8,
    /// AI usage tray widget: at least one enabled provider has a login on disk
    /// (`flamewm_usage::widget_visible`). The projection ANDs it with the bar width, so `false`
    /// removes the widget at every width.
    pub usage: bool,
}

impl Default for TaskbarItems {
    fn default() -> Self {
        Self {
            weather: true,
            volume: true,
            network: true,
            bluetooth: true,
            media: true,
            notifications: true,
            notifications_only_when_relevant: true,
            notifications_present: false,
            assistant: true,
            battery: true,
            battery_percentage: true,
            battery_percentage_hide_when_idle: true,
            battery_only_when_relevant: true,
            clock: true,
            workspaces: true,
            start_button: true,
            pinned_apps: true,
            window_title: false,
            app_names: false,
            single_row_workspaces: false,
            desktop_button: true,
            activities: true,
            separate: false,
            blur_percent: 80,
            usage: true,
        }
    }
}

impl<'a> PanelView<'a> {
    /// First panel of the snapshot, with its connected output.
    #[must_use]
    pub fn first(snapshot: &'a ShellSnapshot) -> Self {
        let panel = snapshot.panels.panels.first();
        let output = panel.and_then(|panel| {
            snapshot
                .displays
                .outputs
                .iter()
                .find(|output| output.id == panel.output && output.connected)
        });
        Self {
            snapshot,
            output,
            panel,
            items: TaskbarItems::default(),
            task_progress: &[],
        }
    }

    /// Same view with the taskbar item settings applied.
    #[must_use]
    pub fn with_items(self, items: TaskbarItems) -> Self {
        Self { items, ..self }
    }

    /// Attach provider-owned task progress for this projection turn.
    #[must_use]
    pub fn with_task_progress(
        self,
        task_progress: &'a [flamewm_api::panels::TaskProgressEntry],
    ) -> Self {
        Self {
            task_progress,
            ..self
        }
    }
}

/// Calls `project` once per panel record, in order, with that record's
/// borrowed view of the live snapshot. A record whose connected output or
/// panel is absent from the snapshot is skipped; sync removes its surface.
/// The first error stops the walk.
pub fn for_each_panel_record<K, E>(
    snapshot: &ShellSnapshot,
    records: impl IntoIterator<Item = (K, flamewm_api::OutputId)>,
    mut project: impl FnMut(K, PanelView<'_>) -> Result<(), E>,
) -> Result<(), E> {
    for (key, output_id) in records {
        let Some(output) = snapshot
            .displays
            .outputs
            .iter()
            .find(|output| output.id == output_id && output.connected)
        else {
            continue;
        };
        let Some(panel) = snapshot
            .panels
            .panels
            .iter()
            .find(|panel| panel.output == output_id)
        else {
            continue;
        };
        project(
            key,
            PanelView {
                snapshot,
                output: Some(output),
                panel: Some(panel),
                items: TaskbarItems::default(),
                task_progress: &[],
            },
        )?;
    }
    Ok(())
}

pub fn project(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    icon_resolver: &mut IconResolver,
) -> Result<(), String> {
    // No retained geometry key is available here, so the throwaway slot is cleared and dropped.
    project_panel(
        document,
        PanelView::first(snapshot),
        icon_resolver,
        &mut None,
    )
}

/// Full synchronous panel pass. It writes the geometry-owned nodes too, so it clears the
/// document's retained geometry key first: a later geometry pass must not trust that key.
pub(crate) fn project_panel(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    icon_resolver: &mut IconResolver,
    retained_geometry: &mut Option<crate::async_projection::PanelGeometryKey>,
) -> Result<(), String> {
    *retained_geometry = None;
    let snapshot = view.snapshot;
    let usage_fits = panel_usage_fits(&view);
    project_taskbar_height(document, view)?;
    let states = task_visual_states_on_output_and_workspace(
        &snapshot.panels,
        &snapshot.windows,
        &snapshot.applications,
        crate::settings_projection::task_listing_output(view.panel.map(|panel| &panel.output)),
        snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index),
    );
    let capacity = task_slot_capacity_for_view(&view);
    let (rendered, overflow) = task_slot_split(states.len(), view.items.activities, capacity);
    let states = &states[..rendered];
    // One borrowed index for the whole pass: the eight slots no longer rescan
    // the desktop application list to resolve their labels.
    let app_names = app_name_index(snapshot);
    // Loop-invariant: the output scale cannot change between slots.
    let icon_px = task_icon_device_px(view.output);
    let vertical = taskbar_is_vertical(&view);
    let (mut icon_id, mut label_id, mut line_id, mut progress_id) =
        (String::new(), String::new(), String::new(), String::new());
    for (index, slot_id) in PanelView::TASK_SLOT_IDS.iter().enumerate() {
        let n = index + 1;
        icon_id.clear();
        let _ = write!(icon_id, "task-slot-{n}-icon");
        label_id.clear();
        let _ = write!(label_id, "task-slot-{n}-label");
        line_id.clear();
        let _ = write!(line_id, "task-slot-{n}-line");
        progress_id.clear();
        let _ = write!(progress_id, "task-slot-{n}-progress");
        project_task_progress(
            document,
            &progress_id,
            states.get(index).map(|state| &state.id),
            view.task_progress,
        )?;
        project_task_line(
            document,
            &line_id,
            states.get(index).is_some_and(|state| state.focused),
            vertical,
        )?;
        if let Some(state) = states.get(index) {
            let label = task_label_from_index(&app_names, state);
            let icon = resolve_icon(
                icon_resolver,
                &state.icon_name,
                IconSize::new(icon_px, icon_px),
            )?;
            document.image_rgb8(&icon_id, icon)?;
            let title = state
                .window
                .and_then(|reference| {
                    snapshot
                        .windows
                        .iter()
                        .find(|window| window.reference == reference)
                })
                .map_or(label, |window| window.title.as_str());
            document.text_ref(&label_id, if view.items.app_names { title } else { "" })?;
            document.visible(&label_id, view.items.app_names && !title.is_empty())?;
            document.visible(&line_id, state.running)?;
            document.background_clear(slot_id)?;
            if state.unresponsive {
                document.background(&line_id, TASK_NOT_RESPONDING)?;
            } else if state.attention {
                document.background(&line_id, TASK_ATTENTION)?;
            } else if state.focused {
                document.background(&line_id, task_accent())?;
            } else {
                document.background(&line_id, TASK_LINE_IDLE)?;
            }
        } else {
            document.text_ref(&label_id, "")?;
            document.visible(&line_id, false)?;
            document.background_clear(slot_id)?;
        }
        document.visible(
            slot_id,
            view.items.activities && states.get(index).is_some(),
        )?;
    }
    project_task_slots_extent(
        document,
        rendered + usize::from(overflow > 0),
        vertical,
        view.items.app_names,
    )?;
    project_task_overflow(document, overflow)?;
    document.visible("task-slot-insert", view.items.activities)?;

    project_pager(
        document,
        snapshot.workspaces.as_ref(),
        view.items.single_row_workspaces,
    )?;
    project_window_title(document, snapshot, view.items, vertical)?;
    document.visible(
        "workspace-pager",
        workspace_pager_visible(view.items, snapshot.workspaces.as_ref()),
    )?;

    project_clock(document)?;
    project_status_tray_with_device_scale(
        document,
        &snapshot.system,
        view.items,
        Some(usage_fits),
        tray_device_scale_bits(view.output),
    )?;
    project_element_backgrounds(
        document,
        view.items,
        rendered,
        tray_any_visible(&snapshot.system, view.items),
        view.items.clock,
    )
}

/// Display label of a task slot: the application name, falling back to its app id.
/// Single lookup; multi-slot passes use [`app_name_index`] and [`task_label_from_index`].
pub(crate) fn task_label<'a>(
    snapshot: &'a ShellSnapshot,
    state: &'a flamewm_shell_core::TaskVisualState,
) -> &'a str {
    snapshot
        .applications
        .iter()
        .find(|application| application.id == state.app_id)
        .map(|application| application.name.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(state.app_id.as_str())
}

/// Borrowed app-id -> display-name index for one projection. The first
/// duplicate wins, matching the order of the previous linear lookup.
#[must_use]
pub(crate) fn app_name_index(snapshot: &ShellSnapshot) -> HashMap<&str, &str> {
    let mut index = HashMap::with_capacity(snapshot.applications.len());
    for application in &snapshot.applications {
        index
            .entry(application.id.as_str())
            .or_insert(application.name.as_str());
    }
    index
}

/// Label from a projection's borrowed index. Empty names fall back to the app id.
#[must_use]
pub(crate) fn task_label_from_index<'a>(
    index: &HashMap<&'a str, &'a str>,
    state: &'a flamewm_shell_core::TaskVisualState,
) -> &'a str {
    index
        .get(state.app_id.as_str())
        .copied()
        .filter(|name| !name.is_empty())
        .unwrap_or(state.app_id.as_str())
}

/// Task cells a bar of `panel` length fits on an output at `scale_percent`. No geometry keeps the cap.
pub(crate) fn task_slot_capacity_for_panel(
    panel: Option<&flamewm_api::panels::PanelSnapshot>,
    scale_percent: u16,
    tray_buttons: usize,
) -> usize {
    let Some(panel) = panel else {
        return TASK_CELL_CAPACITY_MAX;
    };
    task_slot_capacity_for_length(
        panel.geometry.width.max(panel.geometry.height),
        scale_percent,
        tray_buttons,
    )
}

/// Cells for a bar of `length_px` device px with `tray_buttons` tray buttons beside the tasks; the
/// output's shell scale maps the length to CSS px first.
pub(crate) fn task_slot_capacity_for_length(
    length_px: i32,
    scale_percent: u16,
    tray_buttons: usize,
) -> usize {
    let effective_percent = u32::from(effective_scale_percent(scale_percent));
    let css = length_px as f32 * 100.0 / effective_percent as f32;
    let reserved = TASK_CHROME_RESERVED_PX + tray_buttons as f32 * TRAY_BUTTON_WIDTH;
    let cells = (css - scaled(reserved)) / scaled(TASK_SLOT_WIDTH);
    (cells.max(0.0) as usize).min(TASK_CELL_CAPACITY_MAX)
}

/// Tray buttons the current pass shows: the built-in buttons whose visibility `tray_state` reads,
/// the weather button and every projected `StatusNotifier` slot. The usage cell is left out because
/// it is only shown when its width fits, which depends on this capacity.
#[must_use]
pub(crate) fn tray_button_budget(
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
) -> usize {
    let tray = tray_state(system, items, None, 0);
    let builtins = [
        tray.media,
        tray.assistant,
        tray.volume,
        tray.network,
        tray.bluetooth,
        tray.notifications,
        tray.battery.tray,
    ]
    .into_iter()
    .filter(|shown| *shown)
    .count();
    builtins + usize::from(items.weather) + crate::tray_host::sni_shown_count()
}

/// Stores the tray budget of the latest async geometry pass (process-wide, last writer wins; the
/// budget does not vary per panel because the system snapshot, items and SNI slots are shared).
pub(crate) fn record_tray_button_budget(tray_buttons: usize) {
    TRAY_BUTTON_BUDGET.store(tray_buttons, std::sync::atomic::Ordering::Relaxed);
}

/// Tray budget of the latest recorded geometry pass; the legacy six-button reserve before any pass.
#[must_use]
pub(crate) fn last_tray_button_budget() -> usize {
    TRAY_BUTTON_BUDGET.load(std::sync::atomic::Ordering::Relaxed)
}

/// Cell capacity for one projected panel view.
pub(crate) fn task_slot_capacity_for_view(view: &PanelView<'_>) -> usize {
    task_slot_capacity_for_panel(
        view.panel,
        crate::runtime::output_x_scale_percent(view.output),
        tray_button_budget(&view.snapshot.system, view.items),
    )
}

/// Splits `total` window tasks into rendered slots and the overflow count. A full bar gives its
/// last cell to the `+N` overflow cell; `taskbarActivities` off hides the whole area.
pub(crate) fn task_slot_split(total: usize, activities: bool, capacity: usize) -> (usize, usize) {
    if !activities {
        return (0, 0);
    }
    let cells = if total <= capacity {
        TASK_SLOT_COUNT
    } else {
        capacity.saturating_sub(1)
    };
    let rendered = total.min(cells.min(TASK_SLOT_COUNT));
    (rendered, total - rendered)
}

/// Cached `+N` labels for the counts seen in practice. Rare larger counts are
/// rendered into a caller-owned stack buffer, so no projection allocates one.
fn overflow_label(overflow: usize, buffer: &mut [u8; 24]) -> &str {
    static LABELS: OnceLock<Vec<String>> = OnceLock::new();
    let labels = LABELS.get_or_init(|| (0..=64).map(|count| format!("+{count}")).collect());
    if let Some(label) = labels.get(overflow) {
        return label.as_str();
    }
    let mut digits = [0u8; 20];
    let mut len = 0;
    let mut value = overflow;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    buffer[0] = b'+';
    for (offset, digit) in digits[..len].iter().rev().enumerate() {
        buffer[1 + offset] = *digit;
    }
    std::str::from_utf8(&buffer[..len + 1]).unwrap_or("+?")
}

/// Shows `#task-overflow` as `+N` when windows exceed the rendered buttons.
pub(crate) fn project_task_overflow(
    document: &mut impl UiDocumentAccess,
    overflow: usize,
) -> Result<(), String> {
    document.visible("task-overflow", overflow > 0)?;
    let mut buffer = [0u8; 24];
    document.text_ref("task-overflow-label", overflow_label(overflow, &mut buffer))
}

/// `#task-slots` covers exactly the window buttons that render, so a separate-mode capsule hugs
/// them and the bar reflows; zero buttons leave no area behind for an empty capsule.
pub(crate) fn project_task_slots_extent(
    document: &mut impl UiDocumentAccess,
    rendered: usize,
    vertical: bool,
    app_names: bool,
) -> Result<(), String> {
    let factor = taskbar_scale::factor();
    let slot_width = if app_names && !vertical {
        (600.0 / rendered.max(1) as f32).clamp(TASK_SLOT_WIDTH, 150.0)
    } else {
        TASK_SLOT_WIDTH
    };
    let run = taskbar_scale::task_slots_width(rendered, slot_width, factor);
    let cross = taskbar_scale::node_height(factor);
    for slot in PanelView::TASK_SLOT_IDS {
        document.size(
            slot,
            if vertical { cross } else { scaled(slot_width) },
            if vertical {
                scaled(TASK_SLOT_WIDTH)
            } else {
                taskbar_scale::inner_node_height(factor)
            },
        )?;
    }
    if vertical {
        document.size("task-slots", cross, run)
    } else {
        document.size("task-slots", run, cross)
    }
}

/// Collapses a hidden tray button so the grouped tray capsule encloses only the icons that render.
pub(crate) fn project_tray_button(
    document: &mut impl UiDocumentAccess,
    id: &str,
    shown: bool,
) -> Result<(), String> {
    document.size(
        id,
        scaled(if shown { TRAY_BUTTON_WIDTH } else { 0.0 }),
        taskbar_scale::inner_node_height(taskbar_scale::factor()),
    )
}

/// Places the task status line from the same scaled slot metric that sizes the slot and the
/// icon: centering it on `TASK_SLOT_WIDTH` reproduces the stylesheet's `left:9px`
/// (`(42 - 24) / 2`) and the bottom inset keeps its `bottom:2px`. This projection is the
/// effective geometry for every bar height, so both renderers draw the same line.
/// A vertical bar (Left/Right edge) mirrors it onto the edge: the line is `thickness` wide at
/// `left:0`, `TASK_LINE_VERTICAL_LENGTH` tall and centred on the slot's `TASK_SLOT_WIDTH` run.
pub(crate) fn project_task_line(
    document: &mut impl UiDocumentAccess,
    id: &str,
    focused: bool,
    vertical: bool,
) -> Result<(), String> {
    let height = scaled(if focused {
        TASK_LINE_FOCUSED_HEIGHT
    } else {
        TASK_LINE_HEIGHT
    });
    if vertical {
        let length = scaled(TASK_LINE_VERTICAL_LENGTH);
        document.position(id, 0.0, (scaled(TASK_SLOT_WIDTH) - length) / 2.0)?;
        return document.size(id, height, length);
    }
    let width = scaled(TASK_LINE_WIDTH);
    document.position(
        id,
        (scaled(TASK_SLOT_WIDTH) - width) / 2.0,
        taskbar_scale::inner_node_height(taskbar_scale::factor())
            - height
            - scaled(TASK_LINE_BOTTOM),
    )?;
    document.size(id, width, height)
}

/// Projects a determinate background fill behind one task slot, clearing stale fills when
/// identity disappears or no provider reports progress. The fill covers the slot's full height
/// and grows left to right with the reported percent; CSS paints it behind the icon and label.
/// `fill_id` is `task-slot-<n>-progress`, built by the caller in its reused id buffer so a task
/// slot pass allocates no id per slot.
pub(crate) fn project_task_progress(
    document: &mut impl UiDocumentAccess,
    fill_id: &str,
    task_id: Option<&flamewm_api::TaskEntryId>,
    progress: &[flamewm_api::panels::TaskProgressEntry],
) -> Result<(), String> {
    let percent = task_id
        .and_then(|id| progress.iter().find(|entry| &entry.task_id == id))
        .map(|entry| entry.progress.percent());
    document.visible(fill_id, percent.is_some())?;
    document.position(fill_id, 0.0, 0.0)?;
    document.size(
        fill_id,
        percent.map_or(0.0, |percent| {
            scaled(TASK_SLOT_WIDTH) * f32::from(percent) / 100.0
        }),
        taskbar_scale::inner_node_height(taskbar_scale::factor()),
    )?;
    Ok(())
}

/// Shortest panel bar, in CSS px, that keeps the AI usage tray cell beside the clock. Below it the
/// cell is hidden, so the clock never clips (1080 px clips it; 1120 px fits).
pub(crate) const USAGE_TRAY_MIN_WIDTH: f32 = 1120.0;

#[must_use]
pub(crate) fn usage_tray_fits(bar_css_length: f32) -> bool {
    bar_css_length >= USAGE_TRAY_MIN_WIDTH
}

/// Whether this panel's bar is long enough for the usage cell (the length along the edge).
pub(crate) fn panel_usage_fits(view: &PanelView<'_>) -> bool {
    let Some(panel) = view.panel else {
        return false;
    };
    let scale = crate::runtime::output_x_scale_percent(view.output);
    let length = if panel.edge.is_horizontal() {
        taskbar_css_width(panel.geometry.width, scale)
    } else {
        taskbar_css_width(panel.geometry.height, scale)
    };
    usage_tray_fits(length)
}

/// Every value the status tray writes, derived from one system snapshot, the bar's items and the
/// shared taskbar scale. Equal states write the same nodes with the same values, so a retained
/// state lets an unchanged tray pass skip every setter. Built by [`tray_state`], written by
/// [`apply_tray_state`]; the two share this one derivation so the key cannot drift from the writes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TrayState {
    /// Button sizes follow the bar height through the taskbar scale; the key carries it.
    scale_bits: u32,
    /// Output device scale (`1.0` on the legacy sync path); carried in the
    /// retained key so a scale change re-rasters the Wi-Fi glyph at the new
    /// device edge. Read by `apply_status_tray` when it draws the Wi-Fi glyph.
    device_scale_bits: u32,
    /// `None` when the usage cell is not projected at all.
    usage: Option<bool>,
    media: bool,
    play_icon: bool,
    pause_icon: bool,
    assistant: bool,
    volume: bool,
    /// Volume glyph role from the core audio view (muted / low / medium /
    /// high); carried in the retained key so a level-tier change redraws the
    /// tray glyph without a restart.
    volume_icon: flamewm_ui_core::IconRole,
    /// The default microphone is muted: the small mic badge on the volume button shows. Carried in
    /// the retained key so a mute toggle redraws the tray without a restart.
    mic_muted: bool,
    network: bool,
    /// Themed Wi-Fi glyph role from the core network view (strength tiers,
    /// disconnected, radio-disabled, wired); carried in the retained key so
    /// a tier/state change redraws the tray glyph without a restart.
    wifi_icon: flamewm_ui_core::IconRole,
    bluetooth: bool,
    notifications: bool,
    battery: BatteryTrayState,
    clock: bool,
    desktop: bool,
}

/// Tray battery values: the entry's visibility, the one glyph and whether it is charging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BatteryTrayState {
    tray: bool,
    glyph: crate::taskbar::status::battery::BatteryGlyph,
    charging: bool,
    percent: u8,
    show_percent: bool,
}

/// The tray values for one snapshot. `usage_fits` is `None` when the usage cell is not projected.
#[must_use]
pub(crate) fn tray_state(
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
    usage_fits: Option<bool>,
    device_scale_bits: u32,
) -> TrayState {
    let status = crate::taskbar::status::views(system);
    TrayState {
        scale_bits: taskbar_scale::factor().to_bits(),
        device_scale_bits,
        // The widget needs a login (`items.usage`) and a bar wide enough for it.
        usage: usage_fits.map(|fits| fits && items.usage),
        media: items.media
            && status.media.visible
            && matches!(
                system.media.playback,
                flamewm_api::system::PlaybackState::Playing
                    | flamewm_api::system::PlaybackState::Paused
            ),
        play_icon: matches!(
            status.media.play_pause_icon,
            Some(flamewm_ui_core::IconRole::MediaPlay)
        ),
        pause_icon: matches!(
            status.media.play_pause_icon,
            Some(flamewm_ui_core::IconRole::MediaPause)
        ),
        assistant: items.assistant,
        volume: status.audio.visible && items.volume,
        volume_icon: status.audio.icon,
        mic_muted: status.audio.visible && items.volume && status.audio.input_muted,
        network: status.network.visible && items.network,
        wifi_icon: status.network.icon,
        bluetooth: crate::taskbar::status::bluetooth::tray_visible(&system.bluetooth)
            && items.bluetooth,
        notifications: notification_tray_visible(items),
        battery: battery_tray_state(&system.power, items),
        clock: items.clock,
        desktop: items.desktop_button,
    }
}

fn notification_tray_visible(items: TaskbarItems) -> bool {
    items.notifications && (!items.notifications_only_when_relevant || items.notifications_present)
}

/// Bundled glyph for one core network icon role, as (document source
/// name, embedded SVG bytes). The `Wifi*` tiers come from
/// `wifi_icon(strength_percent)` in flamewm-shell-core; the disabled/offline
/// roles and the wired glyph win there over strength.
///
/// The bytes are embedded, not read from disk: the compiled panel document
/// only packs the default glyph, and an installed build has no source tree.
/// Rendering matches the compiler's SVG path (flame colour scheme for
/// `currentColor` glyphs) but at the tray icon's display size, so a tier swap
/// paints a raster sized for the rect it lands in instead of the SVG's
/// natural size resampled at paint time.
/// The partial-strength glyphs layer the active Breeze paths over a dim full
/// signal so inactive arcs remain visible after symbolic foreground tinting.
#[must_use]
fn wifi_tray_asset(icon: flamewm_ui_core::IconRole) -> (&'static str, &'static [u8]) {
    use flamewm_ui_core::IconRole;
    match icon {
        IconRole::Wifi100 => (
            "assets/breeze/network-wireless-signal-excellent.svg",
            include_bytes!("../../../../assets/web/breeze/network-wireless-signal-excellent.svg"),
        ),
        IconRole::Wifi75 => (
            "assets/flamewm/network-wireless-signal-good.svg",
            include_bytes!("../../../../assets/web/flamewm/network-wireless-signal-good.svg"),
        ),
        IconRole::Wifi50 => (
            "assets/flamewm/network-wireless-signal-fair.svg",
            include_bytes!("../../../../assets/web/flamewm/network-wireless-signal-fair.svg"),
        ),
        IconRole::Wifi25 => (
            "assets/flamewm/network-wireless-signal-weak.svg",
            include_bytes!("../../../../assets/web/flamewm/network-wireless-signal-weak.svg"),
        ),
        IconRole::Wifi0 => (
            "assets/flamewm/network-wireless-signal-none.svg",
            include_bytes!("../../../../assets/web/flamewm/network-wireless-signal-none.svg"),
        ),
        IconRole::NetworkOffline => (
            "assets/breeze/network-wireless-disconnected.svg",
            include_bytes!("../../../../assets/web/breeze/network-wireless-disconnected.svg"),
        ),
        IconRole::WifiDisabled => (
            "assets/breeze/network-wireless-disabled.svg",
            include_bytes!("../../../../assets/web/breeze/network-wireless-disabled.svg"),
        ),
        IconRole::NetworkWired => (
            "assets/breeze/network-wired.svg",
            include_bytes!("../../../../assets/web/breeze/network-wired.svg"),
        ),
        _ => (
            "assets/breeze/network-wireless.svg",
            include_bytes!("../../../../assets/web/breeze/network-wireless.svg"),
        ),
    }
}

thread_local! {
    /// Last decoded Wi-Fi glyph `(source, target edge, width, height, pixels)`,
    /// so repeat projections at an unchanged tier and taskbar factor reuse the
    /// raster instead of re-rendering the SVG; a tier or factor change
    /// re-decodes exactly once.
    static WIFI_TRAY_CACHE: std::cell::RefCell<Option<WifiTrayCacheEntry>> =
        const { std::cell::RefCell::new(None) };
}

/// Cached Wi-Fi tray raster: `(source, target edge, width, height, pixels)`.
type WifiTrayCacheEntry = (&'static str, u32, u32, u32, Arc<Vec<u8>>);

/// Raster edge for the Wi-Fi tray glyph at taskbar `factor` and output
/// device scale (`device_scale_bits`, `1.0` only on the no-output legacy
/// entry point): the `TRAY_ICON_LOGICAL_PX * factor` logical edge
/// `project_taskbar_metrics` sizes the `tray-wifi` node to (that edge gets no
/// even snap, unlike the task icon edge behind `task_icon_device_px`), scaled
/// once to device pixels as `round(TRAY_ICON_LOGICAL_PX * factor *
/// output_scale)`. Rounding `17 * scale` first and multiplying by `factor`
/// afterwards diverged from the laid-out rect at combinations such as
/// `factor=1.65, scale=1.05` (30 px raster vs 29 px painted edge), forcing a
/// 1 px resample-blur at paint. The cap follows the needed edge clamped to
/// `64..=256`, so at 100% device scale (needed edge at most 64 for any sane
/// factor) the cap is the legacy 64 px bound, while a higher device scale may
/// raster up to 256 px instead of being clamped back to a blurry 64 px. A
/// non-finite or non-positive factor or device scale falls back to the
/// reference factor. Finite but out-of-range inputs are clamped before the
/// multiply to the ranges their producers actually emit: `panel_ui_scale`
/// yields `crate::runtime::PANEL_UI_SCALE_MIN..=crate::runtime::PANEL_UI_SCALE_MAX`
/// (100..=200% in steps of 5, otherwise 100%; imported from `runtime`, the
/// single source of that range, not re-literalised) and `scale_for_height`
/// yields `MIN_SCALE..=MAX_SCALE` from `taskbar_scale` (imported below, not
/// re-literalised), so a bogus output snapshot (e.g. a hotplug scale of 0 or
/// a huge value) cannot saturate the `u32` cast or inflate the raster/cache
/// key; the largest legitimate edge is
/// `round(TRAY_ICON_LOGICAL_PX * MAX_SCALE * PANEL_UI_SCALE_MAX)`
/// = `round(17 * 1.65 * 2.0)` = 56 px, under the 64 px cap.
#[must_use]
fn wifi_tray_target_px(factor: f32, device_scale_bits: u32) -> u32 {
    let factor = if factor.is_finite() && factor > 0.0 {
        factor.clamp(
            crate::taskbar_scale::MIN_SCALE,
            crate::taskbar_scale::MAX_SCALE,
        )
    } else {
        1.0
    };
    let output_scale = f32::from_bits(device_scale_bits);
    let output_scale = if output_scale.is_finite() && output_scale > 0.0 {
        output_scale.clamp(
            crate::runtime::PANEL_UI_SCALE_MIN,
            crate::runtime::PANEL_UI_SCALE_MAX,
        )
    } else {
        1.0
    };
    let edge = (TRAY_ICON_LOGICAL_PX * factor * output_scale).round() as u32;
    edge.clamp(1, edge.clamp(64, 256))
}

/// Decodes (or reuses) the glyph for `icon` and installs it as the
/// `tray-wifi` node's image override.
///
/// Writing the `src` *attribute* cannot do this: `set_attribute` only stores
/// an accessibility attribute override, while paint resolves pixels from the
/// compiled asset or the node image override (`image_for_node`), keyed in the
/// pixmap cache by node, asset, size and the override's revision. The
/// override is the one path a changed tier can take, and a changed source
/// bumps its revision, so no stale tier can be served from the pixmap cache.
fn apply_wifi_tray_image(
    document: &mut impl UiDocumentAccess,
    icon: flamewm_ui_core::IconRole,
    factor: f32,
    device_scale_bits: u32,
) -> Result<(), String> {
    let (source, bytes) = wifi_tray_asset(icon);
    // Render at the display rect's edge, not the SVG natural size: the bundled
    // glyphs are 22 px square for a 17 px CSS rect, so the capped target also
    // bounds the raster whatever asset a future tier ships.
    let target = wifi_tray_target_px(factor, device_scale_bits);
    // Same cap as `wifi_tray_target_px`: derived from the target edge, which
    // is the needed edge clamped by that cap, so `target.clamp(64, 256)`
    // recovers it (64 whenever the needed edge is at most 64).
    let cap = target.clamp(64, 256);
    let raster: Result<_, String> = WIFI_TRAY_CACHE.with(|cache| {
        let hit = match cache.borrow().as_ref() {
            Some((cached, cached_target, width, height, pixels))
                if *cached == source && *cached_target == target =>
            {
                Some((*width, *height, Arc::clone(pixels)))
            }
            _ => None,
        };
        if let Some(raster) = hit {
            return Ok(raster);
        }
        let (natural_width, natural_height) = flamewm_image_core::svg::natural_size(bytes)
            .map_err(|error| format!("wifi tray icon {source}: {error}"))?;
        // Fit the natural aspect inside the square target so the longest edge
        // lands exactly on it, as the square tray rect expects.
        let longest = natural_width.max(natural_height).max(1) as f32;
        let fit = |natural: u32| {
            ((natural as f32 * target as f32 / longest).round() as u32).clamp(1, cap)
        };
        let (width, height) = (fit(natural_width), fit(natural_height));
        let rendered = if flamewm_image_core::svg::uses_current_color_scheme(bytes) {
            flamewm_image_core::svg::render_with_color_scheme(
                bytes,
                width,
                height,
                &flamewm_image_core::SvgColorScheme::flame_default(),
            )
        } else {
            flamewm_image_core::svg::render(bytes, width, height)
        }
        .map_err(|error| format!("wifi tray icon {source}: {error}"))?;
        let pixels = Arc::new(rendered.pixels);
        *cache.borrow_mut() = Some((source, target, width, height, Arc::clone(&pixels)));
        Ok((width, height, pixels))
    });
    let (width, height, pixels) = raster?;
    document.image_rgba8_shared("tray-wifi", source.to_owned(), width, height, pixels)
}

/// Writes every tray node from `state`, in the order the tray pass always used.
///
/// The async tray pass gates on retained equality (the key includes
/// `wifi_icon`), so the `tray-wifi` `src` attribute below is rewritten only
/// when the tier or state changes. On the unconditional sync pass an
/// unchanged `src` is still a no-op: the document does not bump its revision
/// for an attribute value it already holds.
pub(crate) fn apply_tray_state(
    document: &mut impl UiDocumentAccess,
    state: &TrayState,
) -> Result<(), String> {
    if let Some(shown) = state.usage {
        document.visible("tray-usage", shown)?;
        project_tray_button(document, "tray-usage", shown)?;
    }
    document.visible("tray-media", state.media)?;
    project_tray_button(document, "tray-media", state.media)?;
    document.visible("tray-play-icon", state.play_icon)?;
    document.visible("tray-pause-icon", state.pause_icon)?;
    document.visible("tray-assistant", state.assistant)?;
    project_tray_button(document, "tray-assistant", state.assistant)?;
    // The status items are shared with the dock's status strip (taskbar disabled); one helper
    // owns their visibility and glyphs so the two surfaces cannot drift.
    apply_status_tray(document, state)?;
    project_tray_button(document, "tray-volume", state.volume)?;
    project_tray_button(document, "tray-network", state.network)?;
    project_tray_button(document, "tray-bluetooth", state.bluetooth)?;
    document.visible("tray-notifications", state.notifications)?;
    project_tray_button(document, "tray-notifications", state.notifications)?;
    document.visible("show-desktop", state.desktop)?;
    Ok(())
}

/// Tray volume glyph nodes in Breeze asset order, paired with the core
/// [`flamewm_ui_core::IconRole`] that lights them. Exactly one glyph is shown.
const VOLUME_TRAY_GLYPH_IDS: [(&str, flamewm_ui_core::IconRole); 4] = [
    ("tray-volume-icon", flamewm_ui_core::IconRole::AudioHigh),
    (
        "tray-volume-medium-icon",
        flamewm_ui_core::IconRole::AudioMedium,
    ),
    ("tray-volume-low-icon", flamewm_ui_core::IconRole::AudioLow),
    (
        "tray-volume-muted-icon",
        flamewm_ui_core::IconRole::AudioMuted,
    ),
];

/// Status-item nodes shared by the panel tray and the dock status strip. Writes visibility,
/// the volume glyph, the Wi-Fi glyph raster and the battery glyph; the caller owns the button
/// geometry because a vertical dock sizes the same items differently from a horizontal panel.
pub(crate) fn apply_status_tray(
    document: &mut impl UiDocumentAccess,
    state: &TrayState,
) -> Result<(), String> {
    document.visible("tray-volume", state.volume)?;
    for (id, role) in VOLUME_TRAY_GLYPH_IDS {
        document.visible(id, state.volume_icon == role)?;
    }
    document.visible("tray-volume-mic-badge", state.mic_muted)?;
    document.visible("tray-network", state.network)?;
    apply_wifi_tray_image(
        document,
        state.wifi_icon,
        f32::from_bits(state.scale_bits),
        state.device_scale_bits,
    )?;
    document.visible("tray-bluetooth", state.bluetooth)?;
    apply_battery_tray(document, state.battery)?;
    document.visible("clock-button", state.clock)?;
    Ok(())
}

/// Projects only the status tray and clock button. The async partial update
/// path shares this routine without touching task or pager nodes. No output
/// is in view here, so the device scale is 100% (`tray_device_scale_bits(None)`);
/// the sync panel pass, whose `PanelView` carries the output, calls
/// [`project_status_tray_with_device_scale`] with the real scale instead.
#[cfg(test)]
pub(crate) fn project_status_tray(
    document: &mut impl UiDocumentAccess,
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
    usage_fits: Option<bool>,
) -> Result<(), String> {
    project_status_tray_with_device_scale(
        document,
        system,
        items,
        usage_fits,
        tray_device_scale_bits(None),
    )
}

/// [`project_status_tray`] with an explicit output device scale, mirroring
/// the async tray pass's `tray_device_scale_bits` threading.
pub(crate) fn project_status_tray_with_device_scale(
    document: &mut impl UiDocumentAccess,
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
    usage_fits: Option<bool>,
    device_scale_bits: u32,
) -> Result<(), String> {
    apply_tray_state(
        document,
        &tray_state(system, items, usage_fits, device_scale_bits),
    )
}

/// Retained key for the dock status strip: the tray values plus the strip rect and edge
/// orientation. Geometry is part of the key because a rebuild must rewrite positions even when
/// the values did not change. Private: the shell binary holds it through [`DockStatusCache`].
pub(crate) type DockStatusRetained = (TrayState, (f32, f32, f32, f32), bool);

/// Opaque retained state for the dock status strip. The key type carries a private [`TrayState`],
/// so consumers outside this module hold the wrapper and only pass it back to
/// [`project_dock_status`].
#[derive(Default)]
pub struct DockStatusCache {
    key: Option<DockStatusRetained>,
}

impl DockStatusCache {
    /// Drops the retained state, so the next projection rewrites every status node.
    pub fn clear(&mut self) {
        self.key = None;
    }
}

/// Width (CSS px) the dock status strip needs for `items`: four 30 px status buttons plus the
/// 74 px clock, each only while the same rules that gate the taskbar tray show it. Zero means
/// no item is visible, so the dock lays out without a strip. Unscaled CSS px: the dock lays out in
/// its own px, not in the taskbar's bar-height factor.
#[must_use]
pub fn dock_status_width(system: &flamewm_api::system::SystemSnapshot, items: TaskbarItems) -> f32 {
    let state = tray_state(system, items, None, 0);
    dock_status_extents(&state).iter().sum()
}

/// Per-item CSS extents of the dock status strip in writing order (volume, network, Bluetooth,
/// battery, clock); zero for a hidden item. The strip width and its item rects both come from
/// this one list, so the reserved width always equals the sum of the placed rects.
fn dock_status_extents(state: &TrayState) -> [f32; 5] {
    [
        if state.volume { TRAY_BUTTON_WIDTH } else { 0.0 },
        if state.network {
            TRAY_BUTTON_WIDTH
        } else {
            0.0
        },
        if state.bluetooth {
            TRAY_BUTTON_WIDTH
        } else {
            0.0
        },
        if state.battery.tray {
            TRAY_BUTTON_WIDTH
        } else {
            0.0
        },
        if state.clock { CLOCK_WIDTH } else { 0.0 },
    ]
}

/// Projects the shared status items into the dock document at `status` (CSS px), laid out in
/// writing order: volume, network, Bluetooth, battery, clock. Reuses [`apply_status_tray`] for
/// visibility and glyphs, and [`crate::dock::status_item_rects`] for geometry. Returns whether
/// anything was written; `cache` suppresses the whole pass while values and geometry match.
pub fn project_dock_status(
    document: &mut impl UiDocumentAccess,
    system: &flamewm_api::system::SystemSnapshot,
    items: TaskbarItems,
    device_scale_bits: u32,
    status: (f32, f32, f32, f32),
    vertical: bool,
    cache: &mut DockStatusCache,
) -> Result<bool, String> {
    let state = tray_state(system, items, None, device_scale_bits);
    let key = (state, status, vertical);
    if cache.key.as_ref() == Some(&key) {
        return Ok(false);
    }
    // A failed write must not leave a key that claims the document matches the new state.
    cache.key = None;
    apply_status_tray(document, &state)?;
    let extents = dock_status_extents(&state);
    let rects = crate::dock::status_item_rects(
        crate::dock::Rect {
            x: status.0,
            y: status.1,
            w: status.2,
            h: status.3,
        },
        extents,
        vertical,
    );
    for (id, rect) in [
        "tray-volume",
        "tray-network",
        "tray-bluetooth",
        "tray-battery",
        "clock-button",
    ]
    .into_iter()
    .zip(rects)
    {
        if let Some(rect) = rect {
            document.position(id, rect.x, rect.y)?;
            document.size(id, rect.w, rect.h)?;
        }
    }
    if state.clock {
        document.font_size("clock-time", CLOCK_TIME_FONT)?;
        document.font_size("clock-date", CLOCK_DATE_FONT)?;
        // The clock text and date visibility are project-time values, not tray-state values;
        // applying them here means the first status projection is complete without waiting for
        // the next clock tick. Later ticks reuse the shared clock timer.
        project_clock(document)?;
    }
    cache.key = Some(key);
    Ok(true)
}

/// Tray battery glyph node ids in `BATTERY_GLYPHS` order: `(plain, charging)`.
/// Static so a tray projection writes visibility without formatting an id per
/// candidate on every system snapshot change.
const BATTERY_TRAY_GLYPH_IDS: [(&str, &str); 10] = [
    ("tray-battery-caution", "tray-battery-caution-charging"),
    ("tray-battery-020", "tray-battery-020-charging"),
    ("tray-battery-030", "tray-battery-030-charging"),
    ("tray-battery-040", "tray-battery-040-charging"),
    ("tray-battery-050", "tray-battery-050-charging"),
    ("tray-battery-060", "tray-battery-060-charging"),
    ("tray-battery-070", "tray-battery-070-charging"),
    ("tray-battery-080", "tray-battery-080-charging"),
    ("tray-battery-090", "tray-battery-090-charging"),
    ("tray-battery-100", "tray-battery-100-charging"),
];

/// Tray battery: visibility and glyph come from the pure `battery` rules. Exactly
/// one glyph node is shown; the charging variant only while Charging.
pub fn project_battery_tray(
    document: &mut impl UiDocumentAccess,
    power: &flamewm_api::system::PowerSnapshot,
    items: TaskbarItems,
) -> Result<(), String> {
    apply_battery_tray(document, battery_tray_state(power, items))
}

/// Battery tray values from the pure `battery` rules. Shared by the tray key and its writes.
fn battery_tray_state(
    power: &flamewm_api::system::PowerSnapshot,
    items: TaskbarItems,
) -> BatteryTrayState {
    use crate::taskbar::status::battery::{glyph_for_percent, percent_visible, tray_visible};
    use flamewm_api::system::PowerState;
    BatteryTrayState {
        tray: tray_visible(power, items.battery, items.battery_only_when_relevant),
        glyph: glyph_for_percent(power.percent),
        charging: power.state == PowerState::Charging,
        percent: power.percent.min(100),
        show_percent: percent_visible(
            power,
            items.battery_percentage,
            items.battery_percentage_hide_when_idle,
        ),
    }
}

fn apply_battery_tray(
    document: &mut impl UiDocumentAccess,
    battery: BatteryTrayState,
) -> Result<(), String> {
    document.visible("tray-battery", battery.tray)?;
    document.visible("tray-battery-overlay", battery.tray && battery.show_percent)?;
    document.visible("tray-battery-percent", battery.tray && battery.show_percent)?;
    document.text("tray-battery-percent", format!("{}%", battery.percent))?;
    project_tray_button(document, "tray-battery", battery.tray)?;
    for (candidate, (plain_id, charging_id)) in crate::taskbar::status::battery::BATTERY_GLYPHS
        .iter()
        .zip(BATTERY_TRAY_GLYPH_IDS)
    {
        let shown = *candidate == battery.glyph;
        document.visible(plain_id, shown && !battery.charging)?;
        document.visible(charging_id, shown && battery.charging)?;
    }
    Ok(())
}

/// Battery menu body: percent, state and rate/time text, progress fill, and the
/// charging glyph variant. Uses the full 0..=100 range (menu is not hidden).
/// `track_width` must equal `.battery-track`'s width (260 px) in
/// `ui/shell/battery.html`; the fill spans it at 100%.
pub fn project_battery_menu(
    document: &mut impl UiDocumentAccess,
    power: &flamewm_api::system::PowerSnapshot,
    track_width: f32,
) -> Result<(), String> {
    use crate::taskbar::status::battery::{
        glyph_for_percent, progress_width, rate_text, state_text, time_text,
    };
    use flamewm_api::system::PowerState;
    let charging = power.state == PowerState::Charging;
    let glyph = glyph_for_percent(power.percent);
    document.text("battery-percent", format!("{}%", power.percent.min(100)))?;
    document.text("battery-state", state_text(power.state).to_owned())?;
    document.text("battery-rate", rate_text(power.power_rate_mw))?;
    document.text(
        "battery-time-to-empty",
        time_text(
            (power.state == PowerState::Discharging)
                .then_some(power.time_to_empty_secs)
                .flatten(),
        ),
    )?;
    document.text(
        "battery-time-to-full",
        time_text(
            (power.state == PowerState::Charging)
                .then_some(power.time_to_full_secs)
                .flatten(),
        ),
    )?;
    document.size(
        "battery-progress-fill",
        progress_width(power.percent, track_width),
        BATTERY_PROGRESS_HEIGHT,
    )?;
    project_glyph_nodes(document, glyph, charging)
}

/// Shows only `glyph` in the battery menu, using the charging variant while charging.
/// The popup path may run per system change while open; static menu ids keep a glyph pass
/// allocation-free, matching the tray path.
fn project_glyph_nodes(
    document: &mut impl UiDocumentAccess,
    glyph: crate::taskbar::status::battery::BatteryGlyph,
    charging: bool,
) -> Result<(), String> {
    use crate::taskbar::status::battery::BATTERY_GLYPHS;
    for (candidate, (plain_id, charging_id)) in BATTERY_GLYPHS.iter().zip(BATTERY_MENU_GLYPH_IDS) {
        let shown = *candidate == glyph;
        document.visible(plain_id, shown && !charging)?;
        document.visible(charging_id, shown && charging)?;
    }
    Ok(())
}

/// Battery menu glyph node ids in `BATTERY_GLYPHS` order: `(plain, charging)`.
/// Static so an open menu does not format an id per candidate on every repaint.
const BATTERY_MENU_GLYPH_IDS: [(&str, &str); 10] = [
    ("battery-icon-caution", "battery-icon-caution-charging"),
    ("battery-icon-020", "battery-icon-020-charging"),
    ("battery-icon-030", "battery-icon-030-charging"),
    ("battery-icon-040", "battery-icon-040-charging"),
    ("battery-icon-050", "battery-icon-050-charging"),
    ("battery-icon-060", "battery-icon-060-charging"),
    ("battery-icon-070", "battery-icon-070-charging"),
    ("battery-icon-080", "battery-icon-080-charging"),
    ("battery-icon-090", "battery-icon-090-charging"),
    ("battery-icon-100", "battery-icon-100-charging"),
];

/// Height of the battery menu progress fill (matches ui/shell/battery.html).
pub const BATTERY_PROGRESS_HEIGHT: f32 = 8.0;

/// Battery menu power-profile label: the active profile, or `--` when no service answered.
pub fn project_power_profile_row(
    document: &mut impl UiDocumentAccess,
    profiles: &flamewm_api::system::PowerProfilesSnapshot,
) -> Result<(), String> {
    let label = match (profiles.tile_visible(), profiles.active) {
        (true, Some(flamewm_api::system::PowerProfile::PowerSaver)) => "Power saver",
        (true, Some(flamewm_api::system::PowerProfile::Balanced)) => "Balanced",
        (true, Some(flamewm_api::system::PowerProfile::Performance)) => "Performance",
        _ => "--",
    };
    document.text("battery-profile", label.to_owned())
}

/// Click target of the battery power-profile row: the next offered profile after the active one
/// (wrapping). `None` when the service offers no profiles.
#[must_use]
pub fn power_profile_cycle_action(
    profiles: &flamewm_api::system::PowerProfilesSnapshot,
) -> Option<flamewm_api::system::SystemAction> {
    if !profiles.tile_visible() {
        return None;
    }
    let count = profiles.profiles.len();
    let next = match profiles
        .active
        .and_then(|active| profiles.profiles.iter().position(|p| *p == active))
    {
        Some(index) => profiles.profiles[(index + 1) % count],
        None => profiles.profiles[0],
    };
    Some(flamewm_api::system::SystemAction::SetPowerProfile(next))
}

/// Battery menu brightness label: the panel backlight percent, or `--` when no device answered.
pub fn project_brightness_row(
    document: &mut impl UiDocumentAccess,
    brightness: &flamewm_api::system::BrightnessSnapshot,
) -> Result<(), String> {
    let label = if brightness.availability == flamewm_api::system::ServiceAvailability::Available {
        format!("{}%", brightness.percent.min(100))
    } else {
        "--".to_owned()
    };
    document.text("battery-brightness-value", label)
}

/// Click target of a battery brightness step: 10 percent down or up, clamped to `0..=100`.
/// `None` when no device is available or the value is already at the bound.
#[must_use]
pub fn brightness_step_action(
    brightness: &flamewm_api::system::BrightnessSnapshot,
    up: bool,
) -> Option<flamewm_api::system::SystemAction> {
    if brightness.availability != flamewm_api::system::ServiceAvailability::Available {
        return None;
    }
    let current = brightness.percent.min(100);
    let percent = if up {
        (current + 10).min(100)
    } else {
        current.saturating_sub(10)
    };
    (percent != current).then_some(flamewm_api::system::SystemAction::SetBrightness(
        flamewm_api::system::BrightnessAction {
            percent,
            generation: brightness.generation,
        },
    ))
}

#[cfg(test)]
mod record_tests;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod wifi_tray_tests;

#[cfg(test)]
mod task_overflow_tests {
    use super::*;

    fn app(id: &str, name: &str) -> flamewm_api::applications::DesktopApplication {
        flamewm_api::applications::DesktopApplication {
            id: flamewm_api::DesktopAppId::new(id),
            name: name.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: String::new(),
            categories: Vec::new(),
        }
    }

    fn state(app_id: &str) -> flamewm_shell_core::TaskVisualState {
        flamewm_shell_core::TaskVisualState {
            id: flamewm_api::TaskEntryId::new(format!("win:{app_id}")),
            app_id: flamewm_api::DesktopAppId::new(app_id),
            window: None,
            icon_name: String::new(),
            running: true,
            focused: false,
            minimized: false,
            unresponsive: false,
            attention: false,
        }
    }

    #[test]
    fn label_index_resolves_names_and_keeps_the_first_duplicate() {
        let snapshot = ShellSnapshot {
            applications: vec![
                app("org.example.editor", "Editor"),
                app("org.example.blank", ""),
                app("org.example.dup", "First"),
                app("org.example.dup", "Second"),
            ],
            ..ShellSnapshot::default()
        };
        let index = app_name_index(&snapshot);
        assert_eq!(
            task_label_from_index(&index, &state("org.example.editor")),
            "Editor"
        );
        assert_eq!(
            task_label_from_index(&index, &state("org.example.blank")),
            "org.example.blank"
        );
        assert_eq!(
            task_label_from_index(&index, &state("org.example.dup")),
            "First"
        );
        assert_eq!(
            task_label_from_index(&index, &state("org.example.missing")),
            "org.example.missing"
        );
        assert_eq!(
            task_label(&snapshot, &state("org.example.editor")),
            "Editor"
        );
    }

    #[test]
    fn overflow_label_is_cached_and_stable() {
        let mut buffer = [0u8; 24];
        assert_eq!(overflow_label(0, &mut buffer), "+0");
        assert_eq!(overflow_label(9, &mut buffer), "+9");
        assert_eq!(overflow_label(32, &mut buffer), "+32");
        assert_eq!(overflow_label(65, &mut buffer), "+65");
        let first = overflow_label(12, &mut buffer).as_ptr();
        let second = overflow_label(12, &mut buffer).as_ptr();
        assert_eq!(first, second, "cached count keeps one label buffer");
    }

    #[test]
    fn split_keeps_all_slots_and_counts_the_rest() {
        // Stale literal 8 replaced: TASK_SLOT_COUNT is 24 now (shared slot table).
        assert_eq!(
            task_slot_split(TASK_SLOT_COUNT, true, TASK_CELL_CAPACITY_MAX),
            (TASK_SLOT_COUNT, 0)
        );
        assert_eq!(
            task_slot_split(TASK_SLOT_COUNT + 3, true, TASK_CELL_CAPACITY_MAX),
            (TASK_SLOT_COUNT, 3)
        );
        assert_eq!(
            task_slot_split(TASK_SLOT_COUNT + 3, false, TASK_CELL_CAPACITY_MAX),
            (0, 0)
        );
    }

    #[test]
    fn narrow_bar_gives_the_last_cell_to_the_overflow_count() {
        assert_eq!(task_slot_split(5, true, 3), (2, 3));
        assert_eq!(task_slot_split(2, true, 3), (2, 0));
        assert_eq!(task_slot_split(4, true, 0), (0, 4));
    }

    #[test]
    fn capacity_is_bar_length_minus_chrome_in_css_px() {
        let _guard = taskbar_scale::test_lock();
        taskbar_scale::set_factor(1.0);
        let chrome = (TASK_CHROME_RESERVED_PX + 6.0 * TRAY_BUTTON_WIDTH) as i32;
        assert_eq!(task_slot_capacity_for_length(chrome + 42 * 3, 100, 6), 3);
        assert_eq!(
            task_slot_capacity_for_length(chrome + 42 * 3 - 1, 100, 6),
            2
        );
        assert_eq!(
            task_slot_capacity_for_length(4000, 100, 6),
            TASK_CELL_CAPACITY_MAX
        );
        // A 200% shell scale halves the CSS length of the same device bar.
        assert_eq!(
            task_slot_capacity_for_length(2 * (chrome + 42 * 3), 200, 6),
            3
        );
        assert_eq!(task_slot_capacity_for_length(0, 100, 6), 0);
    }

    #[test]
    fn tray_budget_moves_task_capacity_by_visible_buttons() {
        let _guard = taskbar_scale::test_lock();
        taskbar_scale::set_factor(1.0);
        // (1000 - 169) / 42 = 19.8 cells with no tray; ten buttons cost 300 CSS px: (1000 - 469) / 42 = 12.6.
        assert_eq!(task_slot_capacity_for_length(1000, 100, 0), 19);
        assert_eq!(task_slot_capacity_for_length(1000, 100, 10), 12);
    }

    // The dock strip width must be the sum of the same per-item extents the projection places, so
    // no status button can fall outside the reserved strip.
    #[test]
    fn dock_status_width_reserves_exactly_the_placed_extents() {
        let system = flamewm_api::system::SystemSnapshot::default();
        let items = TaskbarItems {
            volume: true,
            network: true,
            bluetooth: true,
            battery: true,
            clock: true,
            ..TaskbarItems::default()
        };
        let state = tray_state(&system, items, None, 0);
        let extents = dock_status_extents(&state);
        let width = dock_status_width(&system, items);
        assert_eq!(width, extents.iter().sum::<f32>());
        for extent in extents {
            assert!(extent == 0.0 || extent == TRAY_BUTTON_WIDTH || extent == CLOCK_WIDTH);
        }
    }
}
