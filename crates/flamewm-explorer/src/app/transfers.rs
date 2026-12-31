use super::super::*;
use std::collections::{HashMap, HashSet};

/// Facts for the transfer guard. A path that `listed` already carries takes its folder flag from the
/// listing and never calls `stat`; every other path calls `stat` exactly once. `stat` returns
/// `Some(is_dir)` for an existing path. Facts come back in `paths` order.
pub(crate) fn source_facts_from(
    paths: &[PathBuf],
    listed: &[crate::Entry],
    mut stat: impl FnMut(&Path) -> Option<bool>,
) -> Vec<ops::Source> {
    let wanted: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let mut known: HashMap<&Path, bool> = HashMap::with_capacity(paths.len());
    if !wanted.is_empty() {
        for entry in listed {
            let path = entry.path.as_path();
            if wanted.contains(path) {
                known.insert(path, entry.directory);
            }
        }
    }
    paths
        .iter()
        .map(|path| {
            let dir_flag = match known.get(path.as_path()) {
                Some(&directory) => Some(directory),
                None => stat(path),
            };
            ops::Source {
                path: path.clone(),
                exists: dir_flag.is_some(),
                is_dir: dir_flag.unwrap_or(false),
            }
        })
        .collect()
}

/// The destination as the filesystem resolves it, for `ops::validate`. That check compares paths
/// lexically, so a symlinked folder that is the source's own folder would otherwise miss the
/// "already there" no-op and reach the clash prompt. A path that cannot be resolved (remote, gone)
/// keeps its typed form; the worker's canonical guards decide those.
pub(crate) fn validation_destination(directory: &Path) -> PathBuf {
    std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf())
}

/// The pre-flight verdict for a transfer into `directory`: its access, its canonical form (so a symlinked alias
/// of a source's own folder is the same folder) and the no-op and self-placement rules. It touches the
/// filesystem, so it runs on the aux pool, never on the UI thread.
pub(crate) fn resolve_verdict(kind: ops::Kind, sources: &[ops::Source], directory: &Path) -> Verdict {
    let writable = crate::probe::metadata(directory)
        .is_ok_and(|m| m.is_dir() && !m.permissions().readonly());
    ops::validate(kind, sources, Some(&validation_destination(directory)), writable)
}

/// How many `sources` carry a name that `taken` reports as already present in the destination.
/// A source without a file name never clashes.
pub(crate) fn count_clashes(
    sources: &[PathBuf],
    mut taken: impl FnMut(&std::ffi::OsStr) -> bool,
) -> usize {
    sources
        .iter()
        .filter(|s| s.file_name().is_some_and(&mut taken))
        .count()
}

impl ExplorerApp {
    /// Filesystem facts for the transfer guard. Sources that are visible rows (search results while they
    /// show, else the listing) already carry their type, so a normal drag/drop selection costs no
    /// per-source `symlink_metadata` on the UI thread (which blocks on a slow mount); only paths outside
    /// the visible rows are stat'ed.
    pub(crate) fn source_facts(&self, paths: &[PathBuf]) -> Vec<ops::Source> {
        let tab = self.model.tab();
        source_facts_from(
            paths,
            tab.search_rows().unwrap_or(tab.entries.as_slice()),
            |path| {
                crate::probe::symlink_metadata(path)
                    .ok()
                    .map(|meta| meta.is_dir())
            },
        )
    }
    /// Folder drops (row drags and external drops) confirm first, with the same validator and dialog as paste.
    pub(crate) fn confirm_drop(
        &mut self,
        sources: Vec<PathBuf>,
        directory: PathBuf,
        force_copy: bool,
    ) {
        if self.refuse_if_busy() {
            return;
        }
        let kind = if force_copy {
            ops::Kind::Copy
        } else {
            ops::Kind::Move
        };
        self.validate_transfer(TransferIntent::Drop { force_copy }, kind, &sources, directory);
    }

    /// Confirms a validated folder drop with the same dialog as paste.
    fn confirm_validated_drop(&mut self, sources: Vec<PathBuf>, directory: PathBuf, force_copy: bool) {
        let title = match (force_copy, sources.len()) {
            (true, 1) => "Copy file?",
            (true, _) => "Copy items?",
            (false, 1) => "Move file?",
            (false, _) => "Move items?",
        };
        let location = directory.clone();
        self.confirm_items(
            title,
            &sources,
            &location,
            Pending::Drop {
                sources: sources.clone(),
                directory,
                force_copy,
            },
        );
    }

