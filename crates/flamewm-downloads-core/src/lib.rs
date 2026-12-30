//! Downloads organizer policy: extension classification, collision-free names, the once-only
//! notice latch and the no-replace move into category folders. The desktop process owns the
//! inotify watch and scheduling; nothing here touches X11 or the reactor.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use rustix::fs::{Mode, OFlags};

/// Exact text of the one-time notice shown after the first real move.
pub const NOTICE_TEXT: &str = "FlameWM organizes your downloads automatically into category folders. You can disable this in the settings.";

/// A file that stopped changing for this long is moved even without a close/rename signal.
pub const STABLE_AFTER: std::time::Duration = std::time::Duration::from_millis(1500);

/// Poll cadence while a candidate file is still settling. A consumer arms this only while it
/// tracks a candidate name; once nothing is tracked the settle timer is cleared, so an idle
/// organizer holds no timer and costs no wakeup.
pub const POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Upper bound of moves per scheduling tick so a burst cannot starve the UI loop.
pub const MAX_MOVES_PER_TICK: usize = 32;

const MAX_NAME_ATTEMPTS: u32 = 100;
const PARTIAL_SUFFIXES: &[&str] = &[
    "crdownload",
    "part",
    "download",
    "tmp",
    "opdownload",
    "partial",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Documents,
    Text,
    Multimedia,
    Archives,
    Packages,
}

impl Category {
    #[must_use]
    pub const fn folder_name(self) -> &'static str {
        match self {
            Self::Documents => "Documents",
            Self::Text => "Text",
            Self::Multimedia => "Multimedia",
            Self::Archives => "Archives",
            Self::Packages => "Packages",
        }
    }
}

const DOCUMENTS: &[&str] = &[
    "pdf", "doc", "docx", "odt", "ott", "rtf", "xls", "xlsx", "xlsm", "ods", "ppt", "pptx", "odp",
    "csv", "tsv", "epub", "mobi", "azw3", "djvu",
];
const TEXT: &[&str] = &[
    "txt", "md", "markdown", "bbcode", "js", "mjs", "cjs", "ts", "tsx", "jsx", "json", "xml",
    "yaml", "yml", "toml", "ini", "cfg", "conf", "log", "html", "htm", "css", "scss", "rs", "py",
    "c", "cc", "cpp", "cxx", "h", "hpp", "java", "kt", "go", "rb", "php", "sh", "bash", "zsh",
    "fish", "lua", "sql", "tex",
];
const MULTIMEDIA: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tif", "tiff", "avif", "heic", "heif",
    "ico", "raw", "cr2", "nef", "arw", "mp4", "m4v", "mkv", "webm", "avi", "mov", "wmv", "flv",
    "mpg", "mpeg", "mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "wma",
];
const ARCHIVES: &[&str] = &[
    "zip", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "7z", "rar", "zst", "lz", "lzma", "lz4",
    "cab",
];
const PACKAGES: &[&str] = &[
    "deb",
    "rpm",
    "appimage",
    "flatpakref",
    "flatpak",
    "snap",
    "iso",
    "exe",
    "msi",
    "dmg",
    "pkg",
];

/// Final extension of a plain file name, or `None` without a usable stem. Borrowed so the
/// per-inotify-event candidate check allocates nothing.
fn extension(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty()).then_some(extension)
}

/// True for names the organizer may ever act on: not hidden, not a browser/editor temp or lock
/// name, and not a path-like string.
#[must_use]
pub fn is_candidate_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.starts_with('~')
        || name.ends_with('~')
        || name.contains(['/', '\0'])
    {
        return false;
    }
    match extension(name) {
        Some(ext) => !PARTIAL_SUFFIXES
            .iter()
            .any(|partial| ext.eq_ignore_ascii_case(partial)),
        None => true,
    }
}

/// Every known extension, lowercase, to its category. The lists are disjoint.
static CATEGORIES: LazyLock<HashMap<&str, Category>> = LazyLock::new(|| {
    [
        (DOCUMENTS, Category::Documents),
        (TEXT, Category::Text),
        (MULTIMEDIA, Category::Multimedia),
        (ARCHIVES, Category::Archives),
        (PACKAGES, Category::Packages),
    ]
    .into_iter()
    .flat_map(|(list, category)| list.iter().map(move |&known| (known, category)))
    .collect()
});

