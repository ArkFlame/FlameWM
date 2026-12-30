use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use crate::glyphs;
use crate::model::{TextOverflow, TextWrap};

thread_local! {
    /// One shared empty string per thread, so blank lines do not allocate.
    static EMPTY_TEXT: Arc<str> = Arc::from("");
}

/// One laid-out line: collapsed text plus its advance width in px.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    pub text: Arc<str>,
    pub width: f32,
}

impl Default for TextLine {
    fn default() -> Self {
        Self {
            text: EMPTY_TEXT.with(Arc::clone),
            width: 0.0,
        }
    }
}

/// Owned result of [`layout_text`]: lines plus the measured block size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLayout {
    pub lines: Vec<TextLine>,
    pub width: f32,
    pub height: f32,
    pub line_height: f32,
}

#[must_use]
pub fn line_height(font_size: f32) -> f32 {
    font_size.max(0.0) * 1.30
}

/// Estimated advance per char, in em. 0.49em matches IBM Plex Sans Regular
/// (installed at /usr/share/fonts/truetype/ibm-plex): "readme.txt" measures
/// 63.6px at 13px via PIL. The earlier 0.58em overestimated by ~18%.
/// This is a font-measured estimate, not a shaped advance; native checks
/// still govern any visual claim.
#[must_use]
pub fn char_width(font_size: f32) -> f32 {
    font_size.max(0.0) * 0.49
}

/// Sub-pixel slack for every "does this fit the available width" test, in px.
///
/// A shrink-wrapped box is sized from a measured run `W` and then re-laid at `(W + padding) -
/// padding`, which can land an ULP below `W`. Without slack the greedy fill then split a word
/// that exactly fills its box, so its last glyph dropped onto a new line. 1/64 px is the
/// sub-pixel unit Blink's layout uses, far above f32 rounding and far below any visible gap.
pub const FIT_EPSILON_PX: f32 = 1.0 / 64.0;

/// True when a run of `width` px fits in `avail` px, within [`FIT_EPSILON_PX`].
#[must_use]
pub fn fits(width: f32, avail: f32) -> bool {
    width <= avail + FIT_EPSILON_PX
}

/// Advance measure `(text, family, size_px, weight) -> px` supplied by the paint backend. `family`
/// is the node-chosen family (`None` is the backend's document family), so a backend measures in
/// the same face its paint draws.
pub type MeasureFn<'a> = &'a dyn Fn(&str, Option<&str>, f32, u16) -> f32;

/// CSS `font-weight: normal`, the weight a node without an explicit weight uses.
pub const REGULAR_WEIGHT: u16 = 400;

thread_local! {
    static UNSCOPED_MEASURES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static MEASURE_HOOK: std::cell::Cell<Option<MeasureFn<'static>>> =
        const { std::cell::Cell::new(None) };
    /// Identity of the scoped measure installed on this thread; `None` when none is installed.
    static MEASURE_SCOPE: std::cell::Cell<Option<MeasureSource>> =
        const { std::cell::Cell::new(None) };
    /// Source of fresh tokens. A token is never handed out twice on a thread: it names one install.
    static NEXT_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

/// Runs `f` with `measure` as the layout measure on this thread, then restores the previous one.
///
/// Backends (for example Xft on X11) install the measure that matches their paint. Outside any
/// call, layout uses the render-core fontdue model. Every install gets a new generation token, so
/// layout results cached under one install are never returned under another, even when the
/// closure reuses a stack address or the backend's fonts or scale changed in between. Backends
/// with a stable measure identity should use [`with_measure_epoch`] so the cache can be reused.
pub fn with_measure<R>(measure: MeasureFn<'_>, f: impl FnOnce() -> R) -> R {
    let generation = NEXT_GENERATION.with(|next| {
        let token = next.get();
        next.set(token + 1);
        token
    });
    install_measure(measure, MeasureSource::Scoped(generation), f)
}

/// [`with_measure`] keyed by a stable backend `epoch` instead of a fresh install token.
///
/// The caller promises that every measure carrying the same `epoch` returns the same widths for
/// the same `(text, size, weight)`. A backend bumps its epoch whenever its fonts, family, DPI or
/// scale change, so layouts cached across frames stay valid while the backend is unchanged.
/// Epochs must be unique across backends that can be measured on the same thread.
pub fn with_measure_epoch<R>(epoch: u64, measure: MeasureFn<'_>, f: impl FnOnce() -> R) -> R {
    install_measure(measure, MeasureSource::Epoch(epoch), f)
}

fn install_measure<R>(measure: MeasureFn<'_>, source: MeasureSource, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<MeasureFn<'static>>, Option<MeasureSource>);
    impl Drop for Restore {
        fn drop(&mut self) {
            MEASURE_HOOK.with(|slot| slot.set(self.0));
            MEASURE_SCOPE.with(|slot| slot.set(self.1));
        }
    }
    // SAFETY: the reference is stored only until `Restore` drops at the end of this call, and
    // `f` runs strictly inside that span. Nothing reads the slot after the borrow ends.
    let erased: MeasureFn<'static> = unsafe { std::mem::transmute(measure) };
    let previous = MEASURE_HOOK.with(|slot| slot.replace(Some(erased)));
    let previous_scope = MEASURE_SCOPE.with(|slot| slot.replace(Some(source)));
    let _restore = Restore(previous, previous_scope);
    f()
}

