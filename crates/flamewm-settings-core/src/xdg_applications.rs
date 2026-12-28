//! Lossless targeted edits for XDG application configuration files.
//!
//! Filesystem operations use explicit XDG roots, so tests never modify the real home.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_applications::ApplicationCatalog;
use rustix::fs::{FlockOperation, flock};

#[cfg(test)]
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// XDG roots in descending precedence, including the writable user root first.
#[derive(Debug, Clone)]
pub struct ApplicationSettings {
    pub config_dirs: Vec<PathBuf>,
    pub data_dirs: Vec<PathBuf>,
    pub desktops: Vec<String>,
}

/// A visible desktop entry that declares a MIME type in `MimeType=`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledHandler {
    pub id: String,
    pub name: String,
    pub mimes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupEntry {
    pub id: String,
    pub text: String,
    pub enabled: bool,
}

impl ApplicationSettings {
    /// Resolve standard XDG paths; relative or empty XDG values are ignored.
    pub fn from_environment() -> io::Result<Self> {
        let xdg = flamewm_api::paths::XdgDirs::from_env();
        if xdg.home().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HOME must be absolute",
            ));
        }
        let config_dirs = xdg
            .config_dir()
            .map(PathBuf::from)
            .into_iter()
            .chain(xdg.config_dirs().iter().cloned())
            .collect();
        let data_dirs = xdg
            .data_dir()
            .map(PathBuf::from)
            .into_iter()
            .chain(xdg.data_dirs().iter().cloned())
            .collect();
        let desktops = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            })
            .map(str::to_ascii_lowercase)
            .collect();
        Ok(Self {
            config_dirs,
            data_dirs,
            desktops,
        })
    }

    /// Discover installed handlers through the shared applications catalog.
    pub fn installed_applications(&self) -> flamewm_api::FlameResult<ApplicationCatalog> {
        let dirs: Vec<_> = self
            .data_dirs
            .iter()
            .map(|p| p.join("applications"))
            .collect();
        // Shared snapshot cache (same freshness as `from_dirs`); clone keeps the owned return type.
        ApplicationCatalog::from_dirs_shared(&dirs).map(|catalog| (*catalog).clone())
    }

    /// Higher-priority desktop files mask lower-priority files, including Hidden entries.
    pub fn startup_entries(&self) -> io::Result<Vec<StartupEntry>> {
        let mut entries = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for root in &self.config_dirs {
            let dir = root.join("autostart");
            let files = match fs::read_dir(dir) {
                Ok(files) => files,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for file in files {
                let file = file?;
                let Some(id) = file.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !valid_desktop_id(&id) || seen.contains(&id) {
                    continue;
                }
                // Same gate as the session launcher: a dangling link or a directory named *.desktop
                // does not mask a lower-priority entry. Any regular file does, even an unreadable
                // one, because the launcher never falls back to the lower file either.
                if !file.path().metadata().is_ok_and(|meta| meta.is_file()) {
                    continue;
                }
                seen.insert(id.clone());
                let Ok(text) = read_capped(&file.path()) else {
                    continue;
                };
                let enabled = autostart_enabled(&text);
                entries.insert(id.clone(), StartupEntry { id, text, enabled });
            }
        }
        Ok(entries.into_values().collect())
    }

    /// Override an existing autostart entry in the user config directory.
    ///
    /// Only FlameWM's own show-in lists change. `Hidden` and `X-GNOME-Autostart-enabled` belong to
    /// the host desktop (KDE reads the same directory), so they are never written here.
    pub fn set_startup_enabled(&self, id: &str, enabled: bool) -> io::Result<()> {
        let not_found = || io::Error::new(io::ErrorKind::NotFound, "autostart entry not found");
        // Checked before the lock so an unknown ID creates no lock file.
        if !self.startup_entries()?.iter().any(|entry| entry.id == id) {
            return Err(not_found());
        }
        let path = self.config_home()?.join("autostart").join(id);
        let _lock = lock_for_update(&path)?;
        // Re-resolved under the lock: a concurrent remove_startup may have deleted the user copy after
        // the check above, and the earlier listing text must not be written back as a resurrected entry.
        let current = self
            .startup_entries()?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(not_found)?;
        let base = locked_base_text(&path, &current.text)?;
        let text = if enabled {
            allow_flamewm_autostart(&base).map_err(invalid)?
        } else {
            set_flamewm_not_show_in(&base, true).map_err(invalid)?
        };
        atomic_write(&path, &text)
    }

    /// Install a supplied desktop entry without replacing an existing entry.
    pub fn add_startup(&self, id: &str, text: &str) -> io::Result<()> {
        if !valid_desktop_id(id)
            || value(text, "Desktop Entry", "Type") != Some("Application")
            || value(text, "Desktop Entry", "Name").is_none_or(str::is_empty)
            || value(text, "Desktop Entry", "Exec").is_none_or(str::is_empty)
        {
            return Err(invalid("invalid startup desktop entry"));
        }
        let path = self.config_home()?.join("autostart").join(id);
        // Held across the check and the write so a concurrent add of the same ID cannot slip in
        // between. The user path itself is checked too: an unreadable or oversized file is not a
        // listed entry, but it still exists and must not be replaced.
        let _lock = lock_for_update(&path)?;
        if fs::symlink_metadata(&path).is_ok()
            || self.startup_entries()?.iter().any(|entry| entry.id == id)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "autostart entry already exists",
            ));
        }
        atomic_write(&path, text)
    }

    /// Remove a user entry, masking any lower-priority entry rather than reviving it.
    pub fn remove_startup(&self, id: &str) -> io::Result<()> {
        if !valid_desktop_id(id) {
            return Err(invalid("invalid desktop id"));
        }
        let user_file = self.config_home()?.join("autostart").join(id);
        if self
            .config_dirs
            .iter()
            .skip(1)
            .any(|root| root.join("autostart").join(id).exists())
        {
            return self.set_startup_enabled(id, false);
        }
        // Held across the delete, the same lock every toggle and add takes; a toggle that already
        // holds it finishes first, and any later toggle re-resolves under the lock and cannot
        // write the removed copy back.
        let _lock = lock_for_update(&user_file)?;
        fs::remove_file(user_file)
    }

    /// Installed handlers of `mime`, including MIME aliases and parent types.
    ///
    /// The first root that defines an ID decides it: `Hidden=true` masks a lower-priority entry
    /// with the same ID, while `NoDisplay=true` stays a valid handler. `TryExec` and
    /// `DBusActivatable` decide eligibility instead of an Exec-only test.
    pub fn installed_handlers(&self, mime: &str) -> io::Result<Vec<InstalledHandler>> {
        validate_key(mime)?;
        let graph = self.mime_graph();
        let entries = self.installed_entries(&graph)?;
        let layers = self.mimeapps_layers()?;
        let table = HandlerTable::new(&graph, &entries, &layers);
        let mut handlers = Vec::new();
        let mut seen = BTreeSet::new();
        // Only the lineage of `mime` is resolved; the full index is not built for one lookup.
        for candidate in mime_lineage(&graph, mime) {
            for handler in table.bucket(&candidate) {
                if seen.insert(handler.id.clone()) {
                    handlers.push(handler);
                }
            }
        }
        Ok(handlers)
    }

    /// Handlers of every MIME type, in one directory pass.
    ///
    /// Declared `MimeType=` buckets are reordered by the generic `mimeapps.list`
    /// `Added`/`Removed Associations` rules, so this is the single association source for
    /// Settings, the chooser and any launcher that reads it.
    pub fn handler_index(&self) -> io::Result<BTreeMap<String, Vec<InstalledHandler>>> {
        let graph = self.mime_graph();
        self.handler_index_with(&graph)
    }

    fn handler_index_with(
        &self,
        graph: &MimeGraph,
    ) -> io::Result<BTreeMap<String, Vec<InstalledHandler>>> {
        let entries = self.installed_entries(graph)?;
        let layers = self.mimeapps_layers()?;
        let table = HandlerTable::new(graph, &entries, &layers);
        let keys: BTreeSet<&str> = table
            .declared
            .keys()
            .copied()
            .chain(table.associated.iter().map(String::as_str))
            .collect();
        let mut index = BTreeMap::new();
        for key in keys {
            let handlers = table.bucket(key);
            if !handlers.is_empty() {
                index.insert(key.to_owned(), handlers);
            }
        }
        Ok(index)
    }

    /// Resolve the effective default, respecting XDG precedence and MIME inheritance.
    ///
    /// Search order is the mime-apps spec order: each config root (desktop-specific file first,
    /// then generic) followed by each data root's `applications` directory. The first
    /// `Default Applications` value that names an installed, eligible desktop ID wins; a listed
    /// ID that is missing falls through to the next ID and then the next lower-priority file.
    /// MIME aliases are canonicalized and parent types are tried after the exact type.
    pub fn default_application(&self, mime: &str) -> io::Result<Option<String>> {
        validate_key(mime)?;
        let graph = self.mime_graph();
        let layers = self.mimeapps_layers()?;
        let entries = self.installed_entries(&graph)?;
        let installed = installed_ids(&entries);
        Ok(default_for_mime(mime, &layers, &graph, &installed))
    }

    /// Effective default for each of `mimes`, reading every `mimeapps.list` once.
    ///
    /// Precedence and fallback match [`Self::default_application`]. Missing types are absent
    /// from the result.
    pub fn default_map(&self, mimes: &[&str]) -> io::Result<BTreeMap<String, String>> {
        for mime in mimes {
            validate_key(mime)?;
        }
        let graph = self.mime_graph();
        let layers = self.mimeapps_layers()?;
        let entries = self.installed_entries(&graph)?;
        let installed = installed_ids(&entries);
        let mut found = BTreeMap::new();
        for mime in mimes {
            if let Some(id) = default_for_mime(mime, &layers, &graph, &installed) {
                found.insert((*mime).to_owned(), id);
            }
        }
        Ok(found)
    }

    /// Desktop-specific `mimeapps.list` names first, then the generic file.
    fn mimeapps_names(&self) -> impl Iterator<Item = String> + '_ {
        self.mimeapps_files().map(|(name, _)| name)
    }

    /// Every `mimeapps.list` layer in precedence order, each read once.
    fn mimeapps_layers(&self) -> io::Result<Vec<MimeappsLayer>> {
        let mut layers = Vec::new();
        for (dir, root) in self
            .config_dirs
            .iter()
            .cloned()
            .chain(self.data_dirs.iter().map(|p| p.join("applications")))
            .enumerate()
        {
            for (name, desktop_specific) in self.mimeapps_files() {
                match read_capped(&root.join(name)) {
                    Ok(text) => layers.push(MimeappsLayer {
                        text,
                        desktop_specific,
                        dir,
                    }),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(layers)
    }

    fn mimeapps_files(&self) -> impl Iterator<Item = (String, bool)> + '_ {
        self.desktops
            .iter()
            .filter(|d| valid_desktop_name(d))
            .map(|d| (format!("{d}-mimeapps.list"), true))
            .chain(std::iter::once(("mimeapps.list".to_owned(), false)))
    }

    /// Persist a user-level default without disturbing unrelated associations.
    ///
    /// The target is the user file that actually owns this MIME type's effective precedence:
    /// an existing desktop-specific override is never shadowed by a generic write, and a
    /// generic entry is updated in place when no desktop-specific one exists. The file is
    /// re-read and merged on a concurrent external edit. A symlinked file is written through, so
    /// the link is kept (see `flamewm_api::safe_config::atomic_write_text`).
    pub fn set_default_application(&self, mime: &str, id: &str) -> io::Result<()> {
        validate_key(mime)?;
        if !valid_desktop_id(id) {
            return Err(invalid("invalid desktop id"));
        }
        let path = self.default_write_path(mime)?;
        // Held across the whole read-merge-write loop so no other writer's edit is overwritten.
        let _lock = lock_for_update(&path)?;
        let expected = format!("{id};");
        for _ in 0..3 {
            let text = match read_capped(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e),
            };
            if default_lists(&text, mime, id) {
                return self.verify_default(mime, id);
            }
            let updated =
                set_value(&text, "Default Applications", mime, &expected).map_err(invalid)?;
            atomic_write(&path, &updated)?;
            // Re-read the effective file: a competing writer between our read and rename is
            // merged by the next pass instead of being silently overwritten.
            let after = read_capped(&path)?;
            if default_lists(&after, mime, id) {
                return self.verify_default(mime, id);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "mimeapps.list changed concurrently",
        ))
    }

    /// Re-read the whole XDG chain: a write that a higher-priority file still shadows is an
    /// error, never reported as success.
    fn verify_default(&self, mime: &str, id: &str) -> io::Result<()> {
        if self.default_application(mime)?.as_deref() == Some(id) {
            Ok(())
        } else {
            Err(invalid(
                "mimeapps.list write did not become the effective default",
            ))
        }
    }

    /// User-scope file that owns `mime`'s effective default, or the highest-precedence new file.
    fn default_write_path(&self, mime: &str) -> io::Result<PathBuf> {
        let home = self.config_home()?;
        for name in self.mimeapps_names() {
            let path = home.join(&name);
            // A file that exists but cannot be read must not be skipped: the default would then land
            // in a lower-precedence file and be shadowed by the unreadable one.
            let text = match read_capped(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if value(&text, "Default Applications", mime).is_some() {
                return Ok(path);
            }
        }
        let name = self
            .desktops
            .iter()
            .find(|d| valid_desktop_name(d))
            .map_or_else(
                || "mimeapps.list".to_owned(),
                |d| format!("{d}-mimeapps.list"),
            );
        Ok(home.join(name))
    }

    pub(crate) fn config_home(&self) -> io::Result<&Path> {
        self.config_dirs
            .first()
            .filter(|p| p.is_absolute())
            .map(PathBuf::as_path)
            .ok_or_else(|| invalid("missing absolute user config directory"))
    }

    /// The exact paths [`Self::stamp`] stats, built once per facade instance.
    ///
    /// Building this list joins every config root, data root and `mimeapps.list` name, so a
    /// page that stamps on every repaint should cache the result and call
    /// [`Self::stamp_with`] instead of re-deriving it with [`Self::stamp`].
    #[must_use]
    pub fn watch(&self) -> XdgWatch {
        // The names are formatted once and reused for every root.
        let names: Vec<String> = self.mimeapps_names().collect();
        let mut paths =
            Vec::with_capacity((self.config_dirs.len() + self.data_dirs.len()) * (1 + names.len()));
        for root in &self.config_dirs {
            paths.push(root.join("autostart"));
            paths.extend(names.iter().map(|name| root.join(name)));
        }
        for root in &self.data_dirs {
            let applications = root.join("applications");
            paths.push(applications.clone());
            paths.extend(names.iter().map(|name| applications.join(name)));
            // Alias and subclass tables decide MIME inheritance, so a change there must move
            // the stamp that guards the cached resolver output.
            let mime = root.join("mime");
            paths.push(mime.join("aliases"));
            paths.push(mime.join("subclasses"));
        }
        XdgWatch(paths)
    }

    /// Cheap change detector for every XDG path this facade reads.
    ///
    /// Each stamp is one `stat` per watched directory or `mimeapps.list`, never a file
    /// read. Two equal stamps mean a projection built under the earlier stamp is still
    /// current, so a repaint can reuse it instead of re-reading every autostart and
    /// application entry. Rewrites through [`atomic_write`] replace a directory entry, so a
    /// write of this facade always moves the stamp it touches.
    #[must_use]
    pub fn stamp(&self) -> XdgStamp {
        self.stamp_with(&self.watch())
    }

    /// [`Self::stamp`] over an already built [`XdgWatch`], with no path joins per call.
    #[must_use]
    pub fn stamp_with(&self, watch: &XdgWatch) -> XdgStamp {
        XdgStamp(watch.0.iter().map(|path| StampEntry::of(path)).collect())
    }
}

/// Prebuilt watched-path list from [`ApplicationSettings::watch`]. Reuse it across stamps so a
/// repaint only costs the `stat` calls and never rebuilds or clones a path per watched entry.
#[derive(Debug, Clone, Default)]
pub struct XdgWatch(Vec<PathBuf>);

/// Identity of one watched XDG path; an absent path is `None`. Entries keep the path order of
/// [`ApplicationSettings::stamp`], so no path is stored. The full [`FileStamp`] is compared, not
/// just the modification time and length, so an atomic replacement shows within one timestamp tick.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StampEntry(Option<FileStamp>);

impl StampEntry {
    fn of(path: &Path) -> Self {
        Self(fs::metadata(path).ok().as_ref().map(FileStamp::of))
    }
}

/// Snapshot of every watched XDG path's identity; see [`ApplicationSettings::stamp`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XdgStamp(Vec<StampEntry>);

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn valid_desktop_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn valid_desktop_id(id: &str) -> bool {
    id.ends_with(".desktop")
        && id.len() > ".desktop".len()
        && !id.contains(['/', '\\', '\n', '\r', ';', '\0'])
        && id != ".desktop"
}

/// A media type is `type/subtype` with no separators, whitespace or line breaks.
fn valid_mime_type(mime: &str) -> bool {
    let Some((top, sub)) = mime.split_once('/') else {
        return false;
    };
    !top.is_empty()
        && !sub.is_empty()
        && !sub.contains('/')
        && top.bytes().chain(sub.bytes()).all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    b'!' | b'#' | b'$' | b'&' | b'-' | b'^' | b'_' | b'.' | b'+'
                )
        })
}

