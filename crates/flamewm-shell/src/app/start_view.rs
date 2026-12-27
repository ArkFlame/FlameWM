//! Start menu projection, selection, launch outcomes and slide/backdrop passes.

use super::*;
use crate::async_projection::is_missing_node_error;

/// One Start session row (lock, logout, suspend, hibernate, reboot, shutdown). Session
/// rows are plain named buttons in the rail document, not app slots: they have no slot
/// index in `start_selection`, so their hover and keyboard identity rides in
/// `ShellLoop::start_session_highlight` for the projection paint to consume.
/// The kind rides with the row: pointer hover paints the wash, keyboard
/// ownership paints fill plus ring, mirroring the app-slot `Highlight`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionRow {
    Lock,
    Logout,
    Suspend,
    Hibernate,
    Reboot,
    Shutdown,
}

impl SessionRow {
    /// All session rows in projection order.
    pub(crate) const ALL: [Self; 6] = [
        Self::Lock,
        Self::Logout,
        Self::Suspend,
        Self::Hibernate,
        Self::Reboot,
        Self::Shutdown,
    ];

    /// Whether the session advertises this row (mirrors the flyout projection's
    /// per-row `visible` flags in `project_start_power`).
    pub(crate) fn available(self, session: flamewm_api::session::SessionCapabilities) -> bool {
        match self {
            Self::Lock => session.lock,
            Self::Logout => session.logout,
            Self::Suspend => session.suspend,
            Self::Hibernate => session.hibernate,
            Self::Reboot => session.reboot,
            Self::Shutdown => session.shutdown,
        }
    }

    /// Resolve the `data-action` emitted by the Start flyout. DOM node IDs such as
    /// `start-session-lock` identify painted nodes and are not dispatch actions.
    pub(crate) fn for_action(action: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|row| row.action_id() == action)
    }

    /// Stable position in the session-row order, for consumers that key on an index.
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Lock => 0,
            Self::Logout => 1,
            Self::Suspend => 2,
            Self::Hibernate => 3,
            Self::Reboot => 4,
            Self::Shutdown => 5,
        }
    }

    /// The same `data-action` used by pointer release and the control dispatcher.
    pub(crate) fn action_id(self) -> &'static str {
        match self {
            Self::Lock => "session.lock",
            Self::Logout => "session.logout",
            Self::Suspend => "session.suspend",
            Self::Hibernate => "session.hibernate",
            Self::Reboot => "session.reboot",
            Self::Shutdown => "session.shutdown",
        }
    }

    pub(crate) fn node_id(self) -> &'static str {
        match self {
            Self::Lock => "start-session-lock",
            Self::Logout => "start-session-logout",
            Self::Suspend => "start-session-suspend",
            Self::Hibernate => "start-session-hibernate",
            Self::Reboot => "start-session-reboot",
            Self::Shutdown => "start-session-shutdown",
        }
    }
}

/// Who owns a session row's highlight: the pointer (hover wash) or the
/// keyboard (fill plus ring). Mirrors the app-slot `Highlight` kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionHighlightKind {
    Hover,
    Keyboard,
}

/// A session row plus its ownership kind; the one-highlight state for the
/// session rows, parallel to `start_selection` for the app slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SessionHighlight {
    pub(crate) row: SessionRow,
    pub(crate) kind: SessionHighlightKind,
}

impl SessionHighlight {
    pub(crate) fn hover(row: SessionRow) -> Self {
        Self {
            row,
            kind: SessionHighlightKind::Hover,
        }
    }

    pub(crate) fn keyboard(row: SessionRow) -> Self {
        Self {
            row,
            kind: SessionHighlightKind::Keyboard,
        }
    }

    /// Projection highlight carrying the kind, keyed by `SessionRow::index()`.
    pub(crate) fn highlight(self) -> flamewm_shell_core::selection::Highlight {
        use flamewm_shell_core::selection::Highlight;
        match self.kind {
            SessionHighlightKind::Hover => Highlight::Hover(self.row.index()),
            SessionHighlightKind::Keyboard => Highlight::Keyboard(self.row.index()),
        }
    }
}

impl ShellLoop {
    /// Returns the list to the view `startInAllPrograms` (or the legacy default) selects.
    pub(crate) fn reset_start_view(&mut self) {
        self.start_model.view = crate::start::start_view_on_open(
            self.start_in_all_programs,
            self.start_model.show_all_by_default,
        );
    }

    /// Projects and presents the Start group on `output`. Returns `false` when
    /// the popup refused the open, leaving the caller's state untouched.
    pub(super) fn open_start_surface(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
        started: Instant,
    ) -> Result<bool, UiBackendError> {
        // The caller owns the initial view: a real open re-applies the configured view
        // (`reset_start_view`), while an explicit rail category selection keeps the
        // `Categories` view it just chose. Resetting here would re-apply
        // `startInAllPrograms` to every category selection and project the same flat
        // All Programs list for all of them, including Power.
        // Record this output's device-pixel icon edge before projecting, so
        // re-projections that carry no output in scope reuse it (mirrors the
        // launcher's `set_icon_device_px` in `project_launcher`).
        if let Some(scale_percent) = self
            .surfaces
            .placement_for_output(output)
            .map(|placement| placement.output.shell_scale_percent)
        {
            let icon_px = async_projection::start_icon_device_px(
                flamewm_shell::runtime::panel_ui_scale(scale_percent),
            );
            self.start_view.set_icon_device_px(icon_px);
        }
        // A fresh session opens at the top with no highlight. The caller resets these only after
        // this projection, so a scroll offset kept from the last session would paint one list
        // while the hit-test and launch index use another. A context-menu restore keeps its state.
        if !self.start_open {
            // Apps installed since the last session must show in this one: a stat-gated rescan
            // (stat calls only when nothing changed) before the projection reads the model.
            self.refresh_launcher_applications();
            self.start_scroll = 0;
            self.start_selection.reset();
            self.start_session_highlight = None;
            self.start_session_painted = None;
            // A previous session's launch failure must not be shown under a fresh list.
            self.start_error = None;
            // A closed session's painted category must not let the reopen skip its
            // fill: clearing here (the session boundary `end_start_session` leads
            // to) makes the fresh projection repaint it.
            self.painted_start_category = None;
            // `start_highlight` is deliberately kept: the selection pass below clears the slot
            // it painted through its delta. Forgetting it here would strand that fill on a slot
            // the fresh projection has already rebound to another application.
        }
        self.project_start(runtime)?;
        let _measure = shell_stage!("shell.start.open.measure");
        let _place = shell_stage!("shell.start.open.place");
        let _prepare = shell_stage!("shell.start.open.prepare");
        self.apply_start_backdrop(runtime);
        self.apply_start_slide(runtime);
        let opened = self.surfaces.open_start_group_for_output(runtime, output);
        let _present = shell_stage!("shell.start.open.present");
        shell_slow_note("start", started);
        match opened {
            Ok(()) => {
                self.sync_start_flyout(runtime)?;
                Ok(true)
            }
            Err(error) if is_popup_refusal(&error) => Ok(false),
            Err(error) => Err(UiBackendError::Renderer(error)),
        }
    }

