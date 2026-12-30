//! Metadata and permission logic behind the Properties dialog.
//! Recursive size runs on a worker thread and honours a scan gate (pause while covered, cancel on close).
use flamewm_applications::DesktopFileDetails;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use crate::scan_gate::ScanGate;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Properties {
    pub path: PathBuf,
    pub size: u64,
    /// Allocated blocks in bytes, as reported by the filesystem.
    pub allocated: u64,
    pub uid: u32,
    pub gid: u32,
    /// Permission bits only (`0o7777` mask).
    pub mode: u32,
    /// True when the path is a directory (from the same `stat`, no second call needed).
    pub is_dir: bool,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    /// Direct children of a folder, filled by [`Properties::with_child_count`]. `None` for other
    /// paths, and for a folder that cannot be listed.
    pub entries: Option<usize>,
    /// Symlink target, not followed. `None` for non-links.
    pub link_target: Option<PathBuf>,
    /// Parsed `.desktop` fields when the path is a regular `.desktop` file.
    pub desktop: Option<DesktopFileDetails>,
    pub storage: Option<StorageInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageInfo {
    pub mount: Option<PathBuf>,
    pub filesystem: Option<String>,
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PropertiesPage {
    #[default]
    General,
    Permissions,
    Details,
}

impl PropertiesPage {
    #[must_use]
    pub fn cycle(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::General, false) | (Self::Details, true) => Self::Permissions,
            (Self::Permissions, false) | (Self::General, true) => Self::Details,
            (Self::Details, false) | (Self::Permissions, true) => Self::General,
        }
    }
}

impl Properties {
    /// Counts a folder's direct children. Kept out of [`read`] because a huge folder takes a while to
    /// list, so only the worker that opens the dialog pays for it.
    #[must_use]
    pub fn with_child_count(mut self) -> Self {
        if self.is_dir {
            self.entries = fs::read_dir(&self.path).ok().map(Iterator::count);
        }
        self
    }

    /// Runs on the metadata worker because statvfs and path resolution can block.
    #[must_use]
    pub fn with_storage(mut self) -> Self {
        let path = if self.link_target.is_some() {
            self.path.parent().unwrap_or(&self.path)
        } else {
            &self.path
        };
        if let Some((free, total)) = crate::view::fs_space(path) {
            let mount = fs::canonicalize(path).ok().and_then(|path| {
                let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
                mount_for_path(&path, &mounts)
            });
            self.storage = Some(StorageInfo {
                mount: mount.as_ref().map(|(path, _)| path.clone()),
                filesystem: mount.map(|(_, kind)| kind),
                free,
                total,
            });
        }
        self
    }
}

/// Find the most specific mount containing a canonical path. Kernel mountinfo
/// escapes spaces and backslashes in mount points.
fn mount_for_path(path: &Path, mountinfo: &str) -> Option<(PathBuf, String)> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let mount = before.split_whitespace().nth(4)?;
            let mount =
                PathBuf::from(flamewm_integrations_linux::removable_mounts::unescape_mount(mount));
            let kind = after.split_whitespace().next()?.to_owned();
            path.starts_with(&mount).then_some((mount, kind))
        })
        .max_by_key(|(mount, _)| mount.components().count())
}

/// Reads metadata without following symlinks, so a link describes itself.
pub fn read(path: &Path) -> io::Result<Properties> {
    let meta = fs::symlink_metadata(path)?;
    let link_target = if meta.file_type().is_symlink() {
        fs::read_link(path).ok()
    } else {
        None
    };
    let is_desktop_file =
        meta.file_type().is_file() && path.extension().is_some_and(|ext| ext == "desktop");
    let desktop = is_desktop_file
        .then(|| flamewm_applications::desktop_file_details(path).ok())
        .flatten();
    Ok(Properties {
        desktop,
        path: path.to_path_buf(),
        size: meta.len(),
        allocated: meta.blocks().saturating_mul(512),
        uid: meta.uid(),
        gid: meta.gid(),
        mode: meta.mode() & 0o7777,
        is_dir: meta.is_dir(),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        accessed: meta.accessed().ok(),
        entries: None,
        link_target,
        storage: None,
    })
}

/// Entries walked on the calling thread before helpers are worth their spawn cost.
const SERIAL_SIZE_ENTRIES: usize = 1024;

