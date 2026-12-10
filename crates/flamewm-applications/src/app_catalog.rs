use super::*;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WindowApplicationIdentity {
    pub wm_instance: String,
    pub wm_class: String,
    pub executable_basename: String,
}

impl WindowApplicationIdentity {
    #[must_use]
    pub fn new(
        wm_instance: impl Into<String>,
        wm_class: impl Into<String>,
        executable_basename: impl Into<String>,
    ) -> Self {
        Self {
            wm_instance: wm_instance.into(),
            wm_class: wm_class.into(),
            executable_basename: executable_basename.into(),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplicationCatalog {
    pub(super) applications: Vec<DesktopEntry>,
    pub(super) by_wm_class: std::collections::BTreeMap<String, usize>,
    pub(super) by_stem: std::collections::BTreeMap<String, usize>,
    pub(super) by_exec: std::collections::BTreeMap<String, usize>,
    /// Lowercased search haystacks, one row per entry, built once in `rebuild_indexes`.
    /// `search` runs on every Start keystroke; rebuilding these per query cost a fresh
    /// `String` per field of every entry each time.
    pub(super) search_fields: Vec<Vec<String>>,
}

impl ApplicationCatalog {
    /// Dock, drag, finder and control-service callers ask for this on every event.
    /// Reuse the parsed snapshot until an application dir or desktop file changes.
    pub fn discover() -> FlameResult<std::sync::Arc<Self>> {
        Self::from_cached_dirs(&xdg_application_dirs(), false)
    }

    /// MIME choosers must also see `NoDisplay` and other-desktop handlers.
    /// This does not expose those entries in Start or the application menu.
    /// Handlers have their own cache so a menu discovery cannot hide their entries.
    pub fn discover_file_handlers() -> FlameResult<std::sync::Arc<Self>> {
        Self::from_cached_dirs(&xdg_application_dirs(), true)
    }

    /// Cached discovery over `dirs`. Stamps are taken before parsing: a change during the
    /// parse forces another refresh on the next call, just like the shared catalog.
    fn from_cached_dirs(dirs: &[PathBuf], handlers: bool) -> FlameResult<std::sync::Arc<Self>> {
        let cache = discovery_cache(handlers);
        let snapshot = cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(cached) = snapshot {
            // A hit clones only the catalog Arc, never a DesktopEntry or the recorded PathBufs.
            if let Some(catalog) = cached.reuse_if_unchanged(dirs) {
                return Ok(catalog);
            }
        }
        note_discovery_read();
        // The refresh walk and parse stay outside the lock: a change would otherwise
        // serialize every caller behind the first directory sweep on the UI thread.
        // Taken before the walk so a change during the parse forces a refresh next call.
        let validated = std::time::Instant::now();
        let stamps = discovery_stamps(dirs);
        let catalog = std::sync::Arc::new(Self::from_dirs_with_visibility(dirs, handlers)?);
        *cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(std::sync::Arc::new(CachedDiscovery {
                stamps,
                catalog: std::sync::Arc::clone(&catalog),
                validated: std::sync::Mutex::new(Some(validated)),
            }));
        Ok(catalog)
    }

    pub fn from_dirs(dirs: &[PathBuf]) -> FlameResult<Self> {
        Self::from_dirs_with_visibility(dirs, false)
    }

    pub(super) fn from_dirs_with_visibility(dirs: &[PathBuf], handlers: bool) -> FlameResult<Self> {
        let mut entries = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            collect_desktop_files(dir, &mut files)?;
            files.sort();
            for path in files {
                let id = desktop_id(dir, &path);
                if !seen.insert(id.clone()) {
                    continue;
                }
                // One unreadable or malformed launcher must not abort discovery.
                match parse_desktop_entry(&path, id, handlers) {
                    Ok(Some(entry)) => entries.push(entry),
                    Ok(None) => {}
                    Err(error) => eprintln!("skip desktop entry {}: {error}", path.display()),
                }
            }
        }
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        let mut catalog = Self {
            applications: entries,
            ..Self::default()
        };
        catalog.rebuild_indexes();
        Ok(catalog)
    }

    pub(super) fn rebuild_indexes(&mut self) {
        self.by_wm_class.clear();
        self.by_stem.clear();
        self.by_exec.clear();
        self.search_fields = self
            .applications
            .iter()
            .map(|entry| {
                let app = &entry.application;
                let mut fields = Vec::with_capacity(4 + app.keywords.len() + app.categories.len());
                fields.push(app.id.as_str().to_lowercase());
                fields.push(app.name.to_lowercase());
                fields.push(app.generic_name.to_lowercase());
                fields.push(app.comment.to_lowercase());
                fields.extend(app.keywords.iter().map(|value| value.to_lowercase()));
                fields.extend(app.categories.iter().map(|value| value.to_lowercase()));
                fields
            })
            .collect();
        for (index, entry) in self.applications.iter().enumerate() {
            let wm_class = entry.application.startup_wm_class.trim();
            if !wm_class.is_empty() {
                self.by_wm_class
                    .entry(wm_class.to_ascii_lowercase())
                    .or_insert(index);
            }
            for stem in id_stems(&entry.id) {
                self.by_stem
                    .entry(stem.to_ascii_lowercase())
                    .or_insert(index);
            }
            if let Some(base) = entry
                .application
                .argv
                .first()
                .and_then(|program| exec_basename(program))
            {
                self.by_exec
                    .entry(base.to_ascii_lowercase())
                    .or_insert(index);
            }
        }
    }

    #[must_use]
    pub fn all(&self) -> Vec<DesktopApplication> {
        self.applications
            .iter()
            .map(|entry| entry.application.clone())
            .collect()
    }

    #[must_use]
    pub fn entries(&self) -> &[DesktopEntry] {
        &self.applications
    }

    pub fn find(&self, id: &DesktopAppId) -> FlameResult<&DesktopEntry> {
        // Ids are unique (`seen` in from_dirs), so a linear scan over the
        // sorted entries matches the old by_id map without keeping a String per entry.
        self.applications
            .iter()
            .find(|entry| entry.id.as_str() == id.as_str())
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "application id not found"))
    }