    pub(crate) fn project_start(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // C07: project stage only. The caller owns the operation total, so
        // nested totals never double-own one operation.
        let _project = shell_stage!("shell.start.open.project");
        // Only an explicit icon invalidation advances the view epoch. Search narrowing must
        // preserve pending completions for rows whose slot/key/generation are unchanged.
        if self.start_icons_stale {
            async_projection::bump_start_view_epoch();
        }
        self.start_icons_stale = false;
        let category = self.start_category;
        let session = self.shell.snapshot().session;
        self.ensure_loader();
        // Keep the stored offset in range (favorites removal can shrink the list). A clamp
        // moves the window origin, so every slot index now names a different row: the
        // transient highlight must not follow its slot onto another application.
        let clamped_scroll = self.start_scroll_rows();
        if clamped_scroll != self.start_scroll {
            self.start_scroll = clamped_scroll;
            self.start_selection.reset();
        }
        let scroll_rows = self.start_scroll;
        // Borrowed, not cloned: the query used to be cloned into a fresh String on every
        // projection. Disjoint fields keep the borrow legal next to the loader.
        let query = &self.start_query;
        let show_all_programs_button = self.start_show_all_programs_button;
        let show_search_box = self.start_show_search_box;
        let status_row = self.start_error.is_some();
        // Search results replace the rail in the Start surface, so the flyout is hidden for
        // the whole non-empty query (`sync_start_flyout`). Its document rewrite, size and
        // projection note are dead work while hidden: an empty query re-projects it in full
        // before the note is consulted again.
        let searching = !self.start_query.trim().is_empty();
        // Never leave the previous category (or the default slot placeholders) mapped while
        // the flyout document is being rewritten for the new one: unmap first, project,
        // measure/position in `sync_start_flyout`, then show.
        let flyout_content = if searching {
            None
        } else {
            Some(async_projection::StartFlyoutContent::new(
                &self.start_model,
                category,
                &self.start_query,
            ))
        };
        if flyout_content
            .as_ref()
            .is_some_and(|content| self.start_flyout_note.is_stale(content))
        {
            self.surfaces
                .hide_start_flyout(runtime)
                .map_err(UiBackendError::Renderer)?;
            self.start_flyout_note.mark_hidden();
        }
        // The open category's fill is a rail-document write like the rail content: decide it
        // with the same visible-highlight predicate the selection pass uses and paint it in
        // the rail borrow below instead of reopening the rail in the selection pass. The
        // selection pass is told the fill is already painted.
        let open_lit = self.start_highlight_open_lit();
        let loader = self.icon_loader.as_mut();
        // The loader belongs to the surface that lists rows: the rail in search mode, the
        // flyout otherwise. The other document is projected without it.
        let (rail_loader, flyout_loader) = if searching {
            (loader, None)
        } else {
            (None, loader)
        };
        // Two popup documents: the rail keeps categories/search chrome, the flyout owns the
        // category app rows. Each surface measures its own intrinsic and is presented separately.
        let start_model = &self.start_model;
        // No output in scope here: reuse the edge `open_start_surface` recorded
        // for the output the group opened on (20px at 100% until then).
        let icon_device_px = self.start_view.icon_device_px();
        runtime.with_document(self.surfaces.start, |document| {
            // One rail borrow: the combined painter writes the rail content and then the
            // open-category fill, keeping the fill's final-state precedence.
            async_projection::project_start_rail_with_category(
                document,
                start_model,
                category,
                query,
                &session,
                show_all_programs_button,
                show_search_box,
                rail_loader,
                scroll_rows,
                icon_device_px,
                open_lit,
            )
        })?;
        let error_message = self.start_error.as_deref();
        if let Some(flyout_content) = flyout_content {
            runtime.with_document(self.surfaces.start_flyout, |document| {
                async_projection::project_start_flyout_at(
                    document,
                    start_model,
                    category,
                    query,
                    &session,
                    flyout_loader,
                    scroll_rows,
                    status_row,
                    icon_device_px,
                )?;
                // The error line lives in this same document: writing it here keeps
                // the flyout layout memo for one nonfatal text write instead of
                // dropping it again with a second borrow.
                if let Err(error) = projection::project_start_error(document, error_message) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: start error line projection failed: {error:?}"
                    );
                }
                Ok(())
            })?;
            self.start_flyout_note.mark_projected(flyout_content);
        }
        self.refit_start_surface(runtime);
        // The rail borrow above already painted the open-category fill; the selection pass
        // must not reopen the rail for it.
        self.project_start_selection_inner(runtime, true, true)
    }

    /// Re-fits the open Start rail after a projection changed its content size, then repositions
    /// (or hides) the flyout column from the rail rect and the hovered category row.
    pub(crate) fn refit_start_surface(&mut self, runtime: &mut SurfaceRuntime) {
        if !self.start_open || !self.surfaces.is_start_group_open() {
            return;
        }
        let Some(output) = self
            .popup_session
            .active()
            .map(|lease| lease.output.clone())
        else {
            return;
        };
        if let Err(error) = self.surfaces.open_start_group_for_output(runtime, &output) {
            flamewm_api::diag_eprintln!("flamewm-shell: start refit failed (nonfatal): {error}");
        } else if let Err(error) = self.sync_start_flyout(runtime) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: start flyout refit failed (nonfatal): {error:?}"
            );
        }
    }

    /// Places the flyout popup beside the rail from the hovered category row, or hides it when no
    /// category (or search / All Programs list) is open. A flyout is presented only after its
    /// document was projected for exactly this Start state and its geometry is measured; any
    /// other state keeps the surface unmapped instead of showing the previous category.
    pub(crate) fn sync_start_flyout(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.surfaces.is_start_group_open() {
            return self.hide_start_flyout(runtime);
        }
        // Search results replace the rail in the Start surface: no second popup column.
        if !self.start_query.trim().is_empty() {
            return self.hide_start_flyout(runtime);
        }
        let session = self.shell.snapshot().session;
        let content = async_projection::StartFlyoutContent::new(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let row = async_projection::start_flyout_row_index(
            &self.start_model,
            self.start_category,
            &self.start_query,
            &session,
        );
        let has_content = async_projection::start_flyout_has_content(
            &self.start_model,
            self.start_category,
            &self.start_query,
            &session,
        );
        let Some(row) = self
            .start_flyout_note
            .presentation(&content, row, has_content)
        else {
            return self.hide_start_flyout(runtime);
        };
        let Some(rail) = self.surfaces.start_rect() else {
            return self.hide_start_flyout(runtime);
        };
        let scale = runtime.surface_ui_scale(self.surfaces.start)?;
        let work_area = self.surfaces.selected_work_area();
        let Ok(size) = crate::popup_controller::measure_node(
            runtime,
            self.surfaces.start_flyout,
            async_projection::START_FLYOUT_ROOT,
            work_area,
        ) else {
            return self.hide_start_flyout(runtime);
        };
        let Some(rect) = async_projection::start_flyout_rect(
            rail,
            scale,
            Some(row),
            size,
            work_area,
            async_projection::START_FLYOUT_GAP,
        ) else {
            return self.hide_start_flyout(runtime);
        };
        self.surfaces
            .show_start_flyout(runtime, rect)
            .map_err(UiBackendError::Renderer)?;
        self.start_flyout_note.mark_shown(&content);
        Ok(())
    }

    /// Unmaps the flyout column and records that nothing is shown.
    fn hide_start_flyout(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        self.surfaces
            .hide_start_flyout(runtime)
            .map_err(UiBackendError::Renderer)?;
        self.start_flyout_note.mark_hidden();
        Ok(())
    }

    /// Session rows the keyboard may land on: the same rows the flyout projects
    /// (Power category only, never while searching or in All Programs), filtered
    /// to the actions the session advertises, in projection order.
    /// Whether the session rows are shown at all: Power category only, never
    /// while searching or in All Programs (the one gate
    /// `is_visible_start_session_row` and every session-row scan share).
    fn start_session_rows_shown(&self) -> bool {
        self.start_category == StartCategory::Power
            && self.start_query.trim().is_empty()
            && self.start_model.view != flamewm_shell_core::start_menu::StartView::AllPrograms
    }

    /// Allocation-free membership test for one session row: the row is shown
    /// and the session advertises it. Hover, activation, keyboard movement,
    /// and projection use this instead of collecting the visible rows just
    /// to ask about one row or step between them.
    pub(crate) fn is_visible_start_session_row(&self, row: SessionRow) -> bool {
        self.start_session_rows_shown() && row.available(self.shell.snapshot().session)
    }

    /// Whether a flyout row (app or session) owns the shared selection. While none does, the
    /// keyboard is on the rail and Up/Down step its categories.
    pub(crate) fn start_in_flyout_selection(&self) -> bool {
        self.start_selection.highlighted().is_some() || self.start_session_highlight.is_some()
    }

    /// Up/Down on the rail: steps the open category (wrapping), which opens its flyout just as a
    /// hover on that category does, so the mouse and the keyboard share one category state.
    fn step_start_rail(
        &mut self,
        runtime: &mut SurfaceRuntime,
        step: isize,
    ) -> Result<(), UiBackendError> {
        let session = self.shell.snapshot().session;
        let visible = projection::start_visible_categories(&self.start_model, &session);
        let Some(next) = crate::start::rail_step_category(&visible, self.start_category, step)
        else {
            return Ok(());
        };
        if next == self.start_category {
            return Ok(());
        }
        self.start_category = next;
        self.start_scroll = 0;
        self.start_selection.reset();
        self.start_view.forget_projection();
        self.project_start(runtime)
    }

    /// Right on the rail (or Enter on an open rail category): moves the shared selection into the
    /// open category's flyout, onto its first app row, or its first visible session row. A flyout
    /// with no rows leaves the selection on the rail.
    pub(crate) fn enter_start_flyout(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.open_start_flyout(runtime)?;
        if !self.surfaces.is_start_flyout_shown() || self.start_in_flyout_selection() {
            return Ok(());
        }
        let (_, count) = self.start_selectable_window();
        if count > 0 {
            self.start_selection.jump(0, count);
        } else if let Some(row) = SessionRow::ALL
            .into_iter()
            .find(|row| self.is_visible_start_session_row(*row))
        {
            self.start_session_highlight = Some(SessionHighlight::keyboard(row));
        } else {
            return Ok(());
        }
        self.project_start_selection_inner(runtime, false, false)
    }

    /// Left inside a flyout: returns the shared selection to the rail. The open category stays
    /// open and lit on the rail; the caller closes the flyout only when nothing is selected in it.
    pub(crate) fn leave_start_flyout_selection(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.start_selection.reset();
        self.start_session_highlight = None;
        self.project_start_selection_inner(runtime, false, false)
    }

    /// Moves the keyboard selection around the flyout as one ring, like the category rail: the
    /// visible app rows, then the visible session rows. At the top/bottom app row, keyboard
    /// movement scrolls the list one row instead; when it cannot scroll further, the step moves
    /// into the session rows (or wraps to the other end when there are none). Leaving the last
    /// session row wraps to the first app row, and Up from the first session row or app row wraps
    /// to the last row. With no flyout row selected the keyboard is on the rail, and the step moves
    /// between categories instead.
    pub(crate) fn move_start_selection(
        &mut self,
        runtime: &mut SurfaceRuntime,
        delta: isize,
    ) -> Result<(), UiBackendError> {
        if delta == 0 {
            return Ok(());
        }
        let step = delta.signum();
        if !self.start_in_flyout_selection()
            && self.start_query.trim().is_empty()
            && self.start_model.view == flamewm_shell_core::start_menu::StartView::Categories
        {
            return self.step_start_rail(runtime, step);
        }
        // One allocation-free pass over the visible session rows (the shared
        // search/Power gate in `is_visible_start_session_row`): the first and
        // last visible rows for end entry below, and the highlighted row's
        // predecessor/successor. A neighbour in the step direction exists iff
        // the highlighted row is visible and stepping stays in bounds, which
        // is exactly the old `Vec` position test; a hidden highlighted row
        // finds no neighbour, clears below, and falls through unchanged.
        let highlighted_row = self.start_session_highlight.map(|highlight| highlight.row);
        let mut first_visible = None;
        let mut last_visible = None;
        let mut predecessor = None;
        let mut successor = None;
        let mut seen_highlighted = false;
        for row in SessionRow::ALL {
            if !self.is_visible_start_session_row(row) {
                continue;
            }
            if first_visible.is_none() {
                first_visible = Some(row);
            }
            if seen_highlighted && successor.is_none() {
                successor = Some(row);
            }
            if highlighted_row == Some(row) {
                seen_highlighted = true;
            } else if !seen_highlighted {
                predecessor = Some(row);
            }
            last_visible = Some(row);
        }
        // A session row already owns the highlight (pointer hover, or an earlier
        // keyboard step): step within the session rows. Leaving either end wraps
        // back to the app rows below; the painted identity is kept so the next
        // selection pass clears the old session row's tint.
        if highlighted_row.is_some() {
            // `seen_highlighted` is set only when the highlighted row is visible. A hidden row has
            // no neighbours, so the predecessor scan must not hand a backward step the last row.
            let target = if !seen_highlighted {
                None
            } else if step > 0 {
                successor
            } else {
                predecessor
            };
            if let Some(row) = target {
                // Keyboard movement takes ownership: a hovered row swaps its
                // wash for the keyboard fill plus ring on the same row.
                self.start_session_highlight = Some(SessionHighlight::keyboard(row));
                return self.project_start_selection_inner(runtime, false, false);
            }
            self.start_session_highlight = None;
            // Up from the first session row wraps to the last app row (the flyout is one ring).
            if step < 0 && seen_highlighted {
                let (selectable, count) = self.start_selectable_window();
                if let Some(last) = selectable[..count].iter().rposition(|row| *row) {
                    self.start_selection.jump(last, count);
                    return self.project_start_selection_inner(runtime, false, false);
                }
            }
        }
        // Headers are never selectable: step past them in the same direction. The window's
        // length is the visible count (both derive from the same scroll clamp), so one row
        // list serves both the edge test and the header map.
        let (selectable, count) = self.start_selectable_window();
        let selectable = &selectable[..count];
        if let Some(cursor) = self.start_selection.highlighted() {
            let at_edge = if delta > 0 {
                cursor + 1 >= count
            } else {
                cursor == 0
            };
            if at_edge && self.scroll_start_list(runtime, step, None)? {
                // The scroll rebinds the slots and clears the highlight (a keyboard highlight
                // must not follow its slot onto another app). The step itself asked for the next
                // row, which is now the edge slot, so keep the keyboard there: otherwise the next
                // Down restarts at the opposite end of the window.
                let (_, count) = self.start_selectable_window();
                if count > 0 {
                    let edge = if delta > 0 { count - 1 } else { 0 };
                    self.start_selection.jump(edge, count);
                    self.project_start_selection_inner(runtime, false, false)?;
                }
                return Ok(());
            }
        }
        // Past the last app row (forward), or with no app rows at all (the Power
        // flyout lists only session rows): the session rows take the highlight.
        // Backward entry from no selection lands on the last session row, mirroring
        // the wrap at the far end.
        let past_last_app = match self.start_selection.highlighted() {
            Some(cursor) => delta > 0 && selectable.iter().skip(cursor + 1).all(|row| !*row),
            None => !selectable.iter().any(|row| *row),
        };
        // Both ends wrap, as the category rail does. Up from the first app row enters the last
        // visible session row, or the last app row when the flyout has no session rows.
        if delta < 0 && self.start_selection.highlighted() == Some(0) {
            if let Some(row) = last_visible {
                self.start_selection.reset();
                self.start_session_highlight = Some(SessionHighlight::keyboard(row));
                return self.project_start_selection_inner(runtime, false, false);
            }
            if let Some(last) = selectable.iter().rposition(|row| *row) {
                self.start_selection.jump(last, count);
                return self.project_start_selection_inner(runtime, false, false);
            }
        }
        if past_last_app {
            let entry = if delta > 0 {
                first_visible
            } else {
                last_visible
            };
            if let Some(row) = entry {
                self.start_selection.reset();
                self.start_session_highlight = Some(SessionHighlight::keyboard(row));
                return self.project_start_selection_inner(runtime, false, false);
            }
            // Nothing after the last app row (no session rows): Down wraps to the first app row.
            if let Some(first) = selectable.iter().position(|row| *row) {
                self.start_selection.jump(first, count);
                return self.project_start_selection_inner(runtime, false, false);
            }
        }
        let mut changed = false;
        for _ in 0..count {
            if !self.start_selection.step(delta, count) {
                break;
            }
            changed = true;
            let on_header = self
                .start_selection
                .highlighted()
                .is_some_and(|slot| selectable.get(slot) != Some(&true));
            if !on_header {
                break;
            }
        }
        if self
            .start_selection
            .highlighted()
            .is_some_and(|slot| selectable.get(slot) != Some(&true))
        {
            self.start_selection.reset();
            changed = true;
        }
        if changed {
            self.project_start_selection_inner(runtime, false, false)?;
        }
        Ok(())
    }

    /// Keyboard Right/Enter on the rail: opens the flyout for the current category. All is the
    /// closed state, so it picks the first category the rail actually lists.
    pub(crate) fn open_start_flyout(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // While searching the rail already lists the matches: the flyout must never open.
        if !self.start_query.trim().is_empty()
            || self.start_model.view == flamewm_shell_core::start_menu::StartView::AllPrograms
        {
            return Ok(());
        }
        let session = self.shell.snapshot().session;
        let visible = projection::start_visible_categories(&self.start_model, &session);
        if visible.contains(&self.start_category) {
            // Already open on this category: Right must not discard the browsing position
            // (scroll offset and highlighted row) that the user reached inside the flyout.
            return Ok(());
        }
        let Some(first) = visible.into_iter().next() else {
            return Ok(());
        };
        self.start_category = first;
        self.start_scroll = 0;
        self.start_selection.reset();
        self.start_view.forget_projection();
        self.project_start(runtime)
    }

    /// True when the flyout is mapped with a document projected for exactly `category` and the
    /// live model/query. A rail hover on that category has nothing left to do; any other state
    /// (hidden, a different category, a stale model generation) must reproject.
    pub(crate) fn start_flyout_shows(&self, category: StartCategory) -> bool {
        self.surfaces.is_start_flyout_shown()
            && self.start_flyout_note.shown_content()
                == Some(&async_projection::StartFlyoutContent::new(
                    &self.start_model,
                    category,
                    &self.start_query,
                ))
    }

    /// Keyboard Left: returns to the rail's closed state. All Programs keeps its list; a typed
    /// query keeps the rail's search results and can never leave a flyout mapped beside them.
    pub(crate) fn close_start_flyout(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.start_query.trim().is_empty() {
            return self.hide_start_flyout(runtime);
        }
        if self.start_model.view == flamewm_shell_core::start_menu::StartView::AllPrograms
            || self.start_category == StartCategory::All
        {
            return Ok(());
        }
        self.start_category = StartCategory::All;
        self.start_scroll = 0;
        self.start_selection.reset();
        self.start_view.forget_projection();
        self.project_start(runtime)
    }

    /// Selectability of the visible Start rows, slot-aligned. Every projection
    /// row is an application (`ProgramRow::App`, the only variant
    /// `start_program_row_at` can return), so each visible row is selectable
    /// by construction and the window derives from one row count. Looking
    /// each slot up instead re-normalized the query needle once per slot
    /// (up to `START_APP_SLOT_COUNT` allocations per keyboard step); a
    /// single count normalizes it once.
    pub(crate) fn start_selectable_window(
        &self,
    ) -> ([bool; async_projection::START_APP_SLOT_COUNT], usize) {
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let first = self.start_scroll_rows_for(total);
        let count = total
            .saturating_sub(first)
            .min(async_projection::START_APP_SLOT_COUNT);
        let mut selectable = [false; async_projection::START_APP_SLOT_COUNT];
        selectable[..count].fill(true);
        (selectable, count)
    }

    /// Applies a `start.view.*` event: switches the list presentation, resets the list position
    /// and selection, and reprojects the one Start document.
    pub(crate) fn apply_start_view(
        &mut self,
        runtime: &mut SurfaceRuntime,
        action: crate::start::StartViewAction,
    ) -> Result<(), UiBackendError> {
        match action {
            crate::start::StartViewAction::Show(view) => self.start_model.view = view,
            crate::start::StartViewAction::Toggle => {
                let next = match self.start_model.view {
                    flamewm_shell_core::start_menu::StartView::AllPrograms => {
                        flamewm_shell_core::start_menu::StartView::Categories
                    }
                    flamewm_shell_core::start_menu::StartView::Categories => {
                        flamewm_shell_core::start_menu::StartView::AllPrograms
                    }
                };
                self.start_model.view = next;
            }
        }
        self.start_scroll = 0;
        self.start_selection.reset();
        self.project_start(runtime)
    }

    /// Wheel over the Start application list: moves it by `delta` rows. The wheel does not move
    /// the pointer, so a hovered row keeps its window slot and is re-hit after the scroll; a
    /// keyboard selection names a row, not a position, and is cleared.
    pub(crate) fn wheel_start_list(
        &mut self,
        runtime: &mut SurfaceRuntime,
        delta: isize,
    ) -> Result<(), UiBackendError> {
        let hovered = match self.start_selection.highlight() {
            Some(flamewm_shell_core::selection::Highlight::Hover(slot)) => Some(slot),
            _ => None,
        };
        if self.scroll_start_list(runtime, delta, hovered)? {
            return Ok(());
        }
        // The list cannot scroll: the row under the pointer did not change, so the hover is
        // kept untouched. A keyboard selection is cleared as before.
        if hovered.is_some() {
            return Ok(());
        }
        if self.start_selection.reset() {
            self.project_start_selection_inner(runtime, false, false)?;
        }
        Ok(())
    }

    /// Moves the Start list by `delta` rows, clamped to the live row range. Reprojects only
    /// when the offset changed; returns whether it did. `hovered` is the pointer's window slot
    /// when a hover owns the highlight (see [`Self::wheel_start_list`]).
    pub(crate) fn scroll_start_list(
        &mut self,
        runtime: &mut SurfaceRuntime,
        delta: isize,
        hovered: Option<usize>,
    ) -> Result<bool, UiBackendError> {
        // One row count per wheel tick: the clamp bound and the current offset share `total`.
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let max = projection::start_scroll_max(total);
        let current = projection::start_scroll_step(self.start_scroll, 0, max);
        let next = projection::start_scroll_step(current, delta, max);
        if next == current {
            return Ok(false);
        }
        self.start_scroll = next;
        // The pointer did not move with the wheel: its window slot is unchanged, so the
        // hover is re-hit against the visible count of the scrolled window.
        let hovered = hovered.map(|slot| {
            let count = total
                .saturating_sub(next)
                .min(async_projection::START_APP_SLOT_COUNT);
            (slot, count)
        });
        self.project_start_window(runtime, hovered)?;
        Ok(true)
    }

    /// Wheel-tick reprojection of the visible window only. Falls back to the full projection when
    /// icon bindings are stale, because only that path re-requests icons for a new theme.
    fn project_start_window(
        &mut self,
        runtime: &mut SurfaceRuntime,
        hovered: Option<(usize, usize)>,
    ) -> Result<(), UiBackendError> {
        // Search rows live in the rail, whose window is rewritten by the full projection;
        // the flyout window path only serves category / All Programs lists. The full projection
        // rebinds every slot, so drop the transient highlight first: its own selection pass then
        // clears the old row instead of re-painting a different application in that slot.
        if self.start_icons_stale || !self.start_query.trim().is_empty() {
            self.start_selection.reset();
            return self.project_start(runtime);
        }
        self.ensure_loader();
        let scroll_rows = self.start_scroll;
        let session = self.shell.snapshot().session;
        let show_all_programs_button = self.start_show_all_programs_button;
        let show_search_box = self.start_show_search_box;
        let loader = self.icon_loader.as_mut();
        let model = &self.start_model;
        let (category, query) = (self.start_category, &self.start_query);
        // Wheel ticks carry no output: reuse the edge recorded at open.
        let icon_device_px = self.start_view.icon_device_px();
        let clamped = runtime.with_document(self.surfaces.start_flyout, |document| {
            async_projection::project_start_scroll_at(
                document,
                model,
                category,
                query,
                &session,
                show_all_programs_button,
                show_search_box,
                scroll_rows,
                loader,
                icon_device_px,
            )
        })?;
        self.start_scroll = clamped;
        // Slot identities are reused after scrolling; a keyboard highlight names a row and
        // must not follow its slot onto the different application now occupying it. A hover
        // names the pointer's position, which the wheel did not move: re-hit the same window
        // slot on the rewritten rows so the hover survives instead of dropping until the next
        // pointer event (and so the open category is not lit while the pointer is on the list).
        self.start_selection.reset();
        if let Some((slot, count)) = hovered {
            if slot < count {
                // The pointer did not move with the wheel: keep its identity current on the
                // rewritten rows so the next repeat hover still cannot steal from the keyboard.
                self.start_view.note_hover_slot(Some(slot));
                self.start_selection.hover(slot, count);
            } else {
                self.start_view.note_hover_slot(None);
            }
        }
        self.project_start_selection(runtime)
    }

    /// Current Start list offset in rows, clamped to the live application count.
    pub(crate) fn start_scroll_rows(&self) -> usize {
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        self.start_scroll_rows_for(total)
    }

    /// Scroll offset clamped against a row total the caller already counted, so one pointer or
    /// keyboard step counts the Start list once and reuses that total.
    fn start_scroll_rows_for(&self, total: usize) -> usize {
        projection::start_scroll_step(self.start_scroll, 0, projection::start_scroll_max(total))
    }

    /// Visible-row highlight index: the selection's row filtered to the scrolled window.
    /// Shared by the selection pass and `project_start`, which must decide the
    /// open-category lit state before the rail document is rewritten. One row count
    /// serves the visible count (the helper would count the Start list twice on every
    /// highlight change).
    fn start_visible_highlight(&self) -> Option<usize> {
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let scroll = projection::start_scroll_step(
            self.start_scroll,
            0,
            projection::start_scroll_max(total),
        );
        let visible_count = total
            .saturating_sub(scroll)
            .min(async_projection::START_APP_SLOT_COUNT);
        self.start_selection
            .highlighted()
            .filter(|index| *index < visible_count)
    }

    /// Whether the open category's rail fill should be lit: no visible app highlight,
    /// no search query, and the Start model is showing categories. Shared with the
    /// panel projection so its rail borrow paints the same fill state the selection
    /// pass would, instead of reopening the rail for it.
    pub(super) fn start_highlight_open_lit(&self) -> bool {
        self.start_visible_highlight().is_none()
            && self.start_session_highlight.is_none()
            && self.start_query.trim().is_empty()
            && self.start_model.view == flamewm_shell_core::start_menu::StartView::Categories
    }

    /// Absolute application index for the visible Start row `slot` (0-based).
    pub(crate) fn start_index_for_slot(&self, slot: usize) -> usize {
        self.start_scroll_rows() + slot
    }

    /// Pointer over Start app row `slot` (0-based): a changed hover replaces the keyboard highlight.
    /// Repaints only when the highlighted row actually changed.
    pub(crate) fn hover_start_slot(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
    ) -> Result<(), UiBackendError> {
        // Surface events repeat while the pointer remains in one row. Keep this semantic
        // no-op ahead of the row-count scan, which walks the complete Start model.
        // `start_highlight` is painted-slot memory only, so it must agree with the
        // selection, which owns hover identity: a reset whose fallible reprojection
        // stopped before the selection pass leaves the old painted slot paired with
        // no selection, and trusting the paint alone would strand that row hovered
        // visually but unselected (and strand a paint on a now-unselectable slot).
        if self.start_highlight == Some(slot)
            && self.start_selection.highlighted() == Some(slot)
            && self.start_highlight_in_rail != self.start_query.trim().is_empty()
        {
            // The paint agrees, but the pointer identity may still have moved onto this row
            // while the keyboard already owned it; keep it current for the next repeat event.
            self.start_view.note_hover_slot(Some(slot));
            return Ok(());
        }
        // Arrow movement can move the painted highlight without moving the pointer. A first
        // hover on the row the keyboard already owns must not downgrade it to hover.
        let repeated = self.start_view.hovered_slot() == Some(slot);
        if matches!(
            self.start_selection.highlight(),
            Some(flamewm_shell_core::selection::Highlight::Keyboard(index)) if index == slot
        ) {
            self.start_view.note_hover_slot(Some(slot));
            return Ok(());
        }
        // One count per pointer motion. Every Start row is an application row (selectable),
        // and a row exists exactly when its index is below the count, so the row lookup is
        // not needed: the scroll offset and the selectable test both derive from `total`.
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let scroll = projection::start_scroll_step(
            self.start_scroll,
            0,
            projection::start_scroll_max(total),
        );
        let selectable = slot < async_projection::START_APP_SLOT_COUNT && scroll + slot < total;
        let count = total
            .saturating_sub(scroll)
            .min(async_projection::START_APP_SLOT_COUNT);
        // Pointer over a letter header clears the highlight instead of selecting it.
        if !selectable {
            self.start_view.note_hover_slot(None);
            return self.reset_start_selection(runtime);
        }
        // The pointer has not moved but the keyboard highlight did (an arrow key): a repeated
        // hover for the row the pointer already occupies must not take ownership back. A hover
        // on a different row is a real pointer move and takes hover ownership as usual.
        if repeated
            && matches!(
                self.start_selection.highlight(),
                Some(flamewm_shell_core::selection::Highlight::Keyboard(_))
            )
        {
            return Ok(());
        }
        // The pointer is over an app row: a session row no longer owns the highlight.
        self.start_view.note_hover_slot(Some(slot));
        self.start_session_highlight = None;
        if self.start_selection.hover(slot, count) {
            self.project_start_selection_inner(runtime, false, false)?;
        }
        Ok(())
    }

    /// The session row currently holding hover or keyboard identity, if any. Keys
    /// activate through `start_session_keyboard_row`; the projection paint reads the kind too.
    pub(crate) fn start_session_row(&self) -> Option<SessionRow> {
        let row = self.start_session_highlight?.row;
        // A capability change can hide the highlighted row without a
        // reprojection running first; activation must not dispatch it.
        self.is_visible_start_session_row(row).then_some(row)
    }

    /// The session row the keyboard owns: the only one Space and Enter may activate. A
    /// pointer hover highlights a row too, and a stray Space or Enter must not turn that
    /// hover into a session action (Shut Down on an empty search).
    pub(crate) fn start_session_keyboard_row(&self) -> Option<SessionRow> {
        let highlight = self.start_session_highlight?;
        let keyboard_owned = highlight.kind == SessionHighlightKind::Keyboard;
        (keyboard_owned && self.is_visible_start_session_row(highlight.row))
            .then_some(highlight.row)
    }

    /// Pointer over session row `row`: it takes the one highlight, so the app-slot
    /// selection resets (and repaints) first. A repeat hover over the same row is a
    /// no-op, ahead of any repaint.
    pub(crate) fn hover_start_session_row(
        &mut self,
        runtime: &mut SurfaceRuntime,
        row: SessionRow,
    ) -> Result<(), UiBackendError> {
        // A stale router event can name a row a capability change just hid
        // (still in the pre-reprojection document): never let hover claim it,
        // mirroring the `start_session_row` accessor filter for activation.
        if !self.is_visible_start_session_row(row) {
            return Ok(());
        }
        // A row already holding the highlight (hover, or keyboard ownership the
        // pointer has not taken back) is a no-op, ahead of any repaint.
        if self.start_session_row() != Some(row) {
            self.reset_start_selection(runtime)?;
            self.start_session_highlight = Some(SessionHighlight::hover(row));
            self.project_start_selection_inner(runtime, false, false)?;
        }
        Ok(())
    }

    /// Router entry for session-row hover, by action id. `true` when `action` names a
    /// session row (hover inside takes its identity; hover outside clears it); `false`
    /// leaves the event to the calls that follow.
    pub(crate) fn hover_start_session_action(
        &mut self,
        runtime: &mut SurfaceRuntime,
        action: &str,
        inside: bool,
    ) -> Result<bool, UiBackendError> {
        let Some(row) = SessionRow::for_action(action) else {
            return Ok(false);
        };
        if inside {
            self.hover_start_session_row(runtime, row)?;
        } else {
            self.reset_start_selection(runtime)?;
        }
        Ok(true)
    }

    /// Clears the Start selection (pointer left the list or the list content changed).
    /// Session-row identity clears with it: category switches and row leaves both land
    /// here, and a session row from the previous category must not survive either.
    pub(crate) fn reset_start_selection(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.start_session_highlight = None;
        let had_highlight = self.start_selection.reset();
        if had_highlight || self.start_highlight.is_some() {
            self.project_start_selection_inner(runtime, false, false)?;
        }
        Ok(())
    }

    /// The highlighted app-slot selection as an app id, for carrying across a
    /// reprojection that keeps the same application set (an icon/scale-only
    /// refresh). The stored cursor is only a window slot index, so a slot
    /// alone cannot prove it still names the same app after the rows were
    /// rewritten; the id can.
    pub(crate) fn preserved_start_selection(
        &self,
    ) -> Option<(
        flamewm_shell_core::selection::Highlight,
        flamewm_api::DesktopAppId,
    )> {
        let highlight = self.start_selection.highlight()?;
        let slot = self.start_selection.highlighted()?;
        let app_id = self.start_app_for_slot(slot)?;
        Some((highlight, app_id))
    }

    /// Restores a selection captured by `preserved_start_selection` after a
    /// same-app-set reprojection: the slot is recomputed from the app id
    /// against the (clamped) scroll offset, so a reflowed window lands back
    /// on the same application instead of whatever now occupies the old
    /// slot. An app that left the visible window clears the selection, as
    /// a stale slot cursor would have in `project_start_selection`.
    pub(crate) fn restore_start_selection(
        &mut self,
        preserved: Option<(
            flamewm_shell_core::selection::Highlight,
            flamewm_api::DesktopAppId,
        )>,
    ) {
        use flamewm_shell_core::selection::Highlight;
        let Some((highlight, app_id)) = preserved else {
            self.start_selection.reset();
            return;
        };
        let total = projection::start_program_row_count(
            &self.start_model,
            self.start_category,
            &self.start_query,
        );
        let scroll = self.start_scroll_rows_for(total);
        let visible = total
            .saturating_sub(scroll)
            .min(async_projection::START_APP_SLOT_COUNT);
        let slot = projection::start_program_rows(
            &self.start_model,
            self.start_category,
            &self.start_query,
        )
        .iter()
        .position(|row| matches!(row, projection::ProgramRow::App(app) if app.id == app_id))
        .and_then(|absolute| absolute.checked_sub(scroll))
        .filter(|slot| *slot < visible);
        match slot {
            Some(slot) => match highlight {
                Highlight::Keyboard(_) => {
                    let _ = self.start_selection.jump(slot, visible);
                }
                Highlight::Hover(_) => {
                    let _ = self.start_selection.hover(slot, visible);
                }
            },
            None => {
                self.start_selection.reset();
            }
        }
    }

    /// Un-trusts the painted caches an aborted pass may not have repainted onto a
    /// rewritten document, so the delta retry repaints instead of skipping on a
    /// store that still claims the pre-rewrite paint. A stored category equal to
    /// the current one drops to `None` (the same rule the fill error below
    /// applies); a stored older category stays, so its stale clear is redone.
    /// A session row already stored as current flips kind, so the retry's
    /// painted-vs-current gate repaints that row (the delta repaints a
    /// same-index row regardless of kind, and the row needs no clear). A
    /// session store that differs from current already forces the repaint.
    fn invalidate_start_paint_after_err(&mut self) {
        if self.painted_start_category == Some(self.start_category) {
            self.painted_start_category = None;
        }
        if self.start_session_painted == self.start_session_highlight {
            if let Some(painted) = self.start_session_painted {
                self.start_session_painted = Some(match painted.kind {
                    SessionHighlightKind::Hover => SessionHighlight::keyboard(painted.row),
                    SessionHighlightKind::Keyboard => SessionHighlight::hover(painted.row),
                });
            }
        }
    }

    pub(super) fn project_start_selection(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // The default for callers that just rewrote a Start document (full
        // projection, scroll window, scale refresh): the fresh nodes carry no
        // highlight fill, so the delta must repaint the current row even when
        // it equals the last painted one. Delta-only callers (keyboard,
        // hover, wheel, reset) use the inner pass with `false` instead.
        self.project_start_selection_inner(runtime, true, false)
    }

    /// Selection pass after a rail borrow already painted the open-category fill
    /// (`project_start_rail_with_category`): the documents were rewritten, so the
    /// delta still repaints the current row, but the fill must not be written twice.
    pub(super) fn project_start_selection_after_category_fill(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.project_start_selection_inner(runtime, true, true)
    }

    fn project_start_selection_inner(
        &mut self,
        runtime: &mut SurfaceRuntime,
        documents_rewritten: bool,
        category_fill_painted: bool,
    ) -> Result<(), UiBackendError> {
        // Visible-row highlight: the selection's row filtered to the scrolled window. Its
        // lit state decides the open-category fill, which `project_start` paints inside the
        // rail borrow (see `category_fill_painted`).
        let highlighted = self.start_visible_highlight();
        // The row list shrank under the cursor: drop the stale cursor too, so the next arrow key
        // starts from the top and Enter falls back to the default row instead of a missing one.
        if highlighted.is_none() && self.start_selection.highlighted().is_some() {
            self.start_selection.reset();
        }
        let previous = self.start_highlight;
        // The highlighted rows live where the list is drawn: the rail during search,
        // the flyout for category and All Programs lists. The old row is cleared on the
        // surface that painted it, so a query change cannot strand a tinted ghost row.
        let in_rail = !self.start_query.trim().is_empty();
        let target = |rail: bool| {
            if rail {
                self.surfaces.start
            } else {
                self.surfaces.start_flyout
            }
        };
        let (old_surface, new_surface) = (target(self.start_highlight_in_rail), target(in_rail));
        let previous_on_new = if old_surface == new_surface {
            previous
        } else {
            if previous.is_some() {
                let cleared = runtime.with_document(old_surface, |document| {
                    async_projection::project_start_highlight_delta(document, previous, None)
                });
                // Clear-only pass: an absent previous slot holds no tint to
                // strand, so it is already cleared. Swallowing it here keeps
                // the pass from re-aborting on the same missing node forever
                // (`start_highlight` would never advance to the new surface).
                if let Err(error) = cleared {
                    let already_clear = matches!(
                        &error,
                        UiBackendError::Document(message) if is_missing_node_error(message)
                    );
                    if !already_clear {
                        self.invalidate_start_paint_after_err();
                        return Err(error);
                    }
                }
            }
            None
        };
        // Ownership kind rides along so the delta paints the hover wash or the
        // keyboard fill/ring; a same-index change of kind must repaint that row.
        let highlighted_kind = highlighted.map(|index| match self.start_selection.highlight() {
            Some(flamewm_shell_core::selection::Highlight::Keyboard(_)) => {
                flamewm_shell_core::selection::Highlight::Keyboard(index)
            }
            _ => flamewm_shell_core::selection::Highlight::Hover(index),
        });
        // The open-category fill this pass may still owe the rail. It is decided before
        // the highlight borrow so a rail highlight and that fill share one document pass
        // instead of locking the rail twice (the fill's inputs never depend on the
        // session write below).
        let category = self.start_category;
        let open_lit = highlighted.is_none()
            && !in_rail
            && self.start_model.view == flamewm_shell_core::start_menu::StartView::Categories;
        let was_open_lit = documents_rewritten
            || previous.is_none()
                && !self.start_highlight_in_rail
                && self.start_model.view == flamewm_shell_core::start_menu::StartView::Categories;
        let painted_category = self.painted_start_category;
        let category_changed = painted_category != Some(category);
        let stale_category = if documents_rewritten || category_fill_painted {
            None
        } else {
            painted_category.filter(|previous| *previous != category)
        };
        let fill_needed = !category_fill_painted
            && (documents_rewritten || category_changed || was_open_lit != open_lit);
        // Both-none writes nothing in the delta (and the cross-surface clear
        // above already ran), so skip entering the document at all. A
        // same-index row still repaints below: `start_highlight` stores no
        // kind, so a hover/keyboard swap on that row cannot be told apart
        // from an unchanged paint here.
        let rail_fill_combined = fill_needed
            && new_surface == self.surfaces.start
            && (previous_on_new.is_some() || highlighted_kind.is_some());
        if rail_fill_combined {
            // One rail borrow: the highlight delta, then the stale clear and the fill,
            // the exact order the separate passes wrote them.
            let painted = runtime.with_document(self.surfaces.start, |document| {
                async_projection::project_start_highlight_and_category_fill(
                    document,
                    previous_on_new,
                    highlighted_kind,
                    stale_category,
                    category,
                    open_lit,
                )
            });
            if let Err(error) = painted {
                self.invalidate_start_paint_after_err();
                // Same trust rule as a fill-only failure: a pending stale category stays
                // stored so its clear is redone before the new fill on retry.
                if stale_category.is_none() {
                    self.painted_start_category = None;
                }
                return Err(error);
            }
            self.painted_start_category = Some(category);
        } else if previous_on_new.is_some() || highlighted_kind.is_some() {
            let painted = runtime.with_document(new_surface, |document| {
                async_projection::project_start_highlight_delta(
                    document,
                    previous_on_new,
                    highlighted_kind,
                )
            });
            if let Err(error) = painted {
                self.invalidate_start_paint_after_err();
                return Err(error);
            }
        }
        // A capability change (or a view/category/query change) can hide the
        // highlighted row in the flyout rewrite above: drop its identity here
        // so the delta clears the painted row instead of repainting the now
        // hidden node, and no later activation can target it.
        if self
            .start_session_highlight
            .is_some_and(|highlight| !self.is_visible_start_session_row(highlight.row))
        {
            self.start_session_highlight = None;
        }
        // Session rows share the one-highlight rule: paint only the delta from the
        // last painted session row, on the flyout surface the rows live in. The
        // kind rides along, so a hover/keyboard swap on the same row repaints it.
        // Scale-only reprojection needs no session preserve/restore (unlike the
        // app slot above): `preserved_start_selection` never touches
        // `start_session_highlight`/`start_session_painted`, the row enum index
        // is scale-stable, and the delta repaints the current row by node id
        // after the flyout document is rewritten, so the highlight lands on the
        // same row at the new scale. On a delta-only pass (no document rewrite)
        // an unchanged painted identity — row and kind, both stored — skips the
        // document entirely instead of repainting the same node.
        let session_painted = self.start_session_painted.map(SessionHighlight::highlight);
        let session_current = self
            .start_session_highlight
            .map(SessionHighlight::highlight);
        // A both-none delta writes nothing, so after a rewrite there is no tint
        // to clear: skip the borrow instead of dropping the flyout layout memo
        // for an empty pass.
        if (documents_rewritten || self.start_session_painted != self.start_session_highlight)
            && (session_painted.is_some() || session_current.is_some())
        {
            let painted = runtime.with_document(self.surfaces.start_flyout, |document| {
                async_projection::project_start_session_delta(
                    document,
                    session_painted,
                    session_current,
                )
            });
            if let Err(error) = painted {
                self.invalidate_start_paint_after_err();
                return Err(error);
            }
        }
        self.start_session_painted = self.start_session_highlight;
        // One selection visual at a time: the open category's rail fill steps aside while an app
        // row owns the highlight (keyboard or pointer) and returns once the highlight clears.
        // The fill helper allocates its node id and writes background/border
        // on every call. On a delta-only pass the lit state derives from the
        // same painted index/rail/view it had at the last pass, so an unchanged
        // state needs no rewrite; after a document rewrite the rail repainted
        // the fill and this pass must clear or restore it. The painted category
        // is stored alongside, so the skip no longer depends on every caller
        // routing a category change through a full reprojection: a delta-only
        // caller that mutated the category is caught by the mismatch below and
        // the fill is written for the new category. Query/view changes that
        // leave the category alone keep the stored value, so they still skip.
        if category_fill_painted {
            // `project_start` painted the fill inside the rail borrow; record it so the
            // delta skip below sees the written state instead of rewriting it.
            self.painted_start_category = Some(category);
        } else if !rail_fill_combined && fill_needed {
            // On a delta-only category change the previous category's node was
            // not rewritten, so its fill is still lit in the document: clear it
            // before painting the new category, or both rows stay lit.
            let fill = runtime.with_document(self.surfaces.start, |document| {
                if let Some(stale_category) = stale_category {
                    let cleared_stale = async_projection::project_open_category_fill(
                        document,
                        stale_category,
                        false,
                    );
                    // Clear-only: an absent stale node cannot stay lit, so the
                    // error is already-clear and the fill below still runs.
                    // Without this, `painted_start_category` keeps the stale
                    // value and every retry re-aborts on the same clear,
                    // never reaching the new category's fill.
                    if let Err(error) = cleared_stale {
                        if !is_missing_node_error(&error) {
                            return Err(error);
                        }
                    }
                }
                async_projection::project_open_category_fill(document, category, open_lit)
            });
            // A partial fill (background written, border rejected) must not be
            // trusted by the skip above on the next delta-only pass. When no
            // stale category is pending, dropping the stored category makes
            // that pass see a mismatch and rewrite the fill; the document
            // rewrite that usually triggers this case already cleared the old
            // nodes. A pending stale category stays stored instead, so its
            // clear is redone before the new fill on retry.
            if fill.is_err() && stale_category.is_none() {
                self.painted_start_category = None;
            }
            fill?;
            self.painted_start_category = Some(category);
        }
        self.start_highlight = highlighted;
        self.start_highlight_in_rail = in_rail;
        Ok(())
    }

    pub(crate) fn launch_start_slot(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
    ) -> Result<(), UiBackendError> {
        let index = self.start_index_for_slot(slot);
        // One row lookup serves the session check, the application id and its name; the
        // three full row-list builds it replaces ran the O(apps) projection three times.
        let row = projection::start_program_row_at(
            &self.start_model,
            self.start_category,
            &self.start_query,
            index,
        );
        if let Some(projection::ProgramRow::Session(action)) = row {
            self.submit(ControlRequest::SessionAction(action));
            self.close_transients(runtime)?;
            self.end_start_session();
            return Ok(());
        }
        let Some(projection::ProgramRow::App(application)) = row else {
            return Ok(());
        };
        // One launch per Start session: a repeated activation (key repeat, Return plus a
        // second route, click while pending) must not enqueue a duplicate and overwrite the
        // pending invocation, whose outcome would then be dropped. A context left over from
        // a closed or replaced popup session does not block the current one.
        if self.active_start_launch.as_ref().is_some_and(|context| {
            start_launch_session_matches(context, self.start_open, self.popup_session.active())
        }) {
            return Ok(());
        }
        let app_id = application.id.clone();
        let app_name = application.name.clone();
        self.start_error = None;
        self.project_start_error_line(runtime);
        let Some(lease) = self
            .popup_session
            .active()
            .filter(|lease| lease.kind == flamewm_shell_core::popup_session::PopupKind::Start)
            .cloned()
        else {
            return Ok(());
        };
        // The menu stays open until the launch result arrives: success closes
        // it in `apply_start_launch_outcomes`, failure keeps it open with the
        // Start error line. Submission itself never blocks.
        let invocation = flamewm_shell::control_actions::enqueue_start_launch(
            self.dispatcher.as_ref(),
            app_name,
            ControlRequest::LaunchApplication {
                app: app_id,
                options: flamewm_api::applications::ApplicationLaunchOptions::default(),
            },
        );
        self.active_start_launch = Some(StartLaunchContext {
            invocation,
            output: lease.output,
            popup_sequence: lease.sequence,
        });
        Ok(())
    }

    /// Application in the Start row `slot` (0-based), for the row context menu.
    pub(crate) fn start_app_for_slot(&self, slot: usize) -> Option<flamewm_api::DesktopAppId> {
        projection::start_application_for_slot(
            &self.start_model,
            self.start_category,
            &self.start_query,
            self.start_index_for_slot(slot),
        )
    }

    /// Adds or removes `app_id` from Favorites. The list is applied locally at once and
    /// persisted as `startFavorites` through the dispatcher worker (never blocks).
    pub(crate) fn toggle_start_favorite(
        &mut self,
        runtime: &mut SurfaceRuntime,
        app_id: &flamewm_api::DesktopAppId,
    ) -> Result<(), UiBackendError> {
        let ids = toggled_favorites(self.start_model.favorites(), app_id.as_str());
        let encoded = flamewm_shell_core::start_menu::encode_favorites(&ids);
        self.start_model.set_favorites(ids);
        self.leave_empty_favorites_category();
        // Favorites reorder and remove rows under the pointer: the slot that was highlighted
        // now holds a different application, so the transient highlight must not follow it.
        self.start_selection.reset();
        self.project_start(runtime)?;
        self.submit(ControlRequest::ApplySettings(SettingsTransaction {
            expected_revision: self.settings_revision,
            changes: vec![flamewm_api::settings::SettingsChange {
                key: flamewm_platform::settings::START_FAVORITES_KEY.to_owned(),
                value: Some(SettingValue::Text(encoded)),
            }],
            reset_section: None,
        }));
        Ok(())
    }

    /// The Favorites view has no entry without favorites: it falls back to All. A category
    /// change rebinds every row, so it clears the transient highlight and the list offset here
    /// instead of leaving them to whichever caller happens to reproject next.
    pub(crate) fn leave_empty_favorites_category(&mut self) {
        let next = crate::start::category_after_favorites(
            self.start_category,
            self.start_model.favorites().is_empty(),
        );
        if next != self.start_category {
            self.start_category = next;
            self.start_scroll = 0;
            self.start_selection.reset();
        }
    }

    /// Apply Start launch results drained from the mutation result source.
    /// A failure sets the Start error line and keeps the menu open; a success
    /// clears the line and closes the menu that launched it.
    pub(super) fn apply_start_launch_outcomes(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        use flamewm_shell::control_actions::{start_error_after_launch, StartLaunchOutcome};
        let outcomes = flamewm_shell::control_actions::take_launch_outcomes();
        let Some(context) = self.active_start_launch.as_ref() else {
            return Ok(());
        };
        let Some(outcome) =
            flamewm_shell::control_actions::matching_launch_outcome(outcomes, context.invocation)
        else {
            return Ok(());
        };
        if !start_launch_session_matches(context, self.start_open, self.popup_session.active()) {
            self.active_start_launch = None;
            return Ok(());
        }
        self.start_error = start_error_after_launch(&outcome);
        if matches!(outcome, StartLaunchOutcome::Started { .. }) {
            self.active_start_launch = None;
            return self.close_transients(runtime);
        }
        self.active_start_launch = None;
        // The error line changes the flyout's row layout, so the highlighted slot may now hold a
        // different row; clear the transient highlight before the full reprojection.
        self.start_selection.reset();
        // Reproject both Start documents so the flyout reserves the error line's row, then
        // re-fit the rail and reposition the flyout.
        self.project_start(runtime)?;
        runtime.redraw(self.surfaces.start)?;
        if self.surfaces.is_start_flyout_shown() {
            runtime.redraw(self.surfaces.start_flyout)?;
        }
        Ok(())
    }

    /// Project the Start error line into the flyout document. Errors
    /// are nonfatal diagnostics so a projection fault never breaks the loop.
    pub(super) fn project_start_error_line(&mut self, runtime: &mut SurfaceRuntime) {
        let message = self.start_error.clone();
        let result = runtime.with_document(self.surfaces.start_flyout, |document| {
            projection::project_start_error(document, message.as_deref())
        });
        if let Err(error) = result {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: start error line projection failed: {error:?}"
            );
        }
    }

    /// Applies the Start slide for the next show/hide. Derived from the cached
    /// settings and the current panel edge, so it runs before each open and
    /// after each settings projection. A rejected slide is nonfatal and
    /// falls back to the immediate show path.
    pub(super) fn apply_start_slide(&mut self, runtime: &mut SurfaceRuntime) {
        // Magic Lamp folds into the panel's Start button; without its layout the show stays immediate.
        let start_button = runtime
            .node_device_rect_by_id(
                self.surfaces.selected_panel(),
                flamewm_shell::popup_role::PopupRole::Start.source_node_id(),
            )
            .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
            .map(|rect| {
                (
                    rect.x as i32,
                    rect.y as i32,
                    rect.width.max(1.0) as u32,
                    rect.height.max(1.0) as u32,
                )
            });
        let slide = self.settings_cache.as_ref().and_then(|snapshot| {
            crate::entry::settings_projection::start_slide(
                snapshot,
                self.surfaces.panel_edge(),
                start_button,
            )
        });
        self.surfaces.set_start_motion(slide.is_some());
        if let Err(error) = runtime.set_slide(self.surfaces.start, slide) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: start slide setup failed (nonfatal): {error:?}"
            );
            let _ = runtime.set_slide(self.surfaces.start, None);
        }
        // Same Start preference and speed for task menu, media, and status popups. Magic Lamp
        // has no popup target, so the popup slide never takes the start_button path.
        let popup_slide = self.settings_cache.as_ref().and_then(|snapshot| {
            crate::entry::settings_projection::start_slide(
                snapshot,
                self.surfaces.panel_edge(),
                None,
            )
        });
        self.surfaces.set_popup_slide(popup_slide);
    }

    /// Installs the Start popup backdrop percents; the snapshot itself is captured on each first show.
    pub(super) fn apply_start_backdrop(&mut self, runtime: &mut SurfaceRuntime) {
        let percents = self
            .settings_cache
            .as_ref()
            .map(crate::entry::settings_projection::surface_backdrop_percents);
        let Some(percents) = percents else {
            return;
        };
        // The media and AI-usage popovers use the same frosted surface as Start and the
        // context menus; without it they were fully transparent glass-less rectangles.
        for (name, surface) in [
            ("start", self.surfaces.start),
            ("start_flyout", self.surfaces.start_flyout),
            ("media", self.surfaces.media),
            ("usage", self.surfaces.usage),
        ] {
            if let Err(error) = self.set_popup_backdrop_cached(runtime, surface, percents) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: {name} backdrop failed (nonfatal): {error:?}"
                );
            }
        }
    }
}

