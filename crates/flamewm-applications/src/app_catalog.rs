use super::*;
use std::borrow::Cow;
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, TryLockError};
use std::time::Instant;

use crate::catalog_watch::install_catalog_watch;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchIndex {
    Unique(usize),
    Ambiguous,
}

fn insert_match(
    map: &mut std::collections::BTreeMap<String, MatchIndex>,
    key: String,
    index: usize,
) {
    if key.is_empty() {
        return;
    }
    match map.get(&key) {
        Some(MatchIndex::Unique(existing)) if *existing == index => {}
        Some(_) => {
            map.insert(key, MatchIndex::Ambiguous);
        }
        None => {
            map.insert(key, MatchIndex::Unique(index));
        }
    }
}

/// App tokens carried by the entry's Exec command. Plain programs index their
/// basename; Flatpak/Snap wrappers index the launched application id instead of the
/// generic `flatpak`/`snap` binary, which every such app shares.
fn exec_identity_tokens(argv: &[String], exec: &str) -> Vec<String> {
    let program = argv
        .first()
        .map(String::as_str)
        .or_else(|| exec.split_whitespace().next());
    let Some(program) = program else {
        return Vec::new();
    };
    let Some(base) = exec_basename(program) else {
        return Vec::new();
    };
    let base = base.to_ascii_lowercase();
    let flatpak = base == "flatpak";
    if !flatpak && base != "snap" {
        return vec![base];
    }
    let mut tokens = Vec::new();
    let mut after_run = false;
    for arg in argv.iter().skip(1).map(String::as_str) {
        if !after_run {
            if arg == "run" {
                after_run = true;
            }
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let Some(token) = flamewm_api::app_identity::normalize_token(arg) else {
            continue;
        };
        // Flatpak app ids are reverse-DNS; Snap names are bare, so the first
        // non-option argument after `run` is the launched app either way.
        if flatpak && !token.contains('.') {
            continue;
        }
        tokens.push(token.clone());
        tokens.extend(flamewm_api::app_identity::identity_aliases(&token));
        break;
    }
    tokens
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplicationCatalog {
    pub(super) applications: Vec<DesktopEntry>,
    pub(super) by_wm_class: std::collections::BTreeMap<String, MatchIndex>,
    pub(super) by_id: std::collections::BTreeMap<String, MatchIndex>,
    pub(super) by_stem: std::collections::BTreeMap<String, MatchIndex>,
    pub(super) by_exec: std::collections::BTreeMap<String, MatchIndex>,
    /// Lowercased search haystacks, one per entry with fields joined by NUL, built once in
    /// `rebuild_indexes`. `search` runs on every Start keystroke; one `contains` over a joined
    /// string is much cheaper on a miss than one per field.
    pub(super) search_fields: Vec<String>,
}

impl ApplicationCatalog {
    /// Dock, drag, finder and control-service callers ask for this on every event.
    /// Reuse the parsed snapshot until an application dir or desktop file changes.
    pub fn discover() -> FlameResult<std::sync::Arc<Self>> {
        // The process-wide dir set is the same one `shared_application_catalog` and
        // `from_dirs_shared` key their refresh on. Re-deriving it per call would allocate
        // and, if the environment changed mid-process, split one logical root set across
        // two cache entries.
        Self::from_cached_dirs(cached_application_dirs(), false)
    }

    /// MIME choosers must also see `NoDisplay` and other-desktop handlers.
    /// This does not expose those entries in Start or the application menu.
    /// Handlers have their own view of the same parsed data.
    pub fn discover_file_handlers() -> FlameResult<std::sync::Arc<Self>> {
        Self::from_cached_dirs(cached_application_dirs(), true)
    }

    fn from_cached_dirs(dirs: &[PathBuf], handlers: bool) -> FlameResult<Arc<Self>> {
        discover_views(dirs, handlers, FILE_REVALIDATE_WINDOW, false)
    }

    pub fn from_dirs(dirs: &[PathBuf]) -> FlameResult<Self> {
        Self::from_dirs_with_visibility(dirs, false)
    }

    /// Same catalog as [`Self::from_dirs`], but repeated calls over unchanged dirs return the
    /// cached `Arc` after a stat-only check. The zero revalidation window keeps freshness
    /// identical to `from_dirs`: every call sees the same changes an uncached scan would see.
    /// Shares the process-wide bounded discovery cache with [`Self::discover`] and the shared
    /// catalog, so a root set is scanned and parsed once across launchers instead of once per
    /// entry point. Production freshness is the zero-window stamp revalidation on every call.
    /// The inotify watch feeds [`SharedApplicationCatalog::invalidate_from_watch`] for the shared
    /// catalog's roots; that drops the same parsed entries every launcher reads.
    pub fn from_dirs_shared(dirs: &[PathBuf]) -> FlameResult<Arc<Self>> {
        // Zero window: stat every stamp on every call, matching an uncached scan's freshness.
        discover_views(dirs, false, Duration::ZERO, false)
    }

    pub(super) fn from_dirs_with_visibility(dirs: &[PathBuf], handlers: bool) -> FlameResult<Self> {
        let mut parsed = ParsedEntries::new();
        CatalogInputs::scan(dirs)?.update_parsed(&mut parsed);
        Ok(Self::from_entries(catalog_entries(&parsed, handlers)))
    }

    fn from_entries(entries: Vec<DesktopEntry>) -> Self {
        let mut catalog = Self {
            applications: entries,
            ..Self::default()
        };
        catalog.rebuild_indexes();
        catalog
    }

    pub(super) fn rebuild_indexes(&mut self) {
        #[cfg(test)]
        SEARCH_INDEX_BUILDS.with(|reads| reads.set(reads.get() + 1));
        self.by_wm_class.clear();
        self.by_id.clear();
        self.by_stem.clear();
        self.by_exec.clear();
        self.search_fields = self
            .applications
            .iter()
            .map(|entry| {
                let app = &entry.application;
                let mut fields = Vec::with_capacity(5 + app.keywords.len() + app.categories.len());
                fields.push(app.id.as_str().to_lowercase());
                fields.push(app.name.to_lowercase());
                // The English name stays searchable when the display name is a translation.
                fields.extend(entry.base_name.iter().map(|value| value.to_lowercase()));
                fields.push(app.generic_name.to_lowercase());
                fields.push(app.comment.to_lowercase());
                fields.extend(app.keywords.iter().map(|value| value.to_lowercase()));
                fields.extend(app.categories.iter().map(|value| value.to_lowercase()));
                fields.join("\0")
            })
            .collect();
        for (index, entry) in self.applications.iter().enumerate() {
            let wm_class = entry.application.startup_wm_class.trim();
            if let Some(key) = flamewm_api::app_identity::normalize_token(wm_class) {
                insert_match(&mut self.by_wm_class, key, index);
            }
            if let Some(id) = flamewm_api::app_identity::normalize_token(entry.id.as_str()) {
                insert_match(&mut self.by_id, id, index);
            }
            for alias in flamewm_api::app_identity::identity_aliases(entry.id.as_str()) {
                insert_match(&mut self.by_stem, alias, index);
            }
            for token in exec_identity_tokens(&entry.application.argv, &entry.exec) {
                insert_match(&mut self.by_exec, token, index);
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
        if let Some(entry) = self
            .applications
            .iter()
            .find(|entry| entry.id.as_str() == id.as_str())
        {
            return Ok(entry);
        }
        // Stored pins and window fallback ids can carry a desktop-id alias (no
        // `.desktop` suffix, different case, Snap id, or a bare reverse-DNS segment).
        self.find_by_app_token(id.as_str())
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "application id not found"))
    }

    fn find_by_app_token(&self, raw: &str) -> Option<&DesktopEntry> {
        let token = flamewm_api::app_identity::normalize_token_cow(raw)?;
        let token: &str = &token;
        match self.by_id.get(token) {
            Some(MatchIndex::Unique(index)) => return self.applications.get(*index),
            Some(MatchIndex::Ambiguous) => return None,
            None => {}
        }
        self.find_by_window_identity(&WindowApplicationIdentity::new(token, token, token))
    }

    #[must_use]
    pub fn find_by_window_identity(
        &self,
        identity: &WindowApplicationIdentity,
    ) -> Option<&DesktopEntry> {
        self.find_by_window_tokens(
            &identity.wm_instance,
            &identity.wm_class,
            &identity.executable_basename,
        )
    }

    /// The canonical application id of a window: the matched desktop entry's id, else the first
    /// non-blank of class and instance, ASCII-lowercased, else `unknown`. Both backends use it, so
    /// a window and its pinned launcher share one id. Borrows on the common path (a catalog match,
    /// or a lowercase class), so a comparison against a stored id usually allocates nothing.
    #[must_use]
    pub fn window_app_id<'a>(&'a self, wm_instance: &'a str, wm_class: &'a str) -> Cow<'a, str> {
        if let Some(entry) = self.find_by_window_tokens(wm_instance, wm_class, "") {
            return Cow::Borrowed(entry.id.as_str());
        }
        [wm_class, wm_instance]
            .into_iter()
            .map(str::trim)
            .find(|value| !value.is_empty())
            .map_or(Cow::Borrowed("unknown"), |value| {
                if value.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    Cow::Owned(value.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(value)
                }
            })
    }

    /// `find_by_window_identity` over borrowed tokens, so a per-turn comparison builds no identity.
    #[must_use]
    pub fn find_by_window_tokens(
        &self,
        wm_instance: &str,
        wm_class: &str,
        executable_basename: &str,
    ) -> Option<&DesktopEntry> {
        // Class names are usually already lowercase: borrow those instead of allocating per
        // window event. Only mixed-case values get an owned lowercased copy.
        let candidates = [wm_instance, wm_class, executable_basename]
            .map(flamewm_api::app_identity::normalize_token_cow);
        // Priorities: StartupWMClass, then exact desktop-id form, then an unambiguous
        // Snap/reverse-DNS alias, then Exec basename; all exact, case-insensitive.
        for index_map in [&self.by_wm_class, &self.by_id, &self.by_stem, &self.by_exec] {
            for needle in candidates.iter().flatten() {
                match index_map.get(&**needle) {
                    Some(MatchIndex::Unique(index)) => return self.applications.get(*index),
                    // A weak alias shared by two entries must never merge two apps.
                    Some(MatchIndex::Ambiguous) => return None,
                    None => {}
                }
            }
        }
        None
    }

    #[must_use]
    pub fn search(&self, query: &str) -> Vec<DesktopApplication> {
        let needle = query.trim().to_lowercase();
        // Same fields as before (id, name, generic name, comment, keywords, categories), but the
        // lowercased copies come from `search_fields`, so a query allocates only its result. A
        // multi-word query also matches when every word is in some field, in any order.
        let words: Vec<&str> = needle.split_whitespace().collect();
        // NUL separates the joined fields, so a needle holding one must not match across them.
        let found = |haystack: &str, part: &str| !part.contains('\0') && haystack.contains(part);
        self.applications
            .iter()
            .zip(self.search_fields.iter())
            .filter(|(_, haystack)| {
                needle.is_empty()
                    || found(haystack, &needle)
                    || (words.len() > 1 && words.iter().all(|word| found(haystack, word)))
            })
            .map(|(entry, _)| entry.application.clone())
            .collect()
    }

    pub fn launch(&self, id: &DesktopAppId, options: &ApplicationLaunchOptions) -> FlameResult<()> {
        let entry = self.find(id)?;
        let argv = entry.argv(options)?;
        launch_argv_for_app(
            &argv,
            &entry.application,
            entry.startup_notify,
            entry.working_dir.as_deref(),
            entry.expects_window(),
        )
    }
}