/// Process-wide layout measure, used on any thread without a scoped [`with_measure`].
type SyncMeasureFn = &'static (dyn Fn(&str, Option<&str>, f32, u16) -> f32 + Sync);
static DEFAULT_MEASURE: std::sync::OnceLock<SyncMeasureFn> = std::sync::OnceLock::new();

/// Installs the process-wide layout measure. The first install wins; `false` means one was already set.
pub fn set_default_measure(measure: SyncMeasureFn) -> bool {
    DEFAULT_MEASURE.set(measure).is_ok()
}

/// The measure installed for this thread (scoped hook) or process (default), if any.
fn measure_hook() -> Option<MeasureFn<'static>> {
    MEASURE_HOOK.with(std::cell::Cell::get).or_else(|| {
        DEFAULT_MEASURE
            .get()
            .map(|measure| *measure as MeasureFn<'static>)
    })
}

/// Layout width of `text` in `family` at `font_size`, measured by the scoped hook, else the
/// process-wide default, else by the render-core fontdue model (one face, so `family` is ignored
/// there), else by the per-char estimate.
fn text_width(text: &str, family: Option<&str>, font_size: f32, weight: u16) -> f32 {
    if let Some(measure) = measure_hook() {
        return measure(text, family, font_size, weight);
    }
    UNSCOPED_MEASURES.with(|count| count.set(count.get() + 1));
    glyphs::advance_width(text, font_size)
        .unwrap_or_else(|| text.chars().count() as f32 * char_width(font_size))
}

/// Number of layout measures taken without a scoped backend measure on this thread.
///
/// A backend that must match its paint (X11 Xft) scopes every layout with [`with_measure`]; a
/// rising count there means a layout entry point skipped its scope.
#[must_use]
pub fn unscoped_measure_count() -> u64 {
    UNSCOPED_MEASURES.with(std::cell::Cell::get)
}

/// Lay out text to an available width.
///
/// Rules: `\n` always breaks; runs of ASCII whitespace collapse to one
/// space and trim at paragraph edges; `Wrap` fills greedily at word
/// boundaries and falls back to char-splitting an overlong token;
/// `break_anywhere` fills greedily at char level; no emitted line exceeds
/// `avail_width` except the degenerate case where one char is wider.
#[must_use]
pub fn layout_text(
    text: &str,
    font_size: f32,
    avail_width: f32,
    wrap: TextWrap,
    break_anywhere: bool,
) -> Rc<TextLayout> {
    layout_text_weighted(
        text,
        font_size,
        REGULAR_WEIGHT,
        avail_width,
        wrap,
        break_anywhere,
    )
}

/// Single-line ellipsis character appended by [`TextOverflow::Ellipsis`].
pub const ELLIPSIS: char = '\u{2026}';

/// [`layout_text`] for a node's font weight, so the installed measure sees the weight paint uses.
#[must_use]
pub fn layout_text_weighted(
    text: &str,
    font_size: f32,
    weight: u16,
    avail_width: f32,
    wrap: TextWrap,
    break_anywhere: bool,
) -> Rc<TextLayout> {
    layout_styled(
        text,
        font_size,
        weight,
        avail_width,
        wrap,
        break_anywhere,
        TextOverflow::Clip,
    )
}

/// Entries kept per thread in the layout cache. Paint re-lays every text node each frame. Under LRU
/// a cyclic pass over more keys than the capacity misses on every key, so the cap must cover every
/// text node a frame paints: 4096 holds a 300-row list with room for a large document.
pub const LAYOUT_CACHE_CAPACITY: usize = 4096;
/// Largest text (bytes) stored in the cache. Longer text is laid out every call.
const LAYOUT_CACHE_TEXT_CAP: usize = 1024 * 1024;
/// Total bytes the cache may charge per thread (see [`layout_cost`]); the oldest entries go first.
const LAYOUT_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Bytes one cached line costs beyond its text: the `TextLine` slot plus the `Arc<str>` header.
const LAYOUT_LINE_COST: usize = std::mem::size_of::<TextLine>() + 2 * std::mem::size_of::<usize>();

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    family: Option<String>,
    text: String,
    size_bits: u32,
    weight: u16,
    avail_bits: u32,
    wrap: TextWrap,
    break_anywhere: bool,
    overflow: TextOverflow,
    measure: MeasureSource,
}

