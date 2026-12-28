//! Query parsing, matching and ranking over the file index. Pure: no I/O and no clock reads, so every
//! rule is covered by unit tests.
//!
//! Syntax: free words are name/path terms that must all match. `type:ext` keeps files with that
//! extension; `in:folder` keeps paths under that folder (`~` expands to the home folder).

use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::ops::ControlFlow;

use crate::index::{Entry, Index};

/// Matches kept for display. The total count is still reported.
pub const DISPLAY_LIMIT: usize = 200;
/// Positions scored between two polls of the cancellation check in a ranking pass. A poll is an
/// atomic read; at this stride it costs far less than the scoring it guards.
const CANCEL_STRIDE: usize = 1024;
/// Fuzzy (subsequence) matching needs at least this many characters, or it matches almost anything.
const FUZZY_MIN_CHARS: usize = 3;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Query {
    /// Lowercase terms; each one must match the file name or the path.
    pub terms: Vec<String>,
    /// Lowercase extensions from `type:` filters, without the dot.
    pub types: Vec<String>,
    /// Folder from an `in:` filter, with `~` expanded.
    pub scope: Option<String>,
    /// Lowercase copy of `scope`, so the `in:` check compares against [`Entry::lower`] without
    /// lowercasing the scope for every entry.
    scope_lower: Option<String>,
}

/// Strips an ASCII filter keyword such as `in:` from the front of `token`, ignoring its case.
/// Only the keyword is compared; the rest of the token keeps its case because indexed paths do.
fn strip_keyword<'a>(token: &'a str, keyword: &str) -> Option<&'a str> {
    let head = token.get(..keyword.len())?;
    head.eq_ignore_ascii_case(keyword)
        .then(|| &token[keyword.len()..])
}

impl Query {
    #[must_use]
    pub fn parse(input: &str, home: &str) -> Self {
        let mut query = Self::default();
        for token in input.split_whitespace() {
            if let Some(ext) = strip_keyword(token, "type:") {
                let ext = ext.trim_start_matches('.').to_lowercase();
                if !ext.is_empty() {
                    query.types.push(ext);
                }
            } else if let Some(folder) = strip_keyword(token, "in:") {
                let folder = match folder.strip_prefix('~') {
                    Some(rest) if home == "/" => format!("/{}", rest.trim_start_matches('/')),
                    Some(rest) => format!("{}{rest}", home.trim_end_matches('/')),
                    None => folder.to_owned(),
                };
                // A bare `in:` names no folder and is dropped, like a bare `type:`.
                let folder =
                    if !folder.is_empty() && folder.chars().all(|character| character == '/') {
                        "/".to_owned()
                    } else {
                        folder.trim_end_matches('/').to_owned()
                    };
                if !folder.is_empty() {
                    query.scope_lower = Some(folder.to_lowercase());
                    query.scope = Some(folder);
                }
            } else {
                let term = token.to_lowercase();
                if !term.is_empty() {
                    query.terms.push(term);
                }
            }
        }
        query
    }

    /// True when the query has no terms and no filters, which shows the recent-files view.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.types.is_empty() && self.scope.is_none()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Hits {
    /// Total matches before the display limit.
    pub total: usize,
    /// Index positions in rank order, at most [`DISPLAY_LIMIT`].
    pub indices: Vec<usize>,
}

/// Score of one term against a lowercase path, or `None` when it does not match.
#[must_use]
pub fn term_score(lower: &str, name_at: usize, term: &str) -> Option<i64> {
    let name = lower.get(name_at..)?;
    if name == term {
        return Some(1000);
    }
    if name.starts_with(term) {
        let extra = (name.len() - term.len()).min(200);
        return Some(800 - i64::try_from(extra).unwrap_or(200));
    }
    if let Some(pos) = name.find(term) {
        return Some(600 - i64::try_from(pos.min(200)).unwrap_or(200));
    }
    if lower.contains(term) {
        return Some(300);
    }
    // `len()` bounds the char count from above, so the byte test rejects short terms without
    // walking them on every entry; the char count stays the exact rule.
    if term.len() >= FUZZY_MIN_CHARS
        && term.chars().count() >= FUZZY_MIN_CHARS
        && let Some(gap) = subsequence_gap(name, term)
    {
        return Some(100 - i64::try_from(gap.min(90)).unwrap_or(90));
    }
    None
}