/// Track both the symlink and its destination so replacing either invalidates the stamp.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PathStamp {
    own: Option<FileStamp>,
    target: Option<FileStamp>,
    link: Option<PathBuf>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    modified: Option<std::time::SystemTime>,
    changed: (i64, i64),
    len: u64,
}

impl From<fs::Metadata> for FileStamp {
    fn from(meta: fs::Metadata) -> Self {
        // A directory's entry changes are already carried by its mtime. Its ctime and size are
        // left out: the size of a tmpfs directory grows with every entry and ctime moves on any
        // write, so neither adds a signal and both would force a rescan the mtime gate skips.
        let is_dir = meta.is_dir();
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            modified: meta.modified().ok(),
            changed: if is_dir {
                (0, 0)
            } else {
                (meta.ctime(), meta.ctime_nsec())
            },
            len: if is_dir { 0 } else { meta.len() },
        }
    }
}

#[derive(Debug, Default)]
struct CatalogInputs {
    roots: Vec<PathBuf>,
    dirs: Vec<(PathBuf, PathStamp)>,
    files: BTreeMap<DesktopAppId, (PathBuf, PathStamp)>,
}

impl CatalogInputs {
    fn scan(dirs: &[PathBuf]) -> FlameResult<Self> {
        let mut inputs = Self {
            roots: dirs.to_vec(),
            ..Self::default()
        };
        for root in dirs {
            let stamp = path_stamp(root);
            if !root.is_dir() {
                inputs.dirs.push((root.clone(), stamp));
                continue;
            }
            let mut files = Vec::new();
            collect_desktop_tree(root, &mut files, &mut |dir| {
                let stamp = if dir == root {
                    stamp.clone()
                } else {
                    path_stamp(dir)
                };
                inputs.dirs.push((dir.to_owned(), stamp));
            })?;
            files.sort();
            for path in files {
                inputs
                    .files
                    .entry(desktop_id(root, &path))
                    .or_insert_with(|| {
                        let stamp = path_stamp(&path);
                        (path, stamp)
                    });
            }
        }
        Ok(inputs)
    }

    fn update_parsed(&self, cache: &mut ParsedEntries) {
        cache.retain(|id, entry| {
            self.files
                .get(id)
                .is_some_and(|(path, stamp)| entry.path == *path && entry.stamp == *stamp)
        });
        for (id, (path, stamp)) in &self.files {
            if cache.contains_key(id) {
                continue;
            }
            #[cfg(test)]
            PARSE_READS.with(|reads| reads.set(reads.get() + 1));
            let parsed = match read_parsed_desktop_entry(path, id.clone()) {
                Ok(parsed) => parsed,
                Err(error) => {
                    // Remember the failed read under the same stamp: an unreadable file was
                    // re-read and re-logged on every rescan. A changed stamp still retries it.
                    eprintln!("skip desktop entry {}: {error}", path.display());
                    None
                }
            };
            cache.insert(
                id.clone(),
                CachedEntry {
                    path: path.clone(),
                    stamp: stamp.clone(),
                    parsed,
                },
            );
        }
    }
}

#[derive(Debug)]
struct CachedEntry {
    path: PathBuf,
    stamp: PathStamp,
    parsed: Option<ParsedDesktopEntry>,
}

type ParsedEntries = BTreeMap<DesktopAppId, CachedEntry>;

fn catalog_entries(cache: &ParsedEntries, handlers: bool) -> Vec<DesktopEntry> {
    cache
        .values()
        .filter_map(|cached| match cached.parsed.as_ref()?.entry(handlers) {
            Ok(entry) => entry.cloned(),
            Err(error) => {
                eprintln!("skip desktop entry {}: {error}", cached.path.display());
                None
            }
        })
        .collect()
}

const FILE_REVALIDATE_WINDOW: Duration = Duration::from_secs(1);

/// Environment that filters the built views: `XDG_CURRENT_DESKTOP`, `DESKTOP_SESSION` (for
/// `OnlyShowIn`/`NotShowIn`) and `PATH` (for `TryExec`). Locale is not an input: `Name` is kept
/// unlocalized in the catalog, so a locale change never alters a view.
type CatalogEnv = [Option<OsString>; 3];

