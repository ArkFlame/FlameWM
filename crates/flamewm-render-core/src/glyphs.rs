//! Software glyph masks for the non-X11 paint path.
//!
//! `flamewm-render-x11` gets coverage masks from Xft. A Wayland presenter has no Xft, so this
//! rasterizes the same shape of mask — one 8-bit coverage per pixel, top-left origin — from a
//! font file with `fontdue`. The result feeds the existing `PixelOp::BlendMask`, so text runs
//! through the same lowering and blending as every other primitive.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use fontdue::{Font, FontSettings};

use crate::bidi;
use crate::hash::FastMap;

/// Font files tried in order, matching the chrome font the X11 path prefers.
const CANDIDATES: &[&str] = &[
    "IBMPlexSans-Regular.ttf",
    "NotoSans-Regular.ttf",
    "DejaVuSans.ttf",
    "LiberationSans-Regular.ttf",
    "Cantarell-Regular.otf",
];

/// System directories the candidate fonts are looked up in.
const FONT_DIRS: &[&str] = &["/usr/share/fonts", "/usr/local/share/fonts"];

/// The per-user font directory, from `XDG_DATA_HOME` or the `~/.local/share` default.
fn user_font_dir() -> Option<std::path::PathBuf> {
    flamewm_api::paths::XdgDirs::from_env()
        .data_dir()
        .map(|data_home| data_home.join("fonts"))
}

/// A rasterized glyph and where its bitmap sits relative to the pen.
#[derive(Clone, Debug)]
pub struct GlyphMask {
    /// Unrounded horizontal advance from the glyph origin, in px.
    pub advance: f32,
    /// Bitmap left edge relative to the pen.
    pub left: i32,
    /// Bitmap top edge relative to the baseline, positive upward.
    pub top: i32,
    pub width: usize,
    pub height: usize,
    /// Row-major 8-bit coverage.
    pub coverage: Vec<u8>,
}

/// A rasterized run of text: a coverage mask plus where it starts.
#[derive(Clone, Debug)]
pub struct TextMask {
    /// Device x of the mask's top-left corner.
    pub x: i32,
    /// Device y of the mask's top-left corner.
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Row-major 8-bit coverage.
    pub coverage: Vec<u8>,
}

/// Typed facade for a render-core buffer shared across frames.
///
/// Follows the retained-backbuffer precedent in `.vendor/RustWebRender-0.0.9`
/// (`crates/rustwebrender-x11/src/lib.rs:169-173,595-617`): keep one buffer,
/// clear and refill it on the next frame, and give it back when the mask is no
/// longer needed. Only CPU coverage bytes live here; native drawables stay in
/// their own runtime owner. No pixel value is changed by the reuse.
#[derive(Default)]
pub struct SharedBuffers {
    coverage: Vec<u8>,
}

impl SharedBuffers {
    /// Creates an empty reusable buffer set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Rasterizes `text` into this facade's reusable coverage buffer, returning
    /// the same geometry and bytes as [`text_mask`]. The buffer's capacity is
    /// retained; call [`Self::reclaim`] on the returned mask to reuse it again.
    pub fn text_mask(
        &mut self,
        text: &str,
        size: f32,
        pen_x: f32,
        baseline_y: f32,
    ) -> Option<TextMask> {
        let style = TextStyle::new(size, 1.0, None)?;
        let (x, y, width, height) =
            rasterize_text_mask(&mut self.coverage, text, &style, pen_x, baseline_y)?;
        Some(TextMask {
            x,
            y,
            width,
            height,
            coverage: std::mem::take(&mut self.coverage),
        })
    }

    /// Returns the coverage buffer of a mask made by [`Self::text_mask`] so the
    /// next rasterization clears and refills it instead of allocating a new one.
    pub fn reclaim(&mut self, mask: TextMask) {
        if mask.coverage.capacity() <= REUSABLE_COVERAGE_CAP {
            self.coverage = mask.coverage;
        }
    }

    /// Reusable coverage capacity, observable so capacity reuse can be tested.
    #[must_use]
    pub fn coverage_capacity(&self) -> usize {
        self.coverage.capacity()
    }
}

/// Bounded thread-local pool behind the free [`text_mask`] entry point. A mask owns its coverage
/// until the painter returns it with [`reclaim_coverage`]; the cap stops a repaint sequence from
/// retaining coverage without limit.
const COVERAGE_POOL_CAP: usize = 16;
const REUSABLE_COVERAGE_CAP: usize = 1024 * 1024;
/// Total capacity the idle pool may keep per thread. The count cap alone let sixteen buffers of up
/// to [`REUSABLE_COVERAGE_CAP`] stay resident after one large paint.
const COVERAGE_POOL_BYTE_CAP: usize = 1024 * 1024;

thread_local! {
    static COVERAGE_POOL: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

/// Takes a reusable coverage buffer, or allocates one when the pool is empty.
fn take_coverage() -> Vec<u8> {
    COVERAGE_POOL.with(|pool| pool.borrow_mut().pop().unwrap_or_default())
}

/// Returns a finished mask's coverage to the pool so the next [`text_mask`] refills it instead of
/// allocating. Buffers beyond [`COVERAGE_POOL_CAP`], or past [`COVERAGE_POOL_BYTE_CAP`] in total, are dropped.
pub fn reclaim_coverage(coverage: Vec<u8>) {
    if coverage.capacity() > REUSABLE_COVERAGE_CAP {
        return;
    }
    COVERAGE_POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        let held: usize = pool.iter().map(Vec::capacity).sum();
        if pool.len() < COVERAGE_POOL_CAP && held + coverage.capacity() <= COVERAGE_POOL_BYTE_CAP {
            pool.push(coverage);
        }
    });
}

/// Number of reusable coverage buffers currently held by the pool, for diagnostics and tests.
#[must_use]
pub fn pooled_coverage_buffers() -> usize {
    COVERAGE_POOL.with(|pool| pool.borrow().len())
}

/// One rasterized glyph plus the tick of its last use, so the cache can evict the coldest entry.
struct GlyphEntry {
    mask: Arc<GlyphMask>,
    used: u64,
}

/// Face choice for one fallback character plus the tick of its last use. `face: None` caches a
/// miss, so characters no installed font maps are not re-searched on every paint.
struct FallbackEntry {
    face: Option<usize>,
    used: u64,
}

/// One measured advance plus the tick of its last use.
struct AdvanceEntry {
    width: f32,
    used: u64,
}

/// Byte budget for cached glyph bitmaps. The entry cap alone does not bound memory: one glyph
/// rasterized at a huge size can be megabytes, so a stream of such sizes could still grow without
/// limit. Coverage dominates each entry, so this counts coverage bytes.
const GLYPH_BYTE_CAP: usize = 8 * 1024 * 1024;

const SHAPED_SLOTS: u64 = 256;
const SHAPED_WAYS: u64 = 2;
const SHAPED_SETS: u64 = SHAPED_SLOTS / SHAPED_WAYS;
const SHAPED_TEXT_CAP: usize = 512;
/// Longest text whose stitched run (see `shape_long`) is stored in the shaped table. Longer runs
/// are stitched on every call, as before.
const SHAPED_LONG_CAP: usize = 4 * 1024;
const SHAPED_MASK_CAP: usize = 16 * 1024;
const FALLBACK_FACE_CAP: usize = 32;
/// Most font-file bytes the open fallback faces may hold together. fontdue keeps every glyph outline
/// of a parsed face, so a few CJK or colour-emoji files reached hundreds of megabytes under the
/// count cap alone. Counted in file bytes because the parsed size is not known before parsing.
const FALLBACK_FACE_BYTE_CAP: usize = 128 * 1024 * 1024;

/// Longest language tag a text style accepts: the bound [`TextStyle::new`] has always enforced.
const LANGUAGE_TAG_CAP: usize = 63;

/// A validated language tag held inline, so a cache key stays `Copy` and no process-wide table
/// has to name it (or grow with every tag ever used).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LanguageTag {
    len: u8,
    /// The tag's bytes, zero-filled past `len`, so equal tags compare equal.
    bytes: [u8; LANGUAGE_TAG_CAP],
}

impl std::hash::Hash for LanguageTag {
    /// Hashes only the stored prefix. Equal tags share it, and the zero tail is skipped, so a glyph
    /// lookup hashes the tag's own bytes rather than all 63 (`Eq` still compares the whole array).
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self.as_bytes(), state);
    }
}