/// Category for a finished download name, or `None` when it stays in Downloads.
#[must_use]
pub fn classify(name: &str) -> Option<Category> {
    if !is_candidate_name(name) {
        return None;
    }
    let extension = extension(name)?.to_ascii_lowercase();
    CATEGORIES.get(extension.as_str()).copied()
}

/// The list scan [`classify`] replaced, kept as a benchmark variant.
#[cfg(test)]
fn classify_linear(name: &str) -> Option<Category> {
    if !is_candidate_name(name) {
        return None;
    }
    let extension = extension(name)?;
    [
        (DOCUMENTS, Category::Documents),
        (TEXT, Category::Text),
        (MULTIMEDIA, Category::Multimedia),
        (ARCHIVES, Category::Archives),
        (PACKAGES, Category::Packages),
    ]
    .into_iter()
    .find(|(list, _)| {
        list.iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
    })
    .map(|(_, category)| category)
}

/// Longest file name a filesystem accepts (`NAME_MAX`), in bytes.
const MAX_FILE_NAME_BYTES: usize = 255;

/// Numbered sibling name: `a (2).pdf`, or `LICENSE (2)` when there is no extension. The stem is
/// cut at a char boundary when the suffix would push the whole name past [`MAX_FILE_NAME_BYTES`],
/// so a near-limit name keeps its extension instead of failing the rename with `ENAMETOOLONG`.
fn candidate_name(name: &str, index: u32) -> String {
    let (stem, tail) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let numbered = format!(" ({index})");
    let budget = MAX_FILE_NAME_BYTES.saturating_sub(numbered.len() + tail.len());
    let mut end = stem.len().min(budget);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{numbered}{tail}", &stem[..end])
}

/// First name that `exists` reports free, keeping the extension: `a.pdf`, `a (1).pdf`, ...
/// Probes at most [`MAX_NAME_ATTEMPTS`] names in total, the same bound the move path uses, so a
/// folder saturated with same-named entries cannot turn this into an unbounded probe loop
/// (one `exists` call, typically a `stat`, per candidate). When every probed name is taken the
/// original name is returned unchanged, as before.
#[must_use]
pub fn unique_name(name: &str, exists: impl Fn(&str) -> bool) -> String {
    if !exists(name) {
        return name.to_owned();
    }
    for index in 1..MAX_NAME_ATTEMPTS {
        let candidate = candidate_name(name, index);
        if !exists(&candidate) {
            return candidate;
        }
    }
    name.to_owned()
}

/// Resolves the Downloads directory from `user-dirs.dirs` text, falling back to `~/Downloads`.
/// The file is parsed as data, never executed as shell.
#[must_use]
pub fn downloads_dir(home: &Path, user_dirs: Option<&str>) -> PathBuf {
    let Some(text) = user_dirs else {
        return home.join("Downloads");
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let Some(value) = line.strip_prefix("XDG_DOWNLOAD_DIR=") else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        // `$HOME/../x` would leave home; only plain descendants are accepted, else fall back.
        let home_suffix = value
            .strip_prefix("$HOME")
            .or_else(|| value.strip_prefix("${HOME}"))
            // `$HOMEDIR` is not `$HOME` followed by `DIR`: only an empty tail or a `/` may follow.
            .filter(|suffix| suffix.is_empty() || suffix.starts_with('/'));
        if let Some(suffix) = home_suffix {
            let suffix = suffix.trim_start_matches('/');
            let relative = Path::new(suffix).components().all(|part| {
                matches!(
                    part,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            });
            if relative {
                return home.join(suffix);
            }
        }
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return path;
        }
    }
    home.join("Downloads")
}

/// Once-only latch for the first-move notice. `claim` returns true exactly once per profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoticeLatch {
    shown: bool,
}

impl NoticeLatch {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self {
            shown: text.lines().any(|line| line.trim() == "shown=1"),
        }
    }

    #[must_use]
    pub fn serialize(self) -> String {
        format!("shown={}\n", u8::from(self.shown))
    }

    #[must_use]
    pub const fn shown(self) -> bool {
        self.shown
    }

    /// Marks the notice as taken and reports whether this call is the one that may show it.
    pub fn claim(&mut self) -> bool {
        !std::mem::replace(&mut self.shown, true)
    }
}