/// Favorites after toggling `app_id`: removed when present, appended when absent.
#[must_use]
pub(crate) fn toggled_favorites(current: &[String], app_id: &str) -> Vec<String> {
    let mut ids = current.to_vec();
    match ids.iter().position(|id| id == app_id) {
        Some(index) => {
            ids.remove(index);
        }
        None => ids.push(app_id.to_owned()),
    }
    ids
}

#[cfg(test)]
mod favorite_tests {
    use super::toggled_favorites;

    #[test]
    fn toggle_appends_then_removes_and_keeps_order() {
        let ids = toggled_favorites(&["a.desktop".to_owned()], "b.desktop");
        assert_eq!(ids, ["a.desktop", "b.desktop"]);
        let ids = toggled_favorites(&ids, "a.desktop");
        assert_eq!(ids, ["b.desktop"]);
        assert_eq!(toggled_favorites(&[], "x.desktop"), ["x.desktop"]);
        assert_eq!(
            toggled_favorites(&["x.desktop".to_owned()], "x.desktop"),
            Vec::<String>::new()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::production_source;

    #[test]
    fn session_rows_dispatch_the_same_action_as_their_pointer_buttons() {
        use super::SessionRow;
        use crate::{ShellControl, ShellRuntime, ShellSnapshot};
        use flamewm_api::session::SessionAction;

        let template = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ui/shell/start-flyout.html"
        ));
        for (row, node, action) in [
            (SessionRow::Lock, "lock", SessionAction::Lock),
            (SessionRow::Logout, "logout", SessionAction::Logout),
            (SessionRow::Suspend, "suspend", SessionAction::Suspend),
            (SessionRow::Hibernate, "hibernate", SessionAction::Hibernate),
            (SessionRow::Reboot, "reboot", SessionAction::Reboot),
            (SessionRow::Shutdown, "shutdown", SessionAction::Shutdown),
        ] {
            assert_eq!(row.node_id(), format!("start-session-{node}"));
            let button = template
                .split_once(&format!("id=\"start-session-{node}\""))
                .and_then(|(_, rest)| rest.split_once('>'))
                .map(|(button, _)| button)
                .expect("session button exists");
            let pointer_action = format!("data-action=\"{}\"", row.action_id());
            assert!(button.contains(&pointer_action), "{node} button action");
            assert_eq!(SessionRow::for_action(row.action_id()), Some(row));
            let mut runtime = ShellRuntime::new(ShellSnapshot::default());
            runtime.dispatch(row.action_id());
            assert_eq!(
                runtime.drain_controls().collect::<Vec<_>>(),
                vec![ShellControl::SessionAction(action)],
                "{node} keyboard action"
            );
        }
    }