impl LanguageTag {
    /// `None` for an empty tag, one longer than [`LANGUAGE_TAG_CAP`], or one whose `-` separated
    /// parts are not all ASCII alphanumeric.
    fn new(tag: &str) -> Option<Self> {
        let parts_valid = tag
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        if tag.len() > LANGUAGE_TAG_CAP || !parts_valid {
            return None;
        }
        let mut bytes = [0; LANGUAGE_TAG_CAP];
        bytes[..tag.len()].copy_from_slice(tag.as_bytes());
        Some(Self {
            len: tag.len() as u8,
            bytes,
        })
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    fn as_str(&self) -> &str {
        // Only ASCII alphanumerics and `-` are ever stored, so the prefix is UTF-8.
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

/// Cache key for one text style: the pixel size and the language, if one was given.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct RunKey {
    px: u32,
    language: Option<LanguageTag>,
}

type GlyphKey = (char, RunKey);

/// Software text settings. Size is logical; scale converts it to device pixels. An omitted
/// language leaves fontconfig's default language selection unchanged.
pub struct TextStyle {
    key: RunKey,
    px: f32,
}

impl TextStyle {
    /// Rejects invalid pixel sizes and language tags that cannot be used as pattern values.
    #[must_use]
    pub fn new(size: f32, scale: f32, language: Option<&str>) -> Option<Self> {
        let px = size * scale;
        if size <= 0.0 || scale <= 0.0 || px <= 0.0 || !px.is_finite() {
            return None;
        }
        let language = match language {
            Some(tag) => Some(LanguageTag::new(tag)?),
            None => None,
        };
        Some(Self {
            key: RunKey {
                px: px.to_bits(),
                language,
            },
            px,
        })
    }
}

struct ShapedRun {
    origins: Arc<Vec<f32>>,
    // Relative to a rounded pen at (0, 0); position is not part of the cache key.
    mask: OnceLock<TextMask>,
    /// Per-character steps, measured only when this run is stitched into a longer one.
    steps: OnceLock<Arc<RunSteps>>,
}

/// The f32 operations one shaped run performs, in order, so a stitched run can replay them
/// instead of re-associating prefix sums (f32 addition is not associative).
struct RunSteps {
    /// Kern between char `i` and `i + 1`, for every adjacent pair inside the run.
    kerns: Vec<f32>,
    /// Advance of each char.
    advances: Vec<f32>,
}

struct ShapedEntry {
    key: RunKey,
    text: Box<str>,
    run: Arc<ShapedRun>,
}

/// Two-way set-associative shaped cache with one LRU bit per set.
///
/// A direct-mapped table re-shaped both strings whenever two hot ones collided in its slot; two
/// ways keep both, and the bit names the way used last so the other one is the victim.
#[derive(Default)]
struct ShapedCache {
    /// Entries keyed by `set * SHAPED_WAYS + way`.
    entries: FastMap<u64, ShapedEntry>,
    /// Bit `set` is set when way 1 of that set was used more recently than way 0.
    mru: u128,
}

impl ShapedCache {
    fn hash(&self, key: &RunKey, text: &str) -> u64 {
        self.entries.hasher().hash_one((key, text))
    }

    fn set(&self, hash: u64) -> u64 {
        (hash ^ (hash >> 32)) % SHAPED_SETS
    }

    fn way_is_mru(&self, set: u64) -> bool {
        self.mru & (1u128 << set) != 0
    }

    fn mark_mru(&mut self, set: u64, way: u64) {
        if way == 1 {
            self.mru |= 1u128 << set;
        } else {
            self.mru &= !(1u128 << set);
        }
    }

    fn get(&mut self, hash: u64, key: &RunKey, text: &str) -> Option<Arc<ShapedRun>> {
        let set = self.set(hash);
        let base = set * SHAPED_WAYS;
        let first = u64::from(self.way_is_mru(set));
        for way in [first, 1 - first] {
            let slot = base + way;
            let hit = self
                .entries
                .get(&slot)
                .filter(|entry| entry.key == *key && entry.text.as_ref() == text)
                .map(|entry| Arc::clone(&entry.run));
            if let Some(run) = hit {
                self.mark_mru(set, way);
                return Some(run);
            }
        }
        None
    }

    fn insert(&mut self, hash: u64, entry: ShapedEntry) {
        let set = self.set(hash);
        let base = set * SHAPED_WAYS;
        let lru = u64::from(!self.way_is_mru(set));
        let empty = (0..SHAPED_WAYS).find(|way| !self.entries.contains_key(&(base + *way)));
        let way = empty.unwrap_or(lru);
        self.entries.insert(base + way, entry);
        self.mark_mru(set, way);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.mru = 0;
    }

    fn shrink_to_fit(&mut self) {
        self.entries.shrink_to_fit();
    }
}

struct FontCache {
    /// The chosen UI face. Characters it lacks are drawn from `faces` (see [`FontCache::face_index`]).
    font: Font,
    /// Installed faces opened for characters `font` lacks, in the order they were first needed.
    faces: Vec<Font>,
    /// Font-file bytes of the faces in `faces`, bounded by [`FALLBACK_FACE_BYTE_CAP`].
    face_bytes: usize,
    /// Which `faces` entry a file opened as, so one face serves every character it covers.
    face_files: HashMap<std::path::PathBuf, usize>,
    /// Face indices for characters `font` lacks, including misses, scoped to a text style.
    fallbacks: FastMap<GlyphKey, FallbackEntry>,
    glyphs: FastMap<GlyphKey, GlyphEntry>,
    /// Coverage bytes held by `glyphs`, kept in sync on insert, eviction and trim.
    glyph_bytes: usize,
    /// Advance widths of characters measured but never painted. Layout measures every word of a
    /// line (and every candidate line) through `advance`; without this table each measure re-scales
    /// the same glyph in `fontdue` and re-rasterizes nothing. Entries are fixed-size and capped by
    /// `CACHE_LIMIT`, so this table is already byte-bounded.
    advances: FastMap<GlyphKey, AdvanceEntry>,
    /// Bounded two-way set-associative table scoped to this loaded font generation.
    shaped: ShapedCache,
    /// Monotonic use counter shared by both tables; wrapping only costs eviction order.
    uses: u64,
    /// The [`FALLBACK_GENERATION`] this cache last drew with. A newer one means the glyphs drawn while a
    /// fallback answer was pending are stale, so [`FontCache::sync_fallback_generation`] drops them.
    fallback_generation: u64,
}

/// The glyph eviction policy, kept independent of [`FontCache`] so the LRU and byte-cap rules can
/// be tested without parsing a font. Callers keep ownership of the table and its byte count; this
/// function only restores the invariant that `incoming` bytes fit under both caps.
fn evict_for_glyph(
    glyphs: &mut FastMap<GlyphKey, GlyphEntry>,
    glyph_bytes: &mut usize,
    incoming: usize,
) -> bool {
    if incoming > GLYPH_BYTE_CAP {
        return false;
    }
    while glyphs.len() >= CACHE_LIMIT || glyph_bytes.saturating_add(incoming) > GLYPH_BYTE_CAP {
        let evicted = evict_cold_batch(glyphs, |entry| entry.used);
        if evicted.is_empty() {
            break;
        }
        for (_, entry) in evicted {
            *glyph_bytes = glyph_bytes.saturating_sub(entry.mask.coverage.len());
        }
    }
    true
}

/// Removes the coldest eighth of a table (at least one entry) in a single scan.
///
/// A full table used to scan every entry for each insert; evicting a batch amortizes that scan
/// over the next inserts while keeping the same coldest-first order. Returns the removed entries
/// so callers can update byte accounting.
fn evict_cold_batch<K, V>(map: &mut FastMap<K, V>, used: impl Fn(&V) -> u64) -> Vec<(K, V)>
where
    K: Clone + Eq + std::hash::Hash,
{
    if map.is_empty() {
        return Vec::new();
    }
    let batch = (map.len() / 8).max(1);
    let mut coldest: Vec<(u64, K)> = map
        .iter()
        .map(|(key, value)| (used(value), K::clone(key)))
        .collect();
    coldest.select_nth_unstable_by_key(batch - 1, |entry| entry.0);
    coldest.truncate(batch);
    let mut evicted = Vec::with_capacity(coldest.len());
    for (_, key) in coldest {
        if let Some(value) = map.remove(&key) {
            evicted.push((key, value));
        }
    }
    evicted
}

/// Bounded memo of one fontconfig lookup. A full table evicts its coldest eighth by use tick, the
/// same policy as the glyph and fallback tables, so a hot answer is never dropped while cold ones stay.
struct LookupCache<K, V> {
    entries: FastMap<K, LookupEntry<V>>,
    cap: usize,
    uses: u64,
}

struct LookupEntry<V> {
    used: u64,
    value: V,
}

impl<K: Clone + Eq + std::hash::Hash, V: Clone> LookupCache<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            entries: FastMap::default(),
            cap,
            uses: 0,
        }
    }

    /// The cached answer for `key`, refreshing its recency.
    fn get<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: std::hash::Hash + Eq + ?Sized,
    {
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        entry.used = used;
        Some(entry.value.clone())
    }

    fn insert(&mut self, key: K, value: V) {
        if self.entries.len() >= self.cap && !self.entries.contains_key(&key) {
            let _ = evict_cold_batch(&mut self.entries, |entry| entry.used);
        }
        let used = self.tick();
        self.entries.insert(key, LookupEntry { used, value });
    }

    fn tick(&mut self) -> u64 {
        self.uses = self.uses.wrapping_add(1);
        self.uses
    }
}

impl FontCache {
    /// Empty per-character fallback state around the chosen face.
    fn new(font: Font) -> Self {
        Self {
            font,
            faces: Vec::new(),
            face_bytes: 0,
            face_files: HashMap::new(),
            fallbacks: FastMap::default(),
            glyphs: FastMap::default(),
            advances: FastMap::default(),
            shaped: ShapedCache::default(),
            uses: 0,
            glyph_bytes: 0,
            fallback_generation: FALLBACK_GENERATION.load(Ordering::Acquire),
        }
    }

    /// Drops what was drawn while a fallback answer was pending, once the worker has stored a newer one.
    /// Glyphs, advances, shaped runs and the fallback table go; the parsed faces stay, so no file is re-read.
    fn sync_fallback_generation(&mut self) {
        let current = FALLBACK_GENERATION.load(Ordering::Acquire);
        if current == self.fallback_generation {
            return;
        }
        self.fallback_generation = current;
        self.fallbacks.clear();
        self.glyphs.clear();
        self.glyph_bytes = 0;
        self.advances.clear();
        self.shaped.clear();
    }

    /// The face that draws `c`: `None` is the chosen font, `Some(i)` is `faces[i]`. A character the chosen font
    /// maps to glyph 0 (.notdef, drawn as an empty box) is looked up once among the installed fonts. A visible
    /// character no installed font draws stays on the chosen font, so it paints the .notdef placeholder.
    /// While the lookup worker has not answered, this returns `None` and caches nothing: the next paint asks
    /// again, and [`FontCache::sync_fallback_generation`] drops the .notdef glyph drawn meanwhile.
    fn face_index(&mut self, key: &GlyphKey) -> Option<usize> {
        let (c, style) = key;
        if self.font.lookup_glyph_index(*c) != 0 {
            return None;
        }
        let now = self.tick();
        if let Some(entry) = self.fallbacks.get_mut(key) {
            entry.used = now;
            return entry.face;
        }
        let language = style.language.as_ref().map(LanguageTag::as_str);
        let files = fallback_answer((*c, language.map(str::to_owned)))?;
        let face = self.load_fallback(*c, files);
        if self.fallbacks.len() >= CACHE_LIMIT {
            // Drop only the coldest eighth: hot fallback characters keep their faces and misses.
            let _ = evict_cold_batch(&mut self.fallbacks, |entry| entry.used);
        }
        self.fallbacks
            .insert(*key, FallbackEntry { face, used: now });
        face
    }

    /// Opens the installed faces `files` names for `c`, in their order, and reports the first that maps `c` and
    /// draws ink. A colour-only face (bitmap emoji) maps `c` with no outline, so a later face may draw it instead.
    /// When no candidate draws ink, a blank or zero-width `c` keeps the first mapped face, so its advance is
    /// unchanged. A visible `c` returns `None`: the chosen font draws its own .notdef box, not an empty gap.
    fn load_fallback(&mut self, c: char, files: Vec<std::path::PathBuf>) -> Option<usize> {
        let mut first_mapped = None;
        for file in files {
            let Some(index) = self.open_face(&file) else {
                continue;
            };
            let font = &self.faces[index];
            if font.lookup_glyph_index(c) == 0 {
                continue;
            }
            if draws_ink(font, c) {
                return Some(index);
            }
            if first_mapped.is_none() {
                first_mapped = Some((file, font.metrics(c, INK_PROBE_PX).advance_width));
            }
        }
        let (file, advance) = first_mapped?;
        if advance > 0.0 && is_visible_char(c) {
            return None;
        }
        // Reopened by path: opening later candidates may have reset the face table, which invalidates indices.
        self.open_face(&file)
    }

    /// Index of the face stored for `file`, opening and keeping it on first use. `None` when it cannot be read.
    fn open_face(&mut self, file: &std::path::Path) -> Option<usize> {
        if let Some(index) = self.face_files.get(file) {
            return Some(*index);
        }
        let (font, bytes) = load_font_file(file)?;
        if self.faces.len() >= FALLBACK_FACE_CAP
            || self.face_bytes.saturating_add(bytes) > FALLBACK_FACE_BYTE_CAP
        {
            self.fallbacks.clear();
            self.face_files.clear();
            self.faces.clear();
            self.face_bytes = 0;
        }
        self.face_bytes += bytes;
        self.faces.push(font);
        self.face_files
            .insert(file.to_path_buf(), self.faces.len() - 1);
        Some(self.faces.len() - 1)
    }

    /// The font that draws the face chosen by [`FontCache::face_index`].
    fn face(&self, index: Option<usize>) -> &Font {
        index.map_or(&self.font, |index| &self.faces[index])
    }

    fn tick(&mut self) -> u64 {
        self.uses = self.uses.wrapping_add(1);
        self.uses
    }

    /// Evicts least-recently-used glyphs until both the entry and byte caps admit `incoming`
    /// coverage bytes. A glyph bigger than the whole budget is not cached: the caller still gets
    /// its freshly rasterized mask, so pixels stay identical and one entry cannot blow the cap.
    /// A sustained stream of new sizes costs one re-raster instead of a full visible-set reset.
    fn make_room_for_glyph(&mut self, incoming: usize) -> bool {
        evict_for_glyph(&mut self.glyphs, &mut self.glyph_bytes, incoming)
    }

    /// Same policy for the advance table, whose entries are much smaller but just as cold.
    fn make_room_for_advance(&mut self) {
        evict_for_advance(&mut self.advances);
    }
}

/// Bounds the advance (measurement) table by entry count. Kept pure so the cap and coldest-entry
/// eviction are testable without loading a font; each entry is fixed-size, so the count is a byte
/// bound as well.
fn evict_for_advance(advances: &mut FastMap<GlyphKey, AdvanceEntry>) {
    if advances.len() < CACHE_LIMIT {
        return;
    }
    let _ = evict_cold_batch(advances, |entry| entry.used);
}

/// The process-wide font: not searched yet, searched with no usable font, or loaded. "Not searched"
/// is the state after `unload`, so the next call searches again instead of caching "no font".
enum FontSlot {
    Unsearched,
    /// Searched with no usable font. Searched again once `retry_at` has passed, so a font installed
    /// later is picked up without an `unload`.
    NoFont {
        retry_at: std::time::Instant,
    },
    Loaded(Box<FontCache>),
}

/// How long a font-less search result stands before the next text call searches again.
const NO_FONT_RETRY: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether the slot must search for a font at `now`: never searched, or a font-less result whose retry is due.
fn font_search_due(slot: &FontSlot, now: std::time::Instant) -> bool {
    match slot {
        FontSlot::Unsearched => true,
        FontSlot::NoFont { retry_at } => now >= *retry_at,
        FontSlot::Loaded(_) => false,
    }
}