/// Number of characters skipped inside `haystack` while matching `needle` as a subsequence.
///
/// The fuzzy path runs for every entry that misses the substring tests, so it is the hot part of a
/// keystroke over the whole index. Plain ASCII names and terms are compared byte by byte, which
/// skips UTF-8 decoding; other text keeps the character walk so the match stays exact.
fn subsequence_gap(haystack: &str, needle: &str) -> Option<usize> {
    if haystack.is_ascii() && needle.is_ascii() {
        return ascii_subsequence_gap(haystack.as_bytes(), needle.as_bytes());
    }
    let mut wanted = needle.chars().peekable();
    let mut skipped = 0;
    let mut matched = 0;
    for ch in haystack.chars() {
        match wanted.peek() {
            Some(&next) if next == ch => {
                wanted.next();
                matched += 1;
            }
            Some(_) => skipped += 1,
            None => break,
        }
    }
    (wanted.peek().is_none() && matched > 0).then_some(skipped)
}

/// Same walk as [`subsequence_gap`] for ASCII bytes: one byte is one character.
fn ascii_subsequence_gap(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let mut at = 0;
    let mut matched = 0;
    let mut skipped = 0;
    for &byte in haystack {
        match needle.get(at) {
            Some(&next) if next == byte => {
                at += 1;
                matched += 1;
            }
            Some(_) => skipped += 1,
            None => break,
        }
    }
    (at == needle.len() && matched > 0).then_some(skipped)
}

fn recency_bonus(modified: i64, now: i64) -> i64 {
    let age = now.saturating_sub(modified);
    if age < 86_400 {
        40
    } else if age < 7 * 86_400 {
        20
    } else {
        0
    }
}

/// Whether the lowercase basename `name` ends with the `.`-separated suffix `ext`, which may hold
/// several extensions (`tar.gz`). The dot must follow a non-empty stem, so `.gz` has no extension.
fn name_has_extension(name: &str, ext: &str) -> bool {
    name.len() > ext.len() + 1
        && name.ends_with(ext)
        && name.as_bytes()[name.len() - ext.len() - 1] == b'.'
}

fn passes_filters(entry: &Entry, query: &Query) -> bool {
    if !query.types.is_empty() {
        if entry.is_dir {
            return false;
        }
        let name = &entry.lower[entry.name_at..];
        if !query
            .types
            .iter()
            .any(|wanted| name_has_extension(name, wanted))
        {
            return false;
        }
    }
    if let Some(scope) = &query.scope_lower {
        let inside = if scope == "/" {
            entry.lower.starts_with('/')
        } else {
            entry.lower.starts_with(scope.as_str())
                && entry.lower.as_bytes().get(scope.len()) == Some(&b'/')
        };
        if !inside {
            return false;
        }
    }
    true
}

/// Scores one entry, or `None` when any term or filter excludes it.
#[must_use]
pub fn score(entry: &Entry, query: &Query, now: i64) -> Option<i64> {
    if !passes_filters(entry, query) {
        return None;
    }
    let mut total = 0;
    for term in &query.terms {
        total += term_score(&entry.lower, entry.name_at, term)?;
    }
    let depth = i64::from(entry.depth.min(40));
    Some(total + recency_bonus(entry.modified, now) - depth)
}

/// One ranked match. Orders best-first by score, then by path, so a bounded heap can drop the
/// worst match without collecting and sorting every candidate first.
#[derive(PartialEq, Eq)]
struct Candidate<'a> {
    score: i64,
    path: &'a str,
    index: usize,
}

impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| other.path.cmp(self.path))
    }
}

impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Result of a ranking pass: the displayed hits, and every matching index so the next keystroke can
/// narrow its scan to them instead of rescoring the whole index.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub hits: Hits,
    /// All matching index positions, unordered. Empty for the recent-files view.
    pub matches: Vec<usize>,
}

fn term_extends(term: &str, next_term: &str) -> bool {
    next_term.starts_with(term)
        // One- and two-character terms do not use fuzzy matching. Extending one to fuzzy
        // length can add filename matches absent from the old pool.
        && (term.chars().count() >= FUZZY_MIN_CHARS || next_term.chars().count() < FUZZY_MIN_CHARS)
}

/// True when each term of `prev` has a distinct prefix extension in `next`. Matching is
/// order-insensitive (terms are an AND over a sum, so their order cannot affect the match
/// set) and bipartite, because a greedy pass could give a term the only extension a later
/// term needs. Terms are typed words, so the small augmenting-path search is cheap.
fn terms_narrow(prev: &[String], next: &[String]) -> bool {
    fn augment(
        term: usize,
        prev: &[String],
        next: &[String],
        seen: &mut [bool],
        matched_to: &mut [usize],
    ) -> bool {
        for (candidate, next_term) in next.iter().enumerate() {
            if seen[candidate] || !term_extends(&prev[term], next_term) {
                continue;
            }
            seen[candidate] = true;
            if matched_to[candidate] == usize::MAX
                || augment(matched_to[candidate], prev, next, seen, matched_to)
            {
                matched_to[candidate] = term;
                return true;
            }
        }
        false
    }

    if prev.len() > next.len() {
        return false;
    }
    let mut matched_to = vec![usize::MAX; next.len()];
    (0..prev.len()).all(|term| {
        let mut seen = vec![false; next.len()];
        augment(term, prev, next, &mut seen, &mut matched_to)
    })
}