    #[must_use]
    pub fn find_by_window_identity(
        &self,
        identity: &WindowApplicationIdentity,
    ) -> Option<&DesktopEntry> {
        let candidates = [
            identity.wm_instance.as_str(),
            identity.wm_class.as_str(),
            identity.executable_basename.as_str(),
        ]
        .map(|value| (!value.trim().is_empty()).then(|| value.to_ascii_lowercase()));
        // Priorities: StartupWMClass, then desktop-file id stem (e.g. "firefox" from
        // "org.mozilla.firefox.desktop"), then Exec basename; all exact, case-insensitive.
        for index_map in [&self.by_wm_class, &self.by_stem, &self.by_exec] {
            for needle in candidates.iter().flatten() {
                if let Some(index) = index_map.get(needle) {
                    return self.applications.get(*index);
                }
            }
        }
        None
    }

    #[must_use]
    pub fn search(&self, query: &str) -> Vec<DesktopApplication> {
        let needle = query.trim().to_lowercase();
        // Same fields as before (id, name, generic name, comment, keywords, categories), but the
        // lowercased copies come from `search_fields`, so a query allocates only its result.
        self.applications
            .iter()
            .zip(self.search_fields.iter())
            .filter(|(_, fields)| {
                needle.is_empty() || fields.iter().any(|field| field.contains(&needle))
            })
            .map(|(entry, _)| entry.application.clone())
            .collect()
    }

    pub fn launch(&self, id: &DesktopAppId, options: &ApplicationLaunchOptions) -> FlameResult<()> {
        let entry = self.find(id)?;
        let argv = entry.argv(options)?;
        launch_argv_for_app(&argv, &entry.application, entry.startup_notify)
    }
}

/// Metadata behind one recorded path. Length catches an in-place edit that preserves mtime;
/// `own` uses `symlink_metadata` so a symlink target swap changes the stamp, and `target`
/// tracks the file a symlink resolves to.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PathStamp {
    own: Option<FileStamp>,
    target: Option<FileStamp>,
    link: Option<PathBuf>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<std::time::SystemTime>,
    len: u64,
}

