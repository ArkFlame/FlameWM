use super::super::*;

impl ExplorerApp {
    /// Starts a text edit. `select` marks a char range that the next typed character replaces.
    pub(crate) fn begin_edit(
        &mut self,
        mode: EditMode,
        text: String,
        select: Option<(usize, usize)>,
    ) {
        // A new rename starts clean: the previous attempt's refusal must not linger in the status strip.
        if matches!(
            mode,
            EditMode::Rename | EditMode::BulkRename | EditMode::PlaceName
        ) {
            self.activity = None;
        }
        self.edit = Some(mode);
        match select {
            Some(range) => self.field.set_selected(text, range),
            None => self.field.set(text),
        }
    }

    /// Applies a finished text edit: address, search, permissions, place name or file rename.
    pub(crate) fn commit_edit(&mut self, edit: EditMode, content: &str) {
        match edit {
            EditMode::Path => match parse_address(content, &home_dir()) {
                Ok(AddressTarget::Local(path)) => self.commit_local_address(path),
                Ok(AddressTarget::Remote(url)) => self.navigate(remote::to_path(&url)),
                Ok(AddressTarget::ExternalUri(uri)) => {
                    let mut command = Command::new("xdg-open");
                    command.arg(&uri);
                    match flamewm_applications::spawn_reaped(&mut command) {
                        Ok(_) => {
                            self.model.status =
                                "Remote URL passed to the installed system handler".into();
                        }
                        Err(e) => self.model.status = format!("Remote handler unavailable: {e}"),
                    }
                }
                Err(reason) => self.model.status = reason,
            },
            EditMode::Search => self.start_search(content.to_owned()),
            EditMode::Mode => self.apply_mode(content),
            EditMode::Select => self.select_matching(content),
            EditMode::PlaceName => {
                self.context_place = None;
                if let Some(path) = self.rename_target.take() {
                    self.mutate_bookmark(&path, |items, index| {
                        bookmarks::rename(items, index, content)
                    });
                }
            }
            EditMode::Rename => {
                if let Some(path) = self.rename_target.clone() {
                    self.commit_rename(path, content);
                }
            }
            EditMode::BulkRename => self.commit_bulk_rename(content),
        }
    }

    /// Starts the inline rename of `path`: the name cell becomes the field, with the stem selected (folders select all).
    pub(crate) fn begin_inline_rename(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let folder = self
            .model
            .tab()
            .entry_for_path(&path)
            .is_some_and(|entry| entry.directory);
        let select = flamewm_explorer::rename_selection(&name, folder);
        self.rename_target = Some(path);
        self.begin_edit(EditMode::Rename, name, Some(select));
    }

    /// Opens the batch-rename field for several selected items. The typed pattern names them all, `#` runs
    /// becoming counters (see `bulk_rename::plan`). Items from one folder only, and never in a remote folder.
    pub(crate) fn begin_bulk_rename(&mut self, paths: Vec<PathBuf>) {
        if remote::is_remote(self.model.tab().path()) {
            self.model.status = "Batch rename is not available in remote folders yet".into();
            return;
        }
        let folder = self.model.tab().path().to_path_buf();
        if paths.iter().any(|path| path.parent() != Some(folder.as_path())) {
            self.model.status = "Select items from one folder to rename them together".into();
            return;
        }
        let count = paths.len();
        let text = "Item #".to_owned();
        let len = text.chars().count();
        self.bulk_rename = Some(paths);
        self.begin_edit(EditMode::BulkRename, text, Some((0, len)));
        self.model.status = format!("Type a name pattern for {count} items; # is the number");
    }

    /// Plans the batch from the typed pattern and hands the accepted renames to the file worker. A refusal
    /// keeps the field and its items, so the typed pattern is never lost and Enter retries.
    pub(crate) fn commit_bulk_rename(&mut self, content: &str) {
        let Some(sources) = self.bulk_rename.clone() else {
            self.edit = None;
            return;
        };
        let Some(names) = sources
            .iter()
            .map(|path| path.file_name().and_then(|name| name.to_str()))
            .collect::<Option<Vec<&str>>>()
        else {
            self.model.status = "Some names are not UTF-8: rename those items one at a time".into();
            return;
        };
        // The folder's names are read only for the plan, so no borrow of the model outlives it.
        let planned = {
            let existing: std::collections::HashSet<&str> = self
                .model
                .tab()
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect();
            flamewm_explorer::bulk_rename::plan(&names, content, 1, &existing)
        };
        let planned = match planned {
            Ok(planned) => planned,
            Err(error) => {
                self.activity = Some(error.clone());
                self.model.status = error;
                return;
            }
        };
        let mut renames: Vec<flamewm_explorer::bulk_rename::Rename> =
            Vec::with_capacity(sources.len());
        for ((from, old), new) in sources.iter().zip(&names).zip(planned) {
            if *old != new {
                renames.push((from.clone(), from.with_file_name(new)));
            }
        }
        if renames.is_empty() {
            self.bulk_rename = None;
            self.edit = None;
            self.model.status = "Names unchanged".into();
            return;
        }
        if self.refuse_if_busy() {
            return;
        }
        self.activity = None;
        self.op_path = sources
            .first()
            .and_then(|path| path.parent())
            .map(|p| (p.to_path_buf(), flamewm_explorer::access::Operation::Open));
        if self.tx.send(WorkerJob::BulkRename { renames }).is_ok() {
            self.busy = true;
            self.model.status = "Renaming…".into();
        } else {
            self.model.status = "File worker unavailable".into();
        }
    }

