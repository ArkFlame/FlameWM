use super::*;
use flamewm_session_core::unescape_string_value;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub id: DesktopAppId,
    pub application: DesktopApplication,
    pub path: PathBuf,
    /// `Path=`: the working directory for the launched process, when set.
    pub(super) working_dir: Option<PathBuf>,
    pub(super) exec: String,
    pub(super) startup_notify: Option<bool>,
    /// `Terminal=true`: the argv runs inside the resolved terminal.
    pub(super) terminal: bool,
    /// `NoDisplay=true`: a menu-hidden helper, unless it declares `StartupNotify`.
    pub(super) no_display: bool,
    /// The unqualified `Name` when `application.name` is a localized translation, so catalog search
    /// still matches the English name. `None` when no translation was chosen.
    pub(super) base_name: Option<String>,
}

/// Display label for a desktop launcher. Unlike catalog eligibility, the visible
/// `Name` is independent of Exec/TryExec and `OnlyShowIn`. A shortcut whose
/// target is not currently runnable still has a meaningful name on the desktop.
/// Localized translations fall back to the unqualified Name key.
/// Display label for a desktop launcher, localized per [`localized_key_candidates`].
#[must_use]
pub fn desktop_file_display_name(path: &Path) -> Option<String> {
    let source = flamewm_api::safe_config::read_text(path).ok()?;
    desktop_entry_display_name(&source)
}

/// Display label from already-read `.desktop` text, with the same locale rules as
/// [`desktop_file_display_name`]. A caller that already holds the file text parses it here and
/// avoids a second read.
#[must_use]
pub fn desktop_entry_display_name(contents: &str) -> Option<String> {
    let labels = desktop_entry_labels(contents, "Name");
    let env = |name: &str| std::env::var(name).ok();
    let locales = locale_preference_from_env(&env);
    // Same order as the launcher parser: string escapes decode first, then an
    // all-whitespace result (e.g. `Name=\s`) counts as no name.
    select_localized(&labels, "Name", &locales)
        .map(|value| unescape_string_value(&value))
        .filter(|value| !value.trim().is_empty())
}

/// Collects `key` and `key[locale]` values from the `[Desktop Entry]` group. Empty values are ignored.
pub(crate) fn desktop_entry_labels(
    source: &str,
    key: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut in_entry = false;
    let mut labels = std::collections::BTreeMap::new();
    // A BOM would hide the first `[Desktop Entry]` header; the other parsers already skip it.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    for line in source
        .lines()
        .map(|line| line.trim().trim_end_matches('\r'))
    {
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, value)) = line.split_once('=') else {
            continue;
        };
        let raw_key = raw_key.trim();
        let matches_key = raw_key == key
            || raw_key
                .strip_prefix(key)
                .is_some_and(|rest| rest.starts_with('[') && rest.ends_with(']'));
        let value = value.trim();
        if matches_key && !value.is_empty() {
            labels.insert(raw_key.to_owned(), value.to_owned());
        }
    }
    labels
}

/// Locale preference list in XDG/gettext order: `LANGUAGE` (colon-separated),
/// then `LC_ALL`, `LC_MESSAGES`, `LANG`. Empty, `C` and `POSIX` entries are skipped.
/// The first set variable wins for the non-LANGUAGE tiers, matching gettext.
#[must_use]
pub fn locale_preference_from_env(env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut raw = Vec::new();
    if let Some(language) = env("LANGUAGE").filter(|value| !value.is_empty()) {
        raw.extend(language.split(':').map(str::to_owned));
    }
    let base = env("LC_ALL")
        .filter(|value| !value.is_empty())
        .or_else(|| env("LC_MESSAGES").filter(|value| !value.is_empty()))
        .or_else(|| env("LANG").filter(|value| !value.is_empty()));
    raw.extend(base);
    let mut locales = Vec::new();
    for value in raw {
        let value = value.trim();
        if value.is_empty() || value == "C" || value == "POSIX" {
            continue;
        }
        locales.push(value.to_owned());
    }
    locales
}

/// XDG lookup candidates for one locale string, most specific first:
/// `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`, `lang`. The encoding (`.UTF-8`) is dropped.
#[must_use]
pub fn localized_key_candidates(locale: &str) -> Vec<String> {
    let (base, modifier) = match locale.split_once('@') {
        Some((base, modifier)) => (base, Some(modifier)),
        None => (locale, None),
    };
    let base = base.split('.').next().unwrap_or("");
    let (language, country) = match base.split_once('_') {
        Some((language, country)) => (language, Some(country)),
        None => (base, None),
    };
    if language.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |value: String| {
        if !out.contains(&value) {
            out.push(value);
        }
    };
    if let (Some(country), Some(modifier)) = (country, modifier) {
        push(format!("{language}_{country}@{modifier}"));
    }
    if let Some(country) = country {
        push(format!("{language}_{country}"));
    }
    if let Some(modifier) = modifier {
        push(format!("{language}@{modifier}"));
    }
    push(language.to_owned());
    out
}

/// Picks the first `key[candidate]` present across the locale preference list, else the unqualified `key`.
pub(crate) fn select_localized(
    labels: &std::collections::BTreeMap<String, String>,
    key: &str,
    locales: &[String],
) -> Option<String> {
    locales
        .iter()
        .flat_map(|locale| localized_key_candidates(locale))
        .map(|candidate| format!("{key}[{candidate}]"))
        .find_map(|name| labels.get(&name).cloned())
        .or_else(|| labels.get(key).cloned())
}

/// Like [`select_localized`] over the raw `[Desktop Entry]` map, but a blank localized value is
/// skipped, so `Name[de]=` does not hide the unqualified `Name`. Returns the stored (escaped) text.
pub(super) fn localized_nonblank<'a>(
    values: &'a BTreeMap<String, String>,
    key: &str,
    locales: &[String],
) -> Option<&'a String> {
    locales
        .iter()
        .flat_map(|locale| localized_key_candidates(locale))
        .find_map(|candidate| {
            values
                .get(&format!("{key}[{candidate}]"))
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| values.get(key))
}

impl DesktopEntry {
    pub fn from_file(path: &Path) -> FlameResult<Option<Self>> {
        if path.file_name().is_none() {
            return Err(FlameError::invalid("desktop entry path has no file name"));
        }
        Self::from_file_with_id(path, desktop_id_for_path(path))
    }

    pub fn from_file_with_id(path: &Path, id: DesktopAppId) -> FlameResult<Option<Self>> {
        parse_desktop_entry(path, id, false)
    }

