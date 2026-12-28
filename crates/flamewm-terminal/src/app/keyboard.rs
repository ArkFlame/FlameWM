//! Keyboard input: shortcuts, inline rename, the typed-line tracker and key encoding for the focused child.

use super::{App, Pane, View};
use crate::keys;
use crate::keys::Mods;
use crate::keys::Shortcut;
use flamewm_ui_x11::UiKeyEvent;
use flamewm_ui_x11::UiKeyPhase;

/// Longest find-bar query kept; the same bound as the Finder and Explorer search boxes.
const FIND_QUERY_MAX_CHARS: usize = 256;

impl App {
    pub(super) fn app_cursor(&self) -> bool {
        self.focused_pane()
            .is_some_and(|pane| pane.session.screen.app_cursor)
    }

    /// Keyboard input: shortcuts first, then the settings view, then the child.
    pub fn key(&mut self, event: &UiKeyEvent) {
        if event.phase != UiKeyPhase::Press {
            return;
        }
        self.window_title_due = true;
        if self.menu.take().is_some() && event.key.eq_ignore_ascii_case("escape") {
            return;
        }
        if self.rename.is_some() {
            let text = event
                .text
                .as_deref()
                .filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
            match event.key.to_ascii_lowercase().as_str() {
                "return" | "enter" | "kp_enter" => self.finish_rename(true),
                "escape" => self.finish_rename(false),
                "backspace" => {
                    if let Some(rename) = self.rename.as_mut() {
                        rename.text.pop();
                    }
                }
                _ => {
                    if let (Some(rename), Some(text)) = (self.rename.as_mut(), text) {
                        // Same bound as the find query: a tab title longer than this is never useful, and an IME
                        // commit can carry a whole string in one event.
                        let room = FIND_QUERY_MAX_CHARS.saturating_sub(rename.text.chars().count());
                        match text.char_indices().nth(room) {
                            Some((end, _)) => rename.text.push_str(&text[..end]),
                            None => rename.text.push_str(text),
                        }
                    }
                }
            }
            return;
        }
        let mods = Mods::from_names(event.modifiers.iter());
        if self.plain_ctrl_clipboard(&event.key, mods) {
            return;
        }
        let shortcut = keys::shortcut(&event.key, mods);
        if let Some(shortcut) = shortcut
            && !matches!(shortcut, Shortcut::SelectAll | Shortcut::ClearScrollback)
        {
            self.shortcut(shortcut);
            return;
        }
        // The find bar is painted only in the terminal view; under Settings its keys must reach Settings.
        if !matches!(self.view, View::Settings(_))
            && self
                .focused_pane()
                .is_some_and(|pane| pane.search.is_some())
        {
            self.find_key(event);
            return;
        }
        if let View::Settings(settings) = &mut self.view {
            let command = settings.handle_key(event, &self.themes);
            self.settings_command(command);
            return;
        }
        if shortcut == Some(Shortcut::ClearScrollback) {
            self.shortcut(Shortcut::ClearScrollback);
            return;
        }
        if shortcut == Some(Shortcut::SelectAll) {
            self.shortcut(Shortcut::SelectAll);
            return;
        }
        let key = event.key.to_ascii_lowercase();
        if mods.ctrl
            && mods.shift
            && !mods.alt
            && matches!(key.as_str(), "home" | "end")
            && self
                .focused_pane()
                .is_some_and(|pane| !pane.session.screen.alt_active())
        {
            if let Some(pane) = self.focused_pane_mut() {
                pane.view_offset = if key == "home" {
                    pane.session.screen.scrollback_len()
                } else {
                    0
                };
            }
            self.scroll.cancel();
            return;
        }
        if mods.ctrl
            && mods.shift
            && !mods.alt
            && matches!(key.as_str(), "up" | "down")
            && self
                .focused_pane()
                .is_some_and(|pane| !pane.session.screen.alt_active())
        {
            if let Some(pane) = self.focused_pane_mut() {
                let max = pane.session.screen.scrollback_len();
                let offset = pane.view_offset.min(max);
                pane.view_offset = if key == "up" {
                    offset.saturating_add(1).min(max)
                } else {
                    offset.saturating_sub(1)
                };
            }
            self.scroll.cancel();
            return;
        }
        if mods.shift
            && !mods.ctrl
            && !mods.alt
            && matches!(
                key.as_str(),
                "prior" | "page_up" | "pageup" | "next" | "page_down" | "pagedown"
            )
            && self
                .focused_pane()
                .is_some_and(|pane| !pane.session.screen.alt_active())
        {
            let page_up = matches!(key.as_str(), "prior" | "page_up" | "pageup");
            if let Some(pane) = self.focused_pane_mut() {
                let max = pane.session.screen.scrollback_len();
                let offset = pane.view_offset.min(max);
                let page = pane.session.screen.rows();
                pane.view_offset = if page_up {
                    offset.saturating_add(page).min(max)
                } else {
                    offset.saturating_sub(page)
                };
            }
            self.scroll.cancel();
            return;
        }
        if let Some(bytes) = keys::encode(event, self.app_cursor()) {
            if let Some(pane) = self.focused_pane_mut() {
                pane.view_offset = 0;
                pane.selection = None;
            }
            if self.theme_command_submitted(event) {
                // Ctrl+U clears the typed `/theme` from the shell line, so the shell never runs it.
                self.send_to_focused(vec![0x15]);
                self.open_settings();
                return;
            }
            self.track_input_line(event);
            let bytes = self.track_key(event, bytes);
            self.send_to_focused(bytes);
        }
    }