/// Largest latch file read. A real latch is a few bytes; anything bigger is not ours and is ignored
/// instead of being read whole into memory.
const MAX_NOTICE_BYTES: u64 = 4 * 1024;

/// Reads the latch; a missing, unreadable or oversized file means the notice was never shown.
#[must_use]
pub fn load_notice(path: &Path) -> NoticeLatch {
    let read = || -> io::Result<String> {
        // A planted FIFO or device would block a plain `open` forever on the UI thread. O_NONBLOCK
        // makes that open return at once, and the regular-file test runs on the descriptor it opened,
        // so no check-then-open window exists.
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("notice latch is not a regular file"));
        }
        if file.metadata()?.len() > MAX_NOTICE_BYTES {
            return Err(io::Error::other("notice latch too large"));
        }
        let mut text = String::new();
        file.take(MAX_NOTICE_BYTES).read_to_string(&mut text)?;
        Ok(text)
    };
    read()
        .map(|text| NoticeLatch::parse(&text))
        .unwrap_or_default()
}

/// Atomically persists the latch (temp file, fsync, rename) so a crash cannot repeat the notice.
pub fn persist_notice(path: &Path, latch: NoticeLatch) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    flamewm_api::safe_config::replace_file_bytes(
        path,
        latch.serialize().as_bytes(),
        flamewm_api::safe_config::FileMode::Create(0o600),
        flamewm_api::safe_config::Durability::FileAndDir,
    )
}

#[derive(Debug)]
enum RenameFailure {
    Exists,
    /// The rename or link cannot succeed, so the bytes must be copied (cross-device, or a
    /// filesystem without hard links).
    NeedsCopy,
    Failed(io::Error),
}

/// Whether a move may fall back to copying bytes. The reactor's attempt refuses, so a large copy
/// never runs on the UI thread; the worker runs the same move with copies allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyMode {
    Allowed,
    Refused,
}

fn rename_no_replace(from: &Path, to: &Path, mode: CopyMode) -> Result<(), RenameFailure> {
    use rustix::io::Errno;
    match rustix::fs::renameat_with(
        rustix::fs::CWD,
        from,
        rustix::fs::CWD,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        Ok(()) => Ok(()),
        Err(Errno::EXIST) => Err(RenameFailure::Exists),
        Err(Errno::XDEV) => Err(RenameFailure::NeedsCopy),
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => move_by_link(from, to, mode),
        Err(other) => Err(RenameFailure::Failed(io::Error::from_raw_os_error(
            other.raw_os_error(),
        ))),
    }
}

/// No-replace move for filesystems without `RENAME_NOREPLACE`. A hard link is the atomic primitive:
/// `linkat` fails with `EEXIST` when the target exists, so nothing is replaced. The source name is
/// unlinked only after the link exists; if that unlink fails, the new name is removed and the file
/// stays where it was. Filesystems without hard links (FAT, SMB, some FUSE) take the exclusive copy
/// when `mode` allows it, and report [`RenameFailure::NeedsCopy`] otherwise.
fn move_by_link(from: &Path, to: &Path, mode: CopyMode) -> Result<(), RenameFailure> {
    use rustix::fs::{AtFlags, CWD, linkat};
    use rustix::io::Errno;
    match linkat(CWD, from, CWD, to, AtFlags::empty()) {
        Ok(()) => {}
        Err(Errno::EXIST) => return Err(RenameFailure::Exists),
        Err(Errno::XDEV) => return Err(RenameFailure::NeedsCopy),
        Err(Errno::PERM | Errno::NOTSUP | Errno::NOSYS) => {
            return match mode {
                CopyMode::Allowed => move_by_exclusive_copy(from, to),
                CopyMode::Refused => Err(RenameFailure::NeedsCopy),
            };
        }
        Err(other) => {
            return Err(RenameFailure::Failed(io::Error::from_raw_os_error(
                other.raw_os_error(),
            )));
        }
    }
    unlink_source(from, to)
}

/// Unlinks the source once its new name `to` exists. A source that another actor already removed
/// leaves `to` as the only copy, so it is kept. Any other failure removes `to` again, which leaves
/// the source data intact: `to` is a second name for the same inode (or a finished copy).
fn unlink_source(from: &Path, to: &Path) -> Result<(), RenameFailure> {
    match fs::remove_file(from) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(to);
            Err(RenameFailure::Failed(error))
        }
    }
}