    /// Chooses the row to keep selected after `removed` left the folder, as Dolphin and Nautilus do, and
    /// records it to be selected by the listing that follows. Call it before that rescan, while the rows
    /// still on screen are the ones the removal ran against. `failed` paths stayed, so they are not removed.
    pub(crate) fn plan_selection_after_removal(&mut self, removed: &[PathBuf], failed: &[PathBuf]) {
        let tab = self.model.tab();
        let mut rows: Vec<usize> = removed
            .iter()
            .filter(|path| !failed.contains(path))
            .filter_map(|path| tab.visible_index_of(path))
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let len = tab.filtered_count();
        let Some(next) = flamewm_explorer::removal_selection::row_after_removal(len, &rows) else {
            return;
        };
        // Survivors keep their order, so the `next`-th survivor is the row that sits at `next` in the new list.
        let survivor = (0..len).filter(|row| rows.binary_search(row).is_err()).nth(next);
        let Some(path) = survivor
            .and_then(|row| tab.visible_nth(row))
            .map(|entry| entry.path.clone())
        else {
            return;
        };
        self.pending_selection = Some(PendingSelection {
            folder: tab.path().to_path_buf(),
            path,
            rename: false,
        });
    }

    /// Applies the selection a finished action left pending, once a listing of its folder arrives. The first
    /// current listing of that folder ends the request, whether or not the row is there: a listing that
    /// started before the action is stale and never reaches here, because `apply_listing` drops it.
    pub(crate) fn apply_pending_selection(&mut self, listed: &Path) {
        let Some(pending) = self.pending_selection.take() else {
            return;
        };
        if pending.folder.as_path() != listed || listed != self.model.tab().path() {
            return;
        }
        let Some(index) = self.model.tab().visible_index_of(&pending.path) else {
            return;
        };
        let rows = self.visible_rows();
        let tab = self.model.tab_mut();
        tab.select_one(pending.path.clone());
        tab.reveal(index, rows);
        if pending.rename && self.dialog.is_none() && self.edit.is_none() {
            self.begin_inline_rename(pending.path);
        }
    }

    /// Validates the typed name, then renames `path` through the remote client or the local file worker.
    /// A refusal keeps the field and its target: the typed name is never lost and Enter retries.
    pub(crate) fn commit_rename(&mut self, path: PathBuf, content: &str) {
        let name = match rename_name(content) {
            Ok(name) => name,
            Err(error) => {
                self.activity = Some(error.clone());
                self.model.status = error;
                return;
            }
        };
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().as_ref() == name.as_str())
        {
            // A no-op commit ends the edit like a finished rename, so a click elsewhere can close it.
            self.activity = None;
            self.edit = None;
            self.rename_target = None;
            self.model.status = "Name unchanged".into();
            return;
        }
        if self.refuse_if_busy() {
            return;
        }
        // Committing hides a previous refusal; a failure below is reported by the completion handler.
        self.activity = None;
        if let Some(from) = remote::url_of(&path) {
            match from.parent() {
                Some(parent) => match parent.try_join(&name) {
                    Ok(to) => {
                        self.send_remote(RemoteOp::Rename { from, to }, "Renaming…");
                    }
                    // Refused like a bad local name: the field and its target stay, so Enter retries.
                    Err(_) => {
                        let text = format!(
                            "{name:?} is not a valid remote name: use one name, without / or control characters"
                        );
                        self.activity = Some(text.clone());
                        self.model.status = text;
                    }
                },
                None => self.model.status = "Cannot rename this folder".into(),
            }
        } else {
            let to = path.with_file_name(name);
            self.op_path = path
                .parent()
                .map(|p| (p.to_path_buf(), flamewm_explorer::access::Operation::Open));
            if self.tx.send(WorkerJob::Rename { from: path, to }).is_ok() {
                self.busy = true;
                self.model.status = "Renaming…".into();
            } else {
                self.model.status = "File worker unavailable".into();
            }
        }
    }

    /// Ctrl+S: selects the visible rows whose names match the typed pattern. An empty pattern changes nothing.
    pub(crate) fn select_matching(&mut self, content: &str) {
        let pattern = content.trim();
        if pattern.is_empty() {
            self.model.status = "Type a pattern to select, such as *.png".into();
            return;
        }
        let count = self.model.tab_mut().select_matching_filtered(pattern);
        self.model.status = if count == 0 {
            format!("No items match \"{pattern}\"")
        } else {
            format!("Selected {count} matching \"{pattern}\"")
        };
    }
}

/// The rename validator plus the specific reason a name was refused, for the user-facing message.
fn rename_name(content: &str) -> Result<String, String> {
    flamewm_desktop_core::file_actions::validate_rename_name(content).map_err(|error| {
        if error.message != "invalid rename name" {
            return error.to_string();
        }
        let name = content.trim();
        if name.is_empty() {
            "Enter a file name".to_owned()
        } else if name == "." || name == ".." {
            format!("\"{name}\" is not a file name")
        } else if name.contains('/') {
            "A file name cannot contain \"/\"".to_owned()
        } else if name.len() > 255 {
            "That file name is too long".to_owned()
        } else if name.contains('\0') {
            "A file name cannot contain a NUL character".to_owned()
        } else {
            "That file name is not allowed".to_owned()
        }
    })
}