    /// Drops the keyboard modes a focus change would strand: an open context menu, an inline rename (cancelled, the
    /// old name stays) and every pane's find bar. The key release that would end them goes to another window, so
    /// nothing here waits for it. The grid is re-fitted because a rename holds the tab strip open. Returns whether
    /// anything the frame shows changed; a focus change with no menu, rename or find bar open needs no repaint.
    pub fn focus_lost(&mut self) -> bool {
        let grid = (self.cols, self.grid_rows);
        // A drag's release may go to another window: stop its 60/s edge auto-scroll now, keeping the
        // selection anchor so a later release still ends the drag normally.
        self.drag_scroll = None;
        let mut dropped = self.menu.take().is_some();
        dropped |= self.rename.take().is_some();
        for tab in &mut self.tabs {
            for pane in tab.root.leaves_mut() {
                pane.drag_pointer = None;
                dropped |= pane.search.take().is_some();
            }
        }
        self.sync_grid();
        dropped || grid != (self.cols, self.grid_rows)
    }

    /// Enter on a typed `/theme` line, outside full-screen programs.
    fn theme_command_submitted(&self, event: &UiKeyEvent) -> bool {
        let enter = matches!(
            event.key.to_ascii_lowercase().as_str(),
            "return" | "enter" | "kp_enter"
        );
        let Some(pane) = self.focused_pane() else {
            return false;
        };
        enter && pane.input_line == "/theme" && !pane.session.screen.alt_active()
    }

    /// Follows the text sent to the shell. Editing keys the line cannot follow (arrows, Tab, Ctrl) clear it.
    fn track_input_line(&mut self, event: &UiKeyEvent) {
        let mods = Mods::from_names(event.modifiers.iter());
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        match event.key.to_ascii_lowercase().as_str() {
            "backspace" => {
                pane.input_line.pop();
            }
            "return" | "enter" | "kp_enter" | "escape" => pane.input_line.clear(),
            _ => match event.text.as_deref() {
                Some(text) if !mods.ctrl && !mods.alt && !text.chars().any(char::is_control) => {
                    pane.input_line.push_str(text);
                }
                _ => pane.input_line.clear(),
            },
        }
    }

