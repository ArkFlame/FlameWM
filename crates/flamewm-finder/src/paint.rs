//! Painting of the finder document: rows, tiles, preview, details and sheets.

use std::borrow::Cow;

use super::*;

// Node ids for the eight result rows are fixed, so they are compiled in instead of formatted for
// every slot of every repaint. Keep these lists in step with ROW_SLOTS / SEGMENT_SLOTS.
const ROW_IDS: [&str; ROW_SLOTS] = [
    "row-0", "row-1", "row-2", "row-3", "row-4", "row-5", "row-6", "row-7",
];
const ROW_ICON_PREFIXES: [&str; ROW_SLOTS] = [
    "ico-0", "ico-1", "ico-2", "ico-3", "ico-4", "ico-5", "ico-6", "ico-7",
];
const PARENT_IDS: [&str; ROW_SLOTS] = [
    "parent-0", "parent-1", "parent-2", "parent-3", "parent-4", "parent-5", "parent-6", "parent-7",
];
const META_IDS: [&str; ROW_SLOTS] = [
    "meta-0", "meta-1", "meta-2", "meta-3", "meta-4", "meta-5", "meta-6", "meta-7",
];
const SEGMENT_IDS: [[&str; SEGMENT_SLOTS]; ROW_SLOTS] = [
    [
        "seg-0-0", "seg-0-1", "seg-0-2", "seg-0-3", "seg-0-4", "seg-0-5", "seg-0-6", "seg-0-7",
    ],
    [
        "seg-1-0", "seg-1-1", "seg-1-2", "seg-1-3", "seg-1-4", "seg-1-5", "seg-1-6", "seg-1-7",
    ],
    [
        "seg-2-0", "seg-2-1", "seg-2-2", "seg-2-3", "seg-2-4", "seg-2-5", "seg-2-6", "seg-2-7",
    ],
    [
        "seg-3-0", "seg-3-1", "seg-3-2", "seg-3-3", "seg-3-4", "seg-3-5", "seg-3-6", "seg-3-7",
    ],
    [
        "seg-4-0", "seg-4-1", "seg-4-2", "seg-4-3", "seg-4-4", "seg-4-5", "seg-4-6", "seg-4-7",
    ],
    [
        "seg-5-0", "seg-5-1", "seg-5-2", "seg-5-3", "seg-5-4", "seg-5-5", "seg-5-6", "seg-5-7",
    ],
    [
        "seg-6-0", "seg-6-1", "seg-6-2", "seg-6-3", "seg-6-4", "seg-6-5", "seg-6-6", "seg-6-7",
    ],
    [
        "seg-7-0", "seg-7-1", "seg-7-2", "seg-7-3", "seg-7-4", "seg-7-5", "seg-7-6", "seg-7-7",
    ],
];
const TILE_IDS: [&str; ROW_SLOTS] = [
    "tile-0", "tile-1", "tile-2", "tile-3", "tile-4", "tile-5", "tile-6", "tile-7",
];
const TILE_ICON_PREFIXES: [&str; ROW_SLOTS] = [
    "tile-0-ico",
    "tile-1-ico",
    "tile-2-ico",
    "tile-3-ico",
    "tile-4-ico",
    "tile-5-ico",
    "tile-6-ico",
    "tile-7-ico",
];
const TILE_NAME_IDS: [&str; ROW_SLOTS] = [
    "tile-name-0",
    "tile-name-1",
    "tile-name-2",
    "tile-name-3",
    "tile-name-4",
    "tile-name-5",
    "tile-name-6",
    "tile-name-7",
];
const TILE_META_IDS: [&str; ROW_SLOTS] = [
    "tile-meta-0",
    "tile-meta-1",
    "tile-meta-2",
    "tile-meta-3",
    "tile-meta-4",
    "tile-meta-5",
    "tile-meta-6",
    "tile-meta-7",
];

/// Everything the file result rows paint from. The document keeps the rows of the last paint, so an
/// equal key means the rows already shown are still right and the row repaint is skipped. List
/// contents and index contents are tracked by revision; `now` covers the relative ages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RowsKey {
    pub(super) query: String,
    pub(super) list_revision: u64,
    pub(super) index_revision: u64,
    pub(super) walking: bool,
    pub(super) now: i64,
    pub(super) first: usize,
    pub(super) selected: usize,
    pub(super) tiles: bool,
    pub(super) palette: Palette,
}