/// State that produced a discovery snapshot. Directory stamps catch added, removed and
/// renamed launchers; file stamps catch edits to an existing launcher in place. Roots
/// detect an XDG environment change between calls.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DiscoveryStamps {
    roots: Vec<PathBuf>,
    dirs: Vec<(PathBuf, PathStamp)>,
    files: Vec<(PathBuf, PathStamp)>,
}

/// How long a cache hit may skip re-statting existing `.desktop` files. Directory stamps are
/// still checked on every hit, so added, removed or renamed launchers appear at once; an
/// in-place edit of an existing launcher is picked up within this window.
const FILE_REVALIDATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Debug)]
struct CachedDiscovery {
    stamps: DiscoveryStamps,
    catalog: std::sync::Arc<ApplicationCatalog>,
    /// Monotonic instant of the last file-stamp check; `None` forces the next hit to re-stat.
    validated: std::sync::Mutex<Option<std::time::Instant>>,
}

impl CachedDiscovery {
    /// The cached catalog when `dirs` still match the snapshot, else `None`. Directory stamps
    /// are checked on every call; file stamps only when the window has lapsed.
    fn reuse_if_unchanged(&self, dirs: &[PathBuf]) -> Option<std::sync::Arc<ApplicationCatalog>> {
        if self.stamps.roots.as_slice() != dirs || !stamps_entries_unchanged(&self.stamps.dirs) {
            return None;
        }
        let checked = std::time::Instant::now();
        let fresh = self
            .validated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|at| checked.duration_since(at) < FILE_REVALIDATE_WINDOW);
        if !fresh {
            // Files are stat'd outside the lock; only the timestamp update is locked.
            if !stamps_entries_unchanged(&self.stamps.files) {
                return None;
            }
            *self
                .validated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(checked);
        }
        Some(std::sync::Arc::clone(&self.catalog))
    }
}

fn path_stamp(path: &Path) -> PathStamp {
    let Ok(own) = std::fs::symlink_metadata(path) else {
        return PathStamp::default();
    };
    let own_stamp = FileStamp {
        modified: own.modified().ok(),
        len: own.len(),
    };
    let is_symlink = own.file_type().is_symlink();
    let target = if is_symlink {
        std::fs::metadata(path).ok().map(|meta| FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    } else {
        None
    };
    let link = is_symlink
        .then(|| std::fs::read_link(path))
        .and_then(|result| result.ok());
    PathStamp {
        own: Some(own_stamp),
        target,
        link,
    }
}

/// Walks the same tree as `collect_desktop_files`, but records mtimes instead of parsing.
/// This runs only on a refresh; a hit uses `stamps_unchanged` and never calls `read_dir`.
fn discovery_stamps(dirs: &[PathBuf]) -> DiscoveryStamps {
    fn visit(dir: &Path, stamps: &mut DiscoveryStamps) {
        stamps.dirs.push((dir.to_path_buf(), path_stamp(dir)));
        let Ok(items) = std::fs::read_dir(dir) else {
            return;
        };
        for item in items.flatten() {
            let path = item.path();
            let is_dir = match item.file_type() {
                Ok(kind) if !kind.is_symlink() => kind.is_dir(),
                _ => path.is_dir(),
            };
            if is_dir {
                visit(&path, stamps);
            } else if path.extension().and_then(|v| v.to_str()) == Some("desktop") {
                let stamp = path_stamp(&path);
                stamps.files.push((path, stamp));
            }
        }
    }

    let mut stamps = DiscoveryStamps {
        roots: dirs.to_vec(),
        ..DiscoveryStamps::default()
    };
    for dir in dirs {
        visit(dir, &mut stamps);
    }
    stamps
}

/// Re-stats the paths behind a cached snapshot and compares in place. A new launcher changes
/// its parent directory's mtime, so no walk and no PathBuf clone is needed on a hit.
fn stamps_unchanged(dirs: &[PathBuf], cached: &DiscoveryStamps) -> bool {
    cached.roots.as_slice() == dirs
        && stamps_entries_unchanged(&cached.dirs)
        && stamps_entries_unchanged(&cached.files)
}

fn stamps_entries_unchanged(entries: &[(PathBuf, PathStamp)]) -> bool {
    entries
        .iter()
        .all(|(path, stamp)| path_stamp(path).eq(stamp))
}

fn discovery_cache(
    handlers: bool,
) -> &'static std::sync::RwLock<Option<std::sync::Arc<CachedDiscovery>>> {
    static NORMAL: std::sync::OnceLock<std::sync::RwLock<Option<std::sync::Arc<CachedDiscovery>>>> =
        std::sync::OnceLock::new();
    static HANDLERS: std::sync::OnceLock<
        std::sync::RwLock<Option<std::sync::Arc<CachedDiscovery>>>,
    > = std::sync::OnceLock::new();
    if handlers {
        HANDLERS.get_or_init(|| std::sync::RwLock::new(None))
    } else {
        NORMAL.get_or_init(|| std::sync::RwLock::new(None))
    }
}

