//! Start menu projection: unified start view, highlight and view notes.
use super::*;
use crate::projection::ProgramRow;

/// Pixel height of one Start application row in the virtual list.
const START_APP_ROW_HEIGHT: u32 = 36;
/// KDE-style rail geometry. The CSS uses the same numbers; the projection sizes the one Start
/// surface from them so the popup is exactly as tall as its content until the work-area cap.
pub const START_COLUMN_WIDTH: f32 = 255.0;
pub const START_FLYOUT_GAP: f32 = 8.0;
pub const START_CATEGORY_ROW_HEIGHT: f32 = 32.0;
pub const START_SEARCH_HEIGHT: f32 = 45.0;
pub const START_PANEL_PADDING: f32 = 5.0;
/// Label size for application rows, and the smaller accent size for letter headers.
const START_ROW_FONT_PX: f32 = 12.0;
const START_HEADER_FONT_PX: f32 = 11.0;
/// Projected scroll thumb: a 3px bar on the right edge of the slot track (px from pane origin).
const START_SCROLL_THUMB: &str = "start-scroll-thumb";
const START_SCROLL_TRACK_TOP_PX: f32 = 5.0;
const START_SCROLL_THUMB_WIDTH_PX: f32 = 3.0;
const START_SCROLL_THUMB_RIGHT_INSET_PX: f32 = 4.0;
const START_SCROLL_MIN_THUMB_PX: f32 = 24.0;
/// Content pane node: the flyout column beside the category rail.
const START_CONTENT_PANE: &str = "start-content-pane";

/// `(left, width, height)` of the Start flyout for the active view. The rail keeps its 255px
/// column; All Programs and search stay in the flyout, so the frame never spans the rail.
#[must_use]
pub fn start_content_frame(_all_programs: bool) -> (f32, f32, f32) {
    (
        START_COLUMN_WIDTH + START_FLYOUT_GAP,
        START_COLUMN_WIDTH,
        START_APP_SLOT_COUNT as f32 * START_APP_ROW_HEIGHT as f32,
    )
}

/// Whether a rail category is listed: Favorites needs a star, Power needs a session capability.
fn category_visible(
    category: StartCategory,
    model: &StartModel,
    session: &SessionCapabilities,
) -> bool {
    match category {
        StartCategory::Power => crate::projection::session_available(*session),
        StartCategory::Favorites => !model.favorites().is_empty(),
        _ => true,
    }
}

/// Visible rail row of `category`, in presentation order.
fn category_row_index(
    category: StartCategory,
    model: &StartModel,
    session: &SessionCapabilities,
) -> Option<usize> {
    let mut row = 0;
    for (_, value) in crate::start::PRESENTATION_CATEGORIES {
        if category_visible(value, model, session) {
            if value == category {
                return Some(row);
            }
            row += 1;
        }
    }
    None
}

/// Rail rows currently listed.
fn category_row_count(model: &StartModel, session: &SessionCapabilities) -> usize {
    crate::start::PRESENTATION_CATEGORIES
        .iter()
        .filter(|(_, value)| category_visible(*value, model, session))
        .count()
}

/// Session rows the Power / Session flyout can offer.
fn session_row_count(session: &SessionCapabilities) -> usize {
    [
        session.lock,
        session.logout,
        session.suspend,
        session.reboot,
        session.shutdown,
    ]
    .into_iter()
    .filter(|available| *available)
    .count()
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
    if total == 0 || max == 0 {
        return None;
    }
    let visible = START_APP_SLOT_COUNT.min(total) as f32;
    let height = (track_px * visible / total as f32).clamp(START_SCROLL_MIN_THUMB_PX, track_px);
    let top = (track_px - height) * offset.min(max) as f32 / max as f32;
    Some((top, height))
}

#[derive(Debug, Default)]
pub struct StartViewNote {
    last_view: Option<flamewm_shell_core::start_menu::StartView>,
    last_category: Option<StartCategory>,
    last_query: Option<String>,
}

