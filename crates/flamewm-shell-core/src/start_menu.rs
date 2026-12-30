use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use flamewm_api::applications::DesktopApplication;
use flamewm_api::session::SessionAction;
use flamewm_api::{OutputId, PanelEdge, Rect};
use flamewm_ui_core::style::ShellMetrics;
use flamewm_ui_core::{PopoverDirection, anchor_popover};

use crate::popup::work_area_for_panel;

/// Globally unique model generation. Live models, clones and models at recycled addresses
/// can never share one value, so projection caches keyed on it cannot go stale.
static NEXT_MODEL_GENERATION: AtomicU64 = AtomicU64::new(1);

fn fresh_generation() -> u64 {
    NEXT_MODEL_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartCategory {
    All,
    /// Persisted user picks (`startFavorites`), matched by desktop application id.
    Favorites,
    Accessories,
    Development,
    Education,
    Games,
    Graphics,
    Internet,
    Multimedia,
    Office,
    Science,
    Settings,
    System,
    Other,
}

/// Single presentation-bucket table. Authority for the shell projection seam
/// (`application_matches_category` in `flamewm-shell`): raw desktop category
/// strings map to exactly one bucket; unlisted values fall to `Utilities`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartBucket {
    Development,
    Games,
    Graphics,
    Internet,
    Multimedia,
    System,
    Utilities,
}

impl StartCategory {
    #[must_use]
    pub fn from_application(application: &DesktopApplication) -> Self {
        Self::from_categories(&application.categories)
    }

    #[must_use]
    pub fn from_categories(categories: &[String]) -> Self {
        categories
            .iter()
            .map(|category| fold_lowercase(category))
            .find_map(|category| match category.as_str() {
                "accessories" | "utility" => Some(Self::Accessories),
                "development" => Some(Self::Development),
                "education" => Some(Self::Education),
                "game" | "games" => Some(Self::Games),
                "graphics" => Some(Self::Graphics),
                "network" | "internet" => Some(Self::Internet),
                "audiovideo" | "audio" | "video" | "multimedia" => Some(Self::Multimedia),
                "office" => Some(Self::Office),
                "science" => Some(Self::Science),
                "settings" => Some(Self::Settings),
                "system" => Some(Self::System),
                _ => None,
            })
            .unwrap_or(Self::Other)
    }

    #[must_use]
    /// `favorite` is whether the application is in the persisted favorites list.
    fn accepts(self, category: StartCategory, favorite: bool) -> bool {
        match self {
            StartCategory::All => true,
            StartCategory::Favorites => favorite,
            _ => self == category,
        }
    }
}

/// Raw desktop category value -> presentation bucket.
///
/// Standard and recognized tokens come from `PRESENTATION_KEYS`; vendor-only
/// launcher tokens come from `VENDOR_KEYS`, consulted only when the table has no
/// match. The freedesktop main categories plus the "Additional Categories" a menu
/// presentation must still file somewhere; unlisted values fall to `Utilities`.
/// Matching the shell projection seam (`application_matches_category`) exactly,
/// including the `settings | system -> System` row and the `Utilities` default.
#[must_use]
pub fn presentation_key(raw_category: &str) -> Option<StartBucket> {
    known_presentation_key(raw_category).or_else(|| vendor_presentation_key(raw_category))
}

/// Recognized standard category (whole token, or a known word inside a vendor token).
fn known_presentation_key(raw_category: &str) -> Option<StartBucket> {
    let raw = raw_category.trim();
    // Whole-token match first: multiword keys such as `AudioVideo` are one value.
    key_for_token(raw).or_else(|| {
        // Vendor tokens wrap a known word (`Multimedia-Tools`, `System-Tools`).
        // File them by that word instead of dropping the launcher into the
        // Utilities catch-all, without guessing about unrelated vendor names.
        raw.split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .find_map(key_for_token)
    })
}

/// Case-insensitive lookup of one desktop category token in the presentation table.
fn key_for_token(token: &str) -> Option<StartBucket> {
    PRESENTATION_KEYS
        .iter()
        .find(|(key, _)| token.eq_ignore_ascii_case(key))
        .map(|(_, bucket)| *bucket)
}

/// Vendor-only launcher categories, matched as whole tokens (case-insensitive).
/// Installed service launchers may carry nothing else; unrelated vendor names
/// are deliberately absent so they keep the `Utilities` default.
const VENDOR_KEYS: &[(&str, StartBucket)] = &[
    ("KDE-Services", StartBucket::System),
    ("Android-Tools", StartBucket::System),
    ("Dropbox-Tools", StartBucket::Internet),
    ("SSH-Tools", StartBucket::Internet),
];

/// Case-insensitive whole-token lookup in `VENDOR_KEYS`.
fn vendor_presentation_key(raw_category: &str) -> Option<StartBucket> {
    let raw = raw_category.trim();
    VENDOR_KEYS
        .iter()
        .find(|(key, _)| raw.eq_ignore_ascii_case(key))
        .map(|(_, bucket)| *bucket)
}

/// One row per recognized category token, main categories first, then the
/// freedesktop Additional Categories Plasma menus also file. Ordered only for
/// readability; a token appears once.
const PRESENTATION_KEYS: &[(&str, StartBucket)] = &[
    // Main categories.
    ("accessories", StartBucket::Utilities),
    ("utility", StartBucket::Utilities),
    ("development", StartBucket::Development),
    ("education", StartBucket::Utilities),
    ("game", StartBucket::Games),
    ("games", StartBucket::Games),
    ("graphics", StartBucket::Graphics),
    ("network", StartBucket::Internet),
    ("internet", StartBucket::Internet),
    ("audiovideo", StartBucket::Multimedia),
    ("audio", StartBucket::Multimedia),
    ("video", StartBucket::Multimedia),
    ("multimedia", StartBucket::Multimedia),
    ("office", StartBucket::Utilities),
    ("science", StartBucket::Utilities),
    ("settings", StartBucket::System),
    ("system", StartBucket::System),
    // Additional categories (freedesktop Desktop Menu Specification).
    ("ide", StartBucket::Development),
    ("debugger", StartBucket::Development),
    ("revisioncontrol", StartBucket::Development),
    ("translation", StartBucket::Development),
    ("webdevelopment", StartBucket::Development),
    ("building", StartBucket::Development),
    ("parallelcomputing", StartBucket::Development),
    ("2dgraphics", StartBucket::Graphics),
    ("3dgraphics", StartBucket::Graphics),
    ("vectorgraphics", StartBucket::Graphics),
    ("rastergraphics", StartBucket::Graphics),
    ("guidesigner", StartBucket::Graphics),
    ("photography", StartBucket::Graphics),
    ("publishing", StartBucket::Graphics),
    ("scanning", StartBucket::Graphics),
    ("ocr", StartBucket::Graphics),
    ("imageprocessing", StartBucket::Graphics),
    ("art", StartBucket::Graphics),
    ("actiongame", StartBucket::Games),
    ("adventuregame", StartBucket::Games),
    ("arcadegame", StartBucket::Games),
    ("boardgame", StartBucket::Games),
    ("blocksgame", StartBucket::Games),
    ("cardgame", StartBucket::Games),
    ("kidsgame", StartBucket::Games),
    ("logicgame", StartBucket::Games),
    ("roleplaying", StartBucket::Games),
    ("shooter", StartBucket::Games),
    ("simulation", StartBucket::Games),
    ("sportsgame", StartBucket::Games),
    ("strategygame", StartBucket::Games),
    ("emulator", StartBucket::Games),
    ("amusement", StartBucket::Games),
    ("webbrowser", StartBucket::Internet),
    ("email", StartBucket::Internet),
    ("instantmessaging", StartBucket::Internet),
    ("chat", StartBucket::Internet),
    ("ircclient", StartBucket::Internet),
    ("feed", StartBucket::Internet),
    ("filetransfer", StartBucket::Internet),
    ("news", StartBucket::Internet),
    ("p2p", StartBucket::Internet),
    ("remoteaccess", StartBucket::Internet),
    ("telephony", StartBucket::Internet),
    ("telephonytools", StartBucket::Internet),
    ("videoconference", StartBucket::Internet),
    ("dialup", StartBucket::Internet),
    ("hamradio", StartBucket::Internet),
    ("player", StartBucket::Multimedia),
    ("recorder", StartBucket::Multimedia),
    ("midi", StartBucket::Multimedia),
    ("mixer", StartBucket::Multimedia),
    ("sequencer", StartBucket::Multimedia),
    ("tuner", StartBucket::Multimedia),
    ("tv", StartBucket::Multimedia),
    ("audiovideoediting", StartBucket::Multimedia),
    ("discburning", StartBucket::Multimedia),
    ("texteditor", StartBucket::Utilities),
    ("accessibility", StartBucket::Utilities),
    ("calculator", StartBucket::Utilities),
    ("clock", StartBucket::Utilities),
    ("dictionary", StartBucket::Utilities),
    ("archiving", StartBucket::Utilities),
    ("filetools", StartBucket::Utilities),
    ("filemanager", StartBucket::Utilities),
    ("filesystem", StartBucket::Utilities),
    ("printing", StartBucket::Utilities),
    ("electronics", StartBucket::Utilities),
    ("engineering", StartBucket::Utilities),
    ("utilities", StartBucket::Utilities),
    ("desktopsettings", StartBucket::System),
    ("hardwaresettings", StartBucket::System),
    ("packagemanager", StartBucket::System),
    ("terminalemulator", StartBucket::System),
    ("monitor", StartBucket::System),
    ("security", StartBucket::System),
];