fn validate_key(key: &str) -> io::Result<()> {
    if valid_mime_type(key) {
        Ok(())
    } else {
        Err(invalid("invalid MIME type"))
    }
}

/// One `mimeapps.list` file in precedence order. `dir` is the combined root index used to
/// compare a `Removed Associations` rule against the desktop file that declared a handler.
struct MimeappsLayer {
    text: String,
    desktop_specific: bool,
    dir: usize,
}

/// Shared MIME alias and subclass tables from `$XDG_DATA_DIRS/mime`.
#[derive(Debug, Default)]
struct MimeGraph {
    aliases: BTreeMap<String, String>,
    parents: BTreeMap<String, Vec<String>>,
}

/// One installed desktop entry that can handle MIME types.
struct InstalledEntry {
    handler: InstalledHandler,
    /// Combined root index of the data directory that owns this file (config roots first).
    owner: usize,
    declared: BTreeSet<String>,
}

impl ApplicationSettings {
    fn mime_graph(&self) -> MimeGraph {
        let mut graph = MimeGraph::default();
        for root in &self.data_dirs {
            let mime = root.join("mime");
            if let Ok(text) = read_capped(&mime.join("aliases")) {
                for line in text.lines().map(str::trim) {
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let Some((alias, canonical)) = line.split_once(char::is_whitespace) else {
                        continue;
                    };
                    let canonical = canonical.trim();
                    if valid_mime_type(alias)
                        && valid_mime_type(canonical)
                        && !graph.aliases.contains_key(alias)
                    {
                        graph.aliases.insert(alias.to_owned(), canonical.to_owned());
                    }
                }
            }
            if let Ok(text) = read_capped(&mime.join("subclasses")) {
                for line in text.lines().map(str::trim) {
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let Some((subclass, parent)) = line.split_once(char::is_whitespace) else {
                        continue;
                    };
                    let parent = parent.trim();
                    if !valid_mime_type(subclass) || !valid_mime_type(parent) {
                        continue;
                    }
                    let parents = graph.parents.entry(subclass.to_owned()).or_default();
                    if !parents.iter().any(|existing| existing.as_str() == parent) {
                        parents.push(parent.to_owned());
                    }
                }
            }
        }
        graph
    }

