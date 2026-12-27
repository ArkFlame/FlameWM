//! Proportional titlebar font. IBM Plex Sans is preferred (matching the X11 Xft chrome), with
//! common installed sans fonts as fallbacks. The font file is located and parsed once, glyph
//! coverage bitmaps are cached per (char, pixel size), and nothing here touches X11.
//!
//! The search (`fc-match`, directory walks, the file read and parse) runs on a worker thread, so
//! the frame loop never waits on the disk. Until the worker commits, [`with_glyphs`] returns `None`
//! and the titlebar paints its built-in glyphs; [`take_ready`] tells the loop when to repaint.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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
    Missing,
    Loaded(TitleFont),
}

static FONT: Mutex<FontSlot> = Mutex::new(FontSlot::Unloaded);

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
    if let Ok(mut wake) = WAKE.lock() {
        *wake = Some(ping);
    }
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
    let Ok(mut current) = PREFERRED.lock() else {
        return false;
    };
    if !replace_family(&mut current, normalise_family(family)) {
        return false;
    }
    drop(current);
    if let Ok(mut slot) = FONT.lock() {
        GENERATION.fetch_add(1, Ordering::AcqRel);
        *slot = FontSlot::Unloaded;
    }
    true
}

/// Starts the titlebar font search now, on a worker, so the first titlebar frame does not pay for it.
/// Safe to call repeatedly: a font that is loading, loaded or missing is left alone.
pub fn warm() {
    let Ok(mut guard) = FONT.lock() else {
        return;
    };
    if matches!(*guard, FontSlot::Unloaded) {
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
            let Ok(mut current) = FONT.lock() else {
                return;
            };
            // A family change while searching already reset the slot: its own search answers now.
            if GENERATION.load(Ordering::Acquire) == generation {
                *current = slot_from_load(loaded);
                READY.store(true, Ordering::Release);
                if let Ok(wake) = WAKE.lock()
                    && let Some(ping) = wake.as_ref()
                {
                    ping.ping();
                }
            }
        });
    if let Err(error) = spawned {
        *slot = FontSlot::Missing;
        flamewm_api::diag_eprintln!("flamewm-wayland: titlebar font search not started: {error}");
    }
}

/// Whether a font search committed since the last call. The loop repaints the titlebars on `true`.
pub fn take_ready() -> bool {
    READY.swap(false, Ordering::AcqRel)
}

fn slot_from_load(loaded: Result<TitleFont, String>) -> FontSlot {
    match loaded {
        Ok(font) => FontSlot::Loaded(font),
        Err(cause) => {
            static NO_FONT_LOG: std::sync::Once = std::sync::Once::new();
            NO_FONT_LOG
                .call_once(|| flamewm_api::diag_eprintln!("{}", missing_font_notice(&cause)));
            FontSlot::Missing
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

fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(Path::new(&home).join(".local/share/fonts"));
    }
    if let Some(dirs) = std::env::var_os("XDG_DATA_DIRS") {
        roots.extend(std::env::split_paths(&dirs).map(|dir| dir.join("fonts")));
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
    let preferred = PREFERRED.lock().ok().and_then(|guard| guard.clone());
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
    let mut guard = FONT.lock().ok()?;
    if matches!(*guard, FontSlot::Unloaded) {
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
    use super::{missing_font_notice, normalise_family, replace_family};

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
}