#[must_use]
pub fn bucket_for_application(application: &DesktopApplication) -> StartBucket {
    application
        .categories
        .iter()
        .find_map(|value| known_presentation_key(value))
        // Vendor-only categories are a fallback when no standard or recognized
        // category was supplied by the desktop entry.
        .or_else(|| {
            application
                .categories
                .iter()
                .find_map(|value| presentation_key(value))
        })
        .unwrap_or(StartBucket::Utilities)
}

/// Start list presentation. `AllPrograms` replaces the category rail with one alphabetical list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StartView {
    #[default]
    Categories,
    AllPrograms,
}

/// Height of `row_count` rows at `row_height` px, capped at `cap` px. Start columns use this so a
/// long list scrolls inside the work area instead of growing the popup past it.
#[must_use]
pub fn start_menu_height(row_count: usize, row_height: u32, cap: u32) -> u32 {
    let rows = row_count.saturating_mul(row_height as usize);
    u32::try_from(rows).unwrap_or(u32::MAX).min(cap)
}

/// Separator for the persisted `startFavorites` value: desktop ids never contain `;`.
const FAVORITES_SEPARATOR: char = ';';

/// Encodes the Favorites list for `startFavorites`: order kept, duplicates and ids that cannot
/// round-trip (empty, containing `;` or a newline) dropped.
#[must_use]
pub fn encode_favorites(ids: &[String]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for id in ids {
        let id = id.trim();
        if id.is_empty() || id.contains([FAVORITES_SEPARATOR, '\n', '\r']) || kept.contains(&id) {
            continue;
        }
        kept.push(id);
    }
    kept.join(&FAVORITES_SEPARATOR.to_string())
}

/// Decodes `startFavorites`: the inverse of [`encode_favorites`], tolerant of blanks and repeats.
#[must_use]
pub fn decode_favorites(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in text.split(FAVORITES_SEPARATOR).map(str::trim) {
        if !id.is_empty() && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}

#[must_use]
pub fn search_start_applications<'a>(
    applications: &'a [DesktopApplication],
    query: &str,
) -> Vec<&'a DesktopApplication> {
    StartModel::filter_slice(applications, StartCategory::All, query)
}

/// Precomputed per-application search index. Normalized once per set
/// replacement; query views borrow without cloning, lowercasing, or sorting.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StartEntry {
    name: String,
    id: String,
    generic_name: String,
    comment: String,
    keywords: Vec<String>,
    categories: Vec<String>,
    category: StartCategory,
    /// Presentation bucket, computed once per application (`bucket_for_application`).
    bucket: StartBucket,
    /// Whether the application is in the stored Favorites list; kept in sync by
    /// `rebuild` and `set_favorites` so `admits` never scans the list.
    favorite: bool,
    /// Position of this application in the (name, id) order, set by `rebuild`, so ranking breaks
    /// ties with one integer compare instead of two string compares.
    alpha: usize,
}

impl StartEntry {
    fn build(application: &DesktopApplication) -> Self {
        Self {
            name: fold_lowercase(&application.name),
            id: fold_lowercase(application.id.as_str()),
            generic_name: fold_lowercase(&application.generic_name),
            comment: fold_lowercase(&application.comment),
            keywords: application
                .keywords
                .iter()
                .map(|keyword| fold_lowercase(keyword))
                .collect(),
            categories: application
                .categories
                .iter()
                .map(|value| fold_lowercase(value))
                .collect(),
            category: StartCategory::from_application(application),
            bucket: bucket_for_application(application),
            favorite: false,
            alpha: 0,
        }
    }

    /// Rank of a whole normalized query as `(worst word rank, summed gaps)`, lower is better, or
    /// `None` when any word matches no field. Like KDE Kickoff, every query word must match
    /// somewhere, in any order (`visual code` finds `Visual Studio Code`). A multi-word query also
    /// ranks by the whole phrase when a field contains it, so `Visual Code` beats `Visual Studio Code`.
    fn score(&self, needle: &str) -> Option<(u8, usize)> {
        if needle.is_empty() {
            return Some((0, 0));
        }
        let mut worst = (0u8, 0usize);
        for word in needle.split_whitespace() {
            let (rank, gaps) = self.score_word(word)?;
            worst = (worst.0.max(rank), worst.1 + gaps);
        }
        if needle.split_whitespace().nth(1).is_none() {
            return Some(worst);
        }
        Some(
            self.score_word(needle)
                .map_or(worst, |phrase| phrase.min(worst)),
        )
    }

    /// Best rank of one word over every searchable field of this application.
    fn score_word(&self, needle: &str) -> Option<(u8, usize)> {
        std::iter::once((self.name.as_str(), FieldTier::Name))
            .chain(std::iter::once((
                self.generic_name.as_str(),
                FieldTier::Describing,
            )))
            .chain(
                self.keywords
                    .iter()
                    .map(|keyword| (keyword.as_str(), FieldTier::Describing)),
            )
            .chain(std::iter::once((
                self.comment.as_str(),
                FieldTier::Incidental,
            )))
            .chain(std::iter::once((self.id.as_str(), FieldTier::Incidental)))
            .chain(
                self.categories
                    .iter()
                    .map(|category| (category.as_str(), FieldTier::Incidental)),
            )
            .filter_map(|(field, tier)| field_score(field, needle, tier))
            .min()
    }
}

/// How strongly a field of an application may rank. The name is the primary signal; the generic
/// name and keywords describe the application; comment, id and categories are prose or identifiers
/// and only match as a substring, so a reverse-DNS id or a long comment never outranks a name hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldTier {
    Name,
    Describing,
    Incidental,
}

