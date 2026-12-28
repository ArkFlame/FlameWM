//! Native Open With choices. XDG owns associations; `FlameWM` owns the chooser UI.
//! Discovery and `xdg-mime` calls run on a dedicated worker, never the UI thread.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use flamewm_api::applications::ApplicationLaunchOptions;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use flamewm_applications::{ApplicationCatalog, DesktopEntry};
use flamewm_integrations_linux::icons::{IconResolver, IconSize};
use flamewm_settings_core::xdg_applications::{ApplicationSettings, detect_mime};

pub const CHOICE_ROWS: usize = 6;

/// Monotonic discovery generation. The chooser keeps the value it was built
/// with, so a result from an older discovery can be recognized and dropped.
static DISCOVERY_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Section a chooser row belongs to. The default app comes first, then the
/// MIME-associated apps, then every other installed app behind "More apps".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChoiceGroup {
    Default,
    Suggested,
    More,
}

impl ChoiceGroup {
    pub fn title(self) -> &'static str {
        match self {
            Self::Default => "Default app",
            Self::Suggested => "Suggested apps",
            Self::More => "More apps",
        }
    }
}

/// The two chooser intents. `Open` never writes an association; `AlwaysOpen`
/// is the explicit consent that persists the default before launching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChooserAction {
    Open,
    AlwaysOpen,
}

/// One in-flight chooser action. The accepted candidate is identified by its
/// stable desktop id, never by row index, so a reordered or icon-updated list
/// cannot retarget an accepted action.
#[derive(Clone, Debug)]
pub struct ChooserIntent {
    pub action: ChooserAction,
}

/// Straight RGBA8 application icon for one chooser row, decoded lazily for visible rows.
#[derive(Clone, Debug)]
pub struct ChoiceIcon {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

pub const CHOICE_ICON_SIZE: u32 = 24;

/// Everything the chooser icon worker needs to resolve one row without
/// borrowing the chooser: the stable desktop id, the desktop entry's icon
/// name, the requested edge and the theme generation the request was made
/// under. The worker rebuilds the same resolver input from these fields.
#[derive(Clone, Debug)]
pub struct ChoiceIconRequest {
    pub desktop_id: String,
    pub icon_name: String,
    pub edge: u32,
    pub generation: u64,
    /// Resolver input captured at discovery, so the worker builds the same
    /// theme index without borrowing the chooser.
    pub packaged_root: PathBuf,
}

/// Result of asking the chooser for one row icon. `Ready(None)` is a cached
/// miss (the row stays text-only); `Pending` is already in flight and must not
/// be requested again; `Request` was just marked pending and must be sent to
/// the chooser worker.
#[derive(Clone, Debug)]
pub enum ChoiceIconState {
    Ready(Option<ChoiceIcon>),
    Pending,
    Request(ChoiceIconRequest),
}

/// Byte budget for the rasters one chooser keeps resolved. A 24x24 RGBA8 row
/// costs 2304 bytes, so the budget holds hundreds of rows: scrolling back is a
/// cache hit, while an unbounded catalog is never decoded or retained.
pub const CHOICE_ICON_BUDGET_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct AppChoice {
    pub entry: DesktopEntry,
    pub associated: bool,
    pub is_default: bool,
    /// Icon name/id from the desktop entry. The raster is resolved lazily, only
    /// for rows projection actually shows; discovery never decodes an icon.
    pub icon_name: String,
}

/// Cache identity for one resolved chooser icon. A theme switch changes the
/// generation, so a stale raster is never shown for a new theme.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ChoiceIconKey {
    desktop_id: String,
    theme_generation: u64,
}