/// No-replace move without hard links: `to` is created exclusively (an existing name is never
/// truncated), filled and synced, and only then is `from` unlinked. A failure removes the `to` this
/// call created, so the source stays where it was.
fn move_by_exclusive_copy(from: &Path, to: &Path) -> Result<(), RenameFailure> {
    // Only plain files: following a symlink would turn the link into a copy of its target.
    let meta = fs::symlink_metadata(from).map_err(RenameFailure::Failed)?;
    if !meta.file_type().is_file() {
        return Err(RenameFailure::Failed(io::Error::new(
            io::ErrorKind::InvalidInput,
            "move source is not a regular file",
        )));
    }
    let mode = meta.permissions().mode() & 0o777;
    let mut source = File::open(from).map_err(RenameFailure::Failed)?;
    let mut dest = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(to)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(RenameFailure::Exists);
        }
        Err(error) => return Err(RenameFailure::Failed(error)),
    };
    let copied = io::copy(&mut source, &mut dest).and_then(|_| dest.sync_all());
    if let Err(error) = copied {
        let _ = fs::remove_file(to);
        return Err(RenameFailure::Failed(error));
    }
    unlink_source(from, to)
}

/// `fs::copy` replacement that never follows a planted entry at `to`: any existing name is removed
/// first, the copy is created exclusively, and it keeps the source's permission bits.
fn copy_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    // Refuse before opening: opening a FIFO blocks forever, and a symlink is not a plain download.
    if !fs::symlink_metadata(from)?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "copy source is not a regular file",
        ));
    }
    match fs::remove_file(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut source = File::open(from)?;
    let mode = source.metadata()?.permissions().mode() & 0o777;
    let mut dest = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(to)?;
    io::copy(&mut source, &mut dest)?;
    Ok(())
}

/// Cross-device fallback: copy to a hidden partial beside the target, fsync, publish with
/// no-replace, then remove the source. The source survives any failure before its removal.
fn copy_then_commit(source: &Path, folder: &Path, target: &Path) -> Result<(), RenameFailure> {
    static PARTIAL_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // A fixed-length hidden name: a 255-byte download name plus a suffix would exceed NAME_MAX.
    let sequence = PARTIAL_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let partial = folder.join(format!(
        ".flamewm-{}-{sequence}.partial",
        std::process::id()
    ));
    let copied = copy_exclusive(source, &partial).and_then(|()| File::open(&partial)?.sync_all());
    if let Err(error) = copied {
        let _ = fs::remove_file(&partial);
        return Err(RenameFailure::Failed(error));
    }
    match rename_no_replace(&partial, target, CopyMode::Allowed) {
        Ok(()) => unlink_source(source, target),
        Err(failure) => {
            let _ = fs::remove_file(&partial);
            Err(failure)
        }
    }
}

/// Result of a move attempt that copies no bytes.
#[derive(Debug, PartialEq, Eq)]
pub enum Placement {
    /// The file is now at this path.
    Moved(PathBuf),
    /// Only a byte copy could move the file. Nothing changed; run [`move_into_category`] off the
    /// UI thread instead.
    NeedsCopy,
}

/// Moves `dir/name` into `dir/<category>/` with a rename or hard link only, so it never reads or
/// fsyncs file contents. Returns [`Placement::NeedsCopy`] when the move would need a copy.
pub fn move_into_category_without_copy(
    dir: &Path,
    name: &str,
    category: Category,
) -> io::Result<Placement> {
    place_in_category(dir, name, category, CopyMode::Refused)
}

/// Moves `dir/name` into `dir/<category>/`, creating the folder when missing and reusing it when
/// present. Copies and fsyncs the bytes when the filesystem requires it, so call it off the UI
/// thread. Never replaces an existing entry (`name (1).ext` on clashes) and returns the final path.
pub fn move_into_category(dir: &Path, name: &str, category: Category) -> io::Result<PathBuf> {
    match place_in_category(dir, name, category, CopyMode::Allowed)? {
        Placement::Moved(path) => Ok(path),
        Placement::NeedsCopy => Err(io::Error::other("cross-device move did not complete")),
    }
}

