//! Session, selection and verb/confirm state transitions for the finder window.

use super::*;

/// How many superseded match pools `hits_history` keeps for widening edits.
const HITS_HISTORY_LIMIT: usize = 8;

/// Total positions retained across `hits_history`, on top of the pool count above. Each pool
/// holds at most one position per indexed entry, so eight near-maximal pools would otherwise
/// retain roughly eight index-sized pools (~16 MiB of `usize`) beside the current pool. Capping
/// the total at one maximal pool bounds history to about one pool while keeping typical smaller
/// pools: the newest pool always fits alone and is never evicted, so widening reuse for recent
/// edits survives; only the oldest pools, least likely to cover a widened query, are dropped.
const HITS_HISTORY_TOTAL_LIMIT: usize = index::MAX_ENTRIES;

/// Canonical cache key for a parsed query: length-prefixed terms, types and scope.
///
/// `Query::parse` collapses whitespace runs, lowercases terms and `type:` values, drops empty
/// filters and keeps only the last `in:` scope, so spelling edits that parse alike (`a  b` vs
/// `a b`, `FOO` vs `foo`) share a key. Ranking is also order-insensitive where the derived
/// `PartialEq` on `Query` is not: term scores are summed (`score`) and `type:` filters are a
/// set membership test (`passes_filters`), so term order, type order and repeated `type:`
/// filters do not affect hits. Sorting terms and de-duplicating types makes the key cover
/// every result-relevant field and nothing else; repeated terms are kept because each one
/// adds its score again.
fn query_cache_key(query: &Query) -> String {
    let mut key = String::new();
    let mut push = |tag: u8, value: &str| {
        key.push(tag as char);
        key.push_str(&value.len().to_string());
        key.push(':');
        key.push_str(value);
    };
    let mut terms: Vec<&str> = query.terms.iter().map(String::as_str).collect();
    terms.sort_unstable();
    for term in terms {
        push(b't', term);
    }
    let mut types: Vec<&str> = query.types.iter().map(String::as_str).collect();
    types.sort_unstable();
    types.dedup();
    for ext in types {
        push(b'y', ext);
    }
    if let Some(scope) = &query.scope {
        push(b's', scope);
    }
    key
}

impl Finder {
    pub(super) fn new(
        home: String,
        index: Shared,
        theme: SettingsSnapshot,
        pid_file: PathBuf,
        rank_loader: rank::Loader,
    ) -> Self {
        let palette = Palette::for_theme(&theme);
        let mut app = Self {
            home,
            index,
            walking: true,
            query: String::new(),
            parsed: Query::default(),
            hits: Hits::default(),
            hits_query: String::new(),
            hits_parsed: Query::default(),
            hits_matches: Arc::default(),
            hits_history: Vec::new(),
            hits_revision: 0,
            // No real index predates the epoch, so the first rerank always ranks.
            hits_now: -1,
            selected: 0,
            first: 0,
            navigating: false,
            placeholder: 0,
            overlay: Overlay::None,
            preview: None,
            preview_offset: 0,
            preview_loader: preview::Loader::default(),
            rank_loader,
            grid: false,
            groups: Vec::new(),
            groups_revision: 0,
            theme,
            palette,
            pid_file,
            last_click: None,
            apps: Vec::new(),
            answer: None,
            app_hits: Vec::new(),
            actions: Vec::new(),
            logout: false,
            pending: None,
            verbs: &[],
            verb: 0,
            frecency: quick::Frecency::default(),
            frecency_file: None,
            frecency_writer: quick::FrecencyWriter::default(),
            frecency_ready: false,
            apps_revision: 0,
            frecency_revision: 0,
            quick_key: None,
            list_revision: 0,
            rows_key: None,
            row_keys: std::array::from_fn(|_| None),
            selection_key: None,
            selection_text: String::new(),
            status_key: None,
        };
        app.refresh();
        app
    }