struct ChoiceIconSlot {
    icon: Option<ChoiceIcon>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct ChoiceIconCache {
    theme_generation: u64,
    slots: HashMap<ChoiceIconKey, ChoiceIconSlot>,
    /// Keys sent to the chooser worker and not answered yet. Projection sees a
    /// frame per row, so this is what stops a cold page from queueing the same
    /// decode every frame.
    pending: HashSet<ChoiceIconKey>,
    bytes: usize,
    clock: u64,
}

impl std::fmt::Debug for ChoiceIconCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChoiceIconCache")
            .field("theme_generation", &self.theme_generation)
            .field("slots", &self.slots.len())
            .field("pending", &self.pending.len())
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

impl AppChoice {
    pub fn group(&self) -> ChoiceGroup {
        if self.is_default {
            ChoiceGroup::Default
        } else if self.associated {
            ChoiceGroup::Suggested
        } else {
            ChoiceGroup::More
        }
    }
}

#[derive(Debug)]
pub struct OpenWithChooser {
    /// Immutable target snapshot: the file, its detected MIME type and the
    /// discovery generation that produced this chooser.
    pub path: PathBuf,
    pub mime: String,
    pub generation: u64,
    /// Packaged icon root captured at discovery so projection can build the
    /// shared resolver without repeating the environment lookup.
    packaged_root: PathBuf,
    /// Lazily resolved row icons. Interior mutability keeps projection's
    /// `&self` signature; the chooser is only touched from one thread at a
    /// time, and dropping the chooser drops the cache (close cancellation).
    icons: Mutex<ChoiceIconCache>,
    pub apps: Vec<AppChoice>,
    pub show_all: bool,
    pub page: usize,
    pub selected: Option<usize>,
    /// One owner for the in-flight intent; blocks a duplicate of the same
    /// action while allowing the other action to supersede it.
    pub pending: Option<ChooserIntent>,
}

impl OpenWithChooser {
    pub fn matching_count(&self) -> usize {
        self.apps
            .iter()
            .filter(|app| self.show_all || app.associated)
            .count()
    }
    pub fn page_count(&self) -> usize {
        self.matching_count().div_ceil(CHOICE_ROWS).max(1)
    }
    /// Visible row indices in section order: default, suggested, more.
    fn visible_indices(&self) -> Vec<usize> {
        let mut visible = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| self.show_all || app.associated)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        visible.sort_by_key(|&index| (self.apps[index].group(), index));
        visible
    }
    pub fn page_choices(&self) -> Vec<(usize, &AppChoice)> {
        self.visible_indices()
            .into_iter()
            .skip(self.page.saturating_mul(CHOICE_ROWS))
            .take(CHOICE_ROWS)
            .map(|index| (index, &self.apps[index]))
            .collect()
    }
    /// Looks one row up without decoding anything on the UI thread. Projection
    /// calls this only for the rows it is about to bind; a cold row is marked
    /// pending and returned as a request for the existing chooser worker, so a
    /// second frame cannot queue the same decode again.
    pub fn icon_state(&self, index: usize) -> ChoiceIconState {
        let Some(app) = self.apps.get(index) else {
            return ChoiceIconState::Ready(None);
        };
        let mut cache = self.icons.lock().unwrap_or_else(PoisonError::into_inner);
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        let key = ChoiceIconKey {
            desktop_id: app.entry.id().as_str().to_owned(),
            theme_generation: cache.theme_generation,
        };
        if let Some(slot) = cache.slots.get_mut(&key) {
            slot.used = clock;
            return ChoiceIconState::Ready(slot.icon.clone());
        }
        if cache.pending.contains(&key) {
            return ChoiceIconState::Pending;
        }
        cache.pending.insert(key);
        ChoiceIconState::Request(ChoiceIconRequest {
            desktop_id: app.entry.id().as_str().to_owned(),
            icon_name: app.icon_name.clone(),
            edge: CHOICE_ICON_SIZE,
            generation: cache.theme_generation,
            packaged_root: self.packaged_root.clone(),
        })
    }

