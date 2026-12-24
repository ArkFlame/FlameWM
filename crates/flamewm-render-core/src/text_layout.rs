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

/// Entries kept per thread in the layout cache. Paint re-lays every text node each frame, so the
/// working set is the visible text of one frame plus recent edits; 256 covers a full desktop.
pub const LAYOUT_CACHE_CAPACITY: usize = 256;
const LAYOUT_CACHE_TEXT_CAP: usize = 16 * 1024;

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
enum MeasureSource {
    Scoped(u64),
    Epoch(u64),
    Default,
    Fontdue,
}

struct CacheEntry {
    key: LayoutKey,
    stamp: u64,
    layout: Rc<TextLayout>,
}

#[derive(Default)]
struct LayoutCache {
    /// Entries bucketed by key hash, so a lookup compares only same-hash stored keys. The keys
    /// are already hashes, so [`BucketBuildHasher`] replaces `SipHash` with one multiply-xor.
    entries: std::collections::HashMap<u64, Vec<CacheEntry>, BucketBuildHasher>,
    /// Least-recently-used order as `stamp -> hash`. The clock is strictly increasing and one touch
    /// updates one entry, so a stamp names exactly one cached entry: a hit re-files its token under
    /// the new stamp, and the first key is always the oldest use, which lets eviction remove one
    /// entry without scanning the map. The same `BTreeMap` order trick as `text_shadow_cache`.
    order: std::collections::BTreeMap<u64, u64>,
    len: usize,
    clock: u64,
}

impl LayoutCache {
    fn get(&mut self, key: &LayoutKeyRef<'_>, hash: u64, now: u64) -> Option<Rc<TextLayout>> {
        let entry = self
            .entries
            .get_mut(&hash)?
            .iter_mut()
            .find(|entry| key.matches(&entry.key))?;
        let previous = entry.stamp;
        entry.stamp = now;
        let layout = Rc::clone(&entry.layout);
        // Re-filing under the new stamp is two `O(log n)` map operations and no copy, so a hit
        // keeps the eviction order exact instead of leaving a stale token behind.
        self.order.remove(&previous);
        self.order.insert(now, hash);
        Some(layout)
    }

    fn insert(&mut self, key: LayoutKey, hash: u64, layout: Rc<TextLayout>, now: u64) {
        if self.len >= LAYOUT_CACHE_CAPACITY {
            self.evict_oldest();
        }
        self.entries.entry(hash).or_default().push(CacheEntry {
            key,
            stamp: now,
            layout,
        });
        self.len += 1;
        self.order.insert(now, hash);
    }

