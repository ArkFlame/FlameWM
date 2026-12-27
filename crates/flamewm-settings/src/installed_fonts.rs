//! Installed font families for the Fonts page.
//!
//! The list comes from `fc-list -f '%{file}\t%{family}'` (fontconfig sees `/usr/share/fonts`, `/usr/local/share/fonts`,
//! `~/.local/share/fonts` under `XDG_DATA_HOME`, `~/.fonts` and every directory the fontconfig configuration adds).
//! Each face keeps its file path, so the picker can group families as System, `~/.fonts` and
//! `~/.local/share/fonts`. When `fc-list` is missing, fails or times out, the font directories are scanned by file
//! name instead. The built-in defaults and the current value are always part of the picker list, so the page never
//! shows an empty picker and never loses the family that is in use.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use crate::file_chooser::publish_background_completion;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Families offered even on a machine with no fontconfig.
pub(crate) const DEFAULT_FAMILIES: [&str; 3] = ["Liberation Sans", "Noto Sans", "DejaVu Sans"];
/// The family used when the chosen one is not installed: the first built-in default.
pub(crate) const DEFAULT_FAMILY: &str = DEFAULT_FAMILIES[0];
/// Picker rows per page, group headings included.
pub(crate) const FONT_ROW_SLOTS: usize = 8;

const FC_LIST_LIMIT: Duration = Duration::from_secs(3);
const FONT_EXTENSIONS: [&str; 5] = ["ttf", "otf", "ttc", "otc", "pfb"];
const MAX_SCAN_DEPTH: usize = 8;
const MAX_SCAN_FILES: usize = 20_000;
/// Ceiling for `fc-list` stdout: far above any real face list, so a runaway
/// or compromised child cannot grow the reader without bound within the
/// deadline. Over the ceiling the folder-scan fallback (already capped at
/// [`MAX_SCAN_FILES`]) takes over.
const MAX_FC_LIST_BYTES: u64 = 8 * 1024 * 1024;
/// Ceiling for faces kept from `fc-list` output, aligned with
/// [`MAX_SCAN_FILES`] for the folder-scan fallback. The byte ceiling alone
/// still admits millions of minimal `file<TAB>family` lines within 8 MiB,
/// each costing a `group_for_path` canonicalization, so the parsed count is
/// bounded independently of the caller-supplied text length.
const MAX_FC_LIST_FACES: usize = MAX_SCAN_FILES;
/// Ceiling for one family name; real family names are far shorter. A single
/// 8 MiB line must not become an 8 MiB picker entry duplicated by dedupe.
const MAX_FAMILY_BYTES: usize = 1024;

/// Where a family is listed in the picker. The order here is the order of the groups on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FontGroup {
    System,
    DotFonts,
    LocalShare,
}

impl FontGroup {
    pub(crate) const ALL: [FontGroup; 3] = [
        FontGroup::System,
        FontGroup::DotFonts,
        FontGroup::LocalShare,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            FontGroup::System => "System",
            FontGroup::DotFonts => "~/.fonts",
            FontGroup::LocalShare => "~/.local/share/fonts",
        }
    }
}

/// One installed family and the group of the first face found for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstalledFont {
    pub(crate) family: String,
    pub(crate) group: FontGroup,
}

/// How the list was obtained, shown on the page so a file-name scan is never mistaken for fontconfig.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanSource {
    Fontconfig,
    Directories,
    /// No worker delivered a scan (thread could not start, or it died). Shown as-is; never retried on the UI thread.
    Unavailable,
}

/// One picker scan: what is really installed, and the list the picker shows (installed plus defaults and current).
#[derive(Clone, Debug)]
pub(crate) struct FontScan {
    pub(crate) installed: Vec<InstalledFont>,
    pub(crate) picker: Vec<InstalledFont>,
    pub(crate) source: ScanSource,
}

/// The family the page reports as active, and whether the chosen one had to be replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActiveFamily {
    Installed(String),
    /// `wanted` is blank or not installed; the default interface font is used instead.
    Fallback {
        wanted: String,
    },
}

/// One row of the picker: a group heading or a family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PickerRow {
    Heading { group: FontGroup, count: usize },
    Family(String),
}

/// System-wide font directories, seeded first in `font_directories`.
const SYSTEM_FONT_DIRECTORIES: [&str; 2] = ["/usr/share/fonts", "/usr/local/share/fonts"];

/// Canonical spellings of the system seeds, computed once: the seed
/// directories are constants, so their canonical forms never change.
fn canonical_system_font_directories() -> &'static [PathBuf; 2] {
    static SEEDS: std::sync::OnceLock<[PathBuf; 2]> = std::sync::OnceLock::new();
    SEEDS.get_or_init(|| {
        [
            canonical_any(Path::new(SYSTEM_FONT_DIRECTORIES[0])),
            canonical_any(Path::new(SYSTEM_FONT_DIRECTORIES[1])),
        ]
    })
}