    /// Applies one worker raster only to the generation that requested it.
    /// `false` means the chooser cache moved on (theme switch or dismissal), so
    /// the result is dropped instead of poisoning a newer generation.
    pub fn apply_icon(
        &self,
        desktop_id: &str,
        edge: u32,
        generation: u64,
        icon: Option<ChoiceIcon>,
    ) -> bool {
        let mut cache = self.icons.lock().unwrap_or_else(PoisonError::into_inner);
        if generation != cache.theme_generation {
            return false;
        }
        let key = ChoiceIconKey {
            desktop_id: desktop_id.to_owned(),
            theme_generation: generation,
        };
        cache.pending.remove(&key);
        if edge != CHOICE_ICON_SIZE {
            return false;
        }
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        let bytes = icon.as_ref().map_or(0, |icon| icon.pixels.len());
        while cache.bytes.saturating_add(bytes) > CHOICE_ICON_BUDGET_BYTES {
            let Some(oldest) = cache
                .slots
                .iter()
                .min_by_key(|(_, slot)| slot.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = cache.slots.remove(&oldest) {
                cache.bytes = cache.bytes.saturating_sub(removed.bytes);
            }
        }
        cache.bytes = cache.bytes.saturating_add(bytes);
        cache.slots.insert(
            key,
            ChoiceIconSlot {
                icon,
                bytes,
                used: clock,
            },
        );
        true
    }

    /// Clears the pending marker when the request never reached the worker, so
    /// the next frame can retry instead of waiting forever.
    pub fn icon_request_failed(&self, desktop_id: &str, generation: u64) {
        let mut cache = self.icons.lock().unwrap_or_else(PoisonError::into_inner);
        cache.pending.remove(&ChoiceIconKey {
            desktop_id: desktop_id.to_owned(),
            theme_generation: generation,
        });
    }

    /// Purges resolved icons when the icon theme generation changes, matching
    /// the shared resolver's single purge point. A stale generation can never
    /// serve an old raster.
    pub fn set_icon_theme_generation(&self, generation: u64) {
        let mut cache = self.icons.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.theme_generation == generation {
            return;
        }
        cache.theme_generation = generation;
        cache.slots.clear();
        cache.pending.clear();
        cache.bytes = 0;
    }

    /// The visible page plus the first row of the next page, from one ordering
    /// pass. Projection requests the overscan row so a page step is a cache hit,
    /// without re-sorting the catalog a second time per frame.
    pub fn page_choices_with_overscan(&self) -> (Vec<(usize, &AppChoice)>, Option<usize>) {
        let mut visible = self.visible_indices().into_iter();
        let start = self.page.saturating_mul(CHOICE_ROWS);
        let page = visible
            .by_ref()
            .skip(start)
            .take(CHOICE_ROWS)
            .map(|index| (index, &self.apps[index]))
            .collect();
        (page, visible.next())
    }

    pub fn selected_choice(&self) -> Option<&AppChoice> {
        self.selected.and_then(|index| self.apps.get(index))
    }
    /// Counts per section for the nonselectable section summary. A zero count
    /// keeps that section out of the summary (for example no valid default).
    pub fn group_counts(&self) -> [(ChoiceGroup, usize); 3] {
        let mut counts = [
            (ChoiceGroup::Default, 0),
            (ChoiceGroup::Suggested, 0),
            (ChoiceGroup::More, 0),
        ];
        for app in &self.apps {
            let group = app.group();
            if group == ChoiceGroup::More && !self.show_all {
                continue;
            }
            for (kind, count) in &mut counts {
                if *kind == group {
                    *count += 1;
                    break;
                }
            }
        }
        counts
    }
    /// Records an intent unless the same action is already in flight.
    pub fn begin_intent(&mut self, action: ChooserAction) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.action == action)
        {
            return false;
        }
        self.pending = Some(ChooserIntent { action });
        true
    }
    pub fn finish_intent(&mut self, action: ChooserAction) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.action == action)
        {
            self.pending = None;
        }
    }
    pub fn select_visible(&mut self, slot: usize) {
        let index = self.page_choices().get(slot).map(|(index, _)| *index);
        if let Some(index) = index {
            self.selected = Some(index);
        }
    }
    pub fn show_every_app(&mut self) {
        self.show_all = !self.show_all;
        self.page = 0;
        // `selected` indexes the unfiltered list; guard it so a stale choice cannot panic.
        if self.selected.is_some_and(|index| {
            self.apps
                .get(index)
                .is_some_and(|app| !self.show_all && !app.associated)
        }) {
            self.selected = self.apps.iter().position(|choice| choice.associated);
        }
    }
}

#[cfg(test)]
pub fn desktop_supports_mime(source: &str, mime: &str) -> bool {
    let mut in_desktop_entry = false;
    for line in source.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
        } else if in_desktop_entry
            && !line.starts_with('#')
            && let Some(types) = line.strip_prefix("MimeType=")
        {
            return types.split(';').any(|value| value.trim() == mime);
        }
    }
    false
}

/// The MIME Apps spec distinguishes the association list from the default-app
/// lookup. Desktop-specific files only supply defaults; only generic
/// mimeapps.list files can add/remove associations.
#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
struct AssociationChanges {
    added: Vec<String>,
    removed: Vec<String>,
}

#[cfg(test)]
/// Largest `.desktop` or `mimeapps.list` read for association lookups. Files are user-writable, so
/// a multi-gigabyte file must not be pulled into memory on every association query.
const MAX_ASSOCIATION_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[cfg(test)]
/// Reads at most [`MAX_ASSOCIATION_FILE_BYTES`] of a regular file as text; `None` otherwise.
fn read_association_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_ASSOCIATION_FILE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

