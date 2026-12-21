//! Data-only icon and cursor theme catalog. Discovery never executes or follows
//! `Inherits` beyond the cycle-safe chain helper shared with `icon_theme`.

mod archive;
pub mod cursor;
pub mod import;
mod xz;

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use flamewm_api::safe_config::O_NOFOLLOW;

use crate::icon_theme::{IconThemeIndex, parse_ini_value, search_roots};

const O_NONBLOCK: i32 = 0o4_000;

/// Read a regular file without following a final symlink. The cap applies to
/// bytes actually read from the open handle, not to a prior `stat`. Reads at
/// most `limit + 1` bytes; `Ok(None)` means the file holds more than `limit`.
pub(crate) fn read_regular_capped(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut buf = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut buf)?;
    let fits = buf.len() as u64 <= limit;
    Ok(fits.then_some(buf))
}

/// Largest `index.theme` read during discovery. Real indexes are tens to a few hundred KB; a
/// larger file is listed like an unreadable one instead of being read whole.
const MAX_INDEX_THEME_BYTES: u64 = 1 << 20;

/// Reads a theme `index.theme` as UTF-8 text, at most [`MAX_INDEX_THEME_BYTES`]. Unlike
/// `read_regular_capped` it follows a final symlink, as `fs::read_to_string` did, so themes that
/// link their index keep working.
fn read_index_theme(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_INDEX_THEME_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_INDEX_THEME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "theme index too large",
        ));
    }
    Ok(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeKind {
    Icon,
    Cursor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub root: PathBuf,
    /// `index.theme` was readable and the kind-specific requirement holds.
    pub valid: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ThemeCatalog {
    entries: Vec<ThemeEntry>,
}

impl ThemeCatalog {
    /// Scan `~/.icons` and `<data_dir>/icons` for each entry of `data_dirs`
    /// (user data home first, then bundled prefixes). The first root wins per
    /// `(kind, id)`.
    #[must_use]
    pub fn discover(data_dirs: &[PathBuf]) -> Self {
        let mut seen: HashSet<(ThemeKind, String)> = HashSet::new();
        let mut entries = Vec::new();
        for root in search_roots(data_dirs) {
            let Ok(read) = fs::read_dir(&root) else {
                eprintln!(
                    "flamewm: theme root {} unreadable; skipping all themes under it; blast_radius=works:other-roots,icons,settings|degraded:themes-under-root",
                    root.display()
                );
                continue;
            };
            let mut dirs: Vec<PathBuf> = read.filter_map(Result::ok).map(|e| e.path()).collect();
            dirs.sort();
            for dir in dirs {
                let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                    continue;
                };
                let index = dir.join("index.theme");
                if !dir.is_dir() {
                    continue;
                }
                // Cursor-only packages frequently omit index.theme. A usable cursors/ directory
                // is sufficient to expose them in Settings without mislabelling them as icons.
                let has_cursors = dir.join("cursors").join("left_ptr").is_file();
                if !index.is_file() && !has_cursors {
                    continue;
                }
                let text = read_index_theme(&index);
                let readable = text.is_ok();
                if !readable && index.is_file() {
                    eprintln!(
                        "flamewm: theme index {} unreadable; listing theme {} with no directories; blast_radius=works:theme-entry,cursor-preview|degraded:icon-directories,theme-name",
                        index.display(),
                        id
                    );
                }
                let text = text.unwrap_or_default();
                let parsed = IconThemeIndex::parse(&id, &text);
                let name =
                    parse_ini_value(&text, "Icon Theme", "Name").unwrap_or_else(|| id.clone());
                let mut push = |kind: ThemeKind, name: String, valid: bool| {
                    entries.push(ThemeEntry {
                        id: id.clone(),
                        name,
                        kind,
                        root: dir.clone(),
                        valid,
                    });
                };
                if !parsed.directories.is_empty() && seen.insert((ThemeKind::Icon, id.clone())) {
                    // `Directories=` is theme-relative: an absolute or `..` entry would make `join`
                    // probe outside the theme (`join("/etc")` replaces the base), so it never validates.
                    let valid = readable
                        && parsed.directories.iter().any(|d| {
                            let relative = Path::new(d).components().all(|part| {
                                matches!(part, Component::Normal(_) | Component::CurDir)
                            });
                            relative && dir.join(d).is_dir()
                        });
                    push(ThemeKind::Icon, name.clone(), valid);
                }
                if has_cursors && seen.insert((ThemeKind::Cursor, id.clone())) {
                    push(ThemeKind::Cursor, name, true);
                }
            }
        }
        Self { entries }
    }

    #[must_use]
    pub fn entries(&self) -> &[ThemeEntry] {
        &self.entries
    }

    #[must_use]
    pub fn find(&self, kind: ThemeKind, id: &str) -> Option<&ThemeEntry> {
        self.entries.iter().find(|e| e.kind == kind && e.id == id)
    }
}