/// Borrowed form of [`LayoutKey`]: lookup hashes and compares these fields without owning text.
#[derive(Clone, Copy, Debug, Hash)]
struct LayoutKeyRef<'a> {
    family: Option<&'a str>,
    text: &'a str,
    size_bits: u32,
    weight: u16,
    avail_bits: u32,
    wrap: TextWrap,
    break_anywhere: bool,
    overflow: TextOverflow,
    measure: MeasureSource,
}

impl LayoutKeyRef<'_> {
    /// True when this borrowed key names exactly the stored key.
    fn matches(&self, key: &LayoutKey) -> bool {
        self.family == key.family.as_deref()
            && self.text == key.text.as_str()
            && self.size_bits == key.size_bits
            && self.weight == key.weight
            && self.avail_bits == key.avail_bits
            && self.wrap == key.wrap
            && self.break_anywhere == key.break_anywhere
            && self.overflow == key.overflow
            && self.measure == key.measure
    }
}

/// Cheap deterministic hasher for cache bucket selection. This is not a security boundary: the
/// hash only picks a bucket and every candidate is verified with [`LayoutKeyRef::matches`], so a
/// collision costs one comparison, never a wrong layout.
///
/// FNV-style multiply-xor over whole words: the dependency chain is one rotate/xor/multiply per
/// eight bytes, so long text does not regress the way bytewise FNV-1a would against a
/// word-at-a-time hasher, while short keys keep a tiny setup cost.
struct BucketHasher(u64);

impl BucketHasher {
    const SEED: u64 = 0x9e37_79b9_7f4a_7c15;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new() -> Self {
        Self(Self::SEED)
    }
}

impl std::hash::Hasher for BucketHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for word in chunks {
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(Self::PRIME);
        }
        for &byte in remainder {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(Self::PRIME);
        }
    }
}

/// [`std::hash::BuildHasher`] for [`LayoutCache::entries`].
///
/// The map key is already a 64-bit hash produced by [`hash_key`], so it is uniform over the whole
/// word before the map sees it. Running `SipHash` over it again would only add cost: hashbrown takes
/// the high bits for its control byte and the low bits for the bucket index, and both are already
/// well mixed. One multiply-xor finalizer preserves that (a multiply by an odd constant is a
/// bijection) at a couple of instructions per lookup.
#[derive(Clone, Copy, Default)]
struct BucketBuildHasher;

impl std::hash::BuildHasher for BucketBuildHasher {
    type Hasher = BucketMapHasher;

    fn build_hasher(&self) -> Self::Hasher {
        BucketMapHasher(0)
    }
}

/// Hasher for [`BucketBuildHasher`]; `u64` keys arrive through `write_u64` already mixed.
struct BucketMapHasher(u64);

impl std::hash::Hasher for BucketMapHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        // Only `u64` map keys are hashed in practice; keep a correct fallback for completeness.
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(BucketHasher::PRIME);
        }
    }

    fn write_u64(&mut self, value: u64) {
        // Fold the high half into the low half before the multiply so both halves of the bucket
        // index and the control byte see the whole key.
        self.0 = (value ^ (value >> 32)).wrapping_mul(BucketHasher::PRIME);
    }
}

fn hash_key(key: &LayoutKeyRef<'_>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = BucketHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Which measure produced a cached layout. Scoped measures are named by their install token, never
/// by an address, so a freed closure's address cannot alias a later one. Epoch-scoped measures are
/// named by the backend's stable epoch, so their layouts survive across installs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeasureSource {
    Scoped(u64),
    Epoch(u64),
    Default,
    Fontdue,
}

struct CacheEntry {
    key: LayoutKey,
    stamp: u64,
    layout: Rc<TextLayout>,
    /// The charge [`layout_cost`] gave this entry at insert, returned to `bytes` on eviction.
    cost: usize,
}

/// Budget charge for one entry: the key text, the line copies (about as many bytes as the text)
/// and a fixed cost per line. Charging the key alone let a run of blank lines pin tens of MB.
fn layout_cost(key: &LayoutKey, layout: &TextLayout) -> usize {
    key.text.len() * 2 + layout.lines.len() * LAYOUT_LINE_COST
}