    /// [`DesktopEntry::from_file_with_id`] for an entry the user placed explicitly, such as a
    /// desktop shortcut. Menu-only visibility (`NoDisplay`, `OnlyShowIn`, `NotShowIn`) does not
    /// apply. `Hidden`, a missing `Exec`, an unusable `Name` and an unavailable `TryExec` still
    /// reject it.
    pub fn from_placed_file_with_id(path: &Path, id: DesktopAppId) -> FlameResult<Option<Self>> {
        parse_desktop_entry(path, id, true)
    }

    /// Parses already-read `.desktop` text as [`DesktopEntry::from_file`] would parse that file.
    /// `path` supplies the id and working-directory context; nothing is read from disk.
    pub fn from_text(path: &Path, text: &str) -> FlameResult<Option<Self>> {
        Self::from_text_with_visibility(path, text, false)
    }

    /// [`DesktopEntry::from_text`] with the placed-entry visibility rules of
    /// [`DesktopEntry::from_placed_file_with_id`].
    pub fn from_placed_text(path: &Path, text: &str) -> FlameResult<Option<Self>> {
        Self::from_text_with_visibility(path, text, true)
    }

    /// `handlers` bypasses the menu-only visibility filters, as in [`parse_desktop_entry`].
    fn from_text_with_visibility(
        path: &Path,
        text: &str,
        handlers: bool,
    ) -> FlameResult<Option<Self>> {
        if path.file_name().is_none() {
            return Err(FlameError::invalid("desktop entry path has no file name"));
        }
        let Some(parsed) = parse_parsed_desktop_entry(path, desktop_id_for_path(path), text)?
        else {
            return Ok(None);
        };
        Ok(parsed.entry(handlers)?.cloned())
    }

    #[must_use]
    pub fn id(&self) -> &DesktopAppId {
        &self.id
    }

    #[must_use]
    pub fn application(&self) -> &DesktopApplication {
        &self.application
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.application.name
    }

    #[must_use]
    pub fn icon(&self) -> &str {
        &self.application.icon_name
    }

    #[must_use]
    pub fn exec(&self) -> &str {
        &self.exec
    }

    pub fn argv(&self, options: &ApplicationLaunchOptions) -> FlameResult<Vec<String>> {
        // `application.argv` is the canonical tokenization made when the entry was parsed.
        let argv = expand_exec_tokens(
            &self.application.argv,
            &self.application,
            &self.path,
            options,
        )?;
        if self.terminal {
            terminal::wrap_terminal_entry(&argv)
        } else {
            Ok(argv)
        }
    }

    /// Whether a launch of this entry must open a window to count as started. See
    /// [`launch_watch::expects_window`].
    #[must_use]
    pub(super) fn expects_window(&self) -> bool {
        launch_watch::expects_window(self.terminal, self.no_display, self.startup_notify)
    }

    pub fn launch(&self, options: &ApplicationLaunchOptions) -> FlameResult<()> {
        let argv = self.argv(options)?;
        launch_argv_for_app(
            &argv,
            &self.application,
            self.startup_notify,
            self.working_dir.as_deref(),
            self.expects_window(),
        )
    }

    /// The compositor-spawned form of [`Self::launch`]: the argv with this entry's `Path=`,
    /// desktop-environment variables and startup-feedback ID. The feedback launch is announced
    /// here, so the spawner must cancel it if the child does not start.
    pub fn spawn_plan(&self, options: &ApplicationLaunchOptions) -> FlameResult<ApplicationSpawn> {
        let argv = self.argv(options)?;
        let Some(program) = argv.first() else {
            return Err(FlameError::invalid("empty application argv"));
        };
        let app = &self.application;
        let icon = if app.icon_name.is_empty() {
            &app.startup_wm_class
        } else {
            &app.icon_name
        };
        let startup_id = begin_startup_feedback(
            &app.name,
            icon,
            &app.startup_wm_class,
            self.startup_notify != Some(false),
        );
        Ok(ApplicationSpawn {
            env: kde_theme_env(program, Some(&app.id)).to_vec(),
            working_dir: self.working_dir.clone(),
            feedback_icon: if startup_id.is_some() {
                icon.clone()
            } else {
                String::new()
            },
            startup_id,
            expects_window: self.expects_window(),
            argv,
        })
    }
}

/// Deepest directory level the desktop-entry scan descends into below an applications root.
pub(super) const MAX_DESKTOP_SCAN_DEPTH: usize = 8;

/// Most `.desktop` files collected from one applications root; a runaway tree stops here.
const MAX_DESKTOP_FILES_PER_ROOT: usize = 20_000;

#[cfg(test)]
fn collect_desktop_files(dir: &Path, files: &mut Vec<PathBuf>) -> FlameResult<()> {
    collect_desktop_tree(dir, files, &mut |_| {})
}

pub(super) fn collect_desktop_tree(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    visit: &mut impl FnMut(&Path),
) -> FlameResult<()> {
    collect_desktop_files_at(dir, files, visit, 0)
}

fn collect_desktop_files_at(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    visit: &mut impl FnMut(&Path),
    depth: usize,
) -> FlameResult<()> {
    visit(dir);
    // An unreadable directory (EACCES from a root-owned subtree, a dead mount) is skipped on its
    // own: failing here would abandon every remaining root and leave the session with no apps.
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!(
                "skip unreadable applications directory {}: {error}",
                dir.display()
            );
            return Ok(());
        }
    };
    for item in entries {
        if files.len() >= MAX_DESKTOP_FILES_PER_ROOT {
            eprintln!(
                "skip applications entries past file cap in {}",
                dir.display()
            );
            break;
        }
        let item = match item {
            Ok(item) => item,
            Err(error) => {
                eprintln!("skip applications entry in {}: {error}", dir.display());
                continue;
            }
        };
        let path = item.path();
        let is_dir = match item.file_type() {
            // Symlinked directories are never followed: a link back to an ancestor would loop.
            Ok(kind) if kind.is_symlink() => {
                if path.is_dir() {
                    eprintln!("skip symlinked applications directory {}", path.display());
                    continue;
                }
                false
            }
            Ok(kind) => kind.is_dir(),
            Err(_) => path.is_dir(),
        };
        if is_dir {
            if depth >= MAX_DESKTOP_SCAN_DEPTH {
                eprintln!(
                    "skip applications directory past depth cap {}",
                    path.display()
                );
                continue;
            }
            collect_desktop_files_at(&path, files, visit, depth + 1)?;
        } else if path.extension().and_then(|v| v.to_str()) == Some("desktop") {
            files.push(path);
        }
    }
    Ok(())
}

