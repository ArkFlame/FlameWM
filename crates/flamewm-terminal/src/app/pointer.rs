//! Pointer and wheel input: mouse selection, mouse reports to the child, and pane scrollback.

use super::overlay::{MENU, menu_width};
use super::{App, Hit, Pane, View};
use crate::screen::MouseMode;
use crate::settings::Command;
use crate::view::Span;
use flamewm_ui_x11::UiActionEvent;
use flamewm_ui_x11::UiActionPhase;
use std::time::Instant;

const SCROLL_LINES_PER_NOTCH: usize = 3;

/// Whole-line span between two absolute rows of a pane `cols` wide.
fn line_span(cols: usize, from: usize, to: usize) -> Span {
    let (first, last) = if from <= to { (from, to) } else { (to, from) };
    Span::normalised((first, 0), (last, cols.saturating_sub(1)))
}

/// Absolute line index for a pane-local grid row under that pane's scroll position.
fn absolute_row(pane: &Pane, grid_row: usize) -> Option<usize> {
    let screen = &pane.session.screen;
    let top = screen
        .total_lines()
        .saturating_sub(screen.rows() + pane.view_offset.min(screen.scrollback_len()));
    Some(top + grid_row)
}

/// SGR (1006) or X10 mouse report for a button event in grid coordinates (0-based).
#[must_use]
pub fn mouse_report(
    sgr: bool,
    button: u8,
    phase: UiActionPhase,
    col: usize,
    row: usize,
    mode: MouseMode,
) -> Option<Vec<u8>> {
    let (code, release) = match phase {
        UiActionPhase::Press => (u16::from(button), false),
        UiActionPhase::Release => (u16::from(button), true),
        // Button motion (1002 and 1003): the button code plus the motion flag 32.
        UiActionPhase::Motion if matches!(mode, MouseMode::Drag | MouseMode::Any) => {
            (u16::from(button) + 32, false)
        }
        // A bare move (no button held) is reported only in any-motion mode, as "no button" (3 + 32).
        UiActionPhase::Hover if mode == MouseMode::Any => (3 + 32, false),
        _ => return None,
    };
    // X10 has no release code of its own: a release is reported as button 3.
    let code = if release && !sgr { 3 } else { code };
    Some(mouse_report_raw(sgr, code, !release, col, row))
}

pub(super) fn mouse_report_raw(
    sgr: bool,
    code: u16,
    press: bool,
    col: usize,
    row: usize,
) -> Vec<u8> {
    if sgr {
        let end = if press { 'M' } else { 'm' };
        format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes()
    } else {
        mouse_report_raw_x10(code as u8, col, row)
    }
}

fn mouse_report_raw_x10(code: u8, col: usize, row: usize) -> Vec<u8> {
    let clamp = |value: usize| (value + 33).min(255) as u8;
    vec![
        0x1b,
        b'[',
        b'M',
        code.saturating_add(32),
        clamp(col),
        clamp(row),
    ]
}

impl App {
    /// The link under a pane-local grid cell, from the pane's visible line.
    pub(super) fn link_at(&self, id: u64, pane_row: usize, pane_col: usize) -> Option<String> {
        let pane = self.pane(id)?;
        let mut line = crate::screen::Line::new();
        if !pane
            .session
            .screen
            .line_abs_into(absolute_row(pane, pane_row)?, &mut line)
        {
            return None;
        }
        let chars = crate::search::line_chars(&line);
        crate::links::link_at(&chars, pane_col)
    }

    /// The pane a drag started in: its press set `drag_anchor`, and a motion elsewhere must not extend it.
    fn drag_pane(&self) -> Option<u64> {
        let tab = self.tabs.get(self.active)?;
        tab.root
            .leaves()
            .into_iter()
            .find(|pane| pane.drag_anchor.is_some())
            .map(|pane| pane.session.id)
    }