    fn installed_entries(&self, graph: &MimeGraph) -> io::Result<Vec<InstalledEntry>> {
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for (index, root) in self.data_dirs.iter().enumerate() {
            let files = match fs::read_dir(root.join("applications")) {
                Ok(files) => files,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            // Directory enumeration order is filesystem-dependent. Keep
            // precedence between roots, and order entries within each root.
            let mut files = files.collect::<io::Result<Vec<_>>>()?;
            files.sort_by_key(std::fs::DirEntry::file_name);
            for file in files {
                let Some(id) = file.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !valid_desktop_id(&id) || seen.contains(&id) {
                    continue;
                }
                let Ok(text) = read_capped(&file.path()) else {
                    continue;
                };
                // A readable higher-priority file decides the ID even when it is hidden:
                // the ID is masked, never revived from a lower root. An unreadable file
                // does not mask a usable lower-priority entry.
                seen.insert(id.clone());
                if desktop_true(&text, "Hidden") || !desktop_eligible(&text) {
                    continue;
                }
                let declared: BTreeSet<String> = desktop_mimes(&text)
                    .into_iter()
                    .map(|mime| canonical_mime(graph, &mime))
                    .collect();
                let name = value(&text, "Desktop Entry", "Name")
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&id)
                    .to_owned();
                entries.push(InstalledEntry {
                    handler: InstalledHandler {
                        id,
                        name,
                        mimes: declared.iter().cloned().collect(),
                    },
                    owner: self.config_dirs.len() + index,
                    declared,
                });
            }
        }
        Ok(entries)
    }
}

/// `TryExec`/`DBusActivatable` eligibility: a DBus-activated entry may omit `Exec`.
fn desktop_eligible(text: &str) -> bool {
    if value(text, "Desktop Entry", "Type").is_some_and(|kind| kind != "Application") {
        return false;
    }
    if let Some(program) = value(text, "Desktop Entry", "TryExec")
        && !try_exec_available(program)
    {
        return false;
    }
    value(text, "Desktop Entry", "DBusActivatable") == Some("true")
        || value(text, "Desktop Entry", "Exec").is_some_and(|exec| !exec.trim().is_empty())
}

fn try_exec_available(program: &str) -> bool {
    let program = program.trim();
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return is_executable(Path::new(program));
    }
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .filter(|dir| !dir.as_os_str().is_empty())
            .any(|dir| is_executable(&dir.join(program)))
    })
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn desktop_mimes(text: &str) -> Vec<String> {
    value(text, "Desktop Entry", "MimeType")
        .unwrap_or("")
        .split(';')
        .map(str::trim)
        .filter(|mime| valid_mime_type(mime))
        .map(str::to_owned)
        .collect()
}