/// Rank of `needle` in one field as `(kind * 2 + lane, gaps)`, lower is better. Kind is prefix (0),
/// word start (1), substring (2) or fuzzy subsequence (3). Within a kind the name outranks the other
/// fields, so a name prefix beats a keyword prefix (and a name word start beats a keyword word start).
/// Fuzzy matching is limited to the name and the generic name/keywords: a subsequence through a
/// comment sentence matches almost any short query.
fn field_score(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let lane = u8::from(tier != FieldTier::Name);
    // One `contains` rejects most fields before the prefix and word-start tests.
    let (kind, gaps) = if field.contains(needle) {
        if tier == FieldTier::Incidental {
            (2, 0)
        } else if field.starts_with(needle) {
            (0, 0)
        } else if field
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.starts_with(needle))
        {
            (1, 0)
        } else {
            (2, 0)
        }
    } else if tier == FieldTier::Incidental {
        return None;
    } else {
        (3, fuzzy_score(field, needle)?)
    };
    Some((kind * 2 + lane, gaps))
}

fn fuzzy_score(field: &str, needle: &str) -> Option<usize> {
    let mut chars = field.char_indices();
    let mut previous_end = None;
    let mut gaps = 0;
    for wanted in needle.chars() {
        let (index, found) = chars.find(|(_, ch)| *ch == wanted)?;
        if let Some(end) = previous_end {
            gaps += index - end;
        }
        previous_end = Some(index + found.len_utf8());
    }
    Some(gaps)
}

/// Indices into `entries`, sorted by (name, id) with stable ties.
/// One bit per non-whitespace character, keyed by its low six bits. Collisions only let an entry
/// through to the full scorer.
fn char_mask(text: &str) -> u64 {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .fold(0_u64, |mask, c| mask | (1_u64 << (u32::from(c) & 63)))
}

/// Union of [`char_mask`] over every field [`StartEntry::score_word`] searches.
fn entry_mask(entry: &StartEntry) -> u64 {
    [&entry.name, &entry.id, &entry.generic_name, &entry.comment]
        .into_iter()
        .chain(&entry.keywords)
        .chain(&entry.categories)
        .fold(0_u64, |mask, field| mask | char_mask(field))
}

fn sorted_indices(entries: &[StartEntry]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&left, &right| {
        entries[left]
            .name
            .cmp(&entries[right].name)
            .then_with(|| entries[left].id.cmp(&entries[right].id))
            .then_with(|| left.cmp(&right))
    });
    order
}

/// Context-free per-character search fold used for both entry fields (at
/// set time) and the query needle (at query time). Whole-string
/// `str::to_lowercase()` is context-sensitive: word-final `Σ` becomes `ς`,
/// so a needle ending in `Σ` would fold to `…ς` while the same `Σ` medial in
/// a longer entry folds to `…σ`, breaking prefix/substring matching.
/// Folding each `char` independently maps `Σ` to `σ` regardless of position;
/// an input `ς` is folded to `σ` too, so both sigma forms share one canonical
/// representation on both paths. Latin letters with diacritics fold to their
/// base letter (`café` → `cafe`, `Émile` → `emile`) and combining marks are
/// dropped, so decomposed input folds the same as precomposed input. Length-changing
/// lowercase folds (e.g. `İ`) are kept. Being per-character, the fold is
/// monotone under prefixes: folding a longer needle never rewrites the folded
/// characters of a shorter one.
fn fold_lowercase(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    fold_into(&mut folded, value);
    folded
}

fn fold_into(buf: &mut String, value: &str) {
    for ch in value.chars() {
        if ch.is_ascii() {
            buf.push(ch.to_ascii_lowercase());
            continue;
        }
        if ch == 'ς' {
            buf.push('σ');
            continue;
        }
        for lower in ch.to_lowercase() {
            if ('\u{300}'..='\u{36f}').contains(&lower) {
                continue;
            }
            buf.push(latin_base_letter(lower).unwrap_or(lower));
        }
    }
}

/// Base letter of a lowercase Latin letter with a diacritic or stroke (`é` → `e`, `ł` → `l`).
/// Covers Latin-1 Supplement and Latin Extended-A/B letters used by European languages; ligatures
/// and letters with no ASCII base (`ß`, `æ`, `þ`) are left as they are.
fn latin_base_letter(ch: char) -> Option<char> {
    Some(match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' => 'u',
        'ǔ' | 'ǚ' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => return None,
    })
}

/// Writes the folded form of the trimmed query (see `fold_lowercase`) into a
/// reusable buffer. ASCII (the common keystroke) writes in place with no
/// allocation; other scripts use the per-character fold.
fn normalize_into(buf: &mut String, query: &str) {
    let trimmed = query.trim();
    buf.clear();
    if trimmed.is_ascii() {
        buf.extend(
            trimmed
                .bytes()
                .map(|byte| byte.to_ascii_lowercase() as char),
        );
    } else {
        fold_into(buf, trimmed);
    }
}

/// Caller-owned scratch buffers for per-keystroke Start search. `needle` keeps
/// its lowercasing capacity and `results` keeps its result-vector capacity, so
/// steady typing allocates once per buffer instead of once per keystroke.
/// Precedent: `.vendor/vela-main/settings/qml/Main.qml` normalizes the query
/// once (`text.trim().toLowerCase()`) and filters a precomputed search index.
#[derive(Debug, Default)]
pub struct StartSearchBuffers<'a> {
    needle: String,
    results: Vec<&'a DesktopApplication>,
}

impl<'a> StartSearchBuffers<'a> {
    #[must_use]
    pub fn results(&self) -> &[&'a DesktopApplication] {
        &self.results
    }

    /// Stable capacity across keystrokes means no fresh result-vector allocation.
    #[must_use]
    pub fn result_capacity(&self) -> usize {
        self.results.capacity()
    }

    /// Stable capacity across keystrokes means no fresh lowercase-buffer allocation.
    #[must_use]
    pub fn needle_capacity(&self) -> usize {
        self.needle.capacity()
    }
}

impl<'a> StartModel {
    /// Same results, order and category admission as [`Self::filter_view`], but
    /// written into caller-owned buffers so repeated keystrokes reuse both
    /// allocations. Buffers borrow from `self`; replace them with the model.
    pub fn filter_view_into(
        &'a self,
        category: StartCategory,
        query: &str,
        buffers: &mut StartSearchBuffers<'a>,
    ) {
        normalize_into(&mut buffers.needle, query);
        buffers.results.clear();
        // Borrow the cached indices in place: cloning them here would allocate
        // a fresh Vec<usize> per keystroke and defeat the reused buffers above.
        let needle = &buffers.needle;
        self.with_ranked(category, needle, |indices| {
            buffers
                .results
                .extend(indices.iter().map(|&index| &self.applications[index]));
        });
    }
}

/// `(generation, normalized needle, category, ranked application indices)`.
type SearchCache = Option<(u64, String, StartCategory, Vec<usize>)>;

#[derive(Debug)]
pub struct StartModel {
    applications: Vec<DesktopApplication>,
    entries: Vec<StartEntry>,
    /// `entry_mask` of each entry, set by `rebuild`: search skips entries lacking a needle character.
    masks: Vec<u64>,
    /// Indices into `applications`, sorted by (name, id) with stable ties.
    sorted: Vec<usize>,
    /// Desktop application ids in the Favorites category, in the persisted order.
    favorites: Vec<String>,
    /// Key is (generation, normalized needle, category): a generation bump from
    /// any application-set, favorites or stored-query change misses even where
    /// the cache was not cleared. There is no `match_case` dimension to key on:
    /// `normalize_into` lowercases unconditionally and entry fields are stored
    /// pre-lowercased, so case variants yield the same needle and same results.
    search_cache: RefCell<SearchCache>,
    query: String,
    /// Fresh on every application-set, favorites or stored-query change so callers can key caches on it.
    generation: u64,
    /// Current list presentation; changed by the start view events.
    pub view: StartView,
    /// Input: whether Start opens in All Programs (applied by `set_show_all_by_default`).
    pub show_all_by_default: bool,
    /// Revision of the application catalog the current application set was synced from; `None`
    /// until a sync records one. Lets the open path skip a rebuild when no snapshot was published.
    catalog_revision: Option<u64>,
    /// Session action waiting on the confirm strip in the Power flyout; `None` when no question is open.
    session_confirm: Option<SessionAction>,
}