    /// Remote copies from drags or drops confirm first; the remote worker copies on OK.
    pub(crate) fn confirm_remote_copy(&mut self, sources: Vec<PathBuf>, directory: PathBuf) {
        if sources.is_empty() {
            self.model.status = "Nothing to copy".into();
            return;
        }
        let name = match sources.as_slice() {
            [only] => only
                .file_name()
                .unwrap_or(only.as_os_str())
                .to_string_lossy()
                .into_owned(),
            many => format!("{} items", many.len()),
        };
        let location = remote::url_of(&directory).map_or_else(
            || ops::display_location(&directory, &home_dir()),
            |url| remote::display_text(&url),
        );
        let title = if sources.len() == 1 {
            "Copy file?"
        } else {
            "Copy items?"
        };
        self.dialog = Some(Dialog::Confirm {
            title: title.into(),
            lines: vec![name, location],
            pending: Pending::RemoteCopy { sources, directory },
        });
    }

    /// The files a row drag carries: the whole selection when the pressed row is part of it.
    pub(crate) fn dragged_sources(&self, source: &Path) -> Vec<PathBuf> {
        if self.model.tab().selected_paths.contains(source) {
            self.selected_files()
        } else {
            vec![source.to_path_buf()]
        }
    }

    /// Files dropped from another application copy into the current folder. XDND only offers copy here.
    pub(crate) fn ark_drop(&mut self, service: String, path: String) {
        if remote::is_remote(self.model.tab().path()) {
            self.model.status = "Drops into remote folders are not available yet".into();
            return;
        }
        let destination = self.model.tab().path().to_path_buf();
        // The extraction worker owns the child process and the staging directory;
        // the shared token lets Cancel and window close stop it and discard output.
        self.ark_extracts
            .push(flamewm_explorer::dndext::spawn_ark_extract(
                service,
                path,
                destination,
                self.cancel.clone(),
            ));
        self.busy = true;
        self.model.status = "Extracting from Ark…".into();
    }

    /// External drop: a folder row under the pointer receives the files; anywhere else means the current folder.
    pub(crate) fn external_drop(&mut self, paths: Vec<PathBuf>, x: f32, y: f32) {
        let destination = self
            .folder_at(x, y)
            .unwrap_or_else(|| self.model.tab().path().to_path_buf());
        if remote::is_remote(&destination) {
            self.confirm_remote_copy(paths, destination);
        } else {
            self.confirm_drop(paths, destination, true);
        }
    }

    pub(crate) fn finish_row_drag(&mut self, e: &UiActionEvent) -> bool {
        let Some(drag) = self.row_drag.take() else {
            return false;
        };
        self.drop_folder = None;
        self.spring.reset();
        if !drag.dragging {
            return false;
        }
        // One hit-test for the whole release: the remote decision, the destination and both
        // branches used to run the same scan up to three times.
        let target = self.drop_target_at(e.x, e.y);
        if remote::is_remote(&drag.source)
            || remote::is_remote(self.model.tab().path())
            || target.as_deref().is_some_and(remote::is_remote)
        {
            // Remote drags copy (no moves); the drop folder may be local or remote.
            let Some(destination) = target.as_ref() else {
                self.model.status = "Drop cancelled (choose a folder)".into();
                return true;
            };
            // Filter in place: collecting into a second Vec doubled the allocation.
            let mut sources = self.drag_files(&drag);
            sources.retain(|s| s.parent() != Some(destination.as_path()));
            let destination = destination.clone();
            self.last_click = None;
            self.context = None;
            self.confirm_remote_copy(sources, destination);
            return true;
        }
        self.last_click = None;
        self.context = None;
        let Some(destination) = target else {
            self.model.status = "Drop cancelled (choose a folder)".into();
            return true;
        };
        let sources = self.drag_files(&drag);
        // Control modifies the operation at release time, exactly like file managers.
        self.confirm_drop(sources, destination, e.ctrl_down());
        true
    }

    pub(crate) fn start_transfer(&mut self, sources: Vec<PathBuf>, move_it: bool) {
        let directory = self.model.tab().path().to_path_buf();
        self.start_transfer_to(sources, directory, move_it);
    }

    /// Duplicate: copy each source beside itself as `name (copy)`; no conflict prompt, since the name is always fresh.
    pub(crate) fn start_duplicate(&mut self, sources: Vec<PathBuf>) {
        if self.refuse_if_busy() {
            return;
        }
        if sources.is_empty() {
            self.model.status = "Select files first".into();
            return;
        }
        if sources.iter().any(|s| remote::is_remote(s)) {
            self.model.status = "Duplicate is not available in remote folders yet".into();
            return;
        }
        let directory = self.model.tab().path().to_path_buf();
        self.validate_transfer(TransferIntent::Duplicate, ops::Kind::Copy, &sources, directory);
    }

    /// Replays the paste held in `deferred_transfer` once no operation runs and no dialog is open.
    pub(crate) fn resume_deferred_transfer(&mut self) {
        if self.busy || self.dialog.is_some() {
            return;
        }
        if let Some((sources, directory, move_it)) = self.deferred_transfer.take() {
            self.start_transfer_to(sources, directory, move_it);
        }
    }