#[cfg(test)]
static DISCOVERY_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn note_discovery_read() {
    DISCOVERY_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(test))]
fn note_discovery_read() {}

#[cfg(test)]
fn reset_discovery_caches() {
    for handlers in [false, true] {
        *discovery_cache(handlers)
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
    DISCOVERY_READS.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// Forces the next hit on each cache to re-stat files, as if the window had lapsed.
#[cfg(test)]
fn expire_file_windows() {
    for handlers in [false, true] {
        let snapshot = discovery_cache(handlers)
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(cached) = snapshot {
            *cached
                .validated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }
}

#[must_use]
pub fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = flamewm_api::paths::XdgDirs::from_env()
        .data_dir()
        .map(PathBuf::from);
    if let Some(path) = &data_home {
        dirs.push(path.join("applications"));
    }
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    for path in data_dirs.split(':').filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path).join("applications");
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    // Sessions often set XDG_DATA_DIRS without the Flatpak export roots; add them so
    // sandboxed apps' desktop entries are still catalogued.
    for path in flatpak_export_application_dirs(data_home.as_deref()) {
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

/// System Flatpak installation export root (`/var/lib/flatpak/exports/share`).
pub const FLATPAK_SYSTEM_EXPORTS: &str = "/var/lib/flatpak/exports/share";

/// `applications` directories where Flatpak exports desktop files: the system installation
/// and, when a user data home is known, `<data home>/flatpak/exports/share/applications`.
/// Desktop files are named `<app-id>.desktop`, so the same app id never collides across roots.
#[must_use]
pub fn flatpak_export_application_dirs(user_data_home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from(FLATPAK_SYSTEM_EXPORTS)];
    if let Some(data_home) = user_data_home {
        roots.push(data_home.join("flatpak/exports/share"));
    }
    roots
        .into_iter()
        .map(|root| root.join("applications"))
        .collect()
}

#[cfg(test)]
mod flatpak_export_tests {
    use super::*;

    #[test]
    fn flatpak_exports_include_system_and_user_roots() {
        let dirs = flatpak_export_application_dirs(Some(Path::new("/home/u/.local/share")));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/var/lib/flatpak/exports/share/applications"),
                PathBuf::from("/home/u/.local/share/flatpak/exports/share/applications"),
            ]
        );
    }

    #[test]
    fn flatpak_exports_without_home_keep_only_system_root() {
        let dirs = flatpak_export_application_dirs(None);
        assert_eq!(
            dirs,
            vec![PathBuf::from("/var/lib/flatpak/exports/share/applications")]
        );
    }
}

/// Entries that differ between two catalog snapshots, keyed by desktop id.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CatalogDelta {
    pub added: Vec<DesktopAppId>,
    pub removed: Vec<DesktopAppId>,
    pub changed: Vec<DesktopAppId>,
}