/// Total bytes under `path` without following symlinks. Unreadable children are skipped.
/// Parks between entries while the gate is paused (window covered); the sum is kept across the
/// park, so a resumed walk finishes with the same result. Directory iterators stay open on a stack,
/// so a huge directory is walked lazily instead of materialising every child path first.
/// A large tree is finished by scoped threads sharing that stack; all are joined before returning.
/// Returns `ErrorKind::Interrupted` when the gate is cancelled.
pub fn recursive_size(path: &Path, gate: &ScanGate) -> io::Result<u64> {
    let cancelled = || io::Error::new(io::ErrorKind::Interrupted, "cancelled");
    // A closed dialog cancels the gate: never start reading directories in that case.
    if gate.park() {
        return Err(cancelled());
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(0);
    };
    let total = meta.len();
    if !meta.is_dir() {
        return Ok(total);
    }
    let Ok(children) = fs::read_dir(path) else {
        return Ok(total);
    };
    let open = Mutex::new(vec![children]);
    let serial = walk_sizes(&open, gate, SERIAL_SIZE_ENTRIES).ok_or_else(cancelled)?;
    let total = total.saturating_add(serial);
    if open
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
    {
        return Ok(total);
    }
    std::thread::scope(|scope| {
        // A failed spawn only means fewer helpers: the calling thread walks what is left.
        let helpers: Vec<_> = (1..crate::scan_threads())
            .filter_map(|_| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, || walk_sizes(&open, gate, usize::MAX))
                    .ok()
            })
            .collect();
        let mut total = walk_sizes(&open, gate, usize::MAX).map(|own| total.saturating_add(own));
        for helper in helpers {
            let part = helper.join().ok().flatten();
            total = total.zip(part).map(|(sum, part)| sum.saturating_add(part));
        }
        total.ok_or_else(cancelled)
    })
}

/// Sums up to `limit` entries taken from the shared stack of open directories. `None` means the
/// gate was cancelled. The lock covers only the directory read, never a stat or a parked wait.
fn walk_sizes(open: &Mutex<Vec<fs::ReadDir>>, gate: &ScanGate, limit: usize) -> Option<u64> {
    let lock = || open.lock().unwrap_or_else(PoisonError::into_inner);
    let mut total = 0u64;
    let mut seen = 0;
    while seen < limit {
        let next = {
            let mut stack = lock();
            loop {
                let Some(iter) = stack.last_mut() else {
                    break None;
                };
                match iter.next() {
                    Some(child) => break Some(child),
                    None => {
                        stack.pop();
                    }
                }
            }
        };
        let Some(child) = next else {
            break;
        };
        if gate.park() {
            return None;
        }
        seen += 1;
        let Ok(child) = child else {
            continue;
        };
        // `DirEntry::metadata` is the same no-follow lstat, but the entry already carries the
        // path: no `PathBuf` is built for entries that are not directories.
        let Ok(meta) = child.metadata() else {
            continue;
        };
        total = total.saturating_add(meta.len());
        if !meta.is_dir() {
            continue;
        }
        let Ok(grandchildren) = fs::read_dir(child.path()) else {
            continue;
        };
        lock().push(grandchildren);
    }
    Some(total)
}

/// `rwxr-xr-x` style string for the nine permission bits.
#[must_use]
pub fn mode_string(mode: u32) -> String {
    (0..9)
        .rev()
        .map(|bit| {
            let flag = match bit % 3 {
                2 => 'r',
                1 => 'w',
                _ => 'x',
            };
            if mode >> bit & 1 == 1 { flag } else { '-' }
        })
        .collect()
}

/// Icon family for a Properties target, matching the compiled row icon families.
#[must_use]
pub fn icon_family(props: &Properties) -> &'static str {
    crate::view::file_icon_for(&props.path, props.is_dir)
}

/// Parses an octal chmod value such as `644` or `4755`.
pub fn parse_mode(text: &str) -> Result<u32, String> {
    let text = text.trim();
    if !(3..=4).contains(&text.len()) || !text.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return Err("Enter 3 or 4 octal digits, such as 644 or 0755".into());
    }
    u32::from_str_radix(text, 8).map_err(|e| e.to_string())
}

/// Body lines for a parsed `.desktop` file, in the order the dialog shows them.
#[must_use]
pub fn desktop_lines(d: &DesktopFileDetails) -> Vec<String> {
    fn or_dash(text: &str) -> &str {
        if text.is_empty() { "-" } else { text }
    }
    let yes_no = |flag: bool| if flag { "yes" } else { "no" };
    let mut lines = vec![
        format!("Name: {}", or_dash(&d.name)),
        format!("Comment: {}", or_dash(&d.comment)),
        format!("Exec: {}", or_dash(&d.exec)),
    ];
    if !d.try_exec.is_empty() {
        lines.push(format!("TryExec: {}", d.try_exec));
    }
    lines.push(format!("Icon: {}", or_dash(&d.icon)));
    lines.push(format!("Terminal: {}", yes_no(d.terminal)));
    lines.push(format!("Categories: {}", join_or_dash(&d.categories)));
    lines.push(format!("Path: {}", or_dash(&d.working_dir)));
    lines.push(format!("MimeType: {}", join_or_dash(&d.mime_types)));
    if d.hidden || d.no_display {
        lines.push(format!(
            "Hidden: {}  NoDisplay: {}",
            yes_no(d.hidden),
            yes_no(d.no_display)
        ));
    }
    for action in &d.actions {
        lines.push(format!("Action {}: {}", action.name, or_dash(&action.exec)));
    }
    lines
}