    /// Mouse and wheel actions from the `terminal.surface` region.
    /// Returns true when the projected document may have changed; false only on paths proven to change nothing.
    pub fn pointer(&mut self, event: &UiActionEvent) -> bool {
        // Typed keys reach the controller stamped with the last pointer position and button 0. They are not
        // clicks: reporting them would send a left press at the mouse position to a mouse-aware child on
        // every keystroke. Real mouse presses and releases always carry button 1 or higher.
        if event.action.starts_with("keyboard.")
            || event.action.starts_with("__flamewm.")
            || (event.button == 0
                && matches!(event.phase, UiActionPhase::Press | UiActionPhase::Release))
        {
            return false;
        }
        if event.action == "scroll" {
            let dy = event
                .text
                .as_deref()
                .and_then(|t| t.split_once(','))
                .and_then(|(_, dy)| dy.parse::<f32>().ok())
                .unwrap_or(0.0);
            return dy != 0.0 && event.inside && self.wheel(dy < 0.0, event);
        }
        let row = (event.y / self.cell_h).floor().max(0.0) as usize;
        let col = (event.x / self.cell_w).floor().max(0.0) as usize;
        // Window row of the first grid row: 1 under the tab strip, 0 when the strip is hidden.
        let strip = self.strip_rows();
        // A tab drag ends on the primary release wherever the pointer is; only a release on the bar keeps the move.
        if event.phase == UiActionPhase::Release
            && event.button == 1
            && self.finish_tab_drag(row < strip)
        {
            return true;
        }
        if row < strip {
            // A selection drag reaching the tab bar keeps extending at the grid's top row and scrolls into history.
            if let Some(id) = self.drag_pane() {
                let hover = self.set_tab_hover(None);
                if event.phase == UiActionPhase::Release {
                    // Drop the drag at the bar: no ticker may keep scrolling without a held button.
                    if let Some(pane) = self.pane_mut(id) {
                        pane.drag_pointer = None;
                        pane.drag_anchor = None;
                    }
                    if self.drag_scroll == Some(id) {
                        self.drag_scroll = None;
                    }
                    return hover;
                }
                return self.extend_drag(id, -1, col) || hover;
            }
            match (event.phase, event.button) {
                (UiActionPhase::Press, 1) => {
                    if let Some(hit) = self.tab_hit_at(col) {
                        self.tab_hit(hit);
                        if let Hit::Tab(index) = hit {
                            self.begin_tab_drag(index);
                        }
                        return true;
                    }
                }
                (UiActionPhase::Motion, 1) if self.dragging_tab() => return self.drag_tab_to(col),
                (UiActionPhase::Release, 2) => return self.middle_click_tab(col),
                _ => {}
            }
            return self.set_tab_hover(Some(col));
        }
        let hover_changed = matches!(event.phase, UiActionPhase::Hover | UiActionPhase::Motion)
            && self.set_tab_hover(None);
        // A tab drag that left the bar stays a bar gesture: its motion must not reach pane mouse handling.
        if matches!(event.phase, UiActionPhase::Hover | UiActionPhase::Motion)
            && self.dragging_tab()
        {
            return hover_changed;
        }
        if let (View::Settings(settings), UiActionPhase::Hover | UiActionPhase::Motion) =
            (&mut self.view, event.phase)
        {
            let command =
                settings.hover_theme(row.saturating_sub(strip), self.grid_rows, &self.themes);
            // A hover that lands on the row already previewed changes nothing; repainting for it would cost a whole
            // frame per pointer move over the settings view.
            let changed = !matches!(&command, Command::None);
            self.settings_command(command);
            return changed || hover_changed;
        }
        // Closing an open menu changes the projection even when the click then falls through.
        let mut changed = false;
        if let Some((menu_row, menu_col)) = self.menu
            && event.phase == UiActionPhase::Press
            && event.button == 1
        {
            self.menu = None;
            changed = true;
            let inside = (menu_row..menu_row + MENU.len()).contains(&row)
                && (menu_col..menu_col + menu_width()).contains(&col);
            if inside {
                self.menu_action(row - menu_row);
                return true;
            }
        }
        let mouse_captured = !event.shift_down()
            && self
                .focused_pane()
                .is_some_and(|pane| pane.session.screen.mouse != MouseMode::Off);
        if event.phase == UiActionPhase::Release
            && event.button == 3
            && matches!(self.view, View::Terminal)
            && (row < strip || !mouse_captured)
        {
            let top = (self.grid_rows + strip).saturating_sub(MENU.len());
            self.menu = Some((
                row.min(top),
                col.min(self.cols.saturating_sub(menu_width())),
            ));
            return true;
        }
        if !matches!(self.view, View::Terminal) {
            return changed || hover_changed;
        }
        let raw_grid_row = (row - strip).checked_sub(self.banner_rows());
        let grid_row = match raw_grid_row {
            Some(grid_row) if grid_row < self.grid_rows && col < self.cols => grid_row,
            // A drag that leaves the grid keeps extending at the edge row: the view auto-scrolls under it.
            _ if self.drag_pane().is_some() => raw_grid_row
                .unwrap_or(0)
                .min(self.grid_rows.saturating_sub(1)),
            _ => return changed || hover_changed,
        };
        // The pane under the pointer, except during a drag: that press belongs to the pane it started in.
        let drag = self.drag_pane();
        let target = drag.or_else(|| self.pane_at(grid_row, col).map(|(id, _)| id));
        let Some(target) = target else {
            return changed || hover_changed;
        };
        let Some(rect) = self.pane_rect(target) else {
            return changed || hover_changed;
        };
        let inside = rect.contains(grid_row, col);
        if !inside && drag.is_none() {
            return changed || hover_changed;
        }
        // A drag that leaves its pane keeps selecting up to the pane's edge.
        let pane_row = grid_row
            .saturating_sub(rect.y0)
            .min(rect.rows.saturating_sub(1));
        let pane_col = col.saturating_sub(rect.x0).min(rect.cols.saturating_sub(1));
        // Ctrl+click on a link opens it and consumes the click, so the pane keeps its selection.
        if inside
            && event.phase == UiActionPhase::Press
            && event.button == 1
            && event.ctrl_down()
            && let Some(url) = self.link_at(target, pane_row, pane_col)
        {
            let _ = crate::links::open(&url);
            return true;
        }
        if inside && event.phase == UiActionPhase::Press && event.button == 1 {
            // Clicking a pane gives it the keyboard and the cursor.
            let was = self.focused_id();
            self.focus_pane(target);
            // An unchanged focus needs no repaint of its own; the press path below decides the rest.
            changed |= was != Some(target);
        }
        let shift = event.shift_down();
        let mouse = self
            .pane(target)
            .map(|pane| (pane.session.screen.mouse, pane.session.screen.mouse_sgr));
        if inside
            && let Some((mode, sgr)) = mouse
            && mode != MouseMode::Off
            && !shift
        {
            let button = event.button.saturating_sub(1).min(2) as u8;
            // A motion with no button held is a bare pointer move, not a left-button drag.
            let phase = match event.phase {
                UiActionPhase::Motion if event.button == 0 => UiActionPhase::Hover,
                phase => phase,
            };
            if let Some(bytes) = mouse_report(sgr, button, phase, pane_col, pane_row, mode) {
                // A report only goes to the child. Nothing the terminal projects changes here: any visible effect
                // comes back as PTY output, which marks the backlog dirty and commits its own frame.
                self.send_to(target, bytes);
            }
            return changed || hover_changed;
        }
        let Some(abs_row) = self
            .pane(target)
            .and_then(|pane| absolute_row(pane, pane_row))
        else {
            return changed || hover_changed;
        };
        match event.phase {
            UiActionPhase::Press if event.button == 1 => {
                // Only a selection that this press clears changes the projection; a plain press just anchors a drag,
                // which is not drawn. Word and line selections below always change it.
                changed |= self.pane_mut(target).is_some_and(|pane| {
                    let had = pane.selection.is_some();
                    pane.selection = None;
                    pane.drag_anchor = None;
                    pane.drag_pointer = None;
                    had
                });
                self.drag_scroll = None;
                match self.register_click(target, abs_row, pane_col) {
                    2 => {
                        changed = true;
                        self.select_word(target, abs_row, pane_col);
                        self.set_drag_anchor(target, abs_row, pane_col);
                    }
                    3 => {
                        changed = true;
                        self.select_line(target, abs_row);
                        self.set_drag_anchor(target, abs_row, pane_col);
                    }
                    _ => self.set_drag_anchor(target, abs_row, pane_col),
                }
            }
            // The renderer only fires Press for button 1; buttons 2 and 3 are delivered on Release.
            UiActionPhase::Release if event.button == 2 => {
                self.paste_primary();
                changed = true;
            }
            UiActionPhase::Motion | UiActionPhase::Hover => {
                // The press count decides what a drag extends: cells, whole words after a double press, or whole
                // lines after a triple press. The pointer is recorded even outside the pane, where it auto-scrolls;
                // the raw row keeps the direction when the pointer is above the grid or past its last row.
                let drag_row = raw_grid_row.map_or(-1, |row| row as i64);
                if event.button == 0 {
                    // No button held: a drag whose release went elsewhere (focus loss keeps the anchor) ends here,
                    // so a bare pointer move neither extends the selection nor keeps auto-scrolling.
                    if let Some(pane) = self.pane_mut(target) {
                        pane.drag_anchor = None;
                        pane.drag_pointer = None;
                    }
                    self.drag_scroll = None;
                } else {
                    changed |= self.extend_drag(target, drag_row, col);
                }
            }
            UiActionPhase::Release => {
                if let Some(pane) = self.pane_mut(target) {
                    pane.drag_pointer = None;
                }
                if self.drag_scroll == Some(target) {
                    self.drag_scroll = None;
                }
                if let Some(anchor) = self
                    .pane_mut(target)
                    .and_then(|pane| pane.drag_anchor.take())
                {
                    let count = if event.button == 1 {
                        self.pane(target)
                            .and_then(|pane| pane.last_click)
                            .map_or(1, |click| click.3)
                    } else {
                        1
                    };
                    if count > 1 {
                        // The press already selected a word or line and published it; a drag extends the span, so
                        // publish the final one only when the pointer moved it.
                        let span =
                            self.drag_span(target, rect.cols, anchor, count, (abs_row, pane_col));
                        if self.pane(target).and_then(|pane| pane.selection) != Some(span) {
                            self.select_span(target, span);
                            changed = true;
                        }
                    } else if anchor == (abs_row, pane_col) {
                        // A click without a drag only clears the selection, so it repaints only if one was shown.
                        changed |= self.pane_mut(target).is_some_and(|pane| {
                            let had = pane.selection.is_some();
                            pane.selection = None;
                            had
                        });
                    } else {
                        changed = true;
                        self.select_span(target, Span::normalised(anchor, (abs_row, pane_col)));
                    }
                }
            }
            UiActionPhase::Press => {}
        }
        changed || hover_changed
    }