#[cfg(test)]
fn parse_association_changes(text: &str, mime: &str) -> AssociationChanges {
    let mut changes = AssociationChanges::default();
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
                .filter(|id| id.ends_with(".desktop") && !id.contains('/'))
                .map(str::to_owned),
        );
    }
    changes
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct AssociationLayer {
    mimeapps: PathBuf,
    applications: Option<PathBuf>,
}

/// Returns desktop IDs in association preference order. A higher-priority
/// Removed entry suppresses a lower-priority declared MIME type; a lower-
/// priority rule cannot override a higher-priority desktop file.
#[cfg(test)]
fn associated_ids(
    entries: &[DesktopEntry],
    mime: &str,
    layers: &[AssociationLayer],
) -> Vec<String> {
    let owners = entries
        .iter()
        .map(|entry| {
            layers.iter().position(|layer| {
                layer
                    .applications
                    .as_ref()
                    .is_some_and(|dir| entry.path().starts_with(dir))
            })
        })
        .collect::<Vec<_>>();
    let by_id = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.id().as_str(), index))
        .collect::<HashMap<_, _>>();
    let mut accepted = Vec::new();
    let mut seen = HashSet::new();
    let mut removed = HashSet::new();
    let mut declared = Vec::with_capacity(entries.len());
    for entry in entries {
        let supports = read_association_file(entry.path())
            .is_some_and(|text| desktop_supports_mime(&text, mime));
        declared.push(supports);
    }
    for (layer_index, layer) in layers.iter().enumerate() {
        let rules = read_association_file(&layer.mimeapps)
            .map(|text| parse_association_changes(&text, mime))
            .unwrap_or_default();
        for id in &rules.added {
            let Some(&index) = by_id.get(id.as_str()) else {
                continue;
            };
            if owners[index].is_some_and(|owner| owner < layer_index) {
                continue;
            }
            if !removed.contains(id) && seen.insert(id.clone()) {
                accepted.push(id.clone());
            }
        }
        for id in rules.removed {
            let Some(&index) = by_id.get(id.as_str()) else {
                continue;
            };
            if owners[index].is_some_and(|owner| owner < layer_index) {
                continue;
            }
            removed.insert(id);
        }
        for (index, entry) in entries.iter().enumerate() {
            if owners[index] == Some(layer_index) && declared[index] {
                let id = entry.id().as_str();
                if !removed.contains(id) && seen.insert(id.to_owned()) {
                    accepted.push(id.to_owned());
                }
            }
        }
    }
    // Unexpected application directories: keep their declared MIME handlers.
    for (index, entry) in entries.iter().enumerate() {
        if owners[index].is_none() && declared[index] {
            let id = entry.id().as_str();
            if !removed.contains(id) && seen.insert(id.to_owned()) {
                accepted.push(id.to_owned());
            }
        }
    }
    accepted
}

/// True when at least one pixel of a straight RGBA8 raster would be painted. The theme resolver
/// answers a miss with a transparent slot; binding that raster would leave an empty square in the
/// chooser row, so a blank raster is treated exactly like a missing icon.
pub fn visible_raster(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] >= 8)
}

/// Application icon raster for a chooser row. Brand marks, blank theme slots and misses yield `None`,
/// so the row stays text-only instead of showing an empty icon box.
pub fn resolve_choice_icon(
    resolver: &mut IconResolver,
    name: &str,
    edge: u32,
) -> Option<ChoiceIcon> {
    if name.is_empty() {
        return None;
    }
    let size = IconSize::new(edge, edge);
    let raster = resolver.prepare_name(name, size).ok()?;
    if raster.source.ends_with("flamewm-icon.svg") || raster.source.ends_with("flamewm-start.svg") {
        return None;
    }
    if !visible_raster(&raster.pixels) {
        return None;
    }
    Some(ChoiceIcon {
        width: raster.width,
        height: raster.height,
        pixels: Arc::new(raster.pixels.to_vec()),
    })
}

/// One file's XDG lookup (MIME type, default handler) plus the catalog once it has been read.
/// `open_with_default` hands its lookup to the chooser for the same path, so the request that
/// falls back to Open With does not query `xdg-mime` or walk the catalog a second time.
#[derive(Clone)]
struct FileLookup {
    path: PathBuf,
    mime: String,
    default: String,
    catalog: Option<Arc<ApplicationCatalog>>,
    at: Instant,
}