impl CatalogDelta {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

impl ApplicationCatalog {
    /// Entries of `next` compared against `self` by desktop id and full entry value.
    #[must_use]
    pub fn delta_to(&self, next: &Self) -> CatalogDelta {
        let before: BTreeMap<&str, &DesktopEntry> = self
            .applications
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        let after: BTreeMap<&str, &DesktopEntry> = next
            .applications
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        let mut delta = CatalogDelta::default();
        for (id, entry) in &after {
            match before.get(id) {
                None => delta.added.push(entry.id.clone()),
                Some(old) if old != entry => delta.changed.push(entry.id.clone()),
                Some(_) => {}
            }
        }
        for (id, entry) in &before {
            if !after.contains_key(id) {
                delta.removed.push(entry.id.clone());
            }
        }
        delta
    }
}

/// Application catalog that can be re-read at runtime; readers take cheap `Arc` snapshots.
#[derive(Debug)]
pub struct SharedApplicationCatalog {
    pub(super) current: std::sync::RwLock<std::sync::Arc<ApplicationCatalog>>,
    /// Recursive stamps taken before the last read; `None` until one is recorded.
    /// Same authority as the `discover()` cache so nested installs are visible to all readers.
    pub(super) stamps: std::sync::Mutex<Option<std::sync::Arc<DiscoveryStamps>>>,
}

impl SharedApplicationCatalog {
    #[must_use]
    pub fn new(catalog: ApplicationCatalog) -> Self {
        Self {
            current: std::sync::RwLock::new(std::sync::Arc::new(catalog)),
            stamps: std::sync::Mutex::new(None),
        }
    }

    #[must_use]
    pub fn current(&self) -> std::sync::Arc<ApplicationCatalog> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Re-reads `dirs`, swaps the snapshot in, and reports what changed.
    pub fn rescan_from_dirs(&self, dirs: &[PathBuf]) -> FlameResult<CatalogDelta> {
        // Stamps are taken before the read: a change during the read forces the next refresh.
        let stamps = discovery_stamps(dirs);
        let next = ApplicationCatalog::from_dirs(dirs)?;
        let mut guard = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let delta = guard.delta_to(&next);
        *guard = std::sync::Arc::new(next);
        *self
            .stamps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::sync::Arc::new(stamps));
        Ok(delta)
    }

    /// Rescans only when a recorded application dir, desktop file or symlink changed since the
    /// last read, including nested dirs. Unchanged inputs return an empty delta without
    /// reading any `.desktop` file.
    pub fn refresh_if_dirs_changed(&self, dirs: &[PathBuf]) -> FlameResult<CatalogDelta> {
        let seen = self
            .stamps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if seen
            .as_deref()
            .is_some_and(|stamps| stamps_unchanged(dirs, stamps))
        {
            return Ok(CatalogDelta::default());
        }
        self.rescan_from_dirs(dirs)
    }
}

/// XDG application directories, read once per process. The session environment fixes them, so
/// re-parsing it for every launcher open and every launch lookup only allocates.
#[must_use]
pub fn cached_application_dirs() -> &'static [PathBuf] {
    static DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    DIRS.get_or_init(xdg_application_dirs)
}

fn shared_catalog_cell() -> &'static std::sync::OnceLock<SharedApplicationCatalog> {
    static SHARED: std::sync::OnceLock<SharedApplicationCatalog> = std::sync::OnceLock::new();
    &SHARED
}

/// Process-wide catalog shared by launch paths; refreshed by the mtime-gated paths below.
/// Initializing it parses every `.desktop` file, so first use should come from
/// [`warm_application_catalog_in_background`] rather than a UI thread.
#[must_use]
pub fn shared_application_catalog() -> &'static SharedApplicationCatalog {
    shared_catalog_cell().get_or_init(|| {
        let dirs = cached_application_dirs();
        let stamps = discovery_stamps(dirs);
        let shared =
            SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap_or_default());
        *shared
            .stamps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::sync::Arc::new(stamps));
        shared
    })
}

/// The shared catalog once its background warm-up finished; `None` while discovery is still in
/// flight. Callers on the UI thread use this instead of blocking on [`shared_application_catalog`].
#[must_use]
pub fn ready_shared_application_catalog() -> Option<&'static SharedApplicationCatalog> {
    shared_catalog_cell().get()
}

