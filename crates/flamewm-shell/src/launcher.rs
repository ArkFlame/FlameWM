//! Top-center application launcher: query, selection and recents state, the
//! typed-key reducer, and projection into `ui/shell/launcher.html`.
//!
//! Placement and surface ownership live in `runtime::launcher_surface`. Results
//! come from the indexed Start model, so filtering is the same search Start uses.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::{DesktopAppId, ErrorCode, FlameError};
use flamewm_shell_core::selection::ListSelection;
use flamewm_shell_core::StartModel;
use flamewm_ui_x11::UiDocumentAccess;

use crate::icon_loader::{IconLoader, IconTarget};

/// Visible result rows. The list scrolls once the selection leaves this window.
pub const LAUNCHER_ROWS: usize = 8;
/// Longest Start/launcher query kept; the same bound as the Finder and Explorer search boxes.
pub const LAUNCHER_QUERY_MAX_CHARS: usize = 256;
/// Logical row height. Must match `.launcher-row` and `.launcher-highlight` in `flamewm.css`.
pub const LAUNCHER_ROW_HEIGHT: i32 = 40;
// Launch history kept for the empty-query view; one limit shared with the on-disk store.
use crate::recents::RECENT_LIMIT;
const ICON_SIZE: u32 = 20;

/// Device-pixel row icon edge for a launcher at effective output `scale` (the
/// value `panel_ui_scale` returns for the output the launcher opens on, i.e.
/// the scale the CSS 20px icon lives under). Identical to [`ICON_SIZE`] at
/// 100%, mirroring `switcher_icon_device_px` for the switcher card.
#[must_use]
pub fn launcher_icon_device_px(scale: f32) -> u32 {
    ((ICON_SIZE as f32 * scale).round() as u32).max(1)
}

/// Separator the typed-key payload uses between modifiers, key name and character.
const KEY_PAYLOAD_SEPARATOR: char = '\u{1f}';

/// Durably replace the recents file in the `Recents` on-disk format. Delegates to
/// [`crate::recents::Recents::save`], the one atomic writer (unique sibling temp, synced before
/// rename, parent synced after), so the launcher and the recents store never diverge: a fixed
/// `.tmp` name here could be followed through a planted symlink or interleave with another writer.
fn save_recents_durably(stored: &crate::recents::Recents, path: &Path) -> std::io::Result<()> {
    stored.save(path)
}

/// Queues one launcher-recents snapshot on the shared disk-IO worker. The worker runs one write at a
/// time, in submission order, and a newer snapshot for the same file replaces a queued older one, so
/// a stale save can never overwrite newer state and saves never run concurrently. Writes go through
/// [`save_recents_durably`]: the `.tmp` sibling is synced before rename and the parent directory
/// after, so even power loss cannot publish an unsynced file (a process crash mid-write already left
/// the old file, and any orphan `.tmp`, untouched because load reads only the target path).
///
/// Durability at logout: `LauncherState`'s `Drop` calls [`flush_recents_saves`], which waits for
/// every queued save before teardown returns. A hard exit (`process::exit`, signals) can still cut a
/// save short.
fn enqueue_recents_save(path: PathBuf, stored: crate::recents::Recents) {
    let write_path = path.clone();
    flamewm_api::disk_io::submit(
        path,
        "launcher recents",
        Box::new(move || {
            save_recents_durably(&stored, &write_path)
                .map_err(|error| FlameError::new(ErrorCode::IoFailure, error.to_string()))
        }),
    );
}

/// Waits until every queued recents save has run. Logout must not return before the newest snapshot
/// is on disk, so this waits as long as the saves take and reports each interval it is still waiting.
fn flush_recents_saves() {
    while !flamewm_api::disk_io::wait_idle(Duration::from_secs(10)) {
        flamewm_api::diag_eprintln!("flamewm-shell: still waiting for launcher recents to save");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherState {
    query: String,
    selection: ListSelection,
    /// Pointer target is transient presentation state, independent of keyboard selection.
    hovered_slot: Option<usize>,
    first: usize,
    /// Device-pixel icon edge for the output this state was last opened on;
    /// [`ICON_SIZE`] until [`LauncherState::set_icon_device_px`] is called.
    icon_device_px: u32,
    /// Cached result count for the current query; navigation reads this, never re-filters.
    count: usize,
    recent: Vec<DesktopAppId>,
    recents_loaded: bool,
    recents_path: Option<PathBuf>,
    /// Result order filtered once per query change; keyed by the model generation.
    order: Option<OrderCache>,
    /// Lease generation of the open session that may still launch once; `None` when
    /// closed or already claimed. Keying by the popup lease sequence stops a claim
    /// from another session from consuming this one's activation.
    armed_generation: Option<u64>,
    /// Popup geometry inputs last measured: shown rows and surface padding bits.
    fitted: Option<(usize, Option<u32>)>,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            query: String::new(),
            selection: ListSelection::default(),
            hovered_slot: None,
            first: 0,
            icon_device_px: ICON_SIZE,
            count: 0,
            recent: Vec::new(),
            recents_loaded: false,
            recents_path: None,
            order: None,
            armed_generation: None,
            fitted: None,
        }
    }
}