    #[test]
    fn space_and_enter_activate_only_a_keyboard_owned_session_row() {
        // A pointer hover owns the same row identity; the key paths must read the
        // keyboard-only accessor, or a stray Space on an empty search runs Shut Down.
        let route = include_str!("../event_router/route.rs");
        assert!(!route.contains("self.start_session_row()"));
        assert_eq!(
            route.matches("self.start_session_keyboard_row()").count(),
            3
        );
    }

    #[test]
    fn category_selection_keeps_the_rail_view() {
        let source = production_source();
        let body = source
            .split_once("fn open_start_surface(")
            .and_then(|(_, rest)| rest.split_once("\n    }\n"))
            .map(|(body, _)| body)
            .expect("open_start_surface must exist");
        assert!(
            !body.contains("self.reset_start_view()"),
            "open_start_surface must not re-apply the configured view over the category \
             a rail hover or click just selected"
        );
        let toggle = source
            .split_once("ShellControl::ToggleStart {")
            .and_then(|(_, rest)| rest.split_once("ShellControl::ToggleLauncher"))
            .map(|(body, _)| body)
            .expect("ToggleStart branch must exist");
        assert!(
            toggle.contains("self.reset_start_view();"),
            "a real Start open must still apply the configured initial view"
        );
    }

    #[test]
    fn monitor_scoped_start_toggle_transfers_only_when_the_target_output_changes() {
        let output_a = flamewm_api::OutputId::new("A");
        let output_b = flamewm_api::OutputId::new("B");
        assert_eq!(
            super::start_toggle_action(false, None, &output_a),
            super::StartToggleAction::Open,
        );
        assert_eq!(
            super::start_toggle_action(true, Some(&output_a), &output_a),
            super::StartToggleAction::Close,
        );
        assert_eq!(
            super::start_toggle_action(true, Some(&output_a), &output_b),
            super::StartToggleAction::Transfer,
        );
        assert_eq!(
            super::start_toggle_action(true, None, &output_b),
            super::StartToggleAction::Transfer,
        );
    }