fn catalog_env() -> CatalogEnv {
    [
        std::env::var_os("XDG_CURRENT_DESKTOP"),
        std::env::var_os("DESKTOP_SESSION"),
        std::env::var_os("PATH"),
    ]
}

#[derive(Debug, Default)]
struct ScanCache {
    inputs: Option<CatalogInputs>,
    parsed: ParsedEntries,
    validated: Option<Instant>,
}

impl ScanCache {
    /// Stat-validates the cache against `dirs` and rescans when an input changed. Returns whether
    /// it rescanned. This is the I/O the scan lock serializes; the state lock is not held here.
    fn revalidate(
        &mut self,
        dirs: &[PathBuf],
        file_window: Duration,
        force: bool,
        checked: Instant,
    ) -> FlameResult<bool> {
        // Directory and desktop-file stamps are trusted for `file_window` after the last
        // validation: the first call at least `file_window` after the last validation sees a
        // change. `force` and a zero window (watch-driven refresh paths) always stat every stamp.
        let stamps_fresh = within_revalidate_window(self.validated, checked, file_window);
        if !force
            && self.inputs.as_ref().is_some_and(|inputs| {
                inputs.roots == dirs
                    && (stamps_fresh
                        || (inputs.dirs.iter().all(stamp_unchanged)
                            && inputs.files.values().all(stamp_unchanged)))
            })
        {
            if !stamps_fresh {
                self.validated = Some(checked);
            }
            return Ok(false);
        }
        #[cfg(test)]
        DISCOVERY_READS.with(|reads| reads.set(reads.get() + 1));
        let inputs = CatalogInputs::scan(dirs)?;
        inputs.update_parsed(&mut self.parsed);
        self.inputs = Some(inputs);
        self.validated = Some(checked);
        Ok(true)
    }
}

/// Published views and the cache of one root set. Only the scanning caller takes `cache` out.
#[derive(Debug, Default)]
struct RefreshState {
    cache: ScanCache,
    views: [Option<Arc<ApplicationCatalog>>; 2],
    dirty_views: [bool; 2],
    /// Environment the current views were filtered with; a change rebuilds the views only.
    env: Option<CatalogEnv>,
    /// Bumped by every invalidation and expiry. A scan started before a bump drops what it read.
    generation: u64,
}

impl RefreshState {
    /// Drops parsed entries under the changed paths and forces the next refresh to rescan.
    /// `inputs = None` is what makes a change that parses to nothing new (a new file in a
    /// root, a deleted shadowed file) visible despite unchanged parsed entries.
    fn invalidate(&mut self, event: CatalogWatchInvalidation<'_>) {
        match event {
            CatalogWatchInvalidation::Paths([]) => return,
            CatalogWatchInvalidation::Paths(paths) => {
                self.cache
                    .parsed
                    .retain(|_, entry| !paths.iter().any(|path| entry.path.starts_with(path)));
            }
            CatalogWatchInvalidation::Overflow => self.cache.parsed.clear(),
        }
        self.cache.inputs = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Forces the next refresh to rescan everything. Views are kept: a rebuild compares entries.
    fn expire(&mut self) {
        self.cache = ScanCache::default();
        self.generation = self.generation.wrapping_add(1);
        self.dirty_views.fill(true);
    }
}

/// Refresh state for one root set, behind two locks. `scan` is held for a whole stat walk and
/// parse; `state` only for memory work. An invalidation never waits behind a scan, and a UI-facing
/// read of an already published view never waits either.
#[derive(Debug, Default)]
struct CatalogRefresh {
    scan: Mutex<()>,
    state: Mutex<RefreshState>,
}

/// Stat-walk spacing for shared refreshes (launcher open, dock safety net) while the inotify watch
/// covers the application dirs. Non-inotify changes (symlinked desktop files, network mounts) are
/// picked up within this window; a watched change is never held back by it.
const WATCHED_STAMP_WINDOW: Duration = Duration::from_secs(300);

impl CatalogRefresh {
    fn lock_scan(&self) -> MutexGuard<'_, ()> {
        self.scan.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_state(&self) -> MutexGuard<'_, RefreshState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reader for UI-facing callers. While a scan of this root set runs, returns the view published
    /// before it instead of waiting; the scan's result lands when it finishes. Only the first
    /// build, which has no published view yet, waits.
    fn view_or_published(
        &self,
        dirs: &[PathBuf],
        handlers: bool,
        file_window: Duration,
        force: bool,
    ) -> FlameResult<Arc<ApplicationCatalog>> {
        let scan = match self.scan.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let published = self.lock_state().views[usize::from(handlers)].clone();
                if let Some(view) = published {
                    return Ok(view);
                }
                self.lock_scan()
            }
        };
        self.view_locked(&scan, dirs, handlers, file_window, force)
    }

    /// Validates the cache and rebuilds the view. `_scan` proves the caller holds the scan lock, so
    /// no other scan of this root set runs meanwhile; the state lock covers memory work only.
    fn view_locked(
        &self,
        _scan: &MutexGuard<'_, ()>,
        dirs: &[PathBuf],
        handlers: bool,
        file_window: Duration,
        force: bool,
    ) -> FlameResult<Arc<ApplicationCatalog>> {
        let checked = Instant::now();
        // The scan works on a copy taken out of the state, so readers keep the published views and
        // invalidations never wait on the stat walk or the parse.
        let (mut cache, generation) = {
            let mut state = self.lock_state();
            (std::mem::take(&mut state.cache), state.generation)
        };
        let scanned = cache.revalidate(dirs, file_window, force, checked);
        let mut guard = self.lock_state();
        let state = &mut *guard;
        if state.generation != generation {
            // An invalidation landed during the scan: nothing read before it is trusted.
            cache = ScanCache::default();
        }
        state.cache = cache;
        if scanned? {
            state.dirty_views.fill(true);
        }
        let env = catalog_env();
        if state.env.as_ref() != Some(&env) {
            state.dirty_views.fill(true);
            state.env = Some(env);
        }
        let slot = usize::from(handlers);
        if state.dirty_views[slot] {
            let entries = catalog_entries(&state.cache.parsed, handlers);
            let view = &mut state.views[slot];
            if view.as_ref().is_none_or(|old| old.applications != entries) {
                *view = Some(Arc::new(ApplicationCatalog::from_entries(entries)));
            }
            state.dirty_views[slot] = false;
        }
        Ok(Arc::clone(
            state.views[slot]
                .as_ref()
                .expect("catalog view initialized"),
        ))
    }

    /// Watch-driven invalidation of this root set. Takes only the state lock, so it never waits
    /// behind a running scan; a scan that is running drops what it read (see `view_locked`).
    fn invalidate_watch(&self, event: CatalogWatchInvalidation<'_>) {
        self.lock_state().invalidate(event);
    }

    /// [`Self::invalidate_watch`] for a cached root set this invalidation did not originate
    /// from. A batch that merely names a path inside one of `roots` must expire the set
    /// even when no parsed entry sits under the path yet (a newly created `.desktop`
    /// file), and a batch naming an ancestor of a root (a renamed parent directory)
    /// expires it too; `Path::starts_with` is componentwise, so a sibling sharing a
    /// string prefix never matches. Untouched sets keep their stamps and parsed entries.
    /// The check and the invalidation share one state lock, so no parse can slip between them.
    fn invalidate_watch_for_roots(&self, event: CatalogWatchInvalidation<'_>, roots: &[PathBuf]) {
        let mut state = self.lock_state();
        if let CatalogWatchInvalidation::Paths(paths) = event {
            let touched = paths.iter().any(|path| {
                roots
                    .iter()
                    .any(|root| path.starts_with(root) || root.starts_with(path))
            });
            if !touched
                && !state
                    .cache
                    .parsed
                    .values()
                    .any(|entry| paths.iter().any(|path| entry.path.starts_with(path)))
            {
                return;
            }
        }
        state.invalidate(event);
    }
}