fn join_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "-".into()
    } else {
        items.join("; ")
    }
}

/// Longest label the detail layout puts in its own column; wider keys stay in the value column.
const LABEL_CHARS: usize = 20;

/// Splits a `Label: value` detail line into its label and value, for the two-column layout.
/// Only short labels without a path separator qualify, so a path or a sentence keeps the full width.
#[must_use]
pub fn split_label(line: &str) -> Option<(String, String)> {
    let (label, value) = line.split_once(": ")?;
    (!label.is_empty() && label.len() <= LABEL_CHARS && !label.contains('/'))
        .then(|| (label.to_owned(), value.to_owned()))
}

/// `YYYY-MM-DD HH:MM UTC` for a modification time. Times before the epoch clamp to it.
#[must_use]
pub fn format_modified(time: SystemTime) -> String {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let days = secs.div_euclid(86_400);
    let minutes = secs.rem_euclid(86_400) / 60;
    // Howard Hinnant's civil-from-days, proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minutes / 60,
        minutes % 60
    )
}

/// Applies permission bits. Symlinks are refused: `chmod` would change the target instead.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot change permissions of a symlink",
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_lookup_uses_the_deepest_component_and_decodes_escapes() {
        let mounts = "1 0 0:1 / / rw - ext4 /dev/root rw\n\
                      2 1 0:2 / /media/My\\040Disk rw - ext4 /dev/sdb1 rw\n\
                      3 2 0:3 / /media/My\\040Disk/sub rw - tmpfs tmpfs rw";
        assert_eq!(
            mount_for_path(Path::new("/media/My Disk/sub/file"), mounts),
            Some((PathBuf::from("/media/My Disk/sub"), "tmpfs".into()))
        );
        assert_eq!(
            mount_for_path(Path::new("/media/My Diskette"), mounts),
            Some((PathBuf::from("/"), "ext4".into()))
        );
    }

    #[test]
    fn properties_pages_cycle_in_both_directions() {
        let page = PropertiesPage::General;
        assert_eq!(page.cycle(false), PropertiesPage::Permissions);
        assert_eq!(page.cycle(true), PropertiesPage::Details);
        assert_eq!(page.cycle(false).cycle(false).cycle(false), page);
    }

    #[test]
    fn icon_family_follows_the_item_kind() {
        let dir = std::env::temp_dir().join(format!("flame-props-icon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let doc = dir.join("report.pdf");
        let code = dir.join("main.rs");
        let plain = dir.join("notes.txt");
        for path in [&doc, &code, &plain] {
            fs::write(path, b"x").unwrap();
        }
        assert_eq!(icon_family(&read(&dir).unwrap()), "folder");
        assert_eq!(icon_family(&read(&doc).unwrap()), "pdf");
        assert_eq!(icon_family(&read(&code).unwrap()), "source");
        assert_eq!(icon_family(&read(&plain).unwrap()), "file");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mode_string_matches_ls_layout() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o640), "rw-r-----");
        assert_eq!(mode_string(0), "---------");
    }

    #[test]
    fn parse_mode_accepts_only_octal_three_or_four_digits() {
        assert_eq!(parse_mode("644"), Ok(0o644));
        assert_eq!(parse_mode(" 4755 "), Ok(0o4755));
        assert!(parse_mode("788").is_err());
        assert!(parse_mode("+755").is_err());
        assert!(parse_mode("75").is_err());
        assert!(parse_mode("77777").is_err());
        assert!(parse_mode("").is_err());
    }

    #[test]
    fn recursive_size_sums_files_and_honours_cancel() {
        let dir = std::env::temp_dir().join(format!("flame-props-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a"), vec![0u8; 100]).unwrap();
        fs::write(dir.join("sub/b"), vec![0u8; 250]).unwrap();

        let idle = ScanGate::new(false);
        let size = recursive_size(&dir, &idle).unwrap();
        // Directory entries also contribute their own metadata length on Linux, so only lower-bound the sum.
        assert!(size >= 350, "size was {size}");

        let cancelled = ScanGate::new(false);
        cancelled.cancel();
        let err = recursive_size(&dir, &cancelled).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recursive_size_resumes_after_pause_with_same_total() {
        let dir = std::env::temp_dir().join(format!("flame-props-pause-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a"), vec![0u8; 100]).unwrap();
        fs::write(dir.join("sub/b"), vec![0u8; 250]).unwrap();

        let reference = recursive_size(&dir, &ScanGate::new(false)).unwrap();
        // Paused before the walk starts: it parks at the first entry, then resumes to the same sum.
        let gate = std::sync::Arc::new(ScanGate::new(true));
        let walker = std::sync::Arc::clone(&gate);
        let root = dir.clone();
        let handle = std::thread::spawn(move || recursive_size(&root, &walker));
        gate.set_paused(false);
        assert_eq!(handle.join().unwrap().unwrap(), reference);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn format_modified_matches_known_utc_instants() {
        use std::time::Duration;
        let at = |secs: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        assert_eq!(format_modified(at(0)), "1970-01-01 00:00 UTC");
        assert_eq!(format_modified(at(1_700_000_000)), "2023-11-14 22:13 UTC");
        // 2024 is a leap year: Feb 29 exists.
        assert_eq!(format_modified(at(1_709_208_000)), "2024-02-29 12:00 UTC");
    }

    #[test]
    fn desktop_lines_show_every_field_and_actions() {
        let details = DesktopFileDetails {
            name: "Demo".into(),
            comment: String::new(),
            exec: "demo %U".into(),
            try_exec: "/x".into(),
            icon: "demo".into(),
            terminal: true,
            categories: vec!["Utility".into(), "Network".into()],
            working_dir: "/srv".into(),
            mime_types: vec![],
            hidden: false,
            no_display: true,
            actions: vec![flamewm_applications::DesktopActionDetails {
                id: "New".into(),
                name: "New Window".into(),
                exec: "demo --new".into(),
            }],
        };
        let lines = desktop_lines(&details);
        assert_eq!(lines[0], "Name: Demo");
        assert_eq!(lines[1], "Comment: -");
        assert!(lines.iter().any(|line| line == "TryExec: /x"));
        assert!(lines.iter().any(|line| line == "Terminal: yes"));
        assert!(
            lines
                .iter()
                .any(|line| line == "Categories: Utility; Network")
        );
        assert!(lines.iter().any(|line| line == "Path: /srv"));
        assert!(lines.iter().any(|line| line == "MimeType: -"));
        assert!(
            lines
                .iter()
                .any(|line| line == "Hidden: no  NoDisplay: yes")
        );
        assert_eq!(lines.last().unwrap(), "Action New Window: demo --new");
    }

    #[test]
    fn read_attaches_desktop_details_only_to_desktop_files() {
        let dir = std::env::temp_dir().join(format!("flame-props-desktop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let desktop = dir.join("demo.desktop");
        fs::write(
            &desktop,
            "[Desktop Entry]\nName=Demo\nExec=demo\nNoDisplay=true\n",
        )
        .unwrap();
        let plain = dir.join("notes.txt");
        fs::write(&plain, "[Desktop Entry]\nName=Ignored\n").unwrap();

        let props = read(&desktop).unwrap();
        assert_eq!(
            props.desktop.as_ref().map(|d| d.name.as_str()),
            Some("Demo")
        );
        assert!(props.desktop.as_ref().unwrap().no_display);
        assert!(read(&plain).unwrap().desktop.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn split_label_takes_short_labels_only() {
        assert_eq!(
            split_label("Size: 4 KB"),
            Some(("Size".into(), "4 KB".into()))
        );
        assert_eq!(
            split_label("Action New Window: demo --new"),
            Some(("Action New Window".into(), "demo --new".into()))
        );
        // A path or a long sentence with a colon keeps the full width.
        assert_eq!(split_label("/srv/data: backup"), None);
        assert_eq!(
            split_label("Permanently empty the Trash? Note: no undo"),
            None
        );
        assert_eq!(split_label("no separator here"), None);
    }

    #[test]
    fn child_count_counts_direct_children_only() {
        let dir = std::env::temp_dir().join(format!("flame-props-count-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a"), b"x").unwrap();
        fs::write(dir.join("sub/b"), b"x").unwrap();

        let folder = read(&dir).unwrap();
        assert_eq!(folder.entries, None);
        assert_eq!(folder.with_child_count().entries, Some(2));
        let file = dir.join("a");
        assert_eq!(read(&file).unwrap().with_child_count().entries, None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn set_mode_round_trips_and_reads_back() {
        let file = std::env::temp_dir().join(format!("flame-mode-{}", std::process::id()));
        fs::write(&file, b"x").unwrap();
        set_mode(&file, 0o600).unwrap();
        let props = read(&file).unwrap();
        assert_eq!(props.mode, 0o600);
        assert_eq!(props.link_target, None);
        fs::remove_file(&file).unwrap();
    }
}