    /// Records the press position a drag extends from.
    fn set_drag_anchor(&mut self, id: u64, row: usize, col: usize) {
        if let Some(pane) = self.pane_mut(id) {
            pane.drag_anchor = Some((row, col));
        }
    }

    /// Span a drag from `anchor` to `pointer` selects: cells, whole words after a double press, or whole lines after
    /// a triple press. Falls back to cells when the anchor is not on a word.
    fn drag_span(
        &self,
        id: u64,
        cols: usize,
        anchor: (usize, usize),
        count: u8,
        pointer: (usize, usize),
    ) -> Span {
        let span = match count {
            2 => self.word_drag_span(id, anchor, pointer),
            3 => Some(line_span(cols, anchor.0, pointer.0)),
            _ => None,
        };
        span.unwrap_or_else(|| Span::normalised(anchor, pointer))
    }

    /// Whole words at both ends of a double-press drag, across rows.
    fn word_drag_span(
        &self,
        id: u64,
        anchor: (usize, usize),
        pointer: (usize, usize),
    ) -> Option<Span> {
        let anchor_word = self.word_at(id, anchor.0, anchor.1)?;
        let pointer_word = self
            .word_at(id, pointer.0, pointer.1)
            .unwrap_or((pointer.1, pointer.1));
        if pointer < anchor {
            Some(Span::normalised(
                (pointer.0, pointer_word.0),
                (anchor.0, anchor_word.1),
            ))
        } else {
            Some(Span::normalised(
                (anchor.0, anchor_word.0),
                (pointer.0, pointer_word.1),
            ))
        }
    }

