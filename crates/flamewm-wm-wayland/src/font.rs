//! Proportional titlebar font. IBM Plex Sans is preferred (matching the X11 Xft chrome), with
//! common installed sans fonts as fallbacks. The font file is located and parsed once, glyph
//! coverage bitmaps are cached per (char, pixel size), and nothing here touches X11.
//!
//! The search (`fc-match`, directory walks, the file read and parse) runs on a worker thread, so
//! the frame loop never waits on the disk. Until the worker commits, [`with_glyphs`] returns `None`
//! and the titlebar paints its built-in glyphs; [`take_ready`] tells the loop when to repaint.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fontdue::{Font, FontSettings};
use smithay::reexports::calloop::ping::Ping;

const CANDIDATES: [&str; 5] = [
    "IBMPlexSans-Regular.ttf",
    "NotoSans-Regular.ttf",
    "DejaVuSans.ttf",
    "LiberationSans-Regular.ttf",
    "Cantarell-Regular.otf",
];
/// Caps the glyph cache so a hostile stream of distinct titles cannot grow memory without bound.
const CACHE_LIMIT: usize = 1024;

pub struct Glyph {
    pub advance: i32,
    pub left: i32,
    /// Pixels above the baseline (bitmap top edge).
    pub top: i32,
    pub width: usize,
    pub coverage: Vec<u8>,
}

struct TitleFont {
    font: Font,
    cache: HashMap<(char, u32), std::sync::Arc<Glyph>>,
}

/// Lazily loaded title font: not yet searched, being searched on a worker, searched and absent, or loaded.
enum FontSlot {
    Unloaded,
    Loading,
    /// Searched and absent. The next search runs once `retry_at` has passed, so a font installed while
    /// the session runs is picked up without a family change.
    Missing {
        retry_at: Instant,
    },
    Loaded(TitleFont),
}

/// How long an absent title font stands before the next titlebar paint searches again.
const MISSING_RETRY: Duration = Duration::from_secs(10);

/// Whether the slot must start a search at `now`: never searched, or absent with its retry due.
fn search_due(slot: &FontSlot, now: Instant) -> bool {
    match slot {
        FontSlot::Unloaded => true,
        FontSlot::Missing { retry_at } => now >= *retry_at,
        FontSlot::Loading | FontSlot::Loaded(_) => false,
    }
}

static FONT: Mutex<FontSlot> = Mutex::new(FontSlot::Unloaded);

/// Locks one of this module's statics. A poisoned lock still holds consistent data here (every
/// writer replaces whole values), so the guard is recovered rather than dropping titlebar text.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bumped under `FONT` by every family change, so a worker still searching the old family drops its
/// answer instead of committing it.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Set when a worker commits its answer. The loop reads it with [`take_ready`] and repaints.
static READY: AtomicBool = AtomicBool::new(false);

/// Wakes the loop when a worker commits, so an idle compositor repaints the titlebars at once.
/// Installed by [`set_wake`] before [`warm`]; empty in tests.
static WAKE: Mutex<Option<Ping>> = Mutex::new(None);

/// Installs the ping the search worker raises after it commits. The loop side reads the answer with
/// [`take_ready`] when its ping source fires.
pub fn set_wake(ping: Ping) {
    *locked(&WAKE) = Some(ping);
}

/// The family the user chose (`fontFamily`), `None` for the built-in candidate order.
static PREFERRED: Mutex<Option<String>> = Mutex::new(None);

/// Trims a `fontFamily` value; blank means "no preference", so the candidate order applies.
fn normalise_family(family: Option<&str>) -> Option<String> {
    family
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .map(str::to_owned)
}

/// Stores `wanted` in `current`. Returns true only when the value actually changed.
fn replace_family(current: &mut Option<String>, wanted: Option<String>) -> bool {
    if *current == wanted {
        return false;
    }
    *current = wanted;
    true
}

/// Applies the chosen titlebar family. A changed family drops the loaded font, so the next
/// [`warm`] or glyph lookup resolves it once; an unchanged family does nothing, so calling this on
/// every settings sync never spawns `fc-match`. Returns true when the family changed.
pub fn set_family(family: Option<&str>) -> bool {
    if !replace_family(&mut locked(&PREFERRED), normalise_family(family)) {
        return false;
    }
    let mut slot = locked(&FONT);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    *slot = FontSlot::Unloaded;
    true
}