/// The app owns one `LauncherState` for its lifetime, so this runs once on
/// ordinary teardown: wait for the saver worker to finish the latest queued
/// snapshot instead of letting process exit abandon it. States that never
/// loaded recents (tests) flush nothing and never spawn the worker.
impl Drop for LauncherState {
    fn drop(&mut self) {
        if self.recents_path.is_some() {
            flush_recents_saves();
        }
    }
}

/// Application indices in result order for one query, valid for one model generation
/// and one recents snapshot (the empty-query order leads with recents).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderCache {
    generation: u64,
    query: String,
    recent: Vec<DesktopAppId>,
    indices: Vec<usize>,
}

impl OrderCache {
    /// Key match on (generation, query, recents). Queries differing only in
    /// leading/trailing whitespace share one order: `ordered_indices` branches
    /// on the trimmed query and `filter_indices` trims its needle before
    /// case-folding, so such queries (including two whitespace-only ones)
    /// always rank identically. This is sound in the cache-hit direction:
    /// equal trimmed queries give equal folded needles, and the same
    /// `str::trim` (Unicode whitespace, including tabs and newlines at the
    /// edges) serves both paths. Internal whitespace is preserved by
    /// `trim` on both sides — never collapsed — so queries differing there
    /// (space vs. tab, single vs. repeated) miss the cache and re-filter.
    fn matches(&self, generation: u64, query: &str, recent: &[DesktopAppId]) -> bool {
        self.generation == generation && self.recent == recent && self.query.trim() == query.trim()
    }
}

impl LauncherState {
    /// Opening clears the query and selection; launch history survives across opens.
    /// Arms the activation guard for generation 0, the unkeyed default.
    pub fn open(&mut self, model: &StartModel) {
        self.open_at(model, 0);
    }

    /// As [`LauncherState::open`], arming the activation guard for the popup lease
    /// `generation` that owns this session.
    pub fn open_at(&mut self, model: &StartModel, generation: u64) {
        self.load_recents();
        self.selection.reset();
        self.hovered_slot = None;
        self.first = 0;
        self.armed_generation = Some(generation);
        self.assign_query(model, |query| {
            query.clear();
            true
        });
    }

    /// Records the popup geometry about to be measured; true when it differs from the last
    /// one, so only then is a refit (re-measure, resize, full repaint) needed.
    pub fn note_fit(&mut self, padding: Option<f32>) -> bool {
        let shape = (self.count.min(LAUNCHER_ROWS), padding.map(f32::to_bits));
        self.fitted.replace(shape) != Some(shape)
    }

    /// Drops the recorded geometry after a failed refit, so the next projection retries.
    pub fn forget_fit(&mut self) {
        self.fitted = None;
    }

    /// Records the device-pixel icon edge for the output the launcher opens
    /// on, so re-projections while it stays open reuse the same request size.
    pub fn set_icon_device_px(&mut self, icon_device_px: u32) {
        self.icon_device_px = icon_device_px.max(1);
    }

    /// The device-pixel icon edge recorded by [`LauncherState::set_icon_device_px`].
    #[must_use]
    pub fn icon_device_px(&self) -> u32 {
        self.icon_device_px
    }

    /// Claims the single launch this open may perform. Returns false after the first claim, so a
    /// repeated activation for the same open cannot launch twice; the next `open` re-arms it.
    /// Unkeyed form of [`LauncherState::claim_activation_at`] for generation 0.
    #[must_use]
    pub fn claim_activation(&mut self) -> bool {
        self.claim_activation_at(0)
    }

    /// Claims the launch for lease `generation`. Succeeds only while the guard is armed
    /// for that same generation, so an event from another session can never consume it.
    #[must_use]
    pub fn claim_activation_at(&mut self, generation: u64) -> bool {
        if self.armed_generation == Some(generation) {
            self.armed_generation = None;
            true
        } else {
            false
        }
    }

