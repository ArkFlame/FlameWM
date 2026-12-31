//! `IconResolver` construction, lifecycle and lookup resolution.
//!
//! Inherent impls stay attached to the public `IconResolver` declared by the `icons` facade,
//! so no method visibility or external call site changes.

use super::decode::{
    builtin_glyph, raster_has_visible_pixels, rasterize_path_with_origin, valid_icon_name,
};
use super::*;

fn application_icon_alias(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        // Older Prism Launcher desktop entries still ship this icon name;
        // current icon themes publish it under the desktop application's id.
        "io.mrarm.mcpelauncher" => Some("org.prismlauncher.PrismLauncher"),
        _ => None,
    }
}

fn application_icon_names(name: &str) -> Vec<String> {
    let mut names = vec![name.to_owned()];
    let lowered = name.to_ascii_lowercase();
    if lowered != name {
        names.push(lowered.clone());
    }
    if let Some(alias) = application_icon_alias(name) {
        names.push(alias.to_owned());
    }
    if let Some(id) = lowered.strip_prefix("steam_app_")
        && !id.is_empty()
    {
        names.push(format!("steam_icon_{id}"));
    }
    names
}

impl IconResolver {
    #[must_use]
    pub fn new(
        packaged_root: impl Into<PathBuf>,
        theme_names: Vec<String>,
        data_dirs: Vec<PathBuf>,
        theme_generation: u64,
    ) -> Self {
        let index = std::sync::Arc::new(IconLookupIndex::build(
            &theme_names,
            &data_dirs,
            theme_generation,
        ));
        let mut resolver = Self::from_shared_index(
            packaged_root,
            theme_names,
            data_dirs,
            theme_generation,
            index,
        );
        resolver.max_entries = 1024;
        resolver.raster = RasterCache::default();
        resolver
    }

    /// Worker fork seam: shares the immutable lookup index + theme config
    /// with fresh small private caches (128 entries / 32 MiB request bytes / 512 KiB raster).
    #[must_use]
    pub fn from_shared_index(
        packaged_root: impl Into<PathBuf>,
        theme_names: Vec<String>,
        data_dirs: Vec<PathBuf>,
        theme_generation: u64,
        shared_index: std::sync::Arc<IconLookupIndex>,
    ) -> Self {
        Self {
            packaged_root: packaged_root.into(),
            theme_names: unique_strings(theme_names),
            data_dirs: unique_paths(data_dirs),
            theme_generation,
            palette_generation: 0,
            cache: HashMap::new(),
            request_clock: 0,
            max_entries: 128,
            request_budget_bytes: REQUEST_BUDGET_BYTES,
            request_used_bytes: 0,
            theme_caches: ThemeLookupCaches::default(),
            path_listings: PathListingCache::default(),
            raster: RasterCache {
                budget_bytes: 512 * 1024,
                ..RasterCache::default()
            },
            shared_index,
        }
    }

    /// Forks a worker from this resolver (shared index, fresh caches).
    #[must_use]
    pub fn fork_worker(&self) -> Self {
        Self::from_shared_index(
            self.packaged_root.clone(),
            self.theme_names.clone(),
            self.data_dirs.clone(),
            self.theme_generation,
            std::sync::Arc::clone(&self.shared_index),
        )
    }

    /// Sets the shared index (service seam) and adopts its canonical
    /// [`IconLookupIndex::generation`]. Cache invalidation stays in
    /// [`IconResolver::notify_theme_changed`], the single purge point.
    pub fn set_shared_index(&mut self, index: std::sync::Arc<IconLookupIndex>) {
        self.theme_generation = index.generation;
        self.shared_index = index;
    }

    /// The shared generation-scoped lookup index.
    #[must_use]
    pub fn shared_index(&self) -> &std::sync::Arc<IconLookupIndex> {
        &self.shared_index
    }