/// Inputs that determine one visible file row, independently of its neighboring slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RowKey {
    item: Option<Item>,
    query: String,
    list_revision: u64,
    index_revision: u64,
    /// Displayed relative age step, not the wall clock: see `age_step`.
    age: i64,
    selected: bool,
    tiles: bool,
    palette: Palette,
}

impl RowKey {
    /// True when the row already painted for this slot matches `next` in every paint input.
    fn matches(&self, next: &RowPaint<'_>) -> bool {
        self.item.as_ref() == next.item
            && self.query.as_str() == next.query
            && self.list_revision == next.list_revision
            && self.index_revision == next.index_revision
            && self.age == next.age
            && self.selected == next.selected
            && self.tiles == next.tiles
            && self.palette == next.palette
    }

    /// True when the row already painted for this slot still shows the same content and only the
    /// selection fill flipped. Such a slot repaints one background instead of its text, icon and
    /// segments.
    fn only_selection_differs(&self, next: &RowPaint<'_>) -> bool {
        self.item.is_some()
            && self.selected != next.selected
            && self.item.as_ref() == next.item
            && self.query.as_str() == next.query
            && self.list_revision == next.list_revision
            && self.index_revision == next.index_revision
            && self.age == next.age
            && self.tiles == next.tiles
            && self.palette == next.palette
    }
}

/// Borrowed paint inputs of one visible slot. Comparing through this view keeps skipped rows
/// allocation-free: an owned `RowKey` is built only for a slot that actually changes.
struct RowPaint<'a> {
    item: Option<&'a Item>,
    query: &'a str,
    list_revision: u64,
    index_revision: u64,
    age: i64,
    selected: bool,
    tiles: bool,
    palette: Palette,
}

impl<'a> From<RowPaint<'a>> for RowKey {
    fn from(paint: RowPaint<'a>) -> Self {
        Self {
            item: paint.item.cloned(),
            query: paint.query.to_owned(),
            list_revision: paint.list_revision,
            index_revision: paint.index_revision,
            age: paint.age,
            selected: paint.selected,
            tiles: paint.tiles,
            palette: paint.palette,
        }
    }
}

/// What the footer line shows: the selected row's identity through list/index revisions and its
/// relative-age step. Equal to the last painted key means the document already has this text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SelectionKey {
    list_revision: u64,
    hits_revision: u64,
    /// Selected row for an entry; `usize::MAX` when the footer is empty.
    row: usize,
    /// Relative-age step of the entry's modified time, or 0 for an empty footer.
    age: i64,
}

/// Step of the relative age text in a row's meta line: it changes exactly when
/// `format::relative_time_into` would print different words for `modified` at `now`. Keeping the
/// wall clock out of `RowKey` means a selection move after any pause still repaints only the rows
/// whose visible text actually changed.
fn age_step(modified: i64, now: i64) -> i64 {
    if modified <= 0 {
        return 0;
    }
    let diff = now.saturating_sub(modified).max(0);
    if diff < 60 {
        0
    } else if diff < 3_600 {
        1 + diff / 60
    } else if diff < 86_400 {
        61 + diff / 3_600
    } else if diff < 86_400 * 30 {
        85 + diff / 86_400
    } else if diff < 86_400 * 365 {
        115 + diff / (86_400 * 30)
    } else {
        // A year or older shows the fixed calendar date.
        1_000
    }
}

/// Reusable text buffers for one row list. Created once per paint instead of once per row: the old
/// path allocated an id, a separate `String` per name piece, a parent and a joined meta line for
/// each of the eight visible rows on every keystroke and repaint.
struct RowScratch<'a> {
    lower: &'a mut String,
    ranges: &'a mut Vec<(usize, usize)>,
    tail: &'a mut String,
    meta: &'a mut String,
    parent: &'a mut String,
    icon_id: &'a mut String,
}