    /// Disarms the activation guard: a closed session can never be claimed.
    pub fn disarm_activation(&mut self) {
        self.armed_generation = None;
    }

    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }

    #[must_use]
    /// Highlighted result index; Enter with no highlight launches the first result.
    pub fn selected(&self) -> usize {
        self.selection.highlighted().unwrap_or(0)
    }

    /// Pointer left the list: drop the keyboard highlight and the transient hover target.
    pub fn leave(&mut self) -> bool {
        let selection = self.selection.reset();
        let hover = self.hovered_slot.take().is_some();
        selection || hover
    }

    /// Sets the transient pointer target for a visible row without changing keyboard selection.
    /// Returns false for the same target. A slot that holds no result clears the target instead.
    pub fn hover_slot(&mut self, slot: usize) -> bool {
        let Some(index) = self.first.checked_add(slot) else {
            return self.clear_hover();
        };
        if slot >= LAUNCHER_ROWS || index >= self.count {
            return self.clear_hover();
        }
        if self.hovered_slot == Some(slot) {
            return false;
        }
        self.hovered_slot = Some(slot);
        true
    }

    /// Clears the transient pointer target. Keyboard selection is preserved.
    pub fn clear_hover(&mut self) -> bool {
        self.hovered_slot.take().is_some()
    }

    /// Window of result indices currently shown.
    #[must_use]
    pub fn window(&self) -> Range<usize> {
        self.first..self.first.saturating_add(LAUNCHER_ROWS).min(self.count)
    }

    /// Appends typed text. Returns false (no re-filter) for empty input.
    pub fn type_text(&mut self, model: &StartModel, text: &str) -> bool {
        self.assign_query(model, |query| {
            // The query is re-filtered and drawn on every key, so a pasted megabyte is cut at the
            // cap (on a character boundary); a full query ignores further input without a re-filter.
            let room = LAUNCHER_QUERY_MAX_CHARS.saturating_sub(query.chars().count());
            if text.is_empty() || room == 0 {
                return false;
            }
            match text.char_indices().nth(room) {
                Some((end, _)) => query.push_str(&text[..end]),
                None => query.push_str(text),
            }
            true
        })
    }

    /// Removes the last query character. Returns false when the query is already empty.
    pub fn backspace(&mut self, model: &StartModel) -> bool {
        self.assign_query(model, |query| query.pop().is_some())
    }

    /// Moves the selection by `delta` rows, clamped to the result range; the window follows it.
    pub fn move_by(&mut self, delta: isize) {
        if self.count == 0 {
            return;
        }
        self.selection.step(delta, self.count);
        self.follow_selection();
    }

    /// Moves the selection to result `index`, clamped to the last result; the window follows it.
    pub fn move_to(&mut self, index: usize) {
        if self.count == 0 {
            return;
        }
        self.selection.jump(index.min(self.count - 1), self.count);
        self.follow_selection();
    }

    fn follow_selection(&mut self) {
        let previous_first = self.first;
        let target = self.selected();
        if target < self.first {
            self.first = target;
        } else if target >= self.first.saturating_add(LAUNCHER_ROWS) {
            self.first = target.saturating_add(1).saturating_sub(LAUNCHER_ROWS);
        }
        if self.first != previous_first {
            self.hovered_slot = None;
        }
    }

    /// Moves the single selection to the visible row `slot` (pointer hover). Returns false
    /// when the selection is unchanged or the slot shows no result, so callers skip work.
    /// The window never scrolls: a hovered row is already visible.
    pub fn select_slot(&mut self, slot: usize) -> bool {
        slot < LAUNCHER_ROWS
            && self
                .first
                .checked_add(slot)
                .is_some_and(|index| self.selection.hover(index, self.count))
    }

    /// Application at result index `index`, in the same order the rows are shown.
    #[must_use]
    pub fn app_at<'a>(
        &self,
        model: &'a StartModel,
        index: usize,
    ) -> Option<&'a DesktopApplication> {
        let applications = model.applications();
        if !self.window().contains(&index) {
            return None;
        }
        self.order(model)
            .get(index)
            .and_then(|&application| applications.get(application))
    }

    /// Records a launch so it leads the empty-query list. The order is rebuilt here, once, so the
    /// next projection reads the cache instead of filtering the whole catalog again.
    pub fn note_launch(&mut self, model: &StartModel, id: &DesktopAppId) {
        self.recent.retain(|recent| recent != id);
        // Mirror `Recents::push`: drop over-long ids whole so the in-memory
        // list (and its order-cache clones) never holds what the store drops.
        if id.as_str().len() <= crate::recents::MAX_RECENT_ID_BYTES {
            self.recent.insert(0, id.clone());
        }
        self.recent.truncate(RECENT_LIMIT);
        self.persist_recents();
        let indices = ordered_indices(model, &self.query, &self.recent);
        self.count = indices.len();
        self.order = Some(OrderCache {
            generation: model.generation(),
            query: self.query.clone(),
            recent: self.recent.clone(),
            indices,
        });
    }

    fn load_recents(&mut self) {
        if self.recents_loaded {
            return;
        }
        self.recents_loaded = true;
        self.recents_path = if cfg!(test) {
            None
        } else {
            crate::recents::default_path()
        };
        let Some(path) = self.recents_path.as_ref() else {
            return;
        };
        let stored = crate::recents::Recents::load(path);
        self.recent = stored
            .items
            .iter()
            .map(|id| DesktopAppId::new(id.clone()))
            .take(RECENT_LIMIT)
            .collect();
    }

    fn persist_recents(&self) {
        let Some(path) = self.recents_path.clone() else {
            return;
        };
        let mut stored = crate::recents::Recents::default();
        for id in self.recent.iter().take(RECENT_LIMIT).rev() {
            stored.push(id.as_str());
        }
        enqueue_recents_save(path, stored);
    }

    /// Result order for the current query. Uses the cache filled by `refresh` while the
    /// query and model generation still match; otherwise filters again without caching.
    fn order<'c>(&'c self, model: &StartModel) -> Cow<'c, [usize]> {
        match &self.order {
            Some(cache) if cache.matches(model.generation(), &self.query, &self.recent) => {
                Cow::Borrowed(cache.indices.as_slice())
            }
            _ => Cow::Owned(ordered_indices(model, &self.query, &self.recent)),
        }
    }

    /// The sole launcher-query mutation path: every edit goes through here so
    /// `requery` rebuilds (or revalidates) the [`OrderCache`], whose key is
    /// (model generation, query, recents snapshot). The model is only borrowed
    /// here, so its own `set_query` cannot be used; `filter_indices` instead
    /// takes this raw query as an ad-hoc needle, normalizes it once, and keys
    /// its internal cache by (generation, normalized needle, category) — so
    /// bypassing the model's stored query neither stales that cache nor
    /// normalizes twice. Returns false without requerying when `edit` declines.
    fn assign_query(&mut self, model: &StartModel, edit: impl FnOnce(&mut String) -> bool) -> bool {
        if !edit(&mut self.query) {
            return false;
        }
        self.requery(model);
        true
    }

    fn requery(&mut self, model: &StartModel) {
        self.selection.reset();
        self.hovered_slot = None;
        self.first = 0;
        self.refresh(model);
        // A typed query highlights the top result, as Kickoff does, so the row Enter launches is
        // the one drawn highlighted. An empty query (open, or cleared) keeps no highlight.
        if !self.query.trim().is_empty() {
            self.selection.jump(0, self.count);
        }
    }

    fn refresh(&mut self, model: &StartModel) {
        // Same application set and query: the cached order already is the result list, so a
        // reopen reuses it instead of rescanning every indexed entry and allocating a fresh
        // index vector. Keeping the epoch also keeps in-flight launcher icon requests valid.
        let cached = self.order.take();
        if cached
            .as_ref()
            .is_some_and(|cache| cache.matches(model.generation(), &self.query, &self.recent))
        {
            if let Some(cache) = &cached {
                self.count = cache.indices.len();
            }
            self.order = cached;
            return;
        }
        let indices = ordered_indices(model, &self.query, &self.recent);
        // A query edit that keeps the same rows in the same order is not a new result list:
        // bumping the epoch would drop in-flight icon results for rows that did not move and
        // re-request every visible icon. Only a changed row set invalidates the bindings.
        let rows_changed = cached
            .as_ref()
            .is_none_or(|cache| cache.generation != model.generation() || cache.indices != indices);
        self.count = indices.len();
        self.order = Some(OrderCache {
            generation: model.generation(),
            query: self.query.clone(),
            recent: self.recent.clone(),
            indices,
        });
        // The launcher owns its own epoch, so typing here never stales the Start submenu's icons.
        if rows_changed {
            crate::async_projection::bump_launcher_view_epoch();
        }
    }

    /// Row offset of the single selection highlight inside the visible window.
    #[must_use]
    pub fn highlight_y(&self) -> f32 {
        let selected = self.selected();
        ((selected - self.first.min(selected)) as i32 * LAUNCHER_ROW_HEIGHT) as f32
    }

    /// Moves only the keyboard-selection highlight node, without rewriting row labels or icons.
    pub fn project_highlight(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        document.visible("launcher-highlight", self.selection.highlighted().is_some())?;
        document.position("launcher-highlight", 0.0, self.highlight_y())
    }

    /// Window start and highlighted index, captured before a keyboard move so
    /// [`Self::project_move`] can tell whether the visible rows scrolled.
    #[must_use]
    pub fn view_marker(&self) -> (usize, Option<usize>) {
        (self.first, self.selection.highlighted())
    }

    /// Projects a keyboard move that did not scroll the window: only the highlight node and the
    /// `aria-selected` of the row that lost and the row that gained the selection change.
    /// Returns false when the window scrolled, so the caller falls back to the full projection.
    pub fn project_move(
        &self,
        document: &mut impl UiDocumentAccess,
        before: (usize, Option<usize>),
    ) -> Result<bool, String> {
        if before.0 != self.first {
            return Ok(false);
        }
        let window = self.window();
        let mut row_id = String::new();
        for (index, selected) in [(before.1, "false"), (self.selection.highlighted(), "true")] {
            let Some(index) = index.filter(|index| window.contains(index)) else {
                continue;
            };
            row_id.clear();
            let _ = write!(row_id, "launcher-row-{}", index - self.first + 1);
            document.attribute(&row_id, "aria-selected", selected)?;
        }
        self.project_highlight(document)?;
        Ok(true)
    }

    /// Projects the pointer-only highlight without mutating keyboard selection.
    pub fn project_hover(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        document.visible("launcher-hover", self.hovered_slot.is_some())?;
        document.position(
            "launcher-hover",
            0.0,
            self.hovered_slot.unwrap_or_default() as f32 * LAUNCHER_ROW_HEIGHT as f32,
        )
    }

    /// Writes rows, labels, icons, the selection highlight and the query line
    /// at the icon size recorded on this state.
    pub fn project(
        &self,
        document: &mut impl UiDocumentAccess,
        model: &StartModel,
        loader: Option<&mut IconLoader>,
    ) -> Result<(), String> {
        self.project_at(document, model, loader, self.icon_device_px)
    }

    /// Writes rows, labels, icons, the selection highlight and the query line,
    /// requesting row icons at `icon_device_px` device pixels.
    pub fn project_at(
        &self,
        document: &mut impl UiDocumentAccess,
        model: &StartModel,
        mut loader: Option<&mut IconLoader>,
        icon_device_px: u32,
    ) -> Result<(), String> {
        let apps = self.order(model);
        let applications = model.applications();
        let window = self.window();
        document.text_ref(
            "launcher-query-label",
            if self.query.is_empty() {
                "Search..."
            } else {
                self.query.as_str()
            },
        )?;
        document.visible("launcher-empty", apps.is_empty())?;
        self.project_highlight(document)?;
        self.project_hover(document)?;
        // WAI-ARIA 1.2 listbox of options; the selected option carries aria-selected="true".
        // Precedent: .vendor has no ARIA listbox code, so the choice follows the APG listbox pattern.
        document.attribute("launcher-list", "role", "listbox")?;
        // The node ids are fixed per slot; reuse three buffers instead of building three
        // `String`s per row on every projection (typing projects once per keystroke).
        let (mut row_id, mut label_id, mut icon_id) = (String::new(), String::new(), String::new());
        let selected_index = self.selection.highlighted();
        for slot in 0..LAUNCHER_ROWS {
            let row = slot + 1;
            row_id.clear();
            let _ = write!(row_id, "launcher-row-{row}");
            label_id.clear();
            let _ = write!(label_id, "launcher-row-{row}-label");
            icon_id.clear();
            let _ = write!(icon_id, "launcher-row-{row}-icon");
            let index = window.start + slot;
            let selected = index < window.end && Some(index) == selected_index;
            document.attribute(&row_id, "role", "option")?;
            document.attribute(
                &row_id,
                "aria-selected",
                if selected { "true" } else { "false" },
            )?;
            if let Some(application) = apps
                .get(index)
                .filter(|_| index < window.end)
                .map(|&app_index| &applications[app_index])
            {
                document.text_ref(&label_id, &application.name)?;
                document.visible(&row_id, true)?;
                document.visible(&icon_id, true)?;
                crate::async_projection::schedule_visible(
                    document,
                    &icon_id,
                    &mut loader.as_deref_mut(),
                    IconTarget::LauncherSlot(slot as u8),
                    &application.icon_name,
                    icon_device_px,
                    icon_device_px,
                )?;
            } else {
                document.text(&label_id, String::new())?;
                document.visible(&row_id, false)?;
                document.visible(&icon_id, false)?;
            }
        }
        Ok(())
    }
}