/// Canonical spellings of the user roots for one `(home, xdg_data_home)` pair.
///
/// `group_for_path` runs per font file (the folder scan is capped by entry
/// count, `fc-list` by face count), and most files are system faces that miss
/// both lexical user roots. Without this cache every such file re-canonicalized
/// the same two roots — two extra `canonicalize` walks per file on top of its
/// own path canonicalization. The roots are fixed for one enumeration (the
/// seeds above are cached the same way), so they are resolved once per pair;
/// a different pair recomputes. Only the per-file path still canonicalizes,
/// which the alias check needs for that file's own spelling.
#[derive(Clone)]
struct CanonicalRoots {
    dot_fonts: Option<PathBuf>,
    local: Option<PathBuf>,
    canonical_dot_fonts: Option<PathBuf>,
    canonical_local: Option<PathBuf>,
    local_is_seed: bool,
}

fn canonical_roots(dot_fonts: Option<PathBuf>, local: Option<PathBuf>) -> CanonicalRoots {
    use std::sync::{Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<Option<CanonicalRoots>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut cached = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(roots) = cached.as_ref()
        && roots.dot_fonts == dot_fonts
        && roots.local == local
    {
        return roots.clone();
    }
    let canonical_local = local.as_deref().map(canonical_any);
    let roots = CanonicalRoots {
        local_is_seed: canonical_local
            .as_ref()
            .is_some_and(|canonical| canonical_system_font_directories().contains(canonical)),
        canonical_dot_fonts: dot_fonts.as_deref().map(canonical_any),
        canonical_local,
        dot_fonts,
        local,
    };
    *cached = Some(roots.clone());
    roots
}

/// Group of a font file: `~/.fonts`, `~/.local/share/fonts` (or `XDG_DATA_HOME/fonts`), otherwise System.
/// A user root that aliases a system seed (e.g. `XDG_DATA_HOME=/usr/share`) is dropped by the canonical
/// dedup in `font_directories` in favour of the seed, so its files stay System rather than `LocalShare`.
/// The lexical seed check alone missed aliases spelled through a symlink or `..`: the local root then
/// grouped system faces as `LocalShare`, and an `fc-list` path spelled canonically missed a local root
/// spelled through a symlinked prefix. Folder-scan paths keep the retained seed spelling and already
/// matched lexically, so only the alias spellings need the canonical comparison below.
pub(crate) fn group_for_path(
    path: &Path,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> FontGroup {
    // A relative `HOME` is unset, like an empty one at the scan read: it has
    // no cwd-independent meaning. Kept, `canonical_any` below would absolutize
    // the user roots against the current directory and group `fc-list` faces
    // under it as user fonts; dropped, they fall through to System (or an
    // absolute `XDG_DATA_HOME/fonts` root).
    let home = home.filter(|home| home.is_absolute());
    if let Some(home) = home
        && path.starts_with(home.join(".fonts"))
    {
        return FontGroup::DotFonts;
    }
    let local = match xdg_data_home.filter(|path| path.is_absolute()) {
        Some(data_home) => Some(data_home.join("fonts")),
        None => home.map(|home| home.join(".local/share/fonts")),
    };
    let roots = canonical_roots(home.map(|home| home.join(".fonts")), local.clone());
    if let Some(local) = &local
        && path.starts_with(local)
    {
        return if roots.local_is_seed {
            FontGroup::System
        } else {
            FontGroup::LocalShare
        };
    }
    let canonical_path = canonical_any(path);
    if let Some(canonical_dot_fonts) = &roots.canonical_dot_fonts
        && canonical_path.starts_with(canonical_dot_fonts)
    {
        return FontGroup::DotFonts;
    }
    match &roots.canonical_local {
        Some(canonical_local)
            if canonical_path.starts_with(canonical_local) && !roots.local_is_seed =>
        {
            FontGroup::LocalShare
        }
        _ => FontGroup::System,
    }
}

/// Parses `fc-list -f '%{file}\t%{family}\n'`: one face per line. Only the primary (first) family name of a
/// face is kept; the alternates are localized aliases of the same face. `\,` `\-` `\\` escapes are undone.
pub(crate) fn parse_fc_list(
    output: &str,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Vec<InstalledFont> {
    let mut fonts = Vec::new();
    for line in output.lines() {
        if fonts.len() >= MAX_FC_LIST_FACES {
            break;
        }
        let Some((file, families)) = line.split_once('\t') else {
            continue;
        };
        let name = primary_family(families);
        if name.is_empty() || name.len() > MAX_FAMILY_BYTES {
            continue;
        }
        let group = group_for_path(Path::new(file), home, xdg_data_home);
        fonts.push(InstalledFont {
            family: name,
            group,
        });
    }
    fonts
}

fn primary_family(families: &str) -> String {
    let mut name = String::new();
    let mut chars = families.chars();
    while let Some(character) = chars.next() {
        match character {
            '\\' => {
                if let Some(escaped) = chars.next() {
                    name.push(escaped);
                }
            }
            ',' => break,
            other => name.push(other),
        }
        if name.len() > MAX_FAMILY_BYTES {
            // Overflow is not a usable name: trimming a truncated buffer
            // could otherwise shrink it under the limit (whitespace
            // padding) and let a wrong, cut-off family reach the picker.
            return String::new();
        }
    }
    name.trim().to_owned()
}

/// A family name from a font file name: `DejaVuSans-Bold.ttf` -> `DejaVuSans`. A last resort only: the real
/// family may differ (`DejaVu Sans`), so these names are used when fontconfig is unavailable.
pub(crate) fn family_from_file_name(file_name: &str) -> Option<String> {
    let path = Path::new(file_name);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !FONT_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let base = stem.split(['-', '_']).next().unwrap_or(stem).trim();
    (!base.is_empty()).then(|| base.to_owned())
}

/// Canonicalizes the longest existing ancestor of `path` and reapplies the
/// missing tail lexically (`..` pops, never above the root; `.` is dropped).
/// A fully missing path has no canonical form, so the lexical clone fallback
/// it replaces let two spellings of one missing root (e.g. differing by a
/// `.` component or a symlinked parent prefix) escape dedup in
/// `font_directories`. Semantics mirror the identical helper in
/// `flamewm-render-compiler`'s `build_tree`: symlinked ancestors resolve via
/// `canonicalize`, and when no ancestor exists (only possible for a relative
/// path, or an unreadable root) the path is absolutized against the current
/// directory — `/` for absolute paths — and the tail applied lexically, so
/// `./`/`../` spellings of a missing relative root still dedup together.
/// `PathBuf::pop` on the root is a no-op, giving the `..` clamp.
///
/// Intentional divergence from `build_tree`, which panics when a relative
/// path cannot be absolutized: there a degraded key would silently miss a
/// source/destination overlap, while here the key only dedups scan roots,
/// so a missed dedup costs a skipped-by-visited-set rescan at worst. The
/// font roots are absolute by construction (literal seeds, `XDG_DATA_HOME`
/// and `HOME` filtered to absolute paths); a relative scanned path can
/// still reach the fallback. When the current directory is also
/// unavailable, `..` components are kept verbatim in the key instead of
/// popping an empty base, which would collapse distinct roots such as
/// `../.fonts` and `.fonts` onto one key (a false dedup). Never panics.
fn canonical_any(path: &Path) -> PathBuf {
    use std::path::Component;

    fn apply(resolved: &mut PathBuf, tail: &Path) {
        for component in tail.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(name) => resolved.push(name),
                Component::RootDir => *resolved = PathBuf::from("/"),
                Component::Prefix(prefix) => {
                    *resolved = PathBuf::from(prefix.as_os_str());
                }
            }
        }
    }

    for ancestor in path.ancestors() {
        if let Ok(canonical) = ancestor.canonicalize() {
            let mut resolved = canonical;
            if let Ok(tail) = path.strip_prefix(ancestor) {
                apply(&mut resolved, tail);
            }
            return resolved;
        }
    }
    let mut resolved = if path.is_absolute() {
        PathBuf::from("/")
    } else if let Ok(current_dir) = std::env::current_dir() {
        current_dir
    } else {
        let mut key = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => key.push(".."),
                Component::Normal(name) => key.push(name),
                Component::RootDir => key.push("/"),
                Component::Prefix(prefix) => key.push(prefix.as_os_str()),
            }
        }
        return key;
    };
    apply(&mut resolved, path);
    resolved
}