pub(super) fn desktop_id(root: &Path, path: &Path) -> DesktopAppId {
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('/', "-");
    DesktopAppId::new(rel)
}

/// Canonical id for a `.desktop` path: the same root-relative id the shared catalog keys
/// installed entries by, so a launcher open and a WM/catalog launch name one application.
/// A path under no cached applications root keeps the bare file-name fallback, matching
/// entries the catalog could not have discovered. Root membership is a componentwise
/// `Path::starts_with` over the already-cached directory list: no filesystem access.
#[must_use]
pub fn desktop_id_for_path(path: &Path) -> DesktopAppId {
    for root in crate::app_catalog::cached_application_dirs() {
        if path
            .strip_prefix(root)
            .is_ok_and(|rel| !rel.as_os_str().is_empty())
        {
            return desktop_id(root, path);
        }
    }
    path.file_name().map_or_else(
        || DesktopAppId::new(path.to_string_lossy().into_owned()),
        |value| DesktopAppId::new(value.to_string_lossy().into_owned()),
    )
}

#[must_use]
pub fn desktop_file_is_trusted(path: &Path) -> bool {
    desktop_file_is_trusted_in(path, crate::app_catalog::cached_application_dirs())
}

pub fn mark_desktop_file_trusted(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o100);
    fs::set_permissions(path, permissions)
}

fn desktop_file_is_trusted_in(path: &Path, application_dirs: &[PathBuf]) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(target) = fs::canonicalize(path) else {
        return false;
    };
    let Ok(metadata) = fs::metadata(&target) else {
        return false;
    };
    metadata.is_file()
        && (metadata.uid() == 0
            || metadata.mode() & 0o111 != 0
            || application_dirs
                .iter()
                .filter_map(|dir| fs::canonicalize(dir).ok())
                .any(|dir| target.starts_with(dir)))
}

#[cfg(test)]
mod trust_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_executable_or_installed_launchers_are_trusted() {
        let root =
            std::env::temp_dir().join(format!("flamewm-launcher-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (desktop, apps) = (root.join("Desktop"), root.join("applications"));
        fs::create_dir_all(&desktop).unwrap();
        fs::create_dir_all(&apps).unwrap();
        let dirs = [apps.clone()];
        let write = |path: &Path, mode: u32| {
            fs::write(
                path,
                "[Desktop Entry]\nType=Application\nName=A\nExec=true\n",
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };

        let marked = desktop.join("marked.desktop");
        write(&marked, 0o755);
        assert!(desktop_file_is_trusted_in(&marked, &dirs));

        let installed = apps.join("installed.desktop");
        write(&installed, 0o644);
        let link = desktop.join("link.desktop");
        std::os::unix::fs::symlink(&installed, &link).unwrap();
        assert!(desktop_file_is_trusted_in(&link, &dirs));

        let download = desktop.join("download.desktop");
        write(&download, 0o644);
        if std::os::unix::fs::MetadataExt::uid(&fs::metadata(&download).unwrap()) != 0 {
            assert!(!desktop_file_is_trusted_in(&download, &dirs));
        }
        mark_desktop_file_trusted(&download).unwrap();
        assert!(desktop_file_is_trusted_in(&download, &dirs));
        assert!(!desktop_file_is_trusted_in(
            &desktop.join("missing.desktop"),
            &dirs
        ));
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Splits a desktop file into its `[Section]` maps. Repeated headers merge; keys before the first header are ignored.
pub(super) fn desktop_sections(
    text: &str,
) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> {
    let mut sections: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, String>,
    > = std::collections::BTreeMap::new();
    let mut current: Option<String> = None;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines().map(|line| line.trim_end_matches('\r')) {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].to_owned();
            sections.entry(name.clone()).or_default();
            current = Some(name);
            continue;
        }
        let Some(section) = current.as_ref() else {
            continue;
        };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            sections
                .entry(section.clone())
                .or_default()
                .insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    sections
}

/// Borrowed key/value pairs of the `[Desktop Entry]` group only. Same line rules as
/// [`desktop_sections`] (CR trimming, `#` comments, repeated headers merge, keys before the
/// first header ignored), but other groups such as `Desktop Action` are skipped without allocating.
pub(super) fn desktop_entry_group(text: &str) -> BTreeMap<&str, &str> {
    let mut values = BTreeMap::new();
    let mut in_entry = false;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines().map(|line| line.trim_end_matches('\r').trim()) {
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = &line[1..line.len() - 1] == "Desktop Entry";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim(), value.trim());
        }
    }
    values
}

/// One `[Desktop Action <id>]` block from a desktop file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopActionDetails {
    pub id: String,
    pub name: String,
    pub exec: String,
}

/// Every field the Properties view shows for a `.desktop` file. Read without the launcher
/// filters (`NoDisplay`, Hidden, `TryExec`, `OnlyShowIn`), so hidden entries still describe themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopFileDetails {
    pub name: String,
    pub comment: String,
    pub exec: String,
    pub try_exec: String,
    pub icon: String,
    pub terminal: bool,
    pub categories: Vec<String>,
    /// The `Path=` working directory key.
    pub working_dir: String,
    pub mime_types: Vec<String>,
    pub hidden: bool,
    pub no_display: bool,
    pub actions: Vec<DesktopActionDetails>,
}

/// Pure parser behind [`desktop_file_details`], localized with the process locale environment.
#[must_use]
pub fn parse_desktop_details(text: &str) -> DesktopFileDetails {
    let env = |name: &str| std::env::var(name).ok();
    let locales = locale_preference_from_env(&env);
    parse_desktop_details_with_locales(text, &locales)
}