    /// Service entry point: resolves by key identity.
    pub fn prepare_key(&mut self, key: &IconKey) -> Result<Rgba8Raster, IconError> {
        self.theme_generation = key.theme_generation;
        self.palette_generation = key.palette_generation;
        match key.request.clone() {
            IconRequest::Path(path) => self.prepare_path(path, key.size),
            IconRequest::Name(name) => match key.purpose {
                IconLookupPurpose::Semantic => self.prepare_semantic(name, key.size),
                IconLookupPurpose::Application => self.prepare_application(name, key.size),
            },
        }
    }

    /// Reads XDG paths once. Theme selection remains explicit when callers use `new`.
    /// Default search order after packaged assets is Breeze then hicolor.
    #[must_use]
    pub fn from_environment(packaged_root: impl Into<PathBuf>, theme_generation: u64) -> Self {
        Self::from_environment_with_theme(packaged_root, theme_generation, None)
    }

    /// Startup entry for the Flame `iconTheme` preference (`None` = unset).
    #[must_use]
    pub fn from_environment_with_theme(
        packaged_root: impl Into<PathBuf>,
        theme_generation: u64,
        preferred: Option<&str>,
    ) -> Self {
        Self::new(
            packaged_root,
            theme_chain(preferred),
            flamewm_api::paths::XdgDirs::from_env().data_search_dirs(),
            theme_generation,
        )
    }

    /// Canonical live theme entry (startup uses the same chain via
    /// `from_environment_with_theme`). Rebuilds the shared lookup index only
    /// when the effective chain changes, then installs it with
    /// `set_shared_index` and bumps the theme generation. The index build is a
    /// directory scan: call it off the UI thread. Returns `true` on rebuild.
    pub fn set_preferred_theme(&mut self, preferred: Option<&str>) -> bool {
        let theme_names = theme_chain(preferred);
        if theme_names == self.theme_names {
            return false;
        }
        // Derive from the canonical index, not the adopted snapshot, so a
        // worker that already adopted a newer index never reuses its number.
        let generation = self.shared_index().generation.saturating_add(1);
        let index = std::sync::Arc::new(IconLookupIndex::build(
            &theme_names,
            &self.data_dirs,
            generation,
        ));
        self.theme_names = theme_names;
        self.set_shared_index(index);
        self.notify_theme_changed(generation);
        true
    }

    /// Adopts `theme_generation` and clears the generation-scoped caches once.
    /// Production callers pass the canonical [`IconLookupIndex::generation`].
    pub fn notify_theme_changed(&mut self, theme_generation: u64) {
        self.theme_generation = theme_generation;
        self.theme_caches.note_generation_bump(theme_generation);
        // Rasters are keyed by path, not by generation: an icon file replaced at the same path
        // must be decoded again under the new index.
        self.raster.clear();
    }

    /// Adopted snapshot of the canonical [`IconLookupIndex::generation`];
    /// in production it equals `shared_index().generation`.
    #[must_use]
    pub const fn theme_generation(&self) -> u64 {
        self.theme_generation
    }

    #[must_use]
    pub const fn palette_generation(&self) -> u64 {
        self.palette_generation
    }

    #[must_use]
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Estimated bytes held by theme lookup caches + bounded raster LRU.
    #[must_use]
    pub fn memory_estimate_bytes(&self) -> usize {
        self.theme_caches.memory_estimate_bytes()
            + self.path_listings.memory_estimate_bytes()
            + self.raster.memory_estimate_bytes()
            + self.request_bytes()
    }

    /// Least recently used request key (smallest stamp). Entries are only inserted
    /// after their resolve has returned, so every cached entry is idle: none is
    /// pending, and the caller already holds an owned clone of its result.
    fn oldest_request_key(&self) -> Option<CacheKey> {
        self.cache
            .iter()
            .min_by_key(|(_, entry)| entry.stamp)
            .map(|(key, _)| key.clone())
    }

    /// Removes one request entry and releases its charged bytes.
    fn remove_request(&mut self, key: &CacheKey) {
        if let Some(removed) = self.cache.remove(key) {
            self.request_used_bytes = self.request_used_bytes.saturating_sub(removed.cost);
        }
    }

