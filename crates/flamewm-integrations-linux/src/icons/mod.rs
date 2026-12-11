//! Linux icon lookup and RGB8 preparation.
//!
//! Packaged semantic assets are tried before freedesktop theme paths. The
//! resolver performs filesystem work only on cache misses; callers must bump
//! `theme_generation` when host theme state changes.

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::icon_theme::IconThemeCaches as ThemeLookupCaches;
use crate::icon_theme::{configured_icon_theme, unique_paths};

mod decode;
mod resolver;

pub use decode::rasterize_path;

const GENERIC_FALLBACK: &str = "assets/web/flamewm-icon.svg";
/// Theme-independent generic application glyph bundled with the product.
/// Used when no installed theme resolves an application icon.
// Lives outside assets/themes: scripts/package strips that tree from the
// installed assets copy, and the glyph must survive packaging.
const GENERIC_APPLICATION_GLYPH: &str = "assets/web/application-x-executable.svg";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconLookupPurpose {
    Application,
    Semantic,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconRequest {
    Name(String),
    Path(PathBuf),
}

impl IconRequest {
    pub fn name(name: impl Into<String>) -> Self {
        Self::Name(name.into())
    }

    pub fn path(path: impl Into<PathBuf>) -> Self {
        Self::Path(path.into())
    }
}

impl From<&str> for IconRequest {
    fn from(name: &str) -> Self {
        Self::name(name)
    }
}

impl From<String> for IconRequest {
    fn from(name: String) -> Self {
        Self::Name(name)
    }
}

impl From<PathBuf> for IconRequest {
    fn from(path: PathBuf) -> Self {
        Self::Path(path)
    }
}

impl From<&Path> for IconRequest {
    fn from(path: &Path) -> Self {
        Self::Path(path.to_path_buf())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IconSize {
    pub logical: u32,
    pub physical: u32,
}

impl IconSize {
    #[must_use]
    pub const fn new(logical: u32, physical: u32) -> Self {
        Self { logical, physical }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconOrigin {
    ExplicitPath,
    PackagedFlame,
    PackagedBreeze,
    SystemTheme,
    PackagedFallback,
}

/// Canonical alpha-bearing icon raster: straight (non-premultiplied) RGBA8
/// in row-major order. PNG/SVG sources preserve tiny-skia alpha via
/// un-premultiplication; opaque PPM sources convert to alpha=255 at decode.
/// `source` and `pixels` are shared (`Arc`), so `Clone` on a cache hit is two
/// refcount bumps instead of a deep copy of the decoded bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8Raster {
    pub source: std::sync::Arc<str>,
    pub width: u32,
    pub height: u32,
    pub pixels: std::sync::Arc<[u8]>,
    pub origin: IconOrigin,
    /// Set when an earlier candidate failed, while packaged fallback succeeded.
    pub fallback_reason: Option<RasterError>,
}

/// Compatibility alias for the J06 `RuntimeImage` bridge consumers
/// (`flamewm-shell`/`flamewm-desktop` projections). The aliased pixels are
/// RGBA8 straight alpha; use [`Rgba8Raster::to_rgb8_black_background`] for the
/// legacy opaque black-background projection.
pub type Rgb8Raster = Rgba8Raster;

/// The single raster-to-runtime bridge for shell and desktop projections.
/// Straight RGBA8 pixels map 1:1 into the runtime image.
impl From<Rgba8Raster> for flamewm_ui_document::RuntimeImage {
    fn from(raster: Rgba8Raster) -> Self {
        Self::new(
            raster.source.to_string(),
            raster.width,
            raster.height,
            raster.pixels.to_vec(),
        )
    }
}

impl Rgba8Raster {
    #[must_use]
    pub fn alpha_at(&self, x: u32, y: u32) -> Option<u8> {
        flamewm_image_core::rgba8_alpha_at(&self.pixels, self.width, self.height, x, y)
    }

    /// Legacy opaque projection with black-background compositing semantics.
    #[must_use]
    pub fn to_rgb8_black_background(&self) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for rgba in self.pixels.as_chunks::<4>().0 {
            let a = u16::from(rgba[3]);
            pixels.push(((u16::from(rgba[0]) * a) / 255) as u8);
            pixels.push(((u16::from(rgba[1]) * a) / 255) as u8);
            pixels.push(((u16::from(rgba[2]) * a) / 255) as u8);
        }
        pixels
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RasterError {
    InvalidSize {
        logical: u32,
        physical: u32,
    },
    Io {
        path: PathBuf,
        message: String,
    },
    InvalidRaster {
        path: PathBuf,
        format: &'static str,
        message: String,
    },
    UnsupportedFormat {
        path: PathBuf,
        extension: String,
    },
    InvalidPpm {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for RasterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { logical, physical } => write!(
                formatter,
                "icon size must have non-zero physical dimensions (logical={logical}, physical={physical})"
            ),
            Self::Io { path, message } => {
                write!(
                    formatter,
                    "failed to read icon {}: {message}",
                    path.display()
                )
            }
            Self::InvalidRaster {
                path,
                format,
                message,
            } => write!(
                formatter,
                "invalid {format} icon {}: {message}",
                path.display()
            ),
            Self::UnsupportedFormat { path, extension } => write!(
                formatter,
                "unsupported icon format '{extension}' at {}",
                path.display()
            ),
            Self::InvalidPpm { path, message } => {
                write!(formatter, "invalid PPM icon {}: {message}", path.display())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconError {
    InvalidSize {
        logical: u32,
        physical: u32,
    },
    FallbackUnavailable {
        fallback: PathBuf,
        fallback_error: Box<RasterError>,
        candidate_error: Option<Box<RasterError>>,
    },
}

impl fmt::Display for IconError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize { logical, physical } => write!(
                formatter,
                "icon size must have non-zero physical dimensions (logical={logical}, physical={physical})"
            ),
            Self::FallbackUnavailable {
                fallback,
                fallback_error,
                candidate_error,
            } => {
                write!(
                    formatter,
                    "packaged icon fallback {} failed: {fallback_error}",
                    fallback.display()
                )?;
                if let Some(candidate_error) = candidate_error {
                    write!(formatter, "; first candidate failure: {candidate_error}")?;
                }
                Ok(())
            }
        }
    }
}

pub use crate::icon_theme::{DirListings, IconDir, IconDirType, IconLookupIndex, IconThemeIndex};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    purpose: IconLookupPurpose,
    identity: IconRequest,
    size: IconSize,
    theme_generation: u64,
    palette_generation: u64,
}

/// Request-level cache slot. `stamp` is the recency tick of the last hit or insert.
/// `cost` is the byte charge taken against the request budget at insert time, so
/// eviction and replacement release exactly what was added.
#[derive(Clone, Debug)]
struct RequestEntry {
    result: Result<Rgba8Raster, IconError>,
    stamp: u64,
    cost: usize,
}

/// Default byte budget for the request cache of one resolver (one worker).
/// The pixel `Arc` is shared with the raster LRU, so this charge is conservative.
pub(super) const REQUEST_BUDGET_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
struct Candidate {
    path: PathBuf,
    origin: IconOrigin,
}

/// Service-level key: purpose + request + size + generations.
/// Identity match drives slot tracking; workers resolve via `prepare_key`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub purpose: IconLookupPurpose,
    pub request: IconRequest,
    pub size: IconSize,
    pub theme_generation: u64,
    pub palette_generation: u64,
}

impl IconKey {
    #[must_use]
    pub fn new(
        purpose: IconLookupPurpose,
        request: IconRequest,
        size: IconSize,
        theme_generation: u64,
        palette_generation: u64,
    ) -> Self {
        Self {
            purpose,
            request,
            size,
            theme_generation,
            palette_generation,
        }
    }
}

/// Snapshot of resolver cache pressure (request cache + raster LRU).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconMetricsSnapshot {
    pub request_entries: usize,
    pub request_bytes: usize,
}

pub struct IconResolver {
    packaged_root: PathBuf,
    theme_names: Vec<String>,
    data_dirs: Vec<PathBuf>,
    theme_generation: u64,
    palette_generation: u64,
    cache: HashMap<CacheKey, RequestEntry>,
    /// Monotonic recency clock for `cache` (LRU stamp source).
    request_clock: u64,
    /// Count backstop for `cache`; the byte budget below is the primary bound.
    max_entries: usize,
    /// Byte budget for `cache` (key + result charge per entry).
    request_budget_bytes: usize,
    /// Sum of `RequestEntry::cost` over `cache`; always exact.
    request_used_bytes: usize,
    theme_caches: ThemeLookupCaches,
    path_listings: PathListingCache,
    raster: RasterCache,
    shared_index: std::sync::Arc<IconLookupIndex>,
}

/// Bounded one-read-per-directory listing cache behind `path_exists`.
///
/// KDE caches parsed `KIconTheme` objects and pixmaps instead of re-probing
/// them per request (`.vendor/LingmoOS-main/core32/kcms/icons/main.cpp:73,103`);
/// this applies the same shape to path existence: enumerate a parent once,
/// answer every candidate in it from memory. A parent whose `read_dir` failed
/// is remembered so callers fall back to `is_file` without re-reading it.
#[derive(Clone, Debug)]
struct PathListingCache {
    /// parent directory -> names for which `is_file()` was true at listing time
    /// second set: symlink names, resolved with one `is_file` only when queried
    names: HashMap<PathBuf, (HashSet<OsString>, HashSet<OsString>)>,
    /// parent directories whose listing failed; probes there fall back to `is_file`
    failed: HashSet<PathBuf>,
    /// generation the cached listings belong to
    generation: u64,
    /// number of `read_dir` calls made (one-read-per-directory evidence)
    read_dirs: u64,
    cap: usize,
}

impl Default for PathListingCache {
    fn default() -> Self {
        Self {
            names: HashMap::new(),
            failed: HashSet::new(),
            generation: 0,
            read_dirs: 0,
            cap: 512,
        }
    }
}

impl PathListingCache {
    /// Answers `path.is_file()` from the parent listing. `None` means the
    /// listing could not answer (no parent/name, or a failed `read_dir`) and
    /// the caller must fall back to `is_file`.
    fn contains(&mut self, path: &Path, generation: u64) -> Option<bool> {
        if self.generation != generation {
            self.names.clear();
            self.failed.clear();
            self.generation = generation;
        }
        let parent = path.parent()?;
        let name = path.file_name()?;
        if self.failed.contains(parent) {
            return None;
        }
        if !self.names.contains_key(parent) {
            self.read_dirs += 1;
            let Ok(read) = fs::read_dir(parent) else {
                self.remember_failed(parent.to_path_buf());
                return None;
            };
            let mut names = HashSet::new();
            let mut links = HashSet::new();
            for entry in read.flatten() {
                let is_file = match entry.file_type() {
                    Ok(kind) if kind.is_file() => true,
                    Ok(kind) if kind.is_symlink() => {
                        links.insert(entry.file_name());
                        false
                    }
                    Ok(_) => false,
                    Err(_) => entry.path().is_file(),
                };
                if is_file {
                    names.insert(entry.file_name());
                }
            }
            self.insert(parent.to_path_buf(), (names, links));
        }
        let (files, links) = &self.names[parent];
        Some(files.contains(name) || (links.contains(name) && path.is_file()))
    }

    fn insert(&mut self, parent: PathBuf, names: (HashSet<OsString>, HashSet<OsString>)) {
        if self.names.len() >= self.cap
            && !self.names.contains_key(&parent)
            && let Some(old) = self.names.keys().next().cloned()
        {
            self.names.remove(&old);
        }
        self.names.insert(parent, names);
    }

    fn remember_failed(&mut self, parent: PathBuf) {
        if self.failed.len() >= self.cap
            && !self.failed.contains(&parent)
            && let Some(old) = self.failed.iter().next().cloned()
        {
            self.failed.remove(&old);
        }
        self.failed.insert(parent);
    }

    fn memory_estimate_bytes(&self) -> usize {
        self.names
            .iter()
            .map(|(dir, names)| {
                dir.as_os_str().len()
                    + names
                        .0
                        .iter()
                        .chain(names.1.iter())
                        .map(|name| name.len() + 16)
                        .sum::<usize>()
            })
            .sum()
    }
}

/// Bounded decoded-raster LRU keyed by path + physical size. Origin does not
/// change pixels, so it is applied to the cached raster on read.
/// Budget defaults to 8 MiB of pixel bytes.
/// Recency is lazy: `order` holds `(key, stamp)` records, and a record is live only
/// while its stamp equals the entry's stamp. A hit refreshes the stamp in place and
/// shares the key through `Arc`, so it clones no `PathBuf` and scans nothing.
/// Stale records are dropped once they outnumber live entries (amortized O(1)).
#[derive(Clone, Debug)]
struct RasterCache {
    budget_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<std::sync::Arc<RasterKey>, RasterEntry>,
    order: std::collections::VecDeque<(std::sync::Arc<RasterKey>, u64)>,
}

#[derive(Clone, Debug)]
struct RasterEntry {
    key: std::sync::Arc<RasterKey>,
    result: Result<Rgba8Raster, RasterError>,
    stamp: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RasterKey {
    path: PathBuf,
    physical: u32,
}

impl Default for RasterCache {
    fn default() -> Self {
        Self {
            budget_bytes: 8 * 1024 * 1024,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }
}

impl RasterCache {
    fn raster_bytes(result: &Result<Rgba8Raster, RasterError>) -> usize {
        match result {
            Ok(raster) => raster.pixels.len() + 64,
            Err(_) => 64,
        }
    }

    fn next_stamp(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(&mut self, key: &RasterKey) -> Option<Result<Rgba8Raster, RasterError>> {
        let stamp = self.next_stamp();
        let entry = self.entries.get_mut(key)?;
        entry.stamp = stamp;
        let shared = std::sync::Arc::clone(&entry.key);
        let hit = entry.result.clone();
        self.order.push_back((shared, stamp));
        self.compact();
        Some(hit)
    }

    fn insert(&mut self, key: RasterKey, result: Result<Rgba8Raster, RasterError>) {
        if self.entries.contains_key(&key) {
            return;
        }
        let cost = Self::raster_bytes(&result);
        // A single oversized icon must not evict the working set and then
        // remain cached above the byte budget. The caller still gets the raster.
        if cost > self.budget_bytes {
            return;
        }
        while !self.entries.is_empty() && self.used_bytes + cost > self.budget_bytes {
            let Some(removed) = self.evict_oldest() else {
                break;
            };
            self.used_bytes = self
                .used_bytes
                .saturating_sub(Self::raster_bytes(&removed.result));
        }
        let stamp = self.next_stamp();
        let shared = std::sync::Arc::new(key);
        self.order
            .push_back((std::sync::Arc::clone(&shared), stamp));
        self.used_bytes += cost;
        self.entries.insert(
            std::sync::Arc::clone(&shared),
            RasterEntry {
                key: shared,
                result,
                stamp,
            },
        );
        self.compact();
    }

    /// Removes the least recently used live entry, skipping stale records.
    fn evict_oldest(&mut self) -> Option<RasterEntry> {
        while let Some((key, stamp)) = self.order.pop_front() {
            if self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.stamp == stamp)
            {
                return self.entries.remove(&key);
            }
        }
        None
    }

    fn compact(&mut self) {
        if self.order.len() <= 2 * self.entries.len() + 16 {
            return;
        }
        let entries = &self.entries;
        self.order
            .retain(|(key, stamp)| entries.get(key).is_some_and(|entry| entry.stamp == *stamp));
    }

    fn memory_estimate_bytes(&self) -> usize {
        self.used_bytes + self.entries.len() * 96
    }
}

/// Product default icon theme family (Breeze, LGPL-3.0+). Dark or light variant is chosen
/// by the caller from the appearance; searched after the configured theme and before Breeze.
pub const DEFAULT_ICON_THEME: &str = "breeze";

/// Resolves the configured `iconTheme` for `appearance` (`dark` unless `light` or `system`).
/// `Breeze`/`breeze-dark` pick the matching variant; an empty value means the default family;
/// any other theme name passes through unchanged so `MacTahoe` and friends stay selectable.
#[must_use]
pub fn resolve_icon_theme(configured: &str, appearance: &str) -> String {
    let name = configured.trim();
    let dark = !matches!(appearance, "light" | "system");
    let family = if name.is_empty() {
        DEFAULT_ICON_THEME
    } else {
        name
    };
    if family.eq_ignore_ascii_case("breeze") || family.eq_ignore_ascii_case("breeze-dark") {
        if dark { "breeze-dark" } else { "breeze" }.to_owned()
    } else {
        family.to_owned()
    }
}

/// Theme search chain: `FLAMEWM_ICON_THEME`, the Flame `iconTheme`
/// preference, the desktop's configured theme (kdeglobals, then GTK), then
/// Breeze. hicolor is appended by the inheritance chain.
#[must_use]
pub fn theme_chain(preferred: Option<&str>) -> Vec<String> {
    let mut theme_names: Vec<String> = Vec::new();
    if let Some(value) = env::var_os("FLAMEWM_ICON_THEME")
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
    {
        theme_names.push(value);
    }
    if let Some(value) = preferred.filter(|value| !value.is_empty()) {
        theme_names.push(value.to_owned());
    }
    if let Some(config_home) = xdg_config_home()
        && let Some(configured) = configured_icon_theme(&config_home)
    {
        theme_names.push(configured);
    }
    theme_names.push(DEFAULT_ICON_THEME.to_owned());
    theme_names.push("Breeze".to_owned());
    theme_names.push("Adwaita".to_owned());
    unique_strings(theme_names)
}

fn unique_strings(values: Vec<String>) -> Vec<String> {
    let mut unique = Vec::new();
    for value in values {
        if !value.is_empty() && !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

fn xdg_config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
}

fn xdg_data_dirs() -> Vec<PathBuf> {
    xdg_data_search_dirs(
        env::var_os("HOME").as_deref(),
        env::var_os("XDG_DATA_HOME").as_deref(),
        env::var("XDG_DATA_DIRS").ok().as_deref(),
    )
}

/// `$XDG_DATA_HOME`, or `$HOME/.local/share`. Empty values are unset.
pub fn user_data_home(home: Option<&OsStr>, xdg_data_home: Option<&OsStr>) -> Option<PathBuf> {
    xdg_data_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
}

/// User data home first, then `XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`).
pub fn xdg_data_search_dirs(
    home: Option<&OsStr>,
    xdg_data_home: Option<&OsStr>,
    xdg_data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let system = xdg_data_dirs
        .filter(|value| !value.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    let dirs = user_data_home(home, xdg_data_home)
        .into_iter()
        .chain(
            system
                .split(':')
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        )
        .collect();
    unique_paths(dirs)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod theme_matrix_tests;
