//! Start menu projection: rail and flyout documents, flyout geometry, highlight and view notes.
use super::*;
use crate::projection::ProgramRow;

/// KDE-style rail geometry. The CSS uses the same numbers; the projection sizes each Start
/// surface from them so both popups are exactly as tall as their content until the work-area cap.
pub const START_COLUMN_WIDTH: f32 = 255.0;
/// Viewport used to resolve compiled Start geometry. Start rows are fixed-height, so only the
/// real surface width matters; the height just gives `max-height:100%` a finite box.
const START_MEASURE_VIEWPORT: (f32, f32) = (START_COLUMN_WIDTH, 720.0);
/// Gap between the rail and the flyout column, in logical px.
pub const START_FLYOUT_GAP: f32 = 4.0;
pub const START_CATEGORY_ROW_HEIGHT: f32 = 36.0;
pub const START_PANEL_PADDING: f32 = 5.0;
/// 1px popup outline included in the measured rail rect.
const START_PANEL_BORDER: f32 = 1.0;
/// Label size for application rows, and the smaller accent size for letter headers.
const START_ROW_FONT_PX: f32 = 12.0;
const START_HEADER_FONT_PX: f32 = 11.0;
/// Projected scroll thumb: a 3px bar on the right edge of the slot track (px from pane origin).
const START_SCROLL_THUMB: &str = "start-scroll-thumb";
const START_SCROLL_TRACK_TOP_PX: f32 = 5.0;
const START_SCROLL_THUMB_WIDTH_PX: f32 = 3.0;
const START_SCROLL_THUMB_RIGHT_INSET_PX: f32 = 4.0;
const START_SCROLL_MIN_THUMB_PX: f32 = 24.0;
/// Flyout root node: its own popup document, never a region of the rail.
pub const START_FLYOUT_ROOT: &str = "start-flyout";
/// Height reserved for the projected error line under the flyout rows.
pub const START_STATUS_ROW_HEIGHT: f32 = 26.0;
/// Logical (CSS) edge of a Start app-row icon; device px are derived with
/// [`start_icon_device_px`] from the scale the Start surfaces live under.
pub const START_ICON_PX: u32 = 20;

/// Device-pixel app-row icon edge for a Start surface at effective output
/// `scale` (the value `panel_ui_scale` returns for the output the Start
/// group opens on, i.e. the scale the CSS 20px icon lives under). Identical
/// to [`START_ICON_PX`] at 100%, mirroring `launcher_icon_device_px`.
#[must_use]
pub fn start_icon_device_px(scale: f32) -> u32 {
    ((START_ICON_PX as f32 * scale).round() as u32).max(1)
}

/// Resolved pitch of one Start row, in device px, from the first laid-out `.start-app` box
/// (app slots, then session rows). The stylesheet owns the row height; the projection never
/// re-encodes it. `None` only when the document currently has no visible Start row.
fn start_app_row_height(document: &impl UiDocumentAccess) -> Option<u32> {
    const ROW_IDS: [&str; 14] = [
        "start-app-slot-1",
        "start-app-slot-2",
        "start-app-slot-3",
        "start-app-slot-4",
        "start-app-slot-5",
        "start-app-slot-6",
        "start-app-slot-7",
        "start-app-slot-8",
        "start-session-lock",
        "start-session-logout",
        "start-session-suspend",
        "start-session-hibernate",
        "start-session-reboot",
        "start-session-shutdown",
    ];
    ROW_IDS
        .into_iter()
        .find_map(|id| {
            document
                .layout_box(id, START_MEASURE_VIEWPORT)
                .map(|(_, _, _, height)| height.round())
                .filter(|height| *height > 0.0)
        })
        .map(|height| height as u32)
}

/// Rail row of the category the flyout is top-aligned with. `None` means the flyout is closed:
/// no category is open, the query is non-empty (results live in the rail), or nothing is listed.
#[must_use]
pub fn start_flyout_row_index(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
) -> Option<usize> {
    // Search results replace the category rail in the Start surface, so no second column.
    if !query.trim().is_empty() {
        return None;
    }
    if model.view == flamewm_shell_core::start_menu::StartView::AllPrograms {
        return Some(0);
    }
    match category {
        StartCategory::All => None,
        StartCategory::Power if !crate::projection::session_available(*session) => None,
        // A category the rail does not list has no row to align with: keep the flyout hidden
        // instead of falling back to the first row.
        _ => category_row_index(category, model, *session),
    }
}

/// Device rect of the flyout popup: immediately right of the rail, top-aligned with `row`,
/// clamped inside the work area, and flipped to the rail's left when the right side has no room.
/// `flyout` is the measured device size of the flyout document.
#[must_use]
pub fn start_flyout_rect(
    rail: flamewm_api::Rect,
    scale: f32,
    row: Option<usize>,
    flyout: flamewm_api::Size,
    work_area: flamewm_api::Rect,
    gap: f32,
) -> Option<flamewm_api::Rect> {
    let row = row?;
    let width = flyout.width.clamp(1, work_area.width.max(1));
    // The flyout keeps the rail's own gap to the screen edge it hangs from: the smaller of the
    // rail's two edge distances, mirrored at the bottom. A bottom panel makes that the rail bottom.
    let edge_gap = (rail.y - work_area.y)
        .min(work_area.bottom() - rail.bottom())
        .max(0);
    let bottom = work_area.bottom() - edge_gap;
    let height = flyout.height.clamp(1, (bottom - work_area.y).max(1));
    let gap = (gap * scale).round().max(0.0) as i32;
    let mut x = rail.right() + gap;
    if x + width > work_area.right() {
        x = rail.x - width - gap;
    }
    let x = x.clamp(work_area.x, (work_area.right() - width).max(work_area.x));
    // Row offset through the shared row-height owner: the rail's visible row track and the
    // flyout's top alignment can never disagree about how tall N category rows are.
    let row_px = flamewm_shell_core::start_menu::start_menu_height(
        row,
        START_CATEGORY_ROW_HEIGHT as u32,
        u32::MAX,
    ) as f32;
    let top = rail.y + ((START_PANEL_BORDER + START_PANEL_PADDING + row_px) * scale).round() as i32;
    let y = top.clamp(work_area.y, (bottom - height).max(work_area.y));
    Some(flamewm_api::Rect::new(x, y, width, height))
}

/// Visible rail row of `category`, in presentation order.
fn category_row_index(
    category: StartCategory,
    model: &StartModel,
    session: SessionCapabilities,
) -> Option<usize> {
    let mut row = 0;
    for (_, value) in crate::start::PRESENTATION_CATEGORIES {
        if crate::projection::start_category_visible(value, model, &session) {
            if value == category {
                return Some(row);
            }
            row += 1;
        }
    }
    None
}

/// Session rows the Power / Session flyout can offer.
fn session_row_count(session: SessionCapabilities) -> usize {
    [
        session.lock,
        session.logout,
        session.suspend,
        session.hibernate,
        session.reboot,
        session.shutdown,
    ]
    .into_iter()
    .filter(|available| *available)
    .count()
}

/// Session rows the flyout projects for this state: Power only, never during search or the
/// flat All Programs list.
fn flyout_session_rows(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: SessionCapabilities,
) -> usize {
    let searching = !query.trim().is_empty();
    let all_programs = model.view == flamewm_shell_core::start_menu::StartView::AllPrograms;
    if category == StartCategory::Power && !searching && !all_programs {
        session_row_count(session)
    } else {
        0
    }
}

/// Whether the flyout has anything to present for this state: app rows or session rows. An
/// empty flyout stays unmapped instead of flashing an empty column. A non-empty query is
/// always presented by the rail's result list, never by the flyout.
#[must_use]
pub fn start_flyout_has_content(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
) -> bool {
    if !query.trim().is_empty() {
        return false;
    }
    crate::projection::start_program_row_count(model, category, query) > 0
        || flyout_session_rows(model, category, query, *session) > 0
}

/// Thumb `(top, height)` in px on a slot track of `track_px` for `total` rows at `offset`, or
/// `None` when every row fits. Pure so the geometry has a regression check.
#[must_use]
pub fn start_scroll_thumb_geometry(
    total: usize,
    offset: usize,
    track_px: f32,
) -> Option<(f32, f32)> {
    let max = crate::projection::start_scroll_max(total);
    // `f32::clamp` panics when its minimum exceeds its maximum or either is NaN, and a track
    // shorter than the minimum thumb (row height not measured yet, so `track_px` is 0) would abort
    // the shell. No thumb is drawn for a track that cannot hold one.
    if total == 0 || max == 0 || !track_px.is_finite() || track_px < START_SCROLL_MIN_THUMB_PX {
        return None;
    }
    let visible = START_APP_SLOT_COUNT.min(total) as f32;
    let height = (track_px * visible / total as f32).clamp(START_SCROLL_MIN_THUMB_PX, track_px);
    let top = (track_px - height) * offset.min(max) as f32 / max as f32;
    Some((top, height))
}

