//! Small persistent store for most-recently-used shell identifiers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Maximum number of identifiers retained by [`Recents`].
pub const RECENT_LIMIT: usize = 8;

/// Most-recently-used identifiers, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recents {
    /// Recent identifiers in newest-first order.
    pub items: Vec<String>,
}

impl Recents {
    /// Move `id` to the front, removing any previous copy and enforcing the size limit.
    pub fn push(&mut self, id: &str) {
        self.items.retain(|item| item != id);
        self.items.insert(0, id.to_owned());
        self.items.truncate(RECENT_LIMIT);
    }

    /// Load newline-separated identifiers. Missing or unreadable files produce an empty store.
    #[must_use]
    pub fn load(path: impl AsRef<Path>) -> Self {
        let Ok(contents) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut recents = Self::default();
        for id in contents.lines().rev().filter(|id| !id.is_empty()) {
            recents.push(id);
        }
        recents
    }

    /// Atomically replace the newline-separated store using a sibling temporary file.
    pub fn save(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let path = path.as_ref();
        let mut temporary = path.as_os_str().to_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(parent) = parent {
            fs::create_dir_all(parent)?;
        }
        let result = (|| {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&temporary)?;
            for id in self.items.iter().take(RECENT_LIMIT) {
                writeln!(file, "{id}")?;
            }
            file.flush()?;
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

/// Resolve the shell recents path from XDG state storage or the home-directory fallback.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local/state"))
        })?;
    Some(base.join("flamewm/launcher-recents"))
}