/// Locks one of this module's statics. A poisoned lock still holds valid state, so a panic in an
/// earlier holder must not stop text rendering or family selection for the rest of the process.
fn lock_recovered<T>(slot: &'static Mutex<T>) -> MutexGuard<'static, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

static FONT: Mutex<FontSlot> = Mutex::new(FontSlot::Unsearched);

/// The family the user chose (Settings > Fonts). `None` keeps the built-in candidate order.
static PREFERRED_FAMILY: Mutex<Option<String>> = Mutex::new(None);

/// Selects the UI family for this process's software glyph path. The font file is resolved through
/// `fc-match` (so `~/.fonts`, `~/.local/share/fonts` and any fontconfig directory work) and only accepted when
/// fontconfig really has that family, never a substitute. An unknown family keeps the candidate list.
/// A changed family drops the loaded font so the next text call loads the new one; the same family is a no-op.
pub fn set_preferred_family(family: &str) {
    let family = family.trim();
    let wanted = (!family.is_empty()).then(|| family.to_owned());
    let mut preferred = lock_recovered(&PREFERRED_FAMILY);
    if *preferred == wanted {
        return;
    }
    *preferred = wanted;
    drop(preferred);
    unload();
}

/// Bound on one `fc-match` run; past it the child is killed and the lookup fails.
const FC_MATCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Output of `fc-match <flags> -f <format> <pattern>` with a 3 s bound; `None` when fontconfig is missing, fails or
/// times out.
fn fc_match_output(flags: &[&str], format: &str, pattern: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    let mut command = Command::new("fc-match");
    command
        .args(flags)
        .args(["-f", format])
        .arg(pattern)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    run_bounded(&mut command, FC_MATCH_TIMEOUT)
}

/// Runs `command` and returns its stdout when it exits successfully within `timeout`; `None` otherwise.
///
/// A reader thread drains stdout to EOF and sends it. The caller keeps the child and waits for its exit
/// against the same deadline, so the bound also covers a child that closes stdout and then hangs. The
/// caller holds the font lock, so the wait never outlasts `timeout`. On timeout the caller kills its own
/// unreaped handle: std knows whether the child was reaped, so no pid is signalled and none can be reused.
fn run_bounded(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<String> {
    use std::io::Read;
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + timeout;
    let mut child = command.spawn().ok()?;
    // Taken while the child is unreaped; the pidfd wakes the wait the moment the child exits.
    let pidfd = flamewm_api::child_wait::pidfd(&child);
    let stdout = child.stdout.take();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = stdout.is_some_and(|mut stdout| stdout.read_to_string(&mut text).is_ok());
        let _ = sender.send(read.then_some(text));
    });
    let text = match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Some(text)) => text,
        Ok(None) | Err(_) => {
            stop(child);
            return None;
        }
    };
    let mut pause = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success().then_some(text),
            Ok(None) => {}
            Err(_) => {
                stop(child);
                return None;
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            stop(child);
            return None;
        }
        flamewm_api::child_wait::park(pidfd.as_ref(), pause.min(remaining));
        pause = (pause * 2).min(Duration::from_millis(8));
    }
}

/// Kills a child this caller still owns and reaps it on a detached thread, so a child that ignores
/// SIGKILL cannot stall the caller while it holds the font lock.
fn stop(mut child: std::process::Child) {
    let _ = child.kill();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// File of an installed family via `fc-match` with a 3 s bound; `None` when fontconfig is missing, times out or
/// answers with a different (substituted) family.
#[must_use]
pub fn preferred_font_file(family: &str) -> Option<std::path::PathBuf> {
    let answer = fc_match_output(&[], "%{family}\n%{file}\n", &fc_pattern_family(family))?;
    parse_fc_match(&answer, family)
}

/// Query for one fallback lookup: the character and the language tag it is asked under.
type FallbackQuery = (char, Option<String>);

/// Answers and queue of the fallback lookup. Paint never runs `fc-match`: it asks [`fallback_answer`] once per
/// query, draws the chosen face's own glyph until the worker answers, and re-rasters after the generation moves.
struct FallbackLookup {
    /// Answers already stored, bounded by [`FALLBACK_FONT_FILE_CACHE_CAP`] (the coldest eighth is evicted).
    answers: LookupCache<FallbackQuery, Vec<std::path::PathBuf>>,
    /// Queries sent to the worker and not yet answered; a query is sent once however often paint asks.
    pending: HashSet<FallbackQuery>,
    requests: std::sync::mpsc::Sender<FallbackQuery>,
}

static FALLBACK_LOOKUP: OnceLock<Mutex<FallbackLookup>> = OnceLock::new();

/// Bumped by the worker after it stores an answer that can change what paint draws. A [`FontCache`] whose
/// generation is older drops the glyphs it drew while that answer was pending.
static FALLBACK_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Every installed fallback wake, keyed by its subscription id. Every open window registers one, so
/// the worker calls all of them after an answer that changes paint.
#[allow(clippy::type_complexity)]
static FALLBACK_WAKES: Mutex<Vec<(u64, Box<dyn Fn() + Send>)>> = Mutex::new(Vec::new());

/// Next subscription id for [`add_fallback_wake`].
static FALLBACK_WAKE_NEXT: AtomicU64 = AtomicU64::new(0);

/// Keeps one fallback wake registered. Dropping it removes the wake, so a window that closes (or
/// returns early on an error) never leaves a stale hook behind.
#[must_use = "dropping the guard removes the wake at once"]
pub struct FallbackWakeGuard(u64);

impl Drop for FallbackWakeGuard {
    fn drop(&mut self) {
        lock_recovered(&FALLBACK_WAKES).retain(|(id, _)| *id != self.0);
    }
}

/// Registers a hook the fallback worker calls after an answer that changes paint. A UI loop passes a
/// wake for its own event source (a ping or a pipe write); without one, a changed glyph appears on the
/// next repaint. Wakes run on the worker thread and must not block or call back into this module.
pub fn add_fallback_wake(wake: impl Fn() + Send + 'static) -> FallbackWakeGuard {
    let id = FALLBACK_WAKE_NEXT.fetch_add(1, Ordering::Relaxed);
    lock_recovered(&FALLBACK_WAKES).push((id, Box::new(wake)));
    FallbackWakeGuard(id)
}

/// The lookup state, creating the worker on first use. A failed spawn drops the receiver with the closure,
/// so every later query fails to send and is answered empty: no installed face, the chosen face draws.
fn fallback_lookup() -> &'static Mutex<FallbackLookup> {
    FALLBACK_LOOKUP.get_or_init(|| {
        let (requests, receiver) = std::sync::mpsc::channel::<FallbackQuery>();
        let _ = std::thread::Builder::new()
            .name("glyph-fallback".to_owned())
            .spawn(move || fallback_worker(&receiver));
        Mutex::new(FallbackLookup {
            answers: LookupCache::new(FALLBACK_FONT_FILE_CACHE_CAP),
            pending: HashSet::new(),
            requests,
        })
    })
}

/// Answers queued queries one `fc-match` run at a time, off the paint thread. An answer with no faces
/// changes nothing on paint, so it does not bump the generation or wake the UI.
fn fallback_worker(requests: &std::sync::mpsc::Receiver<FallbackQuery>) {
    while let Ok(query) = requests.recv() {
        let files = fallback_font_files(query.0, query.1.as_deref());
        let changes_paint = !files.is_empty();
        {
            let mut lookup = lock_recovered(fallback_lookup());
            lookup.pending.remove(&query);
            lookup.answers.insert(query, files);
        }
        if changes_paint {
            FALLBACK_GENERATION.fetch_add(1, Ordering::Release);
            for (_, wake) in lock_recovered(&FALLBACK_WAKES).iter() {
                wake();
            }
        }
    }
}

/// The installed faces for `query` once the worker has answered. While the lookup is pending this returns
/// `None` and the query is queued (once); the caller draws the chosen face meanwhile.
fn fallback_answer(query: FallbackQuery) -> Option<Vec<std::path::PathBuf>> {
    let mut lookup = lock_recovered(fallback_lookup());
    if let Some(files) = lookup.answers.get(&query) {
        return Some(files);
    }
    if lookup.pending.contains(&query) {
        return None;
    }
    if lookup.requests.send(query.clone()).is_ok() {
        lookup.pending.insert(query);
        return None;
    }
    lookup.answers.insert(query, Vec::new());
    Some(Vec::new())
}

/// Installed monospace faces whose charset lists `c`, in fontconfig's preference order, at most
/// [`FALLBACK_CANDIDATE_CAP`]. The charset filter runs before any file is read: `fc-match -s` also lists faces
/// without `c`, and loading those would cost a whole font file each. The caller still checks the glyph itself.
/// Runs `fc-match`, so it is called only from the worker.
fn fallback_font_files(c: char, language: Option<&str>) -> Vec<std::path::PathBuf> {
    use std::fmt::Write as _;
    let mut pattern = format!("monospace:charset={:x}", c as u32);
    if let Some(language) = language {
        let _ = write!(pattern, ":lang={language}");
    }
    // One `file<TAB>charset` line per face, sorted by fontconfig's preference.
    let Some(answer) = fc_match_output(&["-s"], "%{file}\t%{charset}\n", &pattern) else {
        return Vec::new();
    };
    answer
        .lines()
        .filter_map(|line| line.rsplit_once('\t'))
        .filter(|&(file, charset)| !file.is_empty() && charset_includes(charset, c as u32))
        .take(FALLBACK_CANDIDATE_CAP)
        .map(|(file, _)| std::path::PathBuf::from(file))
        .collect()
}

/// Whether a fontconfig `%{charset}` value (space-separated hex code points or `lo-hi` ranges) lists `code`.
fn charset_includes(charset: &str, code: u32) -> bool {
    charset.split_ascii_whitespace().any(|item| {
        let (low, high) = item.split_once('-').unwrap_or((item, item));
        match (u32::from_str_radix(low, 16), u32::from_str_radix(high, 16)) {
            (Ok(low), Ok(high)) => (low..=high).contains(&code),
            _ => false,
        }
    })
}

/// Pixel size at which a face is probed for ink. Ink is size-independent: a glyph with no outline (a colour
/// bitmap) has no bounds at any size.
const INK_PROBE_PX: f32 = 16.0;

/// Whether `font` draws any ink for `c`. fontdue sizes a glyph from its outline, so a bitmap-only glyph has no width.
fn draws_ink(font: &Font, c: char) -> bool {
    let metrics = font.metrics(c, INK_PROBE_PX);
    metrics.width > 0 && metrics.height > 0
}

/// Whether `c` is meant to be seen. Spaces, controls and soft hyphens are blank by design, so a blank glyph for
/// them stays blank instead of drawing a placeholder box.
fn is_visible_char(c: char) -> bool {
    !(c.is_whitespace() || c.is_control() || c == '\u{AD}')
}

/// A font family chosen for one element (the Settings Fonts preview). [`FamilyId::resolve`] asks
/// fontconfig once; paint only clones the validated name and never runs `fc-match` again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyId(Arc<str>);

/// Bound on cached `FamilyId::resolve` answers (positive and negative). A full
/// cache evicts its coldest eighth: family sets are tiny (a handful of previewed
/// families), and a wholesale clear would re-run `fc-match` for every one.
const FAMILY_RESOLVE_CACHE_CAP: usize = 64;

/// Bound on cached fallback-file answers (per character and language). Its own constant so tuning
/// the family cache cannot silently change this one.
const FALLBACK_FONT_FILE_CACHE_CAP: usize = 64;

/// Most faces read while looking for one that draws a character. Each read is a whole font file, so the bound
/// keeps a miss from loading every installed font that maps the character.
const FALLBACK_CANDIDATE_CAP: usize = 8;

thread_local! {
    static FAMILY_RESOLVE_CACHE: RefCell<LookupCache<String, Option<Arc<str>>>> =
        RefCell::new(LookupCache::new(FAMILY_RESOLVE_CACHE_CAP));
}

impl FamilyId {
    /// `Some` only when fontconfig resolves `family` to that same family, never to a substitute.
    /// Repeated resolves of the same trimmed name hit a bounded thread-local
    /// cache instead of re-running `fc-match` per element.
    #[must_use]
    pub fn resolve(family: &str) -> Option<Self> {
        let family = family.trim();
        if family.is_empty() {
            return None;
        }
        let cached = FAMILY_RESOLVE_CACHE.with(|cache| cache.borrow_mut().get(family));
        if let Some(cached) = cached {
            return cached.map(Self);
        }
        let resolved = preferred_font_file(family).map(|_| Arc::from(family));
        // Evicting the coldest entries (not clearing) keeps hot families from re-running `fc-match`.
        FAMILY_RESOLVE_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .insert(family.to_owned(), resolved.clone());
        });
        resolved.map(Self)
    }

    /// The validated family name, as passed to the X11 font opener.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.0
    }

    /// A family name without the fontconfig check, for tests of the lookup rules only.
    #[cfg(test)]
    pub(crate) fn unchecked(family: &str) -> Self {
        Self(Arc::from(family))
    }
}

/// `family\nfile\n` from `fc-match`: the file when one of the answered family names equals `wanted`.
fn parse_fc_match(output: &str, wanted: &str) -> Option<std::path::PathBuf> {
    let mut lines = output.lines();
    let families = lines.next()?;
    let file = lines.next()?.trim();
    let matches = families
        .split(',')
        .any(|name| name.trim().eq_ignore_ascii_case(wanted));
    (matches && !file.is_empty()).then(|| std::path::PathBuf::from(file))
}