/// Makes sure `folder` is a real directory (not a symlink or file), creating it when missing.
/// Another mover may create it between the stat and the `mkdir`, so `AlreadyExists` re-checks.
fn ensure_category_folder(folder: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(folder) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(folder) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            fs::symlink_metadata(folder)?
        }
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "category path exists and is not a directory",
        ))
    }
}

fn place_in_category(
    dir: &Path,
    name: &str,
    category: Category,
    mode: CopyMode,
) -> io::Result<Placement> {
    // Only finished, plain download names may move: reject path-like/URL text,
    // hidden names and still-growing partial files before touching the filesystem.
    if !is_candidate_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a finished download name",
        ));
    }
    let source = dir.join(name);
    let folder = dir.join(category.folder_name());
    ensure_category_folder(&folder)?;
    // Try the plain name first, then numbered siblings. The rename itself reports a clash, so a
    // burst of same-named downloads costs one syscall per candidate instead of a `stat` per
    // candidate plus a re-scan from ` (1)` after every collision.
    for attempt in 0..MAX_NAME_ATTEMPTS {
        let target_name = if attempt == 0 {
            name.to_owned()
        } else {
            candidate_name(name, attempt)
        };
        let target = folder.join(&target_name);
        let outcome = match rename_no_replace(&source, &target, mode) {
            Err(RenameFailure::NeedsCopy) if mode == CopyMode::Allowed => {
                copy_then_commit(&source, &folder, &target)
            }
            other => other,
        };
        match outcome {
            Ok(()) => return Ok(Placement::Moved(target)),
            Err(RenameFailure::Exists) => {}
            Err(RenameFailure::NeedsCopy) => return Ok(Placement::NeedsCopy),
            Err(RenameFailure::Failed(error)) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name in category folder",
    ))
}