/// Lifetime of an unclaimed handoff. Longer requests re-query XDG, so a default changed meanwhile is seen.
const LOOKUP_HANDOFF: Duration = Duration::from_secs(5);
static LAST_LOOKUP: Mutex<Option<FileLookup>> = Mutex::new(None);

fn remember_lookup(slot: &Mutex<Option<FileLookup>>, lookup: FileLookup) {
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(lookup);
}

/// Claims the handoff in `slot`. The slot is always cleared, so a handoff serves one chooser at most.
fn take_lookup(slot: &Mutex<Option<FileLookup>>, path: &Path) -> Option<FileLookup> {
    let taken = slot.lock().unwrap_or_else(PoisonError::into_inner).take()?;
    (taken.path.as_path() == path && taken.at.elapsed() < LOOKUP_HANDOFF).then_some(taken)
}

fn query_file(path: &Path) -> Result<FileLookup, String> {
    let mime = detect_mime(path).map_err(|error| error.to_string())?;
    let default = if mime.is_empty() {
        String::new()
    } else {
        ApplicationSettings::from_environment()
            .and_then(|settings| settings.default_application(&mime))
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    Ok(FileLookup {
        path: path.to_path_buf(),
        mime,
        default,
        catalog: None,
        at: Instant::now(),
    })
}

fn file_catalog(lookup: &mut FileLookup) -> Result<Arc<ApplicationCatalog>, String> {
    if let Some(catalog) = &lookup.catalog {
        return Ok(Arc::clone(catalog));
    }
    let catalog = ApplicationCatalog::discover_file_handlers()
        .map_err(|error| format!("Application catalog unavailable: {error}"))?;
    lookup.catalog = Some(Arc::clone(&catalog));
    Ok(catalog)
}

/// Program an `Exec=` line launches: its first token, unwrapping a leading
/// `env` (and any `VAR=value` assignments after it) and surrounding quotes.
fn exec_program(exec: &str) -> Option<String> {
    // Quote-aware tokenizing: a launcher path may contain spaces when quoted.
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = exec.chars();
    while let Some(char) = chars.next() {
        match char {
            '\\' if quoted => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            '"' => quoted = !quoted,
            char if char.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            char => current.push(char),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    let mut tokens = tokens.into_iter();
    let first = tokens.next()?;
    if first != "env" {
        return Some(first);
    }
    tokens.find(|token| !token.contains('=') && !token.starts_with('-'))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Whether `program` resolves to a runnable file: absolute/relative paths
/// directly, bare names through `PATH`. A desktop entry catalogued without a
/// usable `TryExec` otherwise shows up here and only fails when launched.
fn program_available(program: &str, path_cache: &mut HashMap<String, bool>) -> bool {
    *path_cache.entry(program.to_owned()).or_insert_with(|| {
        if program.contains('/') {
            is_executable_file(Path::new(program))
        } else {
            std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| {
                    let candidate = if dir.as_os_str().is_empty() {
                        PathBuf::from(program)
                    } else {
                        dir.join(program)
                    };
                    is_executable_file(&candidate)
                })
            })
        }
    })
}

pub fn discover(
    path: PathBuf,
    packaged_root: &Path,
    theme_generation: u64,
) -> Result<OpenWithChooser, String> {
    let mut lookup = match take_lookup(&LAST_LOOKUP, &path) {
        Some(lookup) => lookup,
        None => query_file(&path)?,
    };
    if lookup.mime.is_empty() {
        return Err("Cannot determine file MIME type".into());
    }
    let default = lookup.default.clone();
    let catalog = file_catalog(&mut lookup)?;
    let settings = ApplicationSettings::from_environment()
        .map_err(|error| format!("Application settings unavailable: {error}"))?;
    let order = settings
        .installed_handlers(&lookup.mime)
        .map_err(|error| format!("MIME handlers unavailable: {error}"))?
        .into_iter()
        .map(|handler| handler.id)
        .collect::<Vec<_>>();
    let positions = order
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect::<HashMap<_, _>>();
    // One row per desktop id and per launchable program: duplicated rows for
    // the same entry (or a second entry launching the same command under the
    // same name) only clutter the chooser, so the first row in catalog
    // precedence order wins. Entries whose program is gone are dropped here
    // instead of failing after the user picks them.
    let mut seen_ids = HashSet::new();
    let mut seen_launches = HashSet::new();
    let mut program_cache = HashMap::new();
    let mut apps = catalog
        .entries()
        .iter()
        .filter(|entry| {
            let program = exec_program(entry.exec());
            program
                .as_deref()
                .is_some_and(|program| program_available(program, &mut program_cache))
                && seen_ids.insert(entry.id().as_str().to_owned())
                && seen_launches.insert((
                    entry.exec().trim().to_owned(),
                    entry.name().trim().to_lowercase(),
                ))
        })
        .map(|entry| {
            // An explicit user-selected default should remain visible even when the
            // third-party launcher omitted MimeType= (xdg-mime only writes defaults).
            let is_default = entry.id().as_str() == default;
            let associated = is_default || positions.contains_key(entry.id().as_str());
            AppChoice {
                associated,
                is_default,
                icon_name: entry.icon().to_owned(),
                entry: entry.clone(),
            }
        })
        .collect::<Vec<_>>();
    // sort_by_cached_key builds each component once per app: the old comparator lowercased both
    // names on every comparison. The key encodes the same order (default first, installed handler
    // order, folded name, id), and the sort is stable like the comparator it replaces.
    apps.sort_by_cached_key(|app| {
        let position = positions
            .get(app.entry.id().as_str())
            .map_or((1_usize, 0_usize), |&index| (0, index));
        (
            !app.is_default,
            position,
            app.entry.name().to_lowercase(),
            app.entry.id().as_str().to_owned(),
        )
    });
    let selected = apps.iter().position(|app| app.associated);
    let show_all = selected.is_none();
    let selected = selected.or_else(|| (!apps.is_empty()).then_some(0));
    let chooser = OpenWithChooser {
        path,
        mime: lookup.mime,
        generation: DISCOVERY_GENERATION
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1),
        packaged_root: packaged_root.to_path_buf(),
        icons: Mutex::default(),
        apps,
        show_all,
        page: 0,
        selected,
        pending: None,
    };
    // The cache starts at the generation that built this chooser, so a theme
    // switch while discovery ran can never serve a raster from the old theme.
    chooser.set_icon_theme_generation(theme_generation);
    Ok(chooser)
}

