//! Find in scrollback: case-insensitive plain-text search over absolute screen lines.
//!
//! The matcher works on one `char` per cell, so a match column is a cell column. Wide-character
//! spacer cells read as NUL and never match. Matches never overlap within a line.

use crate::screen::{Cell, Line, Screen, attr};

/// One hit: absolute line index (scrollback first), starting cell column and length in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub line: usize,
    pub col: usize,
    pub len: usize,
}

/// Cell text of one line: one char per cell, NUL for a wide-character spacer.
#[must_use]
pub fn line_chars(line: &[Cell]) -> Vec<char> {
    line.iter()
        .map(|cell| {
            if cell.attrs & attr::SPACER != 0 {
                '\0'
            } else {
                cell.ch
            }
        })
        .collect()
}

/// Case fold of one char. Single-char folding keeps columns aligned with the cells. `match_case` keeps the char as is.
fn fold(c: char, match_case: bool) -> char {
    if match_case {
        c
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// The fold of one cell: a wide glyph's spacer cell reads as NUL and never matches.
fn fold_cell(cell: &Cell, match_case: bool) -> char {
    let ch = if cell.attrs & attr::SPACER != 0 {
        '\0'
    } else {
        cell.ch
    };
    fold(ch, match_case)
}

/// Most matches one scan keeps. A one-character query over a full scrollback would otherwise build tens of millions of
/// entries on a single refresh (each one is 24 bytes); the find bar works from the first ones.
const MAX_MATCHES: usize = 100_000;

/// Appends the non-overlapping matches of `needle` in one already-folded line, at `line_index`.
fn scan(folded: &[char], needle: &[char], line_index: usize, matches: &mut Vec<Match>) {
    // `find_in` never passes an empty needle, so the first char is always present.
    let Some(&first) = needle.first() else {
        return;
    };
    let len = needle.len();
    let mut col = 0;
    while col + len <= folded.len() && matches.len() < MAX_MATCHES {
        // Jump to the next cell whose char can start a match; candidates end at `folded.len() - len`.
        let Some(offset) = folded[col..=folded.len() - len]
            .iter()
            .position(|&c| c == first)
        else {
            break;
        };
        col += offset;
        if folded[col..col + len] == needle[..] {
            matches.push(Match {
                line: line_index,
                col,
                len,
            });
            col += len;
        } else {
            col += 1;
        }
    }
}

/// Every non-overlapping occurrence of `query` in `lines`, in reading order. Case-insensitive unless `match_case`.
/// An empty query matches nothing.
#[must_use]
pub fn find_in(lines: &[Vec<char>], query: &str, match_case: bool) -> Vec<Match> {
    let needle: Vec<char> = query.chars().map(|c| fold(c, match_case)).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    // One reused folded buffer: scanning many lines does not allocate a folded copy per line.
    let mut folded: Vec<char> = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        if matches.len() >= MAX_MATCHES {
            break;
        }
        folded.clear();
        folded.extend(line.iter().map(|&c| fold(c, match_case)));
        scan(&folded, &needle, line_index, &mut matches);
    }
    matches
}

/// The folded form of `query`, one char per cell. Empty for an empty query, which matches nothing.
fn needle_of(query: &str, match_case: bool) -> Vec<char> {
    query.chars().map(|c| fold(c, match_case)).collect()
}

/// Scans absolute lines `from..` of `screen`, scrollback included, appending matches until the cap. Returns the first
/// line it did not scan, which is `screen.total_lines()` unless the cap stopped it. One decoded line and one folded
/// buffer serve the whole walk, so it allocates no line per entry.
fn scan_screen(
    screen: &Screen,
    needle: &[char],
    match_case: bool,
    from: usize,
    matches: &mut Vec<Match>,
) -> usize {
    let mut line: Line = Vec::new();
    let mut folded: Vec<char> = Vec::new();
    let total = screen.total_lines();
    let mut index = from;
    while index < total && matches.len() < MAX_MATCHES {
        if screen.line_abs_into(index, &mut line) {
            folded.clear();
            folded.extend(line.iter().map(|cell| fold_cell(cell, match_case)));
            scan(&folded, needle, index, matches);
        }
        index += 1;
    }
    index
}

/// What the last scan read and the screen state it read under.
#[derive(Clone, Debug)]
struct ScanCache {
    generation: u64,
    total: usize,
    query: String,
    match_case: bool,
    /// First line the scan did not read: the whole screen unless the match cap stopped it.
    scanned: usize,
    /// Scrollback lines that were final when read: the scrollback length, bounded by `scanned`.
    stable: usize,
    /// Scrollback drops and rewinds, and alt-screen state, when read. A drop renumbers lines; a rewind or an alt switch
    /// can name other lines without one.
    drops: u64,
    rewinds: u64,
    alt: bool,
}

/// Find bar state of one pane. `current` indexes `matches` and is kept in range by `step`.
#[derive(Clone, Debug, Default)]
pub struct Search {
    pub query: String,
    pub matches: Vec<Match>,
    pub current: usize,
    /// Exact-case matching when set; the find bar starts case-insensitive.
    pub match_case: bool,
    cache: Option<ScanCache>,
}

/// Equality covers the visible find state only; the scan cache is an implementation detail.
impl PartialEq for Search {
    fn eq(&self, other: &Self) -> bool {
        self.query == other.query
            && self.matches == other.matches
            && self.current == other.current
            && self.match_case == other.match_case
    }
}

impl Eq for Search {}

impl Search {
    #[must_use]
    pub fn current_match(&self) -> Option<Match> {
        self.matches.get(self.current).copied()
    }

    /// Rescans `screen` only when its content, line count or the query changed since the last scan.
    pub fn refresh(&mut self, screen: &Screen) {
        self.refresh_counting(screen);
    }

    /// `refresh`, returning how many lines the scan read (zero when the cache held). Output that only appends to the
    /// scrollback reads the live rows and the new lines, not the whole scrollback.
    fn refresh_counting(&mut self, screen: &Screen) -> usize {
        let generation = screen.generation();
        let total = screen.total_lines();
        let hit = self.cache.as_ref().is_some_and(|cache| {
            cache.generation == generation
                && cache.total == total
                && cache.query == self.query
                && cache.match_case == self.match_case
        });
        let read = if hit { 0 } else { self.rescan(screen) };
        self.current = self.current.min(self.matches.len().saturating_sub(1));
        read
    }

    /// Scans `screen` again, keeping the matches of scrollback lines that did not move. Lines evicted from the front
    /// shift every survivor down by the drop count; a rewind or an alt-screen switch forgets everything.
    fn rescan(&mut self, screen: &Screen) -> usize {
        let history = screen.scrollback_len();
        let drops = screen.scrollback_drops();
        let rewinds = screen.scrollback_rewinds();
        let alt = screen.alt_active();
        let needle = needle_of(&self.query, self.match_case);
        let mut from = 0;
        match self.cache.as_ref() {
            Some(cache)
                if cache.query == self.query
                    && cache.match_case == self.match_case
                    && cache.rewinds == rewinds
                    && cache.alt == alt
                    && cache.drops <= drops =>
            {
                let shift = usize::try_from(drops - cache.drops).unwrap_or(usize::MAX);
                let stable = cache.stable;
                self.matches.retain_mut(|m| {
                    if !(shift..stable).contains(&m.line) {
                        return false;
                    }
                    m.line -= shift;
                    true
                });
                from = stable.saturating_sub(shift).min(history);
            }
            _ => self.matches.clear(),
        }
        let scanned = scan_screen(screen, &needle, self.match_case, from, &mut self.matches);
        self.cache = Some(ScanCache {
            generation: screen.generation(),
            total: screen.total_lines(),
            query: self.query.clone(),
            match_case: self.match_case,
            scanned,
            stable: history.min(scanned),
            drops,
            rewinds,
            alt,
        });
        scanned - from
    }
}

/// Scroll offset that puts absolute `line` near the middle of the view. Zero is the live bottom.
#[must_use]
pub fn view_for_line(screen: &Screen, line: usize) -> usize {
    let bottom = screen.total_lines().saturating_sub(screen.rows());
    let top = line.saturating_sub(screen.rows() / 2).min(bottom);
    (bottom - top).min(screen.scrollback_len())
}

/// Index of the next (or previous) match, wrapping at both ends. `None` when there are no matches.
#[must_use]
pub fn step(count: usize, current: usize, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let current = current.min(count - 1);
    Some(if forward {
        (current + 1) % count
    } else {
        (current + count - 1) % count
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn finds_case_insensitive_matches_in_reading_order() {
        let lines = vec![
            chars("Hello World"),
            chars("no hit here"),
            chars("WORLD of worlds"),
        ];
        let found = find_in(&lines, "world", false);
        assert_eq!(
            found,
            vec![
                Match {
                    line: 0,
                    col: 6,
                    len: 5
                },
                Match {
                    line: 2,
                    col: 0,
                    len: 5
                },
                Match {
                    line: 2,
                    col: 9,
                    len: 5
                },
            ]
        );
    }

    #[test]
    fn matches_do_not_overlap_within_a_line() {
        let lines = vec![chars("aaaa")];
        let found = find_in(&lines, "aa", false);
        assert_eq!(found.iter().map(|m| m.col).collect::<Vec<_>>(), vec![0, 2]);
    }

    #[test]
    fn empty_query_and_missing_text_match_nothing() {
        let lines = vec![chars("abc")];
        assert_eq!(find_in(&lines, "", false).len(), 0);
        assert_eq!(find_in(&lines, "zz", false).len(), 0);
        assert_eq!(find_in(&lines, "abcd", false).len(), 0);
    }

    #[test]
    fn non_ascii_folds_by_char() {
        let lines = vec![chars("Ünïcode ÉCOLE")];
        let found = find_in(&lines, "école", false);
        assert_eq!(
            found,
            vec![Match {
                line: 0,
                col: 8,
                len: 5
            }]
        );
    }

    #[test]
    fn match_case_mode_only_matches_exact_case() {
        let lines = vec![chars("Hello hello HELLO")];
        let insensitive = find_in(&lines, "hello", false);
        assert_eq!(
            insensitive.iter().map(|m| m.col).collect::<Vec<_>>(),
            vec![0, 6, 12]
        );
        let exact = find_in(&lines, "hello", true);
        assert_eq!(exact.iter().map(|m| m.col).collect::<Vec<_>>(), vec![6]);
        assert_eq!(find_in(&lines, "Hello", true)[0].col, 0);
        assert_eq!(find_in(&lines, "HeLLo", true).len(), 0);
    }

    #[test]
    fn wide_spacer_cells_never_match_the_query() {
        let line = vec![
            Cell {
                ch: '漢',
                fg: crate::screen::Color::Default,
                bg: crate::screen::Color::Default,
                attrs: attr::WIDE,
                mark: 0,
            },
            Cell {
                ch: ' ',
                fg: crate::screen::Color::Default,
                bg: crate::screen::Color::Default,
                attrs: attr::SPACER,
                mark: 0,
            },
        ];
        assert_eq!(line_chars(&line), vec!['漢', '\0']);
        assert_eq!(find_in(&[line_chars(&line)], " ", false).len(), 0);
    }

    #[test]
    fn step_wraps_both_ways_and_handles_no_matches() {
        assert_eq!(step(0, 0, true), None);
        assert_eq!(step(3, 2, true), Some(0));
        assert_eq!(step(3, 0, false), Some(2));
        assert_eq!(step(3, 0, true), Some(1));
        assert_eq!(step(1, 0, false), Some(0));
    }

    #[test]
    fn match_count_is_capped_for_a_one_character_query() {
        let lines: Vec<Vec<char>> = (0..MAX_MATCHES + 500).map(|_| vec!['a', 'a']).collect();
        let found = find_in(&lines, "a", false);
        assert_eq!(found.len(), MAX_MATCHES);
    }

    #[test]
    fn view_offset_brings_a_scrollback_line_into_view() {
        let mut screen = Screen::new(8, 2, 10);
        Parser::new().advance(b"one\r\ntwo\r\nthree\r\nfour", &mut screen);
        assert_eq!(
            view_for_line(&screen, screen.total_lines() - 1),
            0,
            "live line stays at bottom"
        );
        let offset = view_for_line(&screen, 0);
        assert!(offset > 0 && offset <= screen.scrollback_len());
        let top = screen.total_lines() - (screen.rows() + offset);
        assert!(
            (top..top + screen.rows()).contains(&0),
            "line 0 inside view"
        );
    }

    #[test]
    fn search_state_reports_the_current_match() {
        let mut state = Search {
            query: "x".into(),
            matches: vec![Match {
                line: 1,
                col: 0,
                len: 1,
            }],
            current: 0,
            match_case: false,
            cache: None,
        };
        assert_eq!(
            state.current_match(),
            Some(Match {
                line: 1,
                col: 0,
                len: 1
            })
        );
        state.matches.clear();
        assert_eq!(state.current_match(), None);
    }

    /// Every match of `query` over the whole screen, from a fresh scan.
    fn full_scan(screen: &Screen, query: &str) -> Vec<Match> {
        let mut matches = Vec::new();
        scan_screen(screen, &needle_of(query, false), false, 0, &mut matches);
        matches
    }

    #[test]
    fn finds_text_in_scrollback_and_live_grid() {
        // Two rows of width 8 with 10 lines of scrollback: the first line scrolls into history.
        let mut screen = Screen::new(8, 2, 10);
        Parser::new().advance(b"needle1\r\nmid\r\nneedle2", &mut screen);
        let found = full_scan(&screen, "NEEDLE");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].line, 0, "first hit is in scrollback");
        assert!(
            found[1].line >= screen.scrollback_len(),
            "second hit is on the live grid"
        );
    }

    #[test]
    fn appended_output_rereads_only_the_live_rows_and_the_new_lines() {
        let mut screen = Screen::new(10, 3, 1000);
        let mut parser = Parser::new();
        for i in 0..200 {
            parser.advance(format!("line {i}\r\n").as_bytes(), &mut screen);
        }
        let mut search = Search {
            query: "line".into(),
            ..Search::default()
        };
        assert_eq!(
            search.refresh_counting(&screen),
            screen.total_lines(),
            "the first scan reads everything"
        );
        assert_eq!(search.matches, full_scan(&screen, "line"));
        assert_eq!(
            search.refresh_counting(&screen),
            0,
            "a frame with no change reads nothing"
        );
        // Each new line scrolls one line into history: the scan reads that line and the live rows only.
        for i in 200..230 {
            parser.advance(format!("line {i}\r\n").as_bytes(), &mut screen);
            assert_eq!(search.refresh_counting(&screen), screen.rows() + 1);
            assert_eq!(search.matches, full_scan(&screen, "line"));
        }
    }

    #[test]
    fn eviction_shifts_surviving_matches_and_a_clear_rescans_everything() {
        let mut screen = Screen::new(10, 3, 40);
        let mut parser = Parser::new();
        for i in 0..100 {
            parser.advance(format!("line {i}\r\n").as_bytes(), &mut screen);
        }
        let mut search = Search {
            query: "line".into(),
            ..Search::default()
        };
        search.refresh(&screen);
        // The scrollback is full, so each new line evicts one: the scan reads the live rows and the line it moves.
        for i in 100..130 {
            parser.advance(format!("line {i}\r\n").as_bytes(), &mut screen);
            assert_eq!(search.refresh_counting(&screen), screen.rows() + 1);
            assert_eq!(search.matches, full_scan(&screen, "line"));
        }
        screen.clear_scrollback();
        assert_eq!(search.refresh_counting(&screen), screen.total_lines());
        assert_eq!(search.matches, full_scan(&screen, "line"));
    }
}