/// Escapes a family name for fontconfig's pattern grammar. `-`, `:`, `,`, `=` and `\` are syntax there, so an
/// unescaped `Foo-Bar` is read as family `Foo` with a size, never matches, and the chosen font is silently ignored.
pub(crate) fn fc_pattern_family(family: &str) -> String {
    let mut escaped = String::with_capacity(family.len());
    for character in family.chars() {
        if matches!(character, '\\' | '-' | ':' | ',' | '=') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// The one-line report for a chosen family that fontconfig cannot resolve: the candidate list is used instead.
#[must_use]
pub fn family_fallback_notice(family: &str) -> String {
    format!(
        "flamewm: font family '{family}' is not installed; using the default interface font; blast_radius=works:ui|degraded:chosen-font"
    )
}

/// The last family already reported as missing, so a family is logged once per change, not per glyph load.
static REPORTED_FALLBACK: Mutex<Option<String>> = Mutex::new(None);

fn log_family_fallback_once(family: &str) {
    let mut reported = lock_recovered(&REPORTED_FALLBACK);
    if reported.as_deref() == Some(family) {
        return;
    }
    *reported = Some(family.to_owned());
    eprintln!("{}", family_fallback_notice(family));
}

/// Reads and parses one font file. Returns the face with the file's byte count, which the fallback
/// face budget charges.
fn load_font_file(file: &std::path::Path) -> Option<(Font, usize)> {
    let bytes = std::fs::read(file).ok()?;
    let len = bytes.len();
    Font::from_bytes(bytes, FontSettings::default())
        .ok()
        .map(|font| (font, len))
}

/// Caps the cache so a hostile stream of distinct sizes cannot grow memory without bound.
const CACHE_LIMIT: usize = 1024;

/// Largest side, in px, of a glyph bitmap or a composed text mask that is rasterized. Every UI size
/// is far below it; a huge font size or a long run would otherwise allocate an unbounded buffer.
const MAX_MASK_SIDE: usize = 4096;
/// Largest area, in px, of a glyph bitmap or a composed text mask that is rasterized.
const MAX_MASK_AREA: usize = 16 * 1024 * 1024;

/// Whether a `width` x `height` coverage mask may be rasterized. A mask over either limit is
/// refused and paints nothing, the same as a glyph with no ink.
#[must_use]
fn mask_within_limits(width: usize, height: usize) -> bool {
    width <= MAX_MASK_SIDE
        && height <= MAX_MASK_SIDE
        && width
            .checked_mul(height)
            .is_some_and(|area| area <= MAX_MASK_AREA)
}

/// One line for the single report when the bundled font cannot be parsed: text is skipped.
fn bundled_font_failure_notice(cause: &str) -> String {
    format!(
        "flamewm: no system font found and bundled DejaVuSansMono fallback is unreadable ({cause}); skipping text; blast_radius=works:non-text-ui|degraded:text"
    )
}

/// Visits every candidate font file under `dir`, at most `depth` levels deep, in readdir order:
/// the files of a directory before its subdirectories. `visit` receives the candidate's priority
/// and path and returns `false` to end the walk. The result is `false` when `visit` ended it.
/// One walk serves all candidates, so the directory tree is read once per search.
fn visit_candidates(
    dir: &std::path::Path,
    depth: u8,
    visit: &mut dyn FnMut(usize, &std::path::Path) -> bool,
) -> bool {
    if depth == 0 {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // The entry's own type answers without a stat. Symlinks resolve as `Path::is_dir` does.
        let is_dir = match entry.file_type() {
            Ok(file_type) if !file_type.is_symlink() => file_type.is_dir(),
            _ => path.is_dir(),
        };
        if is_dir {
            subdirs.push(path);
        } else if let Some(priority) = path
            .file_name()
            .and_then(|name| CANDIDATES.iter().position(|wanted| name == *wanted))
            && !visit(priority, &path)
        {
            return false;
        }
    }
    for subdir in &subdirs {
        if !visit_candidates(subdir, depth - 1, visit) {
            return false;
        }
    }
    true
}

fn find_font() -> Option<Font> {
    static NO_FONT_LOG: std::sync::Once = std::sync::Once::new();
    let preferred = lock_recovered(&PREFERRED_FAMILY).clone();
    if let Some(family) = preferred.as_deref() {
        let loaded = preferred_font_file(family).and_then(|file| load_font_file(&file));
        if let Some((font, _)) = loaded {
            return Some(font);
        }
        log_family_fallback_once(family);
    }
    let user = user_font_dir();
    // The best parsed candidate: lowest priority index, then first in walk order. A candidate can
    // only win by beating the held priority, so it is parsed only then, and the walk ends as soon
    // as the top-priority candidate parses. The selection matches a full walk followed by a
    // priority-ordered parse, without reading the rest of the tree.
    let mut best: Option<(usize, Font)> = None;
    let mut consider = |priority: usize, path: &std::path::Path| -> bool {
        if best.as_ref().is_some_and(|(held, _)| priority >= *held) {
            return true;
        }
        let Ok(bytes) = std::fs::read(path) else {
            return true;
        };
        match Font::from_bytes(bytes, FontSettings::default()) {
            Ok(font) => {
                best = Some((priority, font));
                priority != 0
            }
            Err(_) => true,
        }
    };
    // Chain the roots into the walk directly: no temporary Vec of existing roots.
    for root in FONT_DIRS
        .iter()
        .map(std::path::PathBuf::from)
        .chain(user)
        .filter(|root| root.exists())
    {
        if !visit_candidates(&root, 4, &mut consider) {
            break;
        }
    }
    if let Some((_, font)) = best {
        return Some(font);
    }

    // Last resort: a permissively licensed font shipped with the binary. The bytes are referenced
    // only on this failure path, so a machine with system fonts never faults them into RAM. The
    // parse goes straight to the caller: a cached copy here would stay resident beside the one the
    // font cache holds. A font-less machine re-parses it only after `unload`, which is rare. One
    // report per process names the actual outcome: fallback in use, or text skipped when the
    // bundled font is unreadable too.
    match Font::from_bytes(
        &include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf")[..],
        FontSettings::default(),
    ) {
        Ok(font) => {
            NO_FONT_LOG.call_once(|| {
                eprintln!(
                    "flamewm: no system font found; using bundled DejaVuSansMono fallback; blast_radius=works:non-text-ui|degraded:text"
                );
            });
            Some(font)
        }
        Err(error) => {
            let cause = ToString::to_string(&error);
            NO_FONT_LOG.call_once(|| eprintln!("{}", bundled_font_failure_notice(&cause)));
            None
        }
    }
}

/// One font at one pixel size: the only source of glyph advances and kerning.
///
/// Paint (`text_mask`), caret positions (`caret_positions`), hit-testing (`char_index_at`) and
/// layout width (`advance_width`) all go through the same shaping walk, so they cannot disagree.
struct Run<'a> {
    cache: &'a mut FontCache,
    style: &'a TextStyle,
}

impl Run<'_> {
    fn glyph(&mut self, c: char) -> Arc<GlyphMask> {
        if c == bidi::ZERO_WIDTH_NO_BREAK_SPACE {
            return Arc::new(GlyphMask {
                advance: 0.0,
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                coverage: Vec::new(),
            });
        }
        let key = (c, self.style.key);
        let tick = self.cache.tick();
        if let Some(entry) = self.cache.glyphs.get_mut(&key) {
            entry.used = tick;
            return Arc::clone(&entry.mask);
        }
        let face = self.cache.face_index(&key);
        let font = self.cache.face(face);
        // Metrics come from the same outline as the bitmap, so the size check needs no raster. An
        // oversized glyph keeps its advance (layout is unchanged) and paints as an empty mask.
        let metrics = font.metrics(c, self.style.px);
        let glyph = Arc::new(if mask_within_limits(metrics.width, metrics.height) {
            let (metrics, coverage) = font.rasterize(c, self.style.px);
            GlyphMask {
                advance: metrics.advance_width,
                left: metrics.xmin,
                top: metrics.height as i32 + metrics.ymin,
                width: metrics.width,
                height: metrics.height,
                coverage,
            }
        } else {
            GlyphMask {
                advance: metrics.advance_width,
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                coverage: Vec::new(),
            }
        });
        let bytes = glyph.coverage.len();
        if self.cache.make_room_for_glyph(bytes) {
            self.cache.glyphs.insert(
                key,
                GlyphEntry {
                    mask: Arc::clone(&glyph),
                    used: tick,
                },
            );
            self.cache.glyph_bytes += bytes;
        }
        glyph
    }

    /// Kerning between `left` and `right`, in px; zero when the font has no pair.
    fn kern(&self, left: char, right: char) -> f32 {
        self.cache
            .font
            .horizontal_kern(left, right, self.style.px)
            .unwrap_or(0.0)
    }

    /// Unrounded advance of `c`, the same value [`Self::glyph`] stores, without rasterizing a
    /// bitmap. Measurement and caret paths only need advances, so they must not pay for coverage
    /// they never paint; a painted glyph already carries its advance, so its cache entry answers
    /// here too and the two paths can never disagree.
    fn advance(&mut self, c: char) -> f32 {
        if c == bidi::ZERO_WIDTH_NO_BREAK_SPACE {
            return 0.0;
        }
        let key = (c, self.style.key);
        let tick = self.cache.tick();
        if let Some(entry) = self.cache.glyphs.get_mut(&key) {
            entry.used = tick;
            return entry.mask.advance;
        }
        if let Some(entry) = self.cache.advances.get_mut(&key) {
            entry.used = tick;
            return entry.width;
        }
        let face = self.cache.face_index(&key);
        let width = self
            .cache
            .face(face)
            .metrics(c, self.style.px)
            .advance_width;
        self.cache.make_room_for_advance();
        self.cache
            .advances
            .insert(key, AdvanceEntry { width, used: tick });
        width
    }

    /// Origins of `text`, cached when it fits, stitched from cached chunks when it does not.
    ///
    /// `None` only for a long run with no safe split point, where the caller streams the walk.
    fn shape(&mut self, text: &str) -> Option<Arc<ShapedRun>> {
        if text.len() <= SHAPED_TEXT_CAP {
            return Some(self.shape_chunk(text));
        }
        if text.len() > SHAPED_LONG_CAP {
            return self.shape_long(text);
        }
        // A stitched run is stored under the whole text, so a repeat call is one hash and a clone.
        let key = &self.style.key;
        let hash = self.cache.shaped.hash(key, text);
        if let Some(run) = self.cache.shaped.get(hash, key, text) {
            return Some(run);
        }
        let run = self.shape_long(text)?;
        self.cache.shaped.insert(
            hash,
            ShapedEntry {
                key: self.style.key,
                text: text.into(),
                run: Arc::clone(&run),
            },
        );
        Some(run)
    }

    /// One cached shaped run for `text`, which must fit [`SHAPED_TEXT_CAP`].
    fn shape_chunk(&mut self, text: &str) -> Arc<ShapedRun> {
        let key = &self.style.key;
        let hash = self.cache.shaped.hash(key, text);
        if let Some(run) = self.cache.shaped.get(hash, key, text) {
            return run;
        }
        let run = Arc::new(ShapedRun {
            origins: Arc::new(shape_origins(text, self)),
            mask: OnceLock::new(),
            steps: OnceLock::new(),
        });
        self.cache.shaped.insert(
            hash,
            ShapedEntry {
                key: self.style.key,
                text: text.into(),
                run: Arc::clone(&run),
            },
        );
        run
    }

    /// Stitches a long run from cached chunks split at safe boundaries.
    ///
    /// Each chunk's cached steps are replayed in order, so the assembled origins are the exact
    /// f32 values one sequential walk produces. `None` when no safe boundary exists in the prefix.
    fn shape_long(&mut self, text: &str) -> Option<Arc<ShapedRun>> {
        let mut origins = Vec::with_capacity(text.chars().count() + 1);
        let mut pen = 0.0f32;
        let mut prev: Option<char> = None;
        let mut rest = text;
        while !rest.is_empty() {
            let (chunk, tail) = if rest.len() <= SHAPED_TEXT_CAP {
                (rest, "")
            } else {
                let split =
                    chunk_split(rest, SHAPED_TEXT_CAP, |left, right| self.kern(left, right))?;
                (&rest[..split], &rest[split..])
            };
            let shaped = self.shape_chunk(chunk);
            let steps = Arc::clone(
                shaped
                    .steps
                    .get_or_init(|| Arc::new(self.measure_steps(chunk))),
            );
            let boundary = match (prev, chunk.chars().next()) {
                (Some(left), Some(first)) => self.kern(left, first),
                _ => 0.0,
            };
            replay_chunk(&mut origins, &mut pen, boundary, &steps);
            prev = chunk.chars().last();
            rest = tail;
        }
        origins.push(pen);
        Some(Arc::new(ShapedRun {
            origins: Arc::new(origins),
            mask: OnceLock::new(),
            steps: OnceLock::new(),
        }))
    }

    /// Measures the pen steps of `text` in the same order [`walk_origins`] applies them.
    fn measure_steps(&mut self, text: &str) -> RunSteps {
        let mut kerns = Vec::new();
        let mut advances = Vec::new();
        let mut prev = None;
        for character in text.chars() {
            if let Some(left) = prev {
                kerns.push(self.kern(left, character));
            }
            advances.push(self.advance(character));
            prev = Some(character);
        }
        RunSteps { kerns, advances }
    }

    fn mask(&mut self, text: &str, coverage: &mut Vec<u8>) -> (i32, i32, u32, u32) {
        let shaped = self.shape(text);
        if let Some(mask) = shaped.as_ref().and_then(|shaped| shaped.mask.get()) {
            coverage.clear();
            coverage.extend_from_slice(&mask.coverage);
            return (mask.x, mask.y, mask.width, mask.height);
        }

        let origins = shaped.as_ref().map(|shaped| shaped.origins.as_slice());
        let (x, y, width, height) = compose_mask(coverage, text, origins, self);
        if let Some(shaped) = shaped
            && coverage.len() <= SHAPED_MASK_CAP
        {
            let _ = shaped.mask.set(TextMask {
                x,
                y,
                width,
                height,
                coverage: coverage.clone(),
            });
        }
        (x, y, width, height)
    }
}