#[derive(Debug)]
pub struct StartViewNote {
    last_view: Option<flamewm_shell_core::start_menu::StartView>,
    last_category: Option<StartCategory>,
    last_query: Option<String>,
    hover: crate::start::StartHoverGate,
    /// App row the pointer last occupied, so a repeated hover event for that same row
    /// cannot take the one highlight back from the keyboard after an arrow moved it away.
    /// `None` while the pointer is outside the list (cleared by [`Self::cancel_hover`]).
    hovered_slot: Option<usize>,
    /// Completed flyout document rewrites owned by this note's Start view. A hover on the
    /// same row is redundant only when this counter advanced after that row was noted; an
    /// unrelated projection must not make the row look already presented.
    projected: u64,
    noted_projected: u64,
    noted_generation: u64,
    /// Device-pixel app-row icon edge recorded for the output the Start group
    /// last opened on; [`START_ICON_PX`] until `set_icon_device_px` is called.
    icon_device_px: u32,
}

impl Default for StartViewNote {
    fn default() -> Self {
        Self {
            last_view: None,
            last_category: None,
            last_query: None,
            hover: crate::start::StartHoverGate::default(),
            hovered_slot: None,
            projected: 0,
            noted_projected: 0,
            noted_generation: 0,
            icon_device_px: START_ICON_PX,
        }
    }
}

impl StartViewNote {
    /// Returns true when the view semantically changed and needs reprojection.
    pub fn note_start_view(
        &mut self,
        view: flamewm_shell_core::start_menu::StartView,
        category: StartCategory,
        query: &str,
    ) -> bool {
        if self.hover.cancelled() {
            // A pointer leave or popup close invalidated the noted hover even when the view,
            // category and query look unchanged. Re-enter must reproject the flyout.
            self.last_view = None;
            self.last_category = None;
            self.last_query = None;
        }
        let generation = self.hover.hover(category);
        let same_state = self.last_view == Some(view)
            && self.last_category == Some(category)
            && self.last_query.as_deref() == Some(query);
        if same_state && self.noted_projected != self.projected {
            redundant_hover_counter().increment();
            return false;
        }
        self.last_view = Some(view);
        self.last_category = Some(category);
        self.last_query = Some(query.to_owned());
        self.noted_projected = self.projected;
        self.noted_generation = generation;
        true
    }

    /// Records that the flyout document projection this note asked for has landed. Only the
    /// owner of the quoted view may call this: an unrelated projection must not make a
    /// pending hover look redundant. A failed rewrite never calls it, so the next hover
    /// retries instead of leaving the column closed.
    pub fn mark_projected(&mut self) {
        self.projected = self.projected.wrapping_add(1);
    }

    /// Forgets which view, category and query the last hover projected, without touching the
    /// pointer identity. Keyboard moves between categories (Left/Right) change the open category
    /// behind this note's back; the next rail hover must then project afresh, never be swallowed
    /// as redundant against a category the flyout no longer shows.
    pub fn forget_projection(&mut self) {
        self.last_view = None;
        self.last_category = None;
        self.last_query = None;
    }

    /// Invalidates a pending hover (pointer left the rail or the popup closed). The next hover
    /// on the same row is a fresh request and cannot be swallowed as redundant.
    pub fn cancel_hover(&mut self) {
        self.hover.cancel();
        self.hovered_slot = None;
        self.last_view = None;
        self.last_category = None;
        self.last_query = None;
    }

    /// Records the app row under the pointer, or `None` when the pointer is no longer over
    /// a selectable row. The pointer identity survives ordinary selection changes: arrow
    /// keys move the highlight, not the pointer.
    pub fn note_hover_slot(&mut self, slot: Option<usize>) {
        self.hovered_slot = slot;
    }

    /// The app row the pointer last occupied, if it is still over the list.
    #[must_use]
    pub fn hovered_slot(&self) -> Option<usize> {
        self.hovered_slot
    }

    /// Generation of the last noted hover, for stale-generation regression checks.
    #[must_use]
    pub fn hover_generation(&self) -> u64 {
        self.noted_generation
    }

    /// Records the device-pixel icon edge for the output the Start group opens
    /// on (derived via [`start_icon_device_px`]), so re-projections that carry
    /// no output in scope reuse it instead of guessing a scale.
    pub fn set_icon_device_px(&mut self, icon_device_px: u32) {
        self.icon_device_px = icon_device_px.max(1);
    }

    /// The device-pixel icon edge recorded by [`Self::set_icon_device_px`].
    #[must_use]
    pub fn icon_device_px(&self) -> u32 {
        self.icon_device_px.max(1)
    }
}

/// Identity of one flyout projection: the view, category, query and model generation the
/// flyout document was rewritten for. Presenting a document projected for a different
/// identity is exactly the stale first frame (previous category's rows/positions/size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartFlyoutContent {
    view: flamewm_shell_core::start_menu::StartView,
    category: StartCategory,
    query: String,
    generation: u64,
}

impl StartFlyoutContent {
    #[must_use]
    pub fn new(model: &StartModel, category: StartCategory, query: &str) -> Self {
        Self {
            view: model.view,
            category,
            query: query.to_owned(),
            generation: model.generation(),
        }
    }
}

/// Tracks what the flyout document was last projected for and what is currently mapped.
/// The flyout may only be presented when the document was rewritten for the live Start state,
/// so a category switch never shows the previous category's rows even while the surface stays
/// mapped across the rewrite.
#[derive(Debug, Default)]
pub struct StartFlyoutNote {
    projected: Option<StartFlyoutContent>,
    shown: Option<StartFlyoutContent>,
}

impl StartFlyoutNote {
    /// Whether the caller must unmap the flyout before rewriting its document for `next`.
    /// It never must: the rewrite and the reposition happen in one input turn, and
    /// [`Self::presentation`] refuses any identity that was not projected for the current
    /// state. Keeping the surface mapped across the rewrite removes the category-switch
    /// unmap/remap flash while still making a stale first frame impossible.
    #[must_use]
    pub fn is_stale(&self, _next: &StartFlyoutContent) -> bool {
        false
    }

    /// Records a completed flyout projection.
    pub fn mark_projected(&mut self, content: StartFlyoutContent) {
        self.projected = Some(content);
    }

    /// Row to present at, or `None` while the flyout must stay hidden: only a document
    /// projected for exactly `current`, with a rail row and content, may be shown.
    #[must_use]
    pub fn presentation(
        &self,
        current: &StartFlyoutContent,
        row: Option<usize>,
        has_content: bool,
    ) -> Option<usize> {
        if !has_content || self.projected.as_ref() != Some(current) {
            return None;
        }
        row
    }

    /// Records that `content` is now mapped.
    pub fn mark_shown(&mut self, content: &StartFlyoutContent) {
        self.shown = Some(content.clone());
    }

    /// Records that the flyout surface is unmapped.
    pub fn mark_hidden(&mut self) {
        self.shown = None;
    }

    /// Identity currently mapped, for regression checks on category switches.
    #[must_use]
    pub fn shown_content(&self) -> Option<&StartFlyoutContent> {
        self.shown.as_ref()
    }
}

/// Rail document projection: category rows, the optional All Programs button, the search
/// field and - while the query is non-empty - the search result list in place of the
/// categories. Search rows reuse the flyout slot ids inside the rail document; the flyout
/// surface stays closed while searching.
#[allow(clippy::too_many_arguments)]
pub fn project_start_rail(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
) -> Result<(), String> {
    project_start_rail_at(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
        loader,
        scroll_rows,
        START_ICON_PX,
    )
}

/// [`project_start_rail`] requesting search-result icons at `icon_device_px`
/// device pixels (see [`start_icon_device_px`]).
#[allow(clippy::too_many_arguments)]
pub fn project_start_rail_at(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
    icon_device_px: u32,
) -> Result<(), String> {
    crate::projection::project_start(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
    )?;
    if query.trim().is_empty() {
        return Ok(());
    }
    let rows = crate::projection::start_program_rows(model, category, query);
    project_app_window(document, &rows, scroll_rows, loader, icon_device_px)?;
    // The rail grows with the match count up to the eight visible slot rows; the CSS
    // max-height keeps the overflow scrollable inside the same column.
    let row_height = start_app_row_height(document).unwrap_or(0);
    let height = flamewm_shell_core::start_menu::start_menu_height(
        rows.len().min(START_APP_SLOT_COUNT),
        row_height,
        START_APP_SLOT_COUNT as u32 * row_height,
    ) as f32;
    document.size(
        crate::projection::START_SEARCH_RESULTS_NODE,
        START_COLUMN_WIDTH - START_PANEL_PADDING * 2.0,
        height,
    )
}

