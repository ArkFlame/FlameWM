//! Painting of the finder document: rows, tiles, preview, details and sheets.

use super::*;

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

    pub(super) fn paint_items(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let mode = palette::mode(&self.query);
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
            .map_or_else(|| self.item_count(), |items| items.len());
        let tiles = self.tiles_shown();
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
        let now = now_secs();
        for slot in 0..ROW_SLOTS {
            let position = self.first + slot;
            let item = match &mode_items {
                Some(items) => items.get(position).cloned(),
                None => self.item_at(position),
            };
            let selected = position == self.selected;
            if tiles {
                self.paint_tile(doc, slot, item.as_ref(), selected, now, &view)?;
            } else {
                self.paint_row(doc, slot, item.as_ref(), selected, now, &view)?;
            }
        }
        Ok(())
    }

    pub(super) fn paint_row(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        item: Option<&Item>,
        selected: bool,
        now: i64,
        view: &Index,
    ) -> Result<(), String> {
        let mut id = String::with_capacity(16);
        id.push_str("row-");
        write_slot(&mut id, slot, None);
        let Some(item) = item else {
            return doc.visible(&id, false);
        };
        doc.visible(&id, true)?;
        doc.background(
            &id,
            UiColor::from_rgb(0x00ff_ffff, if selected { 36 } else { 0 }),
        )?;
        let (kind, pieces, parent, meta) = match item {
            Item::Entry(position) => {
                // Borrow the entry for this row instead of cloning its two strings per paint.
                let Some(entry) = view.entries.get(*position) else {
                    return doc.visible(&id, false);
                };
                (
                    Kind::of(entry),
                    search::segments(entry.name(), &self.parsed.terms),
                    format::parent_for_display(&entry.path, &self.home),
                    meta_line(entry, now),
                )
            }
            Item::Command(spec) => (
                Kind::Code,
                vec![(spec.label.to_owned(), false)],
                String::new(),
                spec.hint.to_owned(),
            ),
            Item::Scope(choice) => (
                Kind::Folder,
                vec![(choice.label.clone(), false)],
                choice.query.trim().to_owned(),
                String::new(),
            ),
            Item::Calc(answer) => (
                Kind::Code,
                vec![(answer.result.clone(), false)],
                answer.input.clone(),
                "Calculator".to_owned(),
            ),
            Item::App(position) => {
                let Some(app) = self.apps.get(*position) else {
                    return doc.visible(&id, false);
                };
                let detail = if app.comment.is_empty() {
                    app.generic_name.clone()
                } else {
                    app.comment.clone()
                };
                (
                    Kind::Code,
                    search::segments(&app.name, &self.parsed.terms),
                    detail,
                    "Application".to_owned(),
                )
            }
            Item::Action(action) => (
                Kind::Code,
                vec![(action.label.to_owned(), false)],
                "System action".to_owned(),
                String::new(),
            ),
        };
        id.clear();
        id.push_str("ico-");
        write_slot(&mut id, slot, None);
        self.paint_icon(doc, &id, kind)?;
        self.paint_segments(doc, slot, pieces)?;
        id.clear();
        id.push_str("parent-");
        write_slot(&mut id, slot, None);
        doc.text_ref(&id, &parent)?;
        id.clear();
        id.push_str("meta-");
        write_slot(&mut id, slot, None);
        doc.text_ref(&id, &meta)
    }

    pub(super) fn paint_tile(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        item: Option<&Item>,
        selected: bool,
        now: i64,
        view: &Index,
    ) -> Result<(), String> {
        // One reused buffer for the four ids of this tile instead of a fresh `format!` per id.
        let mut id = String::with_capacity(20);
        id.push_str("tile-");
        write_slot(&mut id, slot, None);
        let base = id.len();
        let Some(Item::Entry(position)) = item else {
            return doc.visible(&id, false);
        };
        let Some(entry) = view.entries.get(*position) else {
            return doc.visible(&id, false);
        };
        doc.visible(&id, true)?;
        doc.background(
            &id,
            UiColor::from_rgb(0x00ff_ffff, if selected { 36 } else { 0 }),
        )?;
        id.push_str("-ico");
        self.paint_icon(doc, &id, Kind::of(entry))?;
        id.truncate(base);
        id.push_str("-name");
        doc.text_ref(&id, entry.name())?;
        id.truncate(base);
        id.push_str("-meta");
        doc.text(&id, meta_line(entry, now))
    }

    /// Shows the glyph for `kind` under `prefix` and hides the others.
    pub(super) fn paint_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        prefix: &str,
        kind: Kind,
    ) -> Result<(), String> {
        // One reused buffer: a repaint hides every other kind, so formatting per candidate would
        // allocate `KINDS.len()` strings for each visible row.
        let mut id = String::with_capacity(prefix.len() + 12);
        for candidate in KINDS {
            id.clear();
            id.push_str(prefix);
            id.push('-');
            id.push_str(candidate.slug());
            doc.visible(&id, candidate == kind)?;
        }
        Ok(())
    }

    pub(super) fn paint_segments(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        pieces: Vec<(String, bool)>,
    ) -> Result<(), String> {
        let pieces = fold_pieces(pieces, SEGMENT_SLOTS);
        let mut id = String::with_capacity(16);
        for segment in 0..SEGMENT_SLOTS {
            id.clear();
            id.push_str("seg-");
            write_slot(&mut id, slot, Some(segment));
            match pieces.get(segment) {
                Some((text, hit)) => {
                    doc.visible(&id, true)?;
                    doc.text_ref(&id, text)?;
                    let color = if *hit {
                        self.palette.accent
                    } else {
                        self.palette.text
                    };
                    doc.foreground(&id, UiColor::from_rgb(color, 255))?;
                }
                None => doc.visible(&id, false)?,
            }
        }
        Ok(())
    }

    pub(super) fn paint_status(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let view = self.view();
        let text = if self.walking {
            format!("Indexing · {} files", format::count(view.len()))
        } else if view.truncated {
            format!("{} files · index limit reached", format::count(view.len()))
        } else {
            format!("{} files", format::count(view.len()))
        };
        doc.text("status", text)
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
        let Some(entry) = self.selected_entry() else {
            return Ok(());
        };
        doc.text_ref("preview-name", entry.name())?;
        doc.text("preview-meta", meta_line(&entry, now_secs()))?;
        let lines = match &self.preview {
            Some(Preview::Text(lines)) => lines.as_slice(),
            _ => &[],
        };
        doc.visible("preview-empty", lines.is_empty())?;
        // One reused buffer: the preview has 24 line ids, formatted fresh on every repaint before.
        let mut id = String::with_capacity(18);
        for slot in 0..PREVIEW_SLOTS {
            id.clear();
            id.push_str("preview-line-");
            write_slot(&mut id, slot, None);
            doc.text_ref(&id, lines.get(slot).map_or("", String::as_str))?;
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
        let Some(entry) = view.entries.get(position) else {
            return Ok(());
        };
        doc.text_ref("details-name", entry.name())?;
        doc.text_ref("details-path", &entry.path)?;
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
                .map_or_else(|| "Actions".to_owned(), |entry| entry.name().to_owned()),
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
        let summary = match self.groups.len() {
            0 => String::new(),
            1 => "1 group".to_owned(),
            n => format!("{n} groups"),
        };
        doc.text("dups-sub", summary)?;
        doc.visible("dups-empty", self.groups.is_empty())?;
        // One read guard for the whole sheet: the old path re-locked and cloned an `Entry`
        // (two strings) per row and again per parent line.
        let view = self.view();
        // One reused buffer for the four ids of every group row.
        let mut id = String::with_capacity(16);
        for slot in 0..DUPLICATE_SLOTS {
            id.clear();
            id.push_str("dup-");
            write_slot(&mut id, slot, None);
            let base = id.len();
            let Some(group) = self.groups.get(slot) else {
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
            doc.text_ref(&id, first.name())?;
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
                .map(|entry| format::parent_for_display(&entry.path, &self.home))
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