/// Runs `f` with the font at the given style, or returns `None` when no font is usable.
fn with_run<R>(style: &TextStyle, f: impl FnOnce(&mut Run<'_>) -> R) -> Option<R> {
    let mut guard = lock_recovered(&FONT);
    if font_search_due(&guard, std::time::Instant::now()) {
        *guard = match find_font() {
            Some(font) => FontSlot::Loaded(Box::new(FontCache::new(font))),
            None => FontSlot::NoFont {
                retry_at: std::time::Instant::now() + NO_FONT_RETRY,
            },
        };
    }
    let FontSlot::Loaded(cache) = &mut *guard else {
        return None;
    };
    cache.sync_fallback_generation();
    Some(f(&mut Run { cache, style }))
}

/// Releases glyph bitmaps, advances and shaped runs, keeping the parsed fonts.
///
/// Font bitmaps dominate the subsystem's resident memory once a session has painted many sizes,
/// and an idle desktop never asks for them again. Call this from an idle handler; the next paint
/// re-rasterizes only the glyphs it actually draws. Returns `true` when a font was loaded.
pub fn trim_caches() -> bool {
    let mut guard = lock_recovered(&FONT);
    let FontSlot::Loaded(cache) = &mut *guard else {
        return false;
    };
    cache.glyphs.clear();
    cache.glyph_bytes = 0;
    cache.advances.clear();
    cache.shaped.clear();
    cache.glyphs.shrink_to_fit();
    cache.advances.shrink_to_fit();
    cache.shaped.shrink_to_fit();
    true
}

/// Drops the caches and the parsed font file, returning all of the subsystem's memory.
///
/// The next text call finds and parses the font again (a file read plus a parse, paid once).
/// Use under memory pressure, not on every idle tick. Returns `true` when a font was loaded.
pub fn unload() -> bool {
    let mut guard = lock_recovered(&FONT);
    let had_font = matches!(*guard, FontSlot::Loaded(_));
    // Back to `Unsearched` so the next call searches again instead of caching "no font".
    *guard = FontSlot::Unsearched;
    had_font
}

/// Cached glyph and advance entry counts, or `None` when no font is loaded.
///
/// Reported by perf harnesses so the cache bound is observable without absolute numbers.
#[must_use]
pub fn cache_stats() -> Option<(usize, usize)> {
    let guard = lock_recovered(&FONT);
    let FontSlot::Loaded(cache) = &*guard else {
        return None;
    };
    Some((cache.glyphs.len(), cache.advances.len()))
}

/// Visits each inkable glyph of `text` with its fractional pen origin, in paint order.
/// Whitespace advances the pen but has no bitmap, so it is skipped instead of rasterized. The
/// pen is accumulated in f32; nothing is rounded per glyph. Long runs that bypass the shape
/// cache stream their origins so paint does not need an extra array proportional to their length.
fn for_each_glyph(
    text: &str,
    origins: Option<&[f32]>,
    run: &mut Run<'_>,
    mut visit: impl FnMut(f32, &GlyphMask),
) {
    if let Some(origins) = origins {
        for (character, &origin) in text.chars().zip(origins) {
            if !character.is_whitespace() {
                visit(origin, run.glyph(character).as_ref());
            }
        }
        return;
    }
    let mut pen = 0.0f32;
    let mut prev: Option<char> = None;
    for character in text.chars() {
        if let Some(left) = prev {
            pen += run.kern(left, character);
        }
        if character.is_whitespace() {
            pen += run.advance(character);
        } else {
            let glyph = run.glyph(character);
            visit(pen, glyph.as_ref());
            pen += glyph.advance;
        }
        prev = Some(character);
    }
}

/// Visits each char boundary, including the run end, without rasterizing glyphs.
fn walk_origins(text: &str, run: &mut Run<'_>, mut visit: impl FnMut(usize, f32)) -> f32 {
    let mut pen = 0.0f32;
    let mut prev: Option<char> = None;
    let mut index = 0;
    for character in text.chars() {
        if let Some(left) = prev {
            pen += run.kern(left, character);
        }
        visit(index, pen);
        pen += run.advance(character);
        prev = Some(character);
        index += 1;
    }
    visit(index, pen);
    pen
}

fn shape_origins(text: &str, run: &mut Run<'_>) -> Vec<f32> {
    let mut origins = Vec::with_capacity(text.chars().count() + 1);
    walk_origins(text, run, |_, pen| origins.push(pen));
    origins
}

/// Largest char boundary at or before `limit` where `text` may be split.
///
/// Both neighbours must be ASCII: grapheme cluster extensions are non-ASCII, and CR LF is the
/// only ASCII pair inside one cluster. The pair must also kern by zero, so a chunk boundary never
/// separates a kerned pair. `None` when the prefix has no such boundary.
fn chunk_split(text: &str, limit: usize, kern: impl Fn(char, char) -> f32) -> Option<usize> {
    let mut split = None;
    let mut prev: Option<char> = None;
    for (index, character) in text.char_indices() {
        if index > limit {
            break;
        }
        if let Some(left) = prev
            && left.is_ascii()
            && character.is_ascii()
            && !(left == '\r' && character == '\n')
            && kern(left, character) == 0.0
        {
            split = Some(index);
        }
        prev = Some(character);
    }
    split
}

/// Appends one chunk's origins, continuing `pen` with the same f32 operations as [`walk_origins`].
fn replay_chunk(origins: &mut Vec<f32>, pen: &mut f32, boundary_kern: f32, steps: &RunSteps) {
    for (index, &advance) in steps.advances.iter().enumerate() {
        *pen += if index == 0 {
            boundary_kern
        } else {
            steps.kerns[index - 1]
        };
        origins.push(*pen);
        *pen += advance;
    }
}

/// Advance width of `text` at `size` px, in fractional px. `None` when no font is installed.
#[must_use]
pub fn advance_width(text: &str, size: f32) -> Option<f32> {
    TextStyle::new(size, 1.0, None)?.advance_width(text)
}

/// Caret x of every char boundary in `text` at `size` px, relative to the run origin.
///
/// `result[i]` is where a caret before char `i` sits; `result[chars]` is the end of the run.
/// `None` when no font is installed.
#[must_use]
pub fn caret_positions(text: &str, size: f32) -> Option<Vec<f32>> {
    TextStyle::new(size, 1.0, None)?.caret_positions(text)
}

pub(crate) fn shared_caret_positions(text: &str, size: f32) -> Option<Arc<Vec<f32>>> {
    TextStyle::new(size, 1.0, None)?.shared_carets(text)
}

/// Left and right edges, in run-relative px, of the selection between logical char boundaries
/// `start` and `end`, in either order. Right-to-left text draws later boundaries further left, so
/// the edges are the smaller and the larger caret position. A selection inside one run gets exactly
/// its edges; a selection that crosses runs of different direction also covers the text between
/// them. `None` when no font is installed or a boundary is past the end of the run.
#[must_use]
pub fn selection_span(text: &str, size: f32, start: usize, end: usize) -> Option<(f32, f32)> {
    let carets = shared_caret_positions(text, size)?;
    let (first, last) = (*carets.get(start)?, *carets.get(end)?);
    Some((first.min(last), first.max(last)))
}

/// Char index whose caret boundary is nearest to `x` (run-relative px), clamped to the run.
///
/// Inverse of [`caret_positions`]: `char_index_at(t, s, caret_positions(t, s)[k])` is `k`.
#[must_use]
pub fn char_index_at(text: &str, size: f32, x: f32) -> Option<usize> {
    TextStyle::new(size, 1.0, None)?.char_index_at(text, x)
}

impl TextStyle {
    /// Advance width in device pixels.
    #[must_use]
    pub fn advance_width(&self, text: &str) -> Option<f32> {
        let drawn = bidi::visual(text);
        with_run(self, |run| match run.shape(&drawn.text) {
            Some(shaped) => shaped.origins.last().copied().unwrap_or_default(),
            None => walk_origins(&drawn.text, run, |_, _| {}),
        })
    }

    /// Caret x of each logical char boundary: the drawn position of the boundary, so right-to-left
    /// text reads its carets from right to left.
    fn shared_carets(&self, text: &str) -> Option<Arc<Vec<f32>>> {
        let drawn = bidi::visual(text);
        with_run(self, |run| {
            let origins = match run.shape(&drawn.text) {
                Some(shaped) => Arc::clone(&shaped.origins),
                None => Arc::new(shape_origins(&drawn.text, run)),
            };
            match &drawn.caret {
                None => origins,
                Some(caret) => Arc::new(caret.iter().map(|&boundary| origins[boundary]).collect()),
            }
        })
    }

    /// Caret boundaries in device pixels.
    #[must_use]
    pub fn caret_positions(&self, text: &str) -> Option<Vec<f32>> {
        Some(Arc::unwrap_or_clone(self.shared_carets(text)?))
    }

    /// Index of the caret nearest to `x` device pixels.
    #[must_use]
    pub fn char_index_at(&self, text: &str, x: f32) -> Option<usize> {
        let carets = self.shared_carets(text)?;
        let mut best = 0;
        let mut best_distance = f32::INFINITY;
        for (index, &pen) in carets.iter().enumerate() {
            let distance = (pen - x).abs();
            if distance < best_distance {
                best = index;
                best_distance = distance;
            }
        }
        Some(best)
    }
}

/// Rasterizes `text` at `size` pixels with its baseline at (`pen_x`, `baseline_y`).
///
/// Returns `None` when no usable font is installed. White space still advances the pen, so the
/// layout matches a proportional font.
#[must_use]
pub fn text_mask(text: &str, size: f32, pen_x: f32, baseline_y: f32) -> Option<TextMask> {
    TextStyle::new(size, 1.0, None)?.text_mask(text, pen_x, baseline_y)
}

impl TextStyle {
    /// Rasterizes at the given device-pixel pen and baseline.
    #[must_use]
    pub fn text_mask(&self, text: &str, pen_x: f32, baseline_y: f32) -> Option<TextMask> {
        let mut coverage = take_coverage();
        let Some((x, y, width, height)) =
            rasterize_text_mask(&mut coverage, text, self, pen_x, baseline_y)
        else {
            reclaim_coverage(coverage);
            return None;
        };
        Some(TextMask {
            x,
            y,
            width,
            height,
            coverage,
        })
    }
}

/// Fills a caller-owned `coverage` buffer (clearing and reusing its capacity)
/// and returns the mask geometry. Both [`text_mask`] and [`SharedBuffers::text_mask`]
/// call this, so they cannot drift in geometry or pixel value.
fn rasterize_text_mask(
    coverage: &mut Vec<u8>,
    text: &str,
    style: &TextStyle,
    pen_x: f32,
    baseline_y: f32,
) -> Option<(i32, i32, u32, u32)> {
    if text.is_empty() {
        return None;
    }
    with_run(style, |run| {
        // Glyphs are drawn in visual order: a right-to-left line is reversed before shaping, so the
        // shape cache, the origins and the coverage all describe the string that is drawn.
        let drawn = bidi::visual(text);
        let (x, y, width, height) = run.mask(&drawn.text, coverage);
        (
            (pen_x.round() as i32).saturating_add(x),
            (baseline_y.round() as i32).saturating_add(y),
            width,
            height,
        )
    })
}

fn compose_mask(
    coverage: &mut Vec<u8>,
    text: &str,
    origins: Option<&[f32]>,
    run: &mut Run<'_>,
) -> (i32, i32, u32, u32) {
    let (mut min_x, mut min_y) = (i32::MAX, i32::MAX);
    let (mut max_x, mut max_y) = (i32::MIN, i32::MIN);
    let mut inked = false;
    for_each_glyph(text, origins, run, |origin, glyph| {
        // Each origin rounds once on its own; the pen itself never accumulates rounding.
        if glyph.width == 0 || glyph.height == 0 {
            return;
        }
        inked = true;
        // Saturating: a pen far past i32::MAX (huge sizes) must not overflow in debug builds.
        let left = (origin.round() as i32).saturating_add(glyph.left);
        let top = -glyph.top;
        min_x = min_x.min(left);
        min_y = min_y.min(top);
        max_x = max_x.max(left.saturating_add(glyph.width as i32));
        max_y = max_y.max(top.saturating_add(glyph.height as i32));
    });
    if !inked {
        coverage.clear();
        return (0, 0, 0, 0);
    }

    let width = max_x.saturating_sub(min_x).max(0) as u32;
    let height = max_y.saturating_sub(min_y).max(0) as u32;
    coverage.clear();
    // A run over the mask limit paints nothing, like a run with no ink. Layout uses advances, so
    // it is unaffected.
    if !mask_within_limits(width as usize, height as usize) {
        return (0, 0, 0, 0);
    }
    coverage.resize(width as usize * height as usize, 0u8);

    for_each_glyph(text, origins, run, |origin, glyph| {
        if glyph.width == 0 || glyph.height == 0 {
            return;
        }
        let base_x = (origin.round() as i32)
            .saturating_add(glyph.left)
            .saturating_sub(min_x);
        let base_y = (-glyph.top).saturating_sub(min_y);
        for row in 0..glyph.height {
            let y = base_y.saturating_add(row as i32);
            if y < 0 || y >= height as i32 {
                continue;
            }
            let src = &glyph.coverage[row * glyph.width..(row + 1) * glyph.width];
            let dst_start = y as usize * width as usize + base_x.max(0) as usize;
            let skip = base_x.saturating_neg().max(0) as usize;
            let span = glyph.width.saturating_sub(skip);
            if span == 0 || dst_start >= coverage.len() {
                continue;
            }
            let dst_end = (dst_start + span).min(coverage.len());
            let take = dst_end - dst_start;
            coverage[dst_start..dst_end].copy_from_slice(&src[skip..skip + take]);
        }
    });

    (min_x, min_y, width, height)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn mask_limits_admit_ui_sizes_and_refuse_oversized_masks() {
        assert!(mask_within_limits(512, 512));
        assert!(mask_within_limits(MAX_MASK_SIDE, MAX_MASK_SIDE / 4));
        assert!(mask_within_limits(4096, 4096));
        assert!(!mask_within_limits(MAX_MASK_SIDE + 1, 1));
        assert!(!mask_within_limits(1, MAX_MASK_SIDE + 1));
        assert!(!mask_within_limits(4096, 4097));
        assert!(!mask_within_limits(usize::MAX, 2));
    }

    #[test]
    fn bundled_font_failure_notice_names_cause_and_blast_radius() {
        let notice = bundled_font_failure_notice("bad table");
        assert!(notice.contains("bundled DejaVuSansMono fallback is unreadable (bad table)"));
        assert!(notice.contains("skipping text"));
        assert!(notice.contains("blast_radius=works:non-text-ui|degraded:text"));
    }

    /// The font file is walked, read and parsed once per test binary. Every test asks for it, and
    /// the reference sums ask once per sample string, so an uncached lookup dominated the run.
    fn test_font() -> Option<&'static Font> {
        static FONT: std::sync::OnceLock<Option<Font>> = std::sync::OnceLock::new();
        FONT.get_or_init(find_font).as_ref()
    }

    fn any_font() -> bool {
        test_font().is_some()
    }

    #[test]
    fn shaped_runs_reuse_only_identical_text_and_style_in_one_font_generation() {
        let font = test_font().expect("font");
        let mut cache = FontCache::new(font.clone());
        let style = TextStyle::new(12.0, 2.0, Some("ja")).expect("style");
        let text = "AV To";
        let mut run = Run {
            cache: &mut cache,
            style: &style,
        };
        let original = run.shape(text).expect("cached run");
        assert!(Arc::ptr_eq(&original, &run.shape(text).expect("hit")));
        assert!(run.cache.glyphs.is_empty(), "shaping does not rasterize");
        assert!(!Arc::ptr_eq(
            &original,
            &run.shape("To AV").expect("other text")
        ));
        for (size, scale, language) in [(24.0, 2.0, "ja"), (12.0, 1.0, "ja"), (12.0, 2.0, "en")] {
            let style = TextStyle::new(size, scale, Some(language)).expect("style");
            let mut run = Run {
                cache: &mut cache,
                style: &style,
            };
            assert!(!Arc::ptr_eq(
                &original,
                &run.shape(text).expect("other style")
            ));
        }
        let equivalent = TextStyle::new(24.0, 1.0, Some("ja")).expect("style");
        let mut run = Run {
            cache: &mut cache,
            style: &equivalent,
        };
        assert!(Arc::ptr_eq(
            &original,
            &run.shape(text).expect("same pixels")
        ));
        let mut next_generation = FontCache::new(font.clone());
        let mut run = Run {
            cache: &mut next_generation,
            style: &style,
        };
        let fresh = run.shape(text).expect("fresh generation");
        assert!(!Arc::ptr_eq(&original, &fresh));
        assert_eq!(original.origins, fresh.origins);
    }

    #[test]
    fn repeated_mask_reuses_coverage_and_skips_glyph_cache() {
        let mut cache = FontCache::new(test_font().expect("font").clone());
        let style = TextStyle::new(24.0, 1.0, None).expect("style");
        let mut run = Run {
            cache: &mut cache,
            style: &style,
        };
        let mut coverage = Vec::new();
        let text = "AV To";
        let expected = compose_mask(&mut coverage, text, None, &mut run);
        let expected_bytes = coverage.clone();
        assert_eq!(run.mask(text, &mut coverage), expected);
        assert_eq!(coverage, expected_bytes);

        run.cache.glyphs.clear();
        run.cache.glyph_bytes = 0;
        let ptr = coverage.as_ptr();
        assert_eq!(run.mask(text, &mut coverage), expected);
        assert_eq!(coverage, expected_bytes);
        assert_eq!(coverage.as_ptr(), ptr, "the caller's allocation is reused");
        assert!(
            run.cache.glyphs.is_empty(),
            "the warm mask skips glyph lookups"
        );
    }

    #[test]
    fn shaped_cache_bounds_entries_text_and_mask_bytes() {
        let mut cache = FontCache::new(test_font().expect("font").clone());
        let style = TextStyle::new(64.0, 1.0, None).expect("style");
        let mut run = Run {
            cache: &mut cache,
            style: &style,
        };
        for i in 0..SHAPED_SLOTS * 2 {
            assert!(run.shape(&format!("label {i}")).is_some());
        }
        assert!(run.cache.shaped.entries.len() <= SHAPED_SLOTS as usize);
        let long = "W".repeat(SHAPED_TEXT_CAP + 1);
        let mut reference = Vec::new();
        walk_origins(&long, &mut run, |_, pen| reference.push(pen));
        match run.shape(&long) {
            Some(shaped) => assert_eq!(shaped.origins.as_slice(), reference.as_slice()),
            // No zero-kern ASCII boundary in this face: the long run keeps streaming.
            None => assert!(
                chunk_split(&long, SHAPED_TEXT_CAP, |left, right| run.kern(left, right)).is_none()
            ),
        }
        // 20 glyphs at 64 px compose a ~1.1k px wide mask: over SHAPED_MASK_CAP bytes but
        // under MAX_MASK_SIDE, so the mask is rasterized and must still not be retained.
        let text = "W".repeat(20);
        let shaped = run.shape(&text).expect("small text");
        let mut coverage = Vec::new();
        run.mask(&text, &mut coverage);
        assert!(coverage.len() > SHAPED_MASK_CAP);
        assert!(
            shaped.mask.get().is_none(),
            "large coverage is not retained"
        );
    }

    #[test]
    fn fallback_hits_respect_pixel_size_and_language() {
        let mut cache = FontCache::new(test_font().expect("font").clone());
        let character = '\u{10fffd}';
        assert_eq!(cache.font.lookup_glyph_index(character), 0);
        for (index, (size, scale, language)) in [
            (12.0, 1.0, "ja"),
            (24.0, 1.0, "ja"),
            (12.0, 3.0, "ja"),
            (12.0, 1.0, "en"),
        ]
        .into_iter()
        .enumerate()
        {
            let style = TextStyle::new(size, scale, Some(language)).expect("style");
            cache.fallbacks.insert(
                (character, style.key),
                FallbackEntry {
                    face: Some(index),
                    used: 0,
                },
            );
        }
        let keys: Vec<_> = cache
            .fallbacks
            .iter()
            .map(|(key, entry)| (*key, entry.face))
            .collect();
        for (key, expected) in keys {
            assert_eq!(cache.face_index(&key), expected);
        }
    }

    #[test]
    fn bundled_font_fallback_parses_and_inks_a_glyph() {
        // The bundled asset is the last resort after every system candidate fails. It must parse
        // and rasterize on its own, independent of what fonts the host happens to have installed.
        let fallback = Font::from_bytes(
            &include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf")[..],
            FontSettings::default(),
        )
        .expect("bundled DejaVuSansMono fallback must parse");
        let (_, coverage) = fallback.rasterize('A', 24.0);
        assert!(
            coverage.iter().any(|&value| value > 0),
            "bundled fallback must ink a visible glyph"
        );
        assert!(
            find_font().is_some(),
            "find_font must yield a font even when system candidates fail"
        );
    }

    #[test]
    fn candidate_walk_lists_files_before_subdirectories_and_stops_on_request() {
        let root = std::env::temp_dir().join(format!("flamewm-glyph-walk-{}", std::process::id()));
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("scratch font tree");
        std::fs::write(root.join("DejaVuSans.ttf"), b"").expect("candidate file");
        std::fs::write(nested.join("IBMPlexSans-Regular.ttf"), b"").expect("candidate file");
        let mut seen = Vec::new();
        let completed =
            visit_candidates(&root, 4, &mut |priority: usize, path: &std::path::Path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_owned();
                seen.push((priority, name));
                true
            });
        let mut stopped = Vec::new();
        let stopped_completed =
            visit_candidates(&root, 4, &mut |priority: usize, _path: &std::path::Path| {
                stopped.push(priority);
                false
            });
        std::fs::remove_dir_all(&root).expect("remove scratch font tree");
        assert!(completed);
        assert_eq!(
            seen,
            vec![
                (2, "DejaVuSans.ttf".to_owned()),
                (0, "IBMPlexSans-Regular.ttf".to_owned()),
            ]
        );
        assert!(!stopped_completed);
        assert_eq!(stopped, vec![2]);
    }

    #[test]
    fn fontconfig_charset_lists_points_and_ranges() {
        let charset = "20-7e a0-ff 1f680";
        assert!(charset_includes(charset, 0x41));
        assert!(charset_includes(charset, 0x20));
        assert!(charset_includes(charset, 0xff));
        assert!(charset_includes(charset, 0x1f680));
        assert!(!charset_includes(charset, 0x7f));
        assert!(!charset_includes(charset, 0x1f681));
        assert!(!charset_includes("", 0x41));
    }

    #[test]
    fn ink_probe_separates_outlined_glyphs_from_blank_ones() {
        // Bitmap-only faces (colour emoji) have no outline and so fail this probe the same way a space does.
        let font = Font::from_bytes(
            &include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf")[..],
            FontSettings::default(),
        )
        .expect("bundled DejaVuSansMono fallback must parse");
        assert!(draws_ink(&font, 'A'));
        assert!(!draws_ink(&font, ' '));
    }

    #[test]
    fn blank_characters_keep_their_advance_instead_of_a_placeholder() {
        assert!(is_visible_char('🚀'));
        assert!(is_visible_char('A'));
        assert!(!is_visible_char(' '));
        assert!(!is_visible_char('\u{3000}'));
        assert!(!is_visible_char('\t'));
        assert!(!is_visible_char('\u{AD}'));
    }

    #[test]
    fn empty_text_produces_no_mask() {
        assert!(text_mask("", 14.0, 0.0, 0.0).is_none());
        assert!(text_mask("A", 0.0, 0.0, 0.0).is_none());
    }

    #[test]
    fn production_text_mask_reuses_reclaimed_capacity() {
        if !any_font() {
            return;
        }
        COVERAGE_POOL.with(|pool| pool.borrow_mut().clear());
        let wide = text_mask("a wide sample label", 24.0, 0.0, 24.0).expect("wide");
        let capacity = wide.coverage.capacity();
        reclaim_coverage(wide.coverage);
        let warm = text_mask("Hi", 24.0, 0.0, 24.0).expect("warm");
        reclaim_coverage(warm.coverage);
        let reused = text_mask("Hi", 24.0, 0.0, 24.0).expect("reused");
        assert_eq!(
            reused.coverage.capacity(),
            capacity,
            "the production path refills the reclaimed buffer"
        );
        reclaim_coverage(reused.coverage);
        COVERAGE_POOL.with(|pool| pool.borrow_mut().clear());
    }

    #[test]
    fn coverage_pool_is_bounded() {
        COVERAGE_POOL.with(|pool| pool.borrow_mut().clear());
        reclaim_coverage(Vec::with_capacity(REUSABLE_COVERAGE_CAP + 1));
        assert_eq!(pooled_coverage_buffers(), 0);
        for _ in 0..COVERAGE_POOL_CAP + 8 {
            reclaim_coverage(Vec::new());
        }
        assert!(COVERAGE_POOL.with(|pool| pool.borrow().len()) <= COVERAGE_POOL_CAP);
        COVERAGE_POOL.with(|pool| pool.borrow_mut().clear());
    }

    #[test]
    fn a_visible_glyph_covers_pixels() {
        if !any_font() {
            return;
        }
        let mask = text_mask("A", 24.0, 0.0, 24.0).expect("mask");
        assert!(mask.width > 0 && mask.height > 0, "glyph has a bitmap");
        assert_eq!(
            mask.coverage.len(),
            (mask.width * mask.height) as usize,
            "coverage is one byte per pixel"
        );
        assert!(
            mask.coverage.iter().any(|&coverage| coverage > 0),
            "an 'A' must ink some pixels"
        );
    }

    #[test]
    fn a_longer_run_is_wider_than_a_shorter_one() {
        if !any_font() {
            return;
        }
        let short = text_mask("I", 20.0, 0.0, 20.0).expect("short");
        let long = text_mask("IIII", 20.0, 0.0, 20.0).expect("long");
        assert!(
            long.width > short.width,
            "advancing the pen must widen the mask: {} vs {}",
            long.width,
            short.width
        );
    }

    /// Strings of 1..=200 chars mixing ASCII, spaces, kerning pairs and a wide non-Latin glyph.
    /// Waits, bounded, until the fallback worker has answered `character` with no language tag. Paint never
    /// blocks on the worker, so tests that expect a resolved face wait here instead.
    pub(crate) fn await_fallback_answer(character: char) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while super::fallback_answer((character, None)).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "fallback worker did not answer {character:?}"
            );
            std::thread::yield_now();
        }
    }

    /// Waits until every non-ASCII character of `text` has its fallback answer. Until then a character the
    /// primary face lacks draws its .notdef advance, and the re-raster after the answer moves the carets, so a
    /// measurement taken first depends on which other test already resolved the character.
    fn await_fallbacks(text: &str) {
        for character in text.chars().filter(|character| !character.is_ascii()) {
            await_fallback_answer(character);
        }
    }

    fn sample_strings() -> Vec<String> {
        const PIECES: &[&str] = &["AV", "To", "Wa", " ", "x", "ilm", "日", "W", "ff", "./"];
        (1..=200)
            .map(|len| {
                (0..len)
                    .map(|i| PIECES[(i * 7 + len) % PIECES.len()])
                    .collect::<String>()
                    .chars()
                    .take(len)
                    .collect()
            })
            .collect()
    }

    /// Unrounded advance plus kerning, summed from the font files, as a reference for the shared pen model.
    /// Each character's advance comes from the face that draws it (the chosen face, or the installed fallback for a
    /// character it lacks), so the reference matches what paint places.
    fn reference_advance(text: &str, px: f32) -> f32 {
        // One shared table, so each fallback character is resolved once for the whole test, as in paint.
        static CACHE: std::sync::OnceLock<std::sync::Mutex<super::FontCache>> =
            std::sync::OnceLock::new();
        let cell = CACHE.get_or_init(|| {
            std::sync::Mutex::new(super::FontCache::new(test_font().expect("font").clone()))
        });
        let mut cache = cell.lock().expect("reference cache");
        let chars: Vec<char> = text.chars().collect();
        let mut sum = 0.0f32;
        for (i, &c) in chars.iter().enumerate() {
            if i > 0 {
                sum += cache
                    .font
                    .horizontal_kern(chars[i - 1], c, px)
                    .unwrap_or(0.0);
            }
            let face = cache.face_index(&glyph_key(c, px.to_bits()));
            sum += cache.face(face).metrics(c, px).advance_width;
        }
        sum
    }

    #[test]
    fn caret_end_matches_unrounded_reference_within_half_px() {
        if !any_font() {
            return;
        }
        for size in [11.0f32, 13.0, 14.5, 20.0] {
            for text in sample_strings() {
                await_fallbacks(&text);
                let carets = caret_positions(&text, size).expect("carets");
                assert_eq!(carets.len(), text.chars().count() + 1);
                let end = *carets.last().expect("end");
                let expected = reference_advance(&text, size);
                assert!(
                    (end - expected).abs() < 0.5,
                    "{size}px {} chars: caret end {end} vs reference {expected}",
                    text.chars().count()
                );
                assert!(
                    carets.windows(2).all(|pair| pair[0] <= pair[1]),
                    "caret positions must not go backwards"
                );
            }
        }
    }

    #[test]
    fn caret_after_each_prefix_matches_the_next_glyph_origin_within_half_px() {
        if !any_font() {
            return;
        }
        // 40+ chars: mixed widths (wide CJK, narrow i/l, spaces) and kerned pairs (AV, To, Wa).
        let text = "Wi AVAST, Tofu: ilm 日本 Wa ff W./ VAT To ilm AVocado";
        assert!(text.chars().count() >= 40);
        await_fallbacks(text);
        for size in [13.0f32, 15.0] {
            let carets = caret_positions(text, size).expect("carets");
            let chars: Vec<char> = text.chars().collect();
            for k in 1..=chars.len() {
                // The glyph origin the paint path uses for char k is origins[k]; a caret before
                // it must sit at the same x, as must the advance of the prefix that precedes it.
                let prefix: String = chars[..k].iter().collect();
                let prefix_end = advance_width(&prefix, size).expect("advance");
                assert!(
                    (carets[k] - prefix_end).abs() < 0.5,
                    "{size}px prefix {k}: caret {} vs prefix advance {prefix_end}",
                    carets[k]
                );
            }
        }
    }

    #[test]
    fn repeated_glyph_run_does_not_drift_per_letter() {
        if !any_font() {
            return;
        }
        // Per-glyph rounding of the advance would drift linearly with the letter count.
        let px = 13.0;
        let one = advance_width("I", px).expect("advance");
        let long = advance_width(&"I".repeat(200), px).expect("advance");
        assert!(
            (long - 200.0 * one).abs() < 0.5,
            "200 I's: {long} vs 200 * {one}"
        );
    }

    /// Reference nearest-caret search for the shaped origins.
    fn nearest_caret(origins: &[f32], x: f32) -> usize {
        let mut best = 0usize;
        let mut best_distance = f32::INFINITY;
        for (index, origin) in origins.iter().enumerate() {
            let distance = (origin - x).abs();
            if distance < best_distance {
                best = index;
                best_distance = distance;
            }
        }
        best
    }

    #[test]
    fn caret_hit_test_round_trips_every_boundary() {
        if !any_font() {
            return;
        }
        for size in [13.0f32, 16.0] {
            for text in sample_strings() {
                await_fallbacks(&text);
                let carets = caret_positions(&text, size).expect("carets");
                for (index, &x) in carets.iter().enumerate() {
                    assert_eq!(
                        nearest_caret(&carets, x),
                        index,
                        "{size}px boundary {index} of {text:?}"
                    );
                }
                let end = *carets.last().expect("end");
                let mid = carets.len() / 2;
                assert_eq!(char_index_at(&text, size, carets[mid]), Some(mid));
                assert_eq!(
                    char_index_at(&text, size, end + 500.0),
                    Some(text.chars().count())
                );
                assert_eq!(char_index_at(&text, size, -500.0), Some(0));
            }
        }
    }

    #[test]
    fn selection_span_orders_right_to_left_edges() {
        if !any_font() {
            return;
        }
        let text = "אבג";
        let size = 16.0;
        await_fallbacks(text);
        let carets = caret_positions(text, size).expect("carets");
        let low = carets.iter().copied().fold(f32::INFINITY, f32::min);
        let high = carets.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        // Either argument order selects the same span, and the whole run is covered.
        assert_eq!(selection_span(text, size, 0, 3), Some((low, high)));
        assert_eq!(selection_span(text, size, 3, 0), Some((low, high)));
        // One letter: its two edges, left before right.
        let (left, right) = selection_span(text, size, 0, 1).expect("span");
        assert!(left < right);
        assert_eq!(selection_span(text, size, 0, 4), None);
    }

    #[test]
    fn spaces_advance_without_inking() {
        if !any_font() {
            return;
        }
        let mask = text_mask("A   A", 20.0, 0.0, 20.0).expect("mask");
        assert!(mask.width > 0);
        // The interior gap between the two glyphs has no ink on its middle row band.
        let row = mask.width as usize * (mask.height as usize / 2);
        let interior = &mask.coverage[row..row + mask.width as usize];
        assert!(interior.contains(&0), "the spaces stay clear");
    }

    #[test]
    fn trimming_caches_keeps_text_identical() {
        if !any_font() {
            return;
        }
        let before = text_mask("Ag 13", 18.0, 0.0, 18.0).expect("mask");
        // Another test in this binary may unload first; either way text must stay identical.
        let _ = trim_caches();
        let after = text_mask("Ag 13", 18.0, 0.0, 18.0).expect("mask");
        assert_eq!(
            before.coverage, after.coverage,
            "re-rasterized mask is equal"
        );
        assert_eq!((before.x, before.y), (after.x, after.y));
    }

    #[test]
    fn a_font_less_search_is_repeated_once_its_retry_is_due() {
        use super::{FontSlot, NO_FONT_RETRY, font_search_due};
        let now = std::time::Instant::now();
        assert!(font_search_due(&FontSlot::Unsearched, now));
        let waiting = FontSlot::NoFont {
            retry_at: now + NO_FONT_RETRY,
        };
        assert!(
            !font_search_due(&waiting, now),
            "a font-less result is kept until its retry time"
        );
        let due = FontSlot::NoFont { retry_at: now };
        assert!(font_search_due(&due, now), "a due retry searches again");
    }

    #[test]
    fn unload_reloads_the_font_lazily() {
        if !any_font() {
            return;
        }
        let before = text_mask("B", 16.0, 0.0, 16.0).expect("mask");
        let _ = unload();
        let after = text_mask("B", 16.0, 0.0, 16.0).expect("mask");
        assert_eq!(
            before.coverage, after.coverage,
            "reloaded font draws the same"
        );
    }

    /// Synthetic cached glyph: `bytes` coverage bytes, last used at tick `used`. No font parse.
    fn fake_glyph(bytes: usize, used: u64) -> GlyphEntry {
        GlyphEntry {
            mask: Arc::new(GlyphMask {
                advance: 0.0,
                left: 0,
                top: 0,
                width: 1,
                height: 1,
                coverage: vec![0; bytes],
            }),
            used,
        }
    }

    fn glyph_key(character: char, size: u32) -> GlyphKey {
        (
            character,
            RunKey {
                px: size,
                language: None,
            },
        )
    }

    #[test]
    fn fallback_cache_batch_eviction_keeps_hot_and_negative_entries() {
        let mut fallbacks: FastMap<GlyphKey, FallbackEntry> = FastMap::default();
        for index in 0..CACHE_LIMIT {
            // Index 0 is the hot entry (a real face); every other entry is a cold cached miss.
            let face = if index == 0 { Some(3) } else { None };
            let used = if index == 0 {
                u64::MAX
            } else {
                index as u64 + 1
            };
            fallbacks.insert(glyph_key('a', index as u32), FallbackEntry { face, used });
        }
        let evicted = evict_cold_batch(&mut fallbacks, |entry| entry.used);
        assert_eq!(
            evicted.len(),
            CACHE_LIMIT / 8,
            "one eighth evicted, not the whole table"
        );
        assert_eq!(fallbacks.len(), CACHE_LIMIT - CACHE_LIMIT / 8);
        let hot = fallbacks
            .get(&glyph_key('a', 0))
            .expect("hot entry survives");
        assert_eq!(hot.face, Some(3), "positive face kept");
        assert!(
            fallbacks.values().any(|entry| entry.face.is_none()),
            "negative lookups stay cached after a batch eviction"
        );
        assert!(
            !fallbacks.contains_key(&glyph_key('a', 1)),
            "coldest miss evicted first"
        );
    }

    #[test]
    fn lookup_cache_keeps_recently_used_answers_when_full() {
        let mut cache: LookupCache<u32, u32> = LookupCache::new(16);
        for key in 0..16 {
            cache.insert(key, key * 10);
        }
        // Key 0 was inserted first, so it is the oldest key; a hit makes it the hottest.
        assert_eq!(cache.get(&0), Some(0));
        cache.insert(100, 1000);
        assert_eq!(cache.get(&0), Some(0), "recently used answer survives");
        assert_eq!(cache.get(&1), None, "coldest answer evicted");
        assert_eq!(cache.get(&100), Some(1000), "new answer cached");
        assert!(cache.entries.len() <= 16, "entry cap holds");
    }

    #[test]
    fn glyph_cache_evicts_coldest_entry_first() {
        let mut glyphs = FastMap::default();
        let mut bytes = 0;
        let px = 12.0f32.to_bits();
        for (ch, used) in [('a', 10u64), ('b', 20), ('c', 30)] {
            let entry = fake_glyph(4, used);
            bytes += entry.mask.coverage.len();
            glyphs.insert(glyph_key(ch, px), entry);
        }
        // One byte over the cap once the payload is counted: a single eviction must restore it.
        let incoming = GLYPH_BYTE_CAP - bytes + 1;
        assert!(evict_for_glyph(&mut glyphs, &mut bytes, incoming));
        assert!(
            !glyphs.contains_key(&glyph_key('a', px)),
            "coldest entry evicted"
        );
        assert!(glyphs.contains_key(&glyph_key('b', px)));
        assert!(glyphs.contains_key(&glyph_key('c', px)));
        assert_eq!(bytes, 8, "byte count drops by the evicted coverage");
        assert!(bytes + incoming <= GLYPH_BYTE_CAP, "byte cap restored");
    }

    #[test]
    fn glyph_cache_evicts_repeatedly_until_bytes_fit() {
        let mut glyphs = FastMap::default();
        let mut bytes = 0;
        let px = 14.0f32.to_bits();
        for (index, used) in [('a', 1u64), ('b', 2), ('c', 3), ('d', 4)] {
            let entry = fake_glyph(3, used);
            bytes += entry.mask.coverage.len();
            glyphs.insert(glyph_key(index, px), entry);
        }
        let incoming = GLYPH_BYTE_CAP - 5; // only 5 bytes of cached coverage may remain
        assert!(evict_for_glyph(&mut glyphs, &mut bytes, incoming));
        assert_eq!(glyphs.len(), 1, "three cold entries evicted");
        assert!(
            glyphs.contains_key(&glyph_key('d', px)),
            "hottest entry survives"
        );
        assert_eq!(bytes, 3);
        assert!(bytes + incoming <= GLYPH_BYTE_CAP);
    }

    #[test]
    fn glyph_cache_entry_cap_evicts_coldest() {
        let mut glyphs = FastMap::default();
        let mut bytes = 0;
        for index in 0..CACHE_LIMIT {
            let entry = fake_glyph(1, index as u64);
            bytes += entry.mask.coverage.len();
            glyphs.insert(glyph_key('a', index as u32), entry);
        }
        assert!(evict_for_glyph(&mut glyphs, &mut bytes, 1));
        assert_eq!(
            glyphs.len(),
            CACHE_LIMIT - CACHE_LIMIT / 8,
            "one batch below the entry cap"
        );
        assert!(
            !glyphs.contains_key(&glyph_key('a', 0)),
            "lowest tick evicted"
        );
        assert!(
            glyphs.contains_key(&glyph_key('a', CACHE_LIMIT as u32 - 1)),
            "hottest tick survives the batch"
        );
        assert_eq!(bytes, glyphs.len(), "byte count follows the survivors");
    }

    #[test]
    fn glyph_cache_keeps_oversized_glyph_uncached() {
        let mut glyphs = FastMap::default();
        let mut bytes = 0;
        assert!(
            !evict_for_glyph(&mut glyphs, &mut bytes, GLYPH_BYTE_CAP + 1),
            "a glyph larger than the whole budget is not admitted"
        );
        assert!(glyphs.is_empty(), "no entries touched");
        assert_eq!(bytes, 0, "byte count untouched");
    }

    #[test]
    fn advance_measurement_cache_stays_within_entry_cap() {
        let mut advances = FastMap::default();
        let px = 16.0f32.to_bits();
        for index in 0..CACHE_LIMIT {
            advances.insert(
                glyph_key('a', index as u32),
                AdvanceEntry {
                    width: 1.0,
                    used: index as u64,
                },
            );
        }
        // At the cap, another measured character must evict the coldest entries, not grow the table.
        evict_for_advance(&mut advances);
        assert_eq!(advances.len(), CACHE_LIMIT - CACHE_LIMIT / 8);
        assert!(
            !advances.contains_key(&glyph_key('a', 0)),
            "coldest measurement evicted"
        );
        assert!(
            advances.contains_key(&glyph_key('a', CACHE_LIMIT as u32 - 1)),
            "recent measurements survive"
        );
        advances.insert(
            glyph_key('b', px),
            AdvanceEntry {
                width: 2.0,
                used: CACHE_LIMIT as u64,
            },
        );
        assert!(
            advances.len() <= CACHE_LIMIT,
            "measurement table is bounded"
        );
    }

    fn fake_run(origins: Vec<f32>) -> Arc<ShapedRun> {
        Arc::new(ShapedRun {
            origins: Arc::new(origins),
            mask: OnceLock::new(),
            steps: OnceLock::new(),
        })
    }

    fn run_key(size: u32) -> RunKey {
        RunKey {
            px: size,
            language: None,
        }
    }

    fn shaped_entry(key: &RunKey, text: &str) -> ShapedEntry {
        ShapedEntry {
            key: *key,
            text: text.into(),
            run: fake_run(Vec::new()),
        }
    }

    #[test]
    fn shaped_cache_keeps_colliding_runs_two_ways_deep() {
        let mut cache = ShapedCache::default();
        let key = run_key(12);
        let hash = 0x1234_5678;
        cache.insert(hash, shaped_entry(&key, "one"));
        cache.insert(hash, shaped_entry(&key, "two"));
        assert!(cache.get(hash, &key, "one").is_some(), "first way survives");
        assert!(
            cache.get(hash, &key, "two").is_some(),
            "second way survives"
        );
        assert_eq!(cache.entries.len(), 2);
        // "one" was just used; a third colliding run must evict "two".
        let _ = cache.get(hash, &key, "one");
        cache.insert(hash, shaped_entry(&key, "three"));
        assert!(cache.get(hash, &key, "one").is_some());
        assert!(cache.get(hash, &key, "three").is_some());
        assert!(cache.get(hash, &key, "two").is_none(), "LRU way evicted");
        assert_eq!(cache.entries.len(), 2);
        assert!(
            cache.get(hash, &run_key(13), "one").is_none(),
            "style is part of the key"
        );
    }

    #[test]
    fn long_text_split_stops_at_safe_ascii_boundaries() {
        let text = "ab cd ef";
        assert_eq!(chunk_split(text, 5, |_, _| 0.0), Some(5));
        // A kerned pair at 4 falls back to the last zero-kern boundary.
        let kerned = |left: char, right: char| match (left, right) {
            ('c', 'd') => 1.0,
            _ => 0.0,
        };
        assert_eq!(chunk_split(text, 4, kerned), Some(3));
        // No zero-kern boundary at all: the run stays uncached.
        assert_eq!(chunk_split(text, 5, |_, _| 1.0), None);
        // A boundary inside one grapheme cluster is never chosen: CR LF and non-ASCII.
        assert_eq!(chunk_split("a\r\nb", 2, |_, _| 0.0), Some(1));
        assert_eq!(chunk_split("aé b", 3, |_, _| 0.0), None);
    }

    #[test]
    fn chunk_replay_matches_one_walk_bit_for_bit() {
        let advances = [0.1f32, 0.2, 0.3, 0.4];
        let kerns = [0.05f32, 0.0, 0.07];
        let mut walk = Vec::new();
        let mut pen = 0.0f32;
        for (index, &advance) in advances.iter().enumerate() {
            if index > 0 {
                pen += kerns[index - 1];
            }
            walk.push(pen);
            pen += advance;
        }
        walk.push(pen);
        let mut stitched = Vec::new();
        let mut pen = 0.0f32;
        replay_chunk(
            &mut stitched,
            &mut pen,
            0.0,
            &RunSteps {
                kerns: kerns[..1].to_vec(),
                advances: advances[..2].to_vec(),
            },
        );
        replay_chunk(
            &mut stitched,
            &mut pen,
            kerns[1],
            &RunSteps {
                kerns: kerns[2..].to_vec(),
                advances: advances[2..].to_vec(),
            },
        );
        stitched.push(pen);
        assert_eq!(stitched, walk, "stitching preserves the f32 addition order");
    }
}