/// [`project_start_rail_at`] plus the open-category fill in one document pass: the rail
/// content is painted first, then the fill, so the fill keeps its final-state precedence
/// over the rail's own category paint. Callers that only need the fill on a delta keep
/// using [`project_open_category_fill`] directly.
#[allow(clippy::too_many_arguments)]
pub fn project_start_rail_with_category(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
    icon_device_px: u32,
    open_lit: bool,
) -> Result<(), String> {
    project_start_rail_at(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
        loader,
        scroll_rows,
        icon_device_px,
    )?;
    project_open_category_fill(document, category, open_lit)
}

/// Flyout document projection: the visible app/session window, its scroll thumb, and the
/// Power / Session block. `status_row` reserves the error line's row. Labels/visibility
/// immediate; icons cached-or-Flame-fallback with queued HIGH worker requests. Never resolves
/// on the caller thread.
#[allow(clippy::too_many_arguments)]
pub fn project_start_flyout(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
    status_row: bool,
) -> Result<(), String> {
    project_start_flyout_at(
        document,
        model,
        category,
        query,
        session,
        loader,
        scroll_rows,
        status_row,
        START_ICON_PX,
    )
}

/// [`project_start_flyout`] requesting app-row icons at `icon_device_px`
/// device pixels (see [`start_icon_device_px`]).
#[allow(clippy::too_many_arguments)]
pub fn project_start_flyout_at(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
    status_row: bool,
    icon_device_px: u32,
) -> Result<(), String> {
    // Search results are projected into the rail surface; the flyout keeps only category
    // entries (and the flat All Programs list), so it never becomes a second search column.
    let searching = !query.trim().is_empty();
    // Rows, not bare apps: All Programs interleaves letter headers, and every slot index maps
    // to one row so headers keep their place in scrolling and slot numbering.
    let rows = if searching {
        Vec::new()
    } else {
        crate::projection::start_program_rows(model, category, query)
    };
    document.visible("start-applications", !searching && !rows.is_empty())?;
    if !searching {
        project_app_window(document, &rows, scroll_rows, loader, icon_device_px)?;
    }
    // The Power / Session block belongs to THIS projection, so its visibility must land before
    // the row pitch is measured below. The live flyout document is reused across categories and
    // the previous projection hid these rows; measuring first finds no laid-out row, resolves a
    // zero pitch, and sizes the flyout to its padding only, leaving the first hover on Power
    // empty until the next projection (the click) measures the now-visible rows.
    project_start_power(document, model, category, query, *session)?;
    // The flyout is its own popup document: size its root to exactly its rows. The popup
    // measure clamps it to the work area and the list scrolls inside when capped.
    let app_rows = rows.len().min(START_APP_SLOT_COUNT);
    let row_height = start_app_row_height(document).unwrap_or(0);
    let app_height = flamewm_shell_core::start_menu::start_menu_height(
        app_rows,
        row_height,
        START_APP_SLOT_COUNT as u32 * row_height,
    ) as f32;
    let session_rows = flyout_session_rows(model, category, query, *session);
    let flyout_height = START_PANEL_BORDER * 2.0
        + START_PANEL_PADDING * 2.0
        + app_height
        + session_rows as f32 * row_height as f32
        + if status_row {
            START_STATUS_ROW_HEIGHT
        } else {
            0.0
        };
    document.position(START_FLYOUT_ROOT, 0.0, 0.0)?;
    document.size(START_FLYOUT_ROOT, START_COLUMN_WIDTH, flyout_height)?;
    Ok(())
}

/// Test/document helper: both Start surfaces projected into one document. Production always
/// projects each surface separately (`project_start_rail` + `project_start_flyout`).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn project_start_unified(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    loader: Option<&mut IconLoader>,
    scroll_rows: usize,
) -> Result<(), String> {
    // The loader belongs to whichever surface actually lists rows: the rail in search
    // mode, the flyout otherwise. The other surface is projected without it.
    let searching = !query.trim().is_empty();
    let (rail_loader, flyout_loader) = if searching {
        (loader, None)
    } else {
        (None, loader)
    };
    project_start_rail(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
        rail_loader,
        scroll_rows,
    )?;
    project_start_flyout(
        document,
        model,
        category,
        query,
        session,
        flyout_loader,
        scroll_rows,
        false,
    )
}

/// Wheel-tick projection: reads the row list once, then rewrites only the visible window through
/// the same helper the full projection uses. No icon-epoch bump and no rail rewrite.
#[allow(clippy::too_many_arguments)]
pub fn project_start_scroll(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    _session: &SessionCapabilities,
    _show_all_programs_button: bool,
    _show_search_box: bool,
    scroll_rows: usize,
    loader: Option<&mut IconLoader>,
) -> Result<usize, String> {
    project_start_scroll_at(
        document,
        model,
        category,
        query,
        _session,
        _show_all_programs_button,
        _show_search_box,
        scroll_rows,
        loader,
        START_ICON_PX,
    )
}

/// [`project_start_scroll`] requesting app-row icons at `icon_device_px`
/// device pixels (see [`start_icon_device_px`]).
#[allow(clippy::too_many_arguments)]
pub fn project_start_scroll_at(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    _session: &SessionCapabilities,
    _show_all_programs_button: bool,
    _show_search_box: bool,
    scroll_rows: usize,
    loader: Option<&mut IconLoader>,
    icon_device_px: u32,
) -> Result<usize, String> {
    let rows = crate::projection::start_program_rows(model, category, query);
    project_app_window(document, &rows, scroll_rows, loader, icon_device_px)
}

/// Sends the next queued background Start icon when none is in flight (see
/// `IconLoader::pump_prefetch`). Called after each Start window projection and each icon drain.
pub fn pump_start_prefetch(loader: &mut IconLoader) {
    loader.pump_prefetch(|name, px| cached_image(name, px, px).is_some());
}