    /// Extends the drag in `id` to window grid row `grid_row` (clamped into the pane) and records the pointer in
    /// pane-local signed rows. Starts auto-scroll while the pointer is above or below the pane and stops it once the
    /// pointer is back inside. Returns whether the selection changed.
    fn extend_drag(&mut self, id: u64, grid_row: i64, window_col: usize) -> bool {
        let Some(rect) = self.pane_rect(id) else {
            self.drag_scroll = None;
            return false;
        };
        let signed = grid_row - rect.y0 as i64;
        let row = signed.clamp(0, rect.rows.saturating_sub(1) as i64) as usize;
        let col = window_col
            .saturating_sub(rect.x0)
            .min(rect.cols.saturating_sub(1));
        if let Some(pane) = self.pane_mut(id) {
            pane.drag_pointer = Some((signed, col));
        }
        if signed < 0 || signed >= rect.rows as i64 {
            if self.schedule_scroll_tick() {
                self.drag_scroll = Some(id);
            }
        } else if self.drag_scroll == Some(id) {
            self.drag_scroll = None;
        }
        let Some(span) = self.drag_span_at(id, row, col) else {
            return false;
        };
        if let Some(pane) = self.pane_mut(id)
            && pane.selection != Some(span)
        {
            pane.selection = Some(span);
            return true;
        }
        false
    }

    /// Span from the stored drag anchor to `row`/`col` of pane `id`, honouring the press count.
    fn drag_span_at(&self, id: u64, row: usize, col: usize) -> Option<Span> {
        let rect = self.pane_rect(id)?;
        let pane = self.pane(id)?;
        let anchor = pane.drag_anchor?;
        let count = pane.last_click.map_or(1, |click| click.3);
        let abs_row = absolute_row(pane, row)?;
        Some(self.drag_span(id, rect.cols, anchor, count, (abs_row, col)))
    }