    /// Evicts the least recently used requests while over the count backstop.
    /// The scan is O(`max_entries`) and runs only after a miss overflowed the bound.
    pub(super) fn enforce_request_bound(&mut self) {
        while self.cache.len() > self.max_entries {
            let Some(oldest) = self.oldest_request_key() else {
                break;
            };
            self.remove_request(&oldest);
        }
    }

    /// Hit path: refreshes the stamp in place, no key clone.
    pub(super) fn cache_get(&mut self, key: &CacheKey) -> Option<Result<Rgba8Raster, IconError>> {
        self.request_clock = self.request_clock.wrapping_add(1);
        let entry = self.cache.get_mut(key)?;
        entry.stamp = self.request_clock;
        Some(entry.result.clone())
    }

    /// Inserts a freshly resolved result, evicting LRU entries until it fits the
    /// byte budget. The new entry is charged only after eviction, so it can never
    /// evict itself. A result larger than the whole budget is not cached; the
    /// caller still receives it.
    pub(super) fn cache_put(&mut self, key: CacheKey, result: Result<Rgba8Raster, IconError>) {
        // Replacing an existing key releases its charge first, keeping the sum exact.
        self.remove_request(&key);
        let cost = key_memory(&key) + result_memory(&result) + 96;
        if cost > self.request_budget_bytes {
            return;
        }
        while self.request_used_bytes + cost > self.request_budget_bytes {
            let Some(oldest) = self.oldest_request_key() else {
                break;
            };
            self.remove_request(&oldest);
        }
        self.request_clock = self.request_clock.wrapping_add(1);
        let stamp = self.request_clock;
        self.request_used_bytes += cost;
        self.cache.insert(
            key,
            RequestEntry {
                result,
                stamp,
                cost,
            },
        );
    }

    /// Exact bytes charged to the request cache (maintained on put/evict).
    fn request_bytes(&self) -> usize {
        self.request_used_bytes
    }
}

fn key_memory(key: &CacheKey) -> usize {
    let identity = match &key.identity {
        IconRequest::Name(name) => name.len() + 32,
        IconRequest::Path(path) => path.as_os_str().len() + 32,
    };
    identity + 64
}

fn result_memory(result: &Result<Rgba8Raster, IconError>) -> usize {
    match result {
        Ok(raster) => raster.pixels.len() + 96,
        Err(_) => 96,
    }
}

impl IconResolver {
    /// Legacy entry point: application purpose (desktop `Icon=` values).
    /// Absolute names bypass theme lookup; packaged semantic assets are never
    /// consulted first.
    pub fn prepare(
        &mut self,
        request: impl Into<IconRequest>,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let request = request.into();
        match request {
            IconRequest::Path(path) => self.prepare_path(path, size),
            IconRequest::Name(name) => self.prepare_application(name, size),
        }
    }

    /// Application purpose: absolute path -> file; then freedesktop theme
    /// spec lookup across the inheritance chain; hicolor; pixmaps; fallback.
    pub fn prepare_application(
        &mut self,
        name: impl Into<String>,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let _span = flamewm_profiler::ProfilePoint::new("icon.resolve.application").start();
        let name = name.into();
        // Absolute paths bypass theme search (also without extension checks).
        if Path::new(&name).is_absolute() {
            let path = PathBuf::from(&name);
            let key = self.key(
                IconLookupPurpose::Application,
                IconRequest::Path(path.clone()),
                size,
            );
            if let Some(hit) = self.cache_get(&key) {
                return hit;
            }
            if !self.path_exists(&path) {
                return self.application_miss(None);
            }
            return self.cached_or_resolve(key, size, |resolver| {
                resolver.resolve_path_candidate(&path, IconOrigin::ExplicitPath, size)
            });
        }
        let request = IconRequest::Name(name);
        let key = self.key(IconLookupPurpose::Application, request.clone(), size);
        self.cached_or_resolve(key, size, |resolver| {
            resolver.resolve_application_name(&request, size)
        })
    }

