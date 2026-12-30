//! Text selection, click counting, and copy and paste through the system CLIPBOARD and PRIMARY selections.

use super::App;
use crate::view::Span;
use std::time::Duration;
use std::time::Instant;

/// Click count for a press at (`row`, `col`) at `now`, given the previous press.
pub(super) fn next_click_count(
    previous: Option<(Instant, usize, usize, u8)>,
    now: Instant,
    row: usize,
    col: usize,
) -> u8 {
    const MULTI_CLICK: Duration = Duration::from_millis(400);
    match previous {
        Some((at, prev_row, prev_col, count))
            if prev_row == row && prev_col == col && now.duration_since(at) <= MULTI_CLICK =>
        {
            count % 3 + 1
        }
        _ => 1,
    }
}

/// Inclusive bounds of the word under `col`: letters, digits and `_`. None for a blank or out-of-range cell. The
/// reference for `word_bounds_cells`, which production uses; tests check the two agree on the same characters.
#[cfg(test)]
pub(super) fn word_bounds(chars: &[char], col: usize) -> Option<(usize, usize)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if !chars.get(col).copied().is_some_and(is_word) {
        return None;
    }
    let mut start = col;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < chars.len() && is_word(chars[end + 1]) {
        end += 1;
    }
    Some((start, end))
}

/// The effective character of `index`: a spacer repeats the character of the cell before it (a wide glyph's second
/// cell carries the glyph itself), or a blank at the start of the line. None past the end.
fn cell_char(line: &[crate::screen::Cell], index: usize) -> Option<char> {
    let mut i = index;
    loop {
        let cell = line.get(i)?;
        if cell.attrs & crate::screen::attr::SPACER == 0 {
            return Some(cell.ch);
        }
        if i == 0 {
            return Some(' ');
        }
        i -= 1;
    }
}

/// Word bounds over cells. A wide glyph's second cell repeats the glyph (`cell_char`), so either half selects the whole
/// character. Same answers as the char-slice `word_bounds`, without building a `Vec<char>` per double-click.
fn word_bounds_cells(line: &[crate::screen::Cell], col: usize) -> Option<(usize, usize)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if !cell_char(line, col).is_some_and(is_word) {
        return None;
    }
    let mut start = col;
    while start > 0 && cell_char(line, start - 1).is_some_and(is_word) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < line.len() && cell_char(line, end + 1).is_some_and(is_word) {
        end += 1;
    }
    Some((start, end))
}

/// The text `span` covers on `screen`, soft-wrapped rows joined and trailing blanks trimmed.
fn selection_text(screen: &crate::screen::Screen, span: Span) -> String {
    // Built straight into the pane's buffer: one allocation for the whole selection, not one per line plus a
    // joined copy handed back to the caller.
    let mut out = String::new();
    let mut first = true;
    // A row that ended at the margin continues on the next one: its text joins without a newline.
    let mut previous_wrapped = false;
    // One decoded-line buffer for the whole selection: copying a long scrollback range no longer allocates a
    // `Line` per selected line.
    let mut decoded = crate::screen::Line::new();
    for index in span.start.0..=span.end.0 {
        // A middle line is taken whole, so a one-style scrollback line is appended as text without decoding.
        if index != span.start.0
            && index != span.end.0
            && let Some((text, wrapped)) = screen.history_text(index)
        {
            if !first && !previous_wrapped {
                out.push('\n');
            }
            first = false;
            previous_wrapped = wrapped;
            out.push_str(if wrapped { text } else { text.trim_end() });
            continue;
        }
        // A live row is borrowed straight from the grid; only a scrollback line is decoded into the reused buffer,
        // so copying the visible screen no longer duplicates its cells first.
        let line: &[crate::screen::Cell] = if let Some(line) = screen.live_line(index) {
            line
        } else {
            if !screen.line_abs_into(index, &mut decoded) {
                continue;
            }
            decoded.as_slice()
        };
        if !first && !previous_wrapped {
            out.push('\n');
        }
        first = false;
        let wrapped = line
            .last()
            .is_some_and(|cell| cell.attrs & crate::screen::attr::WRAPPED != 0);
        previous_wrapped = wrapped;
        let mut from = if index == span.start.0 {
            span.start.1
        } else {
            0
        };
        // A selection beginning on a wide glyph's spacer still includes that glyph.
        if from > 0
            && line
                .get(from)
                .is_some_and(|cell| cell.attrs & crate::screen::attr::SPACER != 0)
        {
            from -= 1;
        }
        let to = if index == span.end.0 {
            span.end.1
        } else {
            line.len().saturating_sub(1)
        };
        let line_start = out.len();
        #[allow(clippy::needless_range_loop)]
        for col in from..=to.min(line.len().saturating_sub(1)) {
            let cell = &line[col];
            if cell.attrs & crate::screen::attr::SPACER == 0 {
                out.push(cell.ch);
                out.extend(screen.combining_marks(cell).iter().copied());
            }
        }
        // Trim this line's trailing blanks only, so a later empty line still adds its own newline. A wrapped row keeps
        // them: a blank at the margin is text the next row continues.
        if !wrapped {
            let trimmed = out[line_start..].trim_end().len();
            out.truncate(line_start + trimmed);
        }
    }
    out
}