    pub(crate) fn start_transfer_to(
        &mut self,
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
    ) {
        // One slot: a paste that arrives while busy or behind a dialog replaces the held one and runs later.
        if self.busy || self.dialog.is_some() {
            self.deferred_transfer = Some((sources, directory, move_it));
            self.model.status = "Queued: starts when the current operation finishes".into();
            return;
        }
        if sources.is_empty() {
            self.model.status = "Select files first".into();
            return;
        }
        // Local-to-remote and remote-to-local transfers copy through the remote worker; they never reach std::fs.
        if remote::is_remote(&directory) || sources.iter().any(|s| remote::is_remote(s)) {
            if move_it {
                self.model.status =
                    "Moving to or from remote folders is not available yet; copy instead".into();
                return;
            }
            self.start_remote_copy(sources, directory);
            return;
        }
        let kind = if move_it {
            ops::Kind::Move
        } else {
            ops::Kind::Copy
        };
        self.validate_transfer(TransferIntent::Paste { move_it }, kind, &sources, directory);
    }

    /// Runs the pre-flight for a paste, drop or duplicate. The verdict (access, canonical destination, no-op and
    /// self-placement rules) is resolved on the aux pool, and `finish_validated` resumes the flow with it. Without
    /// a wake channel (no event loop) the same work runs here.
    pub(crate) fn validate_transfer(
        &mut self,
        intent: TransferIntent,
        kind: ops::Kind,
        sources: &[PathBuf],
        directory: PathBuf,
    ) {
        let facts = self.source_facts(sources);
        self.model.status = "Checking existing names…".into();
        let (job_facts, job_dir) = (facts.clone(), directory.clone());
        let queued = self.spawn_background(move || {
            let verdict = resolve_verdict(kind, &job_facts, &job_dir);
            WorkerResult::TransferValidated {
                intent,
                directory: job_dir,
                verdict,
            }
        });
        // No worker was started (no event loop, or the wake pipe refused a clone), and the job was dropped unrun.
        if !queued {
            let verdict = resolve_verdict(kind, &facts, &directory);
            self.finish_validated(intent, directory, verdict);
        }
    }

    /// Resumes a validated request with its verdict. A request that went stale while the check ran (another
    /// operation or a dialog started) is dropped rather than shown over the newer state.
    pub(crate) fn finish_validated(&mut self, intent: TransferIntent, directory: PathBuf, verdict: Verdict) {
        if self.busy || self.dialog.is_some() {
            self.model.status = "Transfer cancelled: another operation started first".into();
            return;
        }
        if self.model.status == "Checking existing names…" {
            self.model.status.clear();
        }
        let sources = match verdict {
            Verdict::Run(sources) => sources,
            Verdict::NoOp => {
                if let TransferIntent::Drop { force_copy } = intent {
                    self.model.status = (if force_copy {
                        "Drop cancelled (nothing to copy)"
                    } else {
                        "Drop cancelled (nothing to move)"
                    })
                    .into();
                }
                return;
            }
            Verdict::Refuse(message) => {
                self.model.status = message.into();
                return;
            }
        };
        match intent {
            TransferIntent::Paste { move_it } => self.count_and_plan(sources, directory, move_it),
            TransferIntent::Drop { force_copy } => self.confirm_validated_drop(sources, directory, force_copy),
            TransferIntent::Duplicate => self.send_transfer(sources, directory, false, Conflict::Duplicate),
        }
    }

    /// Once a paste is known to run: its existing-name count, then the question or the copy.
    fn count_and_plan(&mut self, sources: Vec<PathBuf>, directory: PathBuf, move_it: bool) {
        // Existing names need one answer for the whole batch; the default keeps both. A paste into
        // the folder on screen answers from its rows (hidden names still stat). Any other folder is
        // stat'ed on the aux pool and `transfer_checked` resumes with the count. The rows answer only
        // once the listing is complete: a loading tab shows streamed batches, so a name missing from
        // it may still exist on disk (an overwrite would go unprompted).
        // Hidden names are not listed, so a batch with one takes the aux-pool check instead of stat'ing here.
        let has_hidden = sources.iter().any(|s| {
            s.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        });
        let on_screen = {
            let current = self.model.tab();
            if directory.as_path() == current.path() && !current.loading && !has_hidden {
                // Keyed by the exact OS name (from the path), not the lossy display `name`.
                let existing: HashSet<&std::ffi::OsStr> = current
                    .entries
                    .iter()
                    .filter_map(|entry| entry.path.file_name())
                    .collect();
                Some(count_clashes(&sources, |n| existing.contains(n)))
            } else {
                None
            }
        };
        let Some(count) = on_screen else {
            if self.events.is_some() {
                self.check_clashes_async(sources, directory, move_it);
            } else {
                let count = count_clashes(&sources, |n| {
                    crate::probe::symlink_metadata(&directory.join(n)).is_ok()
                });
                self.plan_transfer(sources, directory, move_it, count);
            }
            return;
        };
        self.plan_transfer(sources, directory, move_it, count);
    }

