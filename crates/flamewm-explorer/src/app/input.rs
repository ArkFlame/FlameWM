use super::super::*;

/// Button slots in dialog order; a dialog action name is the slot's `explorer.dialog.<slot>` suffix.
pub(crate) const DIALOG_SLOTS: [&str; 4] = ["primary", "secondary", "tertiary", "cancel"];

/// Footer focus slots of the Open With chooser, stored in `dialog_focus` while it is
/// open (the chooser and a modal dialog never coexist): rows first, then the footer
/// actions in tab order. Zero is the row list, so Escape can restore it, and it is
/// also the value the chooser restores on every close path (the next dialog must
/// not inherit a footer slot as its initial button focus).
pub(crate) const CHOOSER_FOCUS_ROWS: usize = 0;
const CHOOSER_FOCUS_OPEN: usize = 1;
const CHOOSER_FOCUS_ALWAYS: usize = 2;

/// UI font size of the path and search fields (`ui/explorer/explorer.css`).
const FIELD_FONT_PX: f32 = 13.0;
/// Average advance used for a field click only when no font is installed to measure.
const FALLBACK_CHAR_ADVANCE: f32 = 7.0;

/// Char index of the field caret nearest `local_x` (px from the text origin), measured in drawn order.
fn field_char_at(text: &str, local_x: f32) -> usize {
    flamewm_ui_x11::text_char_index_at(text, FIELD_FONT_PX, local_x)
        .unwrap_or_else(|| ((local_x / FALLBACK_CHAR_ADVANCE).round().max(0.0)) as usize)
}

/// Visible chooser rows in section order (default, suggested, more), the same
/// order the list paints. Headers are derived from these groups and never rows.
fn chooser_visible(chooser: &OpenWithChooser) -> Vec<usize> {
    let mut visible = chooser
        .apps
        .iter()
        .enumerate()
        .filter(|(_, app)| chooser.show_all || app.associated)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    visible.sort_by_key(|&index| (chooser.apps[index].group(), index));
    visible
}

/// Fixed chooser chrome heights, shared by projection and scrollbar hit-testing so the
/// painted track and the clickable track are the same rectangle.
pub(crate) const CHOOSER_HEADER_H: f32 = 92.0;
pub(crate) const CHOOSER_PAGES_H: f32 = 35.0;
pub(crate) const CHOOSER_ACTIONS_H: f32 = 85.0;
const CHOOSER_ROW_H: f32 = 40.0;

/// Wheel notches arrive as the render layer's "scroll" action; text is "dx,dy" with dy<0 for up.
/// Rows of the open menu, including the View Mode submenu: a press on one must not dismiss it.
fn is_menu_action(action: &str) -> bool {
    action.starts_with("explorer.menu") || action.starts_with("explorer.view.")
}

fn wheel_dy(e: &UiActionEvent) -> f32 {
    e.text
        .as_deref()
        .and_then(|t| t.split_once(','))
        .and_then(|(_, dy)| dy.parse::<f32>().ok())
        .unwrap_or(0.0)
}

/// Window-space geometry of the chooser dialog and its app list area.
pub(crate) struct ChooserLayout {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) apps_h: f32,
}

/// Centres the chooser, sizes it to the rows on this page (40px rows, 2px gaps, 16px of list
/// padding in explorer.css) and clamps it to the window so the sticky footer stays reachable
/// at 520x420, 320x240 and high DPI.
pub(crate) fn chooser_layout(
    window: (f32, f32),
    chooser: Option<&OpenWithChooser>,
) -> ChooserLayout {
    let visible_rows = chooser.map_or(CHOICE_ROWS, |chooser| {
        chooser
            .matching_count()
            .saturating_sub(chooser.page * CHOICE_ROWS)
            .min(CHOICE_ROWS)
            .max(1)
    }) as f32;
    let desired_h = CHOOSER_HEADER_H
        + CHOOSER_PAGES_H
        + CHOOSER_ACTIONS_H
        + 2.0
        + 16.0
        + visible_rows * CHOOSER_ROW_H
        + (visible_rows - 1.0).max(0.0) * 2.0;
    let w = 440f32.min(window.0 - 16.0).max(1.0);
    let h = desired_h.min(window.1 - 16.0).max(1.0);
    ChooserLayout {
        x: ((window.0 - w) / 2.0).max(0.0),
        y: ((window.1 - h) / 2.0).max(0.0),
        w,
        h,
        apps_h: (h - 2.0 - CHOOSER_HEADER_H - CHOOSER_PAGES_H - CHOOSER_ACTIONS_H).max(0.0),
    }
}

/// Thumb `(top, length)` for the chooser: one page is visible per viewport, so the track
/// reflects pages rather than rows. `None` when every row fits on one page.
pub(crate) fn chooser_thumb(track: f32, chooser: &OpenWithChooser) -> Option<(f32, f32)> {
    scroll::thumb_geometry(track, chooser.page_count(), 1, chooser.page)
}

/// The focused slot when it is visible, else the first visible slot (`None` when no button shows).
pub(crate) fn dialog_focus_slot(slots: &[Option<&str>; 4], wanted: usize) -> Option<usize> {
    if slots.get(wanted).is_some_and(Option::is_some) {
        Some(wanted)
    } else {
        slots.iter().position(Option::is_some)
    }
}

/// Window rows (inclusive slots from the scroll offset) that a rubber rectangle covers, or `None` while
/// the drag is still a click: both sides within 5px.
pub(crate) fn rubber_rows(
    a: (f32, f32),
    b: (f32, f32),
    top: f32,
    rows: usize,
) -> Option<(usize, usize)> {
    if (b.0 - a.0).abs() <= 5.0 && (b.1 - a.1).abs() <= 5.0 {
        return None;
    }
    let start = ((a.1.min(b.1) - top) / ROW_HEIGHT).floor().max(0.0) as usize;
    let end = ((a.1.max(b.1) - top) / ROW_HEIGHT).floor().max(0.0) as usize;
    Some((start.min(rows), end.min(rows)))
}

impl ExplorerApp {
    /// Scroll one row when an active drag reaches the list edge, retaining its latest pointer
    /// position so marquee selection is recalculated against the updated viewport.
    fn drag_autoscroll(&mut self, x: f32, y: f32) {
        let top = list_top(self.model.tabs.len() > 1);
        let bottom = (self.window.1 - STATUS_STRIP_HEIGHT).max(top);
        let delta = if y < top + 24.0 {
            -1
        } else if y > bottom - 24.0 {
            1
        } else {
            return;
        };
        let rows = self.visible_rows();
        let scrolled = {
            let tab = self.model.tab_mut();
            let before = tab.window_start(rows);
            tab.scroll_by(delta, rows);
            tab.window_start(rows) != before
        };
        if scrolled && let Some((start, _)) = self.rubber {
            let point = self.clamp_to_list(x, y);
            self.rubber = Some((start, point));
            self.model
                .tab_mut()
                .band_update(rubber_rows(start, point, top, rows), rows);
        }
    }

    /// Clamps a rubber-band point into the file list: right of the sidebar, below the header, above the status strip.
    pub(crate) fn clamp_to_list(&self, x: f32, y: f32) -> (f32, f32) {
        let top = list_top(self.model.tabs.len() > 1);
        let bottom = (self.window.1 - STATUS_STRIP_HEIGHT).max(top);
        (
            x.clamp(SIDEBAR_WIDTH, self.window.0.max(SIDEBAR_WIDTH)),
            y.clamp(top, bottom),
        )
    }

    /// Moves the chooser selection by `delta` grouped visible rows, wrapping at both
    /// ends and keeping the page showing the new selection. An off-page or cleared
    /// selection starts from the nearest end instead of skipping a row.
    fn chooser_move(&mut self, delta: isize) {
        let Some(chooser) = self.chooser.as_mut() else {
            return;
        };
        let visible = chooser_visible(chooser);
        if visible.is_empty() {
            return;
        }
        let len = visible.len();
        let position = chooser
            .selected
            .and_then(|selected| visible.iter().position(|&index| index == selected));
        let next = match position {
            Some(position) => (position as isize + delta).rem_euclid(len as isize) as usize,
            None if delta >= 0 => 0,
            None => len - 1,
        };
        chooser.selected = Some(visible[next]);
        chooser.page = next / CHOICE_ROWS;
    }

    /// Moves the chooser selection by one page, clamped instead of wrapped so
    /// repeated Page keys stop at the first and last row.
    fn chooser_page_move(&mut self, delta: isize) {
        let Some(chooser) = self.chooser.as_mut() else {
            return;
        };
        let visible = chooser_visible(chooser);
        if visible.is_empty() {
            return;
        }
        let last = visible.len() - 1;
        let base = chooser
            .selected
            .and_then(|selected| visible.iter().position(|&index| index == selected))
            .unwrap_or(chooser.page * CHOICE_ROWS);
        let target =
            (base as isize + delta * CHOICE_ROWS as isize).clamp(0, last as isize) as usize;
        chooser.selected = Some(visible[target]);
        chooser.page = target / CHOICE_ROWS;
    }

    /// Selects the first or last grouped visible row and its page.
    fn chooser_edge(&mut self, last: bool) {
        let Some(chooser) = self.chooser.as_mut() else {
            return;
        };
        let visible = chooser_visible(chooser);
        let Some(&index) = (if last {
            visible.last()
        } else {
            visible.first()
        }) else {
            return;
        };
        chooser.selected = Some(index);
        chooser.page = if last {
            visible.len().saturating_sub(1) / CHOICE_ROWS
        } else {
            0
        };
    }

    /// Wheel notches page the chooser list like Page Up/Down, bounded at both ends.
    fn chooser_wheel(&mut self, dy: f32) {
        if dy != 0.0 {
            self.chooser_page_move(if dy < 0.0 { -1 } else { 1 });
        }
    }

    /// Sets the chooser page and keeps the selection on it: a selection already on the page
    /// stays, otherwise the first row of the page is selected. Pages are clamped.
    fn chooser_set_page(&mut self, page: usize) {
        let Some(chooser) = self.chooser.as_mut() else {
            return;
        };
        let page = page.min(chooser.page_count().saturating_sub(1));
        chooser.page = page;
        let visible = chooser_visible(chooser);
        let start = page * CHOICE_ROWS;
        let on_page = chooser
            .selected
            .and_then(|selected| visible.iter().position(|&index| index == selected))
            .is_some_and(|position| position / CHOICE_ROWS == page);
        if !on_page {
            chooser.selected = visible.get(start).copied();
        }
    }

    /// Chooser scrollbar: thumb drag maps pixels to pages, a track click pages towards the
    /// click. Both end in `chooser_set_page`, so the selection follows the painted page.
    fn chooser_scrollbar_event(&mut self, action: &str, e: &UiActionEvent) {
        let Some(chooser) = self.chooser.as_ref() else {
            return;
        };
        let layout = chooser_layout(self.window, Some(chooser));
        let total = chooser.page_count();
        let page = chooser.page.min(total.saturating_sub(1));
        let thumb = chooser_thumb(layout.apps_h, chooser);
        let track_top = layout.y + 1.0 + CHOOSER_HEADER_H;
        match e.phase {
            UiActionPhase::Press if e.button == 1 && e.inside => {
                if action == "thumb" {
                    self.scroll_drag = Some((e.y, page));
                } else if let Some((thumb_top, _)) = thumb {
                    self.chooser_set_page(if e.y < track_top + thumb_top {
                        page.saturating_sub(1)
                    } else {
                        (page + 1).min(total.saturating_sub(1))
                    });
                }
            }
            UiActionPhase::Motion => {
                if let Some((start_y, start_page)) = self.scroll_drag {
                    let target =
                        scroll::drag_origin(layout.apps_h, total, 1, start_page, e.y - start_y);
                    self.chooser_set_page(target);
                }
            }
            UiActionPhase::Release => self.scroll_drag = None,
            _ => {}
        }
    }

