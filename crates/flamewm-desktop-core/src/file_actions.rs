use std::fs;
use std::path::{Path, PathBuf};

use flamewm_api::{ErrorCode, FlameError, FlameResult};
use rustix::fs::{CWD, RenameFlags, renameat_with};

/// Treat dangling symlinks as occupied directory entries too.
fn path_entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[must_use]
pub fn next_new_folder_path(desktop: &Path) -> PathBuf {
    let first = desktop.join("New Folder");
    if !path_entry_exists(&first) {
        return first;
    }
    for number in 2_u32..=u32::MAX {
        let candidate = desktop.join(format!("New Folder ({number})"));
        if !path_entry_exists(&candidate) {
            return candidate;
        }
    }
    desktop.join("New Folder (overflow)")
}

pub fn create_new_folder(desktop: &Path) -> FlameResult<PathBuf> {
    let path = next_new_folder_path(desktop);
    fs::create_dir(&path).map_err(|error| {
        FlameError::new(
            ErrorCode::IoFailure,
            format!("create {}: {error}", path.display()),
        )
    })?;
    Ok(path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandIntent {
    pub program: String,
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
}

#[must_use]
pub fn open_path(path: &Path) -> CommandIntent {
    CommandIntent {
        program: "xdg-open".to_owned(),
        argv: vec![guard_open_arg(&path.to_string_lossy())],
        cwd: None,
    }
}

/// A leading `-` would be read as an option by `xdg-open`; `./` keeps the same file.
/// Absolute paths (the normal case) never start with `-` and pass through unchanged.
fn guard_open_arg(arg: &str) -> String {
    if arg.starts_with('-') {
        format!("./{arg}")
    } else {
        arg.to_owned()
    }
}

#[must_use]
pub fn open_terminal(program: &str, desktop: &Path) -> CommandIntent {
    CommandIntent {
        program: program.to_owned(),
        argv: Vec::new(),
        cwd: Some(desktop.to_path_buf()),
    }
}

/// Terminal program without shell evaluation: `FlameWM` Terminal first (see `flamewm_applications::terminal`).
#[must_use]
pub fn terminal_program() -> String {
    flamewm_applications::terminal::terminal_program()
}

/// Entry context rows. Trash exposes Empty Trash only; normal entries expose
/// Rename, Create Shortcut, plus Move to Trash (confirmation required).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryMenuAction {
    EmptyTrash,
    Rename,
    CreateShortcut,
    Convert,
    Properties,
    Delete,
}

impl EntryMenuAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::EmptyTrash => "Empty Trash",
            Self::Rename => "Rename",
            Self::CreateShortcut => "Create Shortcut",
            Self::Convert => "Convert",
            Self::Properties => "Properties",
            Self::Delete => "Move to Trash",
        }
    }
}

#[must_use]
pub fn entry_context_menu(is_trash: bool, convertible: bool) -> Vec<EntryMenuAction> {
    if is_trash {
        return vec![EntryMenuAction::EmptyTrash];
    }
    let mut rows = vec![EntryMenuAction::Rename, EntryMenuAction::CreateShortcut];
    if convertible {
        rows.push(EntryMenuAction::Convert);
    }
    rows.push(EntryMenuAction::Properties);
    rows.push(EntryMenuAction::Delete);
    rows
}

/// Validate a proposed entry file name. Returns the trimmed name on success.
pub fn validate_rename_name(name: &str) -> FlameResult<String> {
    use std::path::Component;
    let trimmed = name.trim();
    // A name in the reserved scratch namespace would be hidden from the desktop after the rename.
    // More than 255 bytes is NAME_MAX on every local filesystem here: refuse it with the same
    // typed error instead of surfacing a raw ENAMETOOLONG after the attempt.
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.len() > 255
        || trimmed.contains(['/', '\0'])
        || crate::model::is_temporary_name(std::ffi::OsStr::new(trimmed))
    {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "invalid rename name",
        ));
    }
    let mut components = Path::new(trimmed).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed.to_owned()),
        _ => Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "invalid rename name",
        )),
    }
}

/// Map a rename syscall failure to the public error code shared by the atomic
/// no-replace path and the case-only fallback.
fn map_rename_errno(error: rustix::io::Errno) -> FlameError {
    match error {
        rustix::io::Errno::NOENT => FlameError::new(ErrorCode::NotFound, "rename source not found"),
        rustix::io::Errno::EXIST => {
            FlameError::new(ErrorCode::Conflict, "rename target already exists")
        }
        rustix::io::Errno::NOSYS | rustix::io::Errno::NOTSUP => {
            FlameError::new(ErrorCode::Unsupported, "atomic rename not supported")
        }
        other => FlameError::new(ErrorCode::IoFailure, format!("rename entry: {other}")),
    }
}