/// Parser with an explicit locale preference list (see [`locale_preference_from_env`]).
/// `Name` and `Comment` pick `key[locale]` first and fall back to the unqualified key.
/// `Exec` is kept as text only and is never run.
#[must_use]
pub fn parse_desktop_details_with_locales(text: &str, locales: &[String]) -> DesktopFileDetails {
    let mut sections = desktop_sections(text);
    let entry = sections.remove("Desktop Entry").unwrap_or_default();
    let get = |key: &str| entry.get(key).cloned().unwrap_or_default();
    let localized = |key: &str| {
        let labels: std::collections::BTreeMap<String, String> = entry
            .iter()
            .filter(|(raw, value)| {
                !value.is_empty()
                    && (raw.as_str() == key
                        || raw
                            .strip_prefix(key)
                            .is_some_and(|rest| rest.starts_with('[') && rest.ends_with(']')))
            })
            .map(|(raw, value)| (raw.clone(), value.clone()))
            .collect();
        select_localized(&labels, key, locales)
            .map(|value| unescape_string_value(&value))
            .unwrap_or_default()
    };
    let actions = list_value(entry.get("Actions"))
        .into_iter()
        .map(|id| {
            let section = sections.get(&format!("Desktop Action {id}"));
            DesktopActionDetails {
                name: section
                    .and_then(|s| select_localized(s, "Name", locales))
                    .unwrap_or_else(|| id.clone()),
                exec: section
                    .and_then(|s| s.get("Exec"))
                    .map(|value| unescape_string_value(value))
                    .unwrap_or_default(),
                id,
            }
        })
        .collect();
    DesktopFileDetails {
        name: localized("Name"),
        comment: localized("Comment"),
        exec: unescape_string_value(&get("Exec")),
        try_exec: unescape_string_value(&get("TryExec")),
        icon: unescape_string_value(&get("Icon")),
        terminal: is_true(entry.get("Terminal")),
        categories: list_value(entry.get("Categories")),
        working_dir: get("Path"),
        mime_types: list_value(entry.get("MimeType")),
        hidden: is_true(entry.get("Hidden")),
        no_display: is_true(entry.get("NoDisplay")),
        actions,
    }
}

/// Reads a `.desktop` file's fields for the Properties view.
pub fn desktop_file_details(path: &Path) -> FlameResult<DesktopFileDetails> {
    let text = flamewm_api::safe_config::read_text(path).map_err(|failure| {
        FlameError::new(
            ErrorCode::IoFailure,
            format!(
                "read desktop entry: {}",
                flamewm_api::safe_config::failure_reason(failure)
            ),
        )
    })?;
    Ok(parse_desktop_details(&text))
}

pub(super) fn parse_desktop_entry(
    path: &Path,
    id: DesktopAppId,
    handlers: bool,
) -> FlameResult<Option<DesktopEntry>> {
    let Some(parsed) = read_parsed_desktop_entry(path, id)? else {
        return Ok(None);
    };
    Ok(parsed.entry(handlers)?.cloned())
}

type TryExecProbe = (Instant, Option<OsString>, Option<PathBuf>, bool);

#[derive(Debug)]
pub(super) struct ParsedDesktopEntry {
    visibility: BTreeMap<String, String>,
    entry: FlameResult<Option<DesktopEntry>>,
    /// Last `TryExec` probe for this entry: (probe time, effective PATH for a
    /// bare program, cwd where the probe resolves a relative path, result).
    /// `catalog_entries` calls `entry()` for every cached parsed entry on
    /// every catalog build, so an uncached probe re-stats every `TryExec`
    /// candidate (and re-reads PATH) per build, not per rebuild.
    try_exec_probe: Mutex<Option<TryExecProbe>>,
}

impl ParsedDesktopEntry {
    pub(super) fn entry(&self, handlers: bool) -> FlameResult<Option<&DesktopEntry>> {
        if (!handlers
            && (is_true(self.visibility.get("NoDisplay"))
                || !desktop_environment_matches(&self.visibility)))
            || !self.try_exec_is_available_cached()
        {
            return Ok(None);
        }
        self.entry
            .as_ref()
            .map(Option::as_ref)
            .map_err(Clone::clone)
    }

    /// `try_exec_is_available` memoized for this entry, keyed by the exact
    /// inputs its probe reads: the effective PATH (bare programs; still read
    /// at call time, so a PATH change re-probes immediately) and the cwd
    /// where a relative path or PATH component resolves against it. The
    /// result expires with `PATH_INDEX_TTL`, the same bound at which the
    /// PATH index snapshot is rebuilt, so a program installed mid-session
    /// is seen within that bound. No lock is held across the probe.
    fn try_exec_is_available_cached(&self) -> bool {
        let Some(value) = self.visibility.get("TryExec") else {
            return true;
        };
        let program = value.trim();
        if program.is_empty() {
            return false;
        }
        let paths = if program.contains('/') {
            None
        } else {
            Some(
                std::env::var_os("PATH")
                    .unwrap_or_else(|| OsStr::new("/bin:/usr/bin").to_os_string()),
            )
        };
        let cwd = if let Some(paths) = &paths {
            normalized_path_dirs(paths)
                .any(|dir| !dir.is_absolute())
                .then(|| std::env::current_dir().ok())
                .flatten()
        } else if Path::new(program).is_relative() {
            std::env::current_dir().ok()
        } else {
            None
        };
        let now = Instant::now();
        {
            let guard = self
                .try_exec_probe
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((at, cached_paths, cached_cwd, result)) = guard.as_ref()
                && now.saturating_duration_since(*at) < PATH_INDEX_TTL
                && cached_paths == &paths
                && cached_cwd == &cwd
            {
                return *result;
            }
        }
        let result = match &paths {
            Some(paths) => try_exec_in(paths, program),
            None => try_exec_is_available(self.visibility.get("TryExec")),
        };
        let mut guard = self
            .try_exec_probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some((now, paths, cwd, result));
        result
    }
}

pub(super) fn read_parsed_desktop_entry(
    path: &Path,
    id: DesktopAppId,
) -> FlameResult<Option<ParsedDesktopEntry>> {
    let text = flamewm_api::safe_config::read_text(path).map_err(|failure| {
        FlameError::new(
            ErrorCode::IoFailure,
            format!(
                "read desktop entry: {}",
                flamewm_api::safe_config::failure_reason(failure)
            ),
        )
    })?;
    parse_parsed_desktop_entry(path, id, &text)
}

/// Parses already-read entry text. Shared by the disk read and [`DesktopEntry::from_text`].
pub(super) fn parse_parsed_desktop_entry(
    path: &Path,
    id: DesktopAppId,
    text: &str,
) -> FlameResult<Option<ParsedDesktopEntry>> {
    let mut values: BTreeMap<String, String> = desktop_entry_group(text)
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    if values.get("Type").map_or("Application", String::as_str) != "Application"
        || is_true(values.get("Hidden"))
        || !values.contains_key("Exec")
    {
        return Ok(None);
    }
    let visibility: BTreeMap<String, String> = ["NoDisplay", "OnlyShowIn", "NotShowIn", "TryExec"]
        .into_iter()
        .filter_map(|key| values.remove_entry(key))
        .collect();
    let no_display = is_true(visibility.get("NoDisplay"));
    let env = |name: &str| std::env::var(name).ok();
    let locales = locale_preference_from_env(&env);
    let entry = build_desktop_entry(path, id, values, no_display, &locales);
    Ok(Some(ParsedDesktopEntry {
        visibility,
        entry,
        try_exec_probe: Mutex::new(None),
    }))
}