/// Icon names of the application rows outside `first..last`, nearest the window first. One
/// outward walk from both window edges, so no sort is needed.
fn prefetch_names_outside(rows: &[ProgramRow<'_>], first: usize, last: usize) -> Vec<String> {
    let mut names = Vec::with_capacity(rows.len());
    let mut below = first.min(rows.len());
    let mut above = last.min(rows.len()).max(below);
    while below > 0 || above < rows.len() {
        if below > 0 {
            below -= 1;
            if let ProgramRow::App(application) = &rows[below] {
                names.push(application.icon_name.clone());
            }
        }
        if above < rows.len() {
            if let ProgramRow::App(application) = &rows[above] {
                names.push(application.icon_name.clone());
            }
            above += 1;
        }
    }
    names
}

/// Visible Start window: app rows with their icons and the scroll thumb. Returns the clamped
/// offset in rows.
#[allow(clippy::too_many_arguments)]
fn project_app_window(
    document: &mut impl UiDocumentAccess,
    rows: &[ProgramRow<'_>],
    scroll_rows: usize,
    mut loader: Option<&mut IconLoader>,
    icon_device_px: u32,
) -> Result<usize, String> {
    // Clamp here so the rows painted always match `start_scroll_rows` for slot mapping.
    let scroll_rows = crate::projection::start_scroll_step(
        scroll_rows,
        0,
        crate::projection::start_scroll_max(rows.len()),
    );
    let mut row_height = start_app_row_height(document).unwrap_or(0);
    // The previous projection may have hidden every app slot (an empty category), and a hidden row
    // has no layout box. The pitch then measures 0, `visible_window` yields an empty window, and the
    // rows stay hidden: a blank flyout that no later projection can recover from. Show the slots this
    // window needs so the next measurement lays them out.
    if row_height == 0 && !rows.is_empty() {
        let mut button_id = String::with_capacity("start-app-slot-".len() + 2);
        for slot in 1..=rows.len().min(START_APP_SLOT_COUNT) {
            button_id.clear();
            let _ = write!(button_id, "start-app-slot-{slot}");
            document.visible(&button_id, true)?;
        }
        row_height = start_app_row_height(document).unwrap_or(0);
    }
    // Zero is handled by the fallback below; a debug assert here contradicted that fallback and
    // would panic in debug builds whenever no row has a layout box yet.
    let (first, last) = if row_height == 0 {
        // Still unmeasurable: list the rows at the clamped offset instead of an empty window.
        (
            scroll_rows,
            (scroll_rows + START_APP_SLOT_COUNT).min(rows.len()),
        )
    } else {
        let scroll_px =
            u32::try_from(scroll_rows.saturating_mul(row_height as usize)).unwrap_or(u32::MAX);
        flamewm_shell_core::status::visible_window(
            rows.len(),
            row_height,
            (START_APP_SLOT_COUNT as u32).saturating_mul(row_height),
            scroll_px,
        )
    };
    let window = rows.get(first..last.min(rows.len())).unwrap_or_default();
    let id_capacity = "start-app-slot-".len() + 2;
    let (mut button_id, mut label_id, mut icon_id) = (
        String::with_capacity(id_capacity),
        String::with_capacity(id_capacity + "-label".len()),
        String::with_capacity(id_capacity + "-icon".len()),
    );
    for index in 0..START_APP_SLOT_COUNT {
        let slot = index + 1;
        button_id.clear();
        let _ = write!(button_id, "start-app-slot-{slot}");
        label_id.clear();
        let _ = write!(label_id, "start-app-slot-{slot}-label");
        icon_id.clear();
        let _ = write!(icon_id, "start-app-slot-{slot}-icon");
        match window.get(index) {
            // Header: letter as the row label, no icon. Slot nodes are reused, so no new ids are
            // needed; the click path maps header rows to no application.
            Some(ProgramRow::Header(letter)) => {
                let mut letter_buf = [0u8; 4];
                document.text_ref(&label_id, letter.encode_utf8(&mut letter_buf))?;
                document.visible(&button_id, true)?;
                clear_slot_icon(document, &icon_id, IconTarget::StartSlot(index as u8))?;
                document.visible(&icon_id, false)?;
                // Heading style: smaller bold accent letter (the hover fill is cleared by the highlight pass).
                document.font_size(&label_id, START_HEADER_FONT_PX)?;
                document.font_weight(&label_id, 700)?;
                document.foreground_clear(&label_id)?;
            }
            Some(ProgramRow::Session(action)) => {
                use flamewm_api::session::SessionAction;
                let name = match action {
                    SessionAction::Suspend => "Suspend",
                    SessionAction::Hibernate => "Hibernate",
                    SessionAction::Reboot => "Restart",
                    _ => "Shut Down",
                };
                document.text_ref(&label_id, name)?;
                document.visible(&button_id, true)?;
                clear_slot_icon(document, &icon_id, IconTarget::StartSlot(index as u8))?;
                document.visible(&icon_id, false)?;
                document.font_size(&label_id, START_ROW_FONT_PX)?;
                document.font_weight(&label_id, 500)?;
                document.foreground_clear(&label_id)?;
            }
            Some(ProgramRow::App(application)) => {
                document.text_ref(&label_id, &application.name)?;
                document.visible(&button_id, true)?;
                document.visible(&icon_id, true)?;
                document.font_size(&label_id, START_ROW_FONT_PX)?;
                document.font_weight(&label_id, 600)?;
                document.foreground_clear(&label_id)?;
                schedule_visible(
                    document,
                    &icon_id,
                    &mut loader.as_deref_mut(),
                    IconTarget::StartSlot(index as u8),
                    &application.icon_name,
                    icon_device_px,
                    icon_device_px,
                )?;
            }
            None => {
                document.text_ref(&label_id, "")?;
                document.visible(&button_id, false)?;
                clear_slot_icon(document, &icon_id, IconTarget::StartSlot(index as u8))?;
                document.visible(&icon_id, false)?;
            }
        }
    }
    // Background prefetch: the app rows outside the window, nearest first. Re-queued on every
    // window projection, so a scroll, category or search change re-prioritises the queue.
    if let Some(loader) = loader.as_deref_mut() {
        loader.set_prefetch(prefetch_names_outside(rows, first, last), icon_device_px);
        pump_start_prefetch(loader);
    }
    // Rows are projected; the flyout root is sized by `project_start_flyout` from the row count.
    let thumb_left =
        START_COLUMN_WIDTH - START_SCROLL_THUMB_WIDTH_PX - START_SCROLL_THUMB_RIGHT_INSET_PX;
    match start_scroll_thumb_geometry(
        rows.len(),
        scroll_rows,
        START_APP_SLOT_COUNT as f32 * row_height as f32,
    ) {
        Some((top, height)) => {
            document.size(START_SCROLL_THUMB, START_SCROLL_THUMB_WIDTH_PX, height)?;
            document.position(
                START_SCROLL_THUMB,
                thumb_left,
                START_SCROLL_TRACK_TOP_PX + top,
            )?;
            document.visible(START_SCROLL_THUMB, true)?;
        }
        None => document.visible(START_SCROLL_THUMB, false)?,
    }
    Ok(scroll_rows)
}

/// Power / Session block inside the flyout, which a scroll never changes.
fn project_start_power(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: SessionCapabilities,
) -> Result<(), String> {
    let show_session = query.trim().is_empty()
        && category == StartCategory::Power
        && model.view != flamewm_shell_core::start_menu::StartView::AllPrograms
        && crate::projection::session_available(session);
    document.visible("start-group-power", show_session)?;
    document.visible("start-session-lock", show_session && session.lock)?;
    document.visible("start-session-logout", show_session && session.logout)?;
    document.visible("start-session-suspend", show_session && session.suspend)?;
    document.visible("start-session-hibernate", show_session && session.hibernate)?;
    document.visible("start-session-reboot", show_session && session.reboot)?;
    document.visible("start-session-shutdown", show_session && session.shutdown)?;
    Ok(())
}

type StartHighlight = flamewm_shell_core::selection::Highlight;

/// Whether a document error is the `require_node` rejection of an absent node
/// (`"no node with id '<id>'"`). A node that is not in the document cannot be
/// showing the stale fill a clear targets, so for a clear-only pass the error
/// reads as already-clear; any other error still aborts the pass. This is the
/// crate's canonical helper: the app layer (`app/start_view.rs`) imports it
/// instead of mirroring it here. The match is anchored at both ends to the
/// exact producer format (prefix, quote-free id, closing quote, nothing
/// after), so a longer error that merely starts with the prefix is not
/// tolerated.
pub(crate) fn is_missing_node_error(message: &str) -> bool {
    message
        .strip_prefix("no node with id '")
        .and_then(|rest| rest.strip_suffix('\''))
        .is_some_and(|id| !id.contains('\''))
}

/// Paints one row from the projection-owned style: hover wash, keyboard
/// fill plus ring, or a full clear (fill and ring) when `highlight` is `None`.
fn paint_start_row(
    document: &mut impl UiDocumentAccess,
    node_id: &str,
    highlight: Option<StartHighlight>,
) -> Result<(), String> {
    paint_start_row_inner(document, node_id, highlight, false)
}

/// [`paint_start_row`] with optional tolerance for a missing node on the
/// *clear* writes only. When `tolerate_missing_clear` is set and
/// `highlight` is `None`, each clear write (background, then border) that
/// fails with the missing-node rejection is treated as already-clear and
/// the next write still runs (it fails the same way and is likewise
/// tolerated); any other error propagates. Paints (`Some`) always
/// propagate every error, so a caller that stores the painted highlight
/// only on `Ok` never records an unpainted row.
fn paint_start_row_inner(
    document: &mut impl UiDocumentAccess,
    node_id: &str,
    highlight: Option<StartHighlight>,
    tolerate_missing_clear: bool,
) -> Result<(), String> {
    let tolerate = tolerate_missing_clear && highlight.is_none();
    let fill = crate::projection::start_row_fill(highlight).unwrap_or(UiColor {
        a: 0,
        ..crate::projection::task_accent()
    });
    match document.background(node_id, fill) {
        Ok(()) => {}
        Err(error) if tolerate && is_missing_node_error(&error) => {}
        Err(error) => return Err(error),
    }
    let border = match crate::projection::start_row_ring(highlight) {
        Some(ring) => document.border(node_id, ring),
        None => document.border_clear(node_id),
    };
    match border {
        Ok(()) => Ok(()),
        Err(error) if tolerate && is_missing_node_error(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Paints one app slot; see `paint_start_row`.
fn paint_start_slot(
    document: &mut impl UiDocumentAccess,
    index: usize,
    slot_id: &mut String,
    highlight: Option<StartHighlight>,
) -> Result<(), String> {
    paint_start_slot_inner(document, index, slot_id, highlight, false)
}

/// [`paint_start_slot`] with the clear-tolerance of [`paint_start_row_inner`].
fn paint_start_slot_inner(
    document: &mut impl UiDocumentAccess,
    index: usize,
    slot_id: &mut String,
    highlight: Option<StartHighlight>,
    tolerate_missing_clear: bool,
) -> Result<(), String> {
    slot_id.clear();
    let _ = write!(slot_id, "start-app-slot-{}", index + 1);
    paint_start_row_inner(document, slot_id, highlight, tolerate_missing_clear)
}

/// Paints the highlighted Start row (keyboard or hover); every other row is cleared.
/// `None` means no selection, so all rows are cleared. Clear writes tolerate a
/// missing slot node (already clear, holding no tint to strand) so one absent
/// cleared slot cannot abort the pass before the highlighted row is painted;
/// the highlighted row's paint stays strict, so a missing highlighted node
/// still reports template drift.
pub fn project_start_highlight(
    document: &mut impl UiDocumentAccess,
    highlighted: Option<StartHighlight>,
) -> Result<(), String> {
    let highlighted_index = match highlighted {
        Some(StartHighlight::Keyboard(index) | StartHighlight::Hover(index)) => Some(index),
        None => None,
    };
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    for index in 0..START_APP_SLOT_COUNT {
        let row = (Some(index) == highlighted_index)
            .then_some(highlighted)
            .flatten();
        paint_start_slot_inner(document, index, &mut slot_id, row, true)?;
    }
    Ok(())
}

/// Paints (`lit`) or clears the rail fill of the open category. The highlight pass owns it:
/// while an app row holds the highlight the open category steps aside, so the Start menu shows
/// one hover or selection visual at a time. Non-missing-node errors propagate on both branches:
/// the app layer owns the painted-category cache and its reset on `Err`, and decides the retry
/// cadence across projection passes; this painter holds no retry state.
pub fn project_open_category_fill(
    document: &mut impl UiDocumentAccess,
    category: crate::start::StartCategory,
    lit: bool,
) -> Result<(), String> {
    let Some((name, _)) = crate::start::PRESENTATION_CATEGORIES
        .iter()
        .find(|(_, value)| *value == category)
    else {
        return Ok(());
    };
    let node = format!("start-category-{name}");
    if lit {
        // A missing node is a skipped paint, as for the delta paint-next in
        // `project_start_highlight_delta`: the category node is not on this
        // document (the flyout template carries no category rail), so there is
        // nothing to light. Returning `Err` would strand the app-layer caller,
        // which stores `painted_start_category` only on `Ok`, retrying the same
        // fill on every projection. Every other paint error still propagates.
        match document.background(&node, crate::projection::selected_row_wash()) {
            Ok(()) => {}
            Err(error) if is_missing_node_error(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
        match document.border(&node, crate::projection::selected_row_edge()) {
            Ok(()) => Ok(()),
            Err(error) if is_missing_node_error(&error) => Ok(()),
            Err(error) => Err(error),
        }?;
    } else {
        // Clear writes tolerate a missing node, as in `paint_start_row_inner`:
        // an absent node cannot stay lit, so it reads as already-clear. Without
        // this a missing category node makes every retry abort on the same
        // clear before the (re)paint below can run.
        match document.background_clear(&node) {
            Ok(()) => {}
            Err(error) if is_missing_node_error(&error) => {}
            Err(error) => return Err(error),
        }
        match document.border_clear(&node) {
            Ok(()) => Ok(()),
            Err(error) if is_missing_node_error(&error) => Ok(()),
            Err(error) => Err(error),
        }?;
    }
    Ok(())
}

/// Repaints only the rows whose highlight changed: the previous row is cleared and
/// the next one painted. Pointer hover used to rewrite all eight backgrounds per move.
/// The next row is repainted even when its index is unchanged, because ownership
/// may have changed (hover over the keyboard row is a no-op in the caller, but an
/// arrow step landing on the hovered row must swap the hover wash for the
/// keyboard fill and ring instead of stranding the old hover style). An
/// out-of-range next index paints nothing, mirroring `project_start_highlight`
/// (which clears every slot and reports `Ok`) and `project_start_session_delta`.
/// A missing next node is likewise a skipped paint, not an error: the row is
/// not displayed on this document, so returning `Err` would strand the caller
/// (which stores the painted highlight only on `Ok`) retrying the same paint
/// on every projection. Every other paint error still propagates.
pub fn project_start_highlight_delta(
    document: &mut impl UiDocumentAccess,
    previous: Option<usize>,
    next: Option<StartHighlight>,
) -> Result<(), String> {
    let next_index = match next {
        Some(StartHighlight::Keyboard(index) | StartHighlight::Hover(index)) => Some(index),
        None => None,
    };
    if previous.is_none() && next.is_none() {
        return Ok(());
    }
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    if let Some(previous) = previous.filter(|index| Some(*index) != next_index) {
        // Clear-only tolerance: the previous row's node may be absent after a
        // document rewrite, in which case there is no stale fill to clear and
        // the paint of the next row must still run. The paint below tolerates
        // a missing next node (skip with `Ok`, see the doc comment); only
        // non-missing-node paint errors propagate.
        paint_start_slot_inner(document, previous, &mut slot_id, None, true)?;
    }
    if let Some(index) = next_index.filter(|index| *index < START_APP_SLOT_COUNT) {
        // Missing next node = row not displayed (see doc comment): skip the
        // paint with `Ok` so the caller can store the highlight instead of
        // retrying this same `Err` on every projection.
        match paint_start_slot(document, index, &mut slot_id, next) {
            Ok(()) => {}
            Err(error) if is_missing_node_error(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// [`project_start_highlight_delta`] plus the open-category fill in one rail document
/// pass: the highlight is written first, then an optional stale-category clear, then the
/// fill, preserving the exact write order the separate borrows used. Callers use this
/// only when both writes target the same rail document; a flyout highlight keeps its own
/// borrow and [`project_open_category_fill`] runs on the rail separately.
pub fn project_start_highlight_and_category_fill(
    document: &mut impl UiDocumentAccess,
    previous: Option<usize>,
    next: Option<StartHighlight>,
    stale_category: Option<StartCategory>,
    category: StartCategory,
    open_lit: bool,
) -> Result<(), String> {
    project_start_highlight_delta(document, previous, next)?;
    if let Some(stale_category) = stale_category {
        // Clear-only: an absent stale node cannot stay lit, so it reads as already
        // cleared and the fill below still runs; every other clear error propagates.
        if let Err(error) = project_open_category_fill(document, stale_category, false) {
            if !is_missing_node_error(&error) {
                return Err(error);
            }
        }
    }
    project_open_category_fill(document, category, open_lit)
}

/// Session-row node ids in `SessionRow` order (lock, logout, suspend, hibernate,
/// reboot, shutdown); the index into this array is `SessionRow::index()`, which is
/// what the caller passes, since the row type stays private to the app module.
const START_SESSION_ROWS: [&str; 6] = [
    "start-session-lock",
    "start-session-logout",
    "start-session-suspend",
    "start-session-hibernate",
    "start-session-reboot",
    "start-session-shutdown",
];

/// Repaints only the session rows whose highlight changed, mirroring
/// `project_start_highlight_delta`: the previous row is cleared and the next one
/// painted from its kind. The next row is repainted even when its index is
/// unchanged, so a hover/keyboard kind swap on the same row cannot strand the
/// old style. `previous` is the highlight last painted by the caller;
/// `None`/`None` writes nothing. A missing next node (or an out-of-range next
/// index) skips the paint with `Ok`, as in `project_start_highlight_delta`.
pub fn project_start_session_delta(
    document: &mut impl UiDocumentAccess,
    previous: Option<StartHighlight>,
    next: Option<StartHighlight>,
) -> Result<(), String> {
    let index_of = |highlight: Option<StartHighlight>| match highlight {
        Some(StartHighlight::Keyboard(index) | StartHighlight::Hover(index)) => Some(index),
        None => None,
    };
    let (previous_index, next_index) = (index_of(previous), index_of(next));
    if previous.is_none() && next.is_none() {
        return Ok(());
    }
    if let Some(previous) = previous_index.filter(|index| Some(*index) != next_index) {
        if let Some(node_id) = START_SESSION_ROWS.get(previous) {
            // Clear-only tolerance, as in `project_start_highlight_delta`:
            // a missing previous node reads as already-clear.
            paint_start_row_inner(document, node_id, None, true)?;
        }
    }
    if let Some(index) = next_index {
        if let Some(node_id) = START_SESSION_ROWS.get(index) {
            // Missing next node = row not displayed, as in
            // `project_start_highlight_delta`: skip with `Ok` instead of
            // stranding the caller retrying the same `Err`; any other
            // paint error still propagates.
            match paint_start_row(document, node_id, next) {
                Ok(()) => {}
                Err(error) if is_missing_node_error(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_projection::tests::*;

    #[test]
    fn flyout_bottom_never_passes_the_gap_the_rail_keeps_above_the_panel() {
        let work_area = flamewm_api::Rect::new(0, 0, 1350, 700);
        for scale in [1.0, 1.25, 2.0] {
            let rail = flamewm_api::Rect::new(8, 700 - 8 - 234, 255, 234);
            let flyout = flamewm_api::Size::new(255, 400);
            let rect = start_flyout_rect(rail, scale, Some(3), flyout, work_area, START_FLYOUT_GAP)
                .expect("flyout placed");
            assert_eq!(rect.bottom(), rail.bottom(), "scale {scale}");
        }
    }

    #[test]
    fn flyout_rect_sits_right_of_the_rail_and_top_aligns_with_the_hovered_row() {
        let rail = flamewm_api::Rect::new(100, 100, 255, 234);
        let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
        let rect = start_flyout_rect(
            rail,
            1.0,
            Some(3),
            flamewm_api::Size::new(255, 200),
            work_area,
            START_FLYOUT_GAP,
        )
        .expect("flyout placed");
        assert_eq!(rect.x, rail.right() + START_FLYOUT_GAP as i32);
        assert_eq!(
            rect.y,
            rail.y + 1 + START_PANEL_PADDING as i32 + 3 * START_CATEGORY_ROW_HEIGHT as i32,
            "top-aligned with the hovered category row"
        );
        assert_eq!((rect.width, rect.height), (255, 200));
    }

    #[test]
    fn flyout_top_offset_follows_the_core_row_height() {
        let rail = flamewm_api::Rect::new(100, 100, 255, 234);
        let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
        let top = |row| {
            start_flyout_rect(
                rail,
                1.0,
                Some(row),
                flamewm_api::Size::new(255, 100),
                work_area,
                START_FLYOUT_GAP,
            )
            .expect("flyout placed")
            .y
        };
        assert_eq!(
            top(3) - top(0),
            flamewm_shell_core::start_menu::start_menu_height(
                3,
                START_CATEGORY_ROW_HEIGHT as u32,
                u32::MAX
            ) as i32
        );
    }

    #[test]
    fn flyout_rect_flips_left_when_the_right_side_has_no_room() {
        let rail = flamewm_api::Rect::new(1000, 100, 255, 234);
        let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
        let rect = start_flyout_rect(
            rail,
            1.0,
            Some(0),
            flamewm_api::Size::new(255, 200),
            work_area,
            START_FLYOUT_GAP,
        )
        .expect("flyout placed");
        assert_eq!(rect.x, rail.x - 255 - START_FLYOUT_GAP as i32);
        assert!(
            rect.right() <= rail.x,
            "flipped flyout stays left of the rail"
        );
    }

    #[test]
    fn flyout_is_hidden_without_an_open_category() {
        let model = StartModel::new(Vec::new());
        let session = SessionCapabilities::default();
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::All, "", &session),
            None
        );
        assert_eq!(
            start_flyout_rect(
                flamewm_api::Rect::new(0, 0, 255, 234),
                1.0,
                None,
                flamewm_api::Size::new(255, 200),
                flamewm_api::Rect::new(0, 0, 1350, 597),
                START_FLYOUT_GAP,
            ),
            None
        );
        // Search results live in the rail, so a typed query never opens the flyout.
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::All, "calc", &session),
            None
        );
        // All Programs still keeps its flyout even with no category selected.
        let mut all_programs = model;
        all_programs.view = flamewm_shell_core::start_menu::StartView::AllPrograms;
        assert_eq!(
            start_flyout_row_index(&all_programs, StartCategory::All, "", &session),
            Some(0)
        );
    }

    #[test]
    fn flyout_rows_survive_an_empty_category_projected_before_them() {
        // Regression: an empty category hides every app slot. The next category's row pitch then
        // measured 0 (no laid-out row), the window came out empty, and its rows stayed hidden.
        let model = StartModel::new(vec![
            start_test_app("org.example.chess", "Chess", "Game"),
            start_test_app("org.example.gimp", "GIMP", "Graphics"),
        ]);
        let session = SessionCapabilities::default();
        let mut doc = FakeDoc::default();
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Internet,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("the empty category projects");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&false));
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Games,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("the populated category projects");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&true));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Chess")
        );
        assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
    }

    #[test]
    fn flyout_note_never_presents_a_projection_for_another_category() {
        let model = StartModel::new(vec![
            start_test_app("org.example.chess", "Chess", "Game"),
            start_test_app("org.example.gimp", "GIMP", "Graphics"),
        ]);
        let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
        let mut note = StartFlyoutNote::default();
        note.mark_projected(games.clone());
        assert_eq!(note.presentation(&games, Some(1), true), Some(1));
        note.mark_shown(&games);

        let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
        assert!(
            !note.is_stale(&graphics),
            "the document is rewritten in place; presentation gates the stale frame"
        );
        assert_eq!(
            note.presentation(&graphics, Some(2), true),
            None,
            "the previous category's projection must never be presented"
        );

        note.mark_projected(graphics.clone());
        assert_eq!(note.presentation(&graphics, Some(2), true), Some(2));
        assert_eq!(
            note.presentation(&graphics, Some(2), false),
            None,
            "an empty flyout stays hidden"
        );
        assert_eq!(
            note.presentation(&graphics, None, true),
            None,
            "no rail row keeps the flyout hidden"
        );
    }

    #[test]
    fn hidden_empty_category_shifts_the_flyout_row_index() {
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        let session = SessionCapabilities::default();
        // Development is empty and hidden, so Games is the first rail row.
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::Games, "", &session),
            Some(0)
        );
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::Utilities, "", &session),
            Some(1)
        );
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::Development, "", &session),
            None,
            "a category the rail hides has no flyout row"
        );
    }

    #[test]
    fn flyout_content_requires_rows_or_session_actions() {
        let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
        let session = SessionCapabilities::default();
        assert!(start_flyout_has_content(
            &model,
            StartCategory::Games,
            "",
            &session
        ));
        assert!(!start_flyout_has_content(
            &model,
            StartCategory::Graphics,
            "",
            &session
        ));
        assert!(!start_flyout_has_content(
            &model,
            StartCategory::All,
            "",
            &session
        ));
        let power_session = SessionCapabilities {
            shutdown: true,
            ..SessionCapabilities::default()
        };
        assert!(start_flyout_has_content(
            &model,
            StartCategory::Power,
            "",
            &power_session
        ));
    }

    #[test]
    fn hibernate_capability_projects_its_session_row() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(Vec::new());
        let session = SessionCapabilities {
            hibernate: true,
            ..SessionCapabilities::default()
        };
        assert!(start_flyout_has_content(
            &model,
            StartCategory::Power,
            "",
            &session
        ));
        let mut doc = FakeDoc::default();
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Power,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("projects");
        assert_eq!(doc.visible.get("start-group-power"), Some(&true));
        assert_eq!(doc.visible.get("start-session-hibernate"), Some(&true));
        assert_eq!(doc.visible.get("start-session-suspend"), Some(&false));
    }

    #[test]
    fn reused_flyout_replaces_rows_when_switching_between_categories() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.web", "Browser", "Network"),
            start_test_app("org.example.monitor", "Monitor", "System"),
        ]);
        let session = SessionCapabilities {
            lock: true,
            logout: true,
            shutdown: true,
            ..SessionCapabilities::default()
        };
        let mut doc = FakeDoc::default();
        for (category, label) in [
            (StartCategory::Utilities, Some("Calculator")),
            (StartCategory::Power, None),
            (StartCategory::Internet, Some("Browser")),
            (StartCategory::System, Some("Monitor")),
            (StartCategory::Power, None),
            (StartCategory::Utilities, Some("Calculator")),
        ] {
            project_start_flyout(&mut doc, &model, category, "", &session, None, 0, false)
                .expect("each category projects into the same flyout");
            assert_eq!(doc.visible.get("start-app-slot-1"), Some(&label.is_some()));
            assert_eq!(
                doc.texts.get("start-app-slot-1-label").map(String::as_str),
                Some(label.unwrap_or(""))
            );
            assert_eq!(doc.visible.get("start-group-power"), Some(&label.is_none()));
            assert_eq!(
                doc.visible.get("start-session-lock"),
                Some(&label.is_none())
            );
        }
    }

    #[test]
    fn first_power_hover_from_another_category_projects_the_same_flyout_as_the_click() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
        let session = SessionCapabilities {
            lock: true,
            logout: true,
            shutdown: true,
            ..SessionCapabilities::default()
        };
        // One live flyout document is reused across categories: a hover reprojects into the
        // document the previous category left (its Power / Session rows still hidden), it is
        // never a freshly loaded document.
        let mut doc = FakeDoc::default();
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Games,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("the previous category projects");
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Power,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("the first Power hover projects");
        let flyout = |doc: &FakeDoc| {
            let mut visible: Vec<(String, bool)> =
                doc.visible.iter().map(|(id, v)| (id.clone(), *v)).collect();
            visible.sort();
            (visible, doc.sizes.get(START_FLYOUT_ROOT).copied())
        };
        let hover = flyout(&doc);
        // Clicking the same category reprojects the same state.
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Power,
            "",
            &session,
            None,
            0,
            false,
        )
        .expect("the click reprojects");
        assert_eq!(
            hover,
            flyout(&doc),
            "a hover and a click on Power / Session must produce the same flyout nodes"
        );
        let empty_height = START_PANEL_BORDER * 2.0 + START_PANEL_PADDING * 2.0;
        let height = hover.1.expect("the flyout root is sized").1;
        assert!(
            height > empty_height,
            "Power / Session must not be sized to an empty column"
        );
        assert_eq!(doc.visible.get("start-group-power"), Some(&true));
        assert_eq!(doc.visible.get("start-session-lock"), Some(&true));
        assert_eq!(doc.visible.get("start-session-shutdown"), Some(&true));
    }

    #[test]
    fn rail_projection_hides_empty_categories() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
        let doc = project_start_doc(&model, StartCategory::All, "");
        assert_eq!(doc.visible.get("start-category-games"), Some(&true));
        assert_eq!(doc.visible.get("start-category-development"), Some(&false));
        assert_eq!(doc.visible.get("start-category-utilities"), Some(&false));
        assert_eq!(doc.visible.get("start-category-favorites"), Some(&false));
        assert_eq!(doc.visible.get("start-category-power"), Some(&false));
    }

    #[test]
    fn async_start_submenu_hides_empty_slots() {
        let _guard = icon_test_lock().lock();
        let doc = project_start_doc(&StartModel::new(Vec::new()), StartCategory::All, "");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&false));
    }

    #[test]
    fn search_replaces_the_rail_with_matches_and_hides_the_flyout() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        let session = SessionCapabilities::default();
        let doc = project_start_doc(&model, StartCategory::Games, "calc");
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Calculator"),
            "search ignores the selected category"
        );
        assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
        assert_eq!(
            doc.visible.get("start-categories"),
            Some(&false),
            "the result list replaces the category rail"
        );
        assert_eq!(doc.visible.get("start-search-results"), Some(&true));
        assert_eq!(doc.visible.get("start-group-power"), Some(&false));
        // No second popup column while searching.
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::Games, "calc", &session),
            None
        );
        assert!(!start_flyout_has_content(
            &model,
            StartCategory::Games,
            "calc",
            &session
        ));
        let content = StartFlyoutContent::new(&model, StartCategory::Games, "calc");
        let mut note = StartFlyoutNote::default();
        note.mark_projected(content.clone());
        assert_eq!(
            note.presentation(
                &content,
                start_flyout_row_index(&model, StartCategory::Games, "calc", &session),
                start_flyout_has_content(&model, StartCategory::Games, "calc", &session),
            ),
            None,
            "a search projection is never presented in the flyout"
        );

        // Empty query: the category rail is back and the flyout owns the category list.
        let doc = project_start_doc(&model, StartCategory::Games, "");
        assert_eq!(doc.visible.get("start-categories"), Some(&true));
        assert_eq!(doc.visible.get("start-search-results"), Some(&false));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Chess")
        );
        assert_eq!(
            start_flyout_row_index(&model, StartCategory::Games, "", &session),
            Some(0)
        );
    }

    #[test]
    fn start_click_slot_maps_to_the_projected_row() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        let doc = project_start_doc(&model, StartCategory::Games, "calc");
        let projected = doc.texts.get("start-app-slot-1-label").cloned();
        assert_eq!(
            crate::projection::start_application_name_for_slot(
                &model,
                StartCategory::Games,
                "calc",
                0
            ),
            projected,
            "click on slot 1 launches the row that was projected"
        );
    }

    #[test]
    fn empty_query_restores_selected_category_view() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        let doc = project_start_doc(&model, StartCategory::Games, "");
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Chess")
        );
        assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
        assert_eq!(doc.visible.get("start-categories"), Some(&true));
    }

    #[test]
    fn flyout_surface_is_sized_from_content_not_a_fixed_height() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(
            (1..=4)
                .map(|n| {
                    start_test_app(
                        &format!("org.example.app{n:02}"),
                        &format!("App{n:02}"),
                        "Utility",
                    )
                })
                .collect(),
        );
        let doc = project_start_doc(&model, StartCategory::Utilities, "");
        // The flyout is its own surface: 1px outline + 5px padding top/bottom + four 36px rows.
        assert_eq!(doc.sizes.get("start-flyout"), Some(&(255.0, 156.0)));
        let closed = project_start_doc(&model, StartCategory::All, "");
        // No rows: only the outline and the two 5px padding bands. The surface stays hidden at runtime.
        assert_eq!(closed.sizes.get("start-flyout"), Some(&(255.0, 12.0)));
        let css = include_str!("../../../../ui/shell/flamewm.css");
        let rule = |selector: &str| -> &str {
            let start = css
                .find(&format!("{selector} {{"))
                .unwrap_or_else(|| panic!("missing rule {selector}"));
            let end = css[start..].find('}').expect("rule end") + start;
            &css[start..end]
        };
        assert!(!rule(".start-menu").contains("height:420px"));
        assert!(rule(".start-flyout").contains("max-height:100%"));
    }

    #[test]
    fn error_status_row_grows_the_flyout() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(Vec::new());
        let mut doc = FakeDoc::default();
        project_start_flyout(
            &mut doc,
            &model,
            StartCategory::Games,
            "",
            &SessionCapabilities::default(),
            None,
            0,
            true,
        )
        .expect("projects");
        assert_eq!(
            doc.sizes.get("start-flyout"),
            Some(&(255.0, 12.0 + START_STATUS_ROW_HEIGHT)),
            "the error line gets its own row"
        );
    }

    #[test]
    fn start_view_note_gates_redundant_hover_only_after_a_projection() {
        use flamewm_shell_core::start_menu::StartView;
        let mut note = StartViewNote::default();
        assert!(note.note_start_view(StartView::Categories, StartCategory::All, ""));
        // No flyout document landed: the same row must be retried, not deduplicated away.
        assert!(note.note_start_view(StartView::Categories, StartCategory::All, ""));
        note.mark_projected();
        assert!(!note.note_start_view(StartView::Categories, StartCategory::All, ""));
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        note.mark_projected();
        assert!(note.note_start_view(StartView::AllPrograms, StartCategory::Games, ""));
    }

    #[test]
    fn fast_cross_category_hover_presents_only_the_final_row() {
        use flamewm_shell_core::start_menu::StartView;
        let model = StartModel::new(vec![
            start_test_app("org.example.chess", "Chess", "Game"),
            start_test_app("org.example.gimp", "GIMP", "Graphics"),
        ]);
        let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
        let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
        let session = SessionCapabilities::default();
        let games_row = start_flyout_row_index(&model, StartCategory::Games, "", &session);
        let graphics_row = start_flyout_row_index(&model, StartCategory::Graphics, "", &session);
        assert_ne!(games_row, graphics_row, "two distinct rail rows");

        let mut view_note = StartViewNote::default();
        let mut flyout = StartFlyoutNote::default();
        // Three rapid hovers, each with its own projection. The last one must own the surface.
        for category in [
            StartCategory::Games,
            StartCategory::Graphics,
            StartCategory::Games,
        ] {
            assert!(view_note.note_start_view(StartView::Categories, category, ""));
            view_note.mark_projected();
            flyout.mark_projected(StartFlyoutContent::new(&model, category, ""));
        }
        // A stale generation from an earlier row can never be presented.
        flyout.mark_shown(&graphics);
        assert_eq!(flyout.presentation(&graphics, graphics_row, true), None);
        assert_eq!(flyout.presentation(&games, games_row, true), games_row);
        flyout.mark_shown(&games);
        assert_eq!(flyout.shown_content(), Some(&games));
        assert_eq!(flyout.presentation(&games, games_row, true), games_row);
    }

    #[test]
    fn cancelled_hover_forces_a_fresh_projection_on_reentry() {
        use flamewm_shell_core::start_menu::StartView;
        let mut note = StartViewNote::default();
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        note.mark_projected();
        assert!(!note.note_start_view(StartView::Categories, StartCategory::Games, ""));

        let last = note.hover_generation();
        note.cancel_hover();
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        assert!(
            note.hover_generation() > last,
            "re-entry is a new hover generation"
        );
        // With no projection for the re-entry, a second motion still retries.
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        note.mark_projected();
        assert!(!note.note_start_view(StartView::Categories, StartCategory::Games, ""));
    }

    #[test]
    fn flyout_rewrite_keeps_the_surface_mapped_until_presentation() {
        let model = StartModel::new(vec![
            start_test_app("org.example.chess", "Chess", "Game"),
            start_test_app("org.example.gimp", "GIMP", "Graphics"),
        ]);
        let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
        let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
        let mut note = StartFlyoutNote::default();
        note.mark_projected(games.clone());
        note.mark_shown(&games);
        assert!(
            !note.is_stale(&graphics),
            "no unmap/remap flash between categories"
        );
        assert_eq!(
            note.presentation(&graphics, Some(1), true),
            None,
            "the old document is not presented for the new identity"
        );
        note.mark_projected(graphics.clone());
        assert_eq!(note.presentation(&graphics, Some(1), true), Some(1));
    }

    #[test]
    fn popup_roles_are_distinct() {
        let roles = [
            flamewm_ui_x11::SurfaceRole::PopupMenu,
            flamewm_ui_x11::SurfaceRole::DropdownMenu,
        ];
        assert_ne!(roles[0], roles[1]);
        let _ = flamewm_ui_x11::SurfaceRole::Dock;
    }
}