/// True only when `target` is the very same directory entry as `old` and the
/// names differ by case alone. Case-insensitive filesystems (vfat, exfat,
/// cifs) resolve `target` back to `old`, so the exists pre-check must not
/// mistake a case-only rename for an unrelated collision.
fn is_case_only_rename(old: &Path, target: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Some(old_name), Some(target_name)) = (old.file_name(), target.file_name()) else {
        return false;
    };
    if old_name == target_name || old.parent() != target.parent() {
        return false;
    }
    if old_name.to_string_lossy().to_lowercase() != target_name.to_string_lossy().to_lowercase() {
        return false;
    }
    let Ok(old_meta) = fs::symlink_metadata(old) else {
        return false;
    };
    let Ok(target_meta) = fs::symlink_metadata(target) else {
        return false;
    };
    old_meta.dev() == target_meta.dev() && old_meta.ino() == target_meta.ino()
}

/// The desktop's one `renameat2(RENAME_NOREPLACE)` call: `EEXIST` when `to` is taken. `EINVAL`,
/// `ENOTSUP` and `ENOSYS` mean the filesystem lacks the flag, and the caller chooses the fallback.
pub(crate) fn renameat_no_replace(from: &Path, to: &Path) -> Result<(), rustix::io::Errno> {
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)
}

/// Rename `old` to `new` without replacing an existing destination.
/// Both paths must live in the same directory; no shell involved.
pub fn rename_entry_no_replace(old: &Path, new: &Path) -> FlameResult<()> {
    let old_parent = old
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| FlameError::new(ErrorCode::InvalidArgument, "rename needs a parent"))?;
    let new_parent = new
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| FlameError::new(ErrorCode::InvalidArgument, "rename needs a parent"))?;
    if old_parent != new_parent {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "rename must stay in the same directory",
        ));
    }
    let old_name = old
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| FlameError::new(ErrorCode::InvalidArgument, "invalid rename source"))?;
    let new_name = new
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| FlameError::new(ErrorCode::InvalidArgument, "invalid rename target"))?;
    // Use the validated (trimmed) name for both the check and the rename.
    let validated = validate_rename_name(new_name)?;
    if old_name == validated {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "rename name unchanged",
        ));
    }
    let target = old_parent.join(&validated);
    if !old.exists() && !old.is_symlink() {
        return Err(FlameError::new(
            ErrorCode::NotFound,
            "rename source not found",
        ));
    }
    if target.exists() || target.is_symlink() {
        if is_case_only_rename(old, &target) {
            return fs::rename(old, &target).map_err(|error| {
                rustix::io::Errno::from_io_error(&error).map_or_else(
                    || FlameError::new(ErrorCode::IoFailure, format!("rename entry: {error}")),
                    map_rename_errno,
                )
            });
        }
        return Err(FlameError::new(
            ErrorCode::Conflict,
            "rename target already exists",
        ));
    }
    // Shared with the paste path: a filesystem without RENAME_NOREPLACE (NFS, CIFS, some FUSE) gets
    // the claim-based fallback instead of an unsupported-rename error.
    crate::paste::rename_no_replace(old, &target).map_err(|error| match error.raw_os_error() {
        Some(raw) => map_rename_errno(rustix::io::Errno::from_raw_os_error(raw)),
        None => FlameError::new(ErrorCode::IoFailure, format!("rename entry: {error}")),
    })
}

/// How a desktop item opens. `.desktop` entries launch via `DesktopEntry`;
/// regular files and directories use `xdg-open`. Never inverted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherOpen {
    DesktopEntry,
    RegularFile,
}

#[must_use]
pub const fn launcher_open_kind(is_desktop_entry: bool) -> LauncherOpen {
    if is_desktop_entry {
        LauncherOpen::DesktopEntry
    } else {
        LauncherOpen::RegularFile
    }
}

/// `(stem, extension)` of a shortcut source: `app.desktop` becomes `("app", ".desktop")`.
fn shortcut_stem(file_name: &str) -> (String, Option<String>) {
    match file_name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => {
            (stem.to_owned(), Some(extension.to_owned()))
        }
        _ => (file_name.to_owned(), None),
    }
}

/// Shortcut path for `suffix`, keeping the source extension before the directory join.
fn shortcut_path(desktop: &Path, extension: Option<&str>, suffix: &str) -> PathBuf {
    match extension {
        Some(extension) => desktop.join(format!("{suffix}.{extension}")),
        None => desktop.join(suffix),
    }
}