/// Title text settings from the Fonts page. The titlebar reads them on every paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleStyle {
    /// `fontSizeOffset`, added to the built-in title size in logical pixels (clamped to -2..=4).
    pub size_offset: i8,
    /// `fontBold`. The loaded face is one file with no bold variant, so this widens each stroke by one pixel.
    pub bold: bool,
    /// `textShadow`: one dark copy offset by a device pixel, under the title.
    pub shadow: bool,
    /// `textScalePercent` (100..=200). 100 keeps the built-in size.
    pub scale_percent: u16,
}

impl TitleStyle {
    /// The product defaults, so a compositor that has not synced settings yet paints the same title.
    pub const DEFAULT: Self = Self {
        size_offset: 0,
        bold: false,
        shadow: true,
        scale_percent: 100,
    };

    /// Multiplier from `textScalePercent`.
    #[must_use]
    pub fn text_scale(self) -> f32 {
        f32::from(self.scale_percent) / 100.0
    }
}

impl Default for TitleStyle {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The title style the next paint uses. Written by the settings sync and read on the frame path.
static TITLE_STYLE: Mutex<TitleStyle> = Mutex::new(TitleStyle::DEFAULT);

/// Stores `wanted` in `current`. Returns true only when the style actually changed.
fn replace_title_style(current: &mut TitleStyle, wanted: TitleStyle) -> bool {
    if *current == wanted {
        return false;
    }
    *current = wanted;
    true
}

/// Applies the title style. Returns true when it changed, so the caller drops the cached bars once per
/// real change and not on every settings sync.
pub fn set_title_style(style: TitleStyle) -> bool {
    replace_title_style(&mut locked(&TITLE_STYLE), style)
}

/// The current title style.
#[must_use]
pub fn title_style() -> TitleStyle {
    *locked(&TITLE_STYLE)
}

/// Starts the titlebar font search now, on a worker, so the first titlebar frame does not pay for it.
/// Safe to call repeatedly: a font that is loading or loaded is left alone, and an absent one is searched
/// again only once its retry is due.
pub fn warm() {
    let mut guard = locked(&FONT);
    if search_due(&guard, Instant::now()) {
        start_load(&mut guard);
    }
}

/// Moves the slot to `Loading` and runs the search on a worker. The caller holds `FONT`, so the
/// generation recorded here is the family this search answers for.
fn start_load(slot: &mut FontSlot) {
    let generation = GENERATION.load(Ordering::Acquire);
    *slot = FontSlot::Loading;
    let spawned = std::thread::Builder::new()
        .name("titlebar-font".to_owned())
        .spawn(move || {
            flamewm_integrations_linux::background::lower_current_thread();
            let loaded = load();
            let mut current = locked(&FONT);
            // A family change while searching already reset the slot: its own search answers now.
            if GENERATION.load(Ordering::Acquire) == generation {
                *current = slot_from_load(loaded);
                drop(current);
                READY.store(true, Ordering::Release);
                if let Some(ping) = locked(&WAKE).as_ref() {
                    ping.ping();
                }
            }
        });
    if let Err(error) = spawned {
        *slot = FontSlot::Missing {
            retry_at: Instant::now() + MISSING_RETRY,
        };
        flamewm_api::diag_eprintln!("flamewm-wayland: titlebar font search not started: {error}");
    }
}

/// Whether a font search committed since the last call. The loop repaints the titlebars on `true`.
pub fn take_ready() -> bool {
    READY.swap(false, Ordering::AcqRel)
}

/// Test-only: the title font state a test renders with.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum TestFont {
    /// No titlebar font: bars paint the bitmap fallback and no search starts for an hour, so the
    /// result does not depend on the machine's installed fonts.
    Absent,
    /// The first system font from the candidate list below, loaded as a committed search would.
    Installed,
}

/// Test-only: the one lock every test that renders titlebar text, or reads the font statics, holds.
/// It is the same mutex as the glass statics, so no test can take two of them in either order.
///
/// The guard pins the whole font state before returning: the family and title style go back to the
/// product defaults and the slot becomes `font`. A search worker started by an earlier test cannot
/// commit after this, because the generation is bumped. Without the pin, the first glyph lookup of a
/// test starts a real search whose commit lands mid-test and changes the bars it is comparing.
#[cfg(test)]
pub(crate) fn lock_for_test(font: TestFont) -> MutexGuard<'static, ()> {
    let guard = locked(&crate::render::GLASS_STATICS);
    *locked(&PREFERRED) = None;
    *locked(&TITLE_STYLE) = TitleStyle::DEFAULT;
    match font {
        TestFont::Absent => {
            let mut slot = locked(&FONT);
            GENERATION.fetch_add(1, Ordering::AcqRel);
            *slot = FontSlot::Missing {
                retry_at: Instant::now() + Duration::from_secs(3600),
            };
        }
        TestFont::Installed => install_test_font(),
    }
    guard
}