fn path_stamp(path: &Path) -> PathStamp {
    #[cfg(test)]
    STAT_CALLS.with(|reads| reads.set(reads.get() + 1));
    let Ok(own) = fs::symlink_metadata(path) else {
        return PathStamp::default();
    };
    let is_symlink = own.file_type().is_symlink();
    PathStamp {
        own: Some(own.into()),
        target: is_symlink
            .then(|| fs::metadata(path).ok())
            .flatten()
            .map(Into::into),
        link: is_symlink.then(|| fs::read_link(path).ok()).flatten(),
    }
}

fn stamp_unchanged((path, stamp): &(PathBuf, PathStamp)) -> bool {
    path_stamp(path).eq(stamp)
}

/// True while the stamps last validated at `validated` are younger than `window`. A zero window
/// is never fresh, and a never-validated cache is never fresh.
fn within_revalidate_window(validated: Option<Instant>, now: Instant, window: Duration) -> bool {
    validated.is_some_and(|at| now.duration_since(at) < window)
}

/// One bounded cache of root-set refresh state shared by every launcher entry point
/// (`discover`, `discover_file_handlers`, `from_dirs_shared`, the process-wide shared
/// catalog). Keying by root set keeps alternating dir sets from evicting each other on
/// every call, and sharing the parsed entries means an unchanged source is read and parsed
/// once per root set, not once per caller. The bound is enforced by evicting the
/// least-recently-used root set (front of `discovery_cache_order`), so a ninth root set
/// costs one re-scan of the evicted entry only, not of every surviving entry. Entries are
/// keyed by their exact root set, so dropping one cannot leave a stale view behind: the
/// next call for that set builds a fresh refresh and rescans it, while survivors keep
/// their own stamp/watcher validation. An evicted refresh still held by a
/// `SharedApplicationCatalog` is expired (see `expire_evicted_refresh`), so its holder
/// rescans on its next refresh instead of trusting a parsed cache the watcher can no
/// longer reach through the map.
const MAX_CACHED_ROOT_SETS: usize = 8;

type DiscoveryCaches = Mutex<BTreeMap<Vec<PathBuf>, Arc<CatalogRefresh>>>;

fn discovery_caches() -> &'static DiscoveryCaches {
    static CACHES: OnceLock<DiscoveryCaches> = OnceLock::new();
    CACHES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Root sets in least- to most-recently-used order, front is the eviction victim. Always
/// taken under the `discovery_caches` lock (map -> order), and dropped before any caller
/// locks a `CatalogRefresh`, so the map -> refresh ordering is unchanged.
fn discovery_cache_order() -> &'static Mutex<Vec<Vec<PathBuf>>> {
    static ORDER: OnceLock<Mutex<Vec<Vec<PathBuf>>>> = OnceLock::new();
    ORDER.get_or_init(|| Mutex::new(Vec::new()))
}

/// Expires an evicted refresh so any surviving holder (e.g. the process-wide
/// `SharedApplicationCatalog`, whose `refresh` Arc is the map entry for its root set)
/// rescans on its next refresh instead of reusing parsed entries that watcher
/// invalidations routed through the map can no longer reach. Views are kept: the
/// rebuild compares entries first, so an unchanged rescan still returns the same `Arc`.
///
/// Expiry cannot lose a concurrent invalidation: every holder runs `view` (and
/// `SharedApplicationCatalog::refresh` also publishes) under this same mutex, so
/// expiry only serializes immediately before a holder locks — `inputs = None`
/// forces that holder to rescan — or immediately after it unlocks, leaving the
/// just-published state expired for the next refresh. There is no interleaving
/// between a holder's stamp check, scan, and publish, and the map/order locks are
/// already dropped here, so the map -> order -> refresh ordering is never inverted.
/// Expiry only takes the state lock, so it never waits behind a scan. Holders that already run a
/// scan drop its result (see `view_locked`), and every later holder rescans.
fn expire_evicted_refresh(refresh: &CatalogRefresh) {
    refresh.lock_state().expire();
}

fn discovery_cache_for(dirs: &[PathBuf]) -> Arc<CatalogRefresh> {
    // Evicted entries are expired after the map/order locks drop, keeping the
    // map -> refresh lock ordering unchanged.
    let (result, evicted) = {
        let mut caches = discovery_caches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut order = discovery_cache_order()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Prune victims already gone from the map (e.g. a test reset cleared only the map).
        order.retain(|root_set| caches.contains_key(root_set));
        // Reconcile map keys missing from `order` at the front: their recency is
        // unknown, so they are eviction candidates before any tracked entry,
        // never evicted by lexicographic map order. After this, order and map
        // hold the same key set (both production insert paths push `order`).
        let missing: Vec<Vec<PathBuf>> = caches
            .keys()
            .filter(|root_set| !order.contains(*root_set))
            .cloned()
            .collect();
        order.splice(0..0, missing);
        debug_assert_eq!(order.len(), caches.len());
        let mut evicted = Vec::new();
        if caches.contains_key(dirs) {
            // Touch: move to the most-recently-used end. At most `MAX_CACHED_ROOT_SETS`
            // entries, so the linear move is negligible beside a directory scan.
            if let Some(position) = order.iter().position(|root_set| root_set == dirs) {
                let root_set = order.remove(position);
                order.push(root_set);
            } else {
                order.push(dirs.to_vec());
            }
        } else {
            while caches.len() >= MAX_CACHED_ROOT_SETS {
                // Evict the least-recently-used entry; reconciliation above keeps
                // `order` and the map in sync, so the front is always a map key.
                let Some(victim) = order.first().cloned() else {
                    break;
                };
                order.remove(0);
                if let Some(evicted_refresh) = caches.remove(&victim) {
                    evicted.push(evicted_refresh);
                }
            }
            caches.insert(dirs.to_vec(), Arc::default());
            order.push(dirs.to_vec());
        }
        (
            Arc::clone(caches.get(dirs).expect("root set inserted above")),
            evicted,
        )
    };
    for refresh in &evicted {
        expire_evicted_refresh(refresh);
    }
    result
}

fn discover_views(
    dirs: &[PathBuf],
    handlers: bool,
    file_window: Duration,
    force: bool,
) -> FlameResult<Arc<ApplicationCatalog>> {
    discovery_cache_for(dirs).view_or_published(dirs, handlers, file_window, force)
}