#[cfg(test)]
mod preferred_family_tests {
    use super::tests::await_fallback_answer;
    use super::{family_fallback_notice, fc_pattern_family, parse_fc_match};

    #[test]
    fn pattern_syntax_in_a_family_name_is_escaped_for_fc_match() {
        assert_eq!(fc_pattern_family("DejaVu Sans"), "DejaVu Sans");
        assert_eq!(fc_pattern_family("Foo-Bar"), "Foo\\-Bar");
        assert_eq!(fc_pattern_family("A: B,C=D\\"), "A\\: B\\,C\\=D\\\\");
    }

    #[test]
    fn hyphenated_family_resolves_to_its_own_file() {
        let escaped = fc_pattern_family("Noto Sans-Mono");
        assert_eq!(escaped, "Noto Sans\\-Mono");
        assert_eq!(
            parse_fc_match(
                "Noto Sans-Mono\n/home/u/.fonts/NotoMono.ttf\n",
                "Noto Sans-Mono"
            )
            .as_deref(),
            Some(std::path::Path::new("/home/u/.fonts/NotoMono.ttf"))
        );
    }

    #[test]
    fn fallback_notice_names_the_missing_family() {
        let notice = family_fallback_notice("Missing Face");
        assert!(
            notice.contains("'Missing Face' is not installed"),
            "{notice}"
        );
        assert!(notice.contains("default"), "{notice}");
    }