    /// Counts the existing names of `sources` in `directory` on the aux pool; the answer returns as
    /// `WorkerResult::TransferChecked`. A hung mount holds one aux lane, not the UI thread.
    fn check_clashes_async(&mut self, sources: Vec<PathBuf>, directory: PathBuf, move_it: bool) {
        // Probe the wake pipe before the job owns the paths: a failed clone would drop the transfer silently.
        let can_wake = self
            .events
            .as_ref()
            .is_some_and(|(_, wake)| wake.try_clone().is_ok());
        if !can_wake {
            let count = count_clashes(&sources, |n| {
                crate::probe::symlink_metadata(&directory.join(n)).is_ok()
            });
            self.plan_transfer(sources, directory, move_it, count);
            return;
        }
        self.model.status = "Checking existing names…".into();
        self.spawn_background(move || {
            let count = count_clashes(&sources, |n| {
                crate::probe::symlink_metadata(&directory.join(n)).is_ok()
            });
            WorkerResult::TransferChecked {
                sources,
                directory,
                move_it,
                count,
            }
        });
    }

    /// Resumes a transfer whose name check ran on the aux pool. A dialog or another operation that
    /// started meanwhile wins, so the stale answer is dropped rather than shown over it.
    pub(crate) fn transfer_checked(
        &mut self,
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        count: usize,
    ) {
        if self.busy || self.dialog.is_some() {
            self.model.status = "Transfer cancelled: another operation started first".into();
            return;
        }
        if self.model.status == "Checking existing names…" {
            self.model.status.clear();
        }
        self.plan_transfer(sources, directory, move_it, count);
    }

    /// Once the clash count is known: ask about existing names, confirm a move, or start the copy.
    pub(crate) fn plan_transfer(
        &mut self,
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        count: usize,
    ) {
        if count > 0 {
            self.dialog = Some(Dialog::Conflicts {
                sources,
                directory,
                move_it,
                count,
            });
            return;
        }
        if move_it {
            let title = if sources.len() == 1 {
                "Move file?"
            } else {
                "Move items?"
            };
            self.confirm_items(
                title,
                &sources,
                &directory,
                Pending::Transfer {
                    sources: sources.clone(),
                    directory: directory.clone(),
                    move_it,
                    conflict: Conflict::KeepBoth,
                },
            );
            return;
        }
        self.send_transfer(sources, directory, move_it, Conflict::KeepBoth);
    }

    pub(crate) fn send_transfer(
        &mut self,
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        conflict: Conflict,
    ) {
        self.progress = None;
        self.activity = None;
        self.model.status = format!(
            "{} {} item(s)…",
            if move_it { "Moving" } else { "Copying" },
            sources.len()
        );
        if self
            .tx
            .send(WorkerJob::Transfer {
                sources,
                directory,
                move_it,
                conflict,
                cancel: self.cancel.clone(),
            })
            .is_err()
        {
            self.progress = None;
            self.model.status = "Transfer worker unavailable".into();
        } else {
            self.busy = true;
        }
    }