    /// Bundled generic application glyph; never depends on installed themes.
    pub fn prepare_generic_application(
        &mut self,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let path = self.packaged_root.join(GENERIC_APPLICATION_GLYPH);
        self.cached_rasterize(&path, size, IconOrigin::PackagedFallback)
            .map_err(|error| IconError::FallbackUnavailable {
                fallback: path,
                fallback_error: Box::new(error),
                candidate_error: None,
            })
    }

    /// Semantic purpose: packaged override -> packaged breeze -> system theme
    /// -> generic fallback.
    pub fn prepare_semantic(
        &mut self,
        name: impl Into<String>,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let _span = flamewm_profiler::ProfilePoint::new("icon.resolve.semantic").start();
        let request = IconRequest::Name(name.into());
        let key = self.key(IconLookupPurpose::Semantic, request.clone(), size);
        self.cached_or_resolve(key, size, |resolver| {
            resolver.resolve_semantic_name(&request, size)
        })
    }

    pub fn prepare_name(
        &mut self,
        name: impl Into<String>,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        self.prepare_application(name, size)
    }

    pub fn prepare_path(
        &mut self,
        path: impl Into<PathBuf>,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let path = path.into();
        let key = self.key(
            IconLookupPurpose::Application,
            IconRequest::Path(path.clone()),
            size,
        );
        self.cached_or_resolve(key, size, |resolver| {
            resolver.resolve_path_candidate(&path, IconOrigin::ExplicitPath, size)
        })
    }

    fn key(&self, purpose: IconLookupPurpose, identity: IconRequest, size: IconSize) -> CacheKey {
        CacheKey {
            purpose,
            identity,
            size,
            theme_generation: self.theme_generation,
            palette_generation: self.palette_generation,
        }
    }

    fn cached_or_resolve(
        &mut self,
        key: CacheKey,
        size: IconSize,
        resolve: impl FnOnce(&mut Self) -> Result<Rgba8Raster, IconError>,
    ) -> Result<Rgba8Raster, IconError> {
        if let Some(result) = self.cache_get(&key) {
            return result;
        }
        let result = if size.physical == 0 {
            Err(IconError::InvalidSize {
                logical: size.logical,
                physical: size.physical,
            })
        } else {
            resolve(&mut *self)
        };
        // Decoded rasters are already in the raster LRU under their real path key
        // (`cached_rasterize`). The builtin glyph is never cached by path, so it
        // is recomputed only after the request-level entry misses.
        self.cache_put(key, result.clone());
        self.enforce_request_bound();
        result
    }

    fn cached_rasterize(
        &mut self,
        path: &Path,
        size: IconSize,
        origin: IconOrigin,
    ) -> Result<Rgba8Raster, RasterError> {
        // Origin is metadata, not an input to the pixels: one decode serves every
        // origin, and the hit is re-stamped with the requested origin below.
        let key = RasterKey {
            path: path.to_path_buf(),
            physical: size.physical,
        };
        if let Some(hit) = self.raster.get(&key) {
            return hit.map(|mut raster| {
                raster.origin = origin;
                raster
            });
        }
        let _r = flamewm_profiler::ProfilePoint::new("icon.rasterize").start();
        let result = rasterize_path_with_origin(path, size, origin);
        self.raster.insert(key, result.clone());
        result
    }

    /// Packaged-first probe: uncached `is_file` on purpose, so a packaged
    /// hit never builds theme candidates. Keeps the first rasterise error.
    fn probe_packaged(
        &mut self,
        candidate: &Candidate,
        size: IconSize,
        candidate_error: &mut Option<RasterError>,
    ) -> Option<Rgba8Raster> {
        if !candidate.path.is_file() {
            return None;
        }
        match self.cached_rasterize(&candidate.path, size, candidate.origin) {
            Ok(raster) => Some(raster),
            Err(error) => {
                if candidate_error.is_none() {
                    *candidate_error = Some(error);
                }
                None
            }
        }
    }