impl StartViewNote {
    /// Returns true when the view semantically changed and needs reprojection.
    pub fn note_start_view(
        &mut self,
        view: flamewm_shell_core::start_menu::StartView,
        category: StartCategory,
        query: &str,
    ) -> bool {
        if self.last_view == Some(view)
            && self.last_category == Some(category)
            && self.last_query.as_deref() == Some(query)
        {
            redundant_hover_counter().increment();
            return false;
        }
        self.last_view = Some(view);
        self.last_category = Some(category);
        self.last_query = Some(query.to_owned());
        true
    }
}

/// Unified Start document projection (J04/J07): categories + search +
/// app rows + power rows in ONE document on the single Start surface.
/// Labels/visibility immediate; icons cached-or-Flame-fallback with queued
/// HIGH worker requests. Never resolves on the caller thread.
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
    // Canonical indexed path: borrowed query view from the precomputed index, then the single
    // presentation-bucket filter. No clone, no set_query-on-temporary. (Shell StartCategory is
    // the presentation seam; core filter_view takes the core category type.)
    bump_start_view_epoch();
    // Rows, not bare apps: All Programs interleaves letter headers, and every slot index maps
    // to one row so headers keep their place in scrolling and slot numbering.
    // One query pass supplies both the row slots and the rail/count results.
    let rows = crate::projection::start_program_rows(model, category, query);
    document.visible("start-applications", !rows.is_empty())?;
    project_app_window(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
        &rows,
        scroll_rows,
        loader,
    )?;
    project_start_chrome(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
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
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    scroll_rows: usize,
    loader: Option<&mut IconLoader>,
) -> Result<usize, String> {
    let rows = crate::projection::start_program_rows(model, category, query);
    project_app_window(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
        &rows,
        scroll_rows,
        loader,
    )
}