    /// Queues a remote operation on the file worker. Shares the busy flag with local file work.
    pub(crate) fn send_remote(&mut self, op: RemoteOp, status: &str) -> bool {
        if self.busy {
            self.model.status = "File operation already in progress".into();
            return false;
        }
        // Fresh cancellable wrapper per job: its token clone goes into the
        // `remote_cancel` slot that `cancel_job` and the navigation-supersede
        // sites already drain, so cancelling/navigation stops this job too.
        // The previous slot occupant (a listing or probe token) is cancelled
        // first, mirroring the host-key probe's handoff in navigation.rs.
        let ops = Arc::new(remote::CancellableRemoteOps::new(self.remote.clone()));
        if let Some(previous) = self.remote_cancel.take() {
            previous.cancel();
            // A streaming remote listing in the current tab is the occupant
            // this cancels (a probe occupant leaves `loading` false, a tracked
            // download does not set it). Cancellation is cooperative: chunks
            // the listing worker already produced still forward, and
            // `append_listing`/`finish_listing` accept them while the
            // generation and path still match — a queued `RemoteDone` would
            // then overwrite this operation's status, and a queued
            // `RemoteBlocked` would reopen the host-key dialog and cancel
            // this job's fresh slot token. Bump the generation so those
            // completions are stale, and clear `loading`, which the
            // cancelled listing will now never finish.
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
        // `RemoteCancel` exposes no token-identity comparison, so this cannot
        // prove the cancelled slot token was the tracked download's. Conservatively
        // supersede any tracked download here (mirroring the navigation sites):
        // the slot occupant was just cancelled, and leaving the identity at the
        // current generation would let that transfer's stale Ok/Err completion
        // still match `is_current` in the download handlers and open the local
        // copy or overwrite the status line owned by this remote operation.
        // Aborting the download is intended, not collateral: `remote_cancel` is
        // a single slot (`main.rs`), so keeping the download alive would leave
        // it untracked and unreachable by Cancel/navigation, and a second token
        // field is outside this file's scope. The download worker removes its
        // `.flamewm-part` staging file on cancel and only renames it into the
        // cache on success (`flamewm-remote-fs` `download_job`), so the cost is
        // the discarded bytes (a re-open restarts the download), never a
        // corrupt or partial cache file.
        if self.remote_download.is_some() {
            self.remote_download = None;
            self.remote_download_gen = self.remote_download_gen.wrapping_add(1);
        }
        self.remote_cancel = Some(ops.token());
        if self.tx.send(WorkerJob::Remote { fs: ops, op }).is_ok() {
            self.busy = true;
            self.model.status = status.into();
            true
        } else {
            self.model.status = "File worker unavailable".into();
            false
        }
    }

    /// Copies local and remote files into `directory` (a local or remote folder). Copy only: no moves.
    pub(crate) fn start_remote_copy(&mut self, sources: Vec<PathBuf>, directory: PathBuf) {
        if sources.is_empty() {
            self.model.status = "Nothing to copy".into();
            return;
        }
        let count = sources.len();
        let op = RemoteOp::Copy {
            sources,
            directory,
            cancel: self.cancel.clone(),
        };
        if self.send_remote(op, &format!("Copying {count} item(s)…")) {
            self.progress = None;
            self.activity = None;
        }
    }

    /// Publishes a file list to the system CLIPBOARD on a detached thread, so the UI never waits on it.
    pub(crate) fn publish_system_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        self.system_spent = None;
        aux_pool().submit(move || {
            let op = if cut { FileOp::Cut } else { FileOp::Copy };
            match Clipboard::connect() {
                Ok(clipboard) => {
                    let _ = clipboard.set_files(&paths, op);
                }
                Err(e) => eprintln!("flamewm-explorer: system clipboard unavailable: {e}"),
            }
        });
    }

    /// Reads the system clipboard on a worker thread; the result comes back as `PasteResolved`.
    pub(crate) fn request_paste(&mut self) {
        let in_app = self.model.clipboard.clone();
        let spent = self.system_spent.clone();
        let Some((tx, mut wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            self.apply_paste(resolve_paste(None, in_app.as_ref(), spent.as_deref()));
            return;
        };
        self.model.status = "Reading clipboard…".into();
        aux_pool().submit(move || {
            // Connect failures and a silent owner (500 ms timeout) both fall back to the in-app clipboard.
            let system = Clipboard::connect()
                .ok()
                .and_then(|clipboard| clipboard.get_files().ok().flatten())
                .map(|(paths, op)| (paths, op == FileOp::Cut));
            let resolved = resolve_paste(system, in_app.as_ref(), spent.as_deref());
            if tx.send(WorkerResult::PasteResolved(resolved)).is_ok() {
                let _ = wake.write_all(&[1]);
            }
        });
    }

    pub(crate) fn apply_paste(&mut self, resolved: Option<(Vec<PathBuf>, bool)>) {
        match resolved {
            Some((sources, cut)) => {
                // A system cut becomes the in-app cut, so completion and partial-retry follow the normal path.
                if cut {
                    self.model.clipboard = Some((sources.clone(), true));
                }
                // Copying into the folder the items already live in is a duplicate: a fresh `name (copy)`, no prompt.
                let here = self.model.tab().path().to_path_buf();
                if !cut && sources.iter().all(|s| s.parent() == Some(here.as_path())) {
                    self.start_duplicate(sources);
                } else {
                    self.start_transfer(sources, cut);
                }
            }
            None => self.model.status = "Nothing to paste".into(),
        }
    }

    pub(crate) fn confirm_delete(&mut self) {
        let paths = self.selected_files();
        self.context = None;
        if paths.iter().any(|p| remote::is_remote(p)) {
            self.confirm_remote_delete(paths);
            return;
        }
        match ops::validate(ops::Kind::Delete, &self.source_facts(&paths), None, true) {
            Verdict::Run(paths) => {
                let location = parent_dir(&paths);
                self.confirm_items(
                    "Delete permanently?",
                    &paths,
                    &location,
                    Pending::Delete(paths.clone()),
                );
            }
            Verdict::NoOp => {}
            Verdict::Refuse(message) => self.model.status = message.into(),
        }
    }

    /// Same Confirm dialog as local deletes: item name and the remote folder, then a recursive remote remove.
    pub(crate) fn confirm_remote_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let name = match paths.as_slice() {
            [only] => only
                .file_name()
                .unwrap_or(only.as_os_str())
                .to_string_lossy()
                .into_owned(),
            many => format!("{} items", many.len()),
        };
        let location = paths
            .first()
            .and_then(|p| remote::url_of(p))
            .and_then(|url| url.parent())
            .map(|parent| remote::display_text(&parent))
            .unwrap_or_default();
        self.dialog = Some(Dialog::Confirm {
            title: "Delete permanently?".into(),
            lines: vec![name, location],
            pending: Pending::RemoteDelete(paths),
        });
    }