    /// Cycles footer focus rows -> Open -> Always open (reverse with Shift+Tab).
    /// Without a selected row the footer is hidden, so focus stays on the rows.
    fn chooser_focus_footer(&mut self, forward: bool) {
        const ORDER: [usize; 3] = [CHOOSER_FOCUS_ROWS, CHOOSER_FOCUS_OPEN, CHOOSER_FOCUS_ALWAYS];
        let Some(chooser) = self.chooser.as_ref() else {
            return;
        };
        if chooser.selected.is_none() {
            self.dialog_focus = CHOOSER_FOCUS_ROWS;
            return;
        }
        let position = ORDER
            .iter()
            .position(|&slot| slot == self.dialog_focus)
            .unwrap_or(0);
        let next = if forward {
            (position + 1) % ORDER.len()
        } else {
            (position + ORDER.len() - 1) % ORDER.len()
        };
        self.dialog_focus = ORDER[next];
    }

    /// Enter: a focused footer action activates only itself; on the rows it opens
    /// the selected app. Always open is never implied by a row Enter.
    fn chooser_enter(&mut self) {
        let action = match self.dialog_focus {
            CHOOSER_FOCUS_ALWAYS => mime::ChooserAction::AlwaysOpen,
            _ => mime::ChooserAction::Open,
        };
        self.commit_chooser(action);
    }

    /// Sends one accepted chooser intent to the MIME worker. The target snapshot
    /// and the selected desktop id are read once here; revalidation, the
    /// Always-open write and the launch run on that worker. A pending intent
    /// blocks every further action, so one chooser can never launch twice.
    fn commit_chooser(&mut self, action: mime::ChooserAction) {
        let Some(chooser) = self.chooser.as_ref() else {
            return;
        };
        if chooser.pending.is_some() {
            return;
        }
        let Some(app) = chooser.selected_choice() else {
            self.model.status = if chooser.apps.is_empty() {
                "No applications available to open this file".into()
            } else {
                "Select an application first".into()
            };
            return;
        };
        let desktop_id = app.entry.id().as_str().to_owned();
        let path = chooser.path.clone();
        let mime = chooser.mime.clone();
        let generation = chooser.generation;
        let request = self.chooser_request;
        if !self
            .chooser
            .as_mut()
            .is_some_and(|chooser| chooser.begin_intent(action))
        {
            return;
        }
        let job = ChooserJob::Commit {
            request,
            generation,
            action,
            desktop_id,
            path,
            mime,
        };
        if self.chooser_tx.send(job).is_err() {
            if let Some(chooser) = self.chooser.as_mut() {
                chooser.finish_intent(action);
            }
            self.model.status = "Open With service unavailable".into();
        }
    }

    /// `shift` is the Shift state of the event that summoned the menu, so a menu opened with Shift held
    /// shows Delete permanently at once.
    pub(crate) fn open_entry_context(&mut self, path: PathBuf, x: f32, y: f32, shift: bool) {
        if !self.model.tab().selected_paths.contains(&path) {
            self.model.tab_mut().select_one(path);
        }
        self.last_click = None;
        self.context_on_entry = true;
        self.context_place = None;
        self.context_field = false;
        self.menu_shift.sync(shift);
        self.context = Some((x, y));
        self.menu_overflow = false;
        self.context_scroll = 0;
    }

    fn open_background_context(&mut self, x: f32, y: f32) {
        self.context_on_entry = false;
        self.context_place = None;
        self.context_field = false;
        self.context = Some((x, y));
        self.menu_overflow = false;
        self.context_scroll = 0;
    }

    /// Whether a rubber Motion to `(x,y)` changes the window rows the band covers (`rubber_rows`). Only such a
    /// move can flip a row's selection, so only it needs the painted-slot scan. A corner that stays inside the
    /// same rows leaves `band_update` with the same desired rows, so the overlay alone is repainted.
    pub(crate) fn rubber_rows_move(&self, x: f32, y: f32) -> bool {
        let Some((start, corner)) = self.rubber else {
            return false;
        };
        let point = self.clamp_to_list(x, y);
        if point == corner {
            return false;
        }
        let top = list_top(self.model.tabs.len() > 1);
        let rows = self.visible_rows();
        rubber_rows(start, point, top, rows) != rubber_rows(start, corner, top, rows)
    }

    /// Selection flag of each painted row slot (the slots and entries `project_rows` paints), read before a
    /// rubber step. `project_rubber_step` compares against it, so the step repaints exactly the rows whose
    /// selection flipped, including any shift caused by a scroll since the last paint.
    pub(crate) fn marquee_selected_slots(&self) -> [bool; ROW_SLOTS] {
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        let tab = self.model.tab();
        let mut selected = [false; ROW_SLOTS];
        for (slot, flag) in selected
            .iter_mut()
            .enumerate()
            .take(flamewm_explorer::scroll::painted_slots(rows))
        {
            let index = if self.view_mode == prefs::ViewMode::Thumbnails {
                isize::try_from(origin + slot).unwrap_or(isize::MAX)
            } else {
                flamewm_explorer::row_slot_index(origin, slot)
            };
            if let Some(entry) = self.entry_at(index) {
                *flag = tab.selected_paths.contains(&entry.path);
            }
        }
        selected
    }

    pub(crate) fn event(&mut self, e: &UiActionEvent) {
        self.event_action(e);
        // Hover, and a motion with no drag in progress, never change the selection, so they cannot move
        // the preview target. Skipping them avoids cloning the selected entry on every pointer move.
        let idle_motion = e.phase == UiActionPhase::Motion
            && self.row_drag.is_none()
            && self.rubber.is_none()
            && self.col_drag.is_none()
            && self.scroll_drag.is_none();
        if e.phase != UiActionPhase::Hover && !idle_motion {
            self.sync_preview();
        }
    }