impl PartialEq for StartModel {
    fn eq(&self, other: &Self) -> bool {
        self.applications == other.applications
            && self.entries == other.entries
            && self.sorted == other.sorted
            && self.favorites == other.favorites
            && self.query == other.query
            && self.generation == other.generation
            && self.view == other.view
            && self.show_all_by_default == other.show_all_by_default
            && self.catalog_revision == other.catalog_revision
            && self.session_confirm == other.session_confirm
    }
}

impl Eq for StartModel {}

impl Clone for StartModel {
    fn clone(&self) -> Self {
        // A clone is a new live model, so it gets a new generation instead of sharing one
        // with its source (and potentially colliding with a later rebuild of the source).
        Self {
            applications: self.applications.clone(),
            entries: self.entries.clone(),
            masks: self.masks.clone(),
            sorted: self.sorted.clone(),
            favorites: self.favorites.clone(),
            search_cache: RefCell::new(None),
            query: self.query.clone(),
            generation: fresh_generation(),
            view: self.view,
            show_all_by_default: self.show_all_by_default,
            catalog_revision: self.catalog_revision,
            session_confirm: self.session_confirm,
        }
    }
}

impl StartModel {
    #[must_use]
    pub fn new(applications: Vec<DesktopApplication>) -> Self {
        let mut model = Self {
            applications,
            entries: Vec::new(),
            masks: Vec::new(),
            sorted: Vec::new(),
            favorites: Vec::new(),
            search_cache: RefCell::new(None),
            query: String::new(),
            generation: fresh_generation(),
            view: StartView::Categories,
            show_all_by_default: false,
            catalog_revision: None,
            session_confirm: None,
        };
        model.rebuild();
        model
    }

    /// Session action waiting on the Power flyout's confirm strip, if any.
    #[must_use]
    pub const fn session_confirm(&self) -> Option<SessionAction> {
        self.session_confirm
    }

    /// Opens (`Some`) or closes (`None`) the confirm strip. A change bumps the generation so the
    /// flyout projection is rewritten for it; an unchanged value is a no-op.
    pub fn set_session_confirm(&mut self, pending: Option<SessionAction>) {
        if self.session_confirm != pending {
            self.session_confirm = pending;
            self.generation = fresh_generation();
        }
    }

    pub fn replace_applications(&mut self, applications: Vec<DesktopApplication>) {
        // A catalog revision bump often republishes the same set: keep the index, the ranked
        // cache and the generation.
        if self.applications == applications {
            return;
        }
        self.applications = applications;
        // Keep the `set_favorites` invariant: a favorite whose application left the catalog must
        // not keep the Favorites row visible over an empty flyout.
        let known = &self.applications;
        self.favorites.retain(|id| {
            known
                .iter()
                .any(|application| application.id.as_str() == id)
        });
        self.rebuild();
    }

    #[must_use]
    pub fn applications(&self) -> &[DesktopApplication] {
        &self.applications
    }

    /// Catalog revision the application set was last synced from, `None` before any sync.
    #[must_use]
    pub const fn catalog_revision(&self) -> Option<u64> {
        self.catalog_revision
    }

    /// Records the catalog revision the application set was built from. Does not bump the
    /// generation: the set itself is unchanged by recording it.
    pub fn set_catalog_revision(&mut self, revision: u64) {
        self.catalog_revision = Some(revision);
    }

    /// Replaces the stored query and bumps the generation when it changes, so
    /// generation-keyed caches (including the internal `search_cache`, whose key
    /// carries the generation) refresh instead of reusing the previous entry.
    pub fn set_query(&mut self, query: impl Into<String>) {
        let query = query.into();
        if query != self.query {
            self.query = query;
            self.generation = fresh_generation();
        }
    }

    /// Replaces the Favorites list by application id and bumps the generation so caches refresh.
    /// Ids that name no known application and repeated ids are dropped; order is kept.
    pub fn set_favorites(&mut self, ids: Vec<String>) {
        let mut kept: Vec<String> = Vec::new();
        for id in ids {
            let known = self
                .applications
                .iter()
                .any(|application| application.id.as_str() == id);
            if known && !kept.contains(&id) {
                kept.push(id);
            }
        }
        self.favorites = kept;
        self.sync_favorite_flags();
        self.search_cache.get_mut().take();
        self.generation = fresh_generation();
    }

    /// Copies Favorites membership onto the per-entry flags (one list scan per application
    /// per favorites change, instead of one per application per query).
    fn sync_favorite_flags(&mut self) {
        let favorites = &self.favorites;
        for (entry, application) in self.entries.iter_mut().zip(&self.applications) {
            let id = application.id.as_str();
            entry.favorite = favorites.iter().any(|favorite| favorite == id);
        }
    }

    #[must_use]
    pub fn favorites(&self) -> &[String] {
        &self.favorites
    }

    /// Whether application `index` is listed in `category`, using the stored favorites.
    fn admits(&self, category: StartCategory, index: usize) -> bool {
        let entry = &self.entries[index];
        category.accepts(entry.category, entry.favorite)
    }

    /// Presentation bucket of application `index` (cached per application at set build).
    #[must_use]
    pub fn bucket_at(&self, index: usize) -> StartBucket {
        self.entries[index].bucket
    }

    /// Borrowed generation view: all applications in alpha order, no clone.
    #[must_use]
    pub fn results_view(&self) -> Vec<&DesktopApplication> {
        self.sorted
            .iter()
            .map(|&index| &self.applications[index])
            .collect()
    }

    /// Borrowed generation view: one category in alpha order, no clone.
    #[must_use]
    pub fn category_view(&self, category: StartCategory) -> Vec<&DesktopApplication> {
        self.sorted
            .iter()
            .filter(|&&index| self.admits(category, index))
            .map(|&index| &self.applications[index])
            .collect()
    }

    /// Borrowed generation view: ad-hoc query against the stored set.
    #[must_use]
    pub fn query_view(&self, query: &str) -> Vec<&DesktopApplication> {
        self.filter_view(StartCategory::All, query)
    }

    /// Borrowed generation view: category plus ad-hoc query.
    #[must_use]
    pub fn filter_view(&self, category: StartCategory, query: &str) -> Vec<&DesktopApplication> {
        let mut needle = String::new();
        normalize_into(&mut needle, query);
        self.with_ranked(category, &needle, |indices| {
            indices
                .iter()
                .map(|&index| &self.applications[index])
                .collect()
        })
    }

    /// Runs `visit` over the cached ranked indices for `needle` without cloning
    /// them, so an unchanged query costs no index-vector allocation per call.
    fn with_ranked<R>(
        &self,
        category: StartCategory,
        needle: &str,
        visit: impl FnOnce(&[usize]) -> R,
    ) -> R {
        // `ensure_ranked` keys the cache by (generation, needle, category),
        // but re-check the key at the borrow itself rather than trusting
        // that no cache write intervened: a reader must never serve indices
        // from a stale generation/query. Generation can only change via
        // `rebuild(&mut self)`, which cannot run while this `&self` loan is
        // live, so the retry only guards the interior `RefCell` writes.
        // `visit` runs under the shared borrow, so it must not trigger a
        // cache miss (that would need `borrow_mut`); all callers only read.
        for _ in 0..2 {
            self.ensure_ranked(category, needle);
            let cache = self.search_cache.borrow();
            if let Some((generation, cached_needle, cached_category, indices)) = cache.as_ref()
                && *generation == self.generation
                && cached_needle == needle
                && *cached_category == category
            {
                return visit(indices.as_slice());
            }
        }
        visit(&[][..])
    }