/// True when every file matching `next` must also match `prev`, so `prev`'s match set is a valid
/// candidate pool for `next`. Holds when the filters are identical and every term of `prev` is
/// still a term of `next` (AND semantics). An empty `prev` is never a pool: its view is not a match set.
#[must_use]
pub fn narrows(prev: &Query, next: &Query) -> bool {
    !prev.is_empty()
        // Type filters match by set membership, so order and duplicates do not change the pool.
        && prev.types.iter().all(|t| next.types.contains(t))
        && next.types.iter().all(|t| prev.types.contains(t))
        && prev.scope == next.scope
        && terms_narrow(&prev.terms, &next.terms)
}

/// Ranks the index for `query`. An empty query returns the recent-files view. Hits-only callers
/// skip the matches vector, which only narrows a later query.
#[must_use]
// Test-only: the window ranks through `rank_pool`, so no build outside `cfg(test)` needs this.
#[cfg(test)]
pub fn rank(index: &Index, query: &Query, now: i64) -> Hits {
    rank_impl::<false>(index, query, now, None, &|| false)
        .map_or_else(Hits::default, |ranked| ranked.hits)
}

/// Ranks `query`, scanning only `pool` when given. The pool must be a superset of the true matches
/// (see [`narrows`]), must come from the same index revision, and must not repeat a position: every
/// pool is an earlier `matches` vector, which records each position at most once. `now` only orders
/// the matches (the recency bonus), never decides whether one matches, so a pool stays valid across
/// seconds. `None` scans the whole index.
///
/// `cancelled` is polled every 1024 positions (`CANCEL_STRIDE`). Once it returns true the scan stops and
/// `None` comes back, so a superseded query never finishes its scan of a large index.
pub fn rank_pool(
    index: &Index,
    query: &Query,
    now: i64,
    pool: Option<&[usize]>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Ranked> {
    rank_impl::<true>(index, query, now, pool, cancelled)
}

/// Shared scan behind `rank` (tests) and [`rank_pool`]. `COLLECT_MATCHES` is a const parameter, so the
/// hits-only instantiation compiles the matches vector, its capacity and its pushes out entirely.
fn rank_impl<const COLLECT_MATCHES: bool>(
    index: &Index,
    query: &Query,
    now: i64,
    pool: Option<&[usize]>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Ranked> {
    if query.is_empty() {
        // Recently used documents lead, then the newest files that are not already listed. A set
        // replaces the per-item `contains` scan, which was quadratic in the recent list.
        let mut seen = std::collections::HashSet::with_capacity(index.docs.len());
        let mut indices = Vec::with_capacity(index.docs.len() + index.recent.len());
        indices.extend(
            index
                .docs
                .iter()
                .copied()
                .filter(|&pos| pos < index.entries.len() && seen.insert(pos)),
        );
        indices.extend(
            index
                .recent
                .iter()
                .copied()
                .filter(|&pos| pos < index.entries.len() && seen.insert(pos)),
        );
        return Some(Ranked {
            hits: Hits {
                total: indices.len(),
                indices: indices.into_iter().take(DISPLAY_LIMIT).collect(),
            },
            matches: Vec::new(),
        });
    }
    // Keep only the display limit in a min-heap, so a query over the whole index allocates a few
    // kilobytes instead of one tuple per entry, and sorts the kept matches only.
    let mut best: BinaryHeap<Reverse<Candidate<'_>>> = BinaryHeap::with_capacity(DISPLAY_LIMIT + 1);
    let mut matches = if COLLECT_MATCHES {
        Vec::with_capacity(pool.map_or(0, <[usize]>::len))
    } else {
        Vec::new()
    };
    // Hits-only runs cannot read the count off `matches`, so they count here. The const branch
    // removes both this counter and the push from the other instantiation.
    let mut hits_only_total = 0usize;
    let mut visited = 0usize;
    let mut visit = |pos: usize| -> ControlFlow<()> {
        visited += 1;
        if visited.is_multiple_of(CANCEL_STRIDE) && cancelled() {
            return ControlFlow::Break(());
        }
        let Some(entry) = index.entries.get(pos) else {
            return ControlFlow::Continue(());
        };
        let Some(value) = score(entry, query, now) else {
            return ControlFlow::Continue(());
        };
        if COLLECT_MATCHES {
            matches.push(pos);
        } else {
            hits_only_total += 1;
        }
        let candidate = Candidate {
            score: value,
            path: &entry.path,
            index: pos,
        };
        if best.len() < DISPLAY_LIMIT {
            best.push(Reverse(candidate));
        } else if best.peek().is_some_and(|Reverse(worst)| candidate > *worst) {
            best.pop();
            best.push(Reverse(candidate));
        }
        ControlFlow::Continue(())
    };
    let finished = match pool {
        Some(pool) => {
            // `visit` pushes a position at most once and every pool is an earlier `matches`
            // vector (see `state::Finder::accept_ranked`), so entries are unique by induction from
            // the full scan. The set that used to enforce this hashed the whole pool on every
            // keystroke.
            debug_assert!(
                {
                    let mut unique = std::collections::HashSet::with_capacity(pool.len());
                    pool.iter().all(|pos| unique.insert(*pos))
                },
                "pool repeats a position"
            );
            pool.iter().copied().try_for_each(&mut visit).is_continue()
        }
        None => (0..index.entries.len())
            .try_for_each(&mut visit)
            .is_continue(),
    };
    if !finished {
        return None;
    }
    let total = if COLLECT_MATCHES {
        matches.len()
    } else {
        hits_only_total
    };
    let mut scored: Vec<Candidate<'_>> = best.into_iter().map(|Reverse(item)| item).collect();
    scored.sort_unstable_by(|a, b| b.cmp(a));
    Some(Ranked {
        hits: Hits {
            total,
            indices: scored.into_iter().map(|item| item.index).collect(),
        },
        matches,
    })
}

/// One borrowed piece of a name: either plain text or a highlighted term occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub text: &'a str,
    pub hit: bool,
}

impl<'a> Segment<'a> {
    /// Empty slot used to initialise a fixed array of pieces.
    pub const EMPTY: Self = Self {
        text: "",
        hit: false,
    };

    #[must_use]
    pub const fn plain(text: &'a str) -> Self {
        Self { text, hit: false }
    }
}

/// Finds byte ranges of every term occurrence in `name`, sorted and merged into `ranges`.
/// `lower` and `ranges` are caller-owned and cleared, so a repaint reuses the same allocations.
pub fn highlight_ranges_into(
    name: &str,
    terms: &[String],
    lower: &mut String,
    ranges: &mut Vec<(usize, usize)>,
) {
    ranges.clear();
    lower.clear();
    // ASCII names fold byte by byte into the reusable buffer, with no temporary String; other
    // names keep the exact `to_lowercase` rule, including its length change.
    if name.is_ascii() {
        lower.extend(
            name.bytes()
                .map(|byte| char::from(byte).to_ascii_lowercase()),
        );
    } else {
        for character in name.chars() {
            let mut mapped = character.to_lowercase();
            let Some(mapped_character) = mapped.next() else {
                lower.clear();
                return;
            };
            if mapped.next().is_some() || mapped_character.len_utf8() != character.len_utf8() {
                lower.clear();
                return;
            }
            lower.push(mapped_character);
        }
    }
    if lower.len() != name.len() {
        return;
    }
    for term in terms.iter().filter(|term| !term.is_empty()) {
        let mut from = 0;
        while let Some(found) = lower.get(from..).and_then(|rest| rest.find(term.as_str())) {
            let start = from + found;
            let end = start + term.len();
            ranges.push((start, end));
            from = end;
        }
    }
    ranges.sort_unstable();
    let mut kept = 0;
    for at in 0..ranges.len() {
        let (start, end) = ranges[at];
        if kept > 0 && start <= ranges[kept - 1].1 {
            ranges[kept - 1].1 = ranges[kept - 1].1.max(end);
        } else {
            ranges[kept] = (start, end);
            kept += 1;
        }
    }
    ranges.truncate(kept);
}

/// Writes at most `max` borrowed pieces into `out`. Pieces past `max` are folded into the last
/// slot, with their texts concatenated in `tail` and the highlight flag cleared, as folding did for
/// owned pieces. Returns the number of slots used.
pub fn segments_into<'a>(
    name: &'a str,
    terms: &[String],
    out: &mut [Segment<'a>],
    lower: &mut String,
    ranges: &mut Vec<(usize, usize)>,
    tail: &'a mut String,
    max: usize,
) -> usize {
    let max = max.min(out.len());
    if max == 0 {
        return 0;
    }
    // The tail buffer is shared by every row of the paint: start from empty each time.
    tail.clear();
    let mut at = 0;
    let mut count = 0;
    let mut folded = false;
    highlight_ranges_into(name, terms, lower, ranges);
    for &(start, end) in &*ranges {
        if start > at {
            push_piece(
                out,
                &name[at..start],
                false,
                max,
                &mut count,
                tail,
                &mut folded,
            );
        }
        push_piece(
            out,
            &name[start..end],
            true,
            max,
            &mut count,
            tail,
            &mut folded,
        );
        at = end;
    }
    if at < name.len() {
        push_piece(out, &name[at..], false, max, &mut count, tail, &mut folded);
    }
    if folded {
        out[max - 1].text = tail.as_str();
        out[max - 1].hit = false;
    }
    count
}

/// Adds one piece, folding it into `tail` once every slot is already filled.
fn push_piece<'a>(
    out: &mut [Segment<'a>],
    text: &'a str,
    hit: bool,
    max: usize,
    count: &mut usize,
    tail: &mut String,
    folded: &mut bool,
) {
    if *count < max {
        out[*count] = Segment { text, hit };
        *count += 1;
    } else {
        if !*folded {
            tail.push_str(out[max - 1].text);
            *folded = true;
        }
        tail.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000_000;
    const SEGMENT_SLOTS_FOR_TEST: usize = 8;

    fn entry(path: &str, is_dir: bool, modified: i64) -> Entry {
        Entry::new(path.to_owned(), is_dir, 1, modified)
    }

    fn index(entries: Vec<Entry>) -> Index {
        Index::new(entries, false)
    }

    // Verbatim copies of the owned, allocating implementation that the borrowed one replaced.
    fn reference_ranges(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
        let lower = name.to_lowercase();
        if lower.len() != name.len() {
            return Vec::new();
        }
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for term in terms.iter().filter(|term| !term.is_empty()) {
            let mut from = 0;
            while let Some(found) = lower.get(from..).and_then(|rest| rest.find(term.as_str())) {
                let start = from + found;
                let end = start + term.len();
                ranges.push((start, end));
                from = end;
            }
        }
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in ranges {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        merged
    }

    fn reference_segments(name: &str, terms: &[String]) -> Vec<(String, bool)> {
        let mut pieces = Vec::new();
        let mut at = 0;
        for (start, end) in reference_ranges(name, terms) {
            if start > at {
                pieces.push((name[at..start].to_owned(), false));
            }
            pieces.push((name[start..end].to_owned(), true));
            at = end;
        }
        if at < name.len() {
            pieces.push((name[at..].to_owned(), false));
        }
        pieces
    }

    fn reference_fold(mut pieces: Vec<(String, bool)>, max: usize) -> Vec<(String, bool)> {
        if pieces.len() <= max {
            return pieces;
        }
        let tail: String = pieces
            .split_off(max - 1)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        pieces.push((tail, false));
        pieces
    }

    fn borrowed_pieces(
        name: &str,
        terms: &[&str],
        max: usize,
    ) -> (Vec<(String, bool)>, usize, usize) {
        let terms: Vec<String> = terms.iter().map(|term| (*term).to_owned()).collect();
        let expected = reference_fold(reference_segments(name, &terms), max);
        let mut lower = String::new();
        let mut ranges = Vec::new();
        let mut tail = String::new();
        let mut slots = [Segment::EMPTY; 16];
        let count = segments_into(
            name,
            &terms,
            &mut slots,
            &mut lower,
            &mut ranges,
            &mut tail,
            max,
        );
        let actual: Vec<(String, bool)> = slots[..count]
            .iter()
            .map(|piece| (piece.text.to_owned(), piece.hit))
            .collect();
        assert_eq!(actual, expected, "name {name:?}, terms {terms:?}");
        (actual, count, tail.capacity())
    }

    #[test]
    fn parse_splits_filters_from_terms() {
        let query = Query::parse("Invoice type:.PDF in:~/Work/ 2024", "/home/u");
        assert_eq!(query.terms, ["invoice", "2024"]);
        assert_eq!(query.types, ["pdf"]);
        assert_eq!(query.scope.as_deref(), Some("/home/u/Work"));
        assert!(Query::parse("   ", "/h").is_empty());
    }

    #[test]
    fn filter_keywords_ignore_case_and_keep_folder_case() {
        let upper = Query::parse("IN:~/Work/ 2024", "/home/u");
        assert_eq!(upper.terms, ["2024"]);
        assert_eq!(upper.scope.as_deref(), Some("/home/u/Work"));
        assert_eq!(upper, Query::parse("in:~/Work/ 2024", "/home/u"));
        assert_eq!(Query::parse("Type:PDF", "/h").types, ["pdf"]);
        assert_eq!(
            Query::parse("In:/Mixed/Case", "/h").scope.as_deref(),
            Some("/Mixed/Case")
        );
        // A multi-byte character across the keyword boundary must neither panic nor match.
        assert_eq!(Query::parse("ééx", "/h").terms, ["ééx"]);
    }

    #[test]
    fn exact_name_outranks_prefix_then_substring() {
        let idx = index(vec![
            entry("/h/a/notes-old.txt", false, 0),
            entry("/h/a/notes.txt", false, 0),
            entry("/h/a/my-notes", false, 0),
        ]);
        let hits = rank(&idx, &Query::parse("notes", "/h"), NOW);
        let names: Vec<&str> = hits
            .indices
            .iter()
            .map(|&i| idx.entries[i].name())
            .collect();
        assert_eq!(names, ["notes.txt", "notes-old.txt", "my-notes"]);
    }

    #[test]
    fn every_term_must_match() {
        let idx = index(vec![
            entry("/h/report-2024.pdf", false, 0),
            entry("/h/report-2023.pdf", false, 0),
        ]);
        let hits = rank(&idx, &Query::parse("report 2024", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].name(), "report-2024.pdf");
    }

    #[test]
    fn narrowed_pool_matches_full_scan_for_every_typed_prefix() {
        let idx = index(vec![
            entry("/h/projects/report-2024.pdf", false, NOW),
            entry("/h/projects/report-2023.pdf", false, NOW - 9_000_000),
            entry("/h/notes/report draft.txt", false, NOW),
            entry("/h/notes/quarterly-budget.xlsx", false, 0),
            entry("/h/projects", true, NOW),
            entry("/h/projects/x/readme.md", false, NOW),
        ]);
        // Each step appends a term, the way typing does: the pool from the previous step must
        // give exactly the result a full scan gives.
        let steps = [
            "r",
            "re",
            "report",
            "report 2024",
            "report 2024 pdf",
            "report 202",
        ];
        let mut prev: Option<(Query, Vec<usize>)> = None;
        for text in steps {
            let query = Query::parse(text, "/h");
            let full = ranked(&idx, &query, NOW, None);
            let pool = prev
                .as_ref()
                .filter(|(old, _)| narrows(old, &query))
                .map(|(_, matches)| matches.as_slice());
            let narrowed = ranked(&idx, &query, NOW, pool);
            assert_eq!(narrowed.hits, full.hits, "query {text:?}");
            let mut a = narrowed.matches.clone();
            let mut b = full.matches.clone();
            a.sort_unstable();
            b.sort_unstable();
            assert_eq!(a, b, "matches for {text:?}");
            prev = Some((query, full.matches));
        }
    }

    #[test]
    fn narrows_only_when_filters_match_and_terms_are_kept() {
        let base = Query::parse("report", "/h");
        assert!(narrows(&base, &Query::parse("report 2024", "/h")));
        assert!(narrows(&base, &Query::parse("reports", "/h")));
        // Not a narrowing: "re" matches by substring while "rep" is long enough for fuzzy
        // subsequence matching, which can add hits (see `term_extends`). A false here only
        // costs a full rescan, so it is the safe answer.
        assert!(!narrows(
            &Query::parse("re", "/h"),
            &Query::parse("rep", "/h")
        ));
        assert!(!narrows(
            &Query::parse("ab", "/h"),
            &Query::parse("abc", "/h")
        ));
        assert!(!narrows(
            &Query::parse("a b", "/h"),
            &Query::parse("ab", "/h")
        ));
        assert!(!narrows(&base, &Query::parse("other 2024", "/h")));
        assert!(!narrows(&base, &Query::parse("report type:pdf", "/h")));
        assert!(!narrows(&Query::parse("", "/h"), &base));
    }

    #[test]
    fn recent_view_lists_docs_first_without_duplicates() {
        let mut idx = index(vec![
            entry("/h/a.txt", false, 0),
            entry("/h/b.txt", false, 0),
            entry("/h/c.txt", false, 0),
        ]);
        idx.docs = vec![2];
        idx.recent = vec![0, 2, 1, 0];
        let hits = rank(&idx, &Query::default(), NOW);
        assert_eq!(hits.indices, [2, 0, 1]);
        assert_eq!(hits.total, 3);
    }

    #[test]
    fn path_terms_match_folder_names() {
        let idx = index(vec![entry("/h/projects/x/readme.md", false, 0)]);
        let hits = rank(&idx, &Query::parse("projects", "/h"), NOW);
        assert_eq!(hits.total, 1);
    }

    #[test]
    fn fuzzy_subsequence_needs_three_characters() {
        let idx = index(vec![entry("/h/quarterly-budget.xlsx", false, 0)]);
        assert_eq!(rank(&idx, &Query::parse("qbud", "/h"), NOW).total, 1);
        assert_eq!(rank(&idx, &Query::parse("qz", "/h"), NOW).total, 0);
    }

    #[test]
    fn type_filter_keeps_files_with_that_extension_only() {
        let idx = index(vec![
            entry("/h/a.pdf", false, 0),
            entry("/h/a.txt", false, 0),
            entry("/h/pdf", true, 0),
        ]);
        let hits = rank(&idx, &Query::parse("type:pdf", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].name(), "a.pdf");
    }

    #[test]
    fn type_filter_matches_compound_extensions_at_a_dot_boundary() {
        let idx = index(vec![
            entry("/h/backup.tar.gz", false, 0),
            entry("/h/.gz", false, 0),
            entry("/h/dir.tar.gz", true, 0),
        ]);
        let hits = rank(&idx, &Query::parse("type:tar.gz", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].name(), "backup.tar.gz");
        let hits = rank(&idx, &Query::parse("type:.TAR.GZ", "/h"), NOW);
        assert_eq!(hits.total, 1);
        let hits = rank(&idx, &Query::parse("type:gz", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].name(), "backup.tar.gz");
        let hits = rank(&idx, &Query::parse("type:tar", "/h"), NOW);
        assert_eq!(hits.total, 0);
    }

    #[test]
    fn typed_backslash_matches_a_name_that_holds_one() {
        // Stored text escapes a backslash as `\x5c`; matching runs on the readable name `a\b.txt`.
        let idx = index(vec![
            entry("/h/a\\x5cb.txt", false, 0),
            entry("/h/plain.txt", false, 0),
        ]);
        let hits = rank(&idx, &Query::parse("a\\b", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].path.as_ref(), "/h/a\\x5cb.txt");
        assert_eq!(rank(&idx, &Query::parse("\\b.txt", "/h"), NOW).total, 1);
    }

    #[test]
    fn scope_filter_keeps_only_paths_inside_the_folder() {
        let idx = index(vec![
            entry("/h/work/a.txt", false, 0),
            entry("/h/workshop/b.txt", false, 0),
        ]);
        let hits = rank(&idx, &Query::parse("in:/h/work a", "/h"), NOW);
        assert_eq!(hits.total, 1);
        assert_eq!(idx.entries[hits.indices[0]].path.as_ref(), "/h/work/a.txt");
    }

    #[test]
    fn recent_recency_breaks_equal_name_scores() {
        let idx = index(vec![
            entry("/h/old/data.csv", false, NOW - 90 * 86_400),
            entry("/h/new/data.csv", false, NOW - 60),
        ]);
        let hits = rank(&idx, &Query::parse("data", "/h"), NOW);
        assert_eq!(
            idx.entries[hits.indices[0]].path.as_ref(),
            "/h/new/data.csv"
        );
    }

    #[test]
    fn empty_query_returns_recent_view() {
        let idx = index(vec![entry("/h/a", false, 5), entry("/h/b", false, 9)]);
        let hits = rank(&idx, &Query::default(), NOW);
        assert_eq!(idx.entries[hits.indices[0]].name(), "b");
    }

    #[test]
    fn recent_documents_lead_the_empty_view_without_repeats() {
        let mut idx = index(vec![
            entry("/h/a", false, 5),
            entry("/h/b", false, 9),
            entry("/h/doc.odt", false, 1),
        ]);
        idx.set_docs(vec![
            "/h/doc.odt".to_owned(),
            "/h/missing.txt".to_owned(),
            "/h/a".to_owned(),
        ]);
        let hits = rank(&idx, &Query::default(), NOW);
        let names: Vec<&str> = hits
            .indices
            .iter()
            .map(|&i| idx.entries[i].name())
            .collect();
        assert_eq!(names, ["doc.odt", "a", "b"]);
        assert_eq!(hits.total, 3);
    }

    #[test]
    fn display_limit_caps_rows_but_not_total() {
        let entries = (0..DISPLAY_LIMIT + 5)
            .map(|i| entry(&format!("/h/file{i}.txt"), false, 0))
            .collect();
        let hits = rank(&index(entries), &Query::parse("file", "/h"), NOW);
        assert_eq!(hits.total, DISPLAY_LIMIT + 5);
        assert_eq!(hits.indices.len(), DISPLAY_LIMIT);
    }

    #[test]
    fn highlight_marks_every_term_occurrence() {
        let mut lower = String::new();
        let mut ranges = Vec::new();
        highlight_ranges_into(
            "Quarterly Report.pdf",
            &["report".to_owned()],
            &mut lower,
            &mut ranges,
        );
        assert_eq!(ranges, vec![(10, 16)]);
        // Two terms, one repeated: each occurrence is marked and overlaps merge.
        highlight_ranges_into(
            "report 2024 report",
            &["report".to_owned(), "2024".to_owned()],
            &mut lower,
            &mut ranges,
        );
        assert_eq!(ranges, vec![(0, 6), (7, 11), (12, 18)]);
        highlight_ranges_into("abc", &["zz".to_owned()], &mut lower, &mut ranges);
        assert_eq!(ranges.len(), 0);
    }

    #[test]
    fn segments_alternate_and_rebuild_the_name() {
        let (pieces, _, _) = borrowed_pieces(
            "Quarterly Report 2024.pdf",
            &["report", "24"],
            SEGMENT_SLOTS_FOR_TEST,
        );
        assert_eq!(
            pieces,
            vec![
                ("Quarterly ".to_owned(), false),
                ("Report".to_owned(), true),
                (" 20".to_owned(), false),
                ("24".to_owned(), true),
                (".pdf".to_owned(), false),
            ]
        );
        let rebuilt: String = pieces.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(rebuilt, "Quarterly Report 2024.pdf");
    }

    #[test]
    fn borrowed_segments_match_the_previous_owned_output() {
        for (name, terms) in [
            ("Quarterly Report 2024.pdf", vec!["report", "24"]),
            ("report 2024 report", vec!["report", "2024"]),
            ("a1a2a3a4a5a6a7a8a9", vec!["a"]),
            ("İstanbul", vec!["istanbul"]),
            ("", vec!["a"]),
            ("abc", vec![]),
        ] {
            borrowed_pieces(name, &terms, 4);
            borrowed_pieces(name, &terms, 8);
        }
    }

    #[test]
    fn borrowed_segment_buffers_keep_capacity_across_repeated_rows() {
        let mut lower = String::with_capacity(64);
        let mut ranges = Vec::with_capacity(16);
        let mut tail = String::with_capacity(64);
        let caps = (lower.capacity(), ranges.capacity(), tail.capacity());
        let terms = ["a".to_owned()];
        for _ in 0..8 {
            let mut slots = [Segment::EMPTY; 8];
            let count = segments_into(
                "a1a2a3a4a5a6a7a8a9",
                &terms,
                &mut slots,
                &mut lower,
                &mut ranges,
                &mut tail,
                8,
            );
            assert_eq!(count, 8);
            assert_eq!(slots[7].text, "4a5a6a7a8a9");
            assert!(!slots[7].hit);
        }
        assert_eq!((lower.capacity(), ranges.capacity(), tail.capacity()), caps);
    }

    #[test]
    fn folded_tail_is_reset_and_plain_across_repeated_rows() {
        let cases: [(&str, &[&str], &str); 2] = [
            ("a1a2a3a4a5a6a7a8a9", &["a"], "4a5a6a7a8a9"),
            ("bb1bb2bb3bb4bb5bb6bb7bb8", &["bb"], "4bb5bb6bb7bb8"),
        ];
        let mut lower = String::new();
        let mut ranges = Vec::new();
        let mut tail = String::new();
        for row in 0..8 {
            let (name, words, expected) = cases[row % 2];
            let terms: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            let mut slots = [Segment::EMPTY; 8];
            let count = segments_into(
                name,
                &terms,
                &mut slots,
                &mut lower,
                &mut ranges,
                &mut tail,
                8,
            );
            assert_eq!(count, 8, "row {row}");
            assert_eq!(slots[7].text, expected, "row {row}");
            assert!(!slots[7].hit, "row {row}");
        }
    }

    #[test]
    fn pool_from_an_earlier_second_ranks_like_a_full_scan() {
        let idx = index(vec![
            entry("/h/a/notes-old.txt", false, 0),
            entry("/h/a/notes.txt", false, 0),
            entry("/h/a/other.txt", false, 0),
        ]);
        let query = Query::parse("notes", "/h");
        let earlier = ranked(&idx, &query, NOW, None);
        let later = NOW + 3;
        let pooled = ranked(&idx, &query, later, Some(earlier.matches.as_slice()));
        assert_eq!(pooled, ranked(&idx, &query, later, None));
    }

    /// A ranking that is never cancelled, for the tests that do not exercise cancellation.
    fn ranked(idx: &Index, query: &Query, now: i64, pool: Option<&[usize]>) -> Ranked {
        rank_pool(idx, query, now, pool, &|| false).expect("an uncancelled scan finishes")
    }

    /// An index of `count` matching files, each at a distinct path.
    fn matching_index(count: usize) -> Index {
        index(
            (0..count)
                .map(|i| entry(&format!("/h/a/notes-{i}.txt"), false, 0))
                .collect(),
        )
    }

    #[test]
    fn scan_polls_cancellation_once_per_stride_and_finishes_when_not_cancelled() {
        let idx = matching_index(3 * CANCEL_STRIDE);
        let polls = std::cell::Cell::new(0_usize);
        let never = || {
            polls.set(polls.get() + 1);
            false
        };
        let query = Query::parse("notes", "/h");
        let done = rank_pool(&idx, &query, NOW, None, &never);
        assert_eq!(
            done.map(|ranked| ranked.hits.total),
            Some(3 * CANCEL_STRIDE)
        );
        assert_eq!(polls.get(), 3);
    }

    #[test]
    fn cancelled_scan_returns_none_at_the_poll_that_cancels() {
        let idx = matching_index(3 * CANCEL_STRIDE);
        let polls = std::cell::Cell::new(0_usize);
        // Polls happen after 1024, 2048 and 3072 positions; the second poll cancels.
        let cancel_second = || {
            polls.set(polls.get() + 1);
            polls.get() >= 2
        };
        let query = Query::parse("notes", "/h");
        assert_eq!(rank_pool(&idx, &query, NOW, None, &cancel_second), None);
        assert_eq!(polls.get(), 2);
    }
}