    #[test]
    fn start_launch_result_cannot_cross_the_popup_session_origin() {
        use flamewm_shell_core::popup_session::{PopupKind, PopupLease};
        let context = super::StartLaunchContext {
            invocation: 8,
            output: flamewm_api::OutputId::new("A"),
            popup_sequence: 12,
        };
        let lease_a = PopupLease {
            output: flamewm_api::OutputId::new("A"),
            kind: PopupKind::Start,
            topology_generation: 3,
            panels_revision: 6,
            sequence: 12,
        };
        let lease_b = PopupLease {
            output: flamewm_api::OutputId::new("B"),
            sequence: 13,
            ..lease_a.clone()
        };
        assert!(super::start_launch_session_matches(
            &context,
            true,
            Some(&lease_a)
        ));
        assert!(!super::start_launch_session_matches(
            &context,
            true,
            Some(&lease_b)
        ));
        assert!(!super::start_launch_session_matches(
            &context,
            false,
            Some(&lease_a)
        ));
    }

    #[test]
    fn start_slide_pass_also_arms_popup_slide_without_start_button_target() {
        let source = production_source();
        let body = source
            .split_once("fn apply_start_slide(")
            .and_then(|(_, rest)| rest.split_once("\n    }\n"))
            .map(|(body, _)| body)
            .expect("apply_start_slide must exist");
        let body: String = body.split_whitespace().collect();
        assert!(
            body.contains("self.surfaces.set_popup_slide(popup_slide);"),
            "apply_start_slide must arm the popup slide on every Start-slide refresh"
        );
        assert!(
            body.contains(
                "crate::entry::settings_projection::start_slide(snapshot,self.surfaces.panel_edge(),None"
            ),
            "popup slide must use the shared start_slide owner with no Magic Lamp target"
        );
    }
}