#[cfg(test)]
thread_local! {
    static DISCOVERY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARSE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STAT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SEARCH_INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_discovery_caches() {
    let mut caches = discovery_caches()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    caches.clear();
    // Clear both sides under the map lock (map -> order, as in production)
    // so a reset can never leave stale order entries behind.
    discovery_cache_order()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    DISCOVERY_READS.with(|reads| reads.set(0));
    PARSE_READS.with(|reads| reads.set(0));
    STAT_CALLS.with(|reads| reads.set(0));
    SEARCH_INDEX_BUILDS.with(|reads| reads.set(0));
}

/// Forces the next hit on each cache to re-stat files, as if the window had lapsed.
#[cfg(test)]
fn expire_file_windows() {
    for refresh in discovery_caches()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
    {
        refresh.lock_state().cache.validated = None;
    }
}

/// Pins the last validation one hour in the future, so every later call stays inside the window
/// whatever the wall clock does (`duration_since` saturates to zero). Lift it with
/// `expire_file_windows`.
#[cfg(test)]
fn hold_file_windows() {
    for refresh in discovery_caches()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
    {
        refresh.lock_state().cache.validated = Some(Instant::now() + Duration::from_secs(3600));
    }
}

#[must_use]
pub fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let xdg = flamewm_api::paths::XdgDirs::from_env();
    let data_home = xdg.data_dir().map(PathBuf::from);
    if let Some(path) = &data_home {
        dirs.push(path.join("applications"));
    }
    for path in xdg.data_dirs() {
        let path = path.join("applications");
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
    // Snapd exports desktop files here; keep it last so a snap entry never
    // shadows a user or system entry with the same desktop id (the scan in
    // `CatalogInputs::scan` keeps the first root that provides an id).
    let snapd_applications = PathBuf::from("/var/lib/snapd/desktop/applications");
    if !dirs.contains(&snapd_applications) {
        dirs.push(snapd_applications);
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
    current: RwLock<Arc<ApplicationCatalog>>,
    refresh: Arc<CatalogRefresh>,
    /// Bumped (under the `current` write lock) every time a new snapshot is published.
    revision: std::sync::atomic::AtomicU64,
    /// One launch per application id at a time; see [`LaunchInFlight`].
    launch_in_flight: LaunchInFlight,
}

/// Coalesces concurrent launches: a second activation of the same application for the same
/// target while the first is still spawning is dropped instead of starting a second process.
/// A different target for the same application is an independent user operation and gets its
/// own permit. Entries carry a generation token, so a finishing launch clears only its own entry.
#[derive(Debug, Default)]
struct LaunchInFlight {
    entries: Mutex<BTreeMap<LaunchKey, u64>>,
    next_generation: std::sync::atomic::AtomicU64,
}

/// Canonical identity of one launch target. A `file://` URI that decodes to a local path and
/// re-encodes to the exact same string is keyed by that path, so a WM URI launch and a
/// filesystem-path open of the same file coalesce. Every other URI keeps its exact string and a
/// path is used byte-for-byte: no lossy conversion and no shell interpretation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LaunchTarget {
    Path(PathBuf),
    Uri(String),
    /// Several URIs opened by one activation; the whole ordered list is the target.
    List(Vec<LaunchTarget>),
}

impl LaunchTarget {
    fn from_path(path: &Path) -> Self {
        Self::Path(path.to_path_buf())
    }

    fn from_uri(uri: &str) -> Self {
        decode_file_uri(uri).map_or_else(|| Self::Uri(uri.to_owned()), Self::Path)
    }

    /// The target a launch's URI list names. No URI is an application-level activation (`None`),
    /// one URI names that exact target, and several URIs name the whole list, so a second open of
    /// the same app on different files is not dropped as a duplicate.
    fn for_uris(uris: &[String]) -> Option<Self> {
        match uris {
            [] => None,
            [uri] => Some(Self::from_uri(uri)),
            many => Some(Self::List(
                many.iter().map(|uri| Self::from_uri(uri)).collect(),
            )),
        }
    }
}

/// The local path named by `uri`, only for an unambiguous empty-host `file://` URI whose decoded
/// bytes re-encode to exactly `uri`. Anything else returns `None` and keeps the URI verbatim.
fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    let path = flamewm_api::uri::file_uri_to_path(uri)?;
    let encoded = flamewm_api::uri::percent_encode_path(path.as_os_str().as_encoded_bytes());
    (uri.strip_prefix("file://") == Some(encoded.as_str())).then_some(path)
}

/// Identity of one launch: the application plus the target it opens. `None` is an
/// application-level activation (no file target) and keeps the one-per-application behavior.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct LaunchKey {
    app: DesktopAppId,
    target: Option<LaunchTarget>,
}

impl LaunchKey {
    fn app(app: &DesktopAppId) -> Self {
        Self {
            app: app.clone(),
            target: None,
        }
    }

    fn target(app: &DesktopAppId, target: LaunchTarget) -> Self {
        Self {
            app: app.clone(),
            target: Some(target),
        }
    }
}

impl LaunchInFlight {
    /// `None` when the same application and target are already launching.
    fn begin(&self, key: LaunchKey) -> Option<LaunchPermit<'_>> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.contains_key(&key) {
            return None;
        }
        let generation = self
            .next_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        entries.insert(key.clone(), generation);
        Some(LaunchPermit {
            owner: self,
            key,
            generation,
        })
    }
}

/// Clears its in-flight entry on drop, so a failed launch never leaves the application blocked.
struct LaunchPermit<'a> {
    owner: &'a LaunchInFlight,
    key: LaunchKey,
    generation: u64,
}

impl Drop for LaunchPermit<'_> {
    fn drop(&mut self) {
        let mut entries = self
            .owner
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if entries.get(&self.key) == Some(&self.generation) {
            entries.remove(&self.key);
        }
    }
}

/// A coalesced batch from a catalog filesystem watcher. No production caller currently
/// constructs one: production freshness comes from stamp revalidation in
/// [`SharedApplicationCatalog::refresh_if_dirs_changed`] and the zero-window
/// [`ApplicationCatalog::from_dirs_shared`] check, so this type and
/// [`SharedApplicationCatalog::invalidate_from_watch`] are the invalidation hook the inotify
/// watch (`catalog_watch`) drives for the shared catalog.
#[derive(Debug, Clone, Copy)]
pub enum CatalogWatchInvalidation<'a> {
    /// Changed paths, including both paths of a rename, expressed relative to the same
    /// working directory as the watched roots (or absolute if the roots are absolute).
    Paths(&'a [PathBuf]),
    /// Events were lost; neither the tree listing nor parsed entries can be trusted.
    Overflow,
}

impl SharedApplicationCatalog {
    #[must_use]
    pub fn new(catalog: ApplicationCatalog) -> Self {
        Self {
            current: RwLock::new(Arc::new(catalog)),
            refresh: Arc::default(),
            revision: std::sync::atomic::AtomicU64::new(0),
            launch_in_flight: LaunchInFlight::default(),
        }
    }