/// Result indices (into `model.applications()`) for a query. An empty query lists recent
/// launches first, then every app in alpha order. A non-empty query keeps search rank as the
/// primary key; within an equal rank, recently launched apps come first (most recent first),
/// and the rest keep the search's name/id order.
fn ordered_indices(model: &StartModel, query: &str, recent: &[DesktopAppId]) -> Vec<usize> {
    if !query.trim().is_empty() {
        let ranked =
            model.filter_indices_ranked(flamewm_shell_core::start_menu::StartCategory::All, query);
        if recent.is_empty() {
            return ranked.into_iter().map(|(index, _)| index).collect();
        }
        let applications = model.applications();
        let mut keyed: Vec<((u8, usize), usize, usize)> = ranked
            .into_iter()
            .map(|(index, rank)| {
                let recent_position = recent
                    .iter()
                    .position(|id| &applications[index].id == id)
                    .unwrap_or(usize::MAX);
                (rank, recent_position, index)
            })
            .collect();
        // Stable sort: equal (rank, recency) keeps the search's name/id order.
        keyed.sort_by_key(|&(rank, recent_position, _)| (rank, recent_position));
        return keyed.into_iter().map(|(_, _, index)| index).collect();
    }
    let applications = model.applications();
    let all = model.sorted_order();
    // No recents: the result is the sorted order itself, no catalog scan needed.
    if recent.is_empty() {
        return all.to_vec();
    }
    // One pass over the sorted order remembers the first index of each recent app;
    // a second pass appends everything else. `recent` holds at most RECENT_LIMIT
    // ids, so membership in the found indices stays a short integer scan, and the
    // result needs a single allocation instead of a rest list plus a copy of it.
    // The scan stops once every recent app has been found: later entries cannot
    // change any slot (first index wins).
    let mut recent_slots: Vec<Option<usize>> = vec![None; recent.len()];
    let mut found = 0usize;
    for index in all.iter().copied() {
        if let Some(slot) = recent.iter().position(|id| &applications[index].id == id) {
            if recent_slots[slot].is_none() {
                recent_slots[slot] = Some(index);
                found += 1;
                if found == recent.len() {
                    break;
                }
            }
        }
    }
    let mut ordered: Vec<usize> = Vec::with_capacity(all.len());
    ordered.extend(recent_slots.iter().flatten().copied());
    ordered.extend(
        all.iter()
            .copied()
            .filter(|index| !recent_slots.contains(&Some(*index))),
    );
    ordered
}

