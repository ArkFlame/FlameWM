//! Explorer preferences kept in `explorer.toml` under the `FlameWM` config directory.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use flamewm_api::safe_config::{atomic_write_text, load_or_default, quarantine_before_save};
use rustix::fs::{FlockOperation, flock};

use crate::view::{Column, ColumnSort};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Thumbnails,
    Details,
}

impl ViewMode {
    fn key(self) -> &'static str {
        match self {
            Self::Thumbnails => "thumbnails",
            Self::Details => "details",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "thumbnails" | "icons" | "compact" => Some(Self::Thumbnails),
            "details" => Some(Self::Details),
            _ => None,
        }
    }
}

/// Explorer view preferences. Column widths are pixels; the Name column takes the remaining width.
/// `sort` is the listing order the user last chose, restored by the next Explorer window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub show_hidden: bool,
    pub show_type: bool,
    pub view_mode: ViewMode,
    pub col_modified: u32,
    pub col_size: u32,
    pub col_kind: u32,
    pub sort: ColumnSort,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            show_hidden: false,
            show_type: false,
            view_mode: ViewMode::Thumbnails,
            col_modified: 120,
            col_size: 100,
            col_kind: 130,
            sort: ColumnSort::default(),
        }
    }
}

/// The config spelling of a sort column. `parse_column` reads it back.
#[must_use]
pub fn column_key(column: Column) -> &'static str {
    match column {
        Column::Name => "name",
        Column::Size => "size",
        Column::Modified => "modified",
        Column::Type => "type",
    }
}

fn parse_column(value: &str) -> Option<Column> {
    [Column::Name, Column::Size, Column::Modified, Column::Type]
        .into_iter()
        .find(|&column| column_key(column) == value)
}

/// `FLAMEWM_CONFIG_DIR`, else `$XDG_CONFIG_HOME/flamewm`, else `~/.config/flamewm`.
#[must_use]
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FLAMEWM_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = flamewm_api::paths::xdg_dir("XDG_CONFIG_HOME", ".config")
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("flamewm")
}

/// Reads `key = value` lines; unknown keys and malformed lines keep the defaults.
#[must_use]
pub fn parse(text: &str) -> Prefs {
    let mut prefs = Prefs::default();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            match key.trim() {
                "show_hidden" => prefs.show_hidden = value == "true",
                "show_type" => prefs.show_type = value == "true",
                "view_mode" => {
                    if let Some(mode) = ViewMode::parse(value) {
                        prefs.view_mode = mode;
                    }
                }
                "col_modified" => prefs.col_modified = value.parse().unwrap_or(prefs.col_modified),
                "col_size" => prefs.col_size = value.parse().unwrap_or(prefs.col_size),
                "col_kind" => prefs.col_kind = value.parse().unwrap_or(prefs.col_kind),
                "sort_column" => {
                    if let Some(column) = parse_column(value) {
                        prefs.sort.column = column;
                    }
                }
                "sort_descending" => prefs.sort.descending = value == "true",
                _ => {}
            }
        }
    }
    prefs
}

#[must_use]
pub fn render(prefs: &Prefs) -> String {
    format!(
        concat!(
            "show_hidden = {}\nshow_type = {}\nview_mode = {}\ncol_modified = {}\ncol_size = {}\ncol_kind = {}\n",
            "sort_column = {}\nsort_descending = {}\n"
        ),
        prefs.show_hidden,
        prefs.show_type,
        prefs.view_mode.key(),
        prefs.col_modified,
        prefs.col_size,
        prefs.col_kind,
        column_key(prefs.sort.column),
        prefs.sort.descending
    )
}

/// Recent remote locations (`remote_recent = sftp://...` lines). URLs never carry passwords; the parser rejects them.
pub fn recent_remotes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            line.split_once('=')
                .filter(|(key, _)| key.trim() == "remote_recent")
                .map(|(_, value)| value.trim())
        })
        .filter(|value| {
            flamewm_remote_fs::Url::parse(value).is_ok_and(|url| url.to_string() == *value)
        })
        .take(crate::remote::RECENT_LIMIT)
        .map(str::to_owned)
        .collect()
}

#[must_use]
pub fn render_with_recent(prefs: &Prefs, recent: &[String]) -> String {
    let mut text = render(prefs);
    for url in recent {
        text.push_str(&format!("remote_recent = {url}\n"));
    }
    text
}

/// Blast radius named in the notice when `explorer.toml` is quarantined.
const BLAST_RADIUS: &str =
    "explorer view preferences and recent remote locations reset to defaults";

/// Longest recent remote location written to `explorer.toml`.
const MAX_RECENT_URL_BYTES: usize = 2048;

fn prefs_path(dir: &Path) -> PathBuf {
    dir.join("explorer.toml")
}

#[must_use]
pub fn load_recent(dir: &Path) -> Vec<String> {
    load_or_default(
        &prefs_path(dir),
        |text| Ok::<_, std::convert::Infallible>(recent_remotes(text)),
        BLAST_RADIUS,
    )
}