    pub(crate) fn path_exists(&mut self, path: &Path) -> bool {
        let generation = self.theme_generation;
        if let Some(hit) = self.theme_caches.cached_exists(path, generation) {
            return hit;
        }
        let exists = self
            .path_listings
            .contains(path, generation)
            .unwrap_or_else(|| path.is_file());
        self.theme_caches.store_exists(path, generation, exists);
        exists
    }

    fn resolve_path_candidate(
        &mut self,
        path: &Path,
        origin: IconOrigin,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let mut candidate_error = None;
        if self.path_exists(path) {
            match self.cached_rasterize(path, size, origin) {
                Ok(raster) => return Ok(raster),
                Err(error) => candidate_error = Some(error),
            }
        }
        self.generic_fallback(size, candidate_error)
    }

    fn resolve_application_name(
        &mut self,
        request: &IconRequest,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        let IconRequest::Name(name) = request else {
            return self.application_miss(None);
        };
        for candidate_name in application_icon_names(name) {
            let candidate_request = IconRequest::Name(candidate_name);
            let candidates = self.theme_candidates(&candidate_request, size);
            if let Ok(raster) = self.resolve_application_candidates(&candidates, size) {
                return Ok(raster);
            }
        }
        self.application_miss(None)
    }

    fn resolve_semantic_name(
        &mut self,
        request: &IconRequest,
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        // Packaged-first: probe packaged candidates before enumerating the
        // theme chain, so a packaged hit never builds thousands of theme
        // candidate paths (each a cached stat call on first use).
        if let IconRequest::Name(name) = request {
            let packaged = self.packaged_candidates(name);
            let mut candidate_error: Option<RasterError> = None;
            for candidate in &packaged {
                if let Some(raster) = self.probe_packaged(candidate, size, &mut candidate_error) {
                    return Ok(raster);
                }
            }
            let candidates = self.theme_candidates(request, size);
            return self.resolve_candidates(&candidates, size, candidate_error);
        }
        self.resolve_candidates(&[], size, None)
    }

    fn resolve_application_candidates(
        &mut self,
        candidates: &[Candidate],
        size: IconSize,
    ) -> Result<Rgba8Raster, IconError> {
        // Application misses are transparent slots, never the brand logo.
        let mut candidate_error: Option<RasterError> = None;
        for candidate in candidates {
            if !self.path_exists(&candidate.path) {
                continue;
            }
            match self.cached_rasterize(&candidate.path, size, candidate.origin) {
                // A candidate that rasterises fully transparent (e.g. an SVG
                // whose artwork falls outside the requested box) is not an
                // icon: keep searching so a later pixmap candidate can win.
                Ok(raster) if raster_has_visible_pixels(&raster) => return Ok(raster),
                Ok(_) => {}
                Err(error) => {
                    if candidate_error.is_none() {
                        candidate_error = Some(error);
                    }
                }
            }
        }
        self.application_miss(candidate_error)
    }

    /// Application miss: transparent empty contract. The shell renders a
    /// transparent slot; brand artwork stays reserved for explicit flame
    /// brand requests (`prepare_path`).
    fn application_miss(
        &mut self,
        candidate_error: Option<RasterError>,
    ) -> Result<Rgba8Raster, IconError> {
        let fallback = self.packaged_root.join("transparent-slot");
        let fallback_error = RasterError::Io {
            path: fallback.clone(),
            message: "application icon miss: transparent slot, brand fallback suppressed"
                .to_owned(),
        };
        Err(IconError::FallbackUnavailable {
            fallback,
            fallback_error: Box::new(fallback_error),
            candidate_error: candidate_error.map(Box::new),
        })
    }