fn canonical_mime(graph: &MimeGraph, mime: &str) -> String {
    let mut current = mime;
    for _ in 0..8 {
        match graph.aliases.get(current) {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    current.to_owned()
}

/// Exact MIME type first, then its parent types breadth-first (bounded, cycle-safe).
fn mime_lineage(graph: &MimeGraph, mime: &str) -> Vec<String> {
    let canonical = canonical_mime(graph, mime);
    let mut lineage = vec![canonical.clone()];
    let mut seen: BTreeSet<String> = lineage.iter().cloned().collect();
    let mut index = 0;
    while index < lineage.len() && lineage.len() < 32 {
        let current = lineage[index].clone();
        index += 1;
        if let Some(parents) = graph.parents.get(&current) {
            for parent in parents {
                let parent = canonical_mime(graph, parent);
                if seen.insert(parent.clone()) {
                    lineage.push(parent);
                }
            }
        }
    }
    lineage
}

#[derive(Default)]
struct Associations {
    added: Vec<String>,
    removed: Vec<String>,
}

fn associations(text: &str, mime: &str) -> Associations {
    let mut changes = Associations::default();
    let mut group = "";
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            group = &line[1..line.len() - 1];
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != mime {
            continue;
        }
        let destination = match group {
            "Added Associations" => &mut changes.added,
            "Removed Associations" => &mut changes.removed,
            _ => continue,
        };
        destination.extend(
            value
                .split(';')
                .map(str::trim)
                .filter(|id| valid_desktop_id(id))
                .map(str::to_owned),
        );
    }
    changes
}

/// MIME keys named by any generic association group.
fn association_mimes(layers: &[MimeappsLayer]) -> BTreeSet<String> {
    let mut mimes = BTreeSet::new();
    for layer in layers.iter().filter(|layer| !layer.desktop_specific) {
        let mut group = "";
        for line in layer.text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                group = &line[1..line.len() - 1];
                continue;
            }
            if matches!(group, "Added Associations" | "Removed Associations")
                && let Some((key, _)) = line.split_once('=')
                && valid_mime_type(key.trim())
            {
                mimes.insert(key.trim().to_owned());
            }
        }
    }
    mimes
}

/// Lookup tables for one settings read. A MIME key costs its own declared entries and rules,
/// not a scan of every installed entry, and the full index and single lookups share `bucket`.
struct HandlerTable<'a> {
    graph: &'a MimeGraph,
    entries: &'a [InstalledEntry],
    layers: &'a [MimeappsLayer],
    by_id: BTreeMap<&'a str, &'a InstalledEntry>,
    /// Indices into `entries` that declare each canonical MIME type, in entry order.
    declared: BTreeMap<&'a str, Vec<usize>>,
    /// Canonical MIME keys named by a generic association group.
    associated: BTreeSet<String>,
}

impl<'a> HandlerTable<'a> {
    fn new(
        graph: &'a MimeGraph,
        entries: &'a [InstalledEntry],
        layers: &'a [MimeappsLayer],
    ) -> Self {
        let by_id: BTreeMap<&str, &InstalledEntry> = entries
            .iter()
            .map(|entry| (entry.handler.id.as_str(), entry))
            .collect();
        let mut declared: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, entry) in entries.iter().enumerate() {
            for mime in &entry.declared {
                declared.entry(mime.as_str()).or_default().push(index);
            }
        }
        let associated: BTreeSet<String> = association_mimes(layers)
            .iter()
            .map(|mime| canonical_mime(graph, mime))
            .collect();
        Self {
            graph,
            entries,
            layers,
            by_id,
            declared,
            associated,
        }
    }

    /// One index bucket for a canonical MIME key: the reordered list when a generic
    /// association rule names the key, otherwise the handlers that declare it.
    fn bucket(&self, mime: &str) -> Vec<InstalledHandler> {
        if self.associated.contains(mime) {
            return self.ordered(mime);
        }
        self.declared
            .get(mime)
            .into_iter()
            .flatten()
            .map(|&index| self.entries[index].handler.clone())
            .collect()
    }

    /// Declared handlers of `mime`'s lineage, reordered by the generic association rules.
    fn ordered(&self, mime: &str) -> Vec<InstalledHandler> {
        let lineage = mime_lineage(self.graph, mime);
        let mut indices: Vec<usize> = lineage
            .iter()
            .filter_map(|candidate| self.declared.get(candidate.as_str()))
            .flatten()
            .copied()
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let declared: Vec<(&str, usize)> = indices
            .into_iter()
            .map(|index| {
                let entry = &self.entries[index];
                (entry.handler.id.as_str(), entry.owner)
            })
            .collect();
        let mut removed = BTreeSet::new();
        let mut order: Vec<String> = Vec::new();
        for layer in self.layers.iter().filter(|layer| !layer.desktop_specific) {
            for candidate in &lineage {
                let rules = associations(&layer.text, candidate);
                for id in rules.removed {
                    // A lower-priority rule cannot remove a handler from a higher-priority file.
                    if declared.iter().any(|(declared_id, owner)| {
                        *declared_id == id.as_str() && *owner >= layer.dir
                    }) {
                        removed.insert(id.clone());
                        order.retain(|existing| existing != &id);
                    }
                }
                for id in rules.added {
                    if !removed.contains(&id) && !order.contains(&id) {
                        order.push(id);
                    }
                }
            }
        }
        for (id, _) in declared {
            if !removed.contains(id) && !order.iter().any(|existing| existing.as_str() == id) {
                order.push(id.to_owned());
            }
        }
        order
            .into_iter()
            .filter_map(|id| {
                self.by_id
                    .get(id.as_str())
                    .map(|entry| entry.handler.clone())
            })
            .collect()
    }
}

fn installed_ids(entries: &[InstalledEntry]) -> BTreeSet<&str> {
    entries
        .iter()
        .map(|entry| entry.handler.id.as_str())
        .collect()
}

fn default_for_mime(
    mime: &str,
    layers: &[MimeappsLayer],
    graph: &MimeGraph,
    installed: &BTreeSet<&str>,
) -> Option<String> {
    // Highest-priority well-formed ID is the last resort: a configured default whose
    // desktop file has not been installed yet is still reported instead of silently lost.
    let mut configured = None;
    for candidate in mime_lineage(graph, mime) {
        for layer in layers {
            let Some(value) = value(&layer.text, "Default Applications", &candidate) else {
                continue;
            };
            for id in value.split(';').map(str::trim).filter(|id| !id.is_empty()) {
                if !valid_desktop_id(id) {
                    continue;
                }
                if installed.contains(id) {
                    return Some(id.to_owned());
                }
                configured.get_or_insert_with(|| id.to_owned());
            }
        }
    }
    configured
}

/// True when the first non-empty ID of the key is `id`, matching what the resolver reads.
fn default_lists(text: &str, mime: &str, id: &str) -> bool {
    value(text, "Default Applications", mime).and_then(|list| {
        list.split(';')
            .map(str::trim)
            .find(|entry| !entry.is_empty())
    }) == Some(id)
}

