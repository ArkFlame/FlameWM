use super::super::*;

impl ExplorerApp {
    /// Reports and returns true when a file operation is already running; callers return early.
    pub(crate) fn refuse_if_busy(&mut self) -> bool {
        if self.busy {
            self.model.status = "File operation already in progress".into();
        }
        self.busy
    }

    /// The single selected folder entry, when the context menu is on an entry.
    pub(crate) fn selected_folder(&self) -> Option<PathBuf> {
        if self.model.tab().selected_paths.len() != 1 {
            return None;
        }
        let path = self.selected()?;
        self.model
            .tab()
            .entry_for_path(&path)
            .is_some_and(|entry| entry.directory)
            .then_some(path)
    }

    /// Folder that Open Terminal Here and Add Folder to Places act on: a right-clicked folder, else the current folder.
    pub(crate) fn target_directory(&self) -> PathBuf {
        if self.context_on_entry
            && let Some(folder) = self.selected_folder()
        {
            return folder;
        }
        self.model.tab().path().to_path_buf()
    }

    pub(crate) fn clear_search(&mut self) {
        self.model.tab_mut().set_search_rows(None);
        self.search_paths = None;
        self.search_running = false;
        if let Some(search) = self.search.as_mut() {
            search.cancel();
        }
    }

    pub(crate) fn start_search(&mut self, query: String) {
        if remote::is_remote(self.model.tab().path()) {
            self.clear_search();
            self.model.status = "Search is not available in remote folders yet".into();
            return;
        }
        if query.trim().is_empty() {
            self.clear_search();
            self.model.status = "Search cleared".into();
            return;
        }
        let root = self.model.tab().path().to_path_buf();
        // Re-committing the same query while its walk is still running would cancel it and start the same
        // tree walk again; keep the live job and its streamed results instead.
        if self.search_running
            && self.search_text == query
            && self.model.tab().path() == root.as_path()
        {
            return;
        }
        let same_root = self
            .search
            .as_ref()
            .is_some_and(|search| search.has_root(&root));
        let keep_hits = same_root
            && self.model.tab().search_rows().is_some_and(|rows| {
                crate::search::extends_query(&query, &self.search_text)
                    && rows.iter().all(|entry| entry.path.starts_with(&root))
            });
        if keep_hits {
            self.search_paths = self.model.tab_mut().edit_search_rows(|rows| {
                rows.retain(|entry| crate::search::name_matches(&entry.name, &query));
                rows.iter()
                    .map(|entry| entry.path.clone())
                    .collect::<std::collections::HashSet<PathBuf>>()
            });
        }
        let hidden = self.model.hidden;
        let query_text = query.clone();
        let started = self
            .search
            .as_mut()
            .map(|search| search.start(root, query, hidden));
        match started {
            Some(Ok(id)) => {
                self.search_id = id;
                self.search_text = query_text;
                self.search_running = true;
                if !keep_hits {
                    self.model.tab_mut().set_search_rows(Some(Vec::new()));
                    self.search_paths = Some(std::collections::HashSet::new());
                }
                self.model.status = "Searching…".into();
            }
            Some(Err(error)) => {
                self.clear_search();
                self.model.status = format!("Search unavailable: {error}");
            }
            None => {
                self.clear_search();
                self.model.status = "Search worker unavailable".into();
            }
        }
    }