#[derive(Default)]
struct LayoutCache {
    /// Entries bucketed by key hash, so a lookup compares only same-hash stored keys. The keys
    /// are already hashes, so [`BucketBuildHasher`] replaces `SipHash` with one multiply-xor.
    entries: std::collections::HashMap<u64, Vec<CacheEntry>, BucketBuildHasher>,
    len: usize,
    /// Sum of the entries' [`layout_cost`], bounded by [`LAYOUT_CACHE_BYTES`].
    bytes: usize,
    clock: u64,
}

impl LayoutCache {
    /// A hit restamps its entry and nothing else: no ordering structure is touched and nothing is
    /// allocated, so the per-paint lookups of unchanged text cost one hash, one bucket probe and
    /// one key compare.
    fn get(&mut self, key: &LayoutKeyRef<'_>, hash: u64, now: u64) -> Option<Rc<TextLayout>> {
        let entry = self
            .entries
            .get_mut(&hash)?
            .iter_mut()
            .find(|entry| key.matches(&entry.key))?;
        entry.stamp = now;
        Some(Rc::clone(&entry.layout))
    }

    fn insert(&mut self, key: LayoutKey, hash: u64, layout: Rc<TextLayout>, now: u64) {
        let cost = layout_cost(&key, &layout);
        // A layout over the whole budget would evict everything and still overflow it, so it is
        // laid out per call instead of cached.
        if cost > LAYOUT_CACHE_BYTES {
            return;
        }
        while self.len > 0
            && (self.len >= LAYOUT_CACHE_CAPACITY || self.bytes + cost > LAYOUT_CACHE_BYTES)
        {
            self.evict_oldest();
        }
        self.bytes += cost;
        self.entries.entry(hash).or_default().push(CacheEntry {
            key,
            stamp: now,
            layout,
            cost,
        });
        self.len += 1;
    }

    /// Removes the least recently used quarter of the entries in one pass. Stamps come from a
    /// strictly increasing clock and each stamp belongs to one event, so they are unique and the
    /// cutoff removes exactly the chosen count. The scan is O(len) but runs once per `len / 4`
    /// evictions, so each eviction is O(1) amortized. A hit never reaches it.
    fn evict_oldest(&mut self) {
        let drop_count = (self.len / 4).max(1);
        let mut stamps: Vec<u64> = self
            .entries
            .values()
            .flatten()
            .map(|entry| entry.stamp)
            .collect();
        let (_, cutoff, _) = stamps.select_nth_unstable(drop_count - 1);
        let cutoff = *cutoff;
        let (mut len, mut bytes) = (0usize, 0usize);
        self.entries.retain(|_, bucket| {
            bucket.retain(|entry| entry.stamp > cutoff);
            for entry in bucket.iter() {
                len += 1;
                bytes += entry.cost;
            }
            !bucket.is_empty()
        });
        self.len = len;
        self.bytes = bytes;
    }
}