    /// One auto-scroll step of a selection drag held past the pane's top or bottom edge: moves the pane's view one
    /// line toward the pointer, re-extends the selection, and re-arms the ticker while the pointer stays outside.
    /// Returns whether the frame changed.
    pub(super) fn advance_drag_scroll(&mut self) -> bool {
        let Some(id) = self.drag_scroll else {
            return false;
        };
        let Some(rect) = self.pane_rect(id) else {
            self.drag_scroll = None;
            return false;
        };
        let Some(pane) = self.pane(id) else {
            self.drag_scroll = None;
            return false;
        };
        let Some((signed, col)) = pane.drag_pointer else {
            self.drag_scroll = None;
            return false;
        };
        let max = pane.session.screen.scrollback_len();
        let offset = pane.view_offset.min(max);
        // Above the pane scrolls into history; below it scrolls back toward the live grid.
        let direction: i8 = if signed < 0 {
            1
        } else if signed >= rect.rows as i64 {
            -1
        } else {
            0
        };
        if direction == 0 {
            self.drag_scroll = None;
            return false;
        }
        let next = if direction > 0 {
            (offset + 1).min(max)
        } else {
            offset.saturating_sub(1)
        };
        if next == offset {
            // The scrollback is at its end for this direction: the selection already reaches the edge.
            self.drag_scroll = None;
            return false;
        }
        if let Some(pane) = self.pane_mut(id) {
            pane.view_offset = next;
        }
        let row = if direction > 0 {
            0
        } else {
            rect.rows.saturating_sub(1)
        };
        if let Some(span) = self.drag_span_at(id, row, col)
            && let Some(pane) = self.pane_mut(id)
            && pane.selection != Some(span)
        {
            pane.selection = Some(span);
        }
        if !self.schedule_scroll_tick() {
            self.drag_scroll = None;
        }
        true
    }

    /// Wheel over a pane: mouse report or arrow keys to that pane, else its scrollback moves. The pane under the
    /// pointer is used, so scrolling a pane never needs a click first. Returns true only when this pane's scrollback
    /// or scroll animation changed; bytes sent to the child repaint through its PTY output instead.
    fn wheel(&mut self, up: bool, event: &UiActionEvent) -> bool {
        if !matches!(self.view, View::Terminal) {
            return false;
        }
        let pointer_col = (event.x / self.cell_w).floor().max(0.0) as usize;
        let window_row = (event.y / self.cell_h).floor().max(0.0) as usize;
        let strip = self.strip_rows();
        let banner = self.banner_rows();
        if window_row < strip.saturating_add(banner) {
            return false;
        }
        let pointer_row = window_row - strip - banner;
        let target = self.pane_at(pointer_row, pointer_col).or_else(|| {
            self.focused_id()
                .and_then(|id| self.pane_rect(id).map(|rect| (id, rect)))
        });
        let Some((id, rect)) = target else {
            return false;
        };
        let Some(pane) = self.pane(id) else {
            return false;
        };
        let (mode, sgr, alt) = (
            pane.session.screen.mouse,
            pane.session.screen.mouse_sgr,
            pane.session.screen.alt_active(),
        );
        let app_cursor = pane.session.screen.app_cursor;
        let max = pane.session.screen.scrollback_len();
        let (col, row) = (
            pointer_col.saturating_sub(rect.x0),
            pointer_row.saturating_sub(rect.y0),
        );
        if mode != MouseMode::Off {
            let button = if up { 64 } else { 65 };
            let report = mouse_report_raw(sgr, button, true, col, row);
            self.send_to(id, report);
            false
        } else if alt {
            let arrow = match (up, app_cursor) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            let bytes = arrow.repeat(SCROLL_LINES_PER_NOTCH).into_bytes();
            self.send_to(id, bytes);
            false
        } else if let Some(from) = self.pane(id).map(|pane| pane.view_offset) {
            let now = Instant::now();
            let running = self.scroll.pane() == id && self.scroll.is_animating(now);
            // A notch during a glide adds to the glide's target, so a burst inside one glide keeps every notch. The
            // glide still starts from the displayed offset, so the motion stays continuous.
            let base = if running { self.scroll.target() } else { from };
            let target = if up {
                (base + SCROLL_LINES_PER_NOTCH).min(max)
            } else {
                base.saturating_sub(SCROLL_LINES_PER_NOTCH)
            };
            let changed = if running {
                target != self.scroll.target()
            } else {
                target != from
            };
            if changed {
                self.scroll.begin(id, from, target, now);
            }
            changed
        } else {
            false
        }
    }
}