struct RowTarget<'a> {
    slot: usize,
    item: Option<&'a Item>,
    selected: bool,
    now: i64,
}

impl Finder {
    pub(super) fn paint(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.paint_theme(doc)?;
        self.paint_query(doc)?;
        self.paint_section(doc)?;
        self.paint_items(doc)?;
        self.paint_status(doc)?;
        self.paint_overlays(doc)
    }

    pub(super) fn paint_theme(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = surface_fill(&self.theme);
        doc.background("finder", UiColor::from_rgb(surface.rgb, surface.alpha))?;
        flamewm_ui_x11::surface_style::project_surface_outline(doc, "finder", &self.theme)?;
        doc.color_variable("--accent", UiColor::from_rgb(self.palette.accent, 255))?;
        doc.color_variable("--text", UiColor::from_rgb(self.palette.text, 255))?;
        doc.color_variable("--muted", UiColor::from_rgb(self.palette.muted, 255))?;
        doc.color_variable("--subtle", UiColor::from_rgb(self.palette.subtle, 255))
    }

    pub(super) fn paint_query(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let typing = !self.query.is_empty();
        if typing {
            doc.text_ref("query", &self.query)?;
            doc.foreground("query", UiColor::from_rgb(self.palette.text, 255))?;
        } else {
            doc.text_ref("query", PLACEHOLDERS[self.placeholder])?;
            doc.foreground("query", UiColor::from_rgb(self.palette.subtle, 255))?;
        }
        doc.visible("clear", typing)?;
        let items = self.item_count();
        let count = match palette::mode(&self.query) {
            _ if !typing => String::new(),
            Mode::Files => match self.hits.total + self.quick_count() {
                0 => "No results".to_owned(),
                1 => "1 result".to_owned(),
                total => format!("{} results", format::count(total)),
            },
            Mode::Commands(_) => match items {
                0 => "No commands".to_owned(),
                n => format!("{n} commands"),
            },
            Mode::Scopes(_) => match items {
                0 => "No folders".to_owned(),
                n => format!("{n} folders"),
            },
        };
        doc.text("count", count)?;
        doc.visible("count", typing)
    }

    pub(super) fn paint_section(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let label = match palette::mode(&self.query) {
            Mode::Files if self.query.is_empty() => "Recent",
            Mode::Files => "Results",
            Mode::Commands(_) => "Commands",
            Mode::Scopes(_) => "Folders",
        };
        doc.text_ref("section", label)?;
        doc.foreground("section", UiColor::from_rgb(self.palette.subtle, 255))
    }