    pub(crate) fn request_trash(&mut self, paths: Vec<PathBuf>) {
        self.context = None;
        match ops::validate(ops::Kind::Trash, &self.source_facts(&paths), None, true) {
            Verdict::Run(paths) => {
                let location = parent_dir(&paths);
                self.confirm_items(
                    "Move to trash?",
                    &paths,
                    &location,
                    Pending::Trash(paths.clone()),
                );
            }
            Verdict::NoOp => {}
            Verdict::Refuse(message) => self.model.status = message.into(),
        }
    }

    /// Asks before an executable or `AppImage` runs. The prompt offers Run and Open with…; a double-click never runs it.
    /// Returns false, changing nothing, when the file cannot run here (not an executable, or a no-exec
    /// mount); the caller then opens it like any other file.
    pub(crate) fn request_run(&mut self, path: &Path) -> bool {
        let Some(identity) = flamewm_explorer::run_file::run_identity(path)
            .filter(|_| flamewm_explorer::run_file::path_allows_exec(path))
        else {
            return false;
        };
        self.context = None;
        self.context_on_entry = false;
        let path = path.to_path_buf();
        let location = parent_dir(std::slice::from_ref(&path));
        self.confirm_items(
            "Run this file?",
            std::slice::from_ref(&path),
            &location,
            Pending::Run(path.clone(), identity),
        );
        // Cancel (slot 3) holds the focus: a stray Enter closes the prompt instead of running the file.
        self.dialog_focus = 3;
        true
    }

    /// Runs the file a Run prompt was shown for, unless the path now names a different file (replaced,
    /// rewritten, or no longer executable) since the prompt: that run is refused, never silently redirected.
    fn run_confirmed(&mut self, path: &Path, shown: flamewm_explorer::run_file::RunIdentity) {
        if flamewm_explorer::run_file::run_identity(path) != Some(shown) {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned();
            self.model.status = format!("Run cancelled: {name} changed after the prompt");
            return;
        }
        self.run_executable(path);
    }

    /// The one reusable confirmation: title, item name (or "N items"), and the location shortened to `~`.
    pub(crate) fn confirm_items(
        &mut self,
        title: &str,
        paths: &[PathBuf],
        location: &Path,
        pending: Pending,
    ) {
        let name = match paths {
            [only] => only
                .file_name()
                .unwrap_or(only.as_os_str())
                .to_string_lossy()
                .into_owned(),
            many => format!("{} items", many.len()),
        };
        let lines = vec![name, ops::display_location(location, &home_dir())];
        self.dialog = Some(Dialog::Confirm {
            title: title.into(),
            lines,
            pending,
        });
    }

