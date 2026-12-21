use super::*;

pub const MAX_BOOKMARKS: usize = 128;
const MAX_LABEL_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub path: PathBuf,
    /// Custom label; `None` means the path's file name is shown.
    pub label: Option<String>,
}

impl Bookmark {
    #[must_use]
    pub fn display_name(&self) -> String {
        self.label.clone().unwrap_or_else(|| {
            self.path
                .file_name()
                .unwrap_or(self.path.as_os_str())
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// Strips control characters and caps length. Used for labels from bookmarks and devices.
#[must_use]
pub fn sanitize_label(raw: &str) -> String {
    // One allocation per label: leading whitespace is skipped as it is pushed and the tail is cut in
    // place. Collecting and then calling `trim().to_owned()` allocated twice per sidebar rebuild.
    let mut out = String::with_capacity(raw.len().min(MAX_LABEL_CHARS * 4));
    for ch in raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL_CHARS)
    {
        if out.is_empty() && ch.is_whitespace() {
            continue;
        }
        out.push(ch);
    }
    let end = out.trim_end().len();
    out.truncate(end);
    out
}

/// Encodes an absolute path as a `file://` URI, percent-encoding everything outside the unreserved set.
#[must_use]
pub fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    format!(
        "file://{}",
        flamewm_api::uri::percent_encode_path(path.as_os_str().as_bytes())
    )
}

/// Parses a GTK `bookmarks` file. Non-`file://` and malformed lines are ignored.
#[must_use]
pub fn parse_bookmarks(text: &str) -> Vec<Bookmark> {
    text.lines()
        .filter_map(|line| {
            let (uri, label) = match line.split_once(' ') {
                Some((uri, label)) => (uri, Some(sanitize_label(label)).filter(|l| !l.is_empty())),
                None => (line, None),
            };
            // Byte-level decode: a non-UTF-8 path written by `add_bookmark` must still parse.
            let path = crate::unescape_uri(uri.trim())?;
            path.is_absolute().then_some(Bookmark { path, label })
        })
        .take(MAX_BOOKMARKS)
        .collect()
}

pub fn render_bookmarks(items: &[Bookmark]) -> String {
    let mut out = String::new();
    for item in items.iter().take(MAX_BOOKMARKS) {
        out.push_str(&file_uri(&item.path));
        if let Some(label) = item
            .label
            .as_deref()
            .map(sanitize_label)
            .filter(|l| !l.is_empty())
        {
            out.push(' ');
            out.push_str(&label);
        }
        out.push('\n');
    }
    out
}

/// Adds a bookmark at the end unless the path is already present or the list is full.
pub fn add(items: &mut Vec<Bookmark>, path: &Path) -> bool {
    if items.len() >= MAX_BOOKMARKS || items.iter().any(|b| b.path == path) {
        return false;
    }
    items.push(Bookmark {
        path: path.to_path_buf(),
        label: None,
    });
    true
}

pub fn remove(items: &mut Vec<Bookmark>, index: usize) -> Option<Bookmark> {
    (index < items.len()).then(|| items.remove(index))
}

pub fn rename(items: &mut [Bookmark], index: usize, label: &str) -> bool {
    let Some(item) = items.get_mut(index) else {
        return false;
    };
    let label = sanitize_label(label);
    item.label = (!label.is_empty()).then_some(label);
    true
}

/// Moves the item at `from` so that it ends up at `to` (clamped to the list bounds).
pub fn reorder(items: &mut Vec<Bookmark>, from: usize, to: usize) -> bool {
    if from >= items.len() {
        return false;
    }
    let item = items.remove(from);
    items.insert(to.min(items.len()), item);
    true
}

/// Resolves the GTK bookmarks file location (`$XDG_CONFIG_HOME/gtk-3.0/bookmarks`).
#[must_use]
pub fn bookmarks_file(config_home: &Path) -> PathBuf {
    config_home.join("gtk-3.0/bookmarks")
}

#[must_use]
pub fn load_bookmarks(file: &Path) -> Vec<Bookmark> {
    flamewm_api::safe_config::read_text(file)
        .map(|text| parse_bookmarks(&text))
        .unwrap_or_default()
}

/// Atomically replaces the bookmarks file (write temp file, fsync, rename).
pub fn save_bookmarks(file: &Path, items: &[Bookmark]) -> io::Result<()> {
    let parent = file
        .parent()
        .ok_or_else(|| io::Error::other("bookmarks path has no parent"))?;
    fs::create_dir_all(parent)?;
    // Entries this sidebar does not show (`sftp://`, `smb://`, ... added by other GTK apps) are kept
    // verbatim after ours, so editing the visible list never deletes them.
    let foreign: String = match flamewm_api::safe_config::read_text(file) {
        // Load keeps only MAX_BOOKMARKS of these lines, so rewriting a longer list would drop the rest.
        Ok(text)
            if text
                .lines()
                .filter(|line| line.trim_start().starts_with("file://"))
                .count()
                > MAX_BOOKMARKS =>
        {
            return Err(io::Error::other(
                "bookmarks not rewritten: the file holds more entries than the sidebar keeps",
            ));
        }
        Ok(text) => text
            .lines()
            .filter(|line| {
                let line = line.trim_start();
                !line.is_empty() && !line.starts_with("file://")
            })
            .flat_map(|line| [line, "\n"])
            .collect(),
        Err(flamewm_api::safe_config::ReadFailure::NotFound) => String::new(),
        // An unreadable, oversized or non-UTF-8 file may hold entries we cannot carry over: keep it.
        Err(failure) => {
            return Err(io::Error::other(format!(
                "bookmarks not rewritten, existing file unusable: {}",
                flamewm_api::safe_config::failure_reason(failure)
            )));
        }
    };
    // Per-process name: two Explorer windows must not truncate each other's temp file.
    let temp = parent.join(format!(".bookmarks.flamewm-tmp{}", std::process::id()));
    let written = (|| -> io::Result<()> {
        let mut out = fs::File::create(&temp)?;
        out.write_all(render_bookmarks(items).as_bytes())?;
        out.write_all(foreign.as_bytes())?;
        out.sync_all()?;
        fs::rename(&temp, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_refuses_to_drop_file_entries_beyond_the_sidebar_cap() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-bookmarks-cap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("bookmarks");
        let text: String = (0..=MAX_BOOKMARKS)
            .map(|i| format!("file:///tmp/b{i}\n"))
            .collect();
        fs::write(&file, &text).unwrap();
        let items = load_bookmarks(&file);
        assert!(save_bookmarks(&file, &items).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_utf8_bookmark_round_trips_through_add_format_and_parse() {
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/caf\xFF dir"));
        let line = format!("{} Odd", file_uri(&path));
        assert_eq!(line, "file:///tmp/caf%FF%20dir Odd");
        let parsed = parse_bookmarks(&line);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, path);
        assert_eq!(parsed[0].label.as_deref(), Some("Odd"));
    }
}