/// Test-only: loads the first candidate font that exists on this machine as the title font. Call it
/// only while holding the guard from [`lock_for_test`].
#[cfg(test)]
pub(crate) fn install_test_font() {
    const CANDIDATES: [&str; 2] = [
        "/usr/share/fonts/truetype/ibm-plex/IBMPlexSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ];
    let path = CANDIDATES
        .iter()
        .map(Path::new)
        .find(|path| path.exists())
        .expect("a titlebar test font is installed under /usr/share/fonts");
    let font = parse_file(path).expect("the test font parses");
    let mut slot = locked(&FONT);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    *slot = FontSlot::Loaded(TitleFont {
        font,
        cache: HashMap::new(),
    });
}

fn slot_from_load(loaded: Result<TitleFont, String>) -> FontSlot {
    match loaded {
        Ok(font) => FontSlot::Loaded(font),
        Err(cause) => {
            static NO_FONT_LOG: std::sync::Once = std::sync::Once::new();
            NO_FONT_LOG
                .call_once(|| flamewm_api::diag_eprintln!("{}", missing_font_notice(&cause)));
            FontSlot::Missing {
                retry_at: Instant::now() + MISSING_RETRY,
            }
        }
    }
}

/// Parses one font file, reporting the read or parse failure as text.
fn parse_file(path: &Path) -> Result<Font, String> {
    std::fs::read(path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| {
            Font::from_bytes(bytes, FontSettings::default())
                .map_err(std::string::ToString::to_string)
        })
}

/// Font directories in search order. Greeter mode gets the system directories only: the home and
/// session data directories belong to a signed-in user, and the login screen must not read them.
fn search_roots() -> Vec<PathBuf> {
    if crate::greeter::is_active() {
        return font_roots(None, None);
    }
    font_roots(
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_DATA_DIRS").as_deref(),
    )
}

/// The search order for the given `HOME` and `XDG_DATA_DIRS` values, then the system directories.
fn font_roots(home: Option<&OsStr>, xdg_data_dirs: Option<&OsStr>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = home {
        roots.push(Path::new(home).join(".local/share/fonts"));
    }
    if let Some(dirs) = xdg_data_dirs {
        roots.extend(std::env::split_paths(dirs).map(|dir| dir.join("fonts")));
    }
    roots.push(PathBuf::from("/usr/share/fonts"));
    roots.push(PathBuf::from("/usr/local/share/fonts"));
    roots
}

fn find(root: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else if path.file_name().is_some_and(|file| file == name) {
            return Some(path);
        }
    }
    if depth == 0 {
        return None;
    }
    dirs.into_iter().find_map(|dir| find(&dir, name, depth - 1))
}

/// One line for the single report of a titlebar font that could not be loaded.
fn missing_font_notice(cause: &str) -> String {
    format!(
        "flamewm-wayland: titlebar font unavailable ({cause}); skipping titlebar text; blast_radius=works:titlebar-decoration|degraded:titlebar-text"
    )
}

fn load() -> Result<TitleFont, String> {
    let preferred = locked(&PREFERRED).clone();
    if let Some(family) = preferred.as_deref() {
        // Same fontconfig resolution the software glyph path uses: `fc-match` with escaped family
        // names, accepted only when fontconfig really has that family (never a substitute).
        let resolved = flamewm_render_core::glyphs::preferred_font_file(family)
            .and_then(|path| parse_file(&path).ok());
        match resolved {
            Some(font) => {
                return Ok(TitleFont {
                    font,
                    cache: HashMap::new(),
                });
            }
            None => flamewm_api::diag_eprintln!(
                "{}",
                flamewm_render_core::glyphs::family_fallback_notice(family)
            ),
        }
    }
    let roots = search_roots();
    let mut unusable: Option<String> = None;
    for name in CANDIDATES {
        for root in &roots {
            let Some(path) = find(root, name, 4) else {
                continue;
            };
            let parsed = parse_file(&path);
            match parsed {
                Ok(font) => {
                    return Ok(TitleFont {
                        font,
                        cache: HashMap::new(),
                    });
                }
                Err(cause) => {
                    unusable.get_or_insert_with(|| format!("{}: {cause}", path.display()));
                }
            }
        }
    }
    Err(unusable.map_or_else(
        || "no candidate font found".to_owned(),
        |cause| format!("unreadable font {cause}"),
    ))
}