/// Collision-safe shortcut destination inside the desktop directory.
/// `.desktop` sources are copied with a ` link` suffix before the extension;
/// other sources get a symlinked sibling of the same scheme. Pure path
/// computation, no shell strings.
#[must_use]
pub fn shortcut_destination(desktop: &Path, file_name: &str) -> PathBuf {
    let (stem, extension) = shortcut_stem(file_name);
    let first = shortcut_path(desktop, extension.as_deref(), &format!("{stem} link"));
    if !path_entry_exists(&first) {
        return first;
    }
    for number in 2_u32..=u32::MAX {
        let candidate = shortcut_path(
            desktop,
            extension.as_deref(),
            &format!("{stem} link ({number})"),
        );
        if !path_entry_exists(&candidate) {
            return candidate;
        }
    }
    shortcut_path(
        desktop,
        extension.as_deref(),
        &format!("{stem} link (overflow)"),
    )
}

/// Candidate names tried before a shortcut copy gives up, keeping the retry bounded.
const MAX_SHORTCUT_ATTEMPTS: u32 = 1_024;

/// Atomically reserve a fresh shortcut name and copy `source` into it.
///
/// [`shortcut_destination`] only looks at the directory, so a file created after
/// that check could be overwritten by a plain copy. The destination is instead
/// opened with `create_new`, which refuses an existing file or symlink (dangling
/// symlinks included); only `AlreadyExists` moves to the next candidate name.
/// Permission bits follow `fs::copy`, and a failed copy removes only the file
/// this call created. A non-regular source (FIFO, device) is refused before any name is reserved.
/// Callers run this off the UI thread.
pub fn copy_shortcut_entry(desktop: &Path, file_name: &str, source: &Path) -> FlameResult<PathBuf> {
    use std::io::ErrorKind;
    // Opened before a name is reserved: a plain open of a FIFO with no writer blocks forever, and
    // the placeholder would stay on the Desktop. `open_regular_file` refuses special files instead.
    let mut input = flamewm_api::safe_config::open_regular_file(source).map_err(|error| {
        FlameError::new(
            ErrorCode::IoFailure,
            format!("open shortcut source {}: {error}", source.display()),
        )
    })?;
    let permissions = input
        .metadata()
        .map_err(|error| {
            FlameError::new(
                ErrorCode::IoFailure,
                format!("stat shortcut source {}: {error}", source.display()),
            )
        })?
        .permissions();
    let (stem, extension) = shortcut_stem(file_name);
    for attempt in 0..MAX_SHORTCUT_ATTEMPTS {
        let suffix = if attempt == 0 {
            format!("{stem} link")
        } else {
            format!("{stem} link ({})", attempt + 1)
        };
        let candidate = shortcut_path(desktop, extension.as_deref(), &suffix);
        let mut destination = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(FlameError::new(
                    ErrorCode::IoFailure,
                    format!("reserve {}: {error}", candidate.display()),
                ));
            }
        };
        let copied = std::io::copy(&mut input, &mut destination)
            .and_then(|_| fs::set_permissions(&candidate, permissions.clone()));
        drop(destination);
        match copied {
            Ok(()) => return Ok(candidate),
            Err(error) => {
                // Only the file this attempt created may be removed.
                let _ = fs::remove_file(&candidate);
                return Err(FlameError::new(
                    ErrorCode::IoFailure,
                    format!("copy shortcut to {}: {error}", candidate.display()),
                ));
            }
        }
    }
    Err(FlameError::new(
        ErrorCode::Conflict,
        format!("no free shortcut name for {file_name}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_file::unique_test_root;

    #[test]
    fn entry_menu_maps_trash_to_empty_trash_only() {
        assert_eq!(
            entry_context_menu(true, true),
            vec![EntryMenuAction::EmptyTrash]
        );
        assert_eq!(
            entry_context_menu(false, true),
            vec![
                EntryMenuAction::Rename,
                EntryMenuAction::CreateShortcut,
                EntryMenuAction::Convert,
                EntryMenuAction::Properties,
                EntryMenuAction::Delete
            ]
        );
    }

    #[test]
    fn open_path_never_passes_dash_leading_argument_as_option() {
        assert_eq!(open_path(Path::new("-rf")).argv, vec!["./-rf".to_owned()]);
        assert_eq!(
            open_path(Path::new("/home/u/-x")).argv,
            vec!["/home/u/-x".to_owned()]
        );
    }

    #[test]
    fn non_convertible_entries_do_not_offer_convert() {
        assert!(!entry_context_menu(false, false).contains(&EntryMenuAction::Convert));
        assert!(!entry_context_menu(true, true).contains(&EntryMenuAction::Convert));
    }

    #[test]
    fn launcher_open_selects_desktop_entry_for_desktop_files() {
        assert_eq!(launcher_open_kind(true), LauncherOpen::DesktopEntry);
        assert_eq!(launcher_open_kind(false), LauncherOpen::RegularFile);
    }

    #[test]
    fn shortcut_destination_appends_link_suffix_collision_free() {
        let root = unique_test_root("flamewm-shortcut");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(
            shortcut_destination(&root, "app.desktop"),
            root.join("app link.desktop")
        );
        fs::write(root.join("app link.desktop"), b"x").unwrap();
        assert_eq!(
            shortcut_destination(&root, "app.desktop"),
            root.join("app link (2).desktop")
        );
        assert_eq!(
            shortcut_destination(&root, "notes"),
            root.join("notes link")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_shortcut_entry_reserves_distinct_names_sequentially() {
        let root = unique_test_root("flamewm-shortcut-copy");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.desktop");
        fs::write(&source, b"[Desktop Entry]\n").unwrap();

        let first = copy_shortcut_entry(&root, "app.desktop", &source).unwrap();
        let second = copy_shortcut_entry(&root, "app.desktop", &source).unwrap();

        assert_eq!(first, root.join("app link.desktop"));
        assert_eq!(second, root.join("app link (2).desktop"));
        assert_eq!(fs::read(&first).unwrap(), b"[Desktop Entry]\n");
        assert_eq!(fs::read(&second).unwrap(), b"[Desktop Entry]\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_shortcut_entry_never_overwrites_existing_file_or_symlink() {
        use std::os::unix::fs::symlink;

        let root = unique_test_root("flamewm-shortcut-noclobber");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.desktop");
        fs::write(&source, b"new").unwrap();
        let existing = root.join("app link.desktop");
        fs::write(&existing, b"keep").unwrap();
        let link = root.join("app link (2).desktop");
        symlink(root.join("missing"), &link).unwrap();

        let destination = copy_shortcut_entry(&root, "app.desktop", &source).unwrap();

        assert_eq!(destination, root.join("app link (3).desktop"));
        assert_eq!(fs::read(&existing).unwrap(), b"keep");
        assert!(link.is_symlink(), "the pre-existing symlink must survive");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_shortcut_entry_refuses_fifo_source_without_placeholder() {
        let root = unique_test_root("flamewm-shortcut-fifo");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.desktop");
        let status = std::process::Command::new("mkfifo")
            .arg(&source)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        let (sent, received) = std::sync::mpsc::channel();
        let (src, dir) = (source.clone(), root.clone());
        // A regression would block here, so the call runs on a thread with a timeout.
        std::thread::spawn(move || {
            let outcome = copy_shortcut_entry(&dir, "source.desktop", &src);
            let _ = sent.send(outcome.map_err(|error| error.code));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("copy_shortcut_entry returned without blocking on the FIFO");

        assert_eq!(outcome, Err(ErrorCode::IoFailure));
        assert!(
            fs::symlink_metadata(root.join("source link.desktop")).is_err(),
            "no placeholder may stay on the desktop"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_renames_to_the_validated_trimmed_name() {
        let root = unique_test_root("flamewm-rename-trim");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.txt"), b"x").unwrap();

        let result = rename_entry_no_replace(&root.join("a.txt"), &root.join("b.txt "));

        let renamed_to_trimmed = root.join("b.txt").exists();
        let created_untrimmed = root.join("b.txt ").exists();
        let source_left = root.join("a.txt").exists();
        fs::remove_dir_all(&root).unwrap();

        assert!(result.is_ok(), "rename with padded name should succeed");
        assert!(renamed_to_trimmed, "entry must be renamed to trimmed name");
        assert!(!created_untrimmed, "untrimmed name must not be created");
        assert!(!source_left, "source must no longer exist under old name");
    }

    #[test]
    fn new_folder_and_shortcut_skip_dangling_symlink_collisions() {
        use std::os::unix::fs::symlink;

        let root = unique_test_root("flamewm-file-actions-collision");
        fs::create_dir_all(&root).unwrap();
        symlink(root.join("missing-folder-target"), root.join("New Folder")).unwrap();
        assert_eq!(
            create_new_folder(&root).unwrap(),
            root.join("New Folder (2)")
        );

        symlink(
            root.join("missing-link-target"),
            root.join("app link.desktop"),
        )
        .unwrap();
        assert_eq!(
            shortcut_destination(&root, "app.desktop"),
            root.join("app link (2).desktop")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_moves_folder_and_keeps_its_contents() {
        let root = unique_test_root("flamewm-rename-folder");
        let source = root.join("old folder");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("inside.txt"), b"kept").unwrap();

        rename_entry_no_replace(&source, &root.join("new folder")).unwrap();

        assert!(!source.exists());
        assert_eq!(
            fs::read(root.join("new folder").join("inside.txt")).unwrap(),
            b"kept"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_rejects_existing_dangling_symlink_without_clobbering() {
        use std::os::unix::fs::symlink;

        let root = unique_test_root("flamewm-rename-collision");
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source file");
        let target = root.join("target file");
        fs::write(&source, b"source").unwrap();
        symlink(root.join("missing-target"), &target).unwrap();

        let result = rename_entry_no_replace(&source, &target);
        assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert!(
            fs::symlink_metadata(&target)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