    /// Keeps the pane's typed line in step with the keys the child receives. Tab or Right at the end of a suggested
    /// line sends the suggestion's suffix instead of the key. Enter records the line when the shell is at its prompt.
    fn track_key(&mut self, event: &UiKeyEvent, bytes: Vec<u8>) -> Vec<u8> {
        self.history.refresh();
        // Enter and Ctrl+C end the line: the next line may start in another directory, so its suggestion is recomputed.
        let ends_line = matches!(
            event.key.to_ascii_lowercase().as_str(),
            "return" | "enter" | "kp_enter"
        ) || (Mods::from_names(event.modifiers.iter()).ctrl
            && event.key.eq_ignore_ascii_case("c"));
        if ends_line {
            self.completion.get_mut().invalidate();
        }
        // The child may have toggled its line discipline since the last output batch; one ioctl per key press keeps
        // the prompt check exact without costing a syscall per frame.
        if let Some(pane) = self.focused_pane_mut() {
            pane.session.refresh_line_modes();
        }
        let name = event.key.to_ascii_lowercase();
        let mods = Mods::from_names(event.modifiers.iter());
        if !mods.ctrl
            && !mods.alt
            && !mods.shift
            && matches!(name.as_str(), "right" | "tab")
            && self.at_prompt()
            && let Some(suffix) = self.ghost()
        {
            if let Some(pane) = self.focused_pane_mut() {
                pane.input.insert_str(&suffix);
            }
            return suffix.into_bytes();
        }
        let at_prompt = self.at_prompt();
        let Some(pane) = self.focused_pane_mut() else {
            return bytes;
        };
        // A key sent while the shell is not at its prompt (a password, a child program's input) taints the line: it
        // is never recorded or suggested, even if the prompt returns before Enter.
        if !at_prompt {
            pane.input.taint();
        }
        if let Some(line) = pane.input.key(&name, mods, event.text.as_deref())
            && at_prompt
        {
            let _ = self.history.record(&line);
        }
        bytes
    }

    /// Whether the focused pane's shell is at its prompt. See [`pane_at_prompt`].
    pub(super) fn at_prompt(&self) -> bool {
        self.focused_pane().is_some_and(pane_at_prompt)
    }

    /// Plain Ctrl+C copies when the focused pane has a selection, then drops it so the next press interrupts.
    /// Plain Ctrl+V pastes outside full-screen programs, which keep their own ^V. Returns whether the key was used.
    fn plain_ctrl_clipboard(&mut self, key: &str, mods: Mods) -> bool {
        if !mods.ctrl || mods.shift || mods.alt || !matches!(self.view, View::Terminal) {
            return false;
        }
        let Some(pane) = self.focused_pane_mut() else {
            return false;
        };
        if key.eq_ignore_ascii_case("c") && pane.selection.is_some() {
            self.copy_to_clipboard();
            if let Some(pane) = self.focused_pane_mut() {
                pane.selection = None;
            }
            true
        } else if key.eq_ignore_ascii_case("v") && !pane.session.screen.alt_active() {
            self.paste();
            true
        } else {
            false
        }
    }

    fn shortcut(&mut self, shortcut: Shortcut) {
        match shortcut {
            Shortcut::SelectAll => self.select_all_visible(),
            Shortcut::Copy => self.copy_to_clipboard(),
            Shortcut::Paste => self.paste(),
            Shortcut::NewTab => {
                let _ = self.open_tab_here();
            }
            Shortcut::CloseTab => self.close_tab(self.active),
            Shortcut::NextTab => self.step_tab(1),
            Shortcut::PreviousTab => self.step_tab(self.tabs.len().saturating_sub(1)),
            Shortcut::Settings => self.toggle_settings(),
            Shortcut::FontLarger => self.change_font_size(1),
            Shortcut::FontSmaller => self.change_font_size(-1),
            Shortcut::FontReset => self.reset_font_size(),
            Shortcut::Find => self.open_find(),
            Shortcut::ClearScrollback => self.clear_scrollback(),
            Shortcut::MoveDivider { axis, step } => self.move_divider(axis, step),
        }
    }

    fn clear_scrollback(&mut self) {
        if let Some(pane) = self.focused_pane_mut() {
            pane.session.screen.clear_scrollback();
            pane.view_offset = 0;
            pane.selection = None;
            pane.selection_text.clear();
            if let Some(search) = pane.search.as_mut() {
                search.refresh(&pane.session.screen);
                search.current = 0;
            }
        }
        self.scroll.cancel();
    }