impl super::Pane {
    /// Clears the selection and drag anchor when the capped scrollback dropped lines since the last check, or when the
    /// screen switched between primary and alternate. Dropped lines renumber every absolute index the selection holds,
    /// and a switch changes what the indices name, so the span would otherwise point at other text.
    /// An erase of the saved lines (ED 3 from the child) also ends the view's offset: it would otherwise reappear
    /// as soon as new output refilled the scrollback that the offset points into.
    pub(super) fn sync_selection_with_scrollback(&mut self) {
        let drops = self.session.screen.scrollback_drops();
        let alt = self.session.screen.alt_active();
        if drops == self.selection_drops && alt == self.selection_alt {
            return;
        }
        self.selection_drops = drops;
        self.selection_alt = alt;
        self.selection = None;
        self.drag_anchor = None;
        self.view_offset = self.view_offset.min(self.session.screen.scrollback_len());
    }
}

impl App {
    /// Selects the focused pane's currently visible rows, respecting its scrollback viewport.
    pub(super) fn select_all_visible(&mut self) {
        let Some(id) = self.focused_id() else {
            return;
        };
        let Some(pane) = self.pane(id) else {
            return;
        };
        let screen = &pane.session.screen;
        let rows = screen.rows();
        let cols = self.pane_rect(id).map_or(0, |rect| rect.cols);
        if rows == 0 || cols == 0 {
            return;
        }
        let start = screen
            .total_lines()
            .saturating_sub(rows + pane.view_offset.min(screen.scrollback_len()));
        self.select_span(
            id,
            Span::normalised((start, 0), (start + rows - 1, cols - 1)),
        );
    }

    /// Text of a pane's selection, also kept on the pane for the in-process paste fallback. Returns whether the pane
    /// has a selection to copy.
    fn copy_selection_in(&mut self, id: u64) -> bool {
        let Some(pane) = self.pane_mut(id) else {
            return false;
        };
        pane.sync_selection_with_scrollback();
        let Some(span) = pane.selection else {
            return false;
        };
        pane.selection_text = selection_text(&pane.session.screen, span);
        true
    }