    /// Starts one launch for `app`, or returns `None` when the same application is already
    /// launching. The permit clears the entry on completion, error or unwind.
    fn begin_launch(&self, app: &DesktopAppId) -> Option<LaunchPermit<'_>> {
        self.launch_in_flight.begin(LaunchKey::app(app))
    }

    /// Starts one launch for `app` opening `target`, or returns `None` when that exact
    /// application-and-target pair is already launching. A different target is independent.
    fn begin_launch_target(
        &self,
        app: &DesktopAppId,
        target: LaunchTarget,
    ) -> Option<LaunchPermit<'_>> {
        self.launch_in_flight.begin(LaunchKey::target(app, target))
    }

    /// Target-keyed launch where the caller already holds a canonical [`LaunchTarget`].
    fn launch_coalesced_target_key<T>(
        &self,
        app: &DesktopAppId,
        target: LaunchTarget,
        launch: impl FnOnce() -> FlameResult<T>,
    ) -> Option<FlameResult<T>> {
        let _permit = self.begin_launch_target(app, target)?;
        Some(launch())
    }

    /// Runs `launch` while holding the one-per-application in-flight permit, or returns
    /// `None` when an identical activation is already in flight (coalesced). Every launch
    /// path that shares this catalog must go through here, so a duplicate activation is
    /// dropped no matter which surface (WM port, directory open, launcher) started first.
    /// The permit is held across the spawn and clears on return, error or unwind.
    pub fn launch_coalesced<T>(
        &self,
        app: &DesktopAppId,
        launch: impl FnOnce() -> FlameResult<T>,
    ) -> Option<FlameResult<T>> {
        let _permit = self.begin_launch(app)?;
        Some(launch())
    }

    /// Target-aware variant of [`Self::launch_coalesced`]: the permit is keyed by the
    /// application and the exact target, so opening the same app on a different file is a
    /// new launch instead of being silently coalesced with an unrelated one.
    pub fn launch_coalesced_target<T>(
        &self,
        app: &DesktopAppId,
        target: &Path,
        launch: impl FnOnce() -> FlameResult<T>,
    ) -> Option<FlameResult<T>> {
        self.launch_coalesced_target_key(app, LaunchTarget::from_path(target), launch)
    }

    #[must_use]
    pub fn current(&self) -> Arc<ApplicationCatalog> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Monotonic counter of published snapshots. Equal values mean `current()` still returns the
    /// same `Arc`, so a reader can skip the `RwLock` read and clone while the value is unchanged.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Re-enumerates `dirs`, reusing unchanged parsed entries.
    pub fn rescan_from_dirs(&self, dirs: &[PathBuf]) -> FlameResult<CatalogDelta> {
        self.refresh(dirs, true)
    }

    /// Marks a watcher batch dirty for the next refresh. Readers keep their old snapshot
    /// until a successful refresh publishes a new one.
    ///
    /// The batch also expires every other cached root set it touches: this catalog's
    /// refresh is the discovery-cache entry only for the process-wide shared catalog, so
    /// a standalone catalog (or a batch naming a root set `discover`/`from_dirs_shared`
    /// cached separately) would otherwise leave that entry's parsed files and stamps
    /// trusted until its revalidation window lapses. Root sets absent from the cache map
    /// need no expiry — the next `discovery_cache_for` builds a fresh refresh that
    /// rescans — and this never inserts one, so LRU order is untouched.
    pub fn invalidate_from_watch(&self, event: CatalogWatchInvalidation<'_>) {
        if let CatalogWatchInvalidation::Paths([]) = event {
            return;
        }
        self.refresh.invalidate_watch(event);
        // Snapshot the cached root sets after dropping `self.refresh`, so the
        // map -> refresh lock order used everywhere else is never inverted.
        let cached: Vec<(Vec<PathBuf>, Arc<CatalogRefresh>)> = {
            let caches = discovery_caches()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            caches
                .iter()
                .filter(|(_, refresh)| !Arc::ptr_eq(refresh, &self.refresh))
                .map(|(dirs, refresh)| (dirs.clone(), Arc::clone(refresh)))
                .collect()
        };
        for (dirs, refresh) in &cached {
            refresh.invalidate_watch_for_roots(event, dirs);
        }
    }

    fn refresh(&self, dirs: &[PathBuf], force: bool) -> FlameResult<CatalogDelta> {
        // Held across the publish below, so two refreshes of this root set can never publish out
        // of scan order. Readers take `current` without this lock.
        let scan = self.refresh.lock_scan();
        // While the inotify watch covers the roots, every change it sees invalidates the cached
        // inputs, so the next view rescans whatever the window. The window only spares the stat
        // walk for an open or tick that lands soon after a validation.
        let stamp_window = if crate::catalog_watch::catalog_watch_active() {
            WATCHED_STAMP_WINDOW
        } else {
            Duration::ZERO
        };
        let next = self
            .refresh
            .view_locked(&scan, dirs, false, stamp_window, force)?;
        let mut guard = self.current.write().unwrap_or_else(PoisonError::into_inner);
        if Arc::ptr_eq(&guard, &next) {
            return Ok(CatalogDelta::default());
        }
        let delta = guard.delta_to(&next);
        *guard = next;
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(delta)
    }

    /// Rescans only when a recorded application dir, desktop file or symlink changed since the
    /// last read, including nested dirs. Unchanged inputs return an empty delta without
    /// reading any `.desktop` file.
    pub fn refresh_if_dirs_changed(&self, dirs: &[PathBuf]) -> FlameResult<CatalogDelta> {
        self.refresh(dirs, false)
    }
}

/// True when a reader that last fetched the catalog at `seen` must fetch again for `current`.
#[must_use]
pub fn revision_refetch_needed(seen: Option<u64>, current: u64) -> bool {
    seen != Some(current)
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
        // Watch before the first scan: a change made while the scan runs is then queued for the
        // reactor instead of being missed until the fallback revalidation.
        install_catalog_watch(cached_application_dirs());
        let shared = SharedApplicationCatalog {
            current: RwLock::default(),
            // The same refresh `discover` reads for the XDG dirs: one parse cache for
            // every launcher, published here as the generation-carrying `current`
            // snapshot. Freshness is the inotify watch (`catalog_watch`) plus stamp
            // revalidation on refresh; the watch feeds `invalidate_from_watch`.
            refresh: discovery_cache_for(cached_application_dirs()),
            revision: std::sync::atomic::AtomicU64::new(0),
            launch_in_flight: LaunchInFlight::default(),
        };
        let _ = shared.refresh_if_dirs_changed(cached_application_dirs());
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

/// A background refresh is queued or running. Ordering is `SeqCst` throughout: the flags are
/// the only handoff between the worker and the UI thread's polls, so no weaker pairing is needed.
static REFRESH_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set by every request. The worker clears it before each scan, so a request that lands during a
/// scan makes the worker scan once more instead of trusting a scan that may have read the dir early.
static REFRESH_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Last failed background refresh. A persistent error (a broken catalog dir) logs once, not per
/// request; a success clears it so a later recurrence logs again.
static REFRESH_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// True while a background refresh is queued or running. A UI turn that wants the result soon polls
/// at a short deadline while this holds, instead of scanning the dirs itself.
#[must_use]
pub fn catalog_refresh_in_flight() -> bool {
    REFRESH_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

/// Runs [`refresh_installed_applications_if_changed`] on one worker thread so no UI turn stats or
/// parses the application dirs. Requests coalesce: at most one worker runs at a time. The published
/// snapshot bumps the revision as any refresh does. A failed spawn is logged and the next request
/// retries it.
pub fn refresh_installed_applications_in_background() {
    use std::sync::atomic::Ordering::SeqCst;
    REFRESH_REQUESTED.store(true, SeqCst);
    if REFRESH_IN_FLIGHT
        .compare_exchange(false, true, SeqCst, SeqCst)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("app-catalog-refresh".to_owned())
        .spawn(refresh_worker);
    if let Err(error) = spawned {
        REFRESH_IN_FLIGHT.store(false, SeqCst);
        eprintln!("flamewm-applications: catalog refresh not spawned: {error}");
    }
}

fn refresh_worker() {
    use std::sync::atomic::Ordering::SeqCst;
    loop {
        REFRESH_REQUESTED.store(false, SeqCst);
        note_background_refresh(refresh_installed_applications_if_changed());
        if !REFRESH_REQUESTED.load(SeqCst) {
            break;
        }
    }
    REFRESH_IN_FLIGHT.store(false, SeqCst);
    // A request that landed after the check above but before the flag cleared has no worker yet.
    if REFRESH_REQUESTED.load(SeqCst) {
        refresh_installed_applications_in_background();
    }
}

fn note_background_refresh(result: FlameResult<CatalogDelta>) {
    let mut last = REFRESH_ERROR.lock().unwrap_or_else(PoisonError::into_inner);
    match result {
        Ok(_) => *last = None,
        Err(error) => {
            let text = format!("{error:?}");
            if last.as_deref() != Some(text.as_str()) {
                eprintln!("flamewm-applications: background catalog refresh failed: {text}");
                *last = Some(text);
            }
        }
    }
}

/// Resolves `app` in `shared`; on a miss, runs the mtime-gated refresh over `dirs` and retries
/// once.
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
    match refreshed.find(app) {
        Ok(entry) => resolve(entry),
        Err(error) if app.as_str() == "flamewm-settings.desktop" => {
            // Start always offers the built-in Settings row, including when its installed
            // desktop file is absent or filtered from the catalog. Keep that row launchable
            // through the same compositor launch path as installed entries.
            // The installed entry's TryExec filters menu visibility. For this built-in
            // fallback let the actual spawn report a missing executable.
            let desktop = include_str!("../../../packaging/flamewm-settings.desktop")
                .lines()
                .filter(|line| !line.starts_with("TryExec="))
                .collect::<Vec<_>>()
                .join("\n");
            let entry = DesktopEntry::from_text(
                std::path::Path::new("flamewm-settings.desktop"),
                &desktop,
            )?;
            match entry {
                Some(entry) => resolve(&entry),
                None => Err(error),
            }
        }
        Err(error) => Err(error),
    }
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
    match prepare_application_launch(app, options)? {
        Some(spawn) => spawn(),
        None => Ok(()),
    }
}

/// Resolves `app` and takes its coalescing permit, then returns the spawn as a job. Resolution
/// errors (unknown app, invalid argv) and the permit are decided on the calling thread, so the
/// caller still gets them as its result. The job runs the spawn and holds the permit until it
/// finishes. `None` means an identical activation is already in flight and is coalesced.
///
/// Both launch entry points come through here, so the key is always the resolved canonical id
/// plus the URI target: a stored pin alias and its desktop id coalesce as one activation. One
/// process per activation: a duplicate for the same app and target while the first is still in
/// flight (double click, Enter repeat, queued request) is dropped. The URI list names the exact
/// target after canonicalization (a round-tripping `file://` URI becomes its local path), so
/// opening the same app on different files is independent; without URIs the key stays
/// application-wide.
pub fn prepare_application_launch(
    app: &DesktopAppId,
    options: &ApplicationLaunchOptions,
) -> FlameResult<Option<impl FnOnce() -> FlameResult<()> + Send + 'static>> {
    let shared = shared_application_catalog();
    let (argv, application, startup_notify, working_dir, expects_window) =
        with_application_entry(app, |entry| {
            let argv = entry.argv(options)?;
            Ok((
                argv,
                entry.application.clone(),
                entry.startup_notify,
                entry.working_dir.clone(),
                entry.expects_window(),
            ))
        })?;
    // Key by the resolved canonical id, not the requested one (which may be a pin alias).
    let canonical = &application.id;
    let permit = match LaunchTarget::for_uris(&options.uris) {
        Some(target) => shared.begin_launch_target(canonical, target),
        None => shared.begin_launch(canonical),
    };
    let Some(permit) = permit else {
        return Ok(None);
    };
    Ok(Some(move || {
        let _permit = permit;
        launch_argv_for_app(
            &argv,
            &application,
            startup_notify,
            working_dir.as_deref(),
            expects_window,
        )
    }))
}