/// Visible Start window: flyout frame, app rows with their icons, and the scroll thumb. Returns the
/// clamped offset in rows.
#[allow(clippy::too_many_arguments)]
fn project_app_window(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
    rows: &[ProgramRow<'_>],
    scroll_rows: usize,
    mut loader: Option<&mut IconLoader>,
) -> Result<usize, String> {
    // Clamp here so the rows painted always match `start_scroll_rows` for slot mapping.
    let scroll_rows = crate::projection::start_scroll_step(
        scroll_rows,
        0,
        crate::projection::start_scroll_max(rows.len()),
    );
    let scroll_px = u32::try_from(scroll_rows.saturating_mul(START_APP_ROW_HEIGHT as usize))
        .unwrap_or(u32::MAX);
    let (first, last) = flamewm_shell_core::status::visible_window(
        rows.len(),
        START_APP_ROW_HEIGHT,
        320,
        scroll_px,
    );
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
                    SessionAction::Reboot => "Restart",
                    _ => "Shut Down",
                };
                document.text_ref(&label_id, name)?;
                document.visible(&button_id, true)?;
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
                    20,
                    20,
                )?;
            }
            None => {
                document.text_ref(&label_id, "")?;
                document.visible(&button_id, false)?;
                document.visible(&icon_id, false)?;
            }
        }
    }
    // One Start surface, two regions: the rail keeps its column and the flyout sits beside it,
    // top-aligned with the open category. Explicit sizes make the popup exactly as tall as the
    // content; the popup measure clamps them to the work area and the panes scroll inside.
    let searching = !query.trim().is_empty();
    let all_programs = model.view == flamewm_shell_core::start_menu::StartView::AllPrograms;
    let search_visible = show_search_box || searching;
    let flyout_visible = searching
        || all_programs
        || match category {
            StartCategory::All => false,
            StartCategory::Power => crate::projection::session_available(*session),
            _ => true,
        };
    let row_index = category_row_index(category, model, session).unwrap_or(0);
    let left_height = START_PANEL_PADDING * 2.0
        + category_row_count(model, session) as f32 * START_CATEGORY_ROW_HEIGHT
        + if show_all_programs_button {
            START_CATEGORY_ROW_HEIGHT
        } else {
            0.0
        }
        + if search_visible {
            START_SEARCH_HEIGHT
        } else {
            0.0
        };
    let app_rows = rows.len().min(START_APP_SLOT_COUNT);
    let app_height = flamewm_shell_core::start_menu::start_menu_height(
        app_rows,
        START_APP_ROW_HEIGHT,
        START_APP_SLOT_COUNT as u32 * START_APP_ROW_HEIGHT,
    ) as f32;
    let session_rows = if category == StartCategory::Power && !searching && !all_programs {
        session_row_count(session)
    } else {
        0
    };
    let flyout_height =
        START_PANEL_PADDING * 2.0 + app_height + session_rows as f32 * START_APP_ROW_HEIGHT as f32;
    let flyout_top = if searching || all_programs {
        START_PANEL_PADDING
    } else {
        START_PANEL_PADDING + row_index as f32 * START_CATEGORY_ROW_HEIGHT
    };
    let (pane_left, pane_width, _) = start_content_frame(all_programs);
    document.position(
        START_CONTENT_PANE,
        pane_left,
        if flyout_visible { flyout_top } else { 0.0 },
    )?;
    document.size(START_CONTENT_PANE, pane_width, flyout_height)?;
    let menu_width = START_COLUMN_WIDTH
        + if flyout_visible {
            START_FLYOUT_GAP + START_COLUMN_WIDTH
        } else {
            0.0
        };
    let menu_height = left_height.max(if flyout_visible {
        flyout_top + flyout_height
    } else {
        0.0
    });
    document.size("start-menu", menu_width, menu_height)?;
    let thumb_left = pane_width - START_SCROLL_THUMB_WIDTH_PX - START_SCROLL_THUMB_RIGHT_INSET_PX;
    match start_scroll_thumb_geometry(
        rows.len(),
        scroll_rows,
        START_APP_SLOT_COUNT as f32 * START_APP_ROW_HEIGHT as f32,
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

/// Session block and the category rail / search label, which a scroll never changes.
#[allow(clippy::too_many_arguments)]
fn project_start_chrome(
    document: &mut impl UiDocumentAccess,
    model: &StartModel,
    category: StartCategory,
    query: &str,
    session: &SessionCapabilities,
    show_all_programs_button: bool,
    show_search_box: bool,
) -> Result<(), String> {
    let show_session = query.trim().is_empty()
        && category == StartCategory::Power
        && model.view != flamewm_shell_core::start_menu::StartView::AllPrograms
        && crate::projection::session_available(*session);
    document.visible("start-group-power", show_session)?;
    document.visible("start-session-lock", show_session && session.lock)?;
    document.visible("start-session-logout", show_session && session.logout)?;
    document.visible("start-session-suspend", show_session && session.suspend)?;
    document.visible("start-session-reboot", show_session && session.reboot)?;
    document.visible("start-session-shutdown", show_session && session.shutdown)?;
    // Category rail + search label live in the same unified document, so
    // one intrinsic union covers the whole Start surface.
    crate::projection::project_start(
        document,
        model,
        category,
        query,
        session,
        show_all_programs_button,
        show_search_box,
    )?;
    Ok(())
}

/// Paints the highlighted Start row (keyboard or hover); every other row is cleared.
/// `None` means no selection, so all rows are cleared.
pub fn project_start_highlight(
    document: &mut impl UiDocumentAccess,
    highlighted: Option<usize>,
) -> Result<(), String> {
    let accent = crate::projection::task_accent();
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    for index in 0..START_APP_SLOT_COUNT {
        let selected = Some(index) == highlighted;
        let color = if selected {
            UiColor { a: 0x38, ..accent }
        } else {
            UiColor { a: 0, ..accent }
        };
        slot_id.clear();
        let _ = write!(&mut slot_id, "start-app-slot-{}", index + 1);
        document.background(&slot_id, color)?;
        // Same treatment as the rail: a soft fill plus a lighter outline.
        if selected {
            document.border(&slot_id, UiColor { a: 0x80, ..accent })?;
        } else {
            document.border_clear(&slot_id)?;
        }
    }
    Ok(())
}

/// Repaints only the rows whose highlight changed: the previous row is cleared and
/// the next one painted. Pointer hover used to rewrite all eight backgrounds per move.
pub fn project_start_highlight_delta(
    document: &mut impl UiDocumentAccess,
    previous: Option<usize>,
    next: Option<usize>,
) -> Result<(), String> {
    if previous == next {
        return Ok(());
    }
    if previous.is_none() {
        // Nothing is painted yet: the full pass is the same eight clears plus the paint.
        return project_start_highlight(document, next);
    }
    let accent = crate::projection::task_accent();
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    for (index, selected) in [(previous, false), (next, true)] {
        let Some(index) = index else { continue };
        slot_id.clear();
        let _ = write!(&mut slot_id, "start-app-slot-{}", index + 1);
        let color = if selected {
            UiColor { a: 0x38, ..accent }
        } else {
            UiColor { a: 0, ..accent }
        };
        document.background(&slot_id, color)?;
        if selected {
            document.border(&slot_id, UiColor { a: 0x80, ..accent })?;
        } else {
            document.border_clear(&slot_id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_projection::tests::*;

    #[test]
    fn flyout_keeps_the_second_column_in_every_view() {
        // All Programs and search stay in the flyout; the rail is never replaced.
        assert_eq!(start_content_frame(true), (263.0, 255.0, 288.0));
        assert_eq!(start_content_frame(false), (263.0, 255.0, 288.0));
    }

    #[test]
    fn async_start_submenu_hides_empty_slots() {
        let _guard = icon_test_lock().lock();
        let doc = project_start_doc(&StartModel::new(Vec::new()), StartCategory::All, "");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&false));
    }

    #[test]
    fn search_under_category_finds_other_categories_and_keeps_rail() {
        let _guard = icon_test_lock().lock();
        let model = StartModel::new(vec![
            start_test_app("org.example.calc", "Calculator", "Utility"),
            start_test_app("org.example.chess", "Chess", "Game"),
        ]);
        let doc = project_start_doc(&model, StartCategory::Games, "calc");
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some("Calculator"),
            "search ignores the selected category"
        );
        assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
        assert_eq!(doc.visible.get("start-categories"), Some(&true));
        assert_eq!(doc.visible.get("start-group-power"), Some(&false));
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
    fn start_surface_is_sized_from_content_not_a_fixed_height() {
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
        let (width, height) = doc.sizes.get("start-menu").copied().expect("menu sized");
        assert_eq!(width, 518.0, "rail + gap + flyout");
        // The flyout top is row-aligned, so the union grows with the category's rail row.
        assert_eq!(height, 351.0);
        let closed = project_start_doc(&model, StartCategory::All, "");
        // Rail only: 5px padding + 7 listed categories * 32 (no search row, no Power).
        assert_eq!(closed.sizes.get("start-menu"), Some(&(255.0, 234.0)));
        let css = include_str!("../../../../ui/shell/flamewm.css");
        let rule = |selector: &str| -> &str {
            let start = css
                .find(&format!("{selector} {{"))
                .unwrap_or_else(|| panic!("missing rule {selector}"));
            let end = css[start..].find('}').expect("rule end") + start;
            &css[start..end]
        };
        assert!(!rule(".start-menu").contains("height:420px"));
        assert!(rule(".start-content-pane").contains("max-height:100%"));
    }

    #[test]
    fn start_view_note_gates_redundant_hover() {
        use flamewm_shell_core::start_menu::StartView;
        let mut note = StartViewNote::default();
        assert!(note.note_start_view(StartView::Categories, StartCategory::All, ""));
        assert!(!note.note_start_view(StartView::Categories, StartCategory::All, ""));
        assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
        assert!(note.note_start_view(StartView::AllPrograms, StartCategory::Games, ""));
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

    const START_HTML: &str = include_str!("../../../../ui/shell/start.html");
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
        assert!(!START_HTML.contains("start-fav-"));
        assert!(START_HTML.contains("data-action=\"start.app.1\""));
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
            "start-applications",
            "start-list",
        ];
        for name in names {
            assert!(
                START_HTML.contains(&format!("id=\"{name}\"")),
                "missing node {name}"
            );
        }
        for slot in 1..=crate::async_projection::START_APP_SLOT_COUNT {
            for suffix in ["", "-label", "-icon"] {
                let id = format!("id=\"start-app-slot-{slot}{suffix}\"");
                assert!(START_HTML.contains(&id), "missing {id}");
            }
        }
        assert!(START_HTML.contains("data-action=\"start.view.toggle\""));
    }
}