    pub(super) fn view(&self) -> std::sync::RwLockReadGuard<'_, Index> {
        self.index.read()
    }

    pub(super) fn refresh(&mut self) {
        self.rerank();
        self.selected = 0;
        self.first = 0;
        if self.overlay == Overlay::Preview {
            self.refresh_preview();
        }
    }

    /// Recomputes the results for the current query, keeping the selection where it is. The scan runs
    /// on the ranking worker (see `rank`): this only asks for it, and `accept_ranked` applies the
    /// answer. Quick rows are cheap, so they are rebuilt here at once.
    pub(super) fn rerank(&mut self) {
        self.parsed = Query::parse(&self.query, &self.home);
        let now = now_secs();
        let files = palette::mode(&self.query) == Mode::Files;
        let mut list_changed = false;
        // Key on the parsed query, not the raw text: `Query::parse` splits on whitespace runs and
        // lowercases terms, so edits that only change internal whitespace, trim, case or filter
        // spelling parse identically and rank identically. The key alone decides reuse, because
        // derived `Query` equality is stricter (term order, repeated `type:` filters).
        let parsed_key = query_cache_key(&self.parsed);
        if files {
            let revision = self.view().revision;
            // Reuse the applied ranking when the query, the index and the second are unchanged. The
            // recency tiers (`search::recency_bonus`) switch at arbitrary second offsets, not at day
            // boundaries, so a day-granular key would keep a stale tier. An answer still in flight
            // was for an older state, so it is dropped rather than left to land over these results.
            let reused = revision == self.hits_revision
                && now == self.hits_now
                && self.hits_query == parsed_key;
            if reused {
                self.rank_loader.cancel();
            } else {
                let stamp = rank::Stamp {
                    key: parsed_key,
                    revision,
                    now,
                };
                let pool = self.reusable_pool(revision);
                self.rank_loader.request(stamp, self.parsed.clone(), pool);
            }
        } else {
            self.rank_loader.cancel();
            list_changed |= self.hits != Hits::default();
            self.hits = Hits::default();
            self.hits_matches = Arc::default();
            self.hits_history.clear();
            // The cached ranking was dropped above; a later return to files mode must not
            // reuse it, even for the same text in the same second.
            self.hits_revision = u64::MAX;
            self.hits_query.clear();
            self.hits_parsed = Query::default();
        }
        let quick = files && !self.query.trim().is_empty();
        let inputs = QuickInputs {
            apps_revision: self.apps_revision,
            frecency_revision: self.frecency_revision,
            now,
            logout: self.logout,
            frecency_ready: self.frecency_ready,
        };
        // Calculator, application and action rows depend only on the query and these inputs, so
        // a burst of watcher or worker messages for the same text reuses them.
        let cached = self
            .quick_key
            .as_ref()
            .map(|(query, cached_inputs)| (query.as_str(), *cached_inputs));
        if !quick_rows_current(cached, &self.query, inputs) {
            let answer = quick.then(|| quick::calculate(&self.query)).flatten();
            // Applications rank only once the launch-frequency table is in, so no row is ordered
            // by an empty table that is about to change.
            let app_hits = if quick && self.frecency_ready {
                quick::rank_apps(&self.apps, &self.query, &self.frecency, now)
            } else {
                Vec::new()
            };
            let actions = if quick {
                quick::actions_matching(&self.query, self.logout)
            } else {
                Vec::new()
            };
            list_changed |=
                answer != self.answer || app_hits != self.app_hits || actions != self.actions;
            self.answer = answer;
            self.app_hits = app_hits;
            self.actions = actions;
            self.quick_key = Some((self.query.clone(), inputs));
        }
        // Rows repaint only when something they show changed; see `paint::RowsKey`.
        if list_changed {
            self.list_revision += 1;
        }
        self.keep_selection_in_view();
    }

    /// Applies a ranking reply from the worker. Only the reply to the newest request is applied;
    /// an older one was superseded, so it is dropped. A failed scan releases the wait for its request
    /// and leaves the rows on screen, so Enter keeps working.
    pub(super) fn accept_ranked(&mut self, reply: rank::Reply) {
        let answer = match reply {
            rank::Reply::Ranked(answer) => answer,
            rank::Reply::Failed(generation) => {
                self.rank_loader.abandon(generation);
                return;
            }
        };
        if !self.rank_loader.accept(answer.generation) {
            return;
        }
        let rank::Answer {
            stamp,
            query,
            ranked,
            ..
        } = answer;
        let list_changed = self.hits != ranked.hits;
        if stamp.revision == self.hits_revision {
            // Retire the outgoing pool for widening edits, unless it answered the same query (a new
            // second), which would store a duplicate pool. Both sides are canonical keys
            // (`query_cache_key`), so a reordered or type-repeated query compares equal here.
            if !self.hits_parsed.is_empty() && self.hits_query != stamp.key {
                let past = self.hits_parsed.clone();
                let matches = std::mem::take(&mut self.hits_matches);
                self.hits_history.push((past, matches));
                while self.hits_history.len() > HITS_HISTORY_LIMIT {
                    self.hits_history.remove(0);
                }
                let mut total: usize = self.hits_history.iter().map(|(_, pool)| pool.len()).sum();
                while total > HITS_HISTORY_TOTAL_LIMIT && self.hits_history.len() > 1 {
                    total -= self.hits_history.remove(0).1.len();
                }
            }
        } else {
            // Pools name positions in the old index; a new revision invalidates them all.
            self.hits_history.clear();
        }
        self.hits = ranked.hits;
        self.hits_matches = Arc::new(ranked.matches);
        self.hits_parsed = query;
        self.hits_revision = stamp.revision;
        self.hits_now = stamp.now;
        self.hits_query = stamp.key;
        if list_changed {
            self.list_revision += 1;
        }
        self.keep_selection_in_view();
        if self.overlay == Overlay::Preview {
            self.refresh_preview();
        }
    }

    /// The matches a ranking of the current query may be limited to: the applied pool when the query
    /// only adds terms, else the newest retired pool that still narrows to it. `None` scans the whole
    /// index. Pools of another revision name other entries, so they are never offered.
    fn reusable_pool(&self, revision: u64) -> Option<Arc<Vec<usize>>> {
        if revision != self.hits_revision {
            return None;
        }
        // Typing only appends terms, so the previous matches are the candidate pool. A widening edit
        // (Backspace, deleted word) instead reuses the newest superseded pool that still narrows.
        if search::narrows(&self.hits_parsed, &self.parsed) {
            return Some(Arc::clone(&self.hits_matches));
        }
        self.hits_history
            .iter()
            .rev()
            .find(|(past, _)| search::narrows(past, &self.parsed))
            .map(|(_, matches)| Arc::clone(matches))
    }

    /// Clamps the selection to the rows that exist and keeps it inside the painted window. A watcher
    /// batch or a late app/frecency answer can shrink the list without a query edit (`refresh` resets
    /// the window; this path does not), so the rows never go blank while results exist above them.
    fn keep_selection_in_view(&mut self) {
        let len = self.item_count();
        self.selected = self.selected.min(len.saturating_sub(1));
        if self.selected < self.first {
            self.first = self.selected;
        } else if self.selected >= self.first + ROW_SLOTS {
            self.first = self.selected + 1 - ROW_SLOTS;
        }
    }

    /// Quick rows above the file results: calculator answer, applications, then system actions.
    pub(super) fn quick_count(&self) -> usize {
        usize::from(self.answer.is_some()) + self.app_hits.len() + self.actions.len()
    }

    /// Replaces the startup defaults with the live appearance; the next paint projects the colours.
    pub(super) fn accept_settings(&mut self, theme: SettingsSnapshot) {
        self.palette = Palette::for_theme(&theme);
        self.theme = theme;
    }

    pub(super) fn accept_session(&mut self, logout: bool) {
        self.logout = logout;
        self.rerank();
    }

    /// Cached files are shown but do not end the indexing state, since the fresh walk follows.
    pub(super) fn accept_cached(&mut self) {
        self.refresh();
    }

    pub(super) fn accept_apps(&mut self, apps: Vec<DesktopApplication>) {
        self.apps = apps;
        self.apps_revision += 1;
        // Application rows index into `apps`, so new contents repaint even at the same positions.
        self.list_revision += 1;
        self.refresh();
    }

    /// Adopts the launch-frequency table and ranks the applications with it.
    pub(super) fn accept_frecency(&mut self, frecency: quick::Frecency) {
        self.frecency = frecency;
        self.frecency_ready = true;
        self.frecency_revision += 1;
        self.rerank();
    }

    /// Adopts the recently used documents that missed the startup deadline and reranks with them.
    pub(super) fn accept_docs(&mut self, docs: Vec<String>) {
        self.index.write().set_docs(docs);
        self.rerank();
    }

    pub(super) fn launch_app(&mut self, position: usize) {
        let Some(app) = self.apps.get(position) else {
            return;
        };
        // The catalog path expands `%f`/`%u` field codes, wraps `Terminal=true` entries, applies
        // `Path=` and coalesces duplicate activations; `app.argv` is the raw tokenized `Exec`.
        // Resolution and coalescing run here so an unknown app still fails at once. The spawn,
        // which can wait on a locked browser wallet, runs on a worker; the worker reports failure.
        let job = match flamewm_applications::prepare_application_launch(
            &app.id,
            &ApplicationLaunchOptions::default(),
        ) {
            Ok(job) => job,
            Err(error) => {
                eprintln!("flamewm-finder: launch {} failed: {error}", app.id.as_str());
                return;
            }
        };
        if let Some(job) = job
            && let Err(error) = flamewm_applications::run_launch_in_background(job)
        {
            eprintln!("flamewm-finder: launch {} failed: {error}", app.id.as_str());
            return;
        }
        // Until the on-disk table has loaded, recording and saving would replace it with one row.
        if !self.frecency_ready {
            return;
        }
        self.frecency.record(app.id.as_str(), now_secs());
        self.frecency_revision += 1;
        if let Some(path) = &self.frecency_file {
            self.frecency_writer
                .save_later(self.frecency.clone(), path.clone());
        }
    }

    pub(super) fn run_quick_action(&self, action: &quick::SystemAction) {
        if let Err(error) = quick::run_action(action) {
            eprintln!("flamewm-finder: {} failed: {error}", action.label);
        }
    }

    pub(super) fn set_query(&mut self, query: String) {
        // A key that leaves the text unchanged (Backspace on an empty box, a control-only insert)
        // would rank and repaint for nothing.
        if query == self.query {
            return;
        }
        self.query = query;
        self.refresh();
    }

    /// Number of rows in the current view, without materializing the rows.
    pub(super) fn item_count(&self) -> usize {
        match palette::mode(&self.query) {
            Mode::Files => self.quick_count() + self.hits.indices.len(),
            Mode::Commands(filter) => palette::command_matches(&filter).len(),
            Mode::Scopes(filter) => palette::scope_choices(&self.home, &filter).len(),
        }
    }

    /// One row of the current view. A repaint of `ROW_SLOTS` rows allocates nothing for files,
    /// where the result list can hold thousands of rows.
    pub(super) fn item_at(&self, position: usize) -> Option<Item> {
        match palette::mode(&self.query) {
            Mode::Files => {
                let mut index = position;
                if let Some(answer) = &self.answer {
                    if index == 0 {
                        return Some(Item::Calc(answer.clone()));
                    }
                    index -= 1;
                }
                if let Some(&app) = self.app_hits.get(index) {
                    return Some(Item::App(app));
                }
                index = index.checked_sub(self.app_hits.len())?;
                if let Some(&action) = self.actions.get(index) {
                    return Some(Item::Action(action));
                }
                index = index.checked_sub(self.actions.len())?;
                self.hits
                    .indices
                    .get(index)
                    .map(|&entry| Item::Entry(entry))
            }
            Mode::Commands(filter) => palette::command_at(&filter, position).map(Item::Command),
            Mode::Scopes(filter) => palette::scope_choices(&self.home, &filter)
                .into_iter()
                .nth(position)
                .map(Item::Scope),
        }
    }

    pub(super) fn selected_item(&self) -> Option<Item> {
        self.item_at(self.selected)
    }

    /// True when results appear as tiles: always for the home view, and for results once the user
    /// has switched to the grid.
    /// Quick rows are list rows, so a query with quick rows always shows the list.
    pub(super) fn tiles_shown(&self) -> bool {
        palette::mode(&self.query) == Mode::Files
            && !self.hits.indices.is_empty()
            && self.quick_count() == 0
            && (self.grid || self.query.is_empty())
    }

    pub(super) fn ranked_entry<'a>(&self, view: &'a Index, position: usize) -> Option<&'a Entry> {
        if view.revision != self.hits_revision {
            return None;
        }
        view.entries.get(position)
    }

    pub(super) fn selected_entry(&self) -> Option<Entry> {
        // While the answer to the newest query is outstanding, the rows are from an older query, so
        // the selected row is not one the user is looking at for this query. Enter must not open it.
        if self.rank_loader.is_pending() {
            return None;
        }
        match self.selected_item()? {
            Item::Entry(position) => self.ranked_entry(&self.view(), position).cloned(),
            _ => None,
        }
    }

    /// Points the preview at the selected entry. The content is read by the preview worker, so this
    /// only issues a request; the shown preview is replaced when the answer arrives.
    fn refresh_preview(&mut self) {
        let entry = {
            let view = self.view();
            let entry = match self.selected_item() {
                Some(Item::Entry(position)) => self.ranked_entry(&view, position),
                _ => None,
            };
            entry.cloned()
        };
        match entry {
            None => {
                self.preview_loader.request(None);
                self.preview = None;
                self.preview_offset = 0;
            }
            Some(entry) => {
                if self
                    .preview
                    .as_ref()
                    .is_some_and(|(shown, _)| *shown == entry)
                {
                    return;
                }
                if self.preview_loader.request(Some(&entry)) {
                    self.preview = None;
                    self.preview_offset = 0;
                }
            }
        }
    }

    /// A preview worker answer. Stale answers, for an entry no longer selected, are dropped.
    pub(super) fn accept_preview(&mut self, generation: u64, entry: Entry, content: Preview) {
        if self.preview_loader.accept(generation, &entry) {
            self.preview = Some((entry, content));
            self.preview_offset = 0;
        }
    }

    pub(super) fn scroll_preview(&mut self, delta: isize) {
        let line_count = match &self.preview {
            Some((_, Preview::Text(lines))) => lines.len(),
            _ => return,
        };
        self.preview_offset = self
            .preview_offset
            .saturating_add_signed(delta)
            .min(line_count.saturating_sub(PREVIEW_SLOTS));
    }

    pub(super) fn select(&mut self, position: usize) {
        let len = self.item_count();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = position.min(len - 1);
        if self.selected < self.first {
            self.first = self.selected;
        } else if self.selected >= self.first + ROW_SLOTS {
            self.first = self.selected + 1 - ROW_SLOTS;
        }
        if self.overlay == Overlay::Preview {
            self.refresh_preview();
        }
    }

    pub(super) fn step(&mut self, delta: isize) {
        let target = self.selected.saturating_add_signed(delta);
        self.select(target);
    }

    /// Rows moved by Up and Down: one in the list, a grid row of tiles in tile view.
    pub(super) fn vertical_step(&self) -> isize {
        if self.tiles_shown() {
            isize::try_from(GRID_COLUMNS).unwrap_or(4)
        } else {
            1
        }
    }

    pub(super) fn accept_index(&mut self) {
        self.walking = false;
        self.refresh();
    }

    /// The live watcher changed the index: results update, the selection stays put, and an open
    /// duplicates list is recomputed because its positions may have moved.
    pub(super) fn accept_changes(&mut self) {
        self.rerank();
        match self.overlay {
            Overlay::Duplicates => self.refresh_groups(),
            Overlay::Preview => self.refresh_preview(),
            _ => {}
        }
    }

    fn refresh_groups(&mut self) {
        let (groups, revision) = {
            let view = self.view();
            if view.duplicates_revision == self.groups_revision {
                return;
            }
            (
                index::duplicate_groups(&view, DUPLICATE_SLOTS),
                view.duplicates_revision,
            )
        };
        self.groups = groups;
        self.groups_revision = revision;
    }

    /// Tab opens the actions for the selected file or app; Tab again closes the sheet.
    pub(super) fn toggle_verbs(&mut self) {
        if self.overlay == Overlay::Verbs {
            self.overlay = Overlay::None;
            return;
        }
        let subject = match self.selected_item() {
            Some(Item::Entry(_)) => verbs::Subject::File,
            Some(Item::App(_)) => verbs::Subject::App,
            _ => return,
        };
        self.verbs = verbs::for_subject(subject);
        self.verb = 0;
        self.overlay = Overlay::Verbs;
    }

    pub(super) fn move_verb(&mut self, delta: isize) {
        let last = self.verbs.len().saturating_sub(1);
        self.verb = self.verb.saturating_add_signed(delta).min(last);
    }

    /// Closes the sheet and runs the action in `slot`.
    pub(super) fn run_verb(&mut self, slot: usize) {
        let Some(verb) = self.verbs.get(slot).copied() else {
            return;
        };
        self.overlay = Overlay::None;
        match verb {
            verbs::Verb::Open | verbs::Verb::Launch => self.activate_selected(),
            verbs::Verb::Reveal => self.open_selected(true),
            verbs::Verb::Preview => self.toggle(Overlay::Preview),
            verbs::Verb::Details => self.toggle(Overlay::Details),
            verbs::Verb::Cancel => {}
            verbs::Verb::Confirm => {
                if let Some(action) = self.pending.take() {
                    self.run_quick_action(action);
                }
            }
        }
    }

    /// Tab's sheet or the confirm sheet is open; its rows take Up, Down and Enter.
    pub(super) fn sheet_open(&self) -> bool {
        matches!(self.overlay, Overlay::Verbs | Overlay::Confirm)
    }

    /// Asks before a session-ending action. The sheet starts on Cancel.
    pub(super) fn open_confirm(&mut self, action: &'static quick::SystemAction) {
        self.pending = Some(action);
        self.verbs = verbs::CONFIRM_VERBS;
        self.verb = 0;
        self.overlay = Overlay::Confirm;
    }

    pub(super) fn toggle(&mut self, overlay: Overlay) {
        if self.overlay == overlay {
            self.overlay = Overlay::None;
            return;
        }
        if overlay == Overlay::Preview {
            self.refresh_preview();
        }
        self.overlay = overlay;
    }

    pub(super) fn open_path(&self, target: &Path) {
        let mut command = Process::new("xdg-open");
        command.arg(target);
        if let Err(error) = flamewm_applications::spawn_reaped(&mut command) {
            eprintln!("flamewm-finder: open failed: {}: {error}", target.display());
        }
    }

    pub(super) fn open_selected(&self, reveal: bool) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let path = index::fs_path(&entry.path);
        let target = if reveal {
            path.parent()
                .map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
        } else {
            path
        };
        self.open_path(&target);
    }

    /// Enter: open a file, run a command, or write a folder scope into the search box.
    pub(super) fn activate_selected(&mut self) {
        match self.selected_item() {
            Some(Item::Entry(_)) => self.open_selected(false),
            Some(Item::Command(spec)) => self.run_command(spec.id),
            Some(Item::Scope(choice)) => self.set_query(choice.query),
            Some(Item::Calc(answer)) => self.set_query(answer.result),
            Some(Item::App(position)) => self.launch_app(position),
            Some(Item::Action(action)) if action.confirm => self.open_confirm(action),
            Some(Item::Action(action)) => self.run_quick_action(action),
            None => {}
        }
    }

    pub(super) fn run_command(&mut self, id: &str) {
        match id {
            "help" => self.overlay = Overlay::Help,
            "duplicates" => {
                self.refresh_groups();
                self.overlay = Overlay::Duplicates;
            }
            "setup" => self.overlay = Overlay::Setup,
            "grid" => {
                self.grid = !self.grid;
                self.set_query(String::new());
            }
            "home" => {
                let home = PathBuf::from(&self.home);
                self.open_path(&home);
            }
            "clear" => self.set_query(String::new()),
            _ => {}
        }
    }

    pub(super) fn quit(&self) -> ! {
        instance::release(&self.pid_file);
        std::process::exit(0)
    }
}