    fn ranked_indices(&self, category: StartCategory, needle: &str) -> Vec<usize> {
        self.with_ranked(category, needle, <[usize]>::to_vec)
    }

    fn ensure_ranked(&self, category: StartCategory, needle: &str) {
        let cache = self.search_cache.borrow();
        if let Some((cached_generation, cached_needle, cached_category, _indices)) = cache.as_ref()
            && *cached_generation == self.generation
            && cached_needle == needle
            && *cached_category == category
        {
            return;
        }
        // Superset invariant: both needles are `normalize_into` outputs, so
        // case folding (including length-changing folds such as `İ` ->
        // `i̇`) is already applied before this comparison; the fold is
        // per-character context-free, so growing the query cannot rewrite an
        // earlier character (no final-sigma flip). If a fold changes an earlier
        // character when the query grows, `starts_with` fails and the full
        // sorted set is rescanned. When it holds, the cached chars are the
        // leading chars of `needle`, and every word match is monotone under
        // taking a needle prefix (field/word `starts_with`, `contains`, and
        // fuzzy subsequence); a longer needle only adds words or extends the
        // last one, so any entry matching `needle` also matched `cached_needle`. Same
        // generation and category keep `entries` and `admits` unchanged, hence the cached
        // indices are a superset of the new matches (empty cached needle
        // included: it scores `Some` for every entry).
        let narrowed = cache.as_ref().and_then(
            |(cached_generation, cached_needle, cached_category, indices)| {
                (*cached_generation == self.generation
                    && cached_category == &category
                    && needle.len() > cached_needle.len()
                    && needle.starts_with(cached_needle.as_str()))
                .then_some(indices.as_slice())
            },
        );
        let candidates = narrowed.unwrap_or(self.sorted.as_slice());
        // Every word must match within one field, so an entry that lacks any needle character in all
        // its fields cannot score.
        let wanted = char_mask(needle);
        let mut ranked: Vec<(usize, (u8, usize))> = candidates
            .iter()
            .copied()
            .filter(|&index| self.masks[index] & wanted == wanted)
            .filter(|&index| self.admits(category, index))
            .filter_map(|index| {
                self.entries[index]
                    .score(needle)
                    .map(|score| (index, score))
            })
            .collect();
        if narrowed.is_none() {
            // Candidates come from `sorted`, already in `alpha` order: a stable sort by score
            // alone gives the same result.
            ranked.sort_by_key(|&(_, score)| score);
        } else {
            // `alpha` is unique per application, so an unstable sort has one possible result.
            ranked.sort_unstable_by_key(|&(index, score)| (score, self.entries[index].alpha));
        }
        let indices = ranked.into_iter().map(|(index, _)| index).collect();
        drop(cache);
        *self.search_cache.borrow_mut() =
            Some((self.generation, needle.to_owned(), category, indices));
    }

    /// Number of rows [`filter_view`] would list, without collecting the view. Pointer
    /// motion over the Start list reads only the count, so it skips the result Vec.
    #[must_use]
    pub fn filtered_count(&self, category: StartCategory, query: &str) -> usize {
        let mut needle = String::new();
        normalize_into(&mut needle, query);
        self.with_ranked(category, &needle, <[usize]>::len)
    }

    /// Row `n` of [`filter_view`], stopping at the match instead of collecting every
    /// earlier row. One slot lookup must not build the whole result list.
    #[must_use]
    pub fn filtered_nth(
        &self,
        category: StartCategory,
        query: &str,
        n: usize,
    ) -> Option<&DesktopApplication> {
        let mut needle = String::new();
        normalize_into(&mut needle, query);
        let index = self.with_ranked(category, &needle, |indices| indices.get(n).copied())?;
        Some(&self.applications[index])
    }

    #[must_use]
    pub fn results(&self) -> Vec<&DesktopApplication> {
        self.query_view(&self.query)
    }

    #[must_use]
    pub fn results_for_category(&self, category: StartCategory) -> Vec<&DesktopApplication> {
        self.filter_view(category, &self.query)
    }

    fn rebuild(&mut self) {
        self.search_cache.get_mut().take();
        self.entries = self.applications.iter().map(StartEntry::build).collect();
        self.masks = self.entries.iter().map(entry_mask).collect();
        self.sync_favorite_flags();
        self.sorted = sorted_indices(&self.entries);
        for (position, &index) in self.sorted.iter().enumerate() {
            self.entries[index].alpha = position;
        }
        self.generation = fresh_generation();
    }

    /// Changes whenever the application set, favorites, or stored query changes; equal values mean equal indices for the same category and query inputs.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// All application indices in (name, id) order, as `results_view` lists them.
    #[must_use]
    pub fn sorted_order(&self) -> &[usize] {
        &self.sorted
    }

    /// Indices into `applications()` for a category plus ad-hoc query, in search-rank order.
    #[must_use]
    pub fn filter_indices(&self, category: StartCategory, query: &str) -> Vec<usize> {
        let mut needle = String::new();
        normalize_into(&mut needle, query);
        self.ranked_indices(category, &needle)
    }

    /// Like [`Self::filter_indices`], but each index is paired with its search rank (lower is
    /// better), so a caller can break rank ties with its own signal without rescoring.
    #[must_use]
    pub fn filter_indices_ranked(
        &self,
        category: StartCategory,
        query: &str,
    ) -> Vec<(usize, (u8, usize))> {
        let mut needle = String::new();
        normalize_into(&mut needle, query);
        self.ranked_indices(category, &needle)
            .into_iter()
            .map(|index| {
                let rank = self.entries[index]
                    .score(&needle)
                    .unwrap_or((u8::MAX, usize::MAX));
                (index, rank)
            })
            .collect()
    }

    /// Slice path used by the free-function shims. Normalizes each entry once
    /// and sorts indices instead of cloning or sorting the applications.
    fn filter_slice<'a>(
        applications: &'a [DesktopApplication],
        category: StartCategory,
        query: &str,
    ) -> Vec<&'a DesktopApplication> {
        let needle = fold_lowercase(query.trim());
        let entries: Vec<StartEntry> = applications.iter().map(StartEntry::build).collect();
        let mut ranked: Vec<(usize, (u8, usize))> = sorted_indices(&entries)
            .into_iter()
            .filter(|&index| category.accepts(entries[index].category, false))
            .filter_map(|index| entries[index].score(&needle).map(|score| (index, score)))
            .collect();
        ranked.sort_by(|(left, left_score), (right, right_score)| {
            left_score
                .cmp(right_score)
                .then_with(|| entries[*left].name.cmp(&entries[*right].name))
                .then_with(|| entries[*left].id.cmp(&entries[*right].id))
                .then_with(|| left.cmp(right))
        });
        ranked
            .into_iter()
            .map(|(index, _)| &applications[index])
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSurfaceLayout {
    pub button: flamewm_api::Rect,
    pub anchor: flamewm_api::Rect,
    pub popover: flamewm_api::Rect,
}