/// Convert an absolute local pathname to an RFC 8089 file URI for %u/%U.
/// The normal %f/%F case continues to receive the literal path.
pub fn local_file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    format!(
        "file://{}",
        flamewm_api::uri::percent_encode_path(path.as_os_str().as_bytes())
    )
}

/// Reports whether an Exec line has a real file field code, and whether any such code needs a URI.
/// `%%` is an escaped literal percent sign, so the character after it is not a field code:
/// a substring search would mistake `%%f` for `%f` and pass a literal `%f` to the application.
fn exec_file_codes(exec: &str) -> (bool, bool) {
    let mut chars = exec.chars();
    let (mut any, mut needs_uri) = (false, false);
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        match chars.next() {
            Some('f' | 'F') => any = true,
            Some('u' | 'U') => {
                any = true;
                needs_uri = true;
            }
            _ => {}
        }
    }
    (any, needs_uri)
}

pub fn launch(entry: &DesktopEntry, path: &Path) -> Result<(), String> {
    let (has_file_code, needs_uri) = exec_file_codes(entry.exec());
    if !has_file_code {
        return Err("This application has no file argument in its desktop launcher".into());
    }
    // The existing shared .desktop launcher handles quoting and field codes;
    // never execute an arbitrary desktop Exec line through a shell.
    let target = if needs_uri {
        local_file_uri(path)
    } else {
        path.to_str()
            .ok_or("This file path is not valid UTF-8 and cannot be passed to the application")?
            .to_owned()
    };
    let options = ApplicationLaunchOptions {
        uris: vec![target],
        extra_args: vec![],
    };
    // The file-handler view shares the process-wide in-flight owner: only a
    // second launch of the same app for the same target is coalesced. Opening
    // the same app on a different file is an independent operation.
    // A handler that rejects the file and exits at once is reported under the file's name.
    let file_name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    flamewm_applications::shared_application_catalog()
        .launch_coalesced_target(entry.id(), path, || entry.launch_file(&options, &file_name))
        .unwrap_or(Ok(()))
        .map_err(|error| error.to_string())
}

/// Opens a file with its XDG default application (mimeapps.list via the settings facade). Returns `Ok(false)` when
/// no default is configured or its desktop entry is missing, so the caller asks the user instead.
/// Never falls back to a browser.
pub fn open_with_default(path: &Path) -> Result<bool, String> {
    let mut lookup = query_file(path)?;
    let default = lookup.default.clone();
    let result = if default.is_empty() {
        Ok(false)
    } else {
        file_catalog(&mut lookup).and_then(|catalog| {
            match catalog
                .entries()
                .iter()
                .find(|entry| entry.id().as_str() == default)
            {
                Some(entry) => launch(entry, path).map(|()| true),
                None => Ok(false),
            }
        })
    };
    // Only a fall-back to the chooser needs the lookup again; a launch or an error leaves nothing behind.
    if matches!(result, Ok(false)) {
        remember_lookup(&LAST_LOOKUP, lookup);
    }
    result
}