/// `fs::read_to_string` with the shared config cap (`safe_config::MAX_CONFIG_BYTES`), so a huge
/// `.desktop`, `mimeapps.list` or mime database file is refused instead of read whole. A missing
/// file keeps `NotFound`; an oversized or non-UTF-8 one is `InvalidData`, and a transient I/O error
/// is an `Other` error. The read-modify-write callers propagate both, so a file this cannot read is
/// never rewritten from an empty string.
pub(crate) fn read_capped(path: &Path) -> io::Result<String> {
    use flamewm_api::safe_config::{ReadFailure, failure_reason, read_text};
    read_text(path).map_err(|failure| match failure {
        ReadFailure::NotFound => io::Error::from(io::ErrorKind::NotFound),
        ReadFailure::Unreadable | ReadFailure::Io => io::Error::other(failure_reason(failure)),
        ReadFailure::NotUtf8 | ReadFailure::TooLarge => {
            io::Error::new(io::ErrorKind::InvalidData, failure_reason(failure))
        }
    })
}

/// How long [`lock_for_update`] waits for another process's read-modify-write before it gives up.
/// Every holder finishes in milliseconds, so a longer wait means the holder is stuck. The caller
/// then gets `WouldBlock` instead of hanging forever.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Pause between non-blocking attempts while another process holds the lock.
const LOCK_POLL: Duration = Duration::from_millis(5);

/// Exclusive advisory lock on the sibling `<name>.lock` file, held until the returned handle drops.
/// Serialises read-modify-write cycles of one config file across processes (settings app, shell,
/// WM), so a concurrent writer's change to another key is merged instead of lost. The lock file
/// is opened `O_NOFOLLOW` with mode `0600`, so a planted symlink cannot redirect the lock.
pub(crate) fn lock_for_update(path: &Path) -> io::Result<fs::File> {
    acquire_exclusive(open_lock_file(path)?, LOCK_WAIT)
}

/// Opens (creating if needed) the sibling `<name>.lock` file of `path`, without taking the lock.
fn open_lock_file(path: &Path) -> io::Result<fs::File> {
    let mut lock_name = path
        .file_name()
        .ok_or_else(|| invalid("config path must name a file"))?
        .to_os_string();
    lock_name.push(".lock");
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(flamewm_api::safe_config::O_NOFOLLOW)
        .open(path.with_file_name(lock_name))
}

/// Takes the exclusive lock on `file`, retrying a non-blocking attempt until `wait` has elapsed.
/// A holder that never releases yields `WouldBlock` rather than blocking the caller indefinitely.
fn acquire_exclusive(file: fs::File, wait: Duration) -> io::Result<fs::File> {
    let deadline = Instant::now() + wait;
    loop {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(file),
            Err(error) => {
                let error = io::Error::from(error);
                if error.kind() != io::ErrorKind::WouldBlock || Instant::now() >= deadline {
                    return Err(error);
                }
            }
        }
        thread::sleep(LOCK_POLL);
    }
}

/// Text to edit while holding [`lock_for_update`]: the user's current copy when it exists, else the
/// `fallback` listed earlier (a system entry being overridden for the first time).
pub(crate) fn locked_base_text(path: &Path, fallback: &str) -> io::Result<String> {
    match read_capped(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(fallback.to_owned()),
        Err(error) => Err(error),
    }
}

pub(crate) fn atomic_write(path: &Path, text: &str) -> io::Result<()> {
    // The lowest-level owner skips an identical rewrite and keeps the crash-safe
    // temp+fsync+rename path, so this is a thin delegation with no duplicate compare.
    flamewm_api::safe_config::atomic_write_text(path, text)
}

/// Return the last value for a key in a named group.
#[must_use]
pub fn value<'a>(text: &'a str, group: &str, key: &str) -> Option<&'a str> {
    let mut current = false;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            current = &line[1..line.len() - 1] == group;
        } else if current
            && !line.starts_with('#')
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            found = Some(value.trim());
        }
    }
    found
}

/// Replace a key without discarding unrelated groups, comments, or associations.
/// Keys, groups and values containing line breaks are rejected.
pub fn set_value(
    text: &str,
    group: &str,
    key: &str,
    new_value: &str,
) -> Result<String, &'static str> {
    if group.is_empty()
        || key.is_empty()
        || group.contains(['\n', '\r', '[', ']'])
        || key.contains(['\n', '\r', '='])
        || new_value.contains(['\n', '\r'])
    {
        return Err("invalid XDG configuration field");
    }
    let mut result = String::new();
    let mut current = false;
    let mut found_group = false;
    let mut inserted = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if current && !inserted {
                result.push_str(&format!("{key}={new_value}\n"));
                inserted = true;
            }
            current = &trimmed[1..trimmed.len() - 1] == group;
            found_group |= current;
        } else if current
            && !trimmed.starts_with('#')
            && trimmed
                .split_once('=')
                .is_some_and(|(name, _)| name.trim() == key)
        {
            if !inserted {
                result.push_str(&format!("{key}={new_value}\n"));
                inserted = true;
            }
            continue;
        }
        result.push_str(line);
        result.push('\n');
    }
    if !found_group {
        result.push_str(&format!("[{group}]\n"));
    }
    if !inserted {
        result.push_str(&format!("{key}={new_value}\n"));
    }
    Ok(result)
}

/// Desktop name matched against `OnlyShowIn` / `NotShowIn` for autostart.
const AUTOSTART_DESKTOP_NAME: &str = "FlameWM";

/// A `[Desktop Entry]` boolean, read with the spellings the shared application catalog accepts for
/// the same key (`true`, `1` or `yes`, in any case), so a `Hidden` flag is honoured here whenever
/// `flamewm_applications` honours it. No allocation: this runs once per scanned desktop file.
fn desktop_true(text: &str, key: &str) -> bool {
    value(text, "Desktop Entry", key).is_some_and(|actual| {
        actual.eq_ignore_ascii_case("true") || actual == "1" || actual.eq_ignore_ascii_case("yes")
    })
}

/// True when the flag equals `expected`, ignoring case. The session launcher compares
/// `X-GNOME-Autostart-enabled` with `eq_ignore_ascii_case`, and an entry it disables must not show
/// as enabled here.
fn desktop_flag(text: &str, key: &str, expected: &str) -> bool {
    value(text, "Desktop Entry", key).is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
}

/// XDG autostart entries are enabled unless a disabling flag is set, or the
/// `OnlyShowIn` / `NotShowIn` lists exclude `FlameWM`.
#[must_use]
pub fn autostart_enabled(text: &str) -> bool {
    // Both flags are read the way `flamewm-session` reads them before it launches: a capitalised
    // `Hidden=true` or `X-GNOME-Autostart-enabled=false` disables the entry at login, so it must
    // not be shown here as enabled.
    !desktop_flag(text, "Hidden", "true")
        && !desktop_flag(text, "X-GNOME-Autostart-enabled", "false")
        && autostart_desktop_listed(text, "OnlyShowIn", "NotShowIn")
}

/// `OnlyShowIn` present and without `FlameWM` disables; `NotShowIn` with `FlameWM` disables.
fn autostart_desktop_listed(text: &str, only_key: &str, not_key: &str) -> bool {
    let only = desktop_list(text, only_key);
    let not = desktop_list(text, not_key);
    if !only.is_empty() && !list_names_flamewm(&only) {
        return false;
    }
    !list_names_flamewm(&not)
}

/// Names of a `;`-separated desktop list. An empty list is no restriction, matching the
/// launcher filter in flamewm-applications.
fn desktop_list<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    value(text, "Desktop Entry", key)
        .unwrap_or("")
        .split(';')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

fn list_names_flamewm(names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(AUTOSTART_DESKTOP_NAME))
}