/// `locales` is the process locale preference (see [`locale_preference_from_env`]). The localized
/// `Name`, `GenericName`, `Comment` and `Keywords` win over the unqualified keys.
fn build_desktop_entry(
    path: &Path,
    id: DesktopAppId,
    mut values: BTreeMap<String, String>,
    no_display: bool,
    locales: &[String],
) -> FlameResult<Option<DesktopEntry>> {
    // Move the parsed values into the entry instead of cloning them. `values` is
    // dropped at the end of this function, so a clone would keep two heap copies
    // of every field alive during the scan.
    let exec = values.remove("Exec").unwrap_or_default();
    // Spec order: string escapes (\s \n \t \r \\) are decoded first, then the Exec quoting applies.
    let argv = tokenize_exec(&unescape_string_value(&exec))?;
    // The emptiness check runs after unescaping, so `Name=\s` (a single space) is treated as empty.
    let unqualified_name = unescape_string_value(values.get("Name").map_or("", String::as_str));
    let (name, base_name) = match localized_nonblank(&values, "Name", locales) {
        Some(localized) => (
            unescape_string_value(localized),
            (!unqualified_name.trim().is_empty()).then_some(unqualified_name),
        ),
        None => (unqualified_name, None),
    };
    if name.trim().is_empty() {
        return Ok(None);
    }
    let app = DesktopApplication {
        id: id.clone(),
        name,
        generic_name: unescape_string_value(
            localized_nonblank(&values, "GenericName", locales).map_or("", String::as_str),
        ),
        comment: unescape_string_value(
            localized_nonblank(&values, "Comment", locales).map_or("", String::as_str),
        ),
        startup_wm_class: values.remove("StartupWMClass").unwrap_or_default(),
        argv,
        keywords: list_value(localized_nonblank(&values, "Keywords", locales)),
        icon_name: values.remove("Icon").unwrap_or_default(),
        categories: list_value(values.get("Categories")),
    };
    Ok(Some(DesktopEntry {
        id,
        application: app,
        path: path.to_owned(),
        working_dir: values
            .remove("Path")
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from),
        exec,
        terminal: is_true(values.get("Terminal")),
        startup_notify: values
            .get("StartupNotify")
            .map(|value| is_true(Some(value))),
        no_display,
        base_name,
    }))
}

/// Basename of an already-tokenized program (the first `argv` element).
/// Parsing already tokenized `Exec`, so re-tokenizing here would allocate a
/// second set of token Strings per entry only to discard all but the first.
pub(super) fn exec_basename(program: &str) -> Option<String> {
    let trimmed = program.trim().trim_matches(|c| c == '"' || c == '\'');
    let file = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let base = file.trim();
    if base.is_empty() {
        return None;
    }
    Some(base.to_owned())
}

pub(super) fn is_true(value: Option<&String>) -> bool {
    value.is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
}