thread_local! {
    static LAYOUT_CACHE: std::cell::RefCell<LayoutCache> =
        std::cell::RefCell::new(LayoutCache::default());
    static LAYOUT_PASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Identity of the measure in effect. A token-scoped measure is a pure function of its inputs for
/// the duration of its install, so its token is a sound key. An epoch-scoped measure is keyed by
/// its backend's stable epoch. The process default is set once and never replaced, so one variant
/// covers it.
fn measure_source() -> MeasureSource {
    match MEASURE_SCOPE.with(std::cell::Cell::get) {
        None if DEFAULT_MEASURE.get().is_some() => MeasureSource::Default,
        None => MeasureSource::Fontdue,
        Some(source) => source,
    }
}

/// Identity of the layout measure in effect on this thread right now. Layout results that are
/// cached outside this module (such as the document's whole-layout memo) must compare it, so a
/// layout measured under one source is never served under another.
#[must_use]
pub fn measure_identity() -> MeasureSource {
    measure_source()
}

/// Number of uncached layout passes run on this thread. A cache hit does not increment it.
#[must_use]
pub fn layout_pass_count() -> u64 {
    LAYOUT_PASSES.with(std::cell::Cell::get)
}

/// Empties this thread's layout cache. Tests use it to start from a known state.
pub fn clear_layout_cache() {
    LAYOUT_CACHE.with(|cache| *cache.borrow_mut() = LayoutCache::default());
}

/// [`layout_text_weighted`] plus CSS `text-overflow`. `Ellipsis` only affects a `NoWrap` run
/// wider than `avail_width`; it is cut on char boundaries so the result plus `…` fits.
///
/// Results are memoized per thread in a bounded LRU keyed on the full input (text content, size,
/// weight, available width, wrap, overflow, and the measure's install token or source), so
/// unchanged text is not re-shaped on every paint.
#[must_use]
pub fn layout_styled(
    text: &str,
    font_size: f32,
    weight: u16,
    avail_width: f32,
    wrap: TextWrap,
    break_anywhere: bool,
    overflow: TextOverflow,
) -> Rc<TextLayout> {
    layout_styled_in(
        None,
        text,
        font_size,
        weight,
        avail_width,
        wrap,
        break_anywhere,
        overflow,
    )
}

/// [`layout_styled`] measured in `family`: `None` is the document family, `Some` a node-chosen
/// family (`RuntimeDocument::text_family`). Line breaks, the ellipsis cut and the width are the
/// advances of that face, which is the face paint draws, so a box sized from this layout holds the
/// painted text.
#[must_use]
// Eight parameters mirror `layout_styled` plus the family; a struct would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn layout_styled_in(
    family: Option<&str>,
    text: &str,
    font_size: f32,
    weight: u16,
    avail_width: f32,
    wrap: TextWrap,
    break_anywhere: bool,
    overflow: TextOverflow,
) -> Rc<TextLayout> {
    let key = LayoutKeyRef {
        family,
        text,
        size_bits: font_size.to_bits(),
        weight,
        avail_bits: avail_width.to_bits(),
        wrap,
        break_anywhere,
        overflow,
        measure: measure_source(),
    };
    let hash = hash_key(&key);
    let hit = LAYOUT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.clock += 1;
        let now = cache.clock;
        cache.get(&key, hash, now)
    });
    if let Some(layout) = hit {
        return layout;
    }
    // The cache borrow is released while the measure hook runs, so a measure that re-enters
    // layout cannot hit a `BorrowMutError`.
    LAYOUT_PASSES.with(|count| count.set(count.get() + 1));
    let layout = Rc::new(layout_styled_uncached(
        family,
        text,
        font_size,
        weight,
        avail_width,
        wrap,
        break_anywhere,
        overflow,
    ));
    if text.len() <= LAYOUT_CACHE_TEXT_CAP {
        LAYOUT_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.clock += 1;
            let now = cache.clock;
            let owned = LayoutKey {
                family: key.family.map(str::to_owned),
                text: text.to_owned(),
                size_bits: key.size_bits,
                weight: key.weight,
                avail_bits: key.avail_bits,
                wrap: key.wrap,
                break_anywhere: key.break_anywhere,
                overflow: key.overflow,
                measure: key.measure,
            };
            cache.insert(owned, hash, Rc::clone(&layout), now);
        });
    }
    layout
}

// Eight parameters mirror `layout_styled_in`; the family is threaded to every measure call.
#[allow(clippy::too_many_arguments)]
fn layout_styled_uncached(
    family: Option<&str>,
    text: &str,
    font_size: f32,
    weight: u16,
    avail_width: f32,
    wrap: TextWrap,
    break_anywhere: bool,
    overflow: TextOverflow,
) -> TextLayout {
    // An infinite size would make every line infinitely tall; NaN already maps to 0 through `max`.
    let size = if font_size.is_finite() {
        font_size.max(0.0)
    } else {
        0.0
    };
    let line_h = line_height(size);
    let avail_ok = avail_width.is_finite() && avail_width > 0.0;
    // Normalize CRLF and lone CR in one pass into one buffer: the two chained `replace`s
    // allocated (and scanned) twice whenever the text contained any carriage return.
    let normalized: Cow<str> = if text.contains('\r') {
        let mut out = String::with_capacity(text.len());
        let mut after_cr = false;
        for character in text.chars() {
            match character {
                '\r' => {
                    out.push('\n');
                    after_cr = true;
                }
                // The LF of a CRLF pair was already emitted as the CR's newline.
                '\n' if after_cr => after_cr = false,
                _ => {
                    out.push(character);
                    after_cr = false;
                }
            }
        }
        Cow::Owned(out)
    } else {
        Cow::Borrowed(text)
    };
    let mut lines: Vec<TextLine> = Vec::new();

    for paragraph in normalized.split('\n') {
        if wrap == TextWrap::Wrap && !break_anywhere {
            let mut stream = WrapStream::new(family, size, weight, avail_width);
            stream.push_str(paragraph, &mut lines);
            stream.finish(&mut lines);
            continue;
        }
        let collapsed = collapse_whitespace(paragraph);
        if collapsed.is_empty() {
            lines.push(TextLine::default());
        } else if wrap == TextWrap::NoWrap {
            // A degenerate width (0 from an explicit `width:0`) must still measure one line:
            // the char-split path would give one line per character.
            if overflow == TextOverflow::Ellipsis && avail_ok {
                push_ellipsized(&mut lines, &collapsed, family, size, avail_width, weight);
            } else {
                push_measured(&mut lines, &collapsed, family, size, weight);
            }
        } else {
            // `break_anywhere`: runs of graphemes fill each line. Wrapping words never reach here.
            let tail = push_chunks(&mut lines, &collapsed, family, size, avail_width, weight);
            if !tail.is_empty() {
                push_measured(&mut lines, tail, family, size, weight);
            }
        }
    }

    if lines.is_empty() {
        lines.push(TextLine::default());
    }
    let width = lines.iter().map(|line| line.width).fold(0.0f32, f32::max);
    let height = line_h * lines.len() as f32;
    TextLayout {
        lines,
        width,
        height,
        line_height: line_h,
    }
}