    pub(crate) fn event_action(&mut self, e: &UiActionEvent) {
        let action = e.action.as_str();
        // A wheel notch or a scrollbar drag moves only the row window and the thumb. Everything else
        // can change chrome, so it advances the projection revision and forces the next full pass.
        // Wheel over an open menu scrolls its rows, which is a chrome change.
        let rows_only = matches!(
            action,
            "scroll" | "explorer.scroll.track" | "explorer.scroll.thumb"
        ) && self.context.is_none();
        // A hover, or a motion with no drag in progress, changes no state (the window paints no hover
        // state), so it must not force the next glide frame back into a full projection.
        let passive = e.phase == UiActionPhase::Hover
            || (e.phase == UiActionPhase::Motion
                && self.row_drag.is_none()
                && self.rubber.is_none()
                && self.col_drag.is_none()
                && self.scroll_drag.is_none());
        if !rows_only && !passive {
            super::projection::note_state_change();
        }
        if let Some(divider) = action.strip_prefix("explorer.colgrip.") {
            let divider = match divider {
                "mod" => Some(Divider::Modified),
                "size" => Some(Divider::Size),
                "kind" => Some(Divider::Kind),
                _ => None,
            };
            if let Some(divider) = divider {
                self.column_grip(divider, e);
            }
            return;
        }
        if action == "explorer.scroll.track" || action == "explorer.scroll.thumb" {
            self.scrollbar_event(action, e);
            return;
        }
        if self.convert_picker.is_some() {
            if e.phase == UiActionPhase::Release
                && e.inside
                && let Some(choice) = action.strip_prefix("explorer.convert.")
            {
                self.convert_picker_action(choice);
            }
            return;
        }
        if self.chooser_loading || self.chooser.is_some() {
            // The chooser is modal: its scrollbar pages the bounded row list, and a
            // wheel notch does the same instead of scrolling the file list behind it.
            if let Some(kind) = action.strip_prefix("explorer.chooser.scroll.") {
                self.chooser_scrollbar_event(kind, e);
                return;
            }
            if action == "scroll" {
                let dy = wheel_dy(e);
                self.chooser_wheel(dy);
                return;
            }
            if e.phase == UiActionPhase::Release
                && e.inside
                && let Some(action) = action.strip_prefix("explorer.chooser.")
            {
                // Footer actions use the same worker transaction as the keys;
                // the remaining actions (cancel, pages, list, choice) stay local.
                match action {
                    "open" => self.commit_chooser(mime::ChooserAction::Open),
                    "always" => self.commit_chooser(mime::ChooserAction::AlwaysOpen),
                    _ => self.chooser_action(action),
                }
            }
            return;
        }
        // Dialogs are modal: only their own buttons and the progress Cancel react.
        if self.dialog.is_some() {
            // A dialog button runs only on the release of a press that began on it while the dialog was
            // open. The press that opened the dialog (a double-click's second press) releases where a
            // button may now sit over the list, and that release must not run it.
            if e.phase == UiActionPhase::Press {
                self.dialog_press = action.strip_prefix("explorer.dialog.").map(str::to_owned);
            }
            let pressed = if e.phase == UiActionPhase::Release {
                self.dialog_press.take()
            } else {
                None
            };
            if e.phase == UiActionPhase::Release && e.inside && e.button == 1 {
                let page = match action {
                    "explorer.properties.general" => Some(properties::PropertiesPage::General),
                    "explorer.properties.permissions" => {
                        Some(properties::PropertiesPage::Permissions)
                    }
                    "explorer.properties.details" => Some(properties::PropertiesPage::Details),
                    _ => None,
                };
                if let Some(page) = page {
                    self.set_properties_page(page);
                    return;
                }
            }
            if let Some(slot) = action.strip_prefix("explorer.dialog.")
                && e.phase == UiActionPhase::Release
                && e.inside
                && pressed.as_deref() == Some(slot)
            {
                self.cancel_pending_host_key_probe();
                self.dialog_action(slot);
            }
            return;
        }
        // An open context menu takes the wheel so rows that do not fit the window can be reached.
        if action == "scroll" && self.context.is_some() {
            let dy = wheel_dy(e);
            if dy > 0.0 {
                self.context_scroll = self.context_scroll.saturating_add(1);
            } else if dy < 0.0 {
                self.context_scroll = self.context_scroll.saturating_sub(1);
            }
            return;
        }
        // Inline renames commit when the pointer goes down elsewhere; the overflow button handles its own toggle.
        if e.phase == UiActionPhase::Press && !is_menu_action(action) {
            if matches!(self.edit, Some(EditMode::Rename | EditMode::PlaceName)) {
                let content = self.field.text.clone();
                if matches!(self.edit, Some(EditMode::PlaceName)) {
                    self.field.set(String::new());
                }
                if let Some(edit) = self
                    .edit
                    .filter(|edit| matches!(edit, EditMode::PlaceName | EditMode::Rename))
                {
                    if matches!(edit, EditMode::PlaceName) {
                        self.edit = None;
                    }
                    self.commit_edit(edit, &content);
                }
            }
            // Pressing anywhere outside an open menu closes it.
            if self.context.is_some() {
                self.context = None;
                self.menu_overflow = false;
                self.context_place = None;
            }
            // A nonempty search is applied on blur; an empty one simply collapses to its icon.
            if matches!(
                self.edit,
                Some(EditMode::Path | EditMode::Search | EditMode::Select | EditMode::BulkRename)
            ) && !action.starts_with("explorer.address")
                && !action.starts_with("explorer.search")
            {
                if matches!(self.edit, Some(EditMode::Search)) && !self.field.text.is_empty() {
                    let query = self.field.text.clone();
                    self.edit = None;
                    self.start_search(query);
                }
                self.edit = None;
                self.bulk_rename = None;
                self.context_place = None;
            }
        }
        // Mouse in the active path/search field. The field has no node-rect API, so its text origin is
        // derived from the toolbar layout (`ui/explorer/explorer.css`): the address field starts after
        // back, forward, up, refresh (4x30px tools, 6px gaps), a 1px separator and two 6px gaps, i.e.
        // x=167; the search field is 150px wide, 196px from the window's right edge (10px toolbar
        // padding, 30px menu button, 6px gap). Its text starts 34px in: 1px border, 9px padding, 16px
        // icon, 8px gap. The caret index is measured from the field text at its 13px size, in drawn
        // order, so right-to-left text maps clicks to the right char. A 7px average advance only applies
        // when no font is installed.
        if matches!(e.phase, UiActionPhase::Release) {
            self.field_drag = false;
        }
        if matches!(self.edit, Some(EditMode::Path | EditMode::Search)) {
            const ADDRESS_TEXT_X: f32 = 167.0 + 34.0;
            const SEARCH_TEXT_FROM_RIGHT: f32 = 196.0 - 34.0;
            let origin = match self.edit {
                Some(EditMode::Search) => self.window.0 - SEARCH_TEXT_FROM_RIGHT,
                _ => ADDRESS_TEXT_X,
            };
            let local_x = e.x - origin;
            let in_field = matches!(
                (&self.edit, action),
                (Some(EditMode::Path), "explorer.address")
                    | (Some(EditMode::Search), "explorer.search")
            );
            if matches!(e.phase, UiActionPhase::Motion) && self.field_drag {
                let at = field_char_at(&self.field.text, local_x);
                self.field.extend_to(at);
                return;
            }
            if matches!(e.phase, UiActionPhase::Press) && e.button == 1 && in_field {
                let at = field_char_at(&self.field.text, local_x);
                let now = Instant::now();
                let double = self
                    .field_click
                    .is_some_and(|t| now.duration_since(t) < Duration::from_millis(500));
                if double {
                    // Double-click selects the word under the pointer; the next click starts a new window.
                    let end = self.field.word_right(at);
                    let start = self.field.word_left(end);
                    self.field.move_caret(start);
                    self.field.extend_to(end);
                    self.field_click = None;
                } else {
                    self.field.move_caret(at);
                    self.field_click = Some(now);
                }
                self.field_drag = true;
                return;
            }
        }
        if let Some(slot) = action
            .strip_prefix("explorer.row.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            match e.phase {
                UiActionPhase::Press
                    if e.button == 1
                        && e.inside
                        && !e.shift_down()
                        && !e.ctrl_down()
                        && !self.busy =>
                {
                    if let Some(entry) = self.row_entry(slot) {
                        self.row_drag = Some(RowDrag::new(entry.path.clone(), e.x, e.y));
                    }
                    return;
                }
                UiActionPhase::Motion => {
                    let active = self
                        .row_drag
                        .as_mut()
                        .is_some_and(|drag| drag.motion(e.x, e.y));
                    let outside = !(0.0..self.window.0).contains(&e.x)
                        || !(0.0..self.window.1).contains(&e.y);
                    if active && outside {
                        // Leaving the window turns the row drag into an XDND drag of the same files.
                        if let Some(drag) = self.row_drag.take() {
                            self.drop_folder = None;
                            self.spring.reset();
                            self.file_drag_out = Some(self.drag_files(&drag));
                        }
                    } else if active {
                        self.drag_autoscroll(e.x, e.y);
                        let target = self.drop_target_at(e.x, e.y);
                        self.drop_folder.clone_from(&target);
                        self.spring_hover(target);
                    }
                    return;
                }
                UiActionPhase::Release => {
                    if self.finish_row_drag(e) {
                        return;
                    }
                }
                _ => {}
            }
        }
        // Wheel notches arrive as the render layer's "scroll" action; text is "dx,dy" with dy<0 for up.
        if action == "scroll" {
            let dy = wheel_dy(e);
            if e.ctrl_down()
                && e.inside
                && dy != 0.0
                && (SIDEBAR_WIDTH..self.window.0).contains(&e.x)
            {
                if dy < 0.0 && self.view_mode == prefs::ViewMode::Details {
                    self.set_view_mode(prefs::ViewMode::Thumbnails);
                } else if dy > 0.0 && self.view_mode == prefs::ViewMode::Thumbnails {
                    self.set_view_mode(prefs::ViewMode::Details);
                }
                return;
            }
            if e.inside && dy != 0.0 && (SIDEBAR_WIDTH..self.window.0).contains(&e.x) {
                let rows = self.visible_rows();
                let step = if self.view_mode == prefs::ViewMode::Thumbnails {
                    WHEEL_ROWS * self.grid_columns() as isize
                } else {
                    WHEEL_ROWS
                };
                self.model.tab_mut().scroll_by(dy.signum() as isize * step, rows);
            }
            return;
        }
        if action == "explorer.surface" {
            // The X11 runtime dispatches Press only for button 1 (buttons 2 and 3 fire on Release, see
            // `event_loop.rs`), so secondary menus open on Release; the shell dock menu does the same.
            if e.button == 3 && e.phase == UiActionPhase::Release && e.inside {
                self.open_background_context(e.x, e.y);
                self.rubber = None;
                // A context click during a band drag cancels it and restores the selection from press.
                self.model.tab_mut().band_cancel();
            } else {
                match e.phase {
                    UiActionPhase::Press
                        if e.button == 1 && e.inside && (SIDEBAR_WIDTH..).contains(&e.x) =>
                    {
                        self.context = None;
                        // A blank press starts a fresh double-click window; a stale row click from
                        // before must not turn the next row click into a double click.
                        self.last_click = None;
                        let p = self.clamp_to_list(e.x, e.y);
                        self.rubber = Some((p, p));
                        self.rubber_deferred = false;
                        // Ctrl/Shift keep the selection as the band's base (blank_press_clears in
                        // flamewm-desktop-core); a plain press clears it and the band replaces it.
                        self.model
                            .tab_mut()
                            .band_begin(e.ctrl_down() || e.shift_down());
                    }
                    UiActionPhase::Motion => {
                        if let Some((start, _)) = self.rubber {
                            let point = self.clamp_to_list(e.x, e.y);
                            self.rubber = Some((start, point));
                            self.drag_autoscroll(e.x, e.y);
                            // The newest point is always kept in `rubber`; only the band apply (rows,
                            // overlay) is gated to one per frame. A held point is applied by the trailing wake.
                            let now = Instant::now();
                            if self.rubber_gate.due(now) {
                                self.rubber_gate.mark(now);
                                self.rubber_deferred = false;
                                self.apply_rubber_band(start, point);
                            } else {
                                self.rubber_deferred = true;
                                let delay = self
                                    .rubber_gate
                                    .next_due()
                                    .map_or(std::time::Duration::ZERO, |due| {
                                        due.saturating_duration_since(now)
                                    });
                                if !self.schedule_rubber_flush(delay) {
                                    // No event loop to wake (headless use): apply now so the band cannot stall.
                                    self.rubber_gate.mark(now);
                                    self.rubber_deferred = false;
                                    self.apply_rubber_band(start, point);
                                }
                            }
                        }
                    }
                    UiActionPhase::Release => {
                        // Release applies its exact final point below; a held motion is superseded.
                        self.rubber_deferred = false;
                        if let Some((start, _)) = self.rubber.take() {
                            // The band ends where the button was released, not at the last Motion.
                            let end = self.clamp_to_list(e.x, e.y);
                            let top = list_top(self.model.tabs.len() > 1);
                            let rows = self.visible_rows();
                            let desired = rubber_rows(start, end, top, rows);
                            // A modified press that never became a band keeps the selection
                            // (blank_release_keeps_selection); a plain click clears it.
                            if desired.is_none() && self.model.tab().band_additive() {
                                self.model.tab_mut().band_cancel();
                            } else {
                                self.model.tab_mut().band_release(desired, rows);
                            }
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if e.phase == UiActionPhase::Release && e.button == 3 && e.inside {
            // A secondary release opens a menu and never activates the target under it.
            // Right-click on the path or search field: activate it like a left click, then open the text menu.
            if matches!(action, "explorer.address" | "explorer.search") {
                if action == "explorer.address" {
                    self.begin_path_edit();
                } else if !matches!(self.edit, Some(EditMode::Search)) {
                    let text = self.model.tab().search.clone();
                    self.begin_edit(EditMode::Search, text, None);
                }
                self.context_on_entry = false;
                self.context_field = true;
                self.context_place = None;
                self.context = Some((e.x, e.y));
                self.menu_overflow = false;
                self.context_scroll = 0;
                return;
            }
            if let Some(slot) = action
                .strip_prefix("explorer.row.")
                .and_then(|v| v.parse::<usize>().ok())
            {
                if let Some(path) = self.row_entry(slot).map(|entry| entry.path.clone()) {
                    self.open_entry_context(path, e.x, e.y, e.shift_down());
                }
                return;
            }
            if let Some(row) = action
                .strip_prefix("explorer.place.")
                .and_then(|v| v.parse::<usize>().ok())
            {
                if let Some(SidebarRow::Place(index)) =
                    flamewm_explorer::sidebar_row_at(&self.places, row)
                {
                    self.context_on_entry = false;
                    self.context_field = false;
                    self.context_place = Some(index);
                    self.context = Some((e.x, e.y));
                    self.menu_overflow = false;
                    self.context_scroll = 0;
                }
                return;
            }
            return;
        }
        if e.phase != UiActionPhase::Release || !e.inside {
            return;
        }
        if let Some(slot) = action
            .strip_prefix("explorer.breadcrumb.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            if self.edit.is_none()
                && let Some((_, path)) = breadcrumbs(self.model.tab().path()).get(slot)
            {
                if e.button == 1 {
                    self.navigate(path.clone());
                } else if e.button == 2 && self.model.tabs.len() < 5 {
                    self.model.new_tab_at(path.clone());
                    self.clear_search(); // search hits belong to the tab that ran it
                    self.scan();
                }
            }
            return;
        }
        if let Some(slot) = action
            .strip_prefix("explorer.row.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            if let Some((path, directory)) = self
                .row_entry(slot)
                .map(|entry| (entry.path.clone(), entry.directory))
            {
                if e.button == 2 && directory && self.model.tabs.len() < 5 {
                    self.model.new_tab_at(path);
                    self.clear_search(); // search hits belong to the tab that ran it
                    self.scan();
                } else if e.button == 1 && e.shift_down() {
                    // Shift selects a contiguous range using the existing anchor.
                    // Ctrl+Shift adds that range to the current selection.
                    self.model
                        .tab_mut()
                        .select_range_to_with_mode(path, e.ctrl_down());
                    self.last_click = None;
                    self.context = None;
                } else if e.button == 1 && e.ctrl_down() {
                    self.model.tab_mut().toggle_selection(path);
                    self.last_click = None;
                    self.context = None;
                } else if e.button == 1 {
                    // A second press inside the configured double-click window opens the item.
                    let window = self.double_click;
                    let double_click = self.model.tab().selected_paths.len() == 1
                        && self
                            .last_click
                            .as_ref()
                            .is_some_and(|(prev, t)| prev == &path && t.elapsed() < window);
                    self.model.tab_mut().select_one(path.clone());
                    if double_click {
                        self.last_click = None;
                        self.open(&path);
                    } else {
                        self.context = None;
                        self.last_click = Some((path, Instant::now()));
                    }
                }
            }
            return;
        }
        if let Some(row) = action
            .strip_prefix("explorer.place.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            // `row` is a sidebar slot; headings have no place and ignore clicks.
            if let Some(SidebarRow::Place(index)) =
                flamewm_explorer::sidebar_row_at(&self.places, row)
                && e.button == 1
            {
                self.activate_place(index);
            }
            return;
        }
        if let Some(row) = action
            .strip_prefix("explorer.placeact.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            if let Some(SidebarRow::Place(index)) =
                flamewm_explorer::sidebar_row_at(&self.places, row)
            {
                self.place_button(index);
            }
            return;
        }
        if let Some(slot) = action
            .strip_prefix("explorer.tab.")
            .and_then(|v| v.parse::<usize>().ok())
        {
            if self.model.switch_tab(slot) {
                self.clear_search(); // search hits belong to the tab that ran it
                self.scan();
            }
            return;
        }
        if let Some(cmd) = action.strip_prefix("explorer.menu.") {
            if cmd == "viewmode" {
                self.view_menu_open = !self.view_menu_open;
                return;
            }
            // The row's label is the Shift state the menu last showed; the click's own Shift state must
            // agree before the permanent delete runs. The click's state then becomes the current one.
            let shown_permanent = self.menu_shift.held();
            let click_shift = e.shift_down();
            self.menu_shift.sync(click_shift);
            let cmd = if cmd == "trash"
                && flamewm_explorer::shift_delete::click_is_permanent(shown_permanent, click_shift)
            {
                "delete_permanent"
            } else {
                cmd
            };
            self.action_menu(cmd);
            return;
        }
        match action {
            "explorer.back" => self.history_navigation(flamewm_explorer::Tab::back),
            "explorer.forward" => self.history_navigation(flamewm_explorer::Tab::forward),
            "explorer.up" => self.history_navigation(flamewm_explorer::Tab::up),
            "explorer.reload" => {
                self.reload_places_async();
                self.refresh_devices();
                self.scan();
            }
            "explorer.hidden" => self.toggle_hidden(),
            "explorer.search" => {
                if !matches!(self.edit, Some(EditMode::Search)) {
                    let text = self.model.tab().search.clone();
                    self.begin_edit(EditMode::Search, text, None);
                }
            }
            "explorer.search.clear" => {
                self.edit = None;
                self.clear_search();
                self.search_text.clear();
                self.model.status = "Search cleared".into();
            }
            "explorer.address" => self.begin_path_edit(),
            "explorer.tab.new" => {
                if self.model.tabs.len() < 5 {
                    self.model.new_tab();
                    self.clear_search(); // search hits belong to the tab that ran it
                    self.scan();
                }
            }
            "explorer.tab.close" => {
                self.model.close_tab();
                self.clear_search(); // search hits belong to the tab that ran it
                self.scan();
            }
            "explorer.sort.name" => self.sort_by(Column::Name),
            "explorer.sort.size" => self.sort_by(Column::Size),
            "explorer.sort.modified" => self.sort_by(Column::Modified),
            "explorer.sort.kind" => self.sort_by(Column::Type),
            "explorer.view.thumbnails" => {
                self.set_view_mode(prefs::ViewMode::Thumbnails);
                self.view_menu_open = false;
                self.context = None;
                self.menu_overflow = false;
            }
            "explorer.view.details" => {
                self.set_view_mode(prefs::ViewMode::Details);
                self.view_menu_open = false;
                self.context = None;
                self.menu_overflow = false;
            }
            "explorer.menu" => {
                // The overflow button toggles: a second click on it closes the menu.
                if self.context.is_some() && self.menu_overflow {
                    self.context = None;
                    self.menu_overflow = false;
                } else {
                    self.context_on_entry = false;
                    self.context_place = None;
                    self.context_field = false;
                    self.menu_overflow = true;
                    self.context_scroll = 0;
                    self.context = Some((self.window.0 - 8.0, 53.0));
                }
            }
            "explorer.cancel" => self.cancel_job(),
            _ => {}
        }
    }

    /// Publish determinate transfer progress to the shell taskbar through KIO `JobView`.
    /// A missing provider is nonfatal: the explorer's own status strip still fills with progress.
    pub(crate) fn publish_task_progress(&mut self, snapshot: &Snapshot) {
        if !snapshot.is_determinate() || snapshot.is_finished() {
            return;
        }
        if self.job_view.is_none() && !self.job_view_tried {
            self.job_view_tried = true;
            self.job_view = KioJobClient::connect().ok();
        }
        let Some(client) = self.job_view.take() else {
            return;
        };
        if self.job_path.is_none() {
            match client.request_view("flamewm-explorer") {
                Ok(path) => self.job_path = Some(path),
                Err(error) => {
                    eprintln!("flamewm-explorer: task progress unavailable: {error}");
                    return;
                }
            }
        }
        let failure = match self.job_path.as_ref() {
            Some(path) => client.set_percent(path, snapshot.percent()).err(),
            None => None,
        };
        if let Some(error) = failure {
            eprintln!("flamewm-explorer: task progress update failed: {error}");
            self.job_path = None;
            return;
        }
        self.job_view = Some(client);
    }

    /// Shows or refreshes the desktop job notice (progress plus Cancel) for the busy transfer. A job
    /// already cancelled gets none: a late snapshot queued before the cancel must not open one.
    pub(crate) fn publish_job_notice(&mut self, snapshot: &Snapshot) {
        if !self.busy
            || self.cancel.is_cancelled()
            || !snapshot.is_determinate()
            || snapshot.is_finished()
        {
            return;
        }
        // Split borrows: the notice slot is written while the cancel factory reads the wake channel.
        let events = &self.events;
        self.job_notice.observe(snapshot, Instant::now(), || {
            let (tx, wake) = events.as_ref()?;
            let mut wake = wake.try_clone().ok()?;
            let tx = tx.clone();
            Some(Box::new(move || {
                if tx.send(WorkerResult::JobNoticeCancel).is_ok() {
                    let _ = wake.write_all(&[1]);
                }
            }) as Box<dyn FnMut() + Send>)
        });
    }

    /// Terminate the published KIO job on cancel/completion so no stale 0% bar is left behind.
    pub(crate) fn finish_task_progress(&mut self) {
        self.job_notice.end();
        let client = self.job_view.take();
        let Some(path) = self.job_path.take() else {
            self.job_view = client;
            return;
        };
        if let Some(client) = client
            && let Err(error) = client.terminate(&path)
        {
            eprintln!("flamewm-explorer: task progress terminate failed: {error}");
        }
    }

    /// Dismissing a `HostKey` dialog whose probe is still in flight (no prompt
    /// yet) must stop the probe worker instead of letting it run to
    /// completion for a dialog nobody can act on. The probe's token is the
    /// one in the shared `remote_cancel` slot (installed by
    /// `remote_blocked` at submit time); cancelling and clearing it makes
    /// the worker exit at its next cancel check. The late completion is
    /// still dropped by the generation+URL guard in the `HostKeyProbed`
    /// handler, and a reopened dialog carries a newer generation, so this
    /// only bounds the wasted work. A dialog that already shows its prompt
    /// has a finished probe and is left alone.
    pub(crate) fn cancel_pending_host_key_probe(&mut self) {
        if matches!(self.dialog, Some(Dialog::HostKey { prompt: None, .. }))
            && let Some(remote) = self.remote_cancel.take()
        {
            remote.cancel();
        }
    }

    /// The one cancel intent: the Cancel button, Escape, and closing the window all
    /// go through here. The UI only flips the token; the worker stops at its next
    /// chunk check and removes its staging output.
    pub(crate) fn cancel_job(&mut self) {
        if !self.busy {
            return;
        }
        self.finish_task_progress();
        self.cancel.cancel();
        // Remote jobs (NewFolder/Rename/Delete, and the remote leg of Copy) do not
        // honour `self.cancel`; their token clone lives in the `remote_cancel`
        // slot. Cancelling it stops the worker at its next blocking-call check.
        // When no remote job is running this only cancels a still-streaming
        // listing/probe token in the same slot, which the cancel intent covers.
        if let Some(remote) = self.remote_cancel.as_ref() {
            remote.cancel();
            // A cancelled remote listing never sends a terminal event (`forward_listing`
            // returns on `Failed(Cancelled)`): end it here. Bump the generation so queued
            // chunks are stale, clear `loading`, and finish the partial rows in display order.
            if self.model.tab().loading && remote::url_of(self.model.tab().path()).is_some() {
                self.model.generation = self.model.generation.wrapping_add(1);
                let tab = self.model.tab_mut();
                tab.loading = false;
                if !tab.sorted {
                    tab.sort_entries(self.column_sort);
                }
            }
        }
        self.remote_download = None;
        self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
        self.model.status = "Cancelling…".into();
        if let Some(snapshot) = self.progress.as_mut() {
            snapshot.state = JobState::Cancelling;
        }
    }

    pub(crate) fn key(&mut self, key: &UiKeyEvent) {
        super::projection::note_state_change();
        // Shift is tracked whether or not a menu is open: a menu that opens later adopts the state it opens with.
        self.menu_shift
            .key(&key.key, key.phase == UiKeyPhase::Press);
        self.key_inner(key);
        self.write_debug_field();
    }

    /// Debug-only read-back: `FLAMEWM_EXPLORER_DEBUG_FIELD`=<file> receives the active field's length and text after each key.
    pub(crate) fn write_debug_field(&self) {
        // Read the variable once per process: every key press would otherwise take the environment lock.
        static DEBUG_PATH: std::sync::OnceLock<Option<std::ffi::OsString>> =
            std::sync::OnceLock::new();
        let Some(path) =
            DEBUG_PATH.get_or_init(|| std::env::var_os("FLAMEWM_EXPLORER_DEBUG_FIELD"))
        else {
            return;
        };
        let mode = match self.edit {
            Some(EditMode::Path) => "path",
            Some(EditMode::Search) => "search",
            Some(_) => "other",
            None => "none",
        };
        let _ = std::fs::write(
            path,
            format!(
                "{}\n{}\n{}",
                self.field.text.chars().count(),
                mode,
                self.field.text
            ),
        );
    }

    pub(crate) fn key_inner(&mut self, key: &UiKeyEvent) {
        self.key_inner_action(key);
        self.sync_preview();
    }

    #[allow(clippy::suspicious_else_formatting)]
    fn key_inner_action(&mut self, key: &UiKeyEvent) {
        if key.phase != UiKeyPhase::Press {
            return;
        }
        // Key names are almost always already lowercase ("up", "return"): lowercasing into a fresh
        // String on every press made typing in the path or search field allocate per keystroke.
        let lower;
        let name: &str = if key.key.chars().any(char::is_uppercase) {
            lower = key.key.to_lowercase();
            &lower
        } else {
            &key.key
        };
        if self.chooser_loading || self.chooser.is_some() {
            match name {
                "escape" => {
                    // Escape leaves the footer first and only then closes the chooser,
                    // so a mistaken Tab never throws away the dialog.
                    if self.dialog_focus == CHOOSER_FOCUS_ROWS {
                        self.dismiss_chooser();
                    } else {
                        self.dialog_focus = CHOOSER_FOCUS_ROWS;
                    }
                }
                "return" | "enter" => self.chooser_enter(),
                "page_up" | "prior" => self.chooser_page_move(-1),
                "page_down" | "next" => self.chooser_page_move(1),
                "home" => self.chooser_edge(false),
                "end" => self.chooser_edge(true),
                "tab" => self.chooser_focus_footer(true),
                "iso_left_tab" => self.chooser_focus_footer(false),
                "up" | "down" => self.chooser_move(if name == "down" { 1 } else { -1 }),
                _ => {
                    // Typing a letter jumps to the next visible app starting with it (wrapping);
                    // there is no chooser query field, so this needs no extra state.
                    let letter = match (name.chars().next(), name.chars().nth(1)) {
                        (Some(ch), None) if ch.is_alphabetic() => Some(ch),
                        _ => None,
                    };
                    let plain = !key.modifiers.iter().any(|m| {
                        m.eq_ignore_ascii_case("ctrl")
                            || m.eq_ignore_ascii_case("control")
                            || m.eq_ignore_ascii_case("alt")
                    });
                    if let (Some(letter), true, Some(chooser)) =
                        (letter, plain, self.chooser.as_mut())
                    {
                        let visible = chooser_visible(chooser);
                        let start = visible
                            .iter()
                            .position(|&index| Some(index) == chooser.selected)
                            .map_or(0, |position| position + 1);
                        let next = (0..visible.len())
                            .map(|offset| (start + offset) % visible.len())
                            .find(|&position| {
                                chooser.apps[visible[position]]
                                    .entry
                                    .name()
                                    .to_lowercase()
                                    .starts_with(letter)
                            });
                        if let Some(next) = next {
                            chooser.selected = Some(visible[next]);
                            chooser.page = next / CHOICE_ROWS;
                        }
                    }
                }
            }
            return;
        }
        let ctrl = key
            .modifiers
            .iter()
            .any(|m| m.eq_ignore_ascii_case("ctrl") || m.eq_ignore_ascii_case("control"));
        let alt = key.modifiers.iter().any(|m| m.eq_ignore_ascii_case("alt"));
        let shift = key
            .modifiers
            .iter()
            .any(|m| m.eq_ignore_ascii_case("shift"));
        // The permissions field lives inside the Properties dialog (Enter on it), so it is the one edit that takes keys
        // while a dialog is open. Every other edit yields to the modal dialog.
        if let Some(edit) = self
            .edit
            .filter(|_| self.dialog.is_none() || matches!(self.edit, Some(EditMode::Mode)))
        {
            // Escape closes an open menu first and keeps the edit focused; a second Escape ends the edit.
            if name == "escape" && self.context.is_some() {
                self.context = None;
                self.menu_overflow = false;
                self.context_place = None;
                return;
            }
            if name == "escape" {
                if matches!(edit, EditMode::Search) {
                    self.clear_search();
                    self.model.tab_mut().search.clear();
                    self.search_text.clear();
                }
                self.edit = None;
                self.rename_target = None;
                self.bulk_rename = None;
                self.context_place = None;
                return;
            }
            if name == "return" || name == "enter" {
                let content = self.field.text.clone();
                // Rename and batch rename keep the field open when they refuse, so Enter retries with the typed text.
                if !matches!(edit, EditMode::Rename | EditMode::BulkRename) {
                    self.field.set(String::new());
                    self.edit = None;
                }
                self.commit_edit(edit, &content);
                return;
            }
            if ctrl && name == "a" {
                self.field.select_all();
                return;
            }
            if ctrl && matches!(name, "c" | "x" | "v" | "insert") {
                match name {
                    "c" | "insert" => self.field_copy(false),
                    "x" => self.field_copy(true),
                    _ => self.request_field_paste(),
                }
                return;
            }
            if shift && name == "insert" {
                self.request_field_paste();
                return;
            }
            let extend = shift;
            match name {
                "left" | "right" if ctrl => {
                    let to = if name == "left" {
                        self.field.word_left(self.field.caret)
                    } else {
                        self.field.word_right(self.field.caret)
                    };
                    if extend {
                        self.field.extend_to(to);
                    } else {
                        self.field.move_caret(to);
                    }
                    return;
                }
                "left" | "right" | "keysym(0xff50)" | "keysym(0xff57)" if extend => {
                    let to = match name {
                        "left" => self.field.caret.saturating_sub(1),
                        "right" => self.field.caret + 1,
                        "keysym(0xff50)" => 0,
                        _ => usize::MAX,
                    };
                    self.field.extend_to(to);
                    return;
                }
                // A selection collapses to its edge, as in any text input.
                "left" | "right" if self.field.has_selection() => {
                    let (a, b) = self.field.selection.unwrap_or_default();
                    self.field
                        .move_caret(if name == "left" { a.min(b) } else { a.max(b) });
                    return;
                }
                _ => {}
            }
            match name {
                "tab" if matches!(edit, EditMode::Path) => self.complete_from_listing(),
                "backspace" if ctrl => self.field.backspace_word(),
                "backspace" => self.field.backspace(),
                "delete" if ctrl => self.field.delete_word(),
                "delete" => self.field.delete(),
                "left" => {
                    let to = self.field.caret.saturating_sub(1);
                    self.field.move_caret(to);
                }
                "right" => {
                    let to = self.field.caret + 1;
                    self.field.move_caret(to);
                }
                "keysym(0xff50)" => self.field.move_caret(0),
                "keysym(0xff57)" => self.field.move_caret(usize::MAX),
                _ => {
                    if let Some(text) = &key.text
                        && !ctrl
                        && !text.chars().any(char::is_control)
                    {
                        self.field.insert(text);
                        // Only typed text completes: after Backspace/Delete the user is removing characters.
                        if matches!(edit, EditMode::Path) {
                            self.complete_from_listing();
                        }
                    }
                }
            }
            return;
        }
        // Dialogs swallow keys. Tab and Shift+Tab cycle the visible buttons; Enter or Space activates the focused one
        // (the primary button until Tab moves focus); Escape cancels. Checked before type-ahead so a typed letter
        // under a modal confirmation cannot move the selection behind it.
        if self.dialog.is_some() {
            let slots = self
                .dialog
                .as_ref()
                .map_or([None; 4], |dialog| Self::dialog_model(dialog).2);
            match name {
                "tab" | "iso_left_tab"
                    if ctrl && matches!(self.dialog.as_ref(), Some(Dialog::Properties { .. })) =>
                {
                    if let Some(Dialog::Properties { page, .. }) = self.dialog.as_ref() {
                        let next = page.cycle(shift || name == "iso_left_tab");
                        self.set_properties_page(next);
                    }
                }
                "escape" => {
                    self.cancel_pending_host_key_probe();
                    self.dialog_action("cancel");
                }
                "tab" | "iso_left_tab" => {
                    self.step_dialog_focus(slots, shift || name == "iso_left_tab");
                }
                "return" | "enter" | "space" | " " => {
                    if let Some(index) = dialog_focus_slot(&slots, self.dialog_focus) {
                        self.cancel_pending_host_key_probe();
                        self.dialog_action(DIALOG_SLOTS[index]);
                    }
                }
                _ => {}
            }
            return;
        }
        // Space toggles the non-modal Quick Look preview before the generic single-character
        // type-ahead path. Edit fields and modal dialogs returned above, so only the file list
        // reaches here. Modifiers keep their list meanings (Ctrl+Space toggles selection), and an
        // active type-ahead prefix keeps receiving the space as before.
        let typeahead_active = self
            .typed_at
            .is_some_and(|at| at.elapsed() <= TYPEAHEAD_RESET);
        let plain_space = (name == "space" || name == " " || key.text.as_deref() == Some(" "))
            && !ctrl
            && !alt
            && !shift;
        if plain_space && !typeahead_active {
            self.toggle_preview();
            return;
        }
        if name == "menu" || name == "keysym(0xff67)" || (name == "f10" && shift) {
            let x = SIDEBAR_WIDTH + 8.0;
            let top = list_top(self.model.tabs.len() > 1);
            // Window rows (0 = first visible row), not DOM slots: the overscan band above the window
            // would otherwise shift the search onto rows that are not on screen.
            let selected = self.selected().and_then(|path| {
                (0..self.visible_rows())
                    .find(|&row| self.chosen(row).is_some_and(|entry| entry.path == path))
                    .map(|row| (path, row))
            });
            if let Some((path, row)) = selected {
                let y = if self.view_mode == prefs::ViewMode::Thumbnails {
                    let index = self.origin(self.visible_rows()) + row;
                    let (_, y) = cell_rect(index, self.grid_columns(), self.origin(self.visible_rows()), top);
                    y + GRID_CELL_HEIGHT * 0.5
                } else {
                    top + (row as f32 + 0.5) * ROW_HEIGHT
                };
                self.open_entry_context(path, x, y, shift);
            } else {
                self.open_background_context(x, top + 8.0);
            }
            return;
        }
        if let Some(text) = key
            .text
            .as_deref()
            .filter(|t| !ctrl && !alt && t.chars().count() == 1 && !t.chars().any(char::is_control))
        {
            self.typeahead(text);
            return;
        }
        match name {
            "f5" => self.scan(),
            "f2" => self.action_menu("rename"),
            "delete" if shift || remote::is_remote(self.model.tab().path()) => {
                self.confirm_delete();
            }
            "delete" => self.action_menu("trash"),
            "return" | "enter" if alt => {
                if let Some(path) = self.selected() {
                    self.open_properties(path);
                }
            }
            "backspace" => self.history_navigation(flamewm_explorer::Tab::up),
            "escape" => {
                // The open menu is the topmost layer: this Escape closes only it, like the edit path.
                if self.context.is_some() {
                    self.context = None;
                    self.menu_overflow = false;
                    self.context_place = None;
                    return;
                }
                if self.model.preview.open {
                    self.model.preview.close();
                    return;
                }
                if self.busy {
                    self.cancel_job();
                    return;
                }
                if self.model.tab().search_rows().is_some() {
                    self.clear_search();
                    self.model.status = "Search cleared".into();
                    return;
                }
                self.context = None;
                self.menu_overflow = false;
                self.context_place = None;
                if self.rubber.take().is_some() {
                    self.model.tab_mut().band_cancel();
                }
                self.row_drag = None;
                self.drop_folder = None;
                self.spring.reset();
                self.last_click = None;
                self.model.tab_mut().clear_selection();
            }
            "return" | "enter" => {
                if let Some(path) = self.selected() {
                    self.open(&path);
                }
            }
            "left" if alt => self.history_navigation(flamewm_explorer::Tab::back),
            "right" if alt => self.history_navigation(flamewm_explorer::Tab::forward),
            "up" if alt => self.history_navigation(flamewm_explorer::Tab::up),
            "l" if ctrl => self.begin_path_edit(),
            "d" if alt => self.begin_path_edit(),
            "n" if ctrl && shift => self.action_menu("newfolder"),
            // Dolphin parity: Ctrl+D duplicates the selection. With nothing selected the key does nothing, so the status line stays as it was.
            "d" if ctrl && !shift && !self.selected_files().is_empty() => {
                self.action_menu("duplicate");
            }
            "f6" => self.begin_path_edit(),
            "f3" | "f" if name == "f3" || ctrl => {
                let text = self.model.tab().search.clone();
                self.begin_edit(EditMode::Search, text, None);
            }
            "tab" if ctrl => {
                let count = self.model.tabs.len();
                if count > 1 {
                    if self.rubber.take().is_some() {
                        self.model.tab_mut().band_cancel();
                    }
                    let index = if shift {
                        (self.model.active + count - 1) % count
                    } else {
                        (self.model.active + 1) % count
                    };
                    if self.model.switch_tab(index) {
                        self.clear_search(); // search hits belong to the tab that ran it
                        self.scan();
                    }
                }
            }
            // Dolphin parity: Ctrl+Shift+T reopens the last closed tab, under the same tab cap as Ctrl+T.
            "t" if ctrl && shift => {
                if self.model.tabs.len() < 5 {
                    if self.rubber.take().is_some() {
                        self.model.tab_mut().band_cancel();
                    }
                    if self.model.reopen_closed() {
                        self.clear_search(); // search hits belong to the tab that ran it
                        self.scan();
                    }
                }
            }
            // Dolphin parity: Alt+0 activates the last tab. Already active means no rescan.
            "0" if alt => {
                let last = self.model.tabs.len() - 1;
                if last != self.model.active {
                    if self.rubber.take().is_some() {
                        self.model.tab_mut().band_cancel();
                    }
                    if self.model.switch_tab(last) {
                        self.clear_search(); // search hits belong to the tab that ran it
                        self.scan();
                    }
                }
            }
            "t" if ctrl => {
                if self.model.tabs.len() < 5 {
                    if self.rubber.take().is_some() {
                        self.model.tab_mut().band_cancel();
                    }
                    self.model.new_tab();
                    self.clear_search(); // search hits belong to the tab that ran it
                    self.scan();
                }
            }
            "w" if ctrl => {
                if self.rubber.take().is_some() {
                    self.model.tab_mut().band_cancel();
                }
                if !self.model.close_tab() {
                    // Ctrl+W on the last tab closes the window instead of leaving an empty tab.
                    self.request_window_close("Ctrl+W");
                    return;
                }
                self.clear_search(); // search hits belong to the tab that ran it
                self.scan();
            }
            // Dolphin parity: Ctrl+Q quits. Explorer is one window, so that is the window close.
            "q" if ctrl => self.request_window_close("Ctrl+Q"),
            // Dolphin parity: Ctrl+N opens a second window on the active folder.
            "n" if ctrl && !shift => self.open_new_window(),
            "h" if ctrl => self.toggle_hidden(),
            "a" if ctrl && shift => self.model.tab_mut().invert_selection_filtered(),
            "a" if ctrl => self.model.tab_mut().select_all_filtered(),
            "i" if ctrl => self.model.tab_mut().invert_selection_filtered(),
            // Dolphin parity: Ctrl+S opens a wildcard prompt that selects the visible matching rows.
            "s" if ctrl && !shift => self.begin_edit(EditMode::Select, String::new(), None),
            "space" | " " if ctrl => {
                if let Some(path) = self.selected() {
                    self.model.tab_mut().toggle_selection(path);
                }
            }
            "c" if ctrl && shift => self.action_menu("copy_path"),
            "c" if ctrl => self.action_menu("copy"),
            "x" if ctrl => self.action_menu("cut"),
            "v" if ctrl => self.action_menu("paste"),
            "z" if ctrl && shift => self.history_last(false),
            "z" if ctrl => self.history_last(true),
            "y" if ctrl => self.history_last(false),
            "left" if self.view_mode == prefs::ViewMode::Thumbnails => self.step_selection(-1, shift),
            "right" if self.view_mode == prefs::ViewMode::Thumbnails => self.step_selection(1, shift),
            "up" if self.view_mode == prefs::ViewMode::Thumbnails => self.step_grid_selection(false, shift),
            "down" if self.view_mode == prefs::ViewMode::Thumbnails => self.step_grid_selection(true, shift),
            "up" => self.step_selection(-1, shift),
            "down" => self.step_selection(1, shift),
            // PageUp, PageDown, Home and End have no named keysym in the UI key table, so they arrive as Keysym(0x...).
            "keysym(0xff55)" => self.step_selection(-(self.visible_rows() as isize), shift),
            "keysym(0xff56)" => self.step_selection(self.visible_rows() as isize, shift),
            "keysym(0xff50)" => self.select_index(0, shift),
            "keysym(0xff57)" => {
                let count = self.model.tab().filtered_count();
                if count > 0 {
                    self.select_index(count - 1, shift);
                }
            }
            _ => {}
        }
    }

    /// Asks the window to close (Ctrl+W on the last tab, Ctrl+Q). Closing would cancel a running transfer,
    /// so while one runs the key only reports that it waits.
    fn request_window_close(&mut self, shortcut: &str) {
        if self.busy {
            self.model.status = format!("{shortcut} waits: a file operation is running");
        } else {
            self.close_requested = true;
        }
    }

    fn set_properties_page(&mut self, next: properties::PropertiesPage) {
        if let Some(Dialog::Properties { page, .. }) = self.dialog.as_mut() {
            *page = next;
            self.dialog_focus = 0;
        }
    }

    /// Moves dialog focus to the next (or previous) visible button, wrapping at the ends.
    pub(crate) fn step_dialog_focus(&mut self, slots: [Option<&'static str>; 4], reverse: bool) {
        let visible: Vec<usize> = (0..DIALOG_SLOTS.len())
            .filter(|&i| slots[i].is_some())
            .collect();
        let Some(&first) = visible.first() else {
            return;
        };
        let current = dialog_focus_slot(&slots, self.dialog_focus).unwrap_or(first);
        let position = visible.iter().position(|&i| i == current).unwrap_or(0);
        let next = if reverse {
            (position + visible.len() - 1) % visible.len()
        } else {
            (position + 1) % visible.len()
        };
        self.dialog_focus = visible[next];
    }

    /// The listed entry when exactly one row is selected, used by Quick Look and selection sync.
    fn single_selected_entry(&self) -> Option<Entry> {
        let tab = self.model.tab();
        if tab.selected_paths.len() != 1 {
            return None;
        }
        let path = tab.selected_paths.iter().next()?;
        tab.entry_for_path(path).cloned()
    }

    /// Space: opens or closes the non-modal Quick Look preview for one selected row.
    pub(crate) fn toggle_preview(&mut self) {
        if self.model.preview.open {
            self.model.preview.close();
        } else if let Some(entry) = self.single_selected_entry() {
            self.model.preview.show(entry);
        }
    }

    /// Keeps an open preview synchronized with selection changes made by keys, clicks or workers.
    pub(crate) fn sync_preview(&mut self) {
        if !self.model.preview.open {
            return;
        }
        let selected = self.single_selected_entry();
        self.model.preview.sync(selected);
    }

    pub(crate) fn step_selection(&mut self, delta: isize, extend: bool) {
        let tab = self.model.tab();
        let count = tab.filtered_count();
        if count == 0 {
            return;
        }
        let current = self
            .selected()
            .as_ref()
            .and_then(|p| tab.visible_index_of(p))
            .unwrap_or(0);
        let next = (current as isize + delta).clamp(0, count as isize - 1) as usize;
        self.select_index(next, extend);
    }

    fn step_grid_selection(&mut self, down: bool, extend: bool) {
        let tab = self.model.tab();
        let count = tab.filtered_count();
        if count == 0 { return; }
        let current = self.selected().as_ref().and_then(|path| tab.visible_index_of(path)).unwrap_or(0);
        let columns = self.grid_columns();
        let target = if down {
            current.saturating_add(columns).min(count - 1)
        } else {
            current.saturating_sub(columns)
        };
        self.select_index(target, extend);
    }

    /// Select the filtered row at `index` and scroll the window just enough to show it.
    pub(crate) fn select_index(&mut self, index: usize, extend: bool) {
        let rows = self.visible_rows();
        let tab = self.model.tab();
        let Some(path) = tab.visible_nth(index).map(|entry| entry.path.clone()) else {
            return;
        };
        let tab = self.model.tab_mut();
        if extend {
            tab.select_range_to(path);
        } else {
            tab.select_one(path);
        }
        tab.reveal(index, rows);
        self.sync_preview();
    }

    /// Applies the band from `start` to `point`: the rows it covers and their selection.
    fn apply_rubber_band(&mut self, start: (f32, f32), point: (f32, f32)) {
        let top = list_top(self.model.tabs.len() > 1);
        let rows = self.visible_rows();
        self.model
            .tab_mut()
            .band_update(rubber_rows(start, point, top, rows), rows);
    }

    /// Arms the trailing wake that applies a held band point after `delay`. Returns false when no
    /// event loop can deliver it, so the caller applies the point itself.
    fn schedule_rubber_flush(&mut self, delay: std::time::Duration) -> bool {
        if self.rubber_flush_scheduled {
            return true;
        }
        self.rubber_flush_scheduled = self.spawn_background(move || {
            std::thread::sleep(delay);
            WorkerResult::RubberFlush
        });
        self.rubber_flush_scheduled
    }

    /// Trailing edge of the band gate: applies the newest held point. Returns true when the band
    /// was applied, so the caller repaints the overlay and the rows whose selection flipped.
    pub(crate) fn flush_rubber_band(&mut self, now: Instant) -> bool {
        self.rubber_flush_scheduled = false;
        let Some((start, point)) = self.rubber else {
            self.rubber_deferred = false;
            return false;
        };
        if !self.rubber_deferred {
            return false;
        }
        self.rubber_deferred = false;
        self.rubber_gate.mark(now);
        self.apply_rubber_band(start, point);
        true
    }

    pub(crate) fn wake(&mut self, event: WorkerResult) {
        self.wake_event(event);
        self.sync_preview();
    }

    fn wake_event(&mut self, event: WorkerResult) {
        // A glide tick repaints only the rows; every other worker message can change chrome or the
        // listing and advances the projection revision.
        if !matches!(&event, WorkerResult::ScrollTick) {
            super::projection::note_state_change();
        }
        match event {
            WorkerResult::ChooserReady { request, chooser } => {
                if request != self.chooser_request || !self.chooser_loading {
                    return;
                }
                self.chooser_loading = false;
                // A fresh chooser starts with the rows focused; the footer slots
                // reuse `dialog_focus`, which no dialog owns while this is open.
                self.dialog_focus = CHOOSER_FOCUS_ROWS;
                match chooser {
                    Ok(chooser) => self.chooser = Some(chooser),
                    Err(error) => self.model.status = format!("Open With: {error}"),
                }
            }
            WorkerResult::ChooserIcon {
                request_id,
                desktop_id,
                edge,
                generation,
                icon,
            } => {
                // Only the chooser that asked may cache the raster; the
                // chooser cache itself drops a generation that moved on.
                if request_id != self.chooser_request {
                    return;
                }
                if let Some(chooser) = self.chooser.as_ref() {
                    chooser.apply_icon(&desktop_id, edge, generation, icon);
                }
            }
            WorkerResult::ChooserActionDone {
                request,
                generation,
                action,
                desktop_id,
                outcome,
            } => {
                // Only the chooser that submitted the intent may mutate its
                // pending intent, selection or visibility. The outcome itself is
                // always reported: the worker already wrote the default and
                // launched, so dropping a completion for a dismissed or replaced
                // chooser would hide a real side effect.
                let originating = request == self.chooser_request
                    && self
                        .chooser
                        .as_ref()
                        .is_some_and(|chooser| chooser.generation == generation);
                let mime = self
                    .chooser
                    .as_ref()
                    .filter(|_| originating)
                    .map(|chooser| chooser.mime.clone());
                if let Some(chooser) = self.chooser.as_mut().filter(|_| originating) {
                    chooser.finish_intent(action);
                    // Re-anchor on the stable desktop id, never the row index: a
                    // list rebuilt or reordered while the intent was in flight
                    // cannot retarget the completion.
                    if let Some(index) = chooser
                        .apps
                        .iter()
                        .position(|app| app.entry.id().as_str() == desktop_id.as_str())
                    {
                        chooser.selected = Some(index);
                    }
                }
                match outcome {
                    ChooserActionOutcome::Launched {
                        name,
                        default_saved,
                    } => {
                        self.model.status = match (default_saved, mime.as_deref()) {
                            (true, Some(mime)) => {
                                format!("Opened with {name} · {mime} set as default")
                            }
                            (true, None) => format!("Opened with {name} · default set"),
                            (false, _) => format!("Opened with {name}"),
                        };
                        // Never re-open or close a newer chooser: only the
                        // originating dialog is dismissed.
                        if originating {
                            self.dismiss_chooser();
                        }
                    }
                    ChooserActionOutcome::Rejected { message }
                    | ChooserActionOutcome::DefaultNotSaved { message }
                    | ChooserActionOutcome::ConfirmFailed { message } => {
                        self.model.status = message;
                    }
                    ChooserActionOutcome::DefaultUnconfirmed { effective } => {
                        self.model.status = match mime.as_deref() {
                            Some(mime) => format!(
                                "Default saved for {mime}, but {effective} is still the handler; not launched"
                            ),
                            None => format!(
                                "Default saved, but {effective} is still the handler; not launched"
                            ),
                        };
                    }
                    ChooserActionOutcome::LaunchFailed {
                        name,
                        error,
                        default_saved,
                    } => {
                        self.model.status = match (default_saved, mime.as_deref()) {
                            (true, Some(mime)) => {
                                format!(
                                    "Default saved for {mime}; could not launch {name}: {error}"
                                )
                            }
                            (true, None) => {
                                format!("Default saved; could not launch {name}: {error}")
                            }
                            (false, _) => format!("Cannot launch {name}: {error}"),
                        };
                    }
                }
            }
            WorkerResult::Converted(outcome) => self.conversion_finished(outcome),
            WorkerResult::ExtractedHere(outcome) => self.extract_here_finished(outcome),
            WorkerResult::ScanBatch {
                generation,
                path,
                first,
                entries,
            } => {
                // Rows of a load in progress; the final `Scanned` replaces them with the complete sorted listing.
                if self.pending_navigation.is_none() {
                    self.model.append_scan(generation, &path, first, entries);
                }
            }
            WorkerResult::Facts {
                generation,
                path,
                entries,
            } => {
                // Lazy metadata for the rows already on screen; the worker sends it after `Scanned`.
                if self.pending_navigation.is_none() {
                    self.model
                        .apply_facts(generation, &path, entries, self.column_sort);
                }
            }
            WorkerResult::Scanned {
                generation,
                path,
                entries,
                truncated,
            } => {
                let matches_pending =
                    self.pending_navigation
                        .as_ref()
                        .is_some_and(|(g, tab, candidate)| {
                            *g == generation
                                && *tab == self.model.active
                                && candidate.path() == path
                        });
                if matches_pending {
                    let Some((_, _, candidate)) = self.pending_navigation.take() else {
                        return;
                    };
                    match entries {
                        Ok(items) => {
                            self.clear_search();
                            *self.model.tab_mut() = candidate;
                            self.model.apply_listing(
                                generation,
                                &path,
                                Ok(items),
                                self.column_sort,
                            );
                            if !view::is_sorted_by(&self.model.tab().entries, self.column_sort) {
                                self.model.tab_mut().sort_entries(self.column_sort);
                            }
                            self.model.tab_mut().partial = truncated;
                            if truncated {
                                self.model.status = flamewm_explorer::truncated_notice();
                            }
                            self.request_listing();
                        }
                        Err(error) => {
                            self.model.tab_mut().loading = false;
                            if self.pending_directory_dirty {
                                self.request_listing();
                            }
                            self.model.status = format!("Cannot read directory: {error}");
                            // Double-click, Enter, breadcrumbs and the sidebar all land here: explain the refusal.
                            if flamewm_explorer::access::is_access_error(error.kind()) {
                                self.open_access_dialog(
                                    &path,
                                    error.kind(),
                                    flamewm_explorer::access::Operation::Open,
                                );
                            }
                        }
                    }
                    return;
                }
                let vanished = entries
                    .as_ref()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
                // A refused first load (startup into a locked folder, or a refresh that finds it locked) explains itself too.
                let refused = entries
                    .as_ref()
                    .err()
                    .map(std::io::Error::kind)
                    .filter(|kind| flamewm_explorer::access::is_access_error(*kind));
                // A current live refresh whose complete listing is already on screen (same rows, same order,
                // same name, kind, size, time and lock: `listing_unchanged` compares every `Entry` field) would
                // make `apply_refresh` a no-op. Skip the merge and the repaint, and end the load the way
                // `apply_listing` does for a current `Ok` listing. The sort check keeps the fresh order equal
                // to the display order (otherwise `apply_refresh` replaces rather than merges). Stale generations
                // and other folders still take the `apply_listing` path, which ignores them.
                if let Ok(items) = &entries
                    && generation == self.model.generation
                    && path == *self.model.tab().path()
                    && !self.model.tab().streaming
                    && !truncated
                    && view::is_sorted_by(items, self.column_sort)
                    && flamewm_explorer::refresh::listing_unchanged(
                        &self.model.tab().entries,
                        items,
                    )
                {
                    self.model.tab_mut().loading = false;
                    self.model.tab_mut().partial = false;
                    self.model.status.clear();
                    self.apply_pending_selection(&path);
                    return;
                }
                // A failed read keeps the rows already on screen, so their partial mark must stay as it was.
                let listed = entries.is_ok();
                let applied =
                    self.model
                        .apply_listing(generation, &path, entries, self.column_sort);
                if applied {
                    // The worker sorted in the display column order; re-sort here only when the user
                    // changed the column while this listing was being read.
                    let tab = self.model.tab_mut();
                    if listed {
                        tab.partial = truncated;
                    }
                    if !tab.sorted {
                        if view::is_sorted_by(&tab.entries, self.column_sort) {
                            tab.sorted = true;
                        } else {
                            tab.sort_entries(self.column_sort);
                        }
                    }
                    if truncated {
                        self.model.status = flamewm_explorer::truncated_notice();
                    }
                    self.apply_pending_selection(&path);
                }
                if let Some(kind) = refused
                    && applied
                    && path == *self.model.tab().path()
                    && self.dialog.is_none()
                {
                    self.open_access_dialog(&path, kind, flamewm_explorer::access::Operation::Open);
                }
                // A removed device or folder falls back to Home with a visible notice. With no
                // real home the fallback is the synthetic `/` (the sidebar's Local Disk), so
                // name `/` rather than mislabeling it as Home.
                if applied && vanished && path == *self.model.tab().path() && path != home_dir() {
                    let home = home_dir();
                    let mut candidate = self.model.tab().clone();
                    candidate.replace_current(home);
                    self.scan_candidate(candidate);
                    let destination = if home_dir_opt().is_some() {
                        "Home"
                    } else {
                        "/"
                    };
                    self.activity = Some(format!(
                        "{} is no longer available; opened {}",
                        path.display(),
                        destination
                    ));
                }
            }
            WorkerResult::RemoteRows {
                generation,
                path,
                mut rows,
            } => {
                // Local listings filter hidden names in `list_directory`; remote chunks are filtered here.
                if !self.model.hidden {
                    rows.retain(|entry| !entry.name.starts_with('.'));
                }
                // A chunk only needs a sort when it can break the display order: the existing rows
                // are known sorted, the chunk is sorted itself, and its first row does not precede
                // the last existing row under the same comparator `is_sorted_by` uses. Otherwise the
                // listing is marked dirty and gets exactly one full sort when it ends, instead of an
                // O(n) scan plus a possible O(n log n) sort for every chunk.
                let compatible = {
                    let tab = self.model.tab();
                    tab.sorted
                        && view::is_sorted_by(&rows, self.column_sort)
                        && match (tab.entries.last(), rows.first()) {
                            (Some(last), Some(first)) => {
                                view::column_order(last, first, self.column_sort)
                                    != std::cmp::Ordering::Greater
                            }
                            _ => true,
                        }
                };
                if self.model.append_listing(generation, &path, rows) {
                    // `extend_entries` conservatively clears the flag; an order-compatible chunk
                    // continues the sorted prefix, so it stays set.
                    self.model.tab_mut().sorted = compatible;
                }
            }
            WorkerResult::RemoteDone {
                generation,
                path,
                failure,
            } => {
                if self
                    .model
                    .finish_listing(generation, &path, self.column_sort, failure.is_none())
                {
                    // One full sort for the whole listing if any streamed chunk broke the order.
                    let tab = self.model.tab_mut();
                    if !tab.sorted {
                        tab.sort_entries(self.column_sort);
                    }
                    match failure {
                        Some(message) => self.model.status = message,
                        None => {
                            if let Some(url) = remote::url_of(&path) {
                                remote::remember(&mut self.remote_recent, &url);
                                self.save_remote_recent();
                            }
                        }
                    }
                }
            }
            WorkerResult::RemoteBlocked {
                generation,
                path,
                error,
            } => {
                if self
                    .model
                    .finish_listing(generation, &path, self.column_sort, false)
                {
                    let tab = self.model.tab_mut();
                    if !tab.sorted {
                        tab.sort_entries(self.column_sort);
                    }
                    self.remote_blocked(path, error);
                }
            }
            WorkerResult::HostKeyProbed {
                generation,
                url,
                result,
            } => match result {
                Ok(prompt) => {
                    // URL alone cannot tell this completion from a stale
                    // cancelled probe for the same host arriving after a newer
                    // dialog for that host opened; the generation captured at
                    // submit time must match the open dialog's probe too.
                    if let Some(Dialog::HostKey {
                        url: open,
                        probe_generation: open_generation,
                        prompt: slot,
                    }) = self.dialog.as_mut()
                        && *open == url
                        && *open_generation == generation
                    {
                        *slot = Some(prompt);
                        self.model.status =
                            "Host key received: compare the fingerprint before trusting".into();
                    }
                }
                Err(message) => {
                    // Only a failure for the host this dialog is still open for
                    // may close it and take the status line. A probe superseded
                    // by navigation to another remote returns its cancel/error
                    // here after the new host's dialog has opened; applying it
                    // would close that unrelated dialog and overwrite its
                    // status. Launch always opens the matching dialog first
                    // (navigation.rs `remote_blocked`), so with no matching
                    // dialog the user has already dismissed or left this probe
                    // and its late failure is stale, mirroring the `Ok` arm.
                    // The generation captured at submit time must also match
                    // the open dialog's probe: a stale cancelled probe for
                    // the same URL, superseded by a newer dialog for that
                    // URL, must not close the newer dialog either.
                    let open_for_url = matches!(
                        self.dialog.as_ref(),
                        Some(Dialog::HostKey {
                            url: open,
                            probe_generation: open_generation,
                            ..
                        }) if *open == url
                            && *open_generation == generation
                    );
                    if open_for_url {
                        self.dialog = None;
                        self.model.status = message;
                    }
                }
            },
            WorkerResult::HostKeyTrusted { url, result } => match result {
                Ok(()) => {
                    self.model.status = "Host key saved; connecting…".into();
                    if self.tab_shows(&url) {
                        self.scan();
                    }
                }
                Err(message) => self.model.status = message,
            },
            WorkerResult::RemoteDownloaded { local, result } => match result {
                Ok(()) => {
                    // Symmetric to the Err arm: only a completion for the current
                    // destination (or an untracked legacy one) may act. A transfer
                    // superseded by a newer download can still finish Ok if its
                    // bytes landed before the cancel did; opening it anyway would
                    // flash the wrong file ahead of the newer download, and
                    // `open` spawns a fresh viewer/XDG handler per call rather
                    // than reusing one. A mismatched stale completion therefore
                    // clears nothing, opens nothing, and leaves the newer
                    // transfer's status line alone. An untracked completion is
                    // the legacy path only while no cancel/navigation supersede
                    // has bumped the generation (gen == 0); after such a clear
                    // it is indistinguishable from a cancelled-after-clear
                    // transfer (its identity was already dropped), so opening
                    // it would race the explicit cancel and must not happen.
                    let is_current = self.remote_download.as_ref().is_some_and(
                        |(_, in_flight, _, generation)| {
                            *in_flight == local && *generation == self.remote_download_gen
                        },
                    );
                    let untracked = self.remote_download.is_none() && self.remote_download_gen == 0;
                    if is_current {
                        self.remote_download = None;
                        self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
                    }
                    if is_current || untracked {
                        self.open(&local);
                    }
                }
                Err(message) => {
                    // As on the Ok arm: only this transfer's own failure clears its
                    // identity, never a newer download superseding it. A stale
                    // failure for a superseded destination likewise must not
                    // overwrite the status line owned by the newer transfer; with
                    // no identity tracked (legacy/no-dedupe path) the failure is
                    // still the latest word, so it is shown, but only as the same
                    // legacy gen == 0 untracked case the Ok arm allows: after a
                    // cancel/navigation bump an untracked failure belongs to a
                    // cancelled-after-clear transfer and must not overwrite the
                    // status line either. The Ok arm applies the same guard
                    // before opening the local copy.
                    let is_current = self.remote_download.as_ref().is_some_and(
                        |(_, in_flight, _, generation)| {
                            *in_flight == local && *generation == self.remote_download_gen
                        },
                    );
                    let untracked = self.remote_download.is_none() && self.remote_download_gen == 0;
                    if is_current {
                        self.remote_download = None;
                        self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
                    }
                    if is_current || untracked {
                        self.model.status = message;
                    }
                }
            },
            WorkerResult::DirChanged(names) => {
                // Deferred changes keep the dirty flag and their names: uncover, or the next listing,
                // consumes them. A busy or dialog-blocked change used to be dropped, leaving a stale listing.
                self.note_directory_change(names);
                if !flamewm_explorer::refresh::defer_directory_change(
                    self.hidden.is_hidden(),
                    self.pending_navigation.is_some(),
                    self.busy,
                    self.dialog.is_some(),
                ) {
                    self.request_listing();
                }
            }
            WorkerResult::ScrollTick => self.step_scroll(),
            // Same intent as the Cancel button; `cancel_job` ignores it when no job is running.
            WorkerResult::JobNoticeCancel => self.cancel_job(),
            WorkerResult::ResizeFlush => self.flush_resize(),
            // Handled by the wake closure with the document (`flush_rubber_band`); never a projection here.
            WorkerResult::RubberFlush => {}
            WorkerResult::SpringLoadDue { generation } => self.spring_due(generation),
            WorkerResult::HiddenCacheDue => {
                let now = Instant::now();
                if let Some(queue) = self.thumb_queue.as_ref() {
                    let _ = self.hidden.check(now, &mut self.thumbs.borrow_mut(), queue);
                }
                // The grace has elapsed for this covered period (dropped now, or dropped earlier): park the
                // display-only scans too. `is_due` covers a run without a thumbnail queue.
                if self.hidden.is_dropped() || self.hidden.is_due(now) {
                    self.set_display_scans_paused(true);
                }
            }
            // A decode that finished after the grace dropped the cache is not cached: a covered window holds no
            // pixels. Its key leaves the pending set, so the uncover projection requests it again.
            WorkerResult::Thumbnail { key, edge, pixels } => {
                let mut cache = self.thumbs.borrow_mut();
                if self.hidden.is_dropped() {
                    cache.discard(&key);
                } else {
                    let _ = edge;
                    cache.complete(key, pixels);
                }
            }
            WorkerResult::SearchTick => self.take_search_results(),
            // The metadata read runs on a worker with no dialog open yet
            // (`open_properties`), so a modal opened in that gap (Confirm,
            // HostKey, Access) is live when this lands. `show_properties`
            // replaces `self.dialog` unconditionally, which would silently
            // drop that dialog's pending action or prompt. Drop the stale
            // Ok like `transfer_checked` drops its stale answer; the Err
            // arm only sets the status line and cannot clobber anything.
            // A read of a superseded request is dropped first: the newest request owns the dialog.
            WorkerResult::Properties(request, _) if request != self.properties_request => {}
            WorkerResult::Properties(_, result) => match result {
                Ok(_) if self.dialog.is_some() => {
                    self.model.status =
                        "Properties cancelled: another operation started first".into();
                }
                other => self.show_properties(other),
            },
            WorkerResult::PreviewReady {
                generation,
                entry,
                content,
            } => self.model.preview.accept(generation, entry, content),
            // Both guards apply: the path keeps a different folder's walk out,
            // and the generation drops a result queued by a previous walk for
            // this same path (dismissal cancels further walking, but a result
            // already sent races the reopened dialog).
            WorkerResult::SizeReady {
                generation,
                path,
                bytes,
            } => {
                if let Some(Dialog::Properties {
                    props,
                    size,
                    size_generation,
                    ..
                }) = self.dialog.as_mut()
                    && props.path == path
                    && *size_generation == generation
                {
                    *size = Some(bytes.unwrap_or(0));
                }
            }
            WorkerResult::Places { generation, list } => {
                if generation == self.places_gen {
                    self.places = list;
                }
            }
            WorkerResult::DevicesChanged => {
                self.reload_places_async();
                self.refresh_devices();
            }
            WorkerResult::Devices(None) => {}
            WorkerResult::Devices(Some(devices)) => {
                if self.unmounted != devices {
                    self.unmounted = devices;
                    self.reload_places_async();
                }
            }
            // Free space sampled on a worker: the projection only reads the cache.
            WorkerResult::Space { path, value } => {
                self.space.borrow_mut().store(path, value, Instant::now());
            }
            WorkerResult::DeviceDone(outcome) => {
                let message = outcome.unwrap_or_else(|error| error);
                self.model.status.clone_from(&message);
                self.activity = Some(message);
                self.reload_places_async();
                self.refresh_devices();
            }
            // The worker owns the counters; the UI stores the latest snapshot and
            // repaints. A cancel intent already shown locally wins over a stale
            // running snapshot that was queued before the token was observed.
            WorkerResult::Progress(snapshot) => {
                let mut snapshot = *snapshot;
                if self.cancel.is_cancelled() && !snapshot.is_finished() {
                    snapshot.state = JobState::Cancelling;
                }
                self.publish_task_progress(&snapshot);
                self.publish_job_notice(&snapshot);
                self.progress = Some(snapshot);
            }
            WorkerResult::BatchCompleted {
                report,
                action,
                cut_sources,
            } => {
                self.finish_task_progress();
                self.busy = false;
                self.cancel = CancellationToken::new();
                if let Some(sources) = cut_sources.as_ref() {
                    // Every source the cut did not move (failed, skipped or never reached) stays cut for a
                    // retry; the system list is spent, so its full copy is not moved a second time.
                    self.model.clipboard =
                        settle_cut(self.model.clipboard.take(), sources, report.unmoved.clone());
                    self.system_spent = Some(sources.clone());
                }
                self.progress = None;
                // Only a trash or delete recorded paths; they are read against the rows still on screen.
                let removed = std::mem::take(&mut self.removal_paths);
                if report.completed > 0 {
                    if !removed.is_empty() {
                        self.plan_selection_after_removal(&removed, &report.failed_sources);
                    }
                    self.scan();
                }
                let summary = report.message(action);
                self.activity = Some(summary.clone());
                self.model.status = summary;
                self.access_from_batch(&report, action);
                if report.completed > 0 {
                    let title = if report.failed > 0 {
                        "File operation partially completed"
                    } else {
                        "File operation completed"
                    };
                    let counts = format!(
                        "{} succeeded, {} failed",
                        report.completed, report.failed
                    );
                    let mut command = flamewm_api::notify_send::command(
                        "FlameWM Explorer",
                        None,
                        &[title, &counts],
                    );
                    let _ = flamewm_applications::spawn_reaped(&mut command);
                }
            }
            WorkerResult::PasteResolved(resolved) => self.apply_paste(resolved),
            WorkerResult::FieldPaste(text) => self.apply_field_paste(&text),
            WorkerResult::PermissionsFixed {
                path,
                origin,
                result,
            } => self.permissions_fixed(path, origin, result),
            WorkerResult::TransferChecked {
                sources,
                directory,
                move_it,
                count,
            } => self.transfer_checked(sources, directory, move_it, count),
            WorkerResult::TransferValidated {
                intent,
                directory,
                verdict,
            } => self.finish_validated(intent, directory, verdict),
            WorkerResult::OpenResolved { path, result } => {
                // The "Opening…" status set by navigation is only ever cleared here.
                if self.model.status == "Opening…" {
                    self.model.status.clear();
                }
                match result {
                    Ok(true) => {}
                    Ok(false) => self.request_open_with(path),
                    Err(e) => self.model.status = format!("Open failed: {e}"),
                }
            }
            WorkerResult::Completed(result) => self.finish_completed(result),
            WorkerResult::FolderCreated(result) => match result {
                Ok(path) => {
                    // The new folder's name is selected for typing once the listing that follows shows it.
                    self.pending_selection = path.parent().map(|folder| PendingSelection {
                        folder: folder.to_path_buf(),
                        path: path.clone(),
                        rename: true,
                    });
                    self.finish_completed(Ok(format!("Created {}", path.display())));
                }
                Err(error) => self.finish_completed(Err(error)),
            },
            WorkerResult::BulkRenameCompleted { result, keep_open } => {
                self.busy = false;
                self.progress = None;
                // The rescan shows what the batch left on disk, including a partial state that could not be put back.
                self.scan();
                let (message, close) = match result {
                    Ok(message) => (message, true),
                    // A refusal before any rename keeps the field, so Enter retries the typed pattern.
                    Err(error) => (error, !keep_open),
                };
                if close {
                    self.bulk_rename = None;
                    if matches!(self.edit, Some(EditMode::BulkRename)) {
                        self.edit = None;
                    }
                }
                self.model.status.clone_from(&message);
                self.activity = Some(message);
            }
            WorkerResult::RenameCompleted(result) => {
                self.busy = false;
                self.progress = None;
                match result {
                    Ok(message) => {
                        self.model.status.clone_from(&message);
                        self.activity = Some(message);
                        self.edit = None;
                        self.rename_target = None;
                        self.scan();
                    }
                    Err(error) => {
                        self.model.status = format!("Rename failed: {error}");
                    }
                }
            }
        }
    }

    /// Ends a job that reports one message: the status and activity line, and on success a desktop notice and a rescan.
    fn finish_completed(&mut self, result: Result<String, String>) {
        self.finish_task_progress();
        self.busy = false;
        let good = result.is_ok();
        let message = result.unwrap_or_else(|e| e);
        self.model.status.clone_from(&message);
        self.progress = None;
        if good {
            let mut command = flamewm_api::notify_send::command(
                "FlameWM Explorer",
                None,
                &["File operation completed"],
            );
            if let Err(e) = flamewm_applications::spawn_reaped(&mut command) {
                eprintln!("flamewm-explorer: notification unavailable: {e}");
            }
            self.scan();
        }
        self.activity = Some(message);
    }
}

#[cfg(test)]
mod rubber_rows_tests {
    use super::*;

    #[test]
    fn a_click_within_five_pixels_covers_no_rows() {
        assert_eq!(rubber_rows((10.0, 100.0), (13.0, 103.0), 100.0, 8), None);
        assert_eq!(rubber_rows((10.0, 100.0), (15.0, 105.0), 100.0, 8), None);
    }

    #[test]
    fn rows_follow_the_rectangle_in_either_drag_direction() {
        assert_eq!(
            rubber_rows((10.0, 100.0), (50.0, 180.0), 100.0, 8),
            Some((0, 2))
        );
        assert_eq!(
            rubber_rows((50.0, 180.0), (10.0, 100.0), 100.0, 8),
            Some((0, 2))
        );
    }

    #[test]
    fn rows_clamp_at_the_list_top_and_the_window_bottom() {
        assert_eq!(
            rubber_rows((10.0, 50.0), (10.0, 120.0), 100.0, 8),
            Some((0, 0))
        );
        assert_eq!(
            rubber_rows((10.0, 100.0), (10.0, 400.0), 100.0, 1),
            Some((0, 1))
        );
    }
}