/// Parses the XDG application directories on one worker thread, so the first Start or launcher
/// open never pays discovery on the UI thread. A failed spawn leaves the lazy init path intact.
pub fn warm_application_catalog_in_background() {
    static SPAWNED: std::sync::Once = std::sync::Once::new();
    SPAWNED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("app-catalog-warm".to_owned())
            .spawn(|| {
                // Completes the OnceLock init (parse + stamps) before any UI-thread reader asks.
                let _ = shared_application_catalog().current();
            });
        if let Err(error) = spawned {
            eprintln!("flamewm-applications: catalog warm-up not spawned: {error}");
        }
    });
}

/// Gated rescan for launch-time consumers: a no-op unless an XDG application dir changed.
pub fn refresh_installed_applications_if_changed() -> FlameResult<CatalogDelta> {
    shared_application_catalog().refresh_if_dirs_changed(cached_application_dirs())
}

/// Resolves `app` in `shared`; on a miss, runs the mtime-gated refresh over `dirs` and retries once.
/// A refresh that finds nothing new costs stat calls only, so a genuinely absent id still fails.
pub fn resolve_with_refresh<T>(
    shared: &SharedApplicationCatalog,
    dirs: &[PathBuf],
    app: &DesktopAppId,
    resolve: impl FnOnce(&DesktopEntry) -> FlameResult<T>,
) -> FlameResult<T> {
    let current = shared.current();
    if let Ok(entry) = current.find(app) {
        return resolve(entry);
    }
    // Refresh failure keeps the snapshot; the retry below reports the miss.
    let _ = shared.refresh_if_dirs_changed(dirs);
    let refreshed = shared.current();
    resolve(refreshed.find(app)?)
}

/// Same launch-time lookup with explicit inputs, so tests can exercise the public path
/// against a temporary XDG tree instead of the process-wide environment.
fn with_application_entry_in<T>(
    shared: &SharedApplicationCatalog,
    dirs: &[PathBuf],
    app: &DesktopAppId,
    resolve: impl FnOnce(&DesktopEntry) -> FlameResult<T>,
) -> FlameResult<T> {
    resolve_with_refresh(shared, dirs, app, resolve)
}

/// Launch-time lookup for WM launch paths: shared catalog, refresh-and-retry once on miss.
pub fn with_application_entry<T>(
    app: &DesktopAppId,
    resolve: impl FnOnce(&DesktopEntry) -> FlameResult<T>,
) -> FlameResult<T> {
    with_application_entry_in(
        shared_application_catalog(),
        cached_application_dirs(),
        app,
        resolve,
    )
}

/// Launches `app` through the shared catalog with the same refresh-on-miss rule.
pub fn launch_application_resolved(
    app: &DesktopAppId,
    options: &ApplicationLaunchOptions,
) -> FlameResult<()> {
    with_application_entry(app, |entry| {
        let argv = entry.argv(options)?;
        launch_argv_for_app(&argv, &entry.application, entry.startup_notify)
    })
}