#[cfg(test)]
mod bench_downloads;

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_root(prefix: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn move_by_link_never_replaces_a_target_that_already_exists() {
        let root = unique_test_root("move-by-link");
        fs::create_dir_all(&root).unwrap();
        let from = root.join("download.bin");
        let taken = root.join("taken.bin");
        let free = root.join("free.bin");
        fs::write(&from, b"incoming").unwrap();
        fs::write(&taken, b"already here").unwrap();

        assert!(matches!(
            move_by_link(&from, &taken, CopyMode::Allowed),
            Err(RenameFailure::Exists)
        ));
        assert_eq!(fs::read(&taken).unwrap(), b"already here");
        assert_eq!(fs::read(&from).unwrap(), b"incoming");

        assert!(move_by_link(&from, &free, CopyMode::Allowed).is_ok());
        assert!(!from.exists());
        assert_eq!(fs::read(&free).unwrap(), b"incoming");

        let second = root.join("second.bin");
        let copied = root.join("copied.bin");
        fs::write(&second, b"second").unwrap();
        assert!(matches!(
            move_by_exclusive_copy(&second, &free),
            Err(RenameFailure::Exists)
        ));
        assert_eq!(fs::read(&free).unwrap(), b"incoming");
        assert!(move_by_exclusive_copy(&second, &copied).is_ok());
        assert!(!second.exists());
        assert_eq!(fs::read(&copied).unwrap(), b"second");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_exclusive_does_not_write_through_a_planted_symlink() {
        let root = unique_test_root("flamewm-copy-exclusive");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.bin");
        let outside = root.join("outside.txt");
        let partial = root.join("partial.flamewm-partial");
        fs::write(&source, b"payload").unwrap();
        fs::write(&outside, b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, &partial).unwrap();

        copy_exclusive(&source, &partial).unwrap();

        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert_eq!(fs::read(&partial).unwrap(), b"payload");
        assert!(
            !fs::symlink_metadata(&partial)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn classifies_extensions_case_insensitively_into_categories() {
        assert_eq!(classify("report.PDF"), Some(Category::Documents));
        assert_eq!(classify("notes.md"), Some(Category::Text));
        assert_eq!(classify("Photo.JPG"), Some(Category::Multimedia));
        assert_eq!(classify("clip.MkV"), Some(Category::Multimedia));
        assert_eq!(classify("backup.tar.gz"), Some(Category::Archives));
        assert_eq!(classify("app.AppImage"), Some(Category::Packages));
        assert_eq!(classify("disk.iso"), Some(Category::Packages));
    }

    #[test]
    fn uncategorized_and_extensionless_names_stay_put() {
        assert_eq!(classify("Makefile"), None);
        assert_eq!(classify("data.xyz"), None);
        assert_eq!(classify("trailing."), None);
    }

    #[test]
    fn temp_partial_and_hidden_names_are_never_candidates() {
        for name in [
            "a.pdf.crdownload",
            "b.zip.part",
            "c.mp4.download",
            "d.txt.tmp",
            "e.pdf.opdownload",
            "f.iso.partial",
            ".hidden.pdf",
            ".com.google.Chrome.abc123",
            ".~lock.report.odt#",
            "~scratch.txt",
            "backup.txt~",
            "",
        ] {
            assert!(!is_candidate_name(name), "{name} must be ignored");
            assert_eq!(classify(name), None, "{name} must not classify");
        }
        assert!(is_candidate_name("finished.pdf"));
    }

    #[test]
    fn unique_name_keeps_extension_and_skips_taken_suffixes() {
        assert_eq!(unique_name("a.pdf", |_| false), "a.pdf");
        let taken = ["a.pdf", "a (1).pdf"];
        assert_eq!(unique_name("a.pdf", |n| taken.contains(&n)), "a (2).pdf");
        assert_eq!(unique_name("LICENSE", |n| n == "LICENSE"), "LICENSE (1)");
        assert_eq!(unique_name("x.tar.gz", |n| n == "x.tar.gz"), "x.tar (1).gz");
    }

    #[test]
    fn candidate_name_truncates_stem_to_fit_name_max() {
        let ascii = format!("{}.pdf", "a".repeat(250));
        let taken = ascii.clone();
        let picked = unique_name(&ascii, |n| n == taken);
        assert_eq!(picked.len(), MAX_FILE_NAME_BYTES);
        assert!(picked.ends_with(" (1).pdf"));

        let multibyte = format!("{}.pdf", "é".repeat(130));
        let picked = unique_name(&multibyte, |n| n == multibyte);
        assert!(picked.len() <= MAX_FILE_NAME_BYTES);
        assert!(picked.ends_with(" (1).pdf"));
        assert!(picked.starts_with("é"));

        // Names that already fit keep the exact historical shape.
        assert_eq!(candidate_name("a.pdf", 2), "a (2).pdf");
    }

    #[test]
    fn downloads_dir_follows_user_dirs_and_falls_back_to_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            downloads_dir(home, None),
            PathBuf::from("/home/u/Downloads")
        );
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"$HOME/Fetch\"\n")),
            PathBuf::from("/home/u/Fetch")
        );
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"/data/dl\"\n")),
            PathBuf::from("/data/dl")
        );
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"$(touch /tmp/x)\"\n")),
            PathBuf::from("/home/u/Downloads")
        );
        // A `..` escape from home falls back instead of moving files out of it.
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"$HOME/../../etc\"\n")),
            PathBuf::from("/home/u/Downloads")
        );
        // `$HOMEDIR` is a different variable, not `$HOME` plus `DIR`.
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"$HOMEDIR/x\"\n")),
            PathBuf::from("/home/u/Downloads")
        );
        assert_eq!(
            downloads_dir(home, Some("XDG_DOWNLOAD_DIR=\"${HOME}/Get\"\n")),
            PathBuf::from("/home/u/Get")
        );
    }

    #[test]
    fn load_notice_refuses_a_fifo_without_blocking() {
        let root = unique_test_root("downloads-notice-fifo");
        fs::create_dir_all(&root).unwrap();
        let latch = root.join("notice");
        // A FIFO with no writer would block a plain open forever; the read must return at once.
        rustix::fs::mkfifoat(rustix::fs::CWD, &latch, Mode::RUSR | Mode::WUSR).unwrap();
        assert!(!load_notice(&latch).shown());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn category_folder_must_be_a_real_directory() {
        let root = unique_test_root("downloads-category-folder");
        fs::create_dir_all(&root).unwrap();
        let file_folder = root.join("Documents");
        fs::write(&file_folder, b"not a folder").unwrap();
        assert!(ensure_category_folder(&file_folder).is_err());

        let real = root.join("Text");
        std::os::unix::fs::symlink(&root, &real).unwrap();
        assert!(ensure_category_folder(&real).is_err());

        let created = root.join("Archives");
        ensure_category_folder(&created).unwrap();
        ensure_category_folder(&created).unwrap();
        assert!(created.is_dir());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_fallback_handles_a_name_at_name_max() {
        let root = unique_test_root("downloads-copy-long");
        let folder = root.join("Archives");
        fs::create_dir_all(&folder).unwrap();
        let name = format!("{}.zip", "z".repeat(MAX_FILE_NAME_BYTES - 4));
        let source = root.join(&name);
        let target = folder.join(&name);
        fs::write(&source, b"payload").unwrap();

        copy_then_commit(&source, &folder, &target).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"payload");
        assert!(!source.exists());
        // No partial copy is left beside the finished file.
        let leftovers = fs::read_dir(&folder).unwrap().count();
        assert_eq!(leftovers, 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn notice_is_claimed_exactly_once_and_round_trips() {
        let mut latch = NoticeLatch::default();
        assert!(!latch.shown());
        assert!(latch.claim());
        assert!(!latch.claim());
        let persisted = NoticeLatch::parse(&latch.serialize());
        assert!(persisted.shown());
        assert!(!NoticeLatch::parse("").shown());
        assert!(!NoticeLatch::parse("shown=0\n").shown());
    }

    #[test]
    fn load_notice_ignores_missing_and_oversized_latch_files() {
        let root = unique_test_root("downloads-notice-size");
        fs::create_dir_all(&root).unwrap();
        let latch = root.join("notice");
        assert!(!load_notice(&latch).shown());

        fs::write(&latch, "shown=1\n").unwrap();
        assert!(load_notice(&latch).shown());

        // A file far past the latch size is not read whole and does not count as a shown latch.
        let mut huge = String::from("shown=1\n");
        huge.push_str(&"x".repeat(1024 * 1024));
        fs::write(&latch, huge).unwrap();
        assert!(!load_notice(&latch).shown());
    }

    #[test]
    fn notice_text_is_exact() {
        assert_eq!(
            NOTICE_TEXT,
            "FlameWM organizes your downloads automatically into category folders. You can disable this in the settings."
        );
    }

    #[test]
    fn move_creates_folder_reuses_it_and_never_overwrites() {
        let root = unique_test_root("downloads-move");
        fs::create_dir_all(root.join("Documents")).unwrap();
        fs::write(root.join("Documents/a.pdf"), b"old").unwrap();
        fs::write(root.join("a.pdf"), b"new").unwrap();
        let moved = move_into_category(&root, "a.pdf", Category::Documents).unwrap();
        assert_eq!(moved, root.join("Documents/a (1).pdf"));
        assert_eq!(fs::read(root.join("Documents/a.pdf")).unwrap(), b"old");
        assert_eq!(fs::read(&moved).unwrap(), b"new");
        assert!(!root.join("a.pdf").exists());

        fs::write(root.join("p.png"), b"img").unwrap();
        let moved = move_into_category(&root, "p.png", Category::Multimedia).unwrap();
        assert_eq!(moved, root.join("Multimedia/p.png"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_without_copy_moves_on_one_device_and_never_overwrites() {
        let root = unique_test_root("downloads-without-copy");
        fs::create_dir_all(root.join("Documents")).unwrap();
        fs::write(root.join("a.pdf"), b"doc").unwrap();
        assert_eq!(
            move_into_category_without_copy(&root, "a.pdf", Category::Documents).unwrap(),
            Placement::Moved(root.join("Documents/a.pdf"))
        );
        assert_eq!(fs::read(root.join("Documents/a.pdf")).unwrap(), b"doc");
        assert!(!root.join("a.pdf").exists());

        fs::write(root.join("b.pdf"), b"new").unwrap();
        fs::write(root.join("Documents/b.pdf"), b"old").unwrap();
        assert_eq!(
            move_into_category_without_copy(&root, "b.pdf", Category::Documents).unwrap(),
            Placement::Moved(root.join("Documents/b (1).pdf"))
        );
        assert_eq!(fs::read(root.join("Documents/b.pdf")).unwrap(), b"old");
        assert_eq!(fs::read(root.join("Documents/b (1).pdf")).unwrap(), b"new");
        let _ = fs::remove_dir_all(&root);
    }
}