    fn resolve_candidates(
        &mut self,
        candidates: &[Candidate],
        size: IconSize,
        mut candidate_error: Option<RasterError>,
    ) -> Result<Rgba8Raster, IconError> {
        for candidate in candidates {
            // Packaged hits probe the FS directly so a packaged icon never
            // pays thousands of stat calls for theme candidates enumerated
            // after it. `path_exists` caching still covers theme probes.
            if candidate.origin == IconOrigin::PackagedBreeze {
                if let Some(raster) = self.probe_packaged(candidate, size, &mut candidate_error) {
                    return Ok(raster);
                }
                continue;
            }
            if !self.path_exists(&candidate.path) {
                continue;
            }
            match self.cached_rasterize(&candidate.path, size, candidate.origin) {
                Ok(raster) => return Ok(raster),
                Err(error) => {
                    if candidate_error.is_none() {
                        candidate_error = Some(error);
                    }
                }
            }
        }
        self.generic_fallback(size, candidate_error)
    }

    fn generic_fallback(
        &mut self,
        size: IconSize,
        candidate_error: Option<RasterError>,
    ) -> Result<Rgba8Raster, IconError> {
        let fallback = self.packaged_root.join(GENERIC_FALLBACK);
        match self.cached_rasterize(&fallback, size, IconOrigin::PackagedFallback) {
            Ok(mut raster) => {
                raster.fallback_reason = candidate_error;
                Ok(raster)
            }
            Err(fallback_error) => {
                // The packaged glyph is missing or unreadable (broken install): never leave
                // the UI blank. Report once and return a generated neutral rounded square.
                static REPORTED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    eprintln!(
                        "flamewm: packaged icon fallback {} unavailable ({fallback_error}); \
                         using a generated glyph. Application icons without an installed theme \
                         degrade to a plain square",
                        fallback.display()
                    );
                }
                let mut raster = builtin_glyph(size.physical.max(1));
                raster.source = fallback.to_string_lossy().into_owned().into();
                raster.fallback_reason = Some(fallback_error);
                Ok(raster)
            }
        }
    }

    /// Normal application lookup: memory-only shared index in frozen
    /// precedence (global exact-size first, then per-theme best, then
    /// pixmaps). Explicit extensions are normalized by the index (no second
    /// ext appended), so `foo.png` and `foo` resolve to the same record.
    fn packaged_candidates(&self, name: &str) -> Vec<Candidate> {
        let mut candidates = Vec::new();
        if matches!(name, "flamewm" | "flamewm-icon") {
            candidates.push(Candidate {
                path: self.packaged_root.join("assets/web/flamewm-icon.svg"),
                origin: IconOrigin::PackagedFlame,
            });
        }
        if valid_icon_name(name) {
            candidates.push(Candidate {
                path: self
                    .packaged_root
                    .join("assets/web/breeze")
                    .join(format!("{name}.svg")),
                origin: IconOrigin::PackagedBreeze,
            });
        }
        candidates
    }

    /// Installed theme file for `name` nearest `size` pixels, for callers that recolour it themselves.
    #[must_use]
    pub fn theme_icon_path(&self, name: &str, size: u32) -> Option<PathBuf> {
        self.theme_candidates(&IconRequest::name(name), IconSize::new(size, size))
            .into_iter()
            .map(|candidate| candidate.path)
            .find(|path| path.is_file())
    }

    /// Semantic theme tail: reuses the same frozen shared-index order as
    /// normal application lookup (explicit-ext aware, pixmaps included).
    /// Packaged overrides are probed separately in `resolve_semantic_name`.
    fn theme_candidates(&self, request: &IconRequest, size: IconSize) -> Vec<Candidate> {
        let name = match request {
            IconRequest::Name(name) => name.as_str(),
            IconRequest::Path(_) => return Vec::new(),
        };
        if !valid_icon_name(name) {
            return Vec::new();
        }
        self.shared_index
            .candidates(name, size.physical)
            .iter()
            .map(|path| Candidate {
                path: path.clone(),
                origin: IconOrigin::SystemTheme,
            })
            .collect()
    }
}