    /// Removes the least recently used entry in `O(log n)`. The first key names the oldest use, so
    /// the entry is found by its stamp inside that one bucket: the map is never scanned.
    fn evict_oldest(&mut self) {
        let Some((stamp, hash)) = self.order.pop_first() else {
            return;
        };
        let Some(bucket) = self.entries.get_mut(&hash) else {
            return;
        };
        let Some(position) = bucket.iter().position(|entry| entry.stamp == stamp) else {
            return;
        };
        bucket.swap_remove(position);
        self.len -= 1;
        if bucket.is_empty() {
            self.entries.remove(&hash);
        }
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
    let size = font_size.max(0.0);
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
        let collapsed = collapse_whitespace(paragraph);
        if collapsed.is_empty() {
            lines.push(TextLine::default());
        } else if wrap == TextWrap::NoWrap {
            // A degenerate width (0 from an explicit `width:0`) must still measure one line:
            // the greedy path below would split the run into one line per character.
            if overflow == TextOverflow::Ellipsis && avail_ok {
                push_ellipsized(&mut lines, &collapsed, family, size, avail_width, weight);
            } else {
                push_measured(&mut lines, &collapsed, family, size, weight);
            }
        } else if break_anywhere {
            let tail = push_chunks(&mut lines, &collapsed, family, size, avail_width, weight);
            if !tail.is_empty() {
                push_measured(&mut lines, tail, family, size, weight);
            }
        } else {
            // Greedy word fill; overlong or degenerate-avail tokens char-split.
            // Sized once for the whole paragraph: a line never grows past its source text.
            let mut current = String::with_capacity(collapsed.len());
            let mut current_w = 0.0f32;
            // Candidate lines are measured as whole strings, never summed from per-word widths:
            // a backend's measure rounds per call, so sums drift from the painted line.
            let flush = |current: &mut String, current_w: &mut f32, lines: &mut Vec<TextLine>| {
                if !current.is_empty() {
                    lines.push(TextLine {
                        width: *current_w,
                        text: Arc::from(current.as_str()),
                    });
                    // Clear instead of take: the paragraph buffer keeps its capacity for the
                    // next line instead of regrowing from zero.
                    current.clear();
                }
                *current_w = 0.0;
            };
            for word in collapsed.split(' ') {
                let word_w = text_width(word, family, size, weight);
                if !avail_ok || !fits(word_w, avail_width) {
                    flush(&mut current, &mut current_w, &mut lines);
                    // The unfinished last piece stays open so the next word can still join it.
                    let tail = push_chunks(&mut lines, word, family, size, avail_width, weight);
                    if !tail.is_empty() {
                        current.push_str(tail);
                        current_w = text_width(tail, family, size, weight);
                    }
                    continue;
                }
                if current.is_empty() {
                    current.push_str(word);
                    current_w = word_w;
                    continue;
                }
                // Grow the candidate line in place and measure it as a whole string, then keep it
                // or drop the appended word. Rebuilding `current` through `format!` allocated a
                // fresh line buffer per word.
                let kept = current.len();
                current.push(' ');
                current.push_str(word);
                let candidate = text_width(&current, family, size, weight);
                if fits(candidate, avail_width) {
                    current_w = candidate;
                } else {
                    current.truncate(kept);
                    flush(&mut current, &mut current_w, &mut lines);
                    current.push_str(word);
                    current_w = word_w;
                }
            }
            flush(&mut current, &mut current_w, &mut lines);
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
    let has_backend = measure_hook().is_some();
    let boundaries = (!has_backend)
        .then(|| glyphs::shared_caret_positions(text, font_size))
        .flatten();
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
            None if has_backend => {
                text_width(&text[start_byte..end_byte], family, font_size, weight)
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
mod tests {
    use super::*;
    use crate::model::TextOverflow;

    fn widths(layout: &TextLayout) -> Vec<f32> {
        layout.lines.iter().map(|line| line.width).collect()
    }

    fn texts(layout: &TextLayout) -> Vec<&str> {
        layout.lines.iter().map(|l| &*l.text).collect()
    }

    #[test]
    fn word_wrap_prefers_boundaries() {
        let layout = layout_text("aa bb cc", 10.0, 5.0 * 10.0 * 0.58, TextWrap::Wrap, false);
        assert_eq!(texts(&layout), vec!["aa bb", "cc"]);
        assert!((layout.line_height - 13.0).abs() < 0.01);
        assert!((layout.height - 26.0).abs() < 0.01);
        assert!(
            widths(&layout)
                .iter()
                .all(|&w| w <= 5.0 * 10.0 * 0.58 + 0.01)
        );
    }

    #[test]
    fn char_split_tail_keeps_following_word_on_its_line() {
        // One px per char at 7px: "abcdefghi" splits into "abcdefg" and "hi". "jk" still fits
        // beside "hi" (5px of 7px), so it must join that line instead of starting a third one.
        let fake = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
        let layout = with_measure(&fake, || {
            layout_text("abcdefghi jk", 10.0, 7.0, TextWrap::Wrap, false)
        });
        assert_eq!(texts(&layout), vec!["abcdefg", "hi jk"]);
        assert!(widths(&layout).iter().all(|&w| fits(w, 7.0)));
    }

    #[test]
    fn right_to_left_text_wraps_by_its_drawn_width() {
        // Logical boundaries of right-to-left text run backwards: a difference of two of them is
        // negative, so the text would never wrap. The chunk width is the spread of its boundaries.
        let Some(avail) = glyphs::advance_width("אבג", 16.0) else {
            return;
        };
        let layout = layout_text("אבגדהוזחט", 16.0, avail, TextWrap::Wrap, false);
        assert!(layout.lines.len() > 1, "{:?}", texts(&layout));
        assert!(widths(&layout).iter().all(|&w| fits(w, avail)));
    }

    #[test]
    fn overlong_token_char_splits() {
        let layout = layout_text("abcdefgh", 10.0, 3.0 * 10.0 * 0.58, TextWrap::Wrap, false);
        assert!(layout.lines.len() > 1);
        assert_eq!(layout.lines.iter().map(|l| l.text.len()).sum::<usize>(), 8);
        assert!(
            widths(&layout)
                .iter()
                .all(|&w| w <= 3.0 * 10.0 * 0.58 + 0.01)
        );
    }

    #[test]
    fn narrow_wrap_keeps_combining_marks_with_their_base() {
        let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
        let layout = with_measure(&measure, || {
            layout_text("שָׁב", 10.0, 1.0, TextWrap::Wrap, true)
        });
        assert_eq!(texts(&layout), vec!["שָׁ", "ב"]);
    }

    #[test]
    fn ellipsis_does_not_cut_a_combining_sequence() {
        let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32;
        let layout = with_measure(&measure, || {
            layout_styled(
                "e\u{0301}xyz",
                10.0,
                REGULAR_WEIGHT,
                3.0,
                TextWrap::NoWrap,
                false,
                TextOverflow::Ellipsis,
            )
        });
        assert_eq!(texts(&layout), vec!["e\u{0301}…"]);
    }

    #[test]
    fn newlines_preserved_and_whitespace_collapsed() {
        let layout = layout_text("a   b\n\nc\td", 10.0, 1000.0, TextWrap::Wrap, false);
        assert_eq!(texts(&layout), vec!["a b", "", "c d"]);
    }

    #[test]
    fn narrow_width_degrades_to_char_lines() {
        let layout = layout_text("ab cd", 10.0, 0.0, TextWrap::Wrap, false);
        assert!(layout.lines.len() >= 4);
        assert!(widths(&layout).iter().all(|&w| w <= 10.0 * 0.58 + 0.01));
    }

    #[test]
    fn degenerate_single_char_wider_than_avail_is_allowed() {
        let layout = layout_text("a", 10.0, 1.0, TextWrap::Wrap, false);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(&*layout.lines[0].text, "a");
    }

    #[test]
    fn nowrap_keeps_single_line_per_paragraph() {
        let layout = layout_text("a b c\nd e", 10.0, 1.0, TextWrap::NoWrap, false);
        assert_eq!(texts(&layout), vec!["a b c", "d e"]);
    }

    #[test]
    fn nowrap_zero_width_measures_one_line_not_one_per_char() {
        let layout = layout_styled(
            "Renamed",
            12.0,
            400,
            0.0,
            TextWrap::NoWrap,
            false,
            TextOverflow::Clip,
        );
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.height, layout.line_height);
    }

    #[test]
    fn bold_layout_passes_its_weight_to_the_measure() {
        let seen = std::cell::RefCell::new(Vec::new());
        let fake = |_: &str, _: Option<&str>, size: f32, weight: u16| {
            seen.borrow_mut().push(weight);
            size
        };
        let bold = with_measure(&fake, || {
            layout_text_weighted("Save", 13.0, 700, 1000.0, TextWrap::NoWrap, false).lines[0].width
        });
        assert!((bold - 13.0).abs() < 1e-4);
        assert!(
            seen.borrow().iter().all(|&weight| weight == 700),
            "{:?}",
            seen.borrow()
        );
    }

    #[test]
    fn scoped_layout_leaves_the_unscoped_counter_unchanged() {
        let before = unscoped_measure_count();
        let fake = |text: &str, _: Option<&str>, size: f32, _: u16| text.len() as f32 * size;
        with_measure(&fake, || {
            let _ = layout_text("scoped text", 13.0, 1000.0, TextWrap::NoWrap, false);
        });
        assert_eq!(
            unscoped_measure_count(),
            before,
            "scoped layout must not count as unscoped"
        );
        if glyphs::advance_width("x", 13.0).is_some() {
            let _ = layout_text("unscoped text", 13.0, 1000.0, TextWrap::NoWrap, false);
            assert!(
                unscoped_measure_count() > before,
                "unscoped layout must be counted"
            );
        }
    }

    #[test]
    fn layout_width_comes_from_the_installed_measure_and_is_restored_after() {
        let fake = |text: &str, _: Option<&str>, size: f32, weight: u16| {
            assert_eq!(weight, 400);
            text.chars().count() as f32 * size * 0.5
        };
        let inside = with_measure(&fake, || {
            layout_text("abcd", 13.0, 1000.0, TextWrap::NoWrap, false).lines[0].width
        });
        assert!((inside - 26.0).abs() < 1e-4, "hook width used: {inside}");
        // Restored: the same text measures with the render-core model again.
        let outside = layout_text("abcd", 13.0, 1000.0, TextWrap::NoWrap, false).lines[0].width;
        assert!((outside - 26.0).abs() > 1e-4 || glyphs::advance_width("abcd", 13.0).is_none());
    }

    #[test]
    fn laid_out_width_equals_caret_end_for_a_long_mixed_string() {
        // Caret bars (`.caret` spans, Finder query, assistant input) are flex siblings placed at the
        // laid-out width of the text before them. That width must equal the shared caret model's end.
        let text = "Wi AVAST, Tofu: ilm 日本 Wa ff W./ VAT To ilm AVocado Search everything";
        assert!(text.chars().count() >= 40);
        for size in [13.0f32, 15.0] {
            let layout = layout_text(text, size, 10_000.0, TextWrap::NoWrap, false);
            let carets = glyphs::caret_positions(text, size);
            let Some(carets) = carets else {
                return; // no font installed on this machine
            };
            let end = *carets.last().expect("end");
            assert!(
                (layout.lines[0].width - end).abs() < 0.5,
                "{size}px: layout width {} vs caret end {end}",
                layout.lines[0].width
            );
        }
    }

    #[test]
    fn readme_txt_width_tracks_installed_plex_measurement() {
        // Measured: IBM Plex Sans Regular "readme.txt" at 13px = 63.6px (PIL).
        // Desktop label line box is 76px wide; estimate must fit with 4px slack.
        let layout = layout_text("readme.txt", 13.0, 76.0, TextWrap::NoWrap, false);
        let width = layout.lines[0].width;
        let measured = 63.6f32;
        let expected = 10.0 * 13.0 * 0.49;
        assert!((expected - measured).abs() <= 2.0);
        assert!(
            (width - measured).abs() <= 2.0,
            "estimated width {width} not within 2px of measured {measured}"
        );
        assert!(
            width <= 76.0 - 4.0,
            "estimated width {width} exceeds label box minus 4px"
        );
    }

    #[test]
    fn wrapped_line_width_is_one_measure_of_the_whole_line() {
        // Xft reports whole-string advances rounded to whole px per call. Summing per-word
        // measures rounds every word and space separately, so a long line drifts from the width
        // its paint (and the caret placed after it) uses.
        let fake = |text: &str, _: Option<&str>, _: f32, _: u16| {
            let advance: f32 = text.chars().map(|c| if c == ' ' { 3.4 } else { 5.2 }).sum();
            advance.round()
        };
        let text = (0..30).map(|_| "abcd").collect::<Vec<_>>().join(" ");
        let layout = with_measure(&fake, || {
            layout_text(&text, 13.0, 10_000.0, TextWrap::Wrap, false)
        });
        assert_eq!(layout.lines.len(), 1);
        let line = &layout.lines[0];
        assert_eq!(&*line.text, text.as_str());
        assert!(
            (line.width - fake(&line.text, None, 13.0, 400)).abs() < 0.5,
            "line width {} vs whole-line measure {}",
            line.width,
            fake(&line.text, None, 13.0, 400)
        );
    }

    #[test]
    fn break_anywhere_fills_chars() {
        let layout = layout_text("aa bb", 10.0, 3.0 * 10.0 * 0.58, TextWrap::Wrap, true);
        let joined: String = layout.lines.iter().map(|l| &*l.text).collect();
        assert_eq!(joined, "aa bb");
        assert!(layout.lines.len() > 1);
    }

    #[test]
    fn break_anywhere_fits_candidates_with_the_installed_measure() {
        // Xft reports whole-string advances rounded to whole px, while the render-core caret
        // model is fractional. A shrink-wrapped box re-lays the text at exactly its measured
        // width, so deciding the split from the caret model can drop the last glyph even
        // though the measured line fits.
        let fake = |text: &str, _: Option<&str>, _: f32, _: u16| text.chars().count() as f32 * 5.0;
        let laid = with_measure(&fake, || {
            layout_text("Hola", 14.0, 20.0, TextWrap::Wrap, true)
        });
        assert_eq!(texts(&laid), vec!["Hola"]);
    }

    #[test]
    fn ellipsis_truncates_overlong_nowrap_run_within_box() {
        let text = "flamemc_vs_paper_160 2026-11-05 18-23-36.";
        let avail = 90.0;
        let laid = layout_styled(
            text,
            13.0,
            REGULAR_WEIGHT,
            avail,
            TextWrap::NoWrap,
            false,
            TextOverflow::Ellipsis,
        );
        assert_eq!(laid.lines.len(), 1);
        let line = &laid.lines[0];
        assert!(line.text.ends_with(ELLIPSIS), "{:?}", line.text);
        assert!(line.text.chars().count() < text.chars().count());
        let kept = line.text.trim_end_matches(ELLIPSIS);
        assert!(
            text.starts_with(kept),
            "kept prefix must be a prefix: {kept:?}"
        );
        assert!(
            line.width <= avail,
            "width {} exceeds box {avail}",
            line.width
        );
        assert_eq!(
            line.width,
            text_width(&line.text, None, 13.0, REGULAR_WEIGHT)
        );
    }

    #[test]
    fn ellipsis_leaves_fitting_and_clip_text_unchanged() {
        let fitting = layout_styled(
            "readme",
            13.0,
            REGULAR_WEIGHT,
            1000.0,
            TextWrap::NoWrap,
            false,
            TextOverflow::Ellipsis,
        );
        assert_eq!(&*fitting.lines[0].text, "readme");
        let clipped = layout_styled(
            "flamemc_vs_paper_160",
            13.0,
            REGULAR_WEIGHT,
            40.0,
            TextWrap::NoWrap,
            false,
            TextOverflow::Clip,
        );
        assert_eq!(&*clipped.lines[0].text, "flamemc_vs_paper_160");
    }

    #[test]
    fn ellipsis_cuts_on_char_boundaries_for_multibyte_text() {
        let text = "日本語テキストのとても長い行";
        let avail = 60.0;
        let laid = layout_styled(
            text,
            13.0,
            REGULAR_WEIGHT,
            avail,
            TextWrap::NoWrap,
            false,
            TextOverflow::Ellipsis,
        );
        let line = &laid.lines[0];
        assert!(line.text.is_empty() || line.text.ends_with(ELLIPSIS));
        assert!(line.width <= avail);
    }

    #[test]
    fn text_that_exactly_fills_its_box_stays_on_one_line() {
        // A shrink-wrapped box is measured at W and re-laid at W (after padding round-trips).
        // Every string must stay on one line at its own measured width, at any sub-pixel width.
        let texts = [
            "hello",
            "Hi!",
            "wwwww",
            "iiii",
            "a",
            "ok",
            "WWW",
            "mmmm.iii",
            "readme.txt",
            "fine, thanks",
            "Wiring_Diagram.pdf",
            "ç ü ö",
        ];
        for font_size in [12.0_f32, 13.0, 14.0, 15.0, 16.5] {
            for text in texts {
                let width = layout_styled(
                    text,
                    font_size,
                    REGULAR_WEIGHT,
                    10_000.0,
                    TextWrap::NoWrap,
                    false,
                    TextOverflow::Clip,
                )
                .lines[0]
                    .width;
                for avail in [width, width - 0.001, (width + 26.0) - 26.0] {
                    for break_anywhere in [false, true] {
                        let laid =
                            layout_text(text, font_size, avail, TextWrap::Wrap, break_anywhere);
                        assert_eq!(
                            laid.lines.len(),
                            1,
                            "{text:?} at {font_size}px avail {avail} split into {:?}",
                            laid.lines.iter().map(|l| &*l.text).collect::<Vec<_>>()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn fit_slack_is_sub_pixel_only() {
        assert!(fits(10.0, 10.0));
        assert!(fits(10.0 + FIT_EPSILON_PX / 2.0, 10.0));
        assert!(!fits(10.0 + 0.5, 10.0));
    }

    /// Work counter: unchanged text must be shaped once, not once per paint.
    #[test]
    fn repeated_identical_layout_hits_cache_after_one_pass() {
        clear_layout_cache();
        let before = layout_pass_count();
        for _ in 0..60 {
            let laid = layout_styled(
                "Recycle Bin",
                13.0,
                REGULAR_WEIGHT,
                120.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            );
            assert_eq!(laid.lines.len(), 1);
        }
        assert_eq!(layout_pass_count() - before, 1);
    }

    fn epoch_probe_layout(epoch: u64, measure: MeasureFn<'_>) -> u64 {
        let before = layout_pass_count();
        with_measure_epoch(epoch, measure, || {
            for _ in 0..30 {
                let laid = layout_styled(
                    "Epoch probe",
                    13.0,
                    REGULAR_WEIGHT,
                    200.0,
                    TextWrap::Wrap,
                    false,
                    TextOverflow::Clip,
                );
                assert_eq!(laid.lines.len(), 1);
            }
        });
        layout_pass_count() - before
    }

    /// A backend's stable epoch lets layouts cached on one install hit on the next install.
    #[test]
    fn same_measure_epoch_hits_across_installs() {
        clear_layout_cache();
        let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        assert_eq!(epoch_probe_layout(7, &fake), 1);
        assert_eq!(epoch_probe_layout(7, &fake), 0);
    }

    /// A new epoch (fonts, family, DPI or scale changed) must never reuse older widths.
    #[test]
    fn different_measure_epoch_misses() {
        clear_layout_cache();
        let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        assert_eq!(epoch_probe_layout(7, &fake), 1);
        assert_eq!(epoch_probe_layout(8, &fake), 1);
        assert_eq!(epoch_probe_layout(7, &fake), 0);
    }

    /// Epoch keys and install-token keys never alias, even for equal numbers.
    #[test]
    fn epoch_and_install_token_keys_do_not_alias() {
        clear_layout_cache();
        let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        assert_eq!(epoch_probe_layout(1, &fake), 1);
        let before = layout_pass_count();
        with_measure(&fake, || {
            let _ = layout_styled(
                "Epoch probe",
                13.0,
                REGULAR_WEIGHT,
                200.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            );
        });
        assert_eq!(layout_pass_count() - before, 1);
    }

    #[test]
    fn changed_width_or_text_is_a_new_pass() {
        clear_layout_cache();
        let before = layout_pass_count();
        let a = layout_styled(
            "same",
            13.0,
            400,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        let b = layout_styled(
            "same",
            13.0,
            400,
            50.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        let c = layout_styled(
            "other",
            13.0,
            400,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        let _ = (a, b, c);
        assert_eq!(layout_pass_count() - before, 3);
    }

    #[test]
    fn cache_is_bounded_and_evicts_least_recently_used() {
        clear_layout_cache();
        let hot = "hot";
        let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
        for i in 0..(LAYOUT_CACHE_CAPACITY * 2) {
            let _ = layout_text(&format!("cold {i}"), 13.0, 1000.0, TextWrap::NoWrap, false);
            // Keep `hot` recent so it survives eviction.
            let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
        }
        let len = LAYOUT_CACHE.with(|cache| cache.borrow().len);
        assert!(len <= LAYOUT_CACHE_CAPACITY);
        let before = layout_pass_count();
        let _ = layout_text(hot, 13.0, 1000.0, TextWrap::NoWrap, false);
        assert_eq!(layout_pass_count() - before, 0);
    }

    /// Live eviction tokens: one per entry that still carries the token's stamp. Every cached entry
    /// must own at least one, or eviction could never remove it.
    fn live_tokens(cache: &LayoutCache) -> usize {
        cache
            .order
            .iter()
            .filter(|token| {
                let (stamp, hash) = (*token.0, *token.1);
                cache
                    .entries
                    .get(&hash)
                    .is_some_and(|bucket| bucket.iter().any(|entry| entry.stamp == stamp))
            })
            .count()
    }

    /// The eviction order is the whole eviction cost: a hit re-files its own token and never scans
    /// a bucket, so the queue holds one token per entry no matter how many paints hit it.
    #[test]
    fn hit_tokens_keep_the_eviction_queue_bounded() {
        clear_layout_cache();
        for _ in 0..(LAYOUT_CACHE_CAPACITY * 4) {
            let _ = layout_text("hot", 13.0, 1000.0, TextWrap::NoWrap, false);
        }
        let (len, order, live) = LAYOUT_CACHE.with(|cache| {
            let cache = cache.borrow();
            (cache.len, cache.order.len(), live_tokens(&cache))
        });
        assert_eq!(len, 1);
        assert_eq!(order, len, "one eviction token per entry");
        assert_eq!(live, len);
    }

    /// After a stream of distinct inserts every entry keeps exactly one live token, so eviction
    /// removes one entry instead of scanning the map.
    #[test]
    fn eviction_queue_tracks_every_entry_after_inserts() {
        clear_layout_cache();
        for i in 0..(LAYOUT_CACHE_CAPACITY * 4) {
            let _ = layout_text(&format!("fill {i}"), 13.0, 1000.0, TextWrap::NoWrap, false);
        }
        let (len, order, live) = LAYOUT_CACHE.with(|cache| {
            let cache = cache.borrow();
            (cache.len, cache.order.len(), live_tokens(&cache))
        });
        assert_eq!(len, LAYOUT_CACHE_CAPACITY);
        assert_eq!(order, len, "one eviction token per entry");
        assert_eq!(live, len, "every live entry must own one live token");
    }

    /// A hit moves an entry to the most recently used end, so the next eviction takes its
    /// neighbour instead: the order must describe LRU, not insertion order.
    #[test]
    fn eviction_keeps_a_recently_hit_entry() {
        clear_layout_cache();
        let key = |index: usize| format!("lru {index}");
        for index in 0..LAYOUT_CACHE_CAPACITY {
            let _ = layout_text(&key(index), 13.0, 1000.0, TextWrap::NoWrap, false);
        }
        // Touch the oldest entry, then overflow by one.
        let _ = layout_text(&key(0), 13.0, 1000.0, TextWrap::NoWrap, false);
        let _ = layout_text(
            &key(LAYOUT_CACHE_CAPACITY),
            13.0,
            1000.0,
            TextWrap::NoWrap,
            false,
        );
        assert_eq!(
            LAYOUT_CACHE.with(|cache| cache.borrow().len),
            LAYOUT_CACHE_CAPACITY
        );
        let before = layout_pass_count();
        let _ = layout_text(&key(0), 13.0, 1000.0, TextWrap::NoWrap, false);
        assert_eq!(
            layout_pass_count() - before,
            0,
            "recently hit entry evicted"
        );
        let _ = layout_text(&key(1), 13.0, 1000.0, TextWrap::NoWrap, false);
        assert_eq!(layout_pass_count() - before, 1, "oldest entry survived");
    }

    #[test]
    fn oversized_layout_is_not_retained() {
        clear_layout_cache();
        let text = "a".repeat(LAYOUT_CACHE_TEXT_CAP + 1);
        let measure = |text: &str, _: Option<&str>, _: f32, _: u16| text.len() as f32;
        with_measure(&measure, || {
            let first = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
            let second = layout_text(&text, 13.0, 1000.0, TextWrap::NoWrap, false);
            assert_eq!(first, second);
            assert!(!Rc::ptr_eq(&first, &second));
        });
        assert_eq!(LAYOUT_CACHE.with(|cache| cache.borrow().len), 0);
    }

    /// Regression: a layout cached under one scoped measure must never answer for another, even
    /// when both see identical text, size, width and wrap.
    #[test]
    fn scoped_measures_never_share_cached_layouts() {
        clear_layout_cache();
        let narrow = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        let wide = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 2.0
        };
        let width_under = |measure: MeasureFn<'_>| {
            with_measure(measure, || {
                layout_text("fonts differ", 13.0, 10_000.0, TextWrap::NoWrap, false).lines[0].width
            })
        };
        let a = width_under(&narrow);
        let b = width_under(&wide);
        assert!(
            b > a * 3.9,
            "narrow {a} wide {b}: wide measure answered from narrow cache"
        );
    }

    /// A nested install gets its own generation and the outer one is restored on exit, so the
    /// outer scope keeps its cache hits and never sees the inner measure's results.
    #[test]
    fn nested_measure_restores_outer_generation() {
        clear_layout_cache();
        let outer = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        let inner = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 2.0
        };
        with_measure(&outer, || {
            let before = layout_pass_count();
            let first = layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false);
            let inner_width = with_measure(&inner, || {
                layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false).lines[0].width
            });
            let again = layout_text("nested", 13.0, 10_000.0, TextWrap::NoWrap, false);
            assert_eq!(again.lines[0].width, first.lines[0].width);
            assert!(inner_width > first.lines[0].width * 3.9);
            assert_eq!(layout_pass_count() - before, 2);
        });
    }

    /// A cache hit returns the very same shared layout; a miss builds a different one.
    #[test]
    fn layout_cache_hit_shares_the_layout_and_miss_does_not() {
        clear_layout_cache();
        let first = layout_styled(
            "shared",
            13.0,
            REGULAR_WEIGHT,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        let hit = layout_styled(
            "shared",
            13.0,
            REGULAR_WEIGHT,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        assert!(Rc::ptr_eq(&first, &hit));
        let miss = layout_styled(
            "other",
            13.0,
            REGULAR_WEIGHT,
            100.0,
            TextWrap::Wrap,
            false,
            TextOverflow::Clip,
        );
        assert!(!Rc::ptr_eq(&first, &miss));
    }

    /// Borrowed lookup compares every key field: identical text and parameters match, a prefix or
    /// any changed parameter does not.
    #[test]
    fn borrowed_key_matches_only_the_identical_stored_key() {
        let stored = LayoutKey {
            family: None,
            text: "hello".to_owned(),
            size_bits: 13.0f32.to_bits(),
            weight: REGULAR_WEIGHT,
            avail_bits: 100.0f32.to_bits(),
            wrap: TextWrap::Wrap,
            break_anywhere: false,
            overflow: TextOverflow::Clip,
            measure: MeasureSource::Fontdue,
        };
        let borrowed = LayoutKeyRef {
            family: None,
            text: "hello",
            size_bits: stored.size_bits,
            weight: stored.weight,
            avail_bits: stored.avail_bits,
            wrap: stored.wrap,
            break_anywhere: stored.break_anywhere,
            overflow: stored.overflow,
            measure: stored.measure,
        };
        assert!(borrowed.matches(&stored));
        assert_eq!(
            hash_key(&borrowed),
            hash_key(&LayoutKeyRef {
                text: "hello",
                ..borrowed
            })
        );
        for changed in [
            LayoutKeyRef {
                text: "hell",
                ..borrowed
            },
            LayoutKeyRef {
                text: "hello!",
                ..borrowed
            },
            LayoutKeyRef {
                weight: 700,
                ..borrowed
            },
            LayoutKeyRef {
                avail_bits: 101.0f32.to_bits(),
                ..borrowed
            },
            LayoutKeyRef {
                family: Some("Other Face"),
                ..borrowed
            },
        ] {
            assert!(!changed.matches(&stored), "{changed:?} matched {stored:?}");
        }
    }

    /// A node-chosen family wraps with its own advances, not the document family's, and the two
    /// layouts never share a cache entry: the same text and width split differently per face.
    #[test]
    fn family_layout_wraps_with_the_advances_of_its_own_face() {
        let faces = |text: &str, family: Option<&str>, size: f32, _: u16| {
            let per_char = if family == Some("Wide Face") {
                1.0
            } else {
                0.5
            };
            text.chars().count() as f32 * size * per_char
        };
        with_measure(&faces, || {
            let document = layout_styled_in(
                None,
                "aaaa bbbb cccc",
                10.0,
                REGULAR_WEIGHT,
                60.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            );
            let wide = layout_styled_in(
                Some("Wide Face"),
                "aaaa bbbb cccc",
                10.0,
                REGULAR_WEIGHT,
                60.0,
                TextWrap::Wrap,
                false,
                TextOverflow::Clip,
            );
            assert_eq!(texts(&document), ["aaaa bbbb", "cccc"]);
            assert_eq!(texts(&wide), ["aaaa", "bbbb", "cccc"]);
        });
    }
}
