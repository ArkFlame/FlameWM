//! Small persistent store for most-recently-used shell identifiers.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Maximum number of identifiers retained by [`Recents`].
pub const RECENT_LIMIT: usize = 8;

/// Maximum bytes of one identifier retained by [`Recents`]. Desktop-entry
/// identifiers are filename-like and far shorter; this generous bound only
/// rejects pathological strings that [`Recents::push`] would otherwise
/// store (and [`Recents::save`] would otherwise write) without limit.
/// Over-long identifiers are dropped whole, never truncated to a prefix,
/// so two distinct long identifiers cannot collide into one stored id.
pub(crate) const MAX_RECENT_ID_BYTES: usize = 4 * 1024;

/// Maximum bytes read by [`Recents::load`]. Escaping at most doubles an
/// identifier's length (1-byte `\` -> 2 bytes; 3-byte U+FFFD -> 6-byte
/// `\uFFFD`), so a file written by [`Recents::save`] holds at most
/// `RECENT_LIMIT` escaped identifiers plus one newline each. Deriving the
/// cap from that bound, rather than a flat size, means every legitimately
/// saved file fits whole and is never cut mid-line, while a corrupt or
/// bloated file still cannot force an unbounded allocation.
const MAX_RECENTS_BYTES: u64 = RECENT_LIMIT as u64 * (2 * MAX_RECENT_ID_BYTES as u64 + 1);

/// Most-recently-used identifiers, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recents {
    /// Recent identifiers in newest-first order.
    pub items: Vec<String>,
}

impl Recents {
    /// Move `id` to the front, removing any previous copy and enforcing the size limit.
    pub fn push(&mut self, id: &str) {
        if id.len() > MAX_RECENT_ID_BYTES {
            return;
        }
        self.items.retain(|item| item != id);
        self.items.insert(0, id.to_owned());
        self.items.truncate(RECENT_LIMIT);
    }

    /// Load newline-separated identifiers, unescaping each line with
    /// `unescape_id`. Only `path` itself is read, so a stale `.tmp`
    /// sibling left by an interrupted save is ignored. Missing or unreadable
    /// files produce an empty store. Bytes are decoded lossily and lines
    /// containing invalid UTF-8 are skipped, so one corrupt line cannot
    /// discard the valid entries around it; reads are capped at
    /// [`MAX_RECENTS_BYTES`], and a final line cut off by that cap is dropped.
    /// Entries naming apps that no longer exist are kept here and filtered
    /// where they are used: consumers intersect recents with the live app
    /// catalog, so a stale identifier never surfaces as a phantom entry.
    #[must_use]
    pub fn load(path: impl AsRef<Path>) -> Self {
        let Ok(mut file) = fs::File::open(path) else {
            return Self::default();
        };
        let mut bytes = Vec::new();
        if file
            .by_ref()
            .take(MAX_RECENTS_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return Self::default();
        }
        if bytes.len() as u64 > MAX_RECENTS_BYTES {
            bytes.truncate(MAX_RECENTS_BYTES as usize);
            // Drop the final line cut off by the cap at the byte level,
            // before decoding: cutting at the last newline (ASCII) can
            // neither split a character in a retained line nor leave a
            // partial prefix that could decode to a shorter valid id,
            // and popping after filtering would instead discard the last
            // surviving valid entry when the partial line was already
            // filtered out for containing U+FFFD.
            match bytes.iter().rposition(|byte| *byte == b'\n') {
                Some(last_newline) => bytes.truncate(last_newline + 1),
                None => bytes.clear(),
            }
        }
        let contents = String::from_utf8_lossy(&bytes);
        let lines: Vec<String> = contents
            .lines()
            .filter(|id| !id.is_empty() && !id.contains('\u{fffd}'))
            .map(unescape_id)
            .filter(|id| !id.is_empty())
            .collect();
        let mut recents = Self::default();
        for id in lines.into_iter().rev() {
            recents.push(&id);
        }
        recents
    }

    /// Durably and atomically replace the newline-separated store using a
    /// sibling temporary file: the `.tmp` file is flushed and synced before
    /// the rename, and the parent directory is synced after it, mirroring
    /// the launcher's production saver (`save_recents_durably`), so power
    /// loss cannot publish an unsynced file or lose the rename. Each
    /// identifier is escaped with `escape_id`, so an
    /// identifier containing a newline, carriage return, tab, backslash, or
    /// the replacement character stays on its own line instead of splitting
    /// into phantom entries or being dropped on load. Identifiers without
    /// those characters are written unchanged, keeping the format identical
    /// for ordinary ids; an older reader still loads them, and a newer
    /// reader leaves unknown escape sequences untouched.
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
                if !id.is_empty() && id.len() <= MAX_RECENT_ID_BYTES {
                    writeln!(file, "{}", escape_id(id))?;
                }
            }
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, path)?;
            let directory = parent.unwrap_or_else(|| Path::new("."));
            fs::File::open(directory)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

/// Escape one identifier for a single line of the recents file: backslash,
/// newline, carriage return, and tab get a backslash escape, and the
/// replacement character (which [`Recents::load`] treats as corrupt) is
/// written as its `\uXXXX` form. Everything else is written verbatim.
pub(crate) fn escape_id(id: &str) -> String {
    if !id
        .chars()
        .any(|ch| matches!(ch, '\\' | '\n' | '\r' | '\t' | '\u{fffd}'))
    {
        return id.to_owned();
    }
    let mut escaped = String::with_capacity(id.len());
    for ch in id.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\u{fffd}' => escaped.push_str("\\uFFFD"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Reverse [`escape_id`]. Recognized escapes decode to their character, a
/// `\uXXXX` escape decodes when it names a valid char, and anything else
/// after a backslash is kept literal, so files written before escaping
/// existed load unchanged unless they contain a recognized escape sequence.
fn unescape_id(line: &str) -> String {
    if !line.contains('\\') {
        return line.to_owned();
    }
    let mut id = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            id.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => id.push('\\'),
            Some('n') => id.push('\n'),
            Some('r') => id.push('\r'),
            Some('t') => id.push('\t'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let decoded = u32::from_str_radix(&hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|_| hex.len() == 4);
                match decoded {
                    Some(decoded) => id.push(decoded),
                    None => {
                        id.push_str("\\u");
                        id.push_str(&hex);
                    }
                }
            }
            Some(other) => {
                id.push('\\');
                id.push(other);
            }
            None => id.push('\\'),
        }
    }
    id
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