/// Inputs, besides the query text, of the calculator, application and action rows. Each setter
/// that changes one of them bumps or sets it: `accept_apps` (`apps_revision`), `accept_frecency`
/// and `launch_app` (`frecency_revision`), `accept_frecency` (`frecency_ready`), `accept_session`
/// (`logout`), and `rerank` supplies `now` (unix seconds, because the frecency bonus tiers switch
/// at arbitrary second offsets). `set_query` changes the query text itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct QuickInputs {
    pub(super) apps_revision: u64,
    pub(super) frecency_revision: u64,
    pub(super) now: i64,
    pub(super) logout: bool,
    pub(super) frecency_ready: bool,
}

/// True when the rows built for `cached` (query text and inputs) still hold for `query` and
/// `inputs`. A missing cache entry is never current. Edge whitespace is ignored: every quick
/// consumer trims its input (`calculate`, `rank_apps`, `actions_matching`), so a trim-only
/// edit rebuilds nothing and cannot bump the list revision.
pub(super) fn quick_rows_current(
    cached: Option<(&str, QuickInputs)>,
    query: &str,
    inputs: QuickInputs,
) -> bool {
    matches!(
        cached,
        Some((cached_query, cached_inputs))
            if cached_query.trim() == query.trim() && cached_inputs == inputs
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> QuickInputs {
        QuickInputs {
            apps_revision: 1,
            frecency_revision: 2,
            now: 20_000 * 86_400,
            logout: false,
            frecency_ready: true,
        }
    }

    #[test]
    fn identical_query_and_inputs_hit() {
        let cached = Some(("fire", inputs()));
        assert!(quick_rows_current(cached, "fire", inputs()));
    }

    #[test]
    fn empty_cache_misses() {
        assert!(!quick_rows_current(None, "fire", inputs()));
    }

    #[test]
    fn query_change_misses() {
        let cached = Some(("fir", inputs()));
        assert!(!quick_rows_current(cached, "fire", inputs()));
    }

    #[test]
    fn each_input_change_misses() {
        let base = inputs();
        let changed = [
            QuickInputs {
                apps_revision: 2,
                ..base
            },
            QuickInputs {
                frecency_revision: 3,
                ..base
            },
            // The next second of the same day: the day-granular key used to hit here.
            QuickInputs {
                now: base.now + 1,
                ..base
            },
            // A later time of day, crossing a 24 h tier boundary.
            QuickInputs {
                now: base.now + 86_400,
                ..base
            },
            QuickInputs {
                logout: true,
                ..base
            },
            QuickInputs {
                frecency_ready: false,
                ..base
            },
        ];
        for next in changed {
            assert!(!quick_rows_current(Some(("fire", base)), "fire", next));
        }
    }
}