#[must_use]
/// Start button anchor on the live taskbar `panel_rect`; the popover is clamped to the output's
/// work area above/beside that taskbar, so it never extends under the bar.
pub fn start_surface_layout(
    output: OutputId,
    output_rect: Rect,
    panel_rect: Rect,
    edge: PanelEdge,
    metrics: ShellMetrics,
) -> StartSurfaceLayout {
    let (button_w, button_h) = if edge.is_horizontal() {
        (
            i32::from(metrics.start_button_width),
            i32::from(metrics.panel_height),
        )
    } else {
        (
            i32::from(metrics.panel_height),
            i32::from(metrics.start_button_width),
        )
    };
    let anchor = match edge {
        PanelEdge::Right => Rect::new(
            panel_rect.right() - button_w,
            panel_rect.y,
            button_w,
            button_h,
        ),
        PanelEdge::Bottom | PanelEdge::Top | PanelEdge::Left => {
            Rect::new(panel_rect.x, panel_rect.y, button_w, button_h)
        }
    };
    let work_area = work_area_for_panel(output_rect, panel_rect, edge);
    let direction = match edge {
        PanelEdge::Bottom => PopoverDirection::Above,
        PanelEdge::Top => PopoverDirection::Below,
        PanelEdge::Left => PopoverDirection::RightOf,
        PanelEdge::Right => PopoverDirection::LeftOf,
    };
    let popover = anchor_popover(
        output,
        work_area,
        anchor,
        (
            i32::from(metrics.start_menu_width),
            i32::from(metrics.start_menu_min_height),
        ),
        direction,
        i32::from(metrics.popover_offset),
    )
    .rect;
    StartSurfaceLayout {
        button: Rect::new(0, 0, button_w, button_h),
        anchor,
        popover,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::DesktopAppId;

    fn application(name: &str) -> DesktopApplication {
        DesktopApplication {
            id: DesktopAppId::new("org.example.editor"),
            name: name.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: String::new(),
            categories: Vec::new(),
        }
    }

    #[test]
    fn model_generations_are_unique_across_models_clones_and_mutations() {
        let app = application("Editor");
        let id = app.id.as_str().to_owned();
        let first = StartModel::new(vec![app]);
        let second = StartModel::new(vec![application("Editor")]);
        let clone = first.clone();
        let mut mutated = first.clone();
        mutated.set_favorites(vec![id]);
        assert_ne!(first.generation(), second.generation());
        assert_ne!(first.generation(), clone.generation());
        assert_ne!(clone.generation(), mutated.generation());
    }

    #[test]
    fn search_matches_generic_name_and_comment() {
        let mut app = application("Editor");
        app.generic_name = "Document Writer".to_owned();
        app.comment = "Create and edit text files".to_owned();
        let applications = vec![app];

        assert_eq!(search_start_applications(&applications, "writer").len(), 1);
        assert_eq!(
            search_start_applications(&applications, "TEXT FILES").len(),
            1
        );
    }

    #[test]
    fn empty_search_returns_all_sorted_applications() {
        let applications = vec![application("Zulu"), application("Alpha")];
        let results = search_start_applications(&applications, "  ");

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].name, "Alpha");
        assert_eq!(results[1].name, "Zulu");
    }

    #[test]
    fn name_outranks_keyword_at_the_same_match_kind() {
        let mut keyword_app = application("Alpha");
        keyword_app.keywords = vec!["Edit".to_owned()];
        let name_app = application("Editor");
        let mut comment_app = application("Zed");
        comment_app.comment = "Some app that might edit text".to_owned();
        let applications = vec![keyword_app, name_app, comment_app];
        let names: Vec<&str> = search_start_applications(&applications, "edit")
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["Editor", "Alpha", "Zed"]);
    }

    #[test]
    fn reverse_dns_id_prefix_does_not_outrank_a_name_word_match() {
        let mut id_app = application("KWrite");
        id_app.id = DesktopAppId::new("org.kde.kwrite.desktop");
        let mut word_app = application("Text Organizer");
        word_app.id = DesktopAppId::new("org.example.organizer.desktop");
        let applications = vec![id_app, word_app];
        let names: Vec<&str> = search_start_applications(&applications, "org")
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["Text Organizer", "KWrite"]);
    }

    #[test]
    fn fuzzy_subsequence_matches_names_but_not_comments() {
        let mut comment_app = application("Zebra");
        comment_app.comment = "Xylophone for fast organizing zones".to_owned();
        let applications = vec![comment_app];
        assert_eq!(
            search_start_applications(&applications, "xyz"),
            [] as [&flamewm_api::applications::DesktopApplication; 0]
        );
        assert_eq!(search_start_applications(&applications, "zbr").len(), 1);
    }

    #[test]
    fn catalog_revision_is_unset_until_synced_and_survives_clone() {
        let mut model = StartModel::new(vec![application("Editor")]);
        assert_eq!(model.catalog_revision(), None);
        let generation = model.generation();
        model.set_catalog_revision(7);
        assert_eq!(model.catalog_revision(), Some(7));
        assert_eq!(
            model.generation(),
            generation,
            "recording a revision keeps caches valid"
        );
        assert_eq!(model.clone().catalog_revision(), Some(7));
    }

    #[test]
    fn session_confirm_slot_bumps_generation_only_on_a_change() {
        use flamewm_api::session::SessionAction;

        let mut model = StartModel::new(vec![application("Editor")]);
        assert_eq!(model.session_confirm(), None);
        let idle = model.generation();
        model.set_session_confirm(None);
        assert_eq!(
            model.generation(),
            idle,
            "clearing an empty slot is no change"
        );

        model.set_session_confirm(Some(SessionAction::Reboot));
        assert_eq!(model.session_confirm(), Some(SessionAction::Reboot));
        let asked = model.generation();
        assert_ne!(asked, idle, "asking a question reprojects the strip");
        model.set_session_confirm(Some(SessionAction::Reboot));
        assert_eq!(model.generation(), asked, "the same question is no change");

        let copy = model.clone();
        assert_eq!(copy.session_confirm(), Some(SessionAction::Reboot));
        // A clone is a new live model with its own generation, so equality holds for everything
        // but the generation.
        assert_ne!(copy.generation(), model.generation());
        assert_eq!(copy.session_confirm(), model.session_confirm());
        model.set_session_confirm(None);
        assert_ne!(copy, model, "the slot takes part in equality");
        assert_ne!(model.generation(), asked);
    }

    #[test]
    fn model_views_match_free_functions_without_requery_work() {
        let mut game = application("Zulu Game");
        game.categories = vec!["Game".to_owned()];
        game.keywords = vec!["Arcade".to_owned()];
        let mut dev = application("Alpha Editor");
        dev.generic_name = "Code Writer".to_owned();
        dev.categories = vec!["Development".to_owned()];
        let applications = vec![game, dev];
        let mut model = StartModel::new(applications.clone());

        assert_eq!(
            model
                .results_view()
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha Editor", "Zulu Game"]
        );
        assert_eq!(model.category_view(StartCategory::Games).len(), 1);
        assert_eq!(model.query_view("WRITER").len(), 1);
        assert_eq!(
            model.query_view("arcade").len(),
            search_start_applications(&applications, "arcade").len()
        );
        model.set_query("alpha");
        assert_eq!(model.results().len(), 1);
        assert_eq!(
            model.results_for_category(StartCategory::Development).len(),
            1
        );
        assert_eq!(model.results_for_category(StartCategory::Games).len(), 0);
        model.replace_applications(vec![application("Solo")]);
        assert_eq!(model.results_view().len(), 1);
    }

    #[test]
    fn presentation_table_matches_shell_projection_seam() {
        assert_eq!(presentation_key("Utility"), Some(StartBucket::Utilities));
        assert_eq!(presentation_key("Settings"), Some(StartBucket::System));
        assert_eq!(presentation_key("Office"), Some(StartBucket::Utilities));
        assert_eq!(presentation_key("Unknown"), None);
        let mut app = application("Helper");
        app.categories = vec!["Settings".to_owned()];
        assert_eq!(bucket_for_application(&app), StartBucket::System);
        let fallback = application("Plain");
        assert_eq!(bucket_for_application(&fallback), StartBucket::Utilities);
    }

    #[test]
    fn additional_categories_file_by_their_presentation_bucket() {
        // Freedesktop Additional Categories, the ones Plasma menu files also place.
        for (raw, bucket) in [
            ("IDE", StartBucket::Development),
            ("RevisionControl", StartBucket::Development),
            ("WebDevelopment", StartBucket::Development),
            ("2DGraphics", StartBucket::Graphics),
            ("VectorGraphics", StartBucket::Graphics),
            ("Photography", StartBucket::Graphics),
            ("StrategyGame", StartBucket::Games),
            ("Emulator", StartBucket::Games),
            ("WebBrowser", StartBucket::Internet),
            ("InstantMessaging", StartBucket::Internet),
            ("FileTransfer", StartBucket::Internet),
            ("AudioVideoEditing", StartBucket::Multimedia),
            ("DiscBurning", StartBucket::Multimedia),
            ("TextEditor", StartBucket::Utilities),
            ("Accessibility", StartBucket::Utilities),
            ("FileManager", StartBucket::Utilities),
            ("TerminalEmulator", StartBucket::System),
            ("PackageManager", StartBucket::System),
            ("DesktopSettings", StartBucket::System),
        ] {
            assert_eq!(presentation_key(raw), Some(bucket), "{raw}");
        }
    }

    #[test]
    fn vendor_category_tokens_file_by_the_known_word_they_wrap() {
        // The issue's unrecognized tokens: `Multimedia-Tools` / `System-Tools`
        // still name a known family, so they must not all fall to Utilities.
        assert_eq!(
            presentation_key("Multimedia-Tools"),
            Some(StartBucket::Multimedia)
        );
        assert_eq!(presentation_key("System-Tools"), Some(StartBucket::System));
        assert_eq!(
            presentation_key("X-KDE-Utilities-File"),
            Some(StartBucket::Utilities)
        );
        for (raw, bucket) in [
            ("KDE-Services", StartBucket::System),
            ("Dropbox-Tools", StartBucket::Internet),
            ("Android-Tools", StartBucket::System),
            ("SSH-Tools", StartBucket::Internet),
        ] {
            assert_eq!(presentation_key(raw), Some(bucket), "{raw}");
        }
        assert_eq!(presentation_key("Unknown-Tools"), None);
        let mut app = application("Service");
        app.categories = vec!["Multimedia-Tools".to_owned()];
        assert_eq!(bucket_for_application(&app), StartBucket::Multimedia);
    }

    #[test]
    fn standard_category_takes_precedence_over_vendor_fallback() {
        let mut app = application("Service");
        app.categories = vec!["KDE-Services".to_owned(), "Development".to_owned()];
        assert_eq!(bucket_for_application(&app), StartBucket::Development);
        app.categories = vec!["KDE-Services".to_owned()];
        assert_eq!(bucket_for_application(&app), StartBucket::System);
    }

    fn named(id: &str, name: &str, categories: &[&str]) -> DesktopApplication {
        let mut app = application(name);
        app.id = DesktopAppId::new(id);
        app.categories = categories.iter().map(|c| (*c).to_owned()).collect();
        app
    }

    #[test]
    fn favorites_accepts_only_listed_applications_in_any_category() {
        assert!(StartCategory::Favorites.accepts(StartCategory::Games, true));
        assert!(!StartCategory::Favorites.accepts(StartCategory::Games, false));
        assert!(StartCategory::All.accepts(StartCategory::Games, false));
        assert!(!StartCategory::Games.accepts(StartCategory::Office, true));
    }

    #[test]
    fn favorites_view_lists_only_starred_apps_sorted_by_name() {
        let mut model = StartModel::new(vec![
            named("b.desktop", "Calc", &["Utility"]),
            named("a.desktop", "beta", &["Game"]),
            named("c.desktop", "Alpha", &["Graphics"]),
        ]);
        model.set_favorites(vec!["a.desktop".into(), "c.desktop".into()]);
        let names: Vec<&str> = model
            .category_view(StartCategory::Favorites)
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["Alpha", "beta"]);
    }

    #[test]
    fn all_applications_sort_case_insensitively_by_name() {
        let model = StartModel::new(vec![
            named("z.desktop", "zeta", &[]),
            named("m.desktop", "Mail", &[]),
            named("a.desktop", "alpha", &[]),
        ]);
        let names: Vec<&str> = model
            .results_view()
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["alpha", "Mail", "zeta"]);
    }

    #[test]
    fn search_respects_favorites_and_category_filters() {
        let mut model = StartModel::new(vec![
            named("calc.desktop", "Calculator", &["Utility"]),
            named("gimp.desktop", "GIMP", &["Graphics"]),
        ]);
        model.set_favorites(vec!["gimp.desktop".into()]);
        assert_eq!(model.filter_view(StartCategory::Favorites, "calc").len(), 0);
        assert_eq!(model.filter_view(StartCategory::Favorites, "gim").len(), 1);
        assert_eq!(model.filter_view(StartCategory::All, "calc").len(), 1);
        assert_eq!(model.filter_view(StartCategory::Graphics, "gim").len(), 1);
    }

    #[test]
    fn set_favorites_drops_unknown_and_repeated_ids_and_keeps_order() {
        let mut model = StartModel::new(vec![
            named("calc.desktop", "Calculator", &[]),
            named("gimp.desktop", "GIMP", &[]),
        ]);
        model.set_favorites(vec![
            "ghost.desktop".into(),
            "gimp.desktop".into(),
            "calc.desktop".into(),
            "gimp.desktop".into(),
        ]);
        assert_eq!(model.favorites(), ["gimp.desktop", "calc.desktop"]);
        model.set_favorites(vec!["ghost.desktop".into()]);
        assert_eq!(model.favorites().len(), 0);
        assert_eq!(model.category_view(StartCategory::Favorites).len(), 0);
    }

    #[test]
    fn rescan_drops_favorites_of_removed_applications() {
        let mut model = StartModel::new(vec![
            named("calc.desktop", "Calculator", &[]),
            named("gimp.desktop", "GIMP", &[]),
        ]);
        model.set_favorites(vec!["gimp.desktop".into(), "calc.desktop".into()]);
        model.replace_applications(vec![named("calc.desktop", "Calculator", &[])]);
        assert_eq!(model.favorites(), ["calc.desktop"]);
        model.replace_applications(vec![named("gimp.desktop", "GIMP", &[])]);
        assert_eq!(model.favorites().len(), 0);
        assert_eq!(model.category_view(StartCategory::Favorites).len(), 0);
    }

    #[test]
    fn cached_favorite_flags_follow_set_favorites_and_application_replacement() {
        let mut model = StartModel::new(vec![
            named("calc.desktop", "Calculator", &["Utility"]),
            named("gimp.desktop", "GIMP", &["Graphics"]),
        ]);
        model.set_favorites(vec!["gimp.desktop".into()]);
        // Reordered replacement: the flags must follow the ids, not the old indices.
        model.replace_applications(vec![
            named("gimp.desktop", "GIMP", &["Graphics"]),
            named("calc.desktop", "Calculator", &["Utility"]),
        ]);
        let names: Vec<&str> = model
            .category_view(StartCategory::Favorites)
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["GIMP"]);
        model.set_favorites(Vec::new());
        assert_eq!(model.category_view(StartCategory::Favorites).len(), 0);
    }

    #[test]
    fn cached_bucket_matches_bucket_for_application() {
        let model = StartModel::new(vec![
            named("calc.desktop", "Calculator", &["Utility"]),
            named("gimp.desktop", "GIMP", &["Graphics"]),
            named("odd.desktop", "Odd", &["Unknown"]),
        ]);
        for (index, application) in model.applications().iter().enumerate() {
            assert_eq!(model.bucket_at(index), bucket_for_application(application));
        }
    }

    #[test]
    fn favorites_round_trip_through_the_setting_text() {
        let ids: Vec<String> = vec!["gimp.desktop".into(), "org.calc.desktop".into()];
        let text = encode_favorites(&ids);
        assert_eq!(text, "gimp.desktop;org.calc.desktop");
        assert_eq!(decode_favorites(&text), ids);
        assert_eq!(decode_favorites(" a.desktop ;; a.desktop;"), ["a.desktop"]);
        assert_eq!(
            encode_favorites(&["x;y".into(), String::new(), "ok".into()]),
            "ok"
        );
        assert_eq!(decode_favorites(""), Vec::<String>::new());
    }

    #[test]
    fn start_view_defaults_to_categories() {
        let model = StartModel::new(Vec::new());
        assert_eq!(model.view, StartView::Categories);
        assert!(!model.show_all_by_default);
    }

    #[test]
    fn start_menu_height_is_rows_times_row_height_until_the_cap() {
        assert_eq!(start_menu_height(0, 36, 1000), 0);
        assert_eq!(start_menu_height(3, 36, 1000), 108);
        assert_eq!(
            start_menu_height(30, 36, 288),
            288,
            "capped to the work area"
        );
        assert_eq!(start_menu_height(usize::MAX, 36, 288), 288);
    }

    #[test]
    fn reused_search_buffers_match_one_shot_filter_view() {
        let mut game = application("Zulu Game");
        game.categories = vec!["Game".to_owned()];
        game.keywords = vec!["Arcade".to_owned()];
        game.comment = "Arcade cabinet".to_owned();
        let mut dev = application("Alpha Editor");
        dev.generic_name = "Code Writer".to_owned();
        dev.categories = vec!["Development".to_owned()];
        let model = StartModel::new(vec![game, dev]);

        let mut buffers = StartSearchBuffers::default();
        for query in [
            "", "  ", "a", "AL", "alpha", "writer", "ARCADE", "game", "zzz",
        ] {
            model.filter_view_into(StartCategory::All, query, &mut buffers);
            let reused: Vec<&str> = buffers
                .results()
                .iter()
                .map(|app| app.name.as_str())
                .collect();
            let one_shot: Vec<&str> = model
                .filter_view(StartCategory::All, query)
                .iter()
                .map(|app| app.name.as_str())
                .collect();
            assert_eq!(reused, one_shot, "query {query:?}");
        }
    }

    #[test]
    fn reused_search_buffers_do_not_reallocate_per_keystroke() {
        let applications: Vec<DesktopApplication> = (0..16)
            .map(|index| application(&format!("App {index}")))
            .collect();
        let model = StartModel::new(applications);
        let mut buffers = StartSearchBuffers::default();

        // Warm up the longest needle and the widest result list first.
        model.filter_view_into(StartCategory::All, "APP 1", &mut buffers);
        model.filter_view_into(StartCategory::All, "", &mut buffers);
        let needle_capacity = buffers.needle_capacity();
        let result_capacity = buffers.result_capacity();
        assert!(needle_capacity >= 5);
        assert!(result_capacity >= 16);

        // Every later keystroke keeps both capacities: zero fresh allocations.
        for query in ["", "A", "AP", "APP", "APP 1", "app", "zzz"] {
            model.filter_view_into(StartCategory::All, query, &mut buffers);
            assert_eq!(
                buffers.needle_capacity(),
                needle_capacity,
                "query {query:?}"
            );
            assert_eq!(
                buffers.result_capacity(),
                result_capacity,
                "query {query:?}"
            );
            assert_eq!(
                buffers.results().len(),
                model.filter_view(StartCategory::All, query).len()
            );
        }
    }

    fn start_names(applications: &[DesktopApplication], query: &str) -> Vec<String> {
        search_start_applications(applications, query)
            .iter()
            .map(|app| app.name.clone())
            .collect()
    }

    #[test]
    fn multi_word_query_requires_every_word_in_any_order() {
        let applications = vec![
            application("Visual Studio Code"),
            application("Visual Studio"),
        ];
        assert_eq!(
            start_names(&applications, "visual code"),
            ["Visual Studio Code"]
        );
        assert_eq!(
            start_names(&applications, "code  VISUAL"),
            ["Visual Studio Code"]
        );
        assert_eq!(
            start_names(&applications, "visual zzz"),
            [] as [std::string::String; 0]
        );
        assert_eq!(
            start_names(&applications, "visual"),
            ["Visual Studio", "Visual Studio Code"]
        );
    }

    #[test]
    fn multi_word_query_may_split_words_across_fields() {
        let mut kate = application("Kate");
        kate.generic_name = "Text Editor".to_owned();
        let mut writer = application("Writer");
        writer.comment = "Edit documents".to_owned();
        let applications = vec![kate, writer];
        assert_eq!(start_names(&applications, "kate text"), ["Kate"]);
        assert_eq!(start_names(&applications, "writer documents"), ["Writer"]);
        assert_eq!(
            start_names(&applications, "kate documents"),
            [] as [std::string::String; 0]
        );
    }

    #[test]
    fn exact_phrase_outranks_scattered_word_matches() {
        let applications = vec![
            application("Visual Studio Code"),
            application("Visual Code"),
        ];
        assert_eq!(
            start_names(&applications, "visual code"),
            ["Visual Code", "Visual Studio Code"]
        );
    }

    #[test]
    fn diacritics_fold_in_both_needle_and_names() {
        let applications = vec![application("Café Latte"), application("Émile")];
        assert_eq!(start_names(&applications, "cafe"), ["Café Latte"]);
        assert_eq!(start_names(&applications, "CAFÉ latte"), ["Café Latte"]);
        assert_eq!(start_names(&applications, "émile"), ["Émile"]);
        assert_eq!(start_names(&applications, "emile"), ["Émile"]);
        // Decomposed input (`e` + combining acute) folds like the precomposed letter.
        assert_eq!(start_names(&applications, "e\u{301}mile"), ["Émile"]);
    }

    #[test]
    fn accented_names_sort_by_their_base_letter() {
        let model = StartModel::new(vec![
            named("z.desktop", "Zulu", &[]),
            named("e.desktop", "Émile", &[]),
            named("c.desktop", "Éclair", &[]),
            named("a.desktop", "Alpha", &[]),
        ]);
        let names: Vec<&str> = model
            .results_view()
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["Alpha", "Éclair", "Émile", "Zulu"]);
    }

    #[test]
    fn multi_word_narrowing_matches_one_shot_search() {
        let model = StartModel::new(vec![
            named("code.desktop", "Visual Studio Code", &[]),
            named("vs.desktop", "Visual Studio", &[]),
            named("cafe.desktop", "Café Latte", &[]),
        ]);
        let mut buffers = StartSearchBuffers::default();
        for query in [
            "v",
            "visual",
            "visual c",
            "visual code",
            "visual co d",
            "visual zzz",
            "visual",
            "cafe",
            "cafe la",
            "cafe late",
        ] {
            model.filter_view_into(StartCategory::All, query, &mut buffers);
            let reused: Vec<&str> = buffers
                .results()
                .iter()
                .map(|app| app.name.as_str())
                .collect();
            let one_shot: Vec<&str> = model
                .filter_view(StartCategory::All, query)
                .iter()
                .map(|app| app.name.as_str())
                .collect();
            assert_eq!(reused, one_shot, "query {query:?}");
        }
    }
}

#[cfg(test)]
mod bench_start_menu;