/// Runs `f` with a glyph lookup, or returns `None` when no usable font is installed so the
/// caller can fall back to its built-in glyphs.
pub fn with_glyphs<R>(
    px: f32,
    f: impl FnOnce(&mut dyn FnMut(char) -> std::sync::Arc<Glyph>) -> R,
) -> Option<R> {
    let mut guard = locked(&FONT);
    if search_due(&guard, Instant::now()) {
        start_load(&mut guard);
    }
    let FontSlot::Loaded(font) = &mut *guard else {
        return None;
    };
    let key_px = (px * 4.0).round() as u32;
    let mut lookup = |c: char| {
        if let Some(hit) = font.cache.get(&(c, key_px)) {
            return hit.clone();
        }
        if font.cache.len() >= CACHE_LIMIT {
            font.cache.clear();
        }
        let (metrics, coverage) = font.font.rasterize(c, px);
        let glyph = std::sync::Arc::new(Glyph {
            advance: metrics.advance_width.round() as i32,
            left: metrics.xmin,
            top: metrics.height as i32 + metrics.ymin,
            width: metrics.width,
            coverage,
        });
        font.cache.insert((c, key_px), glyph.clone());
        glyph
    };
    Some(f(&mut lookup))
}

#[cfg(test)]
mod tests {
    use super::{
        TitleStyle, font_roots, missing_font_notice, normalise_family, replace_family,
        replace_title_style,
    };
    use std::ffi::OsStr;
    use std::path::PathBuf;

    #[test]
    fn greeter_font_roots_are_the_system_directories_only() {
        assert_eq!(
            font_roots(None, None),
            vec![
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
            ]
        );
    }

    #[test]
    fn user_font_roots_precede_the_system_directories() {
        let roots = font_roots(Some(OsStr::new("/home/u")), Some(OsStr::new("/opt/share")));
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/home/u/.local/share/fonts"),
                PathBuf::from("/opt/share/fonts"),
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
            ]
        );
    }

    #[test]
    fn font_notice_names_cause_and_blast_radius() {
        let notice = missing_font_notice("unreadable font /x/a.ttf: bad table");
        assert!(notice.contains("unreadable font /x/a.ttf: bad table"));
        assert!(notice.contains("blast_radius=works:titlebar-decoration|degraded:titlebar-text"));
    }

    #[test]
    fn blank_or_absent_family_means_no_preference() {
        assert_eq!(normalise_family(None), None);
        assert_eq!(normalise_family(Some("")), None);
        assert_eq!(normalise_family(Some("   ")), None);
    }

    #[test]
    fn family_is_trimmed_and_kept_verbatim_otherwise() {
        assert_eq!(
            normalise_family(Some("  IBM Plex Sans ")),
            Some("IBM Plex Sans".to_owned())
        );
        // Fontconfig escaping happens in render-core; the stored name must stay the user's text.
        assert_eq!(
            normalise_family(Some("Foo-Bar")),
            Some("Foo-Bar".to_owned())
        );
    }

    #[test]
    fn replace_reports_change_only_when_value_differs() {
        let mut current = None;
        assert!(!replace_family(&mut current, None));
        assert!(replace_family(&mut current, Some("Noto Sans".to_owned())));
        assert!(!replace_family(&mut current, Some("Noto Sans".to_owned())));
        assert!(replace_family(&mut current, None));
        assert_eq!(current, None);
    }

    #[test]
    fn title_style_replace_reports_change_only_when_style_differs() {
        let mut current = TitleStyle::DEFAULT;
        assert!(!replace_title_style(&mut current, TitleStyle::DEFAULT));
        let bold = TitleStyle {
            bold: true,
            ..TitleStyle::DEFAULT
        };
        assert!(replace_title_style(&mut current, bold));
        assert!(!replace_title_style(&mut current, bold));
        assert_eq!(current, bold);
    }

    #[test]
    fn an_absent_font_is_searched_again_only_after_its_retry_is_due() {
        use super::{FontSlot, MISSING_RETRY, search_due};
        use std::time::Instant;
        let now = Instant::now();
        assert!(search_due(&FontSlot::Unloaded, now));
        assert!(!search_due(&FontSlot::Loading, now));
        let waiting = FontSlot::Missing {
            retry_at: now + MISSING_RETRY,
        };
        assert!(!search_due(&waiting, now));
        let due = FontSlot::Missing { retry_at: now };
        assert!(search_due(&due, now));
    }

    #[test]
    fn text_scale_is_the_percent_over_one_hundred() {
        let at = |percent| TitleStyle {
            scale_percent: percent,
            ..TitleStyle::DEFAULT
        };
        assert!((at(100).text_scale() - 1.0).abs() < f32::EPSILON);
        assert!((at(125).text_scale() - 1.25).abs() < f32::EPSILON);
        assert!((at(200).text_scale() - 2.0).abs() < f32::EPSILON);
    }
}