#[cfg(test)]
mod start_selection_tests {
    use flamewm_shell_core::selection::ListSelection;

    #[test]
    fn selection_clamps_to_visible_rows() {
        let mut state = ListSelection::default();
        state.step(1, 3);
        assert_eq!(state.highlighted(), Some(0));
        state.step(1, 3);
        state.step(1, 3);
        state.step(1, 3);
        assert_eq!(state.highlighted(), Some(2));
        state.step(-1, 0);
        assert_eq!(state.highlighted(), None, "empty list clears the highlight");
    }
}

#[cfg(test)]
mod start_scroll_tests {
    use super::*;
    use crate::async_projection::tests::*;

    use crate::projection::{start_application_name_for_slot, start_scroll_max, start_scroll_step};

    fn numbered_apps(count: usize, category: &str) -> StartModel {
        StartModel::new(
            (1..=count)
                .map(|n| {
                    start_test_app(
                        &format!("org.example.app{n:02}"),
                        &format!("App{n:02}"),
                        category,
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn scroll_offset_clamps_to_row_range() {
        assert_eq!(start_scroll_max(0), 0);
        assert_eq!(start_scroll_max(8), 0);
        assert_eq!(start_scroll_max(11), 3);
        assert_eq!(start_scroll_step(0, -3, 3), 0, "wheel up at top stays at 0");
        assert_eq!(start_scroll_step(1, 3, 3), 3, "wheel down clamps to max");
        assert_eq!(
            start_scroll_step(3, 3, 3),
            3,
            "wheel down at bottom stays at max"
        );
        assert_eq!(
            start_scroll_step(5, 0, 2),
            2,
            "stale offset after list shrinks"
        );
    }

    #[test]
    fn projected_rows_and_slot_mapping_follow_the_offset() {
        let _guard = icon_test_lock().lock();
        let model = numbered_apps(12, "Utility");
        let doc = {
            let mut doc = FakeDoc::default();
            project_start_unified(
                &mut doc,
                &model,
                StartCategory::Utilities,
                "",
                &SessionCapabilities::default(),
                false,
                false,
                None,
                3,
            )
            .expect("projects");
            doc
        };
        for slot in 0..START_APP_SLOT_COUNT {
            let label = format!("start-app-slot-{}-label", slot + 1);
            let expected =
                start_application_name_for_slot(&model, StartCategory::Utilities, "", slot + 3);
            assert_eq!(
                doc.texts.get(&label).cloned(),
                expected,
                "slot {slot} at offset 3"
            );
        }
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Utilities, "", 3).as_deref(),
            Some("App04")
        );
    }

    #[test]
    fn oversized_offset_is_clamped_when_projected() {
        let _guard = icon_test_lock().lock();
        let model = numbered_apps(12, "Utility");
        let mut doc = FakeDoc::default();
        project_start_unified(
            &mut doc,
            &model,
            StartCategory::Utilities,
            "",
            &SessionCapabilities::default(),
            false,
            false,
            None,
            99,
        )
        .expect("projects");
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("App05"),
            "offset 99 clamps to 12 - 8 = 4 rows"
        );
        assert_eq!(
            doc.texts.get("start-app-slot-8-label").map(String::as_str),
            Some("App12")
        );
    }

    #[test]
    fn favorites_offset_maps_to_the_favorite_row() {
        let _guard = icon_test_lock().lock();
        let mut model = numbered_apps(12, "Utility");
        model.set_favorites((1..=10).map(|n| format!("org.example.app{n:02}")).collect());
        let mut doc = FakeDoc::default();
        project_start_unified(
            &mut doc,
            &model,
            StartCategory::Favorites,
            "",
            &SessionCapabilities::default(),
            false,
            false,
            None,
            2,
        )
        .expect("projects");
        let projected = doc.texts.get("start-app-slot-1-label").cloned();
        assert_eq!(
            start_application_name_for_slot(&model, StartCategory::Favorites, "", 2),
            projected
        );
        let app =
            crate::projection::start_application_for_slot(&model, StartCategory::Favorites, "", 2)
                .expect("third favorite");
        assert!(model.favorites().iter().any(|id| id == app.as_str()));
        assert_ne!(
            projected.as_deref(),
            Some("App01"),
            "offset skips the first favorite"
        );
    }

    #[test]
    fn favorite_rows_have_no_star_slot_and_keep_their_launch_action() {
        const FLYOUT_HTML: &str = include_str!("../../../../ui/shell/start-flyout.html");
        let _guard = icon_test_lock().lock();
        let mut model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        model.set_favorites(vec!["org.example.chess".into()]);
        let doc = project_start_doc(&model, StartCategory::All, "c");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&true));
        assert_eq!(doc.visible.get("start-app-slot-2"), Some(&true));
        assert!(!doc.visible.contains_key("start-fav-slot-1"));
        assert!(!FLYOUT_HTML.contains("start-fav-"));
        assert!(FLYOUT_HTML.contains("data-action=\"start.app.1\""));
    }