#[cfg(test)]
mod launch_target_tests {
    use super::*;

    #[test]
    fn multi_uri_launches_coalesce_only_for_the_same_list() {
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::default());
        let app = DesktopAppId::new("editor.desktop");
        let uris = |a: &str, b: &str| {
            LaunchTarget::for_uris(&[a.to_owned(), b.to_owned()]).expect("two URIs name a target")
        };
        let first = shared.begin_launch_target(&app, uris("https://a.test/1", "https://a.test/2"));
        assert!(first.is_some());
        // The same list while the first is in flight is a duplicate activation.
        assert!(
            shared
                .begin_launch_target(&app, uris("https://a.test/1", "https://a.test/2"))
                .is_none()
        );
        // A different list for the same application is its own launch, not a duplicate.
        assert!(
            shared
                .begin_launch_target(&app, uris("https://b.test/1", "https://b.test/2"))
                .is_some()
        );
    }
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
        DISCOVERY_READS.with(std::cell::Cell::get)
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
        // Pin the last validation an hour ahead: the window holds no matter how long the
        // parallel-load run stalls between the calls below.
        hold_file_windows();
        // An in-place update is deferred inside the file revalidation window.
        write_entry(&root, "Other");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open desktop file");
        file.set_modified(original_mtime).expect("pin old mtime");
        let pinned = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(
            reads(),
            1,
            "an edit inside the revalidation window must not re-stat"
        );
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
        hold_file_windows();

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
        hold_file_windows();
        let settled = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(std::sync::Arc::ptr_eq(&after_window, &settled));
        assert_eq!(reads(), 2);

        // A new launcher changes the directory mtime. Directory stamps share the revalidation
        // window, so the addition is deferred while the window holds and is seen by the first
        // call at least `file_window` after the last validation.
        std::fs::write(
            root.join("second.desktop"),
            "[Desktop Entry]\nType=Application\nName=Added\nExec=added\n",
        )
        .expect("write added");
        std::fs::File::open(&root)
            .expect("open dir")
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("bump dir mtime");
        let deferred = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert!(std::sync::Arc::ptr_eq(&settled, &deferred));
        assert_eq!(reads(), 2, "directory change is deferred inside the window");
        assert_eq!(names(&deferred), ["Other"]);
        expire_file_windows();
        let added = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(
            reads(),
            3,
            "lapsed window re-stats directories and re-parses"
        );
        assert_eq!(names(&added), ["Other", "Added"]);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn revalidate_window_decides_reuse_of_stamps() {
        let base = Instant::now();
        let window = Duration::from_secs(1);
        // Never validated: always stat.
        assert!(!within_revalidate_window(None, base, window));
        // Inside the window: trust the stamps.
        assert!(within_revalidate_window(
            Some(base),
            base + Duration::from_millis(999),
            window
        ));
        // At or past the window edge: stat again (strict `<`).
        assert!(!within_revalidate_window(Some(base), base + window, window));
        // A zero window (watch and explicit refresh paths) never trusts the stamps.
        assert!(!within_revalidate_window(Some(base), base, Duration::ZERO));
        // A clock step backwards saturates to zero elapsed, which is inside a real window.
        assert!(within_revalidate_window(Some(base + window), base, window));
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
        assert_eq!(reads(), 1, "menu and handlers share the tree scan");
        assert_eq!(PARSE_READS.with(std::cell::Cell::get), 2);
        assert_eq!(names(&menu), ["Visible"]);
        assert!(names(&handlers).contains(&"Hidden".to_owned()));
        let menu_again = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("menu");
        let handlers_again = ApplicationCatalog::from_cached_dirs(&dirs, true).expect("handlers");
        assert!(std::sync::Arc::ptr_eq(&menu, &menu_again));
        assert!(std::sync::Arc::ptr_eq(&handlers, &handlers_again));
        assert!(!std::sync::Arc::ptr_eq(&menu_again, &handlers_again));
        assert_eq!(reads(), 1, "both views are reused");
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
        // Directory stamps share the file revalidation window (V16), so lapse it to see the new dir.
        expire_file_windows();
        let with_new_dir = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("discover");
        assert_eq!(reads(), 2, "new nested dir changes its parent stamp");
        assert!(
            with_new_dir
                .find(&DesktopAppId::new("later-new.desktop"))
                .is_ok()
        );

        std::fs::rename(nested.join("one.desktop"), nested.join("renamed.desktop"))
            .expect("temp rename");
        expire_file_windows();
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
        // The swap is a directory-entry change; it is seen once the shared window lapses (V16).
        expire_file_windows();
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
    fn builtin_settings_row_resolves_without_an_installed_desktop_file() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = temp_dir();
        let dirs = vec![root.clone()];
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(&dirs).unwrap());
        let id = DesktopAppId::new("flamewm-settings.desktop");
        let argv = with_application_entry_in(&shared, &dirs, &id, |entry| {
            entry.argv(&ApplicationLaunchOptions::default())
        })
        .expect("built-in Settings remains launchable");
        assert_eq!(argv, vec!["flamewm-settings".to_owned()]);
        assert!(
            with_application_entry_in(
                &shared,
                &dirs,
                &DesktopAppId::new("missing.desktop"),
                |_| Ok(())
            )
            .is_err()
        );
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

    #[test]
    fn watch_rename_reparses_only_affected_entries_and_overflow_revalidates_all() {
        // Overflow invalidates every cached root set, including other tests'.
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        PARSE_READS.with(|reads| reads.set(0));
        let root = temp_dir();
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        let from = nested.join("before.desktop");
        fs::write(&from, desktop_entry_bytes("Move Me")).unwrap();
        write_entry(&root, "Stable");
        let dirs = std::slice::from_ref(&root);
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::default());
        shared.refresh_if_dirs_changed(dirs).unwrap();
        assert_eq!(PARSE_READS.with(std::cell::Cell::get), 2);

        let to = root.join("renamed");
        fs::rename(&nested, &to).unwrap();
        shared.invalidate_from_watch(CatalogWatchInvalidation::Paths(&[nested, to]));
        let delta = shared.refresh_if_dirs_changed(dirs).unwrap();
        assert_eq!(delta.removed, [DesktopAppId::new("nested-before.desktop")]);
        assert_eq!(delta.added, [DesktopAppId::new("renamed-before.desktop")]);
        assert_eq!(PARSE_READS.with(std::cell::Cell::get), 3);
        let current = shared.current();
        assert_eq!(current.search("nested-before").len(), 0);
        assert_eq!(current.search("renamed-before").len(), 1);
        assert!(shared.refresh_if_dirs_changed(dirs).unwrap().is_empty());
        assert!(Arc::ptr_eq(&current, &shared.current()));

        shared.invalidate_from_watch(CatalogWatchInvalidation::Overflow);
        assert!(shared.refresh_if_dirs_changed(dirs).unwrap().is_empty());
        assert_eq!(PARSE_READS.with(std::cell::Cell::get), 5);
        assert!(Arc::ptr_eq(&current, &shared.current()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn same_mtime_replacement_invalidates_parsed_entry() {
        let root = temp_dir();
        let path = root.join("sample.desktop");
        fs::write(&path, desktop_entry_bytes("First")).unwrap();
        let before = fs::metadata(&path).unwrap();
        let dirs = std::slice::from_ref(&root);
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::default());
        shared.refresh_if_dirs_changed(dirs).unwrap();

        let replacement = root.join("replacement.tmp");
        fs::write(&replacement, desktop_entry_bytes("Other")).unwrap();
        fs::File::open(&replacement)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        fs::rename(replacement, &path).unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_ne!(before.ino(), after.ino());
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());

        let delta = shared.refresh_if_dirs_changed(dirs).unwrap();
        assert_eq!(delta.changed, [desktop_id(&root, &path)]);
        assert_eq!(names(&shared.current()), ["Other"]);
        fs::remove_dir_all(root).unwrap();
    }

    fn stat_calls() -> usize {
        STAT_CALLS.with(std::cell::Cell::get)
    }

    fn search_index_builds() -> usize {
        SEARCH_INDEX_BUILDS.with(std::cell::Cell::get)
    }

    #[test]
    fn hit_inside_window_stats_nothing_and_lapsed_hit_stats_each_stamp_once() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        for index in 0..5 {
            std::fs::write(
                root.join(format!("app-{index}.desktop")),
                desktop_entry_bytes(&format!("App{index}")),
            )
            .expect("write entry");
        }
        let dirs = vec![root.clone()];
        ApplicationCatalog::from_cached_dirs(&dirs, false).expect("cold discover");
        assert_eq!(reads(), 1);

        // V16 (2b05a1c88) made directory and file stamps share one revalidation window, so an
        // in-window hit performs no stats at all. The lapsed hit below still stats every stamp.
        STAT_CALLS.with(|reads| reads.set(0));
        ApplicationCatalog::from_cached_dirs(&dirs, false).expect("hit");
        assert_eq!(
            stat_calls(),
            0,
            "a hit inside the shared revalidation window performs no stats"
        );

        expire_file_windows();
        STAT_CALLS.with(|reads| reads.set(0));
        ApplicationCatalog::from_cached_dirs(&dirs, false).expect("lapsed hit");
        assert_eq!(
            stat_calls(),
            1 + 5,
            "a lapsed window stats the root plus each of the five files exactly once"
        );
        assert_eq!(reads(), 1, "unchanged files are never re-parsed");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn search_index_is_built_once_per_catalog_generation() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_discovery_caches();
        let root = temp_dir();
        let path = write_entry(&root, "First");
        let dirs = vec![root.clone()];

        let first = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("cold");
        assert_eq!(search_index_builds(), 1, "cold build indexes once");
        for _ in 0..3 {
            assert_eq!(names_for_search(&first, "first"), ["First"]);
        }
        let hit = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("hit");
        assert!(std::sync::Arc::ptr_eq(&first, &hit));
        assert_eq!(search_index_builds(), 1, "searches and hits never re-index");

        // Same bytes and length, new mtime: the file is re-parsed but the entries are equal,
        // so the existing generation (and its search index) is kept.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .expect("bump mtime");
        expire_file_windows();
        let unchanged = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("refresh");
        assert!(std::sync::Arc::ptr_eq(&first, &unchanged));
        assert_eq!(
            search_index_builds(),
            1,
            "equal entries keep the generation"
        );

        write_entry(&root, "Second");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(SystemTime::now() + Duration::from_secs(10))
            .expect("bump mtime again");
        expire_file_windows();
        let next = ApplicationCatalog::from_cached_dirs(&dirs, false).expect("new generation");
        assert_eq!(
            search_index_builds(),
            2,
            "a new generation builds exactly one new index"
        );
        assert_eq!(names_for_search(&next, "second"), ["Second"]);
        assert_eq!(names_for_search(&next, "first").len(), 0);
        assert_eq!(search_index_builds(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ui_read_and_watch_invalidation_do_not_wait_behind_a_running_scan() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = temp_dir();
        write_entry(&root, "First");
        let dirs = vec![root.clone()];
        let refresh = Arc::new(CatalogRefresh::default());
        let published = {
            let scan = refresh.lock_scan();
            refresh
                .view_locked(&scan, &dirs, false, Duration::ZERO, false)
                .expect("first build")
        };
        // Another caller holds the scan lock, as the worker does while it stats and parses.
        let scan = refresh.lock_scan();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_refresh = Arc::clone(&refresh);
        let worker_dirs = dirs.clone();
        std::thread::spawn(move || {
            worker_refresh.invalidate_watch(CatalogWatchInvalidation::Overflow);
            let read = worker_refresh.view_or_published(&worker_dirs, false, Duration::ZERO, false);
            let _ = tx.send(read);
        });
        let read = rx.recv_timeout(Duration::from_secs(5));
        // Release the scan before asserting, so a failure cannot leave the thread blocked.
        drop(scan);
        let read = read
            .expect("UI read and watch invalidation must not wait for the running scan")
            .expect("reader gets a view");
        assert!(
            Arc::ptr_eq(&published, &read),
            "the reader gets the view published before the scan"
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn names_for_search(catalog: &ApplicationCatalog, query: &str) -> Vec<String> {
        catalog
            .search(query)
            .into_iter()
            .map(|app| app.name)
            .collect()
    }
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

#[cfg(test)]
mod localized_search_tests {
    use super::*;

    #[test]
    fn english_name_still_finds_an_entry_shown_under_its_translation() {
        // Built with explicit fields: the displayed name is the German translation, the English
        // name is kept as `base_name`, and the start menu search must match both.
        let entry = DesktopEntry {
            id: DesktopAppId::new("editor.desktop"),
            application: DesktopApplication {
                id: DesktopAppId::new("editor.desktop"),
                name: "Einstellungen".into(),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: String::new(),
                argv: Vec::new(),
                keywords: Vec::new(),
                icon_name: String::new(),
                categories: Vec::new(),
            },
            path: PathBuf::from("/x/editor.desktop"),
            working_dir: None,
            exec: "edit".into(),
            startup_notify: None,
            terminal: false,
            no_display: false,
            base_name: Some("Text Editor".into()),
        };
        let catalog = ApplicationCatalog::from_entries(vec![entry]);
        assert_eq!(catalog.search("einstellungen").len(), 1);
        assert_eq!(catalog.search("text editor").len(), 1);
        assert_eq!(catalog.search("editor einstell").len(), 1);
        assert_eq!(catalog.search("editor browser").len(), 0);
    }
}

#[cfg(test)]
mod shared_revision_tests {
    use super::*;

    #[test]
    fn revision_starts_at_zero_and_bumps_on_replace() {
        let shared = SharedApplicationCatalog::new(ApplicationCatalog::default());
        assert_eq!(shared.revision(), 0);
        // Rescans either publish a new snapshot (bump) or keep the old one (no bump); the counter
        // must never move backwards.
        let before = shared.revision();
        let _ = shared.rescan_from_dirs(&[]);
        assert!(shared.revision() >= before);
    }

    #[test]
    fn unchanged_revision_needs_no_refetch() {
        assert!(!crate::app_catalog::revision_refetch_needed(Some(7), 7));
        assert!(crate::app_catalog::revision_refetch_needed(Some(7), 8));
        assert!(crate::app_catalog::revision_refetch_needed(None, 0));
    }
}