/// Makes `autostart_enabled` true for the show-in lists as well: an entry that names only other
/// desktops gains `FlameWM`, and a `NotShowIn` that names `FlameWM` drops it. Without this the
/// enable toggle writes `Hidden=false` and the entry still stays off.
fn allow_flamewm_autostart(text: &str) -> Result<String, &'static str> {
    let mut text = text.to_owned();
    let only = desktop_list(&text, "OnlyShowIn");
    if !only.is_empty() && !list_names_flamewm(&only) {
        let joined = format!("{};{AUTOSTART_DESKTOP_NAME};", only.join(";"));
        text = set_value(&text, "Desktop Entry", "OnlyShowIn", &joined)?;
    }
    set_flamewm_not_show_in(&text, false)
}

/// Adds (`excluded = true`) or removes `FlameWM` from `NotShowIn`. Other desktop names keep their
/// order, and no other key changes. Returns the text unchanged when the list already matches.
fn set_flamewm_not_show_in(text: &str, excluded: bool) -> Result<String, &'static str> {
    let not = desktop_list(text, "NotShowIn");
    if list_names_flamewm(&not) == excluded {
        return Ok(text.to_owned());
    }
    let mut names: Vec<&str> = not
        .into_iter()
        .filter(|name| !name.eq_ignore_ascii_case(AUTOSTART_DESKTOP_NAME))
        .collect();
    if excluded {
        names.push(AUTOSTART_DESKTOP_NAME);
    }
    let joined = if names.is_empty() {
        String::new()
    } else {
        format!("{};", names.join(";"))
    };
    set_value(text, "Desktop Entry", "NotShowIn", &joined)
}

/// Upper bound on `xdg-mime` stdout; a real MIME type is a few dozen bytes.
const MAX_MIME_OUTPUT: usize = 4096;
/// Cache entries kept before the whole map is dropped. MIME strings are tiny;
/// this only bounds memory for very long sessions.
const MIME_CACHE_LIMIT: usize = 128;

/// Identity of a file: device and inode, length, modification time and inode-change time. An atomic
/// rewrite gives the path a new inode, so it changes `inode` even when a same-size write lands in
/// the same timestamp tick and leaves the other fields equal. Used by the MIME cache and the XDG
/// watch stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    inode: (u64, u64),
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            inode: (metadata.dev(), metadata.ino()),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

#[derive(Clone)]
struct CachedMime {
    stamp: FileStamp,
    mime: String,
}

static MIME_CACHE: Mutex<BTreeMap<PathBuf, CachedMime>> = Mutex::new(BTreeMap::new());

/// Detect one file's MIME type through the single `xdg-mime` owner.
///
/// The answer is cached under the file's stamp (path, length, mtime, ctime),
/// so an unchanged file costs no subprocess, while an external edit or
/// replacement changes the stamp and forces a fresh query. The argument is
/// passed as an argument vector, never through a shell, and stdout is bounded.
/// This may spawn a process and block: UI callers must dispatch it to a worker.
pub fn detect_mime(path: &Path) -> io::Result<String> {
    // A path we cannot stat still gets the plain query: the subprocess owns the
    // error message, and there is no stamp to cache it under.
    let stamp = fs::metadata(path)
        .ok()
        .map(|metadata| FileStamp::of(&metadata));
    if let Some(stamp) = stamp {
        let cache = MIME_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = cache.get(path)
            && cached.stamp == stamp
        {
            return Ok(cached.mime.clone());
        }
    }
    let mime = query_filetype(path)?;
    if let Some(stamp) = stamp {
        let mut cache = MIME_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= MIME_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedMime {
                stamp,
                mime: mime.clone(),
            },
        );
    }
    Ok(mime)
}