    pub(super) fn paint_items(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let mode = palette::mode(&self.query);
        let now = if mode == Mode::Files { now_secs() } else { 0 };
        let tiles = self.tiles_shown();
        let files = mode == Mode::Files;
        let key = RowsKey {
            query: self.query.clone(),
            list_revision: if files { self.list_revision } else { 0 },
            index_revision: if files { self.view().revision } else { 0 },
            walking: files && self.walking,
            now,
            first: self.first,
            selected: self.selected,
            tiles,
            palette: self.palette,
        };
        // Folder choices depend on live filesystem state; command rows are static and can use the
        // same per-row cache as file results.
        let cacheable = !matches!(mode, Mode::Scopes(_));
        if !cacheable {
            self.rows_key = None;
            self.row_keys.fill(None);
        } else if self.rows_key.as_ref() == Some(&key) {
            return Ok(());
        }
        // One row list for the whole paint: `item_at` used to rebuild (and, for scopes, re-stat
        // every folder of) the matching list for each of the eight rows.
        let mode_items = match &mode {
            Mode::Commands(filter) => Some(
                palette::command_matches(filter)
                    .into_iter()
                    .map(Item::Command)
                    .collect::<Vec<_>>(),
            ),
            Mode::Scopes(filter) => Some(
                palette::scope_choices(&self.home, filter)
                    .into_iter()
                    .map(Item::Scope)
                    .collect::<Vec<_>>(),
            ),
            Mode::Files => None,
        };
        let count = mode_items
            .as_ref()
            .map_or_else(|| self.item_count(), std::vec::Vec::len);
        doc.visible("grid", tiles)?;
        doc.visible("list", !tiles)?;
        doc.visible("empty", count == 0)?;
        // One read guard for the whole row paint: the worker takes the write lock for every
        // watcher batch, so re-locking once per row widened the window a repaint could stall in.
        let view = self.view();
        let empty_text = match &mode {
            _ if self.walking && view.is_empty() => "Indexing files...",
            Mode::Commands(_) => "No commands match",
            Mode::Scopes(_) => "No folders match",
            Mode::Files if self.query.is_empty() => "Nothing to show yet",
            Mode::Files => "No files match",
        };
        doc.text_ref("empty-text", empty_text)?;
        let mut lower = String::new();
        let mut ranges = Vec::new();
        let mut tail = String::new();
        let mut meta = String::new();
        let mut parent = String::new();
        let mut icon_id = String::with_capacity(24);
        // Keys of the slots painted by this pass. They are committed after the index guard drops:
        // reading the previous keys while comparing needs no clone of the whole array.
        let mut changed: [Option<RowKey>; ROW_SLOTS] = std::array::from_fn(|_| None);
        for (slot, changed_slot) in changed.iter_mut().enumerate() {
            let position = self.first + slot;
            let item = match &mode_items {
                Some(items) => items.get(position).cloned(),
                None => self.item_at(position),
            };
            let selected = position == self.selected;
            // The age step, not the wall clock: a selection move after any pause still compares
            // equal on every row whose relative age text did not change.
            let age = match &item {
                Some(Item::Entry(position)) => self
                    .ranked_entry(&view, *position)
                    .map_or(0, |entry| age_step(entry.modified, now)),
                _ => 0,
            };
            let next = RowPaint {
                item: item.as_ref(),
                query: &self.query,
                list_revision: key.list_revision,
                index_revision: key.index_revision,
                age,
                selected,
                tiles,
                palette: self.palette,
            };
            let cached = if cacheable {
                self.row_keys[slot].as_ref()
            } else {
                None
            };
            if cached.is_some_and(|cached| cached.matches(&next)) {
                continue;
            }
            if cached.is_some_and(|cached| cached.only_selection_differs(&next)) {
                paint_row_fill(doc, slot, selected, tiles)?;
            } else {
                let scratch = RowScratch {
                    lower: &mut lower,
                    ranges: &mut ranges,
                    tail: &mut tail,
                    meta: &mut meta,
                    parent: &mut parent,
                    icon_id: &mut icon_id,
                };
                let target = RowTarget {
                    slot,
                    item: item.as_ref(),
                    selected,
                    now,
                };
                if tiles {
                    self.paint_tile(doc, target, &view, scratch)?;
                } else {
                    self.paint_row(doc, target, &view, scratch)?;
                }
            }
            if cacheable {
                *changed_slot = Some(RowKey::from(next));
            }
        }
        drop(view);
        for (slot, row_key) in changed.into_iter().enumerate() {
            if let Some(row_key) = row_key {
                self.row_keys[slot] = Some(row_key);
            }
        }
        self.rows_key = cacheable.then_some(key);
        Ok(())
    }