    /// Makes `span` the pane's selection, copies its text, and publishes it on PRIMARY for middle-click.
    pub(super) fn select_span(&mut self, id: u64, span: Span) {
        if let Some(pane) = self.pane_mut(id) {
            // Sync first so the fresh span is not dropped by a stale drop count in the next step.
            pane.sync_selection_with_scrollback();
            pane.selection = Some(span);
        }
        if !self.copy_selection_in(id) {
            return;
        }
        self.ensure_clipboard();
        let Some(text) = self.pane(id).map(|pane| pane.selection_text.as_str()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if let Some(clipboard) = &self.clipboard
            && let Err(error) = clipboard.set_primary_text(text)
        {
            eprintln!("flamewm-terminal: primary selection: {error}");
        }
    }

    /// Counts presses on the same cell within 400 ms: 1, 2 (word), 3 (line), then back to 1.
    pub(super) fn register_click(&mut self, id: u64, abs_row: usize, col: usize) -> u8 {
        let now = Instant::now();
        let Some(pane) = self.pane_mut(id) else {
            return 1;
        };
        let count = next_click_count(pane.last_click, now, abs_row, col);
        pane.last_click = Some((now, abs_row, col, count));
        count
    }

    pub(super) fn select_word(&mut self, id: u64, abs_row: usize, col: usize) {
        if let Some((start, end)) = self.word_at(id, abs_row, col) {
            self.select_span(id, Span::normalised((abs_row, start), (abs_row, end)));
        }
    }

    /// Word bounds at `col` of a pane's absolute line `row`, used to extend a double-click drag by whole words.
    pub(super) fn word_at(&self, id: u64, row: usize, col: usize) -> Option<(usize, usize)> {
        let pane = self.pane(id)?;
        let screen = &pane.session.screen;
        let mut decoded = crate::screen::Line::new();
        let line: &[crate::screen::Cell] = if let Some(line) = screen.live_line(row) {
            line
        } else {
            if !screen.line_abs_into(row, &mut decoded) {
                return None;
            }
            decoded.as_slice()
        };
        word_bounds_cells(line, col)
    }

    pub(super) fn select_line(&mut self, id: u64, abs_row: usize) {
        let last = self
            .pane_rect(id)
            .map_or(0, |rect| rect.cols.saturating_sub(1));
        self.select_span(id, Span::normalised((abs_row, 0), (abs_row, last)));
    }

    /// The focused pane's last in-process selection, the fallback when the system clipboard yields nothing.
    fn selection_text(&self) -> String {
        self.focused_pane()
            .map(|pane| pane.selection_text.clone())
            .unwrap_or_default()
    }

    /// Connects the system clipboard on first use. A failed connect is retried on the next use, so a
    /// session without a reachable X server stays in-process at the cost of one failed connect per use.
    fn ensure_clipboard(&mut self) {
        if self.clipboard.is_none() {
            self.clipboard = flamewm_clipboard::Clipboard::connect().ok();
        }
    }

    /// Ctrl+Shift+C: the selection goes to the system CLIPBOARD. Without an X connection it stays in-process.
    pub fn copy_to_clipboard(&mut self) {
        let Some(id) = self.focused_id() else { return };
        if !self.copy_selection_in(id) {
            return;
        }
        self.ensure_clipboard();
        let Some(text) = self.pane(id).map(|pane| pane.selection_text.as_str()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if let Some(clipboard) = &self.clipboard
            && let Err(error) = clipboard.set_text(text)
        {
            eprintln!("flamewm-terminal: clipboard: {error}");
        }
    }

    /// Ctrl+Shift+V: the system CLIPBOARD text, or the in-process selection when the system read yields nothing.
    pub fn paste(&mut self) {
        self.ensure_clipboard();
        let system = match &self.clipboard {
            Some(clipboard) => match clipboard.get_text() {
                Ok(text) => text,
                Err(error) => {
                    eprintln!("flamewm-terminal: clipboard: {error}");
                    None
                }
            },
            None => None,
        };
        let text = system.unwrap_or_else(|| self.selection_text());
        self.send_paste(text);
    }

    /// Middle-click: the PRIMARY selection, or the in-process selection when PRIMARY yields nothing.
    pub(super) fn paste_primary(&mut self) {
        self.ensure_clipboard();
        let system = match &self.clipboard {
            Some(clipboard) => clipboard.get_primary_text().unwrap_or_else(|error| {
                eprintln!("flamewm-terminal: primary selection: {error}");
                None
            }),
            None => None,
        };
        let text = system.unwrap_or_else(|| self.selection_text());
        self.send_paste(text);
    }

    pub(crate) fn send_paste(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(id) = self.focused_id() else { return };
        let bracketed = self
            .pane(id)
            .is_some_and(|pane| pane.session.screen.bracketed_paste);
        // Clamped before sanitizing: a paste larger than the PTY write backlog is
        // delivered truncated instead of being rejected whole, which would also
        // lose the closing marker. The marker bytes count against the same cap.
        let limit = if bracketed {
            PASTE_MAX_BYTES - BRACKETED_PASTE_OVERHEAD
        } else {
            PASTE_MAX_BYTES
        };
        let text = sanitize_paste(clamp_paste(&text, limit));
        if text.is_empty() {
            return;
        }
        // The tracked input line follows only what the child received: a chunk the PTY queue
        // refused (backlog full) must not move it.
        if !self.send_to(id, paste_bytes(&text, bracketed)) {
            return;
        }
        // The first suggestion lookup after a deferred history open needs the store loaded; a paste can be the first
        // thing a window does, so it loads here too. Once loaded, `refresh` syncs at most once a second.
        self.history.refresh();
        if let Some(pane) = self.pane_mut(id) {
            // Pasted text sent to a program that is not the shell at its prompt (a password, a REPL) is never recorded.
            if !super::keyboard::pane_at_prompt(pane) {
                pane.input.taint();
            }
            pane.input.paste(&text);
            pane.view_offset = 0;
        }
    }
}

/// Bytes the PTY write queue accepts in one chunk. Mirrors the private
/// `pty::MAX_WRITE_BACKLOG_BYTES`; duplicated instead of widening the PTY API. Keep both in step.
const PASTE_MAX_BYTES: usize = 1024 * 1024;
/// Bytes the bracketed-paste start (`ESC [ 200 ~`) and end (`ESC [ 201 ~`) markers add to the body.
const BRACKETED_PASTE_OVERHEAD: usize = 12;

/// `text` shortened to at most `limit` bytes on a character boundary.
#[must_use]
fn clamp_paste(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Pasted text without C0/C1 controls (ESC, ^C, ^D, ^Z, BEL, CR, DEL...) that would act as keystrokes or
/// introduce terminal sequences. Only newline (sent as CR) and tab survive.
#[must_use]
pub fn sanitize_paste(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

/// Bytes sent to the child for a paste of text already run through `sanitize_paste` (sanitized once, by the
/// caller that also tracks the line). LF becomes CR, and the text is wrapped in 200/201 markers when bracketed.
#[must_use]
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    debug_assert!(
        !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "paste_bytes needs sanitize_paste output"
    );
    let mut bytes = Vec::with_capacity(text.len() + BRACKETED_PASTE_OVERHEAD);
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    bytes.extend(text.bytes().map(|b| if b == b'\n' { b'\r' } else { b }));
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::{BRACKETED_PASTE_OVERHEAD, PASTE_MAX_BYTES, clamp_paste, paste_bytes};

    #[test]
    fn clamp_paste_keeps_text_under_or_at_the_limit_untouched() {
        assert_eq!(clamp_paste("", 8), "");
        assert_eq!(clamp_paste("hello", 8), "hello");
        assert_eq!(clamp_paste("hello", 5), "hello");
        let exact = "x".repeat(PASTE_MAX_BYTES);
        assert_eq!(clamp_paste(&exact, PASTE_MAX_BYTES), exact);
    }

    #[test]
    fn clamp_paste_truncates_on_a_character_boundary() {
        // The second 'é' starts at byte 3, so limits 2 and 3 must not split it.
        assert_eq!(clamp_paste("aéé", 2), "a");
        assert_eq!(clamp_paste("aéé", 3), "aé");
        assert_eq!(clamp_paste("😀😀", 1), "");
        assert_eq!(clamp_paste("😀😀", 4), "😀");
        assert_eq!(clamp_paste("😀😀", 5), "😀");
        assert_eq!(clamp_paste("😀😀", 0), "");
    }

    #[test]
    fn a_clamped_bracketed_paste_stays_within_the_cap_and_keeps_both_markers() {
        let huge = "x".repeat(PASTE_MAX_BYTES + 4096);
        let clamped = clamp_paste(&huge, PASTE_MAX_BYTES - BRACKETED_PASTE_OVERHEAD);
        let bytes = paste_bytes(clamped, true);
        assert_eq!(bytes.len(), PASTE_MAX_BYTES);
        assert!(bytes.starts_with(b"\x1b[200~"));
        assert!(bytes.ends_with(b"\x1b[201~"));
    }
}

#[cfg(test)]
mod bench_selection;