/// Pushes `text` whole when it fits, else its longest grapheme-boundary prefix plus `…` whose measured
/// width (the exact string paint draws) fits `avail`. Nothing fits: pushes an empty line.
fn push_ellipsized(
    lines: &mut Vec<TextLine>,
    text: &str,
    family: Option<&str>,
    font_size: f32,
    avail: f32,
    weight: u16,
) {
    if fits(text_width(text, family, font_size, weight), avail) {
        push_measured(lines, text, family, font_size, weight);
        return;
    }
    // Never separate a base from its combining marks when truncating.
    let cuts: Vec<usize> = text
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .collect();
    // One candidate buffer for every probe: the search only needs widths, so it reuses this
    // string instead of allocating a fresh prefix per binary-search step.
    let mut probe = String::with_capacity(text.len() + ELLIPSIS.len_utf8());
    let (mut lo, mut hi) = (0usize, cuts.len());
    let mut best_cut: Option<usize> = None;
    while lo < hi {
        let mid = lo.midpoint(hi);
        let cut = cuts[mid];
        probe.clear();
        probe.push_str(text[..cut].trim_end_matches(' '));
        probe.push(ELLIPSIS);
        if fits(text_width(&probe, family, font_size, weight), avail) {
            best_cut = Some(cut);
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    match best_cut {
        Some(cut) => {
            let mut out = String::with_capacity(cut + ELLIPSIS.len_utf8());
            out.push_str(text[..cut].trim_end_matches(' '));
            out.push(ELLIPSIS);
            push_measured(lines, &out, family, font_size, weight);
        }
        None => lines.push(TextLine::default()),
    }
}

/// Measures `text` in `family` and stores it as one line. Takes the text by reference so the caller
/// does not build an intermediate `String` that `Arc::from` would copy again.
fn push_measured(
    lines: &mut Vec<TextLine>,
    text: &str,
    family: Option<&str>,
    font_size: f32,
    weight: u16,
) {
    lines.push(TextLine {
        width: text_width(text, family, font_size, weight),
        text: Arc::from(text),
    });
}

/// Greedy grapheme-level chunks by measured caret position; a degenerate avail yields one grapheme
/// per chunk. Full chunks are pushed straight into `lines`: no intermediate `Vec<String>`, and one
/// byte-offset table slices the source instead of collecting a `Vec<char>` per token. The last
/// piece is returned unpushed (empty when none), so a caller that keeps filling the line can
/// append following words to it; a caller that ends the line pushes it itself.
fn push_chunks<'a>(
    lines: &mut Vec<TextLine>,
    text: &'a str,
    family: Option<&str>,
    font_size: f32,
    avail_width: f32,
    weight: u16,
) -> &'a str {
    // Without a backend measure the caret model and the line measure are the same render-core
    // shaping, so one set of caret positions decides every split. A backend measure (Xft) rounds each
    // whole-string call and need not agree with that model by a fraction of a pixel: a
    // shrink-wrapped box is re-laid at exactly the width it was measured with, so a caret that
    // claims the last glyph does not fit would drop it onto a second line even though the
    // measured line fits. With a backend installed, measure the exact candidate string instead.
    if measure_hook().is_some() {
        return push_chunks_measured(lines, text, family, font_size, avail_width, weight);
    }
    let boundaries = glyphs::shared_caret_positions(text, font_size);
    let usable = avail_width.is_finite() && avail_width > 0.0;
    // The walk itself carries the byte offset of the current grapheme, so no boundary table is
    // collected: `start`/`start_byte` describe the chunk being filled and slicing stays O(1).
    let estimate = char_width(font_size);
    let mut start = 0usize;
    let mut start_byte = 0usize;
    // Lowest and highest caret position among boundaries `start..=end`. Right-to-left text draws
    // later boundaries further left, so a chunk's width is the spread of its boundaries, not their
    // difference, which would be negative and never wrap.
    let first = boundaries
        .as_ref()
        .and_then(|b| b.first().copied())
        .unwrap_or_default();
    let (mut low, mut high) = (first, first);
    let mut end = 0usize;
    for (byte, grapheme) in text.grapheme_indices(true) {
        let offset = end;
        end += grapheme.chars().count();
        let end_byte = byte + grapheme.len();
        let width = match &boundaries {
            Some(boundaries) => {
                low = low.min(boundaries[end]);
                high = high.max(boundaries[end]);
                high - low
            }
            None => end as f32 * estimate - start as f32 * estimate,
        };
        let fit = usable && fits(width, avail_width);
        if !fit && byte > start_byte {
            push_measured(lines, &text[start_byte..byte], family, font_size, weight);
            start = offset;
            start_byte = byte;
            if let Some(boundaries) = &boundaries {
                let (left, right) = (boundaries[start], boundaries[end]);
                (low, high) = (left.min(right), left.max(right));
            }
        } else if !fit {
            // One grapheme wider than the available width still gets its own line.
            push_measured(
                lines,
                &text[start_byte..end_byte],
                family,
                font_size,
                weight,
            );
            start = end;
            start_byte = end_byte;
            if let Some(boundaries) = &boundaries {
                (low, high) = (boundaries[end], boundaries[end]);
            }
        }
    }
    // The tail is empty exactly when the last grapheme stood alone as too wide.
    &text[start_byte..]
}