/// Font directories fontconfig would use by default, resolved from the given environment values.
pub(crate) fn font_directories(home: Option<&Path>, xdg_data_home: Option<&Path>) -> Vec<PathBuf> {
    // A relative `HOME` is unset (see `group_for_path`): seeding from it
    // would scan `.fonts`/`.local/share/fonts` under the current directory.
    let home = home.filter(|home| home.is_absolute());
    let mut directories: Vec<PathBuf> = SYSTEM_FONT_DIRECTORIES.iter().map(PathBuf::from).collect();
    // An unset, empty or relative `XDG_DATA_HOME` is ignored (the spec
    // requires an absolute path), so the `~/.local/share` fallback applies.
    // Selecting one user root here also keeps it present exactly once when
    // `XDG_DATA_HOME` equals `~/.local/share`; the contains check covers an
    // `XDG_DATA_HOME` that aliases a system seed such as `/usr/share`. The
    // canonical pass below also drops a seed aliased through a symlinked
    // prefix (e.g. `/home` -> `/var/home`) or a redundant `.` component:
    // lexical `contains` misses those, while `scan_font_directories` would
    // only skip the duplicate subtree via its own canonical visited set.
    let user_fonts = match xdg_data_home.filter(|path| path.is_absolute()) {
        Some(data_home) => Some(data_home.join("fonts")),
        None => home.map(|home| home.join(".local/share/fonts")),
    };
    if let Some(user_fonts) = user_fonts
        && !directories.contains(&user_fonts)
    {
        directories.push(user_fonts);
    }
    if let Some(home) = home {
        let dot_fonts = home.join(".fonts");
        if !directories.contains(&dot_fonts) {
            directories.push(dot_fonts);
        }
    }
    // Keep the first spelling of each root; a later root whose canonical
    // path was already seen is the same directory under an alias.
    let mut seen: Vec<PathBuf> = Vec::with_capacity(directories.len());
    directories.retain(|directory| {
        let key = canonical_any(directory);
        !seen.contains(&key) && {
            seen.push(key);
            true
        }
    });
    directories
}