    /// Button slots: primary, secondary, tertiary, cancel. Each dialog kind decides what they mean.
    pub(crate) fn dialog_action(&mut self, slot: &str) {
        // Focus starts on the primary button for the next dialog, whatever this one ended on.
        self.dialog_focus = 0;
        // Permissions are edited in the address field; Enter applies, Escape cancels that edit only.
        if let (Some(Dialog::Properties { props, .. }), "primary") = (self.dialog.as_ref(), slot) {
            self.field.set(format!("{:o}", props.mode & 0o7777));
            self.edit = Some(EditMode::Mode);
            return;
        }
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match (dialog, slot) {
            // Closing Properties drops its `ScanOwner`, which cancels the folder-size walk.
            (Dialog::Properties { .. }, _) => {}
            (Dialog::Confirm { pending, .. }, "primary") => self.run_pending(pending),
            // "Open with…" on the Run prompt: the file is not run; the chooser picks an app for it.
            (
                Dialog::Confirm {
                    pending: Pending::Run(path, _),
                    ..
                },
                "secondary",
            ) => self.request_open_with(path),
            (Dialog::Confirm { .. }, _) => {}
            (
                Dialog::HostKey {
                    url,
                    prompt: Some(prompt),
                    ..
                },
                "primary",
            ) => self.save_host_key(url, prompt),
            (Dialog::HostKey { .. }, _) => {}
            (Dialog::AuthFailed { url, .. }, "primary") => {
                if self.tab_shows(&url) {
                    self.scan();
                }
            }
            (Dialog::AuthFailed { .. }, _) => {}
            (Dialog::Access { diagnosis }, slot) => self.run_access_fix(diagnosis, slot),
            (
                Dialog::Conflicts {
                    sources,
                    directory,
                    move_it,
                    ..
                },
                "primary",
            ) => self.run_pending(Pending::Transfer {
                sources,
                directory,
                move_it,
                conflict: Conflict::Skip,
            }),
            (
                Dialog::Conflicts {
                    sources,
                    directory,
                    move_it,
                    ..
                },
                "secondary",
            ) => self.run_pending(Pending::Transfer {
                sources,
                directory,
                move_it,
                conflict: Conflict::KeepBoth,
            }),
            (
                Dialog::Conflicts {
                    sources,
                    directory,
                    move_it,
                    count,
                },
                "tertiary",
            ) => {
                self.dialog = Some(Dialog::Confirm {
                    title: "Replace existing items?".into(),
                    lines: vec![format!(
                        "Replace {count} existing item(s)? Replaced items are not recoverable."
                    )],
                    pending: Pending::Transfer {
                        sources,
                        directory,
                        move_it,
                        conflict: Conflict::Replace,
                    },
                });
            }
            (Dialog::Conflicts { .. }, _) => {}
        }
    }

    /// Starts a confirmed operation. Every variant shares the one worker and the `busy` flag, so a
    /// dialog confirmed while another job runs is refused, not queued: that job's completion would
    /// clear `busy` while this one still waits behind it.
    pub(crate) fn run_pending(&mut self, pending: Pending) {
        if self.refuse_if_busy() {
            return;
        }
        match pending {
            Pending::Delete(paths) => {
                self.removal_paths.clone_from(&paths);
                if self.tx.send(WorkerJob::Delete { paths }).is_ok() {
                    self.busy = true;
                    self.model.status = "Deleting…".into();
                } else {
                    self.removal_paths.clear();
                }
            }
            Pending::Trash(paths) => {
                let len = paths.len();
                self.removal_paths.clone_from(&paths);
                if self.tx.send(WorkerJob::Trash { paths }).is_ok() {
                    self.busy = true;
                    self.model.status = format!("Moving {len} item(s) to Trash…");
                } else {
                    self.removal_paths.clear();
                    self.model.status = "Trash worker unavailable".into();
                }
            }
            Pending::EmptyTrash(base) => {
                if self.tx.send(WorkerJob::EmptyTrash { base }).is_ok() {
                    self.busy = true;
                    self.model.status = "Emptying Trash…".into();
                }
            }
            Pending::Transfer {
                sources,
                directory,
                move_it,
                conflict,
            } => self.send_transfer(sources, directory, move_it, conflict),
            Pending::Drop {
                sources,
                directory,
                force_copy,
            } => {
                let text = if force_copy {
                    "Copying dropped items…"
                } else {
                    "Transferring dropped items…"
                };
                if self
                    .tx
                    .send(WorkerJob::Drop {
                        sources,
                        directory,
                        force_copy,
                        cancel: self.cancel.clone(),
                    })
                    .is_ok()
                {
                    self.busy = true;
                    self.progress = None;
                    self.activity = None;
                    self.model.status = text.into();
                } else {
                    self.model.status = "Transfer worker unavailable".into();
                }
            }
            Pending::RemoteCopy { sources, directory } => {
                self.start_remote_copy(sources, directory);
            }
            Pending::RemoteDelete(paths) => {
                let urls: Vec<RemoteUrl> = paths.iter().filter_map(|p| remote::url_of(p)).collect();
                if !urls.is_empty() {
                    self.send_remote(RemoteOp::Delete { urls }, "Deleting…");
                }
            }
            Pending::Run(path, shown) => self.run_confirmed(&path, shown),
        }
    }
}

impl ExplorerApp {
    /// Ctrl+C / Ctrl+X in an active text field: the selection goes to the system clipboard (cut also removes it).
    pub(crate) fn field_copy(&mut self, cut: bool) {
        let text = if cut {
            self.field.cut_selection()
        } else {
            self.field.selected_text()
        };
        let Some(text) = text else { return };
        aux_pool().submit(move || match Clipboard::connect() {
            Ok(clipboard) => {
                if let Err(error) = clipboard.set_text(&text) {
                    eprintln!("flamewm-explorer: text clipboard unavailable: {error}");
                }
            }
            Err(error) => eprintln!("flamewm-explorer: system clipboard unavailable: {error}"),
        });
    }

