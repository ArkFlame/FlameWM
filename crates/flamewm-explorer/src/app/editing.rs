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
        if matches!(mode, EditMode::Rename | EditMode::PlaceName) {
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
