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
}