/// Recursive file-name scan of `directories`, bounded in depth and file count. Each family is grouped by the
/// location of the file it came from. Directories are visited by canonical path, so a symlinked alias of an
/// already-scanned directory (including a loop back to an ancestor) is not read again; symlinked subdirectories
/// are followed only under that guard. Hidden subdirectories are not descended into, so a hidden subtree cannot
/// consume the whole file-count budget ahead of real font files. The hidden filter applies only to entries
/// below a root, never to the roots seeded by the caller: `~/.fonts` is scanned despite its hidden basename,
/// and `~/.local/share/fonts` despite its hidden `.local` ancestor. This is a file-name scan only: no font
/// file is opened or parsed, so per-file cost stays proportional to the bounded entry count.
pub(crate) fn scan_font_directories(
    directories: &[PathBuf],
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Vec<InstalledFont> {
    let mut fonts = Vec::new();
    let mut seen = 0usize;
    let mut pending: Vec<(PathBuf, usize)> =
        directories.iter().map(|path| (path.clone(), 0)).collect();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    while let Some((directory, depth)) = pending.pop() {
        if let Ok(canonical) = directory.canonicalize()
            && !visited.insert(canonical)
        {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_SCAN_FILES {
                return fonts;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let hidden = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.'));
            if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
                if depth < MAX_SCAN_DEPTH && !hidden {
                    pending.push((path, depth + 1));
                }
            } else if !hidden
                && let Some(family) = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(family_from_file_name)
            {
                let group = group_for_path(&path, home, xdg_data_home);
                fonts.push(InstalledFont { family, group });
            }
        }
    }
    fonts
}

/// Drops hidden and blank names, de-duplicates case-insensitively (the first entry wins) and sorts
/// case-insensitively.
fn dedupe(fonts: impl IntoIterator<Item = InstalledFont>) -> Vec<InstalledFont> {
    let mut by_key: BTreeMap<String, InstalledFont> = BTreeMap::new();
    for mut font in fonts {
        let name = font.family.trim().to_owned();
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        font.family = name;
        by_key.entry(font.family.to_lowercase()).or_insert(font);
    }
    by_key.into_values().collect()
}

/// The picker list: the installed families plus the built-in defaults and the current value. Installed
/// entries come first so a family present in two places keeps its installed group.
pub(crate) fn merge_fonts(installed: &[InstalledFont], current: &str) -> Vec<InstalledFont> {
    let extras = DEFAULT_FAMILIES
        .iter()
        .map(|name| (*name).to_owned())
        .chain([current.to_owned()])
        .map(|family| InstalledFont {
            family,
            group: FontGroup::System,
        });
    dedupe(installed.iter().cloned().chain(extras))
}

/// Family names in picker order, for stepping through the list.
pub(crate) fn family_names(fonts: &[InstalledFont]) -> Vec<String> {
    fonts.iter().map(|font| font.family.clone()).collect()
}

/// `fc-list -f` with a deadline; `None` when it is missing, fails or does not finish in time.
fn run_fc_list(limit: Duration) -> Option<String> {
    let mut child = Command::new("fc-list")
        .arg("-f")
        .arg("%{file}\t%{family}\n")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes: Vec<u8> = Vec::new();
        let mut chunk = [0_u8; 8192];
        let mut overflow = false;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    // Keep draining past the ceiling (discarding) so the
                    // child can exit promptly; only retention is bounded.
                    if !overflow && bytes.len() as u64 + read as u64 <= MAX_FC_LIST_BYTES {
                        bytes.extend_from_slice(&chunk[..read]);
                    } else {
                        overflow = true;
                    }
                }
                Err(_) => return None,
            }
        }
        if overflow {
            return None;
        }
        String::from_utf8(bytes).ok()
    });
    // Exponential backoff from 5 ms to 50 ms between polls; the deadline and kill path are unchanged.
    match flamewm_api::child_wait::wait_until(
        &mut child,
        limit,
        Duration::from_millis(5),
        Duration::from_millis(50),
    ) {
        Ok(Some(status)) if status.success() => reader.join().ok().flatten(),
        Ok(Some(_)) | Err(_) => None,
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// A picker scan running on a worker thread, so the UI thread never waits on `fc-list` or the folder walk.
pub(crate) struct FontScanJob {
    result: Receiver<FontScan>,
}

impl FontScanJob {
    /// Starts `scan` on a named worker thread. `None` when the thread cannot be spawned, so the
    /// caller can fall back to a synchronous scan instead of showing "Scanning" forever.
    pub(crate) fn start_with(scan: impl FnOnce() -> FontScan + Send + 'static) -> Option<Self> {
        let (tx, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("settings-font-scan".to_owned())
            // Publishes a reactor wake too, so an idle settings window installs the result promptly.
            .spawn(move || publish_background_completion(&tx, scan()))
            .ok()?;
        Some(Self { result })
    }

    /// `Ok(None)` while the worker runs, `Ok(Some)` once with the result, and `Err(())` when the
    /// worker ended without a result (it panicked), so the caller can scan synchronously instead.
    pub(crate) fn poll(&self) -> Result<Option<FontScan>, ()> {
        match self.result.try_recv() {
            Ok(scan) => Ok(Some(scan)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(()),
        }
    }
}

/// One bounded scan for the picker: fontconfig first, a file-name scan when it gives nothing. Used both for the
/// first open and for the "Rescan fonts" action.
pub(crate) fn scan_installed_fonts(current: &str) -> FontScan {
    // An empty or relative `HOME` is unset for font purposes, not a relative
    // root: joining it would seed `.fonts`/`.local/share/fonts` under the
    // current directory (and group `fc-list` files there as user fonts). The
    // downstream consumers (`group_for_path`, `font_directories`) already
    // filter to absolute paths; filtering here too keeps the scan read
    // consistent so no current or future consumer can join a relative home.
    // No passwd fallback is attempted, matching
    // `flamewm_api::paths::home_dir`; system roots (and an absolute
    // `XDG_DATA_HOME`) still apply.
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let (home, data_home) = (home.as_deref(), data_home.as_deref());
    let mut source = ScanSource::Fontconfig;
    let mut found = run_fc_list(FC_LIST_LIMIT)
        .map(|text| parse_fc_list(&text, home, data_home))
        .unwrap_or_default();
    if found.is_empty() {
        source = ScanSource::Directories;
        found = scan_font_directories(&font_directories(home, data_home), home, data_home);
    }
    // System first, so a family that is both system-wide and in a user folder is listed under System.
    found.sort_by_key(|font| font.group);
    let installed = dedupe(found);
    let picker = merge_fonts(&installed, current);
    FontScan {
        installed,
        picker,
        source,
    }
}

/// Resolves the configured family against what is really installed. A blank value or one that is not installed
/// falls back to the default; the page reports the fallback instead of pretending the choice is active.
///
/// Deliberately a linear scan: `installed` is the deduplicated family list, callers resolve only when projecting
/// the Fonts page (event-driven, not per paint), and `FontScan` is borrowed immutably there with no generation
/// or cache field, so caching would need interior mutability for a scan that already short-circuits on a hit.
pub(crate) fn resolve_active_family(configured: &str, installed: &[InstalledFont]) -> ActiveFamily {
    let wanted = configured.trim();
    if wanted.is_empty() {
        return ActiveFamily::Fallback {
            wanted: String::new(),
        };
    }
    match installed
        .iter()
        .find(|font| font.family.eq_ignore_ascii_case(wanted))
    {
        Some(font) => ActiveFamily::Installed(font.family.clone()),
        None => ActiveFamily::Fallback {
            wanted: wanted.to_owned(),
        },
    }
}

/// The scan installed when no worker could deliver one. Empty on purpose: the UI thread never runs the
/// synchronous fallback, and the picker keeps the configured family selectable.
pub(crate) fn unavailable_scan(current: &str) -> FontScan {
    FontScan {
        installed: Vec::new(),
        picker: merge_fonts(&[], current),
        source: ScanSource::Unavailable,
    }
}

/// The status line under the picker: where the list came from and whether the chosen family is in use.
pub(crate) fn status_text(scan: &FontScan, active: &ActiveFamily) -> String {
    let count = scan.installed.len();
    let source = match scan.source {
        ScanSource::Fontconfig => format!("{count} families from fontconfig"),
        ScanSource::Directories => {
            format!("{count} families from font folders (fc-list unavailable)")
        }
        ScanSource::Unavailable => {
            "font list unavailable (background scan failed); use Rescan fonts".to_owned()
        }
    };
    match active {
        ActiveFamily::Installed(_) => source,
        ActiveFamily::Fallback { wanted } if wanted.is_empty() => {
            format!("No family chosen; using {DEFAULT_FAMILY}. {source}")
        }
        ActiveFamily::Fallback { wanted } => {
            format!("'{wanted}' is not installed; using {DEFAULT_FAMILY}. {source}")
        }
    }
}

/// Families matching `query` (case-insensitive substring), in input order, each with its group.
fn matching_families<'a>(fonts: &'a [InstalledFont], query: &str) -> Vec<(FontGroup, &'a str)> {
    let needle = query.trim();
    let folded_needle = (!needle.is_ascii()).then(|| needle.to_lowercase());
    // Keep matches in one buffer; separate per-group vectors allocate on every keystroke.
    let mut matched_fonts = Vec::new();
    for font in fonts {
        // ASCII names and needles compare bytewise (no allocation); the
        // Unicode path keeps whole-string folding for both sides.
        let matches = if needle.is_empty() {
            true
        } else if needle.is_ascii() && font.family.is_ascii() {
            let haystack = font.family.as_bytes();
            haystack
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
        } else {
            font.family
                .to_lowercase()
                .contains(folded_needle.as_deref().unwrap_or(needle))
        };
        if matches {
            matched_fonts.push((font.group, font.family.as_str()));
        }
    }
    matched_fonts
}

/// One page of the filtered picker. Only the rows on the page are built: the list of every
/// matching family is not, so a repaint never clones names it will not show.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PickerPage {
    /// The page actually shown, clamped to the pages that exist.
    pub(crate) page: usize,
    /// Headings plus families across the whole filtered list.
    pub(crate) row_count: usize,
    /// Families across the whole filtered list, without headings.
    pub(crate) family_count: usize,
    /// At most [`FONT_ROW_SLOTS`] rows of `page`.
    pub(crate) rows: Vec<PickerRow>,
}

/// Page `page` of the picker for `fonts` filtered by `query`. Groups keep the fixed order System,
/// `~/.fonts`, `~/.local/share/fonts`; a group with no matches is left out and gets no heading.
pub(crate) fn picker_page(fonts: &[InstalledFont], query: &str, page: usize) -> PickerPage {
    let matched = matching_families(fonts, query);
    let headings: Vec<(FontGroup, usize)> = FontGroup::ALL
        .into_iter()
        .filter_map(|group| {
            let count = matched
                .iter()
                .filter(|(found_group, _)| *found_group == group)
                .count();
            (count > 0).then_some((group, count))
        })
        .collect();
    let family_count = matched.len();
    let row_count = family_count + headings.len();
    let page = clamp_page(page, row_count);
    let start = page * FONT_ROW_SLOTS;
    let end = (start + FONT_ROW_SLOTS).min(row_count);
    let on_page = |position: usize| (start..end).contains(&position);
    let mut rows = Vec::with_capacity(end - start);
    // `position` walks the virtual row list: a heading, then that group's families.
    let mut position = 0;
    for (group, count) in headings {
        if on_page(position) {
            rows.push(PickerRow::Heading { group, count });
        }
        position += 1;
        for (_, name) in matched
            .iter()
            .filter(|(found_group, _)| *found_group == group)
        {
            if on_page(position) {
                rows.push(PickerRow::Family((*name).to_owned()));
            }
            position += 1;
        }
    }
    PickerPage {
        page,
        row_count,
        family_count,
        rows,
    }
}

/// Number of pages for `row_count` rows; an empty list still has one (empty) page.
pub(crate) fn page_count(row_count: usize) -> usize {
    row_count.div_ceil(FONT_ROW_SLOTS).max(1)
}

/// `page` clamped to the pages that exist for `row_count` rows.
pub(crate) fn clamp_page(page: usize, row_count: usize) -> usize {
    page.min(page_count(row_count) - 1)
}

/// The family after (`step = 1`) or before (`step = -1`) `current`, wrapping. A current value that is not in
/// the list starts from the first entry going forward and the last going back.
pub(crate) fn step_family<'a>(families: &'a [String], current: &str, step: i8) -> Option<&'a str> {
    if families.is_empty() {
        return None;
    }
    let length = families.len();
    let index = families
        .iter()
        .position(|name| name.eq_ignore_ascii_case(current))
        .map_or(if step >= 0 { 0 } else { length - 1 }, |index| {
            if step >= 0 {
                (index + 1) % length
            } else {
                (index + length - 1) % length
            }
        });
    families.get(index).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(family: &str, group: FontGroup) -> InstalledFont {
        InstalledFont {
            family: family.to_owned(),
            group,
        }
    }

    #[test]
    fn parses_primary_names_and_escapes_with_file_groups() {
        let home = Path::new("/home/u");
        let text = "/usr/share/fonts/dv.ttf\tDejaVu Sans,DejaVu Sans Light\n/home/u/.fonts/a.ttf\tFoo\\, Bar\n/home/u/.local/share/fonts/b.otf\tBeta\n\n/usr/share/fonts/x.ttf\t  \n";
        assert_eq!(
            parse_fc_list(text, Some(home), None),
            [
                font("DejaVu Sans", FontGroup::System),
                font("Foo, Bar", FontGroup::DotFonts),
                font("Beta", FontGroup::LocalShare),
            ]
        );
    }

    #[test]
    fn groups_follow_home_and_xdg_data_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            group_for_path(Path::new("/home/u/.fonts/x.ttf"), Some(home), None),
            FontGroup::DotFonts
        );
        assert_eq!(
            group_for_path(
                Path::new("/home/u/.local/share/fonts/x.ttf"),
                Some(home),
                None
            ),
            FontGroup::LocalShare
        );
        assert_eq!(
            group_for_path(
                Path::new("/data/fonts/x.ttf"),
                Some(home),
                Some(Path::new("/data"))
            ),
            FontGroup::LocalShare
        );
        assert_eq!(
            group_for_path(Path::new("/usr/share/fonts/x.ttf"), Some(home), None),
            FontGroup::System
        );
    }

    #[test]
    fn merge_dedupes_case_insensitively_sorts_and_drops_hidden() {
        let installed = vec![
            font("zeta", FontGroup::System),
            font("Alpha", FontGroup::System),
            font("alpha", FontGroup::DotFonts),
            font(".Hidden", FontGroup::System),
            font("  ", FontGroup::System),
        ];
        let merged = merge_fonts(&installed, "Mine Custom");
        let names: Vec<&str> = merged.iter().map(|font| font.family.as_str()).collect();
        assert_eq!(
            names,
            [
                "Alpha",
                "DejaVu Sans",
                "Liberation Sans",
                "Mine Custom",
                "Noto Sans",
                "zeta"
            ]
        );
        assert_eq!(merged[0].group, FontGroup::System, "first entry wins");
    }

    #[test]
    fn current_value_survives_when_not_installed() {
        let merged = merge_fonts(&[], "Not Installed");
        assert!(merged.iter().any(|font| font.family == "Not Installed"));
    }

    #[test]
    fn picker_rows_group_in_fixed_order_and_filter_case_insensitively() {
        let fonts = vec![
            font("Alpha Local", FontGroup::LocalShare),
            font("Beta Dot", FontGroup::DotFonts),
            font("Gamma System", FontGroup::System),
            font("Dotted Sans", FontGroup::DotFonts),
        ];
        assert_eq!(
            picker_page(&fonts, "", 0).rows,
            [
                PickerRow::Heading {
                    group: FontGroup::System,
                    count: 1
                },
                PickerRow::Family("Gamma System".to_owned()),
                PickerRow::Heading {
                    group: FontGroup::DotFonts,
                    count: 2
                },
                PickerRow::Family("Beta Dot".to_owned()),
                PickerRow::Family("Dotted Sans".to_owned()),
                PickerRow::Heading {
                    group: FontGroup::LocalShare,
                    count: 1
                },
                PickerRow::Family("Alpha Local".to_owned()),
            ]
        );
        assert_eq!(
            picker_page(&fonts, "  DOT ", 0).rows,
            [
                PickerRow::Heading {
                    group: FontGroup::DotFonts,
                    count: 2
                },
                PickerRow::Family("Beta Dot".to_owned()),
                PickerRow::Family("Dotted Sans".to_owned()),
            ]
        );
        assert_eq!(picker_page(&fonts, "nothing matches", 0).rows.len(), 0);
    }

    #[test]
    fn pages_hold_at_most_one_slot_run_and_clamp() {
        let fonts: Vec<InstalledFont> = (0..20)
            .map(|index| font(&format!("Font {index:02}"), FontGroup::System))
            .collect();
        let first = picker_page(&fonts, "", 0);
        assert_eq!(first.row_count, 21, "one heading plus twenty families");
        assert_eq!(first.family_count, 20);
        assert_eq!(page_count(first.row_count), 3);
        assert_eq!(first.rows.len(), FONT_ROW_SLOTS);
        // Page 1 starts at row 8: row 0 is the heading, so row 8 is the seventh family.
        let second = picker_page(&fonts, "", 1);
        assert_eq!(second.rows.len(), FONT_ROW_SLOTS);
        assert_eq!(second.rows[0], PickerRow::Family("Font 07".to_owned()));
        let last = picker_page(&fonts, "", 2);
        assert_eq!(last.page, 2);
        assert_eq!(last.rows.len(), 21 - 2 * FONT_ROW_SLOTS);
        assert_eq!(picker_page(&fonts, "", 99), last);
        assert_eq!(page_count(0), 1);
        let empty = picker_page(&[], "", 4);
        assert_eq!((empty.page, empty.row_count, empty.rows.len()), (0, 0, 0));
    }

    #[test]
    fn active_family_falls_back_for_blank_or_missing_choices() {
        let installed = vec![font("Noto Sans Mono", FontGroup::System)];
        assert_eq!(
            resolve_active_family("noto sans mono", &installed),
            ActiveFamily::Installed("Noto Sans Mono".to_owned())
        );
        assert_eq!(
            resolve_active_family("Gone Font", &installed),
            ActiveFamily::Fallback {
                wanted: "Gone Font".to_owned()
            }
        );
        assert_eq!(
            resolve_active_family("   ", &installed),
            ActiveFamily::Fallback {
                wanted: String::new()
            }
        );
    }

    #[test]
    fn status_text_names_the_source_and_any_fallback() {
        let scan = FontScan {
            installed: vec![font("A", FontGroup::System)],
            picker: Vec::new(),
            source: ScanSource::Directories,
        };
        let fallback = status_text(
            &scan,
            &ActiveFamily::Fallback {
                wanted: "Gone".to_owned(),
            },
        );
        assert!(fallback.contains("'Gone' is not installed"), "{fallback}");
        assert!(fallback.contains("fc-list unavailable"), "{fallback}");
        let ok = status_text(&scan, &ActiveFamily::Installed("A".to_owned()));
        assert_eq!(ok, "1 families from font folders (fc-list unavailable)");
    }

    #[test]
    fn step_wraps_both_ways_and_handles_unknown_current() {
        let list = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
        assert_eq!(step_family(&list, "a", 1), Some("B"));
        assert_eq!(step_family(&list, "C", 1), Some("A"));
        assert_eq!(step_family(&list, "A", -1), Some("C"));
        assert_eq!(step_family(&list, "B", -1), Some("A"));
        assert_eq!(step_family(&list, "Unknown", 1), Some("A"));
        assert_eq!(step_family(&list, "Unknown", -1), Some("C"));
        assert_eq!(step_family(&[], "A", 1), None);
    }

    #[test]
    fn file_name_fallback_extracts_base_families() {
        assert_eq!(
            family_from_file_name("DejaVuSans-Bold.ttf").as_deref(),
            Some("DejaVuSans")
        );
        assert_eq!(
            family_from_file_name("Fira_Code.OTF").as_deref(),
            Some("Fira")
        );
        assert_eq!(family_from_file_name("README.txt"), None);
    }

    #[test]
    fn user_font_directories_follow_home_and_xdg_data_home() {
        let home = Path::new("/home/u");
        let default = font_directories(Some(home), None);
        assert!(default.contains(&PathBuf::from("/usr/share/fonts")));
        assert!(default.contains(&PathBuf::from("/usr/local/share/fonts")));
        assert!(default.contains(&PathBuf::from("/home/u/.local/share/fonts")));
        assert!(default.contains(&PathBuf::from("/home/u/.fonts")));
        let custom = font_directories(Some(home), Some(Path::new("/data")));
        assert!(custom.contains(&PathBuf::from("/data/fonts")));
        assert!(!custom.contains(&PathBuf::from("/home/u/.local/share/fonts")));
        assert!(custom.contains(&PathBuf::from("/home/u/.fonts")));
    }

    #[test]
    fn scan_groups_fonts_in_dot_fonts_and_local_share_recursively() {
        let root = std::env::temp_dir().join(format!("flamewm-fonts-{}", std::process::id()));
        let dot_fonts = root.join(".fonts");
        let local = root.join(".local/share/fonts/nested/deeper");
        std::fs::create_dir_all(&dot_fonts).unwrap();
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(dot_fonts.join("HomeDotFont-Regular.ttf"), b"x").unwrap();
        std::fs::write(local.join("LocalShareFont-Bold.otf"), b"x").unwrap();
        std::fs::write(local.join("notes.txt"), b"x").unwrap();
        let directories = font_directories(Some(&root), None);
        let fonts = dedupe(scan_font_directories(&directories, Some(&root), None));
        let names = family_names(&fonts);
        assert!(names.contains(&"HomeDotFont".to_owned()), "{names:?}");
        assert!(names.contains(&"LocalShareFont".to_owned()), "{names:?}");
        assert!(!names.iter().any(|name| name == "notes"));
        let group_of = |name: &str| {
            fonts
                .iter()
                .find(|font| font.family == name)
                .map(|font| font.group)
        };
        assert_eq!(group_of("HomeDotFont"), Some(FontGroup::DotFonts));
        assert_eq!(group_of("LocalShareFont"), Some(FontGroup::LocalShare));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn empty_scan() -> FontScan {
        FontScan {
            installed: Vec::new(),
            picker: Vec::new(),
            source: ScanSource::Directories,
        }
    }

    #[test]
    fn font_scan_job_is_pending_until_the_worker_finishes() {
        let (release, gate) = mpsc::channel::<()>();
        let job = FontScanJob::start_with(move || {
            let _ = gate.recv();
            empty_scan()
        })
        .expect("worker thread spawns");
        // The UI thread polls this without waiting: nothing is ready while the worker is held.
        assert!(matches!(job.poll(), Ok(None)));
        release.send(()).expect("worker is waiting");
        let finished = job
            .result
            .recv_timeout(Duration::from_secs(5))
            .expect("scan finishes once released");
        assert_eq!(finished.source, ScanSource::Directories);
    }

    #[test]
    fn font_scan_job_delivers_its_result_exactly_once() {
        let job = FontScanJob::start_with(empty_scan).expect("worker thread spawns");
        job.result
            .recv_timeout(Duration::from_secs(5))
            .expect("scan finishes");
        // The result was taken and the worker is gone: nothing more arrives, and no fake "pending".
        // The worker drops its sender just after sending, so allow it a moment to disconnect.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while job.poll().is_ok() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(job.poll().is_err());
    }

    #[test]
    fn font_scan_job_reports_a_worker_that_ends_without_a_result() {
        let job = FontScanJob::start_with(|| panic!("scanner failed")).expect("worker spawns");
        let _ = job.result.recv_timeout(Duration::from_secs(5));
        assert!(job.poll().is_err());
    }

    #[test]
    fn unavailable_scan_is_empty_keeps_current_family_and_says_so() {
        let scan = unavailable_scan("Inter");
        assert_eq!(scan.installed.len(), 0);
        assert_eq!(scan.source, ScanSource::Unavailable);
        assert!(scan.picker.iter().any(|font| font.family == "Inter"));
        let text = status_text(
            &scan,
            &ActiveFamily::Fallback {
                wanted: "Inter".to_owned(),
            },
        );
        assert!(text.contains("Rescan fonts"), "{text}");
        assert!(!text.contains("fontconfig"), "{text}");
    }
}