    fn open_find(&mut self) {
        if let Some(pane) = self.focused_pane_mut() {
            pane.search = Some(crate::search::Search::default());
        }
    }

    /// Find-bar keys: text edits the query, Enter steps to the next match, Shift+Enter to the previous one,
    /// Escape closes the bar. Every other key is dropped while the bar is open.
    fn find_key(&mut self, event: &UiKeyEvent) {
        // The X11 layer names modifiers "Alt"/"Shift"; `Mods` lower-cases them and also accepts "mod1".
        let mods = Mods::from_names(event.modifiers.iter());
        let shift = mods.shift;
        if mods.alt && event.key.eq_ignore_ascii_case("c") {
            self.find_toggle_case();
            return;
        }
        let text = event
            .text
            .as_deref()
            .filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
        match event.key.to_ascii_lowercase().as_str() {
            "escape" => {
                if let Some(pane) = self.focused_pane_mut() {
                    pane.search = None;
                }
            }
            "return" | "enter" | "kp_enter" => self.find_step(!shift),
            "backspace" => self.find_edit(|query| {
                query.pop();
            }),
            _ => {
                if let Some(text) = text {
                    // Every key re-collects the needle and redraws the whole query, so a pasted
                    // megabyte is cut at the cap on a character boundary.
                    self.find_edit(|query| {
                        let room = FIND_QUERY_MAX_CHARS.saturating_sub(query.chars().count());
                        match text.char_indices().nth(room) {
                            Some((end, _)) => query.push_str(&text[..end]),
                            None => query.push_str(text),
                        }
                    });
                }
            }
        }
    }

    /// Changes the query, recomputes the matches over the focused pane and jumps to the first one.
    fn find_edit(&mut self, edit: impl FnOnce(&mut String)) {
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        let Some(search) = pane.search.as_mut() else {
            return;
        };
        edit(&mut search.query);
        search.refresh(&pane.session.screen);
        search.current = 0;
        self.find_reveal();
    }

    /// Alt+C: flips case sensitivity and recomputes the matches from the first one.
    fn find_toggle_case(&mut self) {
        if let Some(search) = self
            .focused_pane_mut()
            .and_then(|pane| pane.search.as_mut())
        {
            search.match_case = !search.match_case;
        }
        self.find_edit(|_| {});
    }

    fn find_step(&mut self, forward: bool) {
        self.refresh_focused_search();
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        let Some(search) = pane.search.as_mut() else {
            return;
        };
        if let Some(next) = crate::search::step(search.matches.len(), search.current, forward) {
            search.current = next;
        }
        self.find_reveal();
    }

    /// Scrolls the focused pane so the current match is visible.
    fn find_reveal(&mut self) {
        self.refresh_focused_search();
        let Some(pane) = self.focused_pane_mut() else {
            return;
        };
        let Some(found) = pane
            .search
            .as_ref()
            .and_then(crate::search::Search::current_match)
        else {
            return;
        };
        pane.view_offset = crate::search::view_for_line(&pane.session.screen, found.line);
    }

    fn step_tab(&mut self, step: usize) {
        if !self.tabs.is_empty() {
            self.active = (self.active + step) % self.tabs.len();
            self.refresh_focused_search();
        }
    }
}

/// Whether `pane`'s shell is at its prompt: no full-screen program, the shell's own process group owns the terminal,
/// the line discipline is not canonical, and the terminal does not echo. Line editors clear ECHO at the prompt, so ECHO
/// alone cannot tell a prompt from a password read; the foreground group can. A password prompt (canonical, no echo)
/// and a child program in the foreground are both excluded, so what is typed there is never recorded or suggested.
/// Reads the pane's cached state; the key path refreshes it first.
pub(super) fn pane_at_prompt(pane: &Pane) -> bool {
    #[cfg(test)]
    if let Some(prompt) = pane.prompt {
        return prompt;
    }
    let modes = pane.session.line_modes();
    !pane.session.screen.alt_active() && modes.shell_foreground && !modes.canonical && !modes.echo
}