pub fn set_default(mime: &str, desktop_id: &str) -> Result<(), String> {
    if mime.is_empty() || !desktop_id.ends_with(".desktop") {
        return Err("Invalid MIME default request".into());
    }
    ApplicationSettings::from_environment()
        .and_then(|settings| settings.set_default_application(mime, desktop_id))
        .map_err(|error| format!("Cannot save MIME default: {error}"))
}

/// Effective XDG default handler for `mime`; an empty string means none is set.
pub fn effective_default(mime: &str) -> Result<String, String> {
    if mime.is_empty() {
        return Err("No MIME type was detected".into());
    }
    ApplicationSettings::from_environment()
        .and_then(|settings| settings.default_application(mime))
        .map(Option::unwrap_or_default)
        .map_err(|error| format!("Cannot resolve MIME default: {error}"))
}

/// Revalidates the immutable target snapshot and the chosen handler at action
/// time: the file still exists, still has the detected MIME type, the desktop
/// entry is still installed and plausibly handles that type. Returns the fresh
/// entry so the launch uses current data instead of the discovery snapshot.
pub fn revalidate_target(
    path: &Path,
    mime: &str,
    desktop_id: &str,
) -> Result<DesktopEntry, String> {
    if !path.exists() {
        return Err("the file no longer exists".into());
    }
    let current = detect_mime(path).map_err(|error| error.to_string())?;
    if !current.eq_ignore_ascii_case(mime) {
        return Err(format!("the file is now {current}, not {mime}"));
    }
    let catalog = ApplicationCatalog::discover_file_handlers()
        .map_err(|error| format!("application catalog unavailable: {error}"))?;
    let entry = catalog
        .entries()
        .iter()
        .find(|entry| entry.id().as_str() == desktop_id)
        .cloned()
        .ok_or_else(|| format!("{desktop_id} is no longer installed"))?;
    // Discovery marks a row associated through the canonical XDG association
    // source (MIME lineage plus Added/Removed Associations), so validation uses
    // that same source instead of the entry's exact MimeType= list. The catalog
    // lookup above still requires the desktop entry to be installed.
    let associated = ApplicationSettings::from_environment()
        .and_then(|settings| settings.installed_handlers(mime))
        .map_err(|error| format!("MIME handlers unavailable: {error}"))?
        .iter()
        .any(|handler| handler.id.as_str() == desktop_id);
    // An explicitly selected default may lack MimeType= (xdg-mime only writes
    // defaults), so accept it as a handler even without the declaration.
    if !associated && effective_default(mime).ok().as_deref() != Some(desktop_id) {
        return Err(format!("{} does not handle {mime}", entry.name()));
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn association_reads_refuse_directories_and_missing_files() {
        let dir = std::env::temp_dir().join(format!("flamewm-mime-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(read_association_file(&dir).is_none());
        assert!(read_association_file(&dir.join("missing.list")).is_none());
        fs::write(dir.join("mimeapps.list"), b"[Default Applications]\n").unwrap();
        assert!(read_association_file(&dir.join("mimeapps.list")).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transparent_icon_rasters_are_not_bound() {
        // Straight RGBA8: any pixel at/above the visibility floor counts, an all-transparent raster does not.
        assert!(!visible_raster(&[]));
        assert!(!visible_raster(&[0xff, 0xff, 0xff, 0, 0, 0, 0, 7]));
        assert!(visible_raster(&[0, 0, 0, 0, 0x20, 0x20, 0x20, 255]));
        // Trailing bytes that do not form a pixel are ignored rather than treated as alpha.
        assert!(!visible_raster(&[0, 0, 0]));
    }

    #[test]
    fn desktop_mime_field_must_be_in_main_group_and_exact() {
        let source = "[Other]\nMimeType=text/plain;\n[Desktop Entry]\nName=Editor\nMimeType=text/html;text/plain;\n[Desktop Action Edit]\nMimeType=application/pdf;\n";
        assert!(desktop_supports_mime(source, "text/plain"));
        assert!(!desktop_supports_mime(source, "text/pla"));
        assert!(!desktop_supports_mime(source, "application/pdf"));
    }

    #[test]
    fn percent_escapes_spaces_and_non_utf8_bytes_in_file_uris() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/home/a strange/#\xff.txt"));
        assert_eq!(local_file_uri(path), "file:///home/a%20strange/%23%FF.txt");
    }

    #[test]
    fn generic_mimeapps_parses_additions_removals_without_using_defaults() {
        let rules = parse_association_changes(
            "[Default Applications]\ntext/plain=default.desktop;\n[Added Associations]\ntext/plain=first.desktop;second.desktop;\napplication/pdf=pdf.desktop;\n[Removed Associations]\ntext/plain=blocked.desktop;\n",
            "text/plain",
        );
        assert_eq!(rules.added, vec!["first.desktop", "second.desktop"]);
        assert_eq!(rules.removed, vec!["blocked.desktop"]);
    }

    #[test]
    fn higher_precedence_removal_and_addition_respect_desktop_file_priority() {
        use flamewm_api::DesktopAppId;
        let root = std::env::temp_dir().join(format!(
            "flamewm-mime-layers-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = root.join("config");
        let local = root.join("local/applications");
        let system = root.join("system/applications");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&system).unwrap();
        fs::write(config.join("mimeapps.list"), "[Added Associations]\ntext/plain=custom.desktop;third.desktop;\n[Removed Associations]\ntext/plain=removed.desktop;\n").unwrap();
        fs::write(
            system.join("mimeapps.list"),
            "[Removed Associations]\ntext/plain=custom.desktop;local.desktop;\n",
        )
        .unwrap();
        let make = |dir: &Path, id: &str, supports: bool| {
            let file = dir.join(id);
            fs::write(
                &file,
                format!(
                    "[Desktop Entry]\nType=Application\nName=App\nExec=test %f\n{}",
                    if supports {
                        "MimeType=text/plain;\n"
                    } else {
                        ""
                    }
                ),
            )
            .unwrap();
            DesktopEntry::from_file_with_id(&file, DesktopAppId::new(id))
                .unwrap()
                .unwrap()
        };
        let entries = vec![
            make(&local, "local.desktop", true),
            make(&system, "custom.desktop", false),
            make(&system, "removed.desktop", true),
            make(&system, "third.desktop", false),
            make(&system, "normal.desktop", true),
        ];
        let layers = vec![
            AssociationLayer {
                mimeapps: config.join("mimeapps.list"),
                applications: None,
            },
            AssociationLayer {
                mimeapps: local.join("mimeapps.list"),
                applications: Some(local),
            },
            AssociationLayer {
                mimeapps: system.join("mimeapps.list"),
                applications: Some(system),
            },
        ];
        let associated = associated_ids(&entries, "text/plain", &layers);
        assert_eq!(
            associated,
            vec![
                "custom.desktop",
                "third.desktop",
                "local.desktop",
                "normal.desktop"
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn lookup_for(path: &str, at: Instant) -> FileLookup {
        FileLookup {
            path: PathBuf::from(path),
            mime: "application/pdf".into(),
            default: String::new(),
            catalog: None,
            at,
        }
    }

    #[test]
    fn open_with_default_handoff_is_claimed_once_and_only_for_its_path() {
        let slot = Mutex::new(None);
        remember_lookup(&slot, lookup_for("/docs/a.pdf", Instant::now()));
        // A mismatched claim still clears the slot, so the handoff for a.pdf is gone too.
        assert!(take_lookup(&slot, Path::new("/docs/b.pdf")).is_none());
        assert!(take_lookup(&slot, Path::new("/docs/a.pdf")).is_none());
        remember_lookup(&slot, lookup_for("/docs/a.pdf", Instant::now()));
        assert_eq!(
            take_lookup(&slot, Path::new("/docs/a.pdf"))
                .map(|lookup| lookup.mime)
                .as_deref(),
            Some("application/pdf")
        );
        assert!(take_lookup(&slot, Path::new("/docs/a.pdf")).is_none());
    }

    #[test]
    fn open_with_default_handoff_expires_before_a_later_request_can_reuse_it() {
        let slot = Mutex::new(None);
        let stale = Instant::now()
            .checked_sub(LOOKUP_HANDOFF + Duration::from_secs(1))
            .unwrap();
        remember_lookup(&slot, lookup_for("/docs/a.pdf", stale));
        assert!(take_lookup(&slot, Path::new("/docs/a.pdf")).is_none());
    }
}