/// Parsed typed-key payload `modifiers | key | text`, as the shell receives `__flamewm.ui.key`.
#[must_use]
pub fn parse_typed_key(payload: &str) -> Option<(&str, &str)> {
    let mut fields = payload.splitn(3, KEY_PAYLOAD_SEPARATOR);
    let modifiers = fields.next()?;
    let key = fields.next().filter(|key| !key.is_empty())?;
    Some((modifiers, key))
}

/// Selection delta for a navigation key: Up/Down, or Ctrl+K / Ctrl+J. Start uses this too.
#[must_use]
pub fn navigation_delta(modifiers: &str, key: &str) -> Option<isize> {
    let ctrl = flamewm_api::chord::chord_tokens(modifiers).any(|modifier| modifier == "Ctrl");
    match key {
        "Up" => Some(-1),
        "Down" => Some(1),
        "k" | "K" if ctrl => Some(-1),
        "j" | "J" if ctrl => Some(1),
        _ => None,
    }
}

/// One launcher list movement. Results are a single column, so there is no horizontal move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherMove {
    /// Relative step, clamped to the result range (no wrap), as Up/Down.
    By(isize),
    /// Absolute result index, clamped to the last result (`End` passes `usize::MAX`).
    To(usize),
}

/// Movement for a typed key while the launcher is open. Left/Right, and any unlisted key, return
/// None: the launcher consumes them without moving the selection or editing the query.
#[must_use]
pub fn launcher_move(modifiers: &str, key: &str) -> Option<LauncherMove> {
    if let Some(delta) = navigation_delta(modifiers, key) {
        return Some(LauncherMove::By(delta));
    }
    let shift = flamewm_api::chord::chord_tokens(modifiers).any(|modifier| modifier == "Shift");
    match key {
        "Tab" if shift => Some(LauncherMove::By(-1)),
        "Tab" => Some(LauncherMove::By(1)),
        "ISO_Left_Tab" => Some(LauncherMove::By(-1)),
        "Page_Up" => Some(LauncherMove::By(-(LAUNCHER_ROWS as isize))),
        "Page_Down" => Some(LauncherMove::By(LAUNCHER_ROWS as isize)),
        "Home" => Some(LauncherMove::To(0)),
        "End" => Some(LauncherMove::To(usize::MAX)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_a_listbox_of_options_with_the_selected_row_marked() {
        use crate::test_recorder::{NullDocument, Recording};
        let mut state = LauncherState::default();
        state.open(&model());
        state.move_to(1);
        let mut inner = NullDocument;
        let mut document = Recording::new(&mut inner);
        state
            .project(&mut document, &model(), None)
            .expect("launcher projects");
        let recorded = &document.recorded;
        assert_eq!(recorded.attribute("launcher-list", "role"), Some("listbox"));
        assert_eq!(recorded.attribute("launcher-row-1", "role"), Some("option"));
        assert_eq!(
            recorded.attribute("launcher-row-1", "aria-selected"),
            Some("false")
        );
        assert_eq!(
            recorded.attribute("launcher-row-2", "aria-selected"),
            Some("true")
        );
    }

    #[test]
    fn refit_is_needed_only_when_shown_rows_or_padding_change() {
        let mut state = LauncherState::default();
        state.count = LAUNCHER_ROWS + 5;
        assert!(state.note_fit(None));
        state.count = LAUNCHER_ROWS;
        assert!(!state.note_fit(None), "same shown rows");
        state.count = 2;
        assert!(state.note_fit(None));
        assert!(state.note_fit(Some(8.0)));
        state.forget_fit();
        assert!(state.note_fit(Some(8.0)));
    }

    #[test]
    fn activation_claims_once_per_open() {
        let mut state = LauncherState::default();
        assert!(!state.claim_activation(), "closed launcher cannot launch");
        state.open(&model());
        assert!(state.claim_activation(), "first Enter launches");
        assert!(
            !state.claim_activation(),
            "second Enter in the same open is a no-op"
        );
        state.open(&model());
        assert!(state.claim_activation(), "reopening re-arms the launcher");
    }

    #[test]
    fn navigation_accepts_arrows_and_ctrl_jk_only() {
        assert_eq!(navigation_delta("", "Up"), Some(-1));
        assert_eq!(navigation_delta("", "Down"), Some(1));
        assert_eq!(navigation_delta("Ctrl", "k"), Some(-1));
        assert_eq!(navigation_delta("Ctrl", "j"), Some(1));
        assert_eq!(navigation_delta("", "k"), None, "plain letters are text");
        assert_eq!(navigation_delta("Shift", "j"), None);
    }

    #[test]
    fn launcher_keys_map_to_column_list_movement() {
        assert_eq!(launcher_move("", "Down"), Some(LauncherMove::By(1)));
        assert_eq!(launcher_move("", "Tab"), Some(LauncherMove::By(1)));
        assert_eq!(launcher_move("Shift", "Tab"), Some(LauncherMove::By(-1)));
        assert_eq!(
            launcher_move("Shift", "ISO_Left_Tab"),
            Some(LauncherMove::By(-1))
        );
        assert_eq!(launcher_move("", "Page_Down"), Some(LauncherMove::By(8)));
        assert_eq!(launcher_move("", "Page_Up"), Some(LauncherMove::By(-8)));
        assert_eq!(launcher_move("", "Home"), Some(LauncherMove::To(0)));
        assert_eq!(launcher_move("", "End"), Some(LauncherMove::To(usize::MAX)));
        // One column: Left/Right never move the selection, and the query has no caret to move.
        assert_eq!(launcher_move("", "Left"), None);
        assert_eq!(launcher_move("", "Right"), None);
        assert_eq!(
            launcher_move("", "Escape"),
            None,
            "Escape stays with the generic close path"
        );
    }

    #[test]
    fn home_end_jump_and_follow_the_window() {
        let mut state = LauncherState::default();
        state.count = 20;
        state.move_to(usize::MAX);
        assert_eq!(state.selected(), 19, "End clamps to the last result");
        assert_eq!(state.window(), 12..20);
        state.move_to(0);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.window(), 0..LAUNCHER_ROWS);
        let mut empty = LauncherState::default();
        empty.move_to(0);
        assert_eq!(empty.selected(), 0);
        assert_eq!(empty.window(), 0..0);
    }

    #[test]
    fn typed_key_payload_splits_modifiers_key_and_text() {
        let payload = "Ctrl|j|";
        let joined = payload.replace('|', &KEY_PAYLOAD_SEPARATOR.to_string());
        assert_eq!(parse_typed_key(&joined), Some(("Ctrl", "j")));
        assert_eq!(parse_typed_key("no-separators"), None);
    }

    #[test]
    fn window_follows_selection_and_stays_clamped() {
        let mut state = LauncherState::default();
        state.count = 20;
        state.move_by(-1);
        assert_eq!(state.selected(), 0, "clamped at the top");
        state.move_by(LAUNCHER_ROWS as isize);
        assert_eq!(state.selected(), LAUNCHER_ROWS);
        assert_eq!(state.window(), 1..LAUNCHER_ROWS + 1, "scrolled by one row");
        state.move_by(100);
        assert_eq!(state.selected(), 19, "clamped at the bottom");
        assert_eq!(state.window(), 12..20);
    }

    #[test]
    fn hover_moves_the_single_selection_and_arrows_continue_from_it() {
        let mut state = LauncherState::default();
        state.count = 20;
        assert!(
            state.select_slot(3),
            "hovering another row changes selection"
        );
        assert_eq!(state.selected(), 3);
        assert_eq!(state.highlight_y(), (3 * LAUNCHER_ROW_HEIGHT) as f32);
        assert!(!state.select_slot(3), "same row again is a no-op");
        state.move_by(1);
        assert_eq!(
            state.selected(),
            4,
            "arrow key continues from the hovered row"
        );
        assert_eq!(state.highlight_y(), (4 * LAUNCHER_ROW_HEIGHT) as f32);
    }

    #[test]
    fn hover_keeps_the_window_and_ignores_empty_slots() {
        let mut state = LauncherState::default();
        state.count = 3;
        assert!(
            !state.select_slot(5),
            "slot past the result count is ignored"
        );
        assert_eq!(state.selected(), 0);
        assert!(state.select_slot(2));
        assert_eq!(
            state.window(),
            0..3,
            "hover inside the window does not scroll"
        );
    }

    #[test]
    fn hover_on_a_scrolled_window_maps_slot_to_absolute_index() {
        let mut state = LauncherState::default();
        state.count = 20;
        // First arrow from no selection lands on row 0; the next step scrolls by one row.
        state.move_by(1);
        state.move_by(LAUNCHER_ROWS as isize);
        assert_eq!(state.window(), 1..LAUNCHER_ROWS + 1);
        assert!(state.select_slot(0));
        assert_eq!(state.selected(), 1, "slot 0 is the first visible row");
        assert_eq!(state.highlight_y(), 0.0);
    }

    #[test]
    fn pointer_leave_clears_hover_and_next_arrow_starts_at_top() {
        let mut state = LauncherState::default();
        state.count = 20;
        state.select_slot(3);
        assert!(state.leave(), "leave drops the hover highlight");
        assert!(!state.leave(), "second leave is a no-op");
        assert_eq!(state.selection.highlighted(), None);
        state.move_by(5);
        assert_eq!(state.selected(), 0, "first arrow after leave picks row 0");
    }

    #[test]
    fn empty_result_set_never_moves_selection() {
        let mut state = LauncherState::default();
        state.move_by(3);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.window(), 0..0);
    }

    #[test]
    fn typing_highlights_the_top_result_that_enter_launches() {
        let model = model();
        let mut state = LauncherState::default();
        state.open(&model);
        assert_eq!(
            state.selection.highlighted(),
            None,
            "an empty query shows no highlight"
        );
        assert!(state.type_text(&model, "a"));
        assert_eq!(state.selection.highlighted(), Some(0));
        assert_eq!(
            state.app_at(&model, state.selected()).unwrap().name,
            "Alpha"
        );
        state.move_by(1);
        assert_eq!(state.selected(), 1, "Down continues from the top result");
        assert!(state.backspace(&model));
        assert_eq!(
            state.selection.highlighted(),
            None,
            "clearing the query removes the highlight again"
        );
    }

    fn app(id: &str, name: &str) -> DesktopApplication {
        DesktopApplication {
            id: DesktopAppId::new(id),
            name: name.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: String::new(),
            categories: Vec::new(),
        }
    }

    fn model() -> StartModel {
        StartModel::new(vec![
            app("beta.desktop", "Beta"),
            app("alpha.desktop", "Alpha"),
            app("gamma.desktop", "Gamma Editor"),
        ])
    }

    #[test]
    fn cached_order_follows_each_query_and_matches_uncached_filter() {
        let model = model();
        let mut state = LauncherState::default();
        state.open(&model);
        assert_eq!(state.count(), 3);
        assert_eq!(
            state.app_at(&model, 0).unwrap().name,
            "Alpha",
            "alpha order"
        );

        assert!(state.type_text(&model, "editor"));
        assert_eq!(state.count(), 1);
        assert_eq!(state.app_at(&model, 0).unwrap().name, "Gamma Editor");
        assert_eq!(
            &*state.order(&model),
            ordered_indices(&model, "editor", &[]).as_slice(),
            "cache equals an uncached filter"
        );
        assert!(state.app_at(&model, 1).is_none());
    }

    #[test]
    fn recent_launch_breaks_equal_rank_ties_in_a_query() {
        let model = StartModel::new(vec![
            app("editor-a.desktop", "Editor A"),
            app("editor-b.desktop", "Editor B"),
        ]);
        let name_at = |indices: &[usize], position: usize| {
            model.applications()[indices[position]].name.clone()
        };
        assert_eq!(
            name_at(ordered_indices(&model, "editor", &[]).as_slice(), 0),
            "Editor A",
            "without recents the name order holds"
        );
        let recent = [DesktopAppId::new("editor-b.desktop")];
        assert_eq!(
            name_at(ordered_indices(&model, "editor", &recent).as_slice(), 0),
            "Editor B",
            "the recent launch wins an equal-rank tie"
        );
    }

    #[test]
    fn better_rank_beats_a_recent_launch_in_a_query() {
        let model = StartModel::new(vec![
            app("editor-a.desktop", "Editor A"),
            app("credit.desktop", "Credit Tool"),
        ]);
        let recent = [DesktopAppId::new("credit.desktop")];
        let indices = ordered_indices(&model, "edit", &recent);
        assert_eq!(
            model.applications()[indices[0]].name,
            "Editor A",
            "a prefix match outranks a substring match even when the substring app is recent"
        );
    }

    #[test]
    fn replaced_application_set_bypasses_stale_cache() {
        let mut model = model();
        let mut state = LauncherState::default();
        state.open(&model);
        let before = model.generation();
        model.replace_applications(vec![app("zeta.desktop", "Zeta")]);
        assert_ne!(
            model.generation(),
            before,
            "replacement bumps the generation"
        );
        assert_eq!(
            state.app_at(&model, 0).unwrap().name,
            "Zeta",
            "stale indices are not used after the model changed"
        );
    }

    #[test]
    fn launch_reorders_the_cached_empty_query_list() {
        let model = model();
        let mut state = LauncherState::default();
        state.open(&model);
        state.note_launch(&model, &DesktopAppId::new("gamma.desktop"));
        assert_eq!(state.app_at(&model, 0).unwrap().name, "Gamma Editor");
        assert_eq!(state.app_at(&model, 1).unwrap().name, "Alpha");
        assert_eq!(
            &*state.order(&model),
            ordered_indices(&model, "", &state.recent).as_slice(),
            "rebuilt cache equals an uncached filter"
        );
        assert_eq!(state.count(), model.applications().len());
    }

    #[test]
    fn launch_history_is_most_recent_first_and_bounded() {
        let model = model();
        let mut state = LauncherState::default();
        for index in 0..(RECENT_LIMIT + 3) {
            state.note_launch(&model, &DesktopAppId::new(format!("app-{index}.desktop")));
        }
        assert_eq!(state.recent.len(), RECENT_LIMIT);
        assert_eq!(
            state.recent[0].as_str(),
            format!("app-{}.desktop", RECENT_LIMIT + 2)
        );
        state.note_launch(&model, &DesktopAppId::new("app-4.desktop"));
        assert_eq!(state.recent[0].as_str(), "app-4.desktop");
        assert_eq!(
            state
                .recent
                .iter()
                .filter(|id| id.as_str() == "app-4.desktop")
                .count(),
            1
        );
    }

    #[test]
    fn typed_plus_key_survives_the_payload_and_the_modifier_parse() {
        // `Ctrl++` arrives as modifiers "Ctrl", key "+". The key field is never split on `+`.
        let payload = "Ctrl\u{1f}+\u{1f}+";
        let (modifiers, key) = parse_typed_key(payload).expect("typed key parses");
        assert_eq!((modifiers, key), ("Ctrl", "+"));
        assert_eq!(navigation_delta(modifiers, key), None);
        assert_eq!(
            launcher_move("Ctrl+Shift", "Tab"),
            Some(LauncherMove::By(-1))
        );
        assert_eq!(launcher_move("", "Tab"), Some(LauncherMove::By(1)));
        assert_eq!(navigation_delta("Ctrl+", "j"), Some(1));
    }
}