#[cfg(test)]
mod discovery_cache_tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("flamewm-discovery-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    fn desktop_entry_bytes(name: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec=run-{name}\n")
    }

    fn write_entry(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join("sample.desktop");
        std::fs::write(
            &path,
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=sample %F\n"),
        )
        .expect("write");
        path
    }

    fn names(catalog: &ApplicationCatalog) -> Vec<String> {
        catalog
            .entries()
            .iter()
            .map(|entry| entry.application.name.clone())
            .collect()
    }

    fn reads() -> usize {
        DISCOVERY_READS.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn cached_discovery_reuses_snapshot_on_unchanged_dirs() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        write_entry(&root, "First");
        let dirs = vec![root.clone()];
        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 1);
        assert_eq!(names(&first), ["First"]);
        let second = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 1, "unchanged dirs must not re-parse desktop files");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "unchanged stamps must return the cached Arc, not a deep clone"
        );
        assert_eq!(names(&second), names(&first));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn cached_discovery_hit_reuses_arc_and_changed_stamp_refreshes() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let path = write_entry(&root, "First");
        let dirs = vec![root.clone()];
        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        let hit = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(
            std::sync::Arc::ptr_eq(&first, &hit),
            "a stamp hit must clone only the Arc"
        );
        assert_eq!(reads(), 1);
        write_entry(&root, "Second");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("bump mtime");
        // An in-place edit is seen once the file-revalidation window has lapsed.
        expire_file_windows();
        let refreshed = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(
            !std::sync::Arc::ptr_eq(&first, &refreshed),
            "a changed stamp must install a new Arc"
        );
        assert_eq!(reads(), 2, "changed stamp must force exactly one re-parse");
        assert_eq!(names(&refreshed), ["Second"]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn cached_discovery_invalidates_on_file_mtime_change() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let path = write_entry(&root, "First");
        let original_mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .expect("mtime");
        let dirs = vec![root.clone()];
        assert_eq!(
            names(&ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover")),
            ["First"]
        );
        // Same-length name keeps the recorded (modified,len) stamp identical while the mtime
        // is pinned back; a length change is covered by the dedicated test below.
        write_entry(&root, "Other");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open desktop file");
        file.set_modified(original_mtime).expect("pin old mtime");
        let pinned = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 1, "unchanged stamps reuse the cached catalog");
        assert_eq!(names(&pinned), ["First"]);
        file.set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("new mtime");
        expire_file_windows();
        let refreshed = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "a changed file mtime must force one re-parse");
        assert_eq!(names(&refreshed), ["Other"]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn hit_skips_file_stats_inside_window_but_dir_change_is_immediate() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let path = write_entry(&root, "First");
        let dirs = vec![root.clone()];
        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 1);

        // In-place edit of an existing launcher, same length, mtime bumped: the hit path
        // inside the window does not re-stat files, so the old snapshot is served.
        write_entry(&root, "Other");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("bump mtime");
        let within = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(std::sync::Arc::ptr_eq(&first, &within));
        assert_eq!(reads(), 1, "file edit inside the window is deferred");

        // Once the window lapses the file stamps are re-read and the edit is installed.
        expire_file_windows();
        let after_window = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "lapsed window re-stats files and re-parses");
        assert_eq!(names(&after_window), ["Other"]);
        let settled = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(std::sync::Arc::ptr_eq(&after_window, &settled));
        assert_eq!(reads(), 2);

        // A new launcher changes the directory mtime, which is checked on every hit, so it is
        // seen without waiting for the window.
        std::fs::write(
            root.join("second.desktop"),
            "[Desktop Entry]\nType=Application\nName=Added\nExec=added\n",
        )
        .expect("write added");
        std::fs::File::open(&root)
            .expect("open dir")
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("bump dir mtime");
        let added = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(
            reads(),
            3,
            "directory change forces a refresh inside the window"
        );
        assert_eq!(names(&added), ["Other", "Added"]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn handler_cache_keeps_nodisplay_entries_out_of_start_menu() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        write_entry(&root, "Visible");
        std::fs::write(
            root.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true\nExec=hidden\n",
        )
        .expect("write hidden");
        let dirs = vec![root.clone()];
        let menu = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("menu");
        let handlers = ApplicationCatalog::from_cached_dirs(&dirs, true).expect("handlers");
        assert_eq!(reads(), 2, "menu and handlers parse independently");
        assert_eq!(names(&menu), ["Visible"]);
        assert!(names(&handlers).contains(&"Hidden".to_owned()));
        let menu_again = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("menu");
        let handlers_again = ApplicationCatalog::from_cached_dirs(&dirs, true).expect("handlers");
        assert!(std::sync::Arc::ptr_eq(&menu, &menu_again));
        assert!(std::sync::Arc::ptr_eq(&handlers, &handlers_again));
        assert!(!std::sync::Arc::ptr_eq(&menu_again, &handlers_again));
        assert_eq!(reads(), 2, "both caches are reused");
        assert_eq!(names(&menu_again), ["Visible"]);
        assert!(names(&handlers_again).contains(&"Hidden".to_owned()));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn cached_discovery_notices_length_change_with_pinned_mtime() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let path = write_entry(&root, "First");
        let mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .expect("mtime");
        let dirs = vec![root.clone()];
        assert_eq!(
            names(&ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover")),
            ["First"]
        );
        write_entry(&root, "Longer");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(mtime)
            .expect("pin old mtime");
        expire_file_windows();
        let refreshed = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "same mtime but different length must refresh");
        assert_eq!(names(&refreshed), ["Longer"]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn cached_discovery_notices_nested_dir_and_temp_rename() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(nested.join("one.desktop"), desktop_entry_bytes("One")).expect("write one");
        let dirs = vec![root.clone()];
        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(first.find(&DesktopAppId::new("nested-one.desktop")).is_ok());

        let later = root.join("later");
        std::fs::create_dir_all(&later).expect("new nested dir");
        std::fs::write(later.join("new.desktop"), desktop_entry_bytes("New")).expect("write new");
        let with_new_dir = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "new nested dir changes its parent stamp");
        assert!(
            with_new_dir
                .find(&DesktopAppId::new("later-new.desktop"))
                .is_ok()
        );

        std::fs::rename(nested.join("one.desktop"), nested.join("renamed.desktop"))
            .expect("temp rename");
        let renamed = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 3, "rename changes the recorded directory stamp");
        assert!(
            renamed
                .find(&DesktopAppId::new("nested-renamed.desktop"))
                .is_ok()
        );
        assert!(
            renamed
                .find(&DesktopAppId::new("nested-one.desktop"))
                .is_err()
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn cached_discovery_notices_symlink_target_swap() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        std::fs::write(root.join("one.desktop"), desktop_entry_bytes("One")).expect("one");
        std::fs::write(root.join("two.desktop"), desktop_entry_bytes("Two")).expect("two");
        let link = root.join("link.desktop");
        std::os::unix::fs::symlink("one.desktop", &link).expect("symlink one");
        let dirs = vec![root.clone()];
        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(
            first
                .find(&DesktopAppId::new("link.desktop"))
                .expect("link entry")
                .application
                .name,
            "One"
        );

        std::fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink("two.desktop", &link).expect("symlink two");
        let swapped = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "symlink own stamp must force a refresh");
        assert_eq!(
            swapped
                .find(&DesktopAppId::new("link.desktop"))
                .expect("link entry")
                .application
                .name,
            "Two"
        );
        // The original target file is still a real launcher, so "One" stays listed.
        assert!(names(&swapped).contains(&"One".to_owned()));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn nested_install_visible_through_with_application_entry() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = temp_dir();
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(
            nested.join("existing.desktop"),
            desktop_entry_bytes("Existing"),
        )
        .expect("write existing");
        let dirs = vec![root.clone()];
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(&dirs).unwrap());
        shared.rescan_from_dirs(&dirs).expect("initial rescan");
        let id = DesktopAppId::new("nested-fresh.desktop");
        let before = with_application_entry_in(&shared, &dirs, &id, |entry| {
            Ok(entry.application.name.clone())
        });
        assert!(before.is_err(), "nested entry is not installed yet");

        std::fs::write(nested.join("fresh.desktop"), desktop_entry_bytes("Fresh"))
            .expect("install nested entry");
        let after = with_application_entry_in(&shared, &dirs, &id, |entry| {
            Ok(entry.application.name.clone())
        })
        .expect("nested install must be visible to launch-time lookup");
        assert_eq!(after, "Fresh");
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn changed_nested_stamp_refreshes_shared_snapshot() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = temp_dir();
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(
            nested.join("existing.desktop"),
            desktop_entry_bytes("Existing"),
        )
        .expect("write existing");
        let dirs = vec![root.clone()];
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(&dirs).unwrap());
        shared.rescan_from_dirs(&dirs).expect("initial rescan");
        assert!(
            shared
                .current()
                .find(&DesktopAppId::new("nested-fresh.desktop"))
                .is_err()
        );

        std::fs::write(nested.join("fresh.desktop"), desktop_entry_bytes("Fresh"))
            .expect("install nested entry");
        let delta = shared
            .refresh_if_dirs_changed(&dirs)
            .expect("nested stamp refresh");
        assert_eq!(delta.added, vec![DesktopAppId::new("nested-fresh.desktop")]);
        assert!(
            shared
                .refresh_if_dirs_changed(&dirs)
                .expect("second check")
                .is_empty()
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