    fn paint_row(
        &self,
        doc: &mut impl UiDocumentAccess,
        target: RowTarget<'_>,
        view: &Index,
        scratch: RowScratch<'_>,
    ) -> Result<(), String> {
        let RowTarget {
            slot,
            item,
            selected,
            now,
        } = target;
        let RowScratch {
            lower,
            ranges,
            tail,
            meta,
            parent,
            icon_id,
        } = scratch;
        let id = ROW_IDS[slot];
        let Some(item) = item else {
            return doc.visible(id, false);
        };
        doc.visible(id, true)?;
        paint_row_fill(doc, slot, selected, false)?;
        // The painted name: borrowed, or owned when a backslash must be shown. Declared before
        // `pieces`, which borrows it, so the pieces never outlive their text.
        let shown: Cow<'_, str> = match item {
            Item::Entry(position) => match self.ranked_entry(view, *position) {
                Some(entry) => index::display_text(entry.name()),
                None => Cow::Borrowed(""),
            },
            _ => Cow::Borrowed(""),
        };
        // Pieces borrow their text: from the shown name, from a static label, or from the folded
        // tail buffer. No piece owns a String any more.
        let mut pieces = [search::Segment::EMPTY; SEGMENT_SLOTS];
        let (kind, count) = match item {
            Item::Entry(position) => {
                // Borrow the entry for this row instead of cloning its two strings per paint.
                let Some(entry) = self.ranked_entry(view, *position) else {
                    return doc.visible(id, false);
                };
                // Highlight on the text that is painted, so escaped bytes line up with the terms.
                let count = search::segments_into(
                    &shown,
                    &self.parsed.terms,
                    &mut pieces,
                    lower,
                    ranges,
                    tail,
                    SEGMENT_SLOTS,
                );
                format::parent_for_display_into(
                    &index::display_text(&entry.path),
                    &self.home,
                    parent,
                );
                meta_line_into(entry, now, meta);
                (Kind::of(entry), count)
            }
            Item::Command(spec) => {
                pieces[0] = search::Segment::plain(spec.label);
                parent.clear();
                meta.clear();
                meta.push_str(spec.hint);
                (Kind::Code, 1)
            }
            Item::Scope(choice) => {
                pieces[0] = search::Segment::plain(choice.label.as_str());
                parent.clear();
                parent.push_str(choice.query.trim());
                meta.clear();
                (Kind::Folder, 1)
            }
            Item::Calc(answer) => {
                pieces[0] = search::Segment::plain(&answer.result);
                parent.clear();
                parent.push_str(&answer.input);
                meta.clear();
                meta.push_str("Calculator");
                (Kind::Code, 1)
            }
            Item::App(position) => {
                let Some(app) = self.apps.get(*position) else {
                    return doc.visible(id, false);
                };
                let count = search::segments_into(
                    &app.name,
                    &self.parsed.terms,
                    &mut pieces,
                    lower,
                    ranges,
                    tail,
                    SEGMENT_SLOTS,
                );
                parent.clear();
                parent.push_str(if app.comment.is_empty() {
                    &app.generic_name
                } else {
                    &app.comment
                });
                meta.clear();
                meta.push_str("Application");
                (Kind::Code, count)
            }
            Item::Action(action) => {
                pieces[0] = search::Segment::plain(action.label);
                parent.clear();
                parent.push_str("System action");
                meta.clear();
                (Kind::Code, 1)
            }
        };
        icon_id.clear();
        icon_id.push_str(ROW_ICON_PREFIXES[slot]);
        self.paint_icon(doc, icon_id, ROW_ICON_PREFIXES[slot], kind)?;
        self.paint_segments(doc, slot, &pieces[..count])?;
        doc.text_ref(PARENT_IDS[slot], parent)?;
        doc.text_ref(META_IDS[slot], meta)
    }

    fn paint_tile(
        &self,
        doc: &mut impl UiDocumentAccess,
        target: RowTarget<'_>,
        view: &Index,
        scratch: RowScratch<'_>,
    ) -> Result<(), String> {
        let RowTarget {
            slot,
            item,
            selected,
            now,
        } = target;
        let RowScratch { meta, icon_id, .. } = scratch;
        let id = TILE_IDS[slot];
        let Some(Item::Entry(position)) = item else {
            return doc.visible(id, false);
        };
        let Some(entry) = self.ranked_entry(view, *position) else {
            return doc.visible(id, false);
        };
        doc.visible(id, true)?;
        paint_row_fill(doc, slot, selected, true)?;
        icon_id.clear();
        icon_id.push_str(TILE_ICON_PREFIXES[slot]);
        self.paint_icon(doc, icon_id, TILE_ICON_PREFIXES[slot], Kind::of(entry))?;
        doc.text_ref(TILE_NAME_IDS[slot], &index::display_text(entry.name()))?;
        meta_line_into(entry, now, meta);
        doc.text_ref(TILE_META_IDS[slot], meta)
    }

    /// Shows the glyph for `kind` under `prefix` and hides the others. `id` is a reused buffer
    /// owned by the row list, so hiding the other kinds allocates nothing per row.
    pub(super) fn paint_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        id: &mut String,
        prefix: &str,
        kind: Kind,
    ) -> Result<(), String> {
        for candidate in KINDS {
            id.clear();
            id.push_str(prefix);
            id.push('-');
            id.push_str(candidate.slug());
            doc.visible(id, candidate == kind)?;
        }
        Ok(())
    }

    /// Paints borrowed pieces; the table of ids has one entry per document segment node.
    pub(super) fn paint_segments(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        pieces: &[search::Segment<'_>],
    ) -> Result<(), String> {
        for (segment, id) in SEGMENT_IDS[slot].iter().enumerate() {
            match pieces.get(segment) {
                Some(search::Segment { text, hit }) => {
                    doc.visible(id, true)?;
                    doc.text_ref(id, text)?;
                    let color = if *hit {
                        self.palette.accent
                    } else {
                        self.palette.text
                    };
                    doc.foreground(id, UiColor::from_rgb(color, 255))?;
                }
                None => doc.visible(id, false)?,
            }
        }
        Ok(())
    }

    pub(super) fn paint_status(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // (walking, truncated, entries): everything the index status text shows.
        let status = {
            let view = self.view();
            (self.walking, view.truncated, view.len())
        };
        if self.status_key != Some(status) {
            let (walking, truncated, len) = status;
            let text = if walking {
                format!("Indexing · {} files", format::count(len))
            } else if truncated {
                format!("{} files · index limit reached", format::count(len))
            } else {
                format!("{} files", format::count(len))
            };
            doc.text("status", text)?;
            self.status_key = Some(status);
        }
        let now = now_secs();
        let key = self.selection_key_at(now);
        if self.selection_key == Some(key) {
            return Ok(());
        }
        // Only the selected result's already-indexed fields are read: no stat or preview work.
        let selected = {
            let view = self.view();
            match self.selected_item() {
                Some(Item::Entry(position)) => self
                    .ranked_entry(&view, position)
                    .map(|entry| (entry.path.clone(), entry.is_dir, entry.size, entry.modified)),
                _ => None,
            }
        };
        // The text node keeps its last value, so the buffer is reused instead of allocated.
        let mut selection = std::mem::take(&mut self.selection_text);
        selection.clear();
        if let Some((path, is_dir, size, modified)) = selected {
            format::path_for_display_into(&path, &self.home, &mut selection);
            selection.push_str(" · ");
            meta_into(is_dir, size, modified, now, &mut selection);
        }
        self.selection_text = selection;
        self.selection_key = Some(key);
        doc.text_ref("selection", &self.selection_text)
    }

    /// Content key of the footer line for the current selection at `now`.
    fn selection_key_at(&self, now: i64) -> SelectionKey {
        let view = self.view();
        let entry = match self.selected_item() {
            Some(Item::Entry(position)) => self.ranked_entry(&view, position),
            _ => None,
        };
        SelectionKey {
            list_revision: self.list_revision,
            hits_revision: self.hits_revision,
            row: entry.map_or(usize::MAX, |_| self.selected),
            age: entry.map_or(0, |entry| age_step(entry.modified, now)),
        }
    }

    pub(super) fn paint_overlays(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        doc.visible("preview", self.overlay == Overlay::Preview)?;
        doc.visible("details", self.overlay == Overlay::Details)?;
        doc.visible("help", self.overlay == Overlay::Help)?;
        doc.visible("duplicates", self.overlay == Overlay::Duplicates)?;
        doc.visible("setup", self.overlay == Overlay::Setup)?;
        doc.visible("verbs", self.sheet_open())?;
        match self.overlay {
            Overlay::None | Overlay::Help => Ok(()),
            Overlay::Verbs | Overlay::Confirm => self.paint_verbs(doc),
            Overlay::Preview => self.paint_preview(doc),
            Overlay::Details => self.paint_details(doc),
            Overlay::Duplicates => self.paint_duplicates(doc),
            Overlay::Setup => self.paint_setup(doc),
        }
    }

    pub(super) fn paint_preview(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let view = self.view();
        let Some(Item::Entry(position)) = self.selected_item() else {
            return Ok(());
        };
        let Some(entry) = self.ranked_entry(&view, position) else {
            return Ok(());
        };
        doc.text_ref("preview-name", &index::display_text(entry.name()))?;
        doc.text("preview-meta", meta_line(entry, now_secs()))?;
        let lines = match &self.preview {
            Some((cached, Preview::Text(lines))) if cached == entry => lines.as_slice(),
            _ => &[],
        };
        doc.visible("preview-empty", lines.is_empty())?;
        // One reused buffer: the preview has 24 fixed line ids.
        let mut id = String::with_capacity(18);
        for slot in 0..PREVIEW_SLOTS {
            id.clear();
            id.push_str("preview-line-");
            write_slot(&mut id, slot, None);
            doc.text_ref(
                &id,
                lines
                    .get(self.preview_offset.saturating_add(slot))
                    .map_or("", String::as_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn paint_details(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // Borrow the selected entry under one read guard: cloning it per repaint copied both of
        // its strings just to hand them straight back to the document.
        let view = self.view();
        let Some(Item::Entry(position)) = self.selected_item() else {
            return Ok(());
        };
        let Some(entry) = self.ranked_entry(&view, position) else {
            return Ok(());
        };
        doc.text_ref("details-name", &index::display_text(entry.name()))?;
        doc.text_ref("details-path", &index::display_text(&entry.path))?;
        doc.text(
            "details-type",
            if entry.is_dir {
                "Folder".to_owned()
            } else {
                mark_for(entry)
            },
        )?;
        doc.text(
            "details-size",
            if entry.is_dir {
                "-".to_owned()
            } else {
                format::bytes(entry.size)
            },
        )?;
        doc.text(
            "details-modified",
            format::relative_time(entry.modified, now_secs()),
        )
    }

    pub(super) fn paint_verbs(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let title = match (self.overlay, self.pending) {
            (Overlay::Confirm, Some(action)) => format!("{}?", action.label),
            _ => self
                .selected_entry()
                .map_or_else(
                    || "Actions".to_owned(),
                    |entry| index::display_text(entry.name()).into_owned(),
                ),
        };
        doc.text_ref("verbs-title", &title)?;
        // One reused buffer for the row and name ids of every slot.
        let mut id = String::with_capacity(16);
        for slot in 0..verbs::SLOTS {
            let verb = self.verbs.get(slot);
            id.clear();
            id.push_str("verb-");
            write_slot(&mut id, slot, None);
            let base = id.len();
            doc.visible(&id, verb.is_some())?;
            id.push_str("-name");
            doc.text_ref(&id, verb.map_or("", |verb| verbs::label(*verb)))?;
            id.truncate(base);
            let alpha = if slot == self.verb { 36 } else { 0 };
            doc.background(&id, UiColor::from_rgb(0x00ff_ffff, alpha))?;
        }
        Ok(())
    }

    pub(super) fn paint_duplicates(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let view = self.view();
        let groups = if view.duplicates_revision == self.groups_revision {
            self.groups.as_slice()
        } else {
            &[]
        };
        let summary = match groups.len() {
            0 => String::new(),
            1 => "1 group".to_owned(),
            n => format!("{n} groups"),
        };
        doc.text("dups-sub", summary)?;
        doc.visible("dups-empty", groups.is_empty())?;
        // One reused buffer for the four ids of every group row.
        let mut id = String::with_capacity(16);
        for slot in 0..DUPLICATE_SLOTS {
            id.clear();
            id.push_str("dup-");
            write_slot(&mut id, slot, None);
            let base = id.len();
            let Some(group) = groups.get(slot) else {
                doc.visible(&id, false)?;
                continue;
            };
            let Some(first) = group
                .first()
                .and_then(|position| view.entries.get(*position))
            else {
                doc.visible(&id, false)?;
                continue;
            };
            doc.visible(&id, true)?;
            id.push_str("-name");
            doc.text_ref(&id, &index::display_text(first.name()))?;
            id.truncate(base);
            id.push_str("-meta");
            doc.text(
                &id,
                format!("{} copies · {}", group.len(), format::bytes(first.size)),
            )?;
            let places: Vec<String> = group
                .iter()
                .take(3)
                .filter_map(|position| view.entries.get(*position))
                .map(|entry| {
                    format::parent_for_display(&index::display_text(&entry.path), &self.home)
                })
                .collect();
            id.truncate(base);
            id.push_str("-path");
            doc.text(&id, places.join("  ·  "))?;
        }
        Ok(())
    }

    pub(super) fn paint_setup(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let roots: Vec<String> = index::default_roots(env::var_os("HOME"))
            .iter()
            .map(|root| format::parent_for_display(&root.to_string_lossy(), &self.home))
            .collect();
        doc.text("setup-0", roots.join(", "))?;
        let view = self.view();
        let truncated = if view.truncated {
            ", limit reached"
        } else {
            ""
        };
        doc.text(
            "setup-1",
            format!("{} files{truncated}", format::count(view.len())),
        )?;
        drop(view);
        doc.text("setup-2", format!("{} folder levels", index::MAX_DEPTH))?;
        doc.text(
            "setup-3",
            format!("{} files at most", format::count(index::MAX_ENTRIES)),
        )?;
        let cache = index::cache_path(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME"))
            .map_or_else(
                || "not available".to_owned(),
                |path| path.display().to_string(),
            );
        doc.text("setup-4", cache)
    }
}

/// Paints the selection fill of one row or tile slot. A selection move changes only this on an
/// already painted row, so it must not go through the text, icon or segment projectors.
fn paint_row_fill(
    doc: &mut impl UiDocumentAccess,
    slot: usize,
    selected: bool,
    tiles: bool,
) -> Result<(), String> {
    let id = if tiles { TILE_IDS[slot] } else { ROW_IDS[slot] };
    doc.background(
        id,
        UiColor::from_rgb(0x00ff_ffff, if selected { 36 } else { 0 }),
    )
}

/// Appends `slot` and optionally `-segment`, so node ids need no per-row `format!`.
fn write_slot(buffer: &mut String, slot: usize, segment: Option<usize>) {
    push_decimal(buffer, slot);
    if let Some(segment) = segment {
        buffer.push('-');
        push_decimal(buffer, segment);
    }
}

fn push_decimal(buffer: &mut String, mut value: usize) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + u8::try_from(value % 10).unwrap_or(0);
        value /= 10;
        if value == 0 {
            break;
        }
    }
    buffer.push_str(std::str::from_utf8(&digits[at..]).unwrap_or(""));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted_id(prefix: &str, slot: usize, segment: Option<usize>) -> String {
        let mut id = String::from(prefix);
        write_slot(&mut id, slot, segment);
        id
    }

    #[test]
    fn table_ids_match_the_previously_formatted_node_ids() {
        for slot in 0..ROW_SLOTS {
            let tile = formatted_id("tile-", slot, None);
            assert_eq!(ROW_IDS[slot], formatted_id("row-", slot, None));
            assert_eq!(ROW_ICON_PREFIXES[slot], formatted_id("ico-", slot, None));
            assert_eq!(PARENT_IDS[slot], formatted_id("parent-", slot, None));
            assert_eq!(META_IDS[slot], formatted_id("meta-", slot, None));
            assert_eq!(TILE_IDS[slot], tile);
            assert_eq!(TILE_ICON_PREFIXES[slot], format!("{tile}-ico"));
            for (segment, id) in SEGMENT_IDS[slot].iter().enumerate() {
                assert_eq!(*id, formatted_id("seg-", slot, Some(segment)));
            }
        }
    }

    #[test]
    fn tile_name_and_meta_ids_match_the_compiled_template() {
        const TEMPLATE: &str = include_str!("../../../ui/finder/finder.html");
        for slot in 0..ROW_SLOTS {
            let tile = formatted_id("tile-", slot, None);
            let name = format!("tile-name-{slot}");
            let meta = format!("tile-meta-{slot}");
            assert_eq!(TILE_NAME_IDS[slot], name);
            assert_eq!(TILE_META_IDS[slot], meta);
            assert!(TEMPLATE.contains(&format!("id=\"{tile}\"")));
            assert!(TEMPLATE.contains(&format!("id=\"{name}\"")));
            assert!(TEMPLATE.contains(&format!("id=\"{meta}\"")));
        }
    }
}