/// Lock file that serialises every read-modify-write of `explorer.toml`, so two Explorer windows that save at
/// once cannot interleave and drop each other's change.
const LOCK_FILE: &str = "explorer.toml.lock";

/// Runs `body` while holding an exclusive `flock` on the preference lock. The lock is released when the file closes.
fn with_lock<T>(dir: &Path, body: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    flock(&lock, FlockOperation::LockExclusive)
        .map_err(|error| io::Error::from_raw_os_error(error.raw_os_error()))?;
    body()
}

/// Writes this window's recent remote list, merged with the stored one. Another window may have added locations
/// since this one loaded, so this window's own list comes first (its newest entries lead) and stored locations it
/// does not hold follow, up to `RECENT_LIMIT`. The stored view preferences are kept.
pub fn save_recent(dir: &Path, recent: &[String]) -> io::Result<()> {
    with_lock(dir, || {
        quarantine_before_save(&prefs_path(dir), |_| true)?;
        let prefs = load(dir);
        let stored = load_recent(dir);
        // The file is read back through a 256 KiB bound and quarantined above it, which would also
        // reset the view preferences: keep at most `RECENT_LIMIT` locations of a sane length.
        let mut kept: Vec<String> = Vec::with_capacity(crate::remote::RECENT_LIMIT);
        for url in recent.iter().chain(stored.iter()) {
            if kept.len() == crate::remote::RECENT_LIMIT {
                break;
            }
            if url.len() <= MAX_RECENT_URL_BYTES && !kept.contains(url) {
                kept.push(url.clone());
            }
        }
        atomic_write_text(&prefs_path(dir), &render_with_recent(&prefs, &kept))
    })
}

#[must_use]
pub fn load(dir: &Path) -> Prefs {
    load_or_default(
        &prefs_path(dir),
        |text| Ok::<_, std::convert::Infallible>(parse(text)),
        BLAST_RADIUS,
    )
}

/// Merges one window's view into the stored preferences. A field the window changed since `base` (what it last
/// loaded or wrote) takes the window's value; every other field keeps the stored value, which another window may
/// have changed since. A new `Prefs` field needs a line here as well.
fn merge_changed(stored: &Prefs, mine: &Prefs, base: &Prefs) -> Prefs {
    fn take<T: PartialEq>(stored: T, mine: T, base: T) -> T {
        if mine == base { stored } else { mine }
    }
    Prefs {
        show_hidden: take(stored.show_hidden, mine.show_hidden, base.show_hidden),
        show_type: take(stored.show_type, mine.show_type, base.show_type),
        view_mode: take(stored.view_mode, mine.view_mode, base.view_mode),
        col_modified: take(stored.col_modified, mine.col_modified, base.col_modified),
        col_size: take(stored.col_size, mine.col_size, base.col_size),
        col_kind: take(stored.col_kind, mine.col_kind, base.col_kind),
        sort: take(stored.sort, mine.sort, base.sort),
    }
}