/// [`push_chunks`] with a backend measure. A chunk is the longest run of graphemes whose measured
/// width fits, found by a bracket search seeded from the per-char estimate and then a bisection. That
/// takes O(log L) measures per line, where the linear walk measured every grapheme of a line. Same
/// breaks as the walk whenever width grows with length (within [`FIT_EPSILON_PX`]). A degenerate
/// avail pushes one grapheme per line, as the walk does.
fn push_chunks_measured<'a>(
    lines: &mut Vec<TextLine>,
    text: &'a str,
    family: Option<&str>,
    font_size: f32,
    avail_width: f32,
    weight: u16,
) -> &'a str {
    // Byte offset of every grapheme, then the end of the text, so grapheme `i` is
    // `starts[i]..starts[i + 1]` and a run of graphemes `a..b` is `starts[a]..starts[b]`.
    let mut starts: Vec<usize> = text.grapheme_indices(true).map(|(byte, _)| byte).collect();
    let count = starts.len();
    if count == 0 {
        return text;
    }
    starts.push(text.len());
    if !(avail_width.is_finite() && avail_width > 0.0) {
        for pair in starts.windows(2) {
            push_measured(lines, &text[pair[0]..pair[1]], family, font_size, weight);
        }
        return "";
    }
    let fits_run = |from: usize, to: usize| {
        fits(
            text_width(&text[starts[from]..starts[to]], family, font_size, weight),
            avail_width,
        )
    };
    let estimate = char_width(font_size);
    let guess = if estimate > 0.0 && estimate.is_finite() {
        (avail_width / estimate) as usize
    } else {
        1
    };
    let mut start = 0usize;
    while start < count {
        // `lo` is the largest end known to fit (`start` when none does) and `hi` the smallest end
        // known not to fit (`count + 1` when none does). Each probe narrows the bracket strictly.
        let (mut lo, mut hi) = (start, count + 1);
        let mut probe = start.saturating_add(guess.max(1)).clamp(start + 1, count);
        let mut step = 1usize;
        loop {
            if fits_run(start, probe) {
                lo = probe;
            } else {
                hi = probe;
            }
            if hi - lo <= 1 {
                break;
            }
            probe = if lo > start && hi <= count {
                lo + (hi - lo) / 2
            } else if lo > start {
                lo.saturating_add(step).min(count)
            } else {
                hi.saturating_sub(step).max(start + 1)
            };
            step = step.saturating_mul(2);
        }
        if lo == start {
            // One grapheme wider than the available width still gets its own line.
            let grapheme = &text[starts[start]..starts[start + 1]];
            push_measured(lines, grapheme, family, font_size, weight);
            start += 1;
        } else if lo == count {
            return &text[starts[start]..];
        } else {
            push_measured(
                lines,
                &text[starts[start]..starts[lo]],
                family,
                font_size,
                weight,
            );
            start = lo;
        }
    }
    ""
}

/// Greedy word wrap of one paragraph, fed its text in pieces.
///
/// Any split of the text gives the lines a whole-paragraph layout gives. A word is decided only
/// once a space or the end of the paragraph ends it, and the decision measures only complete
/// strings (the open line with the word appended, and the word alone). Those are strings a
/// whole-paragraph layout measures too, so no split changes any measured width. Lines that can no
/// longer change are pushed out as they settle. The unfinished word and the open
/// line stay in the state; [`WrapStream::tail`] gives the lines the paragraph would end with now.
///
/// The text must not hold a line break: a caller splits paragraphs first. The measure in effect
/// must not change while a paragraph is open.
#[derive(Clone, Debug)]
pub struct WrapStream<'a> {
    family: Option<&'a str>,
    font_size: f32,
    weight: u16,
    avail_width: f32,
    /// Committed words of the open line, joined by single spaces.
    line: String,
    line_width: f32,
    /// Characters of the word being typed. Never holds ASCII whitespace.
    word: String,
    /// True once the paragraph has a character that is not ASCII whitespace.
    has_text: bool,
}