    /// Ctrl+V in an active text field: reads the clipboard text off the UI thread; `FieldPaste` inserts it.
    pub(crate) fn request_field_paste(&mut self) {
        let Some((tx, mut wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            return;
        };
        aux_pool().submit(move || {
            let text = Clipboard::connect()
                .ok()
                .and_then(|clipboard| clipboard.get_text().ok().flatten());
            if let Some(text) = text
                && tx.send(WorkerResult::FieldPaste(text)).is_ok()
            {
                let _ = wake.write_all(&[1]);
            }
        });
    }

    /// Inserts pasted text into the active field as one line.
    pub(crate) fn apply_field_paste(&mut self, text: &str) {
        if self.edit.is_none() {
            return;
        }
        // Runs of control characters (newlines, tabs) become one space, so "a\nb" stays two words.
        let line = text
            .split(char::is_control)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        self.field.insert(&line);
    }
}

#[cfg(test)]
mod clash_count_tests {
    use super::*;

    #[test]
    fn counts_only_sources_whose_name_is_taken() {
        let sources = vec![
            PathBuf::from("/a/x"),
            PathBuf::from("/a/y"),
            PathBuf::from("/a/.hidden"),
        ];
        let mut asked = Vec::new();
        let count = count_clashes(&sources, |n| {
            asked.push(n.to_os_string());
            n.to_str() == Some("x") || n.to_str() == Some(".hidden")
        });
        assert_eq!(count, 2);
        assert_eq!(asked.len(), 3);
    }

    #[test]
    fn a_source_without_a_file_name_never_clashes() {
        assert_eq!(count_clashes(&[PathBuf::from("/")], |_| true), 0);
        assert_eq!(count_clashes(&[], |_| true), 0);
    }
}

#[cfg(test)]
mod source_facts_tests {
    use super::*;

    #[test]
    fn listed_rows_cost_no_stat_and_each_unlisted_path_costs_one() {
        let listed = vec![
            crate::Entry::new(PathBuf::from("/l/dir"), "dir".into(), true, false, 0, None),
            crate::Entry::new(
                PathBuf::from("/l/file"),
                "file".into(),
                false,
                false,
                3,
                None,
            ),
        ];
        let paths = vec![
            PathBuf::from("/l/dir"),
            PathBuf::from("/l/file"),
            PathBuf::from("/elsewhere/a"),
            PathBuf::from("/elsewhere/b"),
        ];
        let mut calls = Vec::new();
        let facts = source_facts_from(&paths, &listed, |path| {
            calls.push(path.to_path_buf());
            (path.ends_with("a")).then_some(true)
        });
        assert_eq!(
            calls,
            vec![PathBuf::from("/elsewhere/a"), PathBuf::from("/elsewhere/b")]
        );
        assert_eq!(facts.len(), 4);
        assert!(facts[0].exists && facts[0].is_dir);
        assert!(facts[1].exists && !facts[1].is_dir);
        assert!(facts[2].exists && facts[2].is_dir);
        assert!(!facts[3].exists);
    }
}

#[cfg(test)]
mod busy_guard_tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_confirmed_operation_while_busy_is_refused_and_never_queued() {
        let (tx, rx) = mpsc::channel();
        let (scan_tx, _scan_rx) = mpsc::channel();
        let (chooser_tx, _chooser_rx) = mpsc::channel();
        let mut app = ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx);
        app.busy = true;
        let path = PathBuf::from("/tmp/flamewm-busy-guard");
        app.run_pending(Pending::Trash(vec![path.clone()]));
        app.run_pending(Pending::Delete(vec![path.clone()]));
        app.run_pending(Pending::Transfer {
            sources: vec![path],
            directory: PathBuf::from("/tmp"),
            move_it: true,
            conflict: Conflict::KeepBoth,
        });
        assert!(
            rx.try_recv().is_err(),
            "no job may be queued behind the running one"
        );
        assert_eq!(app.model.status, "File operation already in progress");
    }
}

#[cfg(test)]
mod verdict_tests {
    use super::*;
    use flamewm_explorer::ops::{self, Verdict};

    #[test]
    fn symlinked_alias_of_the_source_folder_is_already_there() {
        let base = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("flamewm-verdict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let real = base.join("real");
        let alias = base.join("alias");
        let other = base.join("other");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        std::fs::write(real.join("item"), b"x").unwrap();
        let source = ops::Source { path: real.join("item"), exists: true, is_dir: false };

        // Moving into the alias of its own folder changes nothing: no prompt, no move.
        assert_eq!(resolve_verdict(ops::Kind::Move, std::slice::from_ref(&source), &alias), Verdict::NoOp);
        // A different folder still runs the move.
        assert_eq!(
            resolve_verdict(ops::Kind::Move, std::slice::from_ref(&source), &other),
            Verdict::Run(vec![real.join("item")])
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