    #[test]
    fn accepts_the_requested_family_and_returns_its_file() {
        let path = parse_fc_match(
            "DejaVu Serif,DejaVu Serif Condensed\n/home/u/.fonts/DejaVuSerif.ttf\n",
            "dejavu serif",
        );
        assert_eq!(
            path.as_deref(),
            Some(std::path::Path::new("/home/u/.fonts/DejaVuSerif.ttf"))
        );
    }

    #[test]
    fn rejects_a_fontconfig_substitute() {
        assert_eq!(
            parse_fc_match(
                "DejaVu Sans\n/usr/share/fonts/DejaVuSans.ttf\n",
                "Not Installed"
            ),
            None
        );
        assert_eq!(parse_fc_match("", "X"), None);
    }

    /// A child that closes stdout after its answer and then hangs must not hold the caller past the bound:
    /// the font lock is held across the lookup, so an unbounded `wait` after EOF froze every text draw.
    #[test]
    fn a_child_that_closes_stdout_and_hangs_is_bounded_by_the_timeout() {
        use std::process::{Command, Stdio};
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo answer; exec 1>&-; exec sleep 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let started = std::time::Instant::now();
        assert_eq!(
            super::run_bounded(&mut command, std::time::Duration::from_millis(300)),
            None
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "lookup held the caller for {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_child_that_exits_successfully_returns_its_stdout() {
        use std::process::{Command, Stdio};
        let mut command = Command::new("sh");
        command
            .args(["-c", "printf 'Family\\n/f.ttf\\n'"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        assert_eq!(
            super::run_bounded(&mut command, std::time::Duration::from_secs(5)).as_deref(),
            Some("Family\n/f.ttf\n")
        );
    }

    /// Repro for the terminal's missing glyphs: the bundled monospace face maps no braille, so a spinner frame
    /// drew glyph 0 (an empty box). A character the chosen face lacks must come from an installed face that maps it.
    #[test]
    fn characters_the_chosen_face_lacks_resolve_to_an_installed_face() {
        use fontdue::{Font, FontSettings};
        let bundled = include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf");
        let primary =
            Font::from_bytes(&bundled[..], FontSettings::default()).expect("bundled font");
        let mut cache = super::FontCache::new(primary);
        let style = super::TextStyle::new(16.0, 1.0, None).expect("style");
        let key = |character| (character, style.key);
        assert_eq!(
            cache.font.lookup_glyph_index('\u{2801}'),
            0,
            "premise: the bundled face has no braille"
        );
        assert_eq!(
            cache.face_index(&key('a')),
            None,
            "mapped text stays on the chosen face"
        );
        // No installed face maps a plane-16 private codepoint, so it keeps the chosen face and draws as before.
        await_fallback_answer('\u{10fffd}');
        assert_eq!(cache.face_index(&key('\u{10fffd}')), None);
        await_fallback_answer('\u{2801}');
        let found = cache.face_index(&key('\u{2801}'));
        assert_eq!(
            found,
            cache.face_index(&key('\u{2801}')),
            "the answer is cached"
        );
        match found {
            Some(index) => {
                let face = cache.face(Some(index));
                assert_ne!(face.lookup_glyph_index('\u{2801}'), 0);
                let (metrics, coverage) = face.rasterize('\u{2801}', 16.0);
                assert!(
                    coverage.iter().any(|&byte| byte > 0),
                    "braille dot has ink: {metrics:?}"
                );
            }
            None => eprintln!("skipped: no installed fontconfig face maps U+2801 on this machine"),
        }
    }
}

#[cfg(test)]
mod bench_glyphs;
#[cfg(test)]
mod bench_lookup;