impl<'a> WrapStream<'a> {
    /// An empty paragraph set in `family` at `font_size` and `weight`, wrapped at `avail_width`.
    #[must_use]
    pub fn new(family: Option<&'a str>, font_size: f32, weight: u16, avail_width: f32) -> Self {
        Self {
            family,
            font_size,
            weight,
            avail_width,
            line: String::new(),
            line_width: 0.0,
            word: String::new(),
            has_text: false,
        }
    }

    /// Appends `text`. Lines that can no longer change are pushed onto `out`.
    pub fn push_str(&mut self, text: &str, out: &mut Vec<TextLine>) {
        for ch in text.chars() {
            if !ch.is_ascii_whitespace() {
                self.word.push(ch);
                self.has_text = true;
            } else if !self.word.is_empty() {
                // The space ends the word, so its place in the fill is now decided.
                let word = std::mem::take(&mut self.word);
                self.place(&word, out);
                self.word = word;
                self.word.clear();
            }
        }
    }

    /// Ends the paragraph, pushing its remaining lines onto `out`. A paragraph without text is one
    /// empty line.
    pub fn finish(mut self, out: &mut Vec<TextLine>) {
        if !self.has_text {
            out.push(TextLine::default());
            return;
        }
        if !self.word.is_empty() {
            let word = std::mem::take(&mut self.word);
            self.place(&word, out);
        }
        self.flush(out);
    }

    /// The lines the paragraph would end with if it ended now. Leaves the stream unchanged.
    /// Costs one open line and one word, not the whole paragraph.
    #[must_use]
    pub fn tail(&self) -> Vec<TextLine> {
        let mut out = Vec::new();
        self.clone().finish(&mut out);
        out
    }

    /// The greedy step for one complete word.
    fn place(&mut self, word: &str, out: &mut Vec<TextLine>) {
        let (family, size, weight, avail) =
            (self.family, self.font_size, self.weight, self.avail_width);
        let avail_ok = avail.is_finite() && avail > 0.0;
        let word_w = text_width(word, family, size, weight);
        if !avail_ok || !fits(word_w, avail) {
            // An overlong or degenerate-width word fills lines by itself. Its unfinished last piece
            // stays open so the next word can still join it.
            self.flush(out);
            let tail = push_chunks(out, word, family, size, avail, weight);
            if !tail.is_empty() {
                self.line.push_str(tail);
                self.line_width = text_width(tail, family, size, weight);
            }
            return;
        }
        if self.line.is_empty() {
            self.line.push_str(word);
            self.line_width = word_w;
            return;
        }
        // Grow the candidate line in place and measure it as a whole string, then keep it or drop
        // the appended word. Candidate lines are never summed from per-word widths: a backend's
        // measure rounds per call, so sums drift from the painted line.
        let kept = self.line.len();
        self.line.push(' ');
        self.line.push_str(word);
        let candidate = text_width(&self.line, family, size, weight);
        if fits(candidate, avail) {
            self.line_width = candidate;
        } else {
            self.line.truncate(kept);
            self.flush(out);
            self.line.push_str(word);
            self.line_width = word_w;
        }
    }

    fn flush(&mut self, out: &mut Vec<TextLine>) {
        if !self.line.is_empty() {
            out.push(TextLine {
                width: self.line_width,
                text: Arc::from(self.line.as_str()),
            });
            // Clear instead of take: the buffer keeps its capacity for the next line.
            self.line.clear();
        }
        self.line_width = 0.0;
    }
}

/// Collapses ASCII whitespace runs to one space and trims paragraph edges. Borrows the input
/// untouched when it already is the collapsed form, so laying out unchanged text allocates
/// nothing here.
fn collapse_whitespace(input: &str) -> Cow<'_, str> {
    // Leading and trailing spaces are O(1) checks; one byte pass then covers doubled and
    // non-space whitespace, instead of up to three full scans of a string that needs no
    // collapsing at all.
    let bytes = input.as_bytes();
    let mut previous_space = false;
    let needs_collapse = input.starts_with(' ')
        || input.ends_with(' ')
        || bytes.iter().any(|&byte| {
            if byte == b' ' {
                let doubled = previous_space;
                previous_space = true;
                doubled
            } else {
                previous_space = false;
                byte.is_ascii_whitespace()
            }
        });
    if !needs_collapse {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_ascii_whitespace() {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod bench_layout;