    #[test]
    fn favorites_category_is_listed_only_while_it_has_favorites() {
        let _guard = icon_test_lock().lock();
        let mut model = StartModel::new(vec![start_test_app(
            "org.example.calc",
            "Calculator",
            "Utility",
        )]);
        let doc = project_start_doc(&model, StartCategory::All, "");
        assert_eq!(doc.visible.get("start-category-favorites"), Some(&false));
        model.set_favorites(vec!["org.example.calc".into()]);
        let doc = project_start_doc(&model, StartCategory::All, "");
        assert_eq!(doc.visible.get("start-category-favorites"), Some(&true));
    }
}

#[cfg(test)]
mod scroll_thumb_tests {
    use super::*;

    #[test]
    fn scroll_thumb_hidden_when_rows_fit_and_tracks_offset() {
        assert_eq!(start_scroll_thumb_geometry(4, 0, 288.0), None);
        assert_eq!(start_scroll_thumb_geometry(0, 0, 288.0), None);
        let (top, height) = start_scroll_thumb_geometry(16, 0, 288.0).expect("scrolls");
        assert_eq!((top, height), (0.0, 144.0));
        let (top_end, _) = start_scroll_thumb_geometry(16, 8, 288.0).expect("scrolls");
        assert!((top_end - 144.0).abs() < 1e-3);
        let (_, tiny) = start_scroll_thumb_geometry(1000, 0, 288.0).expect("scrolls");
        assert_eq!(tiny, START_SCROLL_MIN_THUMB_PX);
    }
}