pub(super) fn list_value(value: Option<&String>) -> Vec<String> {
    // Trim the Vec to its length: split/collect can leave spare capacity that
    // would otherwise stay on the heap for the life of the catalog entry.
    let mut items: Vec<String> = value
        .map(|v| {
            split_list_items(v)
                .into_iter()
                .filter(|item| !item.is_empty())
                // Each item is a string value, so its escapes decode too. Text without a
                // backslash is already final and keeps its allocation.
                .map(|item| {
                    if item.contains('\\') {
                        unescape_string_value(&item)
                    } else {
                        item
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    items.shrink_to_fit();
    items
}

/// Splits a `;`-separated list value. `\;` is a literal semicolon inside an item. Other backslash
/// pairs stay as written for [`unescape_string_value`], so `\\;` is an escaped backslash followed by
/// a separator. Empty items are returned too; the caller drops them.
fn split_list_items(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ';' => items.push(std::mem::take(&mut current)),
            '\\' => match chars.next() {
                Some(';') => current.push(';'),
                Some(next) => {
                    current.push('\\');
                    current.push(next);
                }
                None => current.push('\\'),
            },
            _ => current.push(ch),
        }
    }
    items.push(current);
    items
}

pub(super) fn desktop_environment_matches(
    values: &std::collections::BTreeMap<String, String>,
) -> bool {
    // Only `XDG_CURRENT_DESKTOP` names registered desktops. `DESKTOP_SESSION` holds a session-file
    // stem (`plasmawayland`), which matches no `OnlyShowIn` value and could only hide entries.
    let current = std::env::var("XDG_CURRENT_DESKTOP").ok();
    desktop_environment_matches_current(current.as_deref(), values)
}

/// [`desktop_environment_matches`] against an explicit `XDG_CURRENT_DESKTOP` value, so the
/// freedesktop `OnlyShowIn`/`NotShowIn` rules are testable without mutating the process
/// environment. `None` (unset or empty) matches every entry: a desktop that does not identify
/// itself must not hide launchers it cannot judge.
fn desktop_environment_matches_current(
    current: Option<&str>,
    values: &std::collections::BTreeMap<String, String>,
) -> bool {
    let Some(current) = current.filter(|value| !value.is_empty()) else {
        return true;
    };
    let names: Vec<&str> = current
        .split(':')
        .filter(|value| !value.is_empty())
        .collect();
    let only = list_value(values.get("OnlyShowIn"));
    let not = list_value(values.get("NotShowIn"));
    (only.is_empty()
        || only
            .iter()
            .any(|value| names.iter().any(|name| name.eq_ignore_ascii_case(value))))
        && !not
            .iter()
            .any(|value| names.iter().any(|name| name.eq_ignore_ascii_case(value)))
}

/// One readdir per PATH directory, indexed by file name. A catalog checks
/// `TryExec` for every launcher, so one program in one directory used to be
/// stat'ed once per launcher. The snapshot is keyed by the PATH value (plus
/// the cwd when a component is relative) and replaced (never mutated), so a
/// changed PATH or cwd sees the new directories while repeated checks over
/// the same PATH are memory-only.
/// Regular-file names plus symlink names (whose `is_file` is only stat-ed when queried).
#[derive(Default)]
struct PathIndex {
    files: HashSet<OsString>,
    links: HashSet<OsString>,
}

/// A PATH snapshot is reused this long, then rebuilt, so a program installed or removed
/// mid-session is seen by `TryExec` without a PATH change. Matches the terminal PATH stamp TTL.
const PATH_INDEX_TTL: Duration = Duration::from_secs(2);

/// The single PATH interpretation shared by the index prefilter and the
/// confirming probe, so they can never disagree on a directory: `split_paths`
/// on the raw `OsStr` (no lossy UTF-8 conversion, which would corrupt
/// non-UTF-8 directory names), with empty components meaning the current
/// directory (standard `execvp`).
fn normalized_path_dirs(paths: &OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(paths).map(|dir| {
        if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        }
    })
}

type Snapshots = HashMap<(OsString, Option<PathBuf>), (Instant, Arc<OnceLock<Arc<PathIndex>>>)>;

fn path_names(paths: &OsStr) -> Arc<PathIndex> {
    static SNAPSHOTS: OnceLock<Mutex<Snapshots>> = OnceLock::new();
    // A relative component (including empty, normalized to ".") resolves
    // against the cwd at probe time, so the raw PATH value alone does not
    // identify the directories read here: a cwd change under an unchanged
    // PATH must select a different snapshot, or the index prefilter would
    // miss names the confirming probe would now find. Absolute-only PATH
    // values need no cwd in the key. The raw PATH string stays in the key
    // unnormalized: order/duplicates only cost a rebuild, never correctness.
    let cwd = normalized_path_dirs(paths)
        .any(|dir| !dir.is_absolute())
        .then(|| std::env::current_dir().ok())
        .flatten();
    let snapshots = SNAPSHOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let snapshot = {
        let mut guard = snapshots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Bound memory if a long-lived process sees many different PATH values.
        if guard.len() >= 8 {
            guard.clear();
        }
        let now = Instant::now();
        let entry = guard
            .entry((paths.to_os_string(), cwd.clone()))
            .or_insert_with(|| (now, Arc::default()));
        if now.saturating_duration_since(entry.0) >= PATH_INDEX_TTL {
            *entry = (now, Arc::default());
        }
        Arc::clone(&entry.1)
    };
    // No lock is held across the reads: concurrent callers may build the same
    // snapshot, but each publishes one identical Arc through the OnceLock.
    let build = || {
        let mut index = PathIndex::default();
        // Resolve relative directories against the cwd captured for the key,
        // not whatever cwd a concurrent thread sets before this build runs.
        let directories: Vec<PathBuf> = normalized_path_dirs(paths)
            .map(|dir| match &cwd {
                Some(cwd) if !dir.is_absolute() => cwd.join(dir),
                _ => dir,
            })
            .collect();
        for directory in directories {
            let Ok(read) = fs::read_dir(directory) else {
                continue;
            };
            for entry in read.flatten() {
                // `file_type` uses d_type on Linux. Symlinks (e.g. most of /usr/bin on merged-usr
                // systems) are not stat-ed here; `try_exec_is_available` resolves only the names asked.
                match entry.file_type() {
                    Ok(kind) if kind.is_file() => {
                        index.files.insert(entry.file_name());
                    }
                    Ok(kind) if !kind.is_symlink() => {}
                    _ => {
                        index.links.insert(entry.file_name());
                    }
                }
            }
        }
        Arc::new(index)
    };
    Arc::clone(snapshot.get_or_init(build))
}

pub(super) fn try_exec_is_available(value: Option<&String>) -> bool {
    // A missing `TryExec` key imposes no test; a present but empty or
    // whitespace-only program can never be available.
    let Some(value) = value else {
        return true;
    };
    let program = value.trim();
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        // Resolved against the process cwd, matching how the launcher itself
        // would exec a relative path; the .desktop file's directory is not used.
        return is_executable_file(Path::new(program));
    }
    // Read at call time (not cached at catalog load); the index snapshot is
    // keyed by this value, so a mid-session PATH change selects a new snapshot.
    // An unset PATH falls back to the `execvp` default, mirroring how a bare
    // program would actually be launched.
    let paths =
        std::env::var_os("PATH").unwrap_or_else(|| OsStr::new("/bin:/usr/bin").to_os_string());
    try_exec_in(&paths, program)
}

/// Effective ids of this process, cached: group membership cannot change
/// without re-exec, and this probe runs per PATH candidate.
struct CallerIds {
    euid: u32,
    egid: u32,
    groups: Vec<u32>,
}

fn caller_ids() -> Option<&'static CallerIds> {
    static IDS: OnceLock<Option<CallerIds>> = OnceLock::new();
    IDS.get_or_init(|| {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        let (mut euid, mut egid, mut groups) = (None, None, Vec::new());
        for line in status.lines() {
            // `Uid:`/`Gid:` list real, effective, saved-set, fs ids; index 1 is effective.
            if let Some(rest) = line.strip_prefix("Uid:") {
                euid = rest.split_whitespace().nth(1)?.parse().ok();
            } else if let Some(rest) = line.strip_prefix("Gid:") {
                egid = rest.split_whitespace().nth(1)?.parse().ok();
            } else if let Some(rest) = line.strip_prefix("Groups:") {
                groups = rest
                    .split_whitespace()
                    .filter_map(|group| group.parse().ok())
                    .collect();
            }
        }
        Some(CallerIds {
            euid: euid?,
            egid: egid?,
            groups,
        })
    })
    .as_ref()
}

/// A regular file (or a symlink to one) executable by this process under the
/// kernel's class rules: root needs any execute bit, otherwise the owner,
/// group (effective or supplementary), or other class applies exclusively.
/// Non-executable files neither satisfy `TryExec` nor shadow a later PATH
/// directory that holds an executable. If the caller ids are unavailable the
/// any-bit test is kept (a false positive then fails bounded at launch).
/// ACL grants are not in the mode bits, so an ACL-only executable stays a
/// rare false negative, as before.
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    fs::metadata(path).is_ok_and(|meta| {
        if !meta.is_file() {
            return false;
        }
        let mode = meta.permissions().mode();
        let Some(ids) = caller_ids() else {
            return mode & 0o111 != 0;
        };
        if ids.euid == 0 {
            return mode & 0o111 != 0;
        }
        let bit = if ids.euid == meta.uid() {
            0o100
        } else if ids.egid == meta.gid() || ids.groups.contains(&meta.gid()) {
            0o010
        } else {
            0o001
        };
        mode & bit != 0
    })
}