fn query_filetype(path: &Path) -> io::Result<String> {
    let output = Command::new("xdg-mime")
        .args(["query", "filetype"])
        .arg(path)
        .output()
        .map_err(|error| io::Error::other(format!("xdg-mime unavailable: {error}")))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "xdg-mime returned {}",
            output.status
        )));
    }
    if output.stdout.len() > MAX_MIME_OUTPUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "xdg-mime output too large",
        ));
    }
    String::from_utf8(output.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid xdg-mime output: {error}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_for_update_creates_private_sibling_and_base_falls_back_when_absent() {
        let dir = std::env::temp_dir().join(format!("flamewm-lock-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("entry.desktop");
        let guard = lock_for_update(&target).unwrap();
        let meta = fs::metadata(dir.join("entry.desktop.lock")).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777,
            0o600
        );
        drop(guard);
        assert_eq!(locked_base_text(&target, "fallback").unwrap(), "fallback");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn isolated_home_runtime_round_trip() {
        let Some(home) = std::env::var_os("FLAMEWM_XDG_TEST_HOME").map(PathBuf::from) else {
            return;
        };
        assert!(home.is_absolute());
        assert!(home.starts_with(std::env::temp_dir()));
        assert_eq!(
            std::env::var_os("HOME"),
            Some(home.clone().into_os_string())
        );
        let settings = ApplicationSettings::from_environment().unwrap();
        assert_eq!(settings.config_dirs[0], home.join(".config"));
        let apps = home.join(".local/share/applications");
        fs::create_dir_all(&apps).unwrap();
        let desktop = "[Desktop Entry]\nType=Application\nName=Example\nExec=/bin/true\nMimeType=text/plain;\n";
        fs::write(apps.join("example.desktop"), desktop).unwrap();
        assert!(
            settings
                .installed_applications()
                .unwrap()
                .entries()
                .iter()
                .any(|e| e.id().as_str() == "example.desktop")
        );
        settings.add_startup("example.desktop", desktop).unwrap();
        settings
            .set_startup_enabled("example.desktop", false)
            .unwrap();
        assert!(!settings.startup_entries().unwrap()[0].enabled);
        settings
            .set_default_application("text/plain", "example.desktop")
            .unwrap();
        let output = std::process::Command::new("xdg-mime")
            .args(["query", "default", "text/plain"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "example.desktop"
        );
    }

    #[test]
    fn isolated_roots_obey_precedence_and_persist_overrides() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-test-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("home/.config");
        let system = root.join("etc/xdg");
        let data = root.join("share");
        fs::create_dir_all(system.join("autostart")).unwrap();
        fs::create_dir_all(data.join("applications")).unwrap();
        fs::write(
            system.join("autostart/demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
        )
        .unwrap();
        fs::write(
            data.join("applications/demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
        )
        .unwrap();
        fs::write(
            system.join("mimeapps.list"),
            "[Default Applications]\ntext/plain=system.desktop;\n",
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![user.clone(), system.clone()],
            data_dirs: vec![data],
            desktops: vec!["test".into()],
        };
        assert_eq!(
            settings.installed_applications().unwrap().entries().len(),
            1
        );
        assert_eq!(
            settings
                .default_application("text/plain")
                .unwrap()
                .as_deref(),
            Some("system.desktop")
        );
        settings
            .set_default_application("text/plain", "demo.desktop")
            .unwrap();
        assert_eq!(
            settings
                .default_application("text/plain")
                .unwrap()
                .as_deref(),
            Some("demo.desktop")
        );
        assert!(user.join("test-mimeapps.list").exists());
        assert!(settings.startup_entries().unwrap()[0].enabled);
        settings.set_startup_enabled("demo.desktop", false).unwrap();
        assert!(!settings.startup_entries().unwrap()[0].enabled);
        assert!(
            !fs::read_to_string(system.join("autostart/demo.desktop"))
                .unwrap()
                .contains("Hidden=")
        );
        settings.set_startup_enabled("demo.desktop", true).unwrap();
        assert!(settings.startup_entries().unwrap()[0].enabled);
        settings.remove_startup("demo.desktop").unwrap();
        assert!(!settings.startup_entries().unwrap()[0].enabled);
        let custom = "[Desktop Entry]\nType=Application\nName=Custom\nExec=/bin/true\n";
        settings.add_startup("custom.desktop", custom).unwrap();
        assert!(settings.add_startup("custom.desktop", custom).is_err());
        settings.remove_startup("custom.desktop").unwrap();
        assert!(!user.join("autostart/custom.desktop").exists());
        assert!(
            settings
                .set_default_application("text/plain", "../bad.desktop")
                .is_err()
        );
        assert!(
            settings
                .set_default_application("text/plain\nInjected", "demo.desktop")
                .is_err()
        );
        assert!(fs::read_dir(&user).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hidden_handlers_are_read_like_the_catalog_reads_hidden() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-hidden-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user_data = root.join("user");
        let system_data = root.join("system");
        for dir in [&user_data, &system_data] {
            fs::create_dir_all(dir.join("applications")).unwrap();
        }
        let entry =
            "[Desktop Entry]\nType=Application\nName=Photo\nExec=/bin/true\nMimeType=image/png;\n";
        // The higher-priority copy is hidden with a spelling the application catalog accepts, so
        // it masks the lower copy and is never offered as an installed handler.
        fs::write(
            user_data.join("applications/photos.desktop"),
            format!("{entry}Hidden=TRUE\n"),
        )
        .unwrap();
        fs::write(system_data.join("applications/photos.desktop"), entry).unwrap();
        fs::write(
            user_data.join("applications/viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec=/bin/true\nMimeType=image/jpeg;\nHidden=yes\n",
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![root.join("config")],
            data_dirs: vec![user_data, system_data],
            desktops: vec![],
        };
        assert_eq!(settings.installed_handlers("image/png").unwrap(), []);
        assert_eq!(settings.installed_handlers("image/jpeg").unwrap(), []);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn autostart_honors_only_show_in_and_not_show_in_for_flamewm() {
        let base = "[Desktop Entry]\nName=Example\nExec=example\n";
        assert!(autostart_enabled(base));
        assert!(autostart_enabled(&format!(
            "{base}OnlyShowIn=GNOME;FlameWM;\n"
        )));
        assert!(!autostart_enabled(&format!(
            "{base}OnlyShowIn=GNOME;KDE;\n"
        )));
        assert!(!autostart_enabled(&format!(
            "{base}NotShowIn=flamewm;FlameWM;\n"
        )));
        assert!(autostart_enabled(&format!("{base}NotShowIn=GNOME;KDE;\n")));
        assert!(autostart_enabled(&format!("{base}OnlyShowIn=;\n")));
    }

    #[test]
    fn autostart_flags_match_the_launcher_without_regard_to_case() {
        let base = "[Desktop Entry]\nName=Example\nExec=example\n";
        // The session launcher compares both flags with `eq_ignore_ascii_case`, so a capitalised
        // flag it obeys must also read as set here instead of leaving the row shown as enabled.
        assert!(!autostart_enabled(&format!("{base}Hidden=True\n")));
        assert!(!autostart_enabled(&format!(
            "{base}X-GNOME-Autostart-enabled=FALSE\n"
        )));
        assert!(autostart_enabled(&format!(
            "{base}Hidden=false\nX-GNOME-Autostart-enabled=True\n"
        )));
    }

    #[test]
    fn startup_toggle_changes_only_flamewm_show_in_lists() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-toggle-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("home/.config");
        let system = root.join("etc/xdg");
        fs::create_dir_all(user.join("autostart")).unwrap();
        fs::create_dir_all(system.join("autostart")).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n";
        fs::write(system.join("autostart/demo.desktop"), entry).unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![user.clone(), system.clone()],
            data_dirs: vec![],
            desktops: vec!["test".into()],
        };
        let user_copy = user.join("autostart/demo.desktop");

        // Disabled in Plasma: Hidden=true and a KDE-only list. A FlameWM toggle must leave Hidden alone.
        fs::write(&user_copy, format!("{entry}Hidden=true\nOnlyShowIn=KDE;\n")).unwrap();
        settings.set_startup_enabled("demo.desktop", true).unwrap();
        let text = fs::read_to_string(&user_copy).unwrap();
        assert!(text.contains("Hidden=true"));
        assert!(text.contains("OnlyShowIn=KDE;FlameWM;"));
        assert!(!text.contains("X-GNOME-Autostart-enabled"));
        settings.set_startup_enabled("demo.desktop", false).unwrap();
        let text = fs::read_to_string(&user_copy).unwrap();
        assert!(text.contains("Hidden=true"));
        assert!(text.contains("NotShowIn=FlameWM;"));

        // Plain system entry: a FlameWM disable writes NotShowIn only, and enable clears it.
        fs::remove_file(&user_copy).unwrap();
        settings.set_startup_enabled("demo.desktop", false).unwrap();
        let text = fs::read_to_string(&user_copy).unwrap();
        assert!(!text.contains("Hidden="));
        assert!(text.contains("NotShowIn=FlameWM;"));
        assert!(!settings.startup_entries().unwrap()[0].enabled);
        settings.set_startup_enabled("demo.desktop", true).unwrap();
        assert!(settings.startup_entries().unwrap()[0].enabled);
        assert_eq!(
            fs::read_to_string(system.join("autostart/demo.desktop")).unwrap(),
            entry
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn toggle_after_remove_does_not_recreate_the_user_copy() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-remove-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("home/.config");
        fs::create_dir_all(user.join("autostart")).unwrap();
        let user_copy = user.join("autostart/demo.desktop");
        fs::write(
            &user_copy,
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![user.clone()],
            data_dirs: vec![],
            desktops: vec!["test".into()],
        };
        settings.remove_startup("demo.desktop").unwrap();
        // A toggle whose listing predates the remove must not write the removed copy back.
        let err = settings
            .set_startup_enabled("demo.desktop", false)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!user_copy.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_entries_skip_unreadable_files_and_keep_the_rest() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("flamewm-autostart-{}-{unique}", std::process::id()));
        let autostart = root.join("autostart");
        fs::create_dir_all(&autostart).unwrap();
        fs::write(
            autostart.join("good.desktop"),
            "[Desktop Entry]\nExec=good\n",
        )
        .unwrap();
        fs::write(autostart.join("binary.desktop"), [0xff, 0xfe, 0x00]).unwrap();
        fs::create_dir(autostart.join("dir.desktop")).unwrap();
        std::os::unix::fs::symlink(
            autostart.join("missing-target"),
            autostart.join("dangling.desktop"),
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![root.clone()],
            data_dirs: Vec::new(),
            desktops: Vec::new(),
        };
        let ids: Vec<String> = settings
            .startup_entries()
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, vec!["good.desktop".to_owned()]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unreadable_user_entry_masks_the_system_entry_like_the_session_launcher() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "flamewm-autostart-mask-{}-{unique}",
            std::process::id()
        ));
        let user = root.join("user");
        let system = root.join("system");
        fs::create_dir_all(user.join("autostart")).unwrap();
        fs::create_dir_all(system.join("autostart")).unwrap();
        fs::write(user.join("autostart/shared.desktop"), [0xff, 0xfe, 0x00]).unwrap();
        fs::write(
            system.join("autostart/shared.desktop"),
            "[Desktop Entry]\nExec=shared\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            user.join("autostart/missing-target"),
            user.join("autostart/gone.desktop"),
        )
        .unwrap();
        fs::write(
            system.join("autostart/gone.desktop"),
            "[Desktop Entry]\nExec=gone\n",
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![user, system],
            data_dirs: Vec::new(),
            desktops: Vec::new(),
        };
        let ids: Vec<String> = settings
            .startup_entries()
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, vec!["gone.desktop".to_owned()]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn desktop_entry_edit_preserves_other_groups_and_flags() {
        let original = "# fixture\n[Desktop Entry]\nName=Example\nExec=example --flag\nHidden=true\nX-GNOME-Autostart-enabled=false\n[Desktop Action New]\nExec=example --new\n";
        assert!(!autostart_enabled(original));
        let edited = set_value(original, "Desktop Entry", "Hidden", "false").unwrap();
        assert!(!autostart_enabled(&edited));
        let edited = set_value(
            &edited,
            "Desktop Entry",
            "X-GNOME-Autostart-enabled",
            "true",
        )
        .unwrap();
        assert!(autostart_enabled(&edited));
        assert_eq!(
            value(&edited, "Desktop Entry", "Exec"),
            Some("example --flag")
        );
        assert!(edited.contains("[Desktop Action New]\nExec=example --new\n"));
        assert_eq!(
            set_value(&edited, "Desktop Entry", "Hidden", "false").unwrap(),
            edited
        );
    }

    #[test]
    fn mimeapps_edit_preserves_associations_and_other_defaults() {
        let original = "[Default Applications]\ntext/plain=old.desktop;\nx-scheme-handler/http=browser.desktop;\n[Added Associations]\ntext/plain=old.desktop;other.desktop;\n";
        let edited = set_value(
            original,
            "Default Applications",
            "text/plain",
            "new.desktop;",
        )
        .unwrap();
        assert_eq!(
            value(&edited, "Default Applications", "text/plain"),
            Some("new.desktop;")
        );
        assert_eq!(
            value(&edited, "Added Associations", "text/plain"),
            Some("old.desktop;other.desktop;")
        );
        assert_eq!(
            value(&edited, "Default Applications", "x-scheme-handler/http"),
            Some("browser.desktop;")
        );
        assert_eq!(
            set_value(
                &edited,
                "Default Applications",
                "text/plain",
                "new.desktop;"
            )
            .unwrap(),
            edited
        );
    }

    #[test]
    fn rejects_line_injection_and_creates_missing_group() {
        assert!(set_value("", "Desktop Entry", "Name", "ok\nExec=bad").is_err());
        assert_eq!(
            set_value(
                "# comment\n",
                "Default Applications",
                "text/plain",
                "a.desktop;"
            )
            .unwrap(),
            "# comment\n[Default Applications]\ntext/plain=a.desktop;\n"
        );
    }

    #[test]
    fn installed_handlers_are_sorted_within_each_root_and_keep_root_precedence() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-handlers-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("user");
        let user_apps = user.join("applications");
        let system = root.join("system");
        let system_apps = system.join("applications");
        fs::create_dir_all(&user_apps).unwrap();
        fs::create_dir_all(&system_apps).unwrap();
        let entry = |name: &str| {
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/true\nMimeType=text/plain;\n"
            )
        };
        // Create the entries out of order, and let a higher-priority root mask one ID.
        fs::write(system_apps.join("z.desktop"), entry("System Z")).unwrap();
        fs::write(system_apps.join("b.desktop"), entry("System B")).unwrap();
        fs::write(user_apps.join("y.desktop"), entry("User Y")).unwrap();
        fs::write(user_apps.join("a.desktop"), entry("User A")).unwrap();
        fs::write(user_apps.join("b.desktop"), entry("User B")).unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![root.join("config")],
            data_dirs: vec![user, system],
            desktops: Vec::new(),
        };
        let ids: Vec<_> = settings
            .installed_handlers("text/plain")
            .unwrap()
            .into_iter()
            .map(|handler| handler.id)
            .collect();
        assert_eq!(ids, ["a.desktop", "b.desktop", "y.desktop", "z.desktop"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stamp_is_stable_until_a_watched_path_changes() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-stamp-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("home/.config");
        let data = root.join("share");
        let settings = ApplicationSettings {
            config_dirs: vec![user.clone()],
            data_dirs: vec![data.clone()],
            desktops: Vec::new(),
        };
        let absent = settings.stamp();
        assert_eq!(
            settings.stamp(),
            absent,
            "an untouched tree keeps its stamp"
        );
        fs::create_dir_all(user.join("autostart")).unwrap();
        fs::create_dir_all(data.join("applications")).unwrap();
        fs::write(
            user.join("autostart/demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
        )
        .unwrap();
        let present = settings.stamp();
        assert_ne!(present, absent, "a new autostart entry must move the stamp");
        assert_eq!(
            settings.stamp(),
            present,
            "a settled tree keeps its stamp across reads"
        );
        settings.remove_startup("demo.desktop").unwrap();
        assert_ne!(
            settings.stamp(),
            present,
            "a removed autostart entry must move the stamp"
        );
    }

    #[test]
    fn reused_watch_stamps_like_a_fresh_walk() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-watch-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let settings = ApplicationSettings {
            config_dirs: vec![root.join("config")],
            data_dirs: vec![root.join("share")],
            desktops: vec!["flamewm".to_owned()],
        };
        let watch = settings.watch();
        assert_eq!(settings.stamp_with(&watch), settings.stamp());
        fs::create_dir_all(root.join("config/autostart")).unwrap();
        fs::create_dir_all(root.join("share/applications")).unwrap();
        assert_eq!(
            settings.stamp_with(&watch),
            settings.stamp(),
            "a cached watch list must observe the same paths as a fresh one"
        );
        assert_ne!(
            settings.stamp_with(&watch),
            XdgStamp::default(),
            "the watch list must cover the created directories"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn same_size_atomic_rewrite_moves_the_stamp_within_one_timestamp_tick() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-atomic-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("config");
        fs::create_dir_all(&user).unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![user.clone()],
            data_dirs: vec![root.join("share")],
            desktops: Vec::new(),
        };
        // Both texts have the same length. The modification time is pinned to one value, so only
        // the inode can tell the two files apart.
        let tick = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mimeapps = user.join("mimeapps.list");
        fs::write(&mimeapps, "[Default Applications]\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&mimeapps)
            .unwrap()
            .set_modified(tick)
            .unwrap();
        let before = settings.stamp();
        // Rewritten the way the atomic writer does it: a sibling temp renamed over the path.
        let temp = user.join("mimeapps.list.next");
        fs::write(&temp, "[Default Associations]\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&temp)
            .unwrap()
            .set_modified(tick)
            .unwrap();
        fs::rename(&temp, &mimeapps).unwrap();
        assert_ne!(
            settings.stamp(),
            before,
            "a same-size atomic rewrite must move the stamp"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn held_config_lock_gives_up_instead_of_blocking_forever() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-lock-wait-{}-{}",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("mimeapps.list");
        let held = acquire_exclusive(open_lock_file(&target).unwrap(), Duration::ZERO).unwrap();
        let started = Instant::now();
        // A second open file description contends with the first even inside one process.
        let error = acquire_exclusive(open_lock_file(&target).unwrap(), Duration::from_millis(30))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a held lock must not block the caller for long"
        );
        drop(held);
        acquire_exclusive(open_lock_file(&target).unwrap(), Duration::ZERO)
            .expect("the lock is free once released");
        fs::remove_dir_all(&dir).unwrap();
    }
}