#[cfg(test)]
mod markup_tests {
    const START_HTML: &str = include_str!("../../../../ui/shell/start.html");
    const FLYOUT_HTML: &str = include_str!("../../../../ui/shell/start-flyout.html");

    /// Every node the All Programs projection writes by name must exist in the markup, or the
    /// projection fails at runtime with a missing-node error.
    #[test]
    fn start_markup_declares_all_programs_nodes_by_projected_name() {
        let names = [
            "start-view-toggle-label",
            "start-view-chevron-left",
            "start-view-chevron-right",
            "start-view-toggle",
            "start-categories",
            "start-search-results",
            "start-scroll-thumb",
        ];
        for name in names {
            assert!(
                START_HTML.contains(&format!("id=\"{name}\"")),
                "missing node {name}"
            );
        }
        for name in ["start-applications", "start-list", "start-flyout"] {
            assert!(
                FLYOUT_HTML.contains(&format!("id=\"{name}\"")),
                "missing flyout node {name}"
            );
        }
        // Search rows are drawn in the rail document with the same slot ids as the flyout.
        for slot in 1..=crate::async_projection::START_APP_SLOT_COUNT {
            for suffix in ["", "-label", "-icon"] {
                let id = format!("id=\"start-app-slot-{slot}{suffix}\"");
                assert!(FLYOUT_HTML.contains(&id), "missing flyout {id}");
                assert!(START_HTML.contains(&id), "missing rail search {id}");
            }
        }
        assert!(START_HTML.contains("data-action=\"start.view.toggle\""));
        assert!(START_HTML.contains("data-action=\"start.app.1\""));
    }

    /// The static rail markup must list categories in the same order as the computed
    /// presentation table, so hiding empty rows leaves the computed order.
    #[test]
    fn start_markup_lists_categories_in_presentation_order() {
        let mut last = 0;
        for (name, _) in crate::start::PRESENTATION_CATEGORIES {
            let id = format!("id=\"start-category-{name}\"");
            let at = START_HTML
                .find(&id)
                .unwrap_or_else(|| panic!("missing {id}"));
            assert!(at >= last, "category {name} is out of presentation order");
            last = at;
        }
    }
}