    pub(crate) fn take_search_results(&mut self) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let events = search.poll();
        for event in events {
            match event {
                SearchEvent::Batch { id, hits } if id == self.search_id => {
                    if self.model.tab().search_rows().is_none() {
                        self.model.tab_mut().set_search_rows(Some(Vec::new()));
                    }
                    let search_paths = &mut self.search_paths;
                    let Some(count) = self.model.tab_mut().edit_search_rows(|rows| {
                        if search_paths
                            .as_ref()
                            .is_none_or(|paths| paths.len() != rows.len())
                        {
                            *search_paths =
                                Some(rows.iter().map(|entry| entry.path.clone()).collect());
                        }
                        let paths = search_paths.get_or_insert_with(std::collections::HashSet::new);
                        for hit in hits {
                            if paths.insert(hit.path.clone()) {
                                rows.push(Entry::new(
                                    hit.path,
                                    hit.name,
                                    hit.directory,
                                    hit.symlink,
                                    hit.size,
                                    hit.modified,
                                ));
                            }
                        }
                        rows.len()
                    }) else {
                        continue;
                    };
                    self.model.status = format!("Searching… {count} found");
                }
                SearchEvent::Done {
                    id,
                    truncated,
                    cancelled,
                } if id == self.search_id => {
                    self.search_running = false;
                    if cancelled {
                        continue;
                    }
                    let query = self.search_text.as_str();
                    let count = self.model.tab_mut().edit_search_rows(|rows| {
                        rows.sort_by_cached_key(|entry| {
                            crate::search::result_order(query, &entry.name)
                        });
                        rows.len()
                    });
                    let count = count.unwrap_or(0);
                    self.model.status = if crate::search::hit_cap_reached(count) {
                        crate::search::cap_notice()
                    } else {
                        format!(
                            "{count} result(s){}",
                            if truncated { " (truncated)" } else { "" }
                        )
                    };
                }
                SearchEvent::Batch { .. } | SearchEvent::Done { .. } => {}
            }
        }
    }

    /// First window row of the visible rows (search results while they show, else the folder).
    pub(crate) fn origin(&self, rows: usize) -> usize {
        let origin = self.model.tab().window_start(rows);
        if self.view_mode == prefs::ViewMode::Thumbnails {
            let columns = self.grid_columns();
            origin.saturating_add(columns - 1) / columns * columns
        } else {
            origin
        }
    }

    /// Visible row `index`: a shown search result, else the folder row.
    pub(crate) fn entry_at(&self, index: isize) -> Option<&Entry> {
        let index = usize::try_from(index).ok()?;
        self.model.tab().visible_nth(index)
    }

    /// Rows that fit between the column header and the status strip. Paint, hit-testing and keys all use this.
    /// At most `scroll::max_window_rows()`: the slots left over after the overscan band above and below the
    /// window (`row_slot_index`). A taller window would leave its last rows with no node to paint or hit.
    pub(crate) fn visible_rows(&self) -> usize {
        let bottom = self.window.1 - STATUS_STRIP_HEIGHT;
        if self.view_mode == prefs::ViewMode::Thumbnails {
            let fit = ((bottom - list_top(self.model.tabs.len() > 1)) / GRID_CELL_HEIGHT)
                .floor()
                .max(1.0) as usize;
            (fit * self.grid_columns()).min(ROW_SLOTS)
        } else {
            let fit = ((bottom - list_top(self.model.tabs.len() > 1)) / ROW_HEIGHT).floor();
            fit.clamp(1.0, flamewm_explorer::scroll::max_window_rows() as f32) as usize
        }
    }

    pub(crate) fn grid_columns(&self) -> usize {
        grid_columns_for_width(self.window.0 - SIDEBAR_WIDTH)
    }

    /// Sorts by `column` (clicking the active column flips direction) and remembers the choice for the
    /// next Explorer window. Every listing that starts after this uses the new order.
    pub(crate) fn sort_by(&mut self, column: Column) {
        self.column_sort = self.column_sort.click(column);
        self.model.tab_mut().sort_entries(self.column_sort);
        self.save_prefs();
    }

    /// Type-ahead moves the selection to the first visible name starting with the typed prefix.
    pub(crate) fn typeahead(&mut self, text: &str) {
        let now = Instant::now();
        if self
            .typed_at
            .is_none_or(|at| now.duration_since(at) > TYPEAHEAD_RESET)
        {
            self.typed.clear();
        }
        self.typed.push_str(text);
        self.typed_at = Some(now);
        let tab = self.model.tab();
        let from = self
            .selected()
            .as_ref()
            .and_then(|p| tab.visible_index_of(p))
            .unwrap_or(0);
        // Tab matches the visible rows: search results while they show, else the folder. It matches in
        // place (no Vec of names per keystroke).
        let matched = tab.typeahead_match(&self.typed, from);
        if let Some(index) = matched {
            let Some(path) = tab.visible_nth(index).map(|entry| entry.path.clone()) else {
                return;
            };
            let rows = self.visible_rows();
            let tab = self.model.tab_mut();
            tab.select_one(path);
            tab.reveal(index, rows);
        }
    }

    pub(crate) fn scan(&mut self) {
        self.row_drag = None;
        self.drop_folder = None;
        self.spring.reset();
        self.activity = None;
        self.request_listing();
    }

    /// Lists the current folder without clearing transient feedback (used by live refresh).
    /// Records one watcher change. Coalesced changes union their names; an unknown change makes the
    /// whole pending set unknown, so the next refresh falls back to the rotating window.
    pub(crate) fn note_directory_change(&mut self, names: Option<Vec<std::ffi::OsString>>) {
        self.pending_directory_names = if self.pending_directory_dirty {
            flamewm_explorer::refresh::union_changed(self.pending_directory_names.take(), names)
        } else {
            names
        };
        self.pending_directory_dirty = true;
    }

    /// Lists the current folder without clearing transient feedback (used by live refresh).
    pub(crate) fn request_listing(&mut self) {
        self.pending_navigation = None;
        self.pending_directory_dirty = false;
        let mut changed = self.pending_directory_names.take();
        // A live refresh keeps the rows on screen: the worker sends one complete listing in display
        // order and the UI merge-updates it. A fresh load (empty pane or new path) still streams
        // batches so its first rows paint early.
        let refresh = !self.model.tab().entries.is_empty();
        let generation = if refresh {
            self.model.refresh_generation()
        } else {
            self.model.next_generation()
        };
        let path = self.model.tab().path().to_path_buf();
        if let Some(previous) = self.remote_cancel.take() {
            previous.cancel();
        }
        self.remote_download = None;
        self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
        if let Some(url) = remote::url_of(&path) {
            self.watch = None;
            self.watched = None;
            self.start_remote_listing(generation, url);
            return;
        }
        if self.watched.as_ref() != Some(&path) {
            // A new folder: names the old folder's watcher reported must not reach this scan.
            changed = None;
            self.pending_directory_names = None;
            self.watched = Some(path.clone());
            self.watch = self.events.as_ref().and_then(|(tx, wake)| {
                let (tx, wake) = (tx.clone(), wake.try_clone().ok()?);
                DirWatch::spawn(&path, move |names| {
                    if tx.send(WorkerResult::DirChanged(names)).is_ok() {
                        let _ = (&wake).write_all(&[1]);
                    }
                })
                .ok()
            });
        }
        self.model.status = "Loading directory…".into();
        // Only a live refresh re-stats by name; a fresh load streams and ignores the names.
        let changed = if refresh { changed } else { None };
        if self
            .scan_tx
            .send(WorkerJob::Scan {
                generation,
                path,
                hidden: self.model.hidden,
                sort: self.column_sort,
                stream: !refresh,
                changed,
            })
            .is_err()
        {
            self.model.status = "File worker unavailable".into();
        }
    }

    /// Streams a remote folder: the worker converts each chunk and the UI loop appends it. The UI never waits on ssh.
    pub(crate) fn start_remote_listing(&mut self, generation: u64, url: RemoteUrl) {
        // Cancel any previous token before overwriting the slot, mirroring
        // `request_listing`: a live previous op must not continue untracked
        // and race this listing's completion.
        if let Some(previous) = self.remote_cancel.take() {
            previous.cancel();
        }
        let cancel = RemoteCancel::new();
        self.remote_cancel = Some(cancel.clone());
        self.model.tab_mut().begin_remote_listing();
        self.model.status = "Loading…".into();
        let path = remote::to_path(&url);
        let events = self.remote.list_dir(&url, &cancel);
        let Some((tx, wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            // `list_dir` already queued the listing job above: cancel its token (and clear
            // the slot) so the worker stops at its next chunk check instead of running the
            // whole remote `ls` into a receiver nobody forwards, until the next navigation
            // happens to drain the slot.
            cancel.cancel();
            self.remote_cancel = None;
            self.model.status = "Remote listing needs the event loop".into();
            return;
        };
        remote_pool().submit(move || forward_listing(generation, path, url, events, tx, wake));
    }

    pub(crate) fn save_remote_recent(&mut self) {
        if let Err(error) = prefs::save_recent(&prefs::config_dir(), &self.remote_recent) {
            self.model.status = format!("Recent servers not saved: {error}");
        }
    }

    /// Downloads a remote file into the cache, then opens the local copy with the default application.
    pub(crate) fn download_and_open(&mut self, url: RemoteUrl) {
        // The guards before the supersede below deliberately leave any previous transfer in
        // `remote_cancel`: failing to start this download (no event loop, cache parent not
        // creatable) is not abandonment — navigation is what drains the slot
        // (`request_listing`/`scan_candidate`), and a successful start supersedes it.
        let Some((tx, wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            self.model.status = "Remote open needs the event loop".into();
            return;
        };
        let Some(cache_root) = remote::cache_root() else {
            self.model.status = "Remote open needs an absolute HOME or XDG_CACHE_HOME".into();
            return;
        };
        let local = remote::cache_path(&cache_root, &url, url.file_name());
        // Same-path re-open re-attaches instead of restarting: an unfinished download of
        // this URL to this exact destination is still in flight, and its completion
        // (`RemoteDownloaded { local, result: Ok(()) }`) opens the local copy
        // unconditionally, so this second open needs no new transfer or pending-open slot. A cancelled identity
        // (superseded through the shared `remote_cancel` slot) is not in flight: drop it
        // and fall through to a fresh start below.
        if let Some((in_flight_url, in_flight_local, in_flight_token, _in_flight_gen)) =
            self.remote_download.as_ref()
        {
            if *in_flight_url == url && *in_flight_local == local && !in_flight_token.is_cancelled()
            {
                self.model.status = format!("Downloading {}…", url.file_name());
                return;
            }
            if in_flight_token.is_cancelled() {
                self.remote_download = None;
                self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
            }
        }
        if let Some(parent) = local.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            self.model.status = format!("Cannot create download cache: {error}");
            return;
        }
        // Keep the download's token in the slot the navigation-cancel sites already drain, so
        // navigating away cancels the transfer instead of leaving it pinned on a dead share.
        // A different URL/destination supersedes as before: the previous transfer is
        // cancelled and its identity replaced below. `cache_path` hashes the full URL, so
        // the identity stored here matches the destination this transfer writes.
        if let Some(previous) = self.remote_cancel.take() {
            previous.cancel();
            // A streaming remote listing in the current tab is the occupant this
            // cancels (a probe occupant leaves `loading` false, a tracked download
            // does not set it). Cancellation is cooperative: chunks the listing
            // worker already produced still forward, and `append_listing`/
            // `finish_listing` accept them while the generation and path still
            // match — a queued `RemoteDone` would overwrite this download's status,
            // and a queued `RemoteBlocked` would reopen the host-key dialog and
            // cancel this download's fresh slot token. Bump the generation so those
            // completions are stale, and clear `loading`, which the cancelled
            // listing will now never finish.
            if self.model.tab().loading && remote::url_of(self.model.tab().path()).is_some() {
                self.model.generation = self.model.generation.wrapping_add(1);
                let tab = self.model.tab_mut();
                tab.loading = false;
                // Cancellation is terminal for this listing: no `RemoteDone` follows a
                // `Failed(Cancelled)`, so finish the streamed partial rows in display order here.
                if !tab.sorted {
                    tab.sort_entries(self.column_sort);
                }
            }
        }
        let cancel = RemoteCancel::new();
        self.remote_cancel = Some(cancel.clone());
        // Replacing a still-tracked identity must bump the generation: the superseded
        // transfer's completion is still pending and destination alone cannot reject
        // it if this URL is opened again via a different download in between
        // (A -> B -> A would otherwise match A's identity at the reused generation).
        if self.remote_download.is_some() {
            self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
        }
        self.remote_download = Some((
            url.clone(),
            local.clone(),
            cancel.clone(),
            self.remote_download_gen,
        ));
        let transfer = self.remote.download(&url, &local, &cancel);
        self.model.status = format!("Downloading {}…", url.file_name());
        remote_pool().submit(move || forward_download(local, transfer, tx, wake));
    }

    pub(crate) fn navigate(&mut self, path: PathBuf) {
        if remote::is_remote(&path) {
            self.clear_search();
            self.model.tab_mut().visit(path);
            self.scan();
            self.context = None;
            return;
        }
        // Opening the home Trash creates its XDG layout (files/ and info/) when it is missing; it never
        // errors on a fresh home. A per-mount Trash already exists (the sidebar lists only existing ones).
        if let Some(trash_base) = &self.trash_base
            && path.parent() == Some(trash_base.as_path())
            && self.is_trash_files(&path)
            && let Err(e) =
                fs::create_dir_all(&path).and_then(|()| fs::create_dir_all(trash_base.join("info")))
        {
            self.model.status = format!("Cannot create Trash: {e}");
            return;
        }
        // Let the scan worker validate the path; stat here can block the UI on slow mounts.
        let mut candidate = self.model.tab().clone_for_navigation();
        candidate.visit(path);
        self.scan_candidate(candidate);
        self.context = None;
    }

    pub(crate) fn scan_candidate(&mut self, candidate: flamewm_explorer::Tab) {
        let path = candidate.path().to_path_buf();
        if remote::is_remote(&path) {
            self.clear_search();
            *self.model.tab_mut() = candidate;
            self.scan();
            return;
        }
        let generation = self.model.next_generation();
        if let Some(cancel) = self.remote_cancel.take() {
            cancel.cancel();
        }
        self.remote_download = None;
        self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
        self.pending_navigation = Some((generation, self.model.active, candidate));
        self.model.status = "Loading directory…".into();
        if self
            .scan_tx
            .send(WorkerJob::Scan {
                generation,
                path,
                hidden: self.model.hidden,
                sort: self.column_sort,
                stream: true,
                changed: None,
            })
            .is_err()
        {
            self.pending_navigation = None;
            if self.pending_directory_dirty {
                self.request_listing();
            }
            self.model.tab_mut().loading = false;
            self.model.status = "File worker unavailable".into();
        }
    }

    pub(crate) fn history_navigation(&mut self, action: fn(&mut flamewm_explorer::Tab) -> bool) {
        let mut candidate = self
            .pending_navigation
            .as_ref()
            .filter(|(_, tab, _)| *tab == self.model.active)
            .map_or_else(
                || self.model.tab().clone_for_navigation(),
                |(_, _, candidate)| candidate.clone(),
            );
        if action(&mut candidate) {
            self.scan_candidate(candidate);
        }
    }

    /// Entry behind DOM row `explorer.row.<slot>`. Paint places slot k at listing row `origin + k - OVERSCAN_ROWS`
    /// (the overscan band sits above the window), so hit-testing must use the same mapping.
    pub(crate) fn row_entry(&self, slot: usize) -> Option<&Entry> {
        let origin = self.origin(self.visible_rows());
        let index = if self.view_mode == prefs::ViewMode::Thumbnails {
            isize::try_from(origin.checked_add(slot)?).ok()?
        } else {
            flamewm_explorer::row_slot_index(origin, slot)
        };
        self.entry_at(index)
    }

    pub(crate) fn chosen(&self, slot: usize) -> Option<&Entry> {
        // Window slot → display index directly: collecting the whole window into a Vec for a drop
        // target allocated once per pointer move, and the mapping is the same one `entry_at` uses.
        let index = isize::try_from(self.origin(self.visible_rows()).checked_add(slot)?).ok()?;
        self.entry_at(index)
    }

    pub(crate) fn selected(&self) -> Option<PathBuf> {
        self.model.tab().selected.clone()
    }

    /// Drop coordinates belong to the Explorer surface. Only visible folder rows
    /// inside the file pane are eligible; no guessed external-window targets.
    pub(crate) fn folder_at(&self, x: f32, y: f32) -> Option<PathBuf> {
        if !x.is_finite() || !y.is_finite() || !(SIDEBAR_WIDTH..self.window.0).contains(&x) {
            return None;
        }
        let top = list_top(self.model.tabs.len() > 1);
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        let index = if self.view_mode == prefs::ViewMode::Thumbnails {
            let columns = self.grid_columns();
            let index = grid_index_at(x, y, columns, origin, top)?;
            if index >= origin + rows {
                return None;
            }
            index
        } else {
            if y < top || y >= top + ROW_HEIGHT * rows as f32 {
                return None;
            }
            origin + ((y - top) / ROW_HEIGHT) as usize
        };
        self.entry_at(isize::try_from(index).ok()?)
            .filter(|entry| entry.directory)
            .map(|entry| entry.path.clone())
    }

    /// Unknown host key: fetch the key for the trust dialog. Failed sign-in: retry dialog. Others: status only.
    pub(crate) fn remote_blocked(&mut self, path: PathBuf, error: RemoteError) {
        let Some(url) = remote::url_of(&path) else {
            return;
        };
        match &error {
            RemoteError::HostKeyUnknown { .. } => {
                self.host_key_probe_gen = self.host_key_probe_gen.wrapping_add(1);
                let generation = self.host_key_probe_gen;
                self.model.status = "Checking the server's host key…".into();
                self.dialog = Some(Dialog::HostKey {
                    url: url.clone(),
                    probe_generation: generation,
                    prompt: None,
                });
                // The probe runs under a fresh token kept in the slot the navigation-cancel
                // sites drain, so leaving the folder (or abandoning this dialog path) cancels
                // the queued/running probe instead of pinning a worker on a dead share.
                let ops = remote::CancellableRemoteOps::new(self.remote.clone());
                if let Some(previous) = self.remote_cancel.take() {
                    previous.cancel();
                }
                self.remote_download = None;
                self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
                self.remote_cancel = Some(ops.token());
                let Some((tx, mut wake)) = self
                    .events
                    .as_ref()
                    .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
                else {
                    ops.cancel();
                    self.remote_cancel = None;
                    self.dialog = None;
                    self.model.status = "Host key check needs the event loop".into();
                    return;
                };
                remote_pool().submit(move || {
                    let result = ops.probe_host_key(&url).map_err(|e| remote::describe(&e));
                    if tx
                        .send(WorkerResult::HostKeyProbed {
                            generation,
                            url,
                            result,
                        })
                        .is_ok()
                    {
                        let _ = wake.write_all(&[1]);
                    }
                });
            }
            RemoteError::AuthFailed {
                password_possible, ..
            } => {
                self.model.status = remote::describe(&error);
                self.dialog = Some(Dialog::AuthFailed {
                    url,
                    password_possible: *password_possible,
                });
            }
            other => self.model.status = remote::describe(other),
        }
    }

    /// Appends the user-confirmed key to `known_hosts` on a thread (the file write and the check never run on the UI thread).
    pub(crate) fn save_host_key(&mut self, url: RemoteUrl, prompt: HostKeyPrompt) {
        let Some((tx, mut wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            self.model.status = "Host key save needs the event loop".into();
            return;
        };
        self.model.status = "Saving host key…".into();
        let fs = self.remote.clone();
        remote_pool().submit(move || {
            let result = fs
                .trust_host_key(&prompt)
                .wait()
                .map_err(|e| remote::describe(&e));
            if tx
                .send(WorkerResult::HostKeyTrusted { url, result })
                .is_ok()
            {
                let _ = wake.write_all(&[1]);
            }
        });
    }

    pub(crate) fn open(&mut self, path: &Path) {
        if let Some(url) = remote::url_of(path) {
            if self
                .model
                .tab()
                .entry_for_path(path)
                .is_some_and(|entry| entry.directory)
            {
                self.navigate(path.to_path_buf());
            } else {
                self.download_and_open(url);
            }
            return;
        }
        // A row of the current listing already carries its folder flag: no stat on the UI thread for it.
        let listed = self
            .model
            .tab()
            .entry_for_path(path)
            .map(|entry| entry.directory);
        if listed.unwrap_or_else(|| crate::probe::is_dir(path)) {
            self.navigate(path.to_path_buf());
            return;
        }
        // A .desktop file is not executed as a shell script. XDG application handlers own launch policy.
        // spawn_reaped reports every spawn failure as IoFailure, so a missing binary cannot be told apart
        // from another error here. Any failure falls through to the XDG path, which reports its own error.
        if is_archive(path) {
            let mut command = Command::new("ark");
            command.arg(path);
            if flamewm_applications::spawn_reaped_with_feedback(&mut command).is_ok() {
                return;
            }
        }
        // Images go to the FlameWM Image Viewer when it is installed; otherwise the XDG path below applies.
        if flamewm_image_core::ImageSourceFormat::from_extension(path).is_some() {
            let mut command = Command::new("flamewm-imageviewer");
            command.arg(path);
            if flamewm_applications::spawn_reaped_with_feedback(&mut command).is_ok() {
                return;
            }
        }
        // An executable or AppImage never runs from a double-click: the Run prompt asks first, and only
        // when the file can run here (a no-exec mount opens it like any other file). A .desktop launcher
        // keeps the XDG path below; it is a launcher entry, not a program image.
        let launcher_entry = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"));
        if !launcher_entry && self.request_run(path) {
            return;
        }
        // The XDG default application opens the file; with none configured, the user chooses (no browser fallback).
        // xdg-mime and the catalog run on a worker; the result returns through the event loop.
        let path = path.to_path_buf();
        let Some((tx, mut wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            match mime::open_with_default(&path) {
                Ok(true) => {}
                Ok(false) => self.request_open_with(path),
                Err(e) => self.model.status = format!("Open failed: {e}"),
            }
            return;
        };
        self.model.status = "Opening…".into();
        aux_pool().submit(move || {
            let result = mime::open_with_default(&path);
            if tx.send(WorkerResult::OpenResolved { path, result }).is_ok() {
                let _ = wake.write_all(&[1]);
            }
        });
    }

    pub(crate) fn tab_shows(&self, url: &RemoteUrl) -> bool {
        remote::url_of(self.model.tab().path()).is_some_and(|tab| tab == *url)
    }

    pub(crate) fn selected_files(&self) -> Vec<PathBuf> {
        self.model.tab().ordered_selection()
    }

    /// Ctrl+Z (`undoing`) and Ctrl+Shift+Z / Ctrl+Y redo, run on the file worker so the UI never blocks.
    pub(crate) fn history_last(&mut self, undoing: bool) {
        if self.refuse_if_busy() {
            return;
        }
        let job = if undoing {
            WorkerJob::Undo
        } else {
            WorkerJob::Redo
        };
        if self.tx.send(job).is_ok() {
            self.busy = true;
            self.model.status = if undoing { "Undoing…" } else { "Redoing…" }.into();
        } else {
            self.model.status = "File worker unavailable".into();
        }
    }

    pub(crate) fn open_containing(&mut self, path: PathBuf) {
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        self.clear_search();
        self.navigate(parent.clone());
        if let Some((_, tab, candidate)) = self.pending_navigation.as_mut()
            && *tab == self.model.active
        {
            candidate.select_one(path.clone());
        } else if self.model.tab().path() == parent {
            self.model.tab_mut().select_one(path);
        }
    }
}

#[cfg(test)]
#[path = "navigation_tests.rs"]
mod navigation_tests;
