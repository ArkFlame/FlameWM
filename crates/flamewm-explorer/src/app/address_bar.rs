use super::super::*;

impl ExplorerApp {
    /// Turns the path bar into the editable path with every character selected, so Ctrl+C copies the
    /// whole absolute path and typing replaces it. Used by a click on the empty bar, Ctrl+L and F6.
    pub(crate) fn begin_path_edit(&mut self) {
        if matches!(self.edit, Some(EditMode::Path)) {
            return;
        }
        let text = self.model.tab().path().to_string_lossy().into_owned();
        let len = text.chars().count();
        self.begin_edit(EditMode::Path, text, Some((0, len)));
    }

    /// Enter on a local address: a folder is opened, a file opens its folder with the file selected,
    /// and a missing path reports "No such folder" in the status line.
    pub(crate) fn commit_local_address(&mut self, path: PathBuf) {
        // Bounded: a hung mount reads as missing instead of freezing the address commit.
        if crate::probe::is_dir(&path) {
            self.navigate(path);
        } else if crate::probe::is_file(&path) {
            self.open_containing(path);
        } else {
            self.model.status = format!("No such folder: {}", path.display());
        }
    }

    /// Completes a typed final component from the active tab's already loaded listing.
    /// It deliberately does not inspect another directory or perform filesystem I/O.
    pub(crate) fn complete_from_listing(&mut self) {
        if !matches!(self.edit, Some(EditMode::Path)) {
            return;
        }
        let text = &self.field.text;
        let Some((parent, typed)) = text.rsplit_once('/') else {
            return;
        };
        if typed.is_empty() {
            return;
        }
        let parent = if parent.is_empty() {
            PathBuf::from("/")
        } else {
            PathBuf::from(parent)
        };
        if parent != self.model.tab().path() {
            return;
        }
        let Some(entry) = self.model.tab().entries.iter().find(|entry| {
            entry.directory
                && entry
                    .name
                    .get(..typed.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(typed))
        }) else {
            return;
        };
        let base_len = text.len() - typed.len();
        let completion = format!("{}{}", text.get(..base_len).unwrap_or_default(), entry.name);
        if completion == *text {
            return;
        }
        let prefix_chars = completion.len() - entry.name.len() + typed.len();
        let end = completion.chars().count();
        let start = completion[..prefix_chars].chars().count();
        self.field.set_selected(completion, (start, end));
    }
}