/// Writes one window's view preferences atomically, under the preference lock. `base` is what this window last
/// loaded or wrote: only the fields it changed since then replace the stored values, so windows never revert each
/// other's choices. The recent remote list is kept as stored. A bad existing file is quarantined first and its
/// bytes are never overwritten.
pub fn save(dir: &Path, prefs: &Prefs, base: &Prefs) -> io::Result<()> {
    with_lock(dir, || {
        quarantine_before_save(&prefs_path(dir), |_| true)?;
        let stored = load(dir);
        let recent = load_recent(dir);
        atomic_write_text(
            &prefs_path(dir),
            &render_with_recent(&merge_changed(&stored, prefs, base), &recent),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_round_trips_through_temp_dir() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-explorer-prefs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert_eq!(load(&dir), Prefs::default());
        let custom = Prefs {
            show_hidden: true,
            show_type: true,
            view_mode: ViewMode::Details,
            col_modified: 150,
            col_size: 90,
            col_kind: 111,
            sort: ColumnSort {
                column: Column::Modified,
                descending: true,
            },
        };
        save(&dir, &custom, &Prefs::default()).unwrap();
        assert_eq!(load(&dir), custom);
        save(
            &dir,
            &Prefs {
                show_hidden: false,
                ..Prefs::default()
            },
            &custom,
        )
        .unwrap();
        assert!(!load(&dir).show_hidden);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recent_remotes_survive_preference_saves_and_reject_secrets() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-explorer-recent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        save_recent(&dir, &["sftp://ubuntu@play.arkflame.com:22/".into()]).unwrap();
        save(
            &dir,
            &Prefs {
                show_hidden: true,
                ..Prefs::default()
            },
            &Prefs::default(),
        )
        .unwrap();
        assert_eq!(
            load_recent(&dir),
            vec!["sftp://ubuntu@play.arkflame.com:22/".to_owned()]
        );
        assert!(load(&dir).show_hidden);
        let text = "remote_recent = sftp://u:secret@h:22/\nremote_recent = fish://h:22/~/x\nremote_recent = ftp://h/\nremote_recent = sftp://h/x\n";
        assert_eq!(recent_remotes(text), vec!["fish://h:22/~/x".to_owned()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn malformed_or_unknown_lines_keep_defaults() {
        assert_eq!(
            parse("show_hidden = yes\nother = true\ngarbage"),
            Prefs::default()
        );
        assert!(parse("show_hidden=true").show_hidden);
        // A non-numeric width keeps the default width; the Type column is off unless asked for.
        let parsed = parse("col_size = wide\nshow_type = true");
        assert_eq!(parsed.col_size, Prefs::default().col_size);
        assert!(parsed.show_type);
        assert_eq!(parse("view_mode = invalid").view_mode, ViewMode::Thumbnails);
        for legacy in ["icons", "compact"] {
            assert_eq!(
                parse(&format!("view_mode = {legacy}")).view_mode,
                ViewMode::Thumbnails
            );
        }
    }

    #[test]
    fn view_mode_round_trips_and_merges_between_windows() {
        for mode in [ViewMode::Thumbnails, ViewMode::Details] {
            let prefs = Prefs {
                view_mode: mode,
                ..Prefs::default()
            };
            assert_eq!(parse(&render(&prefs)), prefs);
        }

        let stored = Prefs {
            view_mode: ViewMode::Details,
            ..Prefs::default()
        };
        let mine = Prefs {
            show_hidden: true,
            ..Prefs::default()
        };
        assert_eq!(
            merge_changed(&stored, &mine, &Prefs::default()).view_mode,
            ViewMode::Details
        );
    }

    #[test]
    fn sort_choice_round_trips_for_every_column_and_direction() {
        for column in [Column::Name, Column::Size, Column::Modified, Column::Type] {
            for descending in [false, true] {
                let prefs = Prefs {
                    sort: ColumnSort { column, descending },
                    ..Prefs::default()
                };
                assert_eq!(parse(&render(&prefs)), prefs, "{column:?} {descending}");
            }
        }
    }

    #[test]
    fn unknown_sort_column_keeps_the_default_column_but_keeps_the_direction() {
        assert_eq!(
            parse("sort_column = owner\nsort_descending = true").sort,
            ColumnSort {
                column: Column::Name,
                descending: true,
            }
        );
        assert_eq!(
            parse("sort_column = size").sort,
            ColumnSort {
                column: Column::Size,
                descending: false,
            }
        );
        assert_eq!(column_key(Column::Type), "type");
    }

    #[test]
    fn two_windows_keep_each_others_changes() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-explorer-prefs-merge-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let base = Prefs::default();
        // Window A sorts by size, window B shows hidden files; each saves only its own change.
        let window_a = Prefs {
            sort: ColumnSort {
                column: Column::Size,
                descending: true,
            },
            ..base
        };
        let window_b = Prefs {
            show_hidden: true,
            ..base
        };
        save(&dir, &window_a, &base).unwrap();
        save(&dir, &window_b, &base).unwrap();
        let stored = load(&dir);
        assert!(
            stored.show_hidden,
            "window B's change must survive window A's later save"
        );
        assert_eq!(
            stored.sort, window_a.sort,
            "window A's change must survive window B's save"
        );
        // A window that changed nothing since its last save writes nothing over the stored choices.
        save(&dir, &window_a, &window_a).unwrap();
        assert_eq!(load(&dir), stored);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_uses_the_shared_atomic_writer_with_owner_only_mode_and_no_stale_temp() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-explorer-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        save(&dir, &Prefs::default(), &Prefs::default())
            .expect("save through shared atomic writer");
        let path = prefs_path(&dir);
        assert_eq!(
            fs::read_to_string(&path).expect("read prefs"),
            render(&Prefs::default())
        );
        assert!(
            !dir.join("explorer.toml.tmp").exists(),
            "fixed-name temp must not survive a completed save"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "prefs file must be owner-only");
        }
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}

#[cfg(test)]
mod corrupt_file_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        std::env::temp_dir().join(format!(
            "flamewm-explorer-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn quarantined(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("explorer.corrupt-"))
            })
            .collect()
    }

    #[test]
    fn corrupt_prefs_load_defaults_are_quarantined_and_survive_save() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).expect("temp dir");
        let bad: &[u8] = &[0xff, 0xfe, 0x00, b'x'];
        fs::write(dir.join("explorer.toml"), bad).expect("write bad prefs");

        assert_eq!(load(&dir), Prefs::default());
        let copies = quarantined(&dir);
        assert_eq!(copies.len(), 1);
        assert_eq!(fs::read(&copies[0]).expect("read copy"), bad);

        let custom = Prefs {
            show_hidden: true,
            ..Prefs::default()
        };
        save(&dir, &custom, &Prefs::default()).expect("save after quarantine");
        assert_eq!(load(&dir), custom);
        assert_eq!(fs::read(&copies[0]).expect("copy intact"), bad);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_prefs_are_silent_defaults_and_create_no_quarantine() {
        let dir = temp_dir("missing");
        assert_eq!(load(&dir), Prefs::default());
        assert!(!dir.exists());
    }
}