fn try_exec_in(paths: &OsStr, program: &str) -> bool {
    let index = path_names(paths);
    let name = OsStr::new(program);
    // The index only prefilters misses; a candidate name is confirmed by probing PATH in order.
    (index.files.contains(name) || index.links.contains(name))
        && normalized_path_dirs(paths).any(|dir| is_executable_file(&dir.join(name)))
}

#[cfg(test)]
mod try_exec_path_index_tests {
    use super::*;

    fn direct_names(dirs: &[PathBuf]) -> HashSet<OsString> {
        dirs.iter()
            .flat_map(|dir| fs::read_dir(dir).unwrap().flatten())
            .filter(|entry| is_executable_file(&entry.path()))
            .map(|entry| entry.file_name())
            .collect()
    }

    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn indexed_path_names_match_direct_probes_on_a_temp_fixture() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("flamewm-tryexec-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("tool"), b"x").unwrap();
        make_executable(&first.join("tool"));
        fs::write(first.join("other.svg"), b"x").unwrap();
        // A non-executable earlier PATH hit must not shadow the executable in `second`.
        fs::write(first.join("shadow"), b"x").unwrap();
        fs::write(second.join("shadow"), b"x").unwrap();
        make_executable(&second.join("shadow"));
        fs::create_dir(first.join("subdir")).unwrap();
        fs::write(second.join("second-tool"), b"x").unwrap();
        make_executable(&second.join("second-tool"));
        std::os::unix::fs::symlink(first.join("tool"), second.join("linked-tool")).unwrap();
        std::os::unix::fs::symlink(&first, second.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(first.join("missing"), second.join("dangling")).unwrap();

        let dirs = [first, second];
        let paths = std::env::join_paths(dirs.iter().map(PathBuf::as_path)).unwrap();
        let expected = direct_names(&dirs);
        for name in [
            "tool",
            "other.svg",
            "second-tool",
            "linked-tool",
            "shadow",
            "subdir",
            "linked-dir",
            "dangling",
            "absent",
        ] {
            for _ in 0..2 {
                assert_eq!(
                    try_exec_in(&paths, name),
                    expected.contains(OsStr::new(name)),
                    "{name}"
                );
            }
        }
        assert!(try_exec_in(&paths, "shadow"), "later executable wins");
        assert!(
            !try_exec_in(&paths, "other.svg"),
            "non-executable is not TryExec-able"
        );
        let index = path_names(&paths);
        assert!(index.files.contains(OsStr::new("tool")));
        assert!(
            index.links.contains(OsStr::new("linked-tool")),
            "symlinks are indexed unstatted"
        );
        assert!(!index.files.contains(OsStr::new("linked-tool")));
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod desktop_scan_loop_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_root(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "flamewm-scan-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn symlink_loop_back_to_an_ancestor_terminates_and_is_skipped() {
        let root = temp_root("loop");
        fs::write(root.join("real.desktop"), "[Desktop Entry]\n").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        symlink(&root, root.join("sub").join("up")).unwrap();
        symlink(&root, root.join("self")).unwrap();
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_eq!(files, vec![root.join("real.desktop")]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn symlinked_directory_outside_the_root_is_not_followed() {
        let root = temp_root("outside");
        let other = temp_root("outside-target");
        fs::write(other.join("foreign.desktop"), "[Desktop Entry]\n").unwrap();
        symlink(&other, root.join("linked")).unwrap();
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_eq!(files, Vec::<PathBuf>::new());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn scan_depth_is_capped_below_the_root() {
        let root = temp_root("depth");
        let mut dir = root.clone();
        for level in 0..(MAX_DESKTOP_SCAN_DEPTH + 4) {
            dir = dir.join(format!("d{level}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("l{level}.desktop")), "[Desktop Entry]\n").unwrap();
        }
        let mut files = Vec::new();
        collect_desktop_files(&root, &mut files).unwrap();
        assert_ne!(files, Vec::<PathBuf>::new());
        assert!(files.len() <= MAX_DESKTOP_SCAN_DEPTH + 1);
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod bom_tests {
    use super::*;

    #[test]
    fn leading_utf8_bom_does_not_hide_the_entry_group() {
        let text = "\u{feff}[Desktop Entry]\nType=Application\nName=Bom App\nExec=bom\n";
        let sections = desktop_sections(text);
        assert_eq!(sections["Desktop Entry"]["Name"], "Bom App");
        let group = desktop_entry_group(text);
        assert_eq!(group.get("Name"), Some(&"Bom App"));
        assert_eq!(group.get("Exec"), Some(&"bom"));
    }

    #[test]
    fn string_escapes_are_decoded_before_exec_quoting() {
        assert_eq!(
            unescape_string_value(r"a\sb\nc\td\\e\qf\"),
            "a b\nc\td\\e\\qf\\"
        );
        let text =
            "[Desktop Entry]\nType=Application\nName=Esc\\sApp\nExec=sh\\s-c\\s\"echo\\\\\\\\x\"\n";
        let entry = DesktopEntry::from_text(Path::new("/x.desktop"), text)
            .unwrap()
            .unwrap();
        assert_eq!(entry.application.name, "Esc App");
        assert_eq!(entry.application.argv, vec!["sh", "-c", "echo\\x"]);
    }

    #[test]
    fn whitespace_only_name_after_unescape_is_skipped() {
        let text = "[Desktop Entry]\nType=Application\nName=\\s\nExec=true\n";
        let entry = DesktopEntry::from_text(Path::new("/x.desktop"), text).unwrap();
        assert!(entry.is_none());
    }

    #[test]
    fn list_values_honor_escaped_semicolons_and_decode_escapes() {
        let keywords = "a\\;b;c;".to_owned();
        assert_eq!(list_value(Some(&keywords)), vec!["a;b", "c"]);
        let escaped_backslash = "x\\\\;y".to_owned();
        assert_eq!(list_value(Some(&escaped_backslash)), vec!["x\\", "y"]);
        let mime = "text/plain;image/png;".to_owned();
        assert_eq!(list_value(Some(&mime)), vec!["text/plain", "image/png"]);
    }

    fn group_values(text: &str) -> BTreeMap<String, String> {
        desktop_entry_group(text)
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    }

    #[test]
    fn catalog_name_uses_the_localized_key_for_the_locale_and_keeps_the_english_base() {
        let values = group_values(
            "[Desktop Entry]\nType=Application\nName=Text Editor\nName[de]=Einstellungen\nExec=edit\n",
        );
        let locales = vec!["de_DE.UTF-8".to_owned()];
        let entry = build_desktop_entry(
            Path::new("/x.desktop"),
            DesktopAppId::new("x.desktop"),
            values,
            false,
            &locales,
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.name(), "Einstellungen");
        assert_eq!(entry.base_name.as_deref(), Some("Text Editor"));
    }

    #[test]
    fn catalog_name_falls_back_to_the_unqualified_key_without_a_translation() {
        let values =
            group_values("[Desktop Entry]\nType=Application\nName=Text Editor\nExec=edit\n");
        let locales = vec!["de_DE.UTF-8".to_owned()];
        let entry = build_desktop_entry(
            Path::new("/x.desktop"),
            DesktopAppId::new("x.desktop"),
            values,
            false,
            &locales,
        )
        .unwrap()
        .unwrap();
        assert_eq!(entry.name(), "Text Editor");
        assert_eq!(entry.base_name, None);
    }
}

#[cfg(test)]
mod details_tests {
    use super::*;

    const SAMPLE: &str = "[Desktop Entry]\r\nType=Application\r\nName=Demo App\r\nComment=Does things\r\nExec=demo --flag %U\r\nTryExec=/no/such/binary\r\nIcon=demo-icon\r\nTerminal=true\r\nNoDisplay=true\r\nCategories=Utility;Network;\r\nPath=/srv/demo\r\nMimeType=text/plain;image/png;\r\nActions=New;Quit;Missing;\r\n\r\n[Desktop Action New]\r\nName=New Window\r\nExec=demo --new\r\n\r\n[Desktop Action Quit]\r\nName=Quit Demo\r\nExec=demo --quit\r\n";

    #[test]
    fn details_decode_string_escapes_in_name_comment_and_exec() {
        let d = parse_desktop_details(
            "[Desktop Entry]\nName=A\\sB\nComment=x\\ny\nExec=sh\\s-c\\s\"echo\\\\\\\\\"\n",
        );
        assert_eq!(d.name, "A B");
        assert_eq!(d.comment, "x\ny");
        assert_eq!(d.exec, "sh -c \"echo\\\\\"");
    }

    #[test]
    fn details_expose_all_fields_even_when_launcher_filters_hide_the_entry() {
        let d = parse_desktop_details(SAMPLE);
        assert_eq!(d.name, "Demo App");
        assert_eq!(d.comment, "Does things");
        assert_eq!(d.exec, "demo --flag %U");
        assert_eq!(d.try_exec, "/no/such/binary");
        assert_eq!(d.icon, "demo-icon");
        assert!(d.terminal);
        assert!(d.no_display);
        assert!(!d.hidden);
        assert_eq!(d.categories, vec!["Utility", "Network"]);
        assert_eq!(d.working_dir, "/srv/demo");
        assert_eq!(d.mime_types, vec!["text/plain", "image/png"]);
    }

    #[test]
    fn actions_resolve_names_and_fall_back_to_id_when_section_missing() {
        let d = parse_desktop_details(SAMPLE);
        assert_eq!(d.actions.len(), 3);
        assert_eq!(
            d.actions[0],
            DesktopActionDetails {
                id: "New".into(),
                name: "New Window".into(),
                exec: "demo --new".into()
            }
        );
        assert_eq!(d.actions[1].name, "Quit Demo");
        assert_eq!(
            d.actions[2],
            DesktopActionDetails {
                id: "Missing".into(),
                name: "Missing".into(),
                exec: String::new()
            }
        );
    }

    #[test]
    fn action_exec_icon_and_try_exec_decode_string_escapes() {
        let text = "[Desktop Entry]\nName=E\nIcon=a\\sb\nTryExec=/x\\\\y\nActions=Run\n\n[Desktop Action Run]\nName=Run\nExec=demo\\\\x\n";
        let d = parse_desktop_details(text);
        assert_eq!(d.icon, "a b");
        assert_eq!(d.try_exec, "/x\\y");
        assert_eq!(d.actions[0].exec, "demo\\x");
    }

    #[test]
    fn keys_outside_desktop_entry_are_ignored_and_missing_fields_default() {
        let d = parse_desktop_details("[Other]\nName=Wrong\n[Desktop Entry]\nHidden=true\n");
        assert_eq!(d.name, "");
        assert!(d.hidden);
        assert!(!d.terminal);
        assert_eq!(d.actions, Vec::new());
        assert_eq!(
            parse_desktop_details("Name=Before header\n"),
            DesktopFileDetails::default()
        );
    }

    #[test]
    fn desktop_file_details_reads_from_disk() {
        let file =
            std::env::temp_dir().join(format!("flame-details-{}.desktop", std::process::id()));
        fs::write(&file, SAMPLE).unwrap();
        let d = desktop_file_details(&file).unwrap();
        fs::remove_file(&file).unwrap();
        assert_eq!(d.name, "Demo App");
        assert!(desktop_file_details(&file).is_err());
    }
}

#[cfg(test)]
mod environment_filter_tests {
    use super::*;

    fn visibility(entries: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn only_show_in_lists_filter_by_the_current_desktop_name() {
        let values = visibility(&[("OnlyShowIn", "KDE;GNOME;")]);
        assert!(desktop_environment_matches_current(Some("KDE"), &values));
        assert!(desktop_environment_matches_current(
            Some("ubuntu:GNOME"),
            &values
        ));
        assert!(!desktop_environment_matches_current(Some("XFCE"), &values));
        // An unidentified desktop cannot judge `OnlyShowIn`, so it never hides a launcher.
        assert!(desktop_environment_matches_current(None, &values));
        assert!(desktop_environment_matches_current(Some(""), &values));
    }

    #[test]
    fn not_show_in_lists_filter_by_the_current_desktop_name() {
        let values = visibility(&[("NotShowIn", "KDE;")]);
        assert!(!desktop_environment_matches_current(Some("KDE"), &values));
        assert!(desktop_environment_matches_current(Some("GNOME"), &values));
        assert!(desktop_environment_matches_current(None, &values));
    }

    #[test]
    fn entries_without_desktop_lists_are_never_hidden() {
        let values = visibility(&[("NoDisplay", "true"), ("TryExec", "missing")]);
        assert!(desktop_environment_matches_current(None, &values));
        assert!(desktop_environment_matches_current(Some("KDE"), &values));
    }
}
