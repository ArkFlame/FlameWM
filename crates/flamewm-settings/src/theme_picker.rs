//! Icon and cursor theme picker: the live catalog registry, off-thread scan and
//! install jobs. Filesystem scans and previews never run on the UI thread.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use flamewm_integrations_linux::PortalFileChooser;
use flamewm_integrations_linux::icons::{IconSize, Rgba8Raster, rasterize_path};
use flamewm_integrations_linux::themes::cursor::{self, CursorPreview};
use flamewm_integrations_linux::themes::import::{
    ImportError, InstallOptions, InstalledTheme, install_theme,
};
use flamewm_integrations_linux::themes::{ThemeCatalog, ThemeKind};
use flamewm_integrations_linux::{DirListings, IconLookupIndex};
use flamewm_session_core::{
    CURSOR_ALIASES, CURSOR_THEME_ID, CursorThemeFamily, STANDARD_CURSOR_NAMES, cursor_theme_family,
};

use crate::file_chooser::publish_background_completion;

/// Row nodes per picker. The markup is static, so the list shows at most this many
/// themes; the count label says when some are not shown.
pub const THEME_ROW_SLOTS: usize = 32;
/// Example icons drawn for each icon-theme row, in order; a theme lacking one skips it.
pub const ICON_PREVIEW_NAMES: [&str; 4] = [
    "folder",
    "utilities-terminal",
    "web-browser",
    "preferences-system",
];
/// Row image nodes per icon theme. Cursor rows carry one image.
pub const ICON_ROW_IMAGES: usize = ICON_PREVIEW_NAMES.len();
const ICON_PREVIEW_PX: u32 = 24;

/// Example rasters decoded for a sorted icon-theme row. Only rows inside the visible
/// window show all four examples; hidden rows keep just the first one, which is the
/// image `ThemeRegistry::selected_preview` reads.
#[must_use]
pub(crate) fn preview_budget(slot: usize) -> usize {
    if slot < THEME_ROW_SLOTS {
        ICON_PREVIEW_NAMES.len()
    } else {
        1
    }
}
/// Agent 1's selected-value image node, to the left of icon-theme-value text.
pub const SELECTED_ICON_PREVIEW_NODE: &str = "icon-theme-selected-preview";

/// Pre-registry icon values, kept so stored settings keep their label.
pub const LEGACY_ICON_THEMES: [(&str, &str); 4] = [
    ("*:-HighContrast", "FlameWM Breeze"),
    ("breeze-dark", "Breeze Dark"),
    ("HighContrast", "High Contrast"),
    ("breeze", "Breeze"),
];

/// Cursor-theme rank in the picker: Breeze, Adwaita, `MacTahoe`, `Oxygen`, then the rest.
fn cursor_picker_rank(id: &str) -> u8 {
    let lower = id.to_ascii_lowercase();
    if lower == CURSOR_THEME_ID.to_ascii_lowercase() || lower.starts_with("breeze") {
        return 0;
    }
    if lower == "adwaita" {
        return 1;
    }
    match cursor_theme_family(id) {
        Some(CursorThemeFamily::MacTahoe) => 2,
        Some(CursorThemeFamily::Oxygen) => 3,
        None => 4,
    }
}

/// Count of standard cursor names the theme provides, raw or through an alias.
#[must_use]
pub fn cursor_coverage(theme: &Path) -> (usize, usize) {
    let cursors = theme.join("cursors");
    let present: BTreeSet<_> = std::fs::read_dir(cursors)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            (file_type.is_file() || (file_type.is_symlink() && entry.path().is_file()))
                .then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    let have = STANDARD_CURSOR_NAMES
        .iter()
        .filter(|name| {
            present.contains(**name)
                || CURSOR_ALIASES
                    .iter()
                    .find(|(standard, _)| *standard == **name)
                    .is_some_and(|(_, target)| present.contains(*target))
        })
        .count();
    (have, STANDARD_CURSOR_NAMES.len())
}

/// Picker label; incomplete cursor themes carry an `(incomplete)` warning suffix.
#[must_use]
pub fn cursor_label(name: &str, (have, total): (usize, usize)) -> String {
    if have < total {
        format!("{name} (incomplete)")
    } else {
        name.to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    Icon,
    Cursor,
}

impl PickerKind {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "icon" => Some(Self::Icon),
            "cursor" => Some(Self::Cursor),
            _ => None,
        }
    }

    /// The persisted setting this picker writes.
    #[must_use]
    pub fn setting_key(self) -> &'static str {
        match self {
            Self::Icon => "iconTheme",
            Self::Cursor => "cursorTheme",
        }
    }

    /// Markup id of the select box that shows the current value.
    #[must_use]
    pub fn select_box(self) -> &'static str {
        match self {
            Self::Icon => "icon-theme-value",
            Self::Cursor => "cursor-theme-value",
        }
    }

    /// Markup id stem shared by the picker's container, rows, previews and pager.
    #[must_use]
    pub fn node(self) -> &'static str {
        match self {
            Self::Icon => "theme-icon",
            Self::Cursor => "theme-cursor",
        }
    }

    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Cursor => "cursor",
        }
    }
}

/// A rasterized thumbnail. Pixels are shared so each document refresh hands
/// the UI a handle instead of copying the buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewImage {
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct ThemeItem {
    /// Stable theme directory name; this is what the setting stores.
    pub id: String,
    pub name: String,
    /// Row previews: the cursor's `left_ptr`, or the icon examples that resolved.
    /// Empty when the theme has none, which hides the theme from the cursor picker.
    pub previews: Vec<PreviewImage>,
}

/// Markup id of row `index` of a picker's row `slot`: `theme-icon-preview-3-1`
/// for an icon example, `theme-cursor-preview-3` for a cursor.
#[must_use]
pub fn preview_node(kind: PickerKind, slot: usize, index: usize) -> String {
    match kind {
        PickerKind::Icon => format!("{}-preview-{slot}-{index}", kind.node()),
        PickerKind::Cursor => format!("{}-preview-{slot}", kind.node()),
    }
}

/// Image nodes a row of `kind` carries: one per icon example, one for a cursor.
#[must_use]
pub fn row_images(kind: PickerKind) -> usize {
    match kind {
        PickerKind::Icon => ICON_ROW_IMAGES,
        PickerKind::Cursor => 1,
    }
}

/// What the document holds for one node the picker projects. `Unknown` means no write
/// has been issued for it yet, so the first projection always writes.
#[derive(Clone, Debug, Default)]
pub enum Cached<T> {
    #[default]
    Unknown,
    Hidden,
    Shown(T),
}

/// Typed key of a projected image: the values that decide the uploaded raster. Pixels
/// compare by allocation identity, which is what a scan result or a re-scan replaces.
#[derive(Clone, Debug)]
pub struct PreviewKey {
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
}

impl PreviewKey {
    #[must_use]
    pub fn of(image: &PreviewImage) -> Self {
        Self {
            source: image.source.clone(),
            width: image.width,
            height: image.height,
            pixels: Arc::clone(&image.pixels),
        }
    }

    #[must_use]
    pub fn matches(&self, image: &PreviewImage) -> bool {
        self.width == image.width
            && self.height == image.height
            && self.source == image.source
            && Arc::ptr_eq(&self.pixels, &image.pixels)
    }
}

/// Last-projected state of one visible row.
#[derive(Clone, Debug, Default)]
pub struct RowState {
    pub name: Option<String>,
    pub previews: Vec<Cached<PreviewKey>>,
}

/// Last-projected state of one picker: its container, count label and row slots.
#[derive(Clone, Debug)]
pub struct PickerRows {
    pub open: Option<bool>,
    pub count: Option<String>,
    pub rows: Vec<Cached<RowState>>,
}

impl PickerRows {
    #[must_use]
    pub fn new() -> Self {
        Self {
            open: None,
            count: None,
            rows: vec![Cached::Unknown; THEME_ROW_SLOTS],
        }
    }
}

impl Default for PickerRows {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-row keyed cache for both pickers. A row whose typed key matches its cached state
/// issues no document write.
#[derive(Clone, Debug, Default)]
pub struct ThemeRowCache {
    pub icon: PickerRows,
    pub cursor: PickerRows,
}

impl ThemeRowCache {
    #[must_use]
    pub fn new() -> Self {
        Self {
            icon: PickerRows::new(),
            cursor: PickerRows::new(),
        }
    }

    pub fn picker_mut(&mut self, kind: PickerKind) -> &mut PickerRows {
        match kind {
            PickerKind::Icon => &mut self.icon,
            PickerKind::Cursor => &mut self.cursor,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ThemeRegistry {
    pub icon: Vec<ThemeItem>,
    pub cursor: Vec<ThemeItem>,
}

impl ThemeRegistry {
    #[must_use]
    pub fn items(&self, kind: PickerKind) -> &[ThemeItem] {
        match kind {
            PickerKind::Icon => &self.icon,
            PickerKind::Cursor => &self.cursor,
        }
    }

    /// Borrow the already-rasterized first preview for the selected directory id.
    /// An unset icon theme uses `FlameWM`'s `breeze` default; absent or legacy
    /// themes return `None` so the UI can show its static fallback placeholder.
    /// Replacing this registry after an off-thread scan also replaces the cache;
    /// changes to the setting require only a new lookup, never a disk read.
    #[must_use]
    pub fn selected_preview(&self, kind: PickerKind, value: &str) -> Option<&PreviewImage> {
        let id = if value.is_empty() && kind == PickerKind::Icon {
            BUNDLED_ICON_THEMES[0]
        } else {
            value
        };
        self.items(kind)
            .iter()
            .find(|item| item.id == id)
            .and_then(|item| item.previews.first())
    }

    /// Installed name for `value`, then the legacy icon label, else the value verbatim.
    #[must_use]
    pub fn label(&self, kind: PickerKind, value: &str) -> String {
        if value.is_empty() {
            return "Default".to_owned();
        }
        if let Some(item) = self.items(kind).iter().find(|item| item.id == value) {
            return item.name.clone();
        }
        if kind == PickerKind::Icon
            && let Some((_, label)) = LEGACY_ICON_THEMES.iter().find(|(id, _)| *id == value)
        {
            return (*label).to_owned();
        }
        value.to_owned()
    }
}

/// `FlameWM`'s shipped default icon theme stays at the top of the picker.
pub const BUNDLED_ICON_THEMES: [&str; 1] = ["breeze"];

/// Pin the bundled default first, then keep every discoverable installed theme.
#[must_use]
pub fn with_bundled_icon_themes(mut icon: Vec<ThemeItem>) -> Vec<ThemeItem> {
    let mut pinned = match icon
        .iter()
        .position(|item| item.id == BUNDLED_ICON_THEMES[0])
    {
        Some(index) => icon.swap_remove(index),
        None => ThemeItem {
            id: BUNDLED_ICON_THEMES[0].to_owned(),
            name: String::new(),
            previews: Vec::new(),
        },
    };
    BUNDLED_ICON_THEMES[0].clone_into(&mut pinned.name);
    // Cached keys: the comparator ran `to_ascii_lowercase` twice per comparison, allocating on
    // every swap of the sort, while each item needs its folded key only once.
    icon.sort_by_cached_key(|item| (item.name.to_ascii_lowercase(), item.id.to_ascii_lowercase()));
    let mut chosen = vec![pinned];
    chosen.extend(icon);
    chosen
}

/// Every installed cursor theme with a decodable pointer preview is selectable.
#[must_use]
pub fn with_installed_cursor_themes(cursor: Vec<ThemeItem>) -> Vec<ThemeItem> {
    let mut themes: Vec<ThemeItem> = cursor
        .into_iter()
        .filter_map(|mut item| {
            // An unrenderable or absent left_ptr must not appear as a selectable
            // cursor with a misleading thumbnail.
            item.previews.first()?;
            if cursor_theme_family(&item.id) == Some(CursorThemeFamily::MacTahoe)
                && item.id.eq_ignore_ascii_case("MacTahoe-dark-cursors")
            {
                "MacTahoe".clone_into(&mut item.name);
            }
            Some(item)
        })
        .collect();
    // Cached keys: the rank and the folded id were recomputed (and the id folded into a new
    // String) on both sides of every comparison.
    themes.sort_by_cached_key(|item| (cursor_picker_rank(&item.id), item.id.to_ascii_lowercase()));
    themes
}

/// Scans the catalog and loads one preview per valid theme. Runs off the UI thread.
pub fn scan(data_dirs: &[PathBuf]) -> ThemeRegistry {
    let catalog = ThemeCatalog::discover(data_dirs);
    let listings = Arc::new(DirListings::default());
    let mut registry = ThemeRegistry::default();
    for entry in catalog.entries().iter().filter(|entry| entry.valid) {
        match entry.kind {
            ThemeKind::Icon => registry.icon.push(ThemeItem {
                id: entry.id.clone(),
                name: entry.name.clone(),
                previews: Vec::new(),
            }),
            ThemeKind::Cursor => {
                registry.cursor.push(ThemeItem {
                    id: entry.id.clone(),
                    name: cursor_label(&entry.name, cursor_coverage(&entry.root)),
                    previews: cursor::load_left_ptr_preview(&entry.root)
                        .ok()
                        .map(cursor_image)
                        .into_iter()
                        .collect(),
                });
            }
        }
    }
    // Sort icon themes before decoding so the visible window is known: decoding an
    // example that is dropped immediately after sorting only allocates and frees a
    // raster on the scan thread. Previews are per theme, so sorting first cannot
    // change which pixels a row receives.
    registry.icon = with_bundled_icon_themes(registry.icon);
    for (slot, item) in registry.icon.iter_mut().enumerate() {
        let previews = icon_previews(&item.id, data_dirs, &listings, preview_budget(slot));
        item.previews = previews;
    }
    registry.cursor = with_installed_cursor_themes(registry.cursor);
    registry
}

/// Up to `keep` small rasters for the example names a theme resolves, in the same
/// order as before. The lookup index is built once per theme on the scan thread.
fn icon_previews(
    theme: &str,
    data_dirs: &[PathBuf],
    listings: &Arc<DirListings>,
    keep: usize,
) -> Vec<PreviewImage> {
    let index = IconLookupIndex::build_shared(&[theme.to_owned()], data_dirs, 0, listings);
    let size = IconSize::new(ICON_PREVIEW_PX, ICON_PREVIEW_PX);
    let mut previews = Vec::with_capacity(keep);
    for name in ICON_PREVIEW_NAMES {
        if previews.len() >= keep {
            break;
        }
        let (candidates, _) = index.lookup(name, ICON_PREVIEW_PX);
        if let Some(image) = candidates
            .iter()
            .find_map(|path| rasterize_path(path, size).ok())
            .map(raster_image)
        {
            previews.push(image);
        }
    }
    previews
}

fn raster_image(raster: Rgba8Raster) -> PreviewImage {
    PreviewImage {
        source: raster.source.to_string(),
        width: raster.width,
        height: raster.height,
        pixels: Arc::new(raster.pixels.to_vec()),
    }
}

fn cursor_image(preview: CursorPreview) -> PreviewImage {
    PreviewImage {
        source: "left_ptr".to_owned(),
        width: preview.width,
        height: preview.height,
        pixels: Arc::new(preview.rgba),
    }
}

/// Search order for the catalog: the user data home first, then `XDG_DATA_DIRS`.
#[must_use]
pub fn theme_data_dirs(xdg: &flamewm_api::paths::XdgDirs) -> Vec<PathBuf> {
    let mut roots = xdg.data_search_dirs();
    // XDG_DATA_DIRS may be replaced by a sandbox/session; packaged themes in the
    // standard system locations must remain visible in the installed-theme picker.
    for system in ["/usr/local/share", "/usr/share"] {
        let system = PathBuf::from(system);
        if !roots.contains(&system) {
            roots.push(system);
        }
    }
    roots
}

#[must_use]
pub fn theme_data_dirs_from_env() -> Vec<PathBuf> {
    theme_data_dirs(&flamewm_api::paths::XdgDirs::from_env())
}

/// Installs go to the user data home (`$XDG_DATA_HOME/icons`), never to a system prefix.
#[must_use]
pub fn user_icons_dir_from_env() -> Option<PathBuf> {
    flamewm_api::paths::XdgDirs::from_env()
        .data_dir()
        .map(|data| data.join("icons"))
}

/// Starts one catalog scan. The result wakes the Settings reactor when it is ready.
pub fn start_scan(data_dirs: Vec<PathBuf>) -> Result<Receiver<ThemeRegistry>, String> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("flamewm-settings-theme-scan".to_owned())
        .spawn(move || publish_background_completion(&sender, scan(&data_dirs)))
        .map_err(|error| format!("could not start theme scan: {error}"))?;
    Ok(receiver)
}

/// Opens the portal source chooser: one theme archive, or one folder when `folder` is set.
/// `parent_window` is the portal window identifier (see `file_chooser::portal_parent_window`).
/// `Ok(None)` means the user cancelled.
pub fn choose_theme_source(parent_window: &str, folder: bool) -> Result<Option<PathBuf>, String> {
    PortalFileChooser::connect()
        .and_then(|chooser| chooser.choose_theme_source(parent_window, folder))
        .map_err(|error| error.to_string())
}

pub type InstallOutcome = Result<Option<InstalledTheme>, String>;

/// Starts one install job: chooser, then import into `icons_dir`. `Ok(None)` means cancelled.
/// `parent_window` is captured on the UI thread before the job starts.
pub fn start_install(
    icons_dir: PathBuf,
    folder: bool,
    parent_window: String,
) -> Result<Receiver<InstallOutcome>, String> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("flamewm-settings-theme-install".to_owned())
        .spawn(move || {
            let outcome =
                choose_theme_source(&parent_window, folder).and_then(|source| match source {
                    None => Ok(None),
                    Some(source) => install_with(install_theme, &source, &icons_dir).map(Some),
                });
            publish_background_completion(&sender, outcome);
        })
        .map_err(|error| format!("could not start theme install: {error}"))?;
    Ok(receiver)
}

/// Runs one import with fresh options (no overwrite) and maps its error to user text.
pub fn install_with<F>(
    install: F,
    source: &Path,
    icons_dir: &Path,
) -> Result<InstalledTheme, String>
where
    F: FnOnce(&Path, &Path, &InstallOptions, &AtomicBool) -> Result<InstalledTheme, ImportError>,
{
    let cancel = AtomicBool::new(false);
    install(source, icons_dir, &InstallOptions::default(), &cancel)
        .map_err(|error| install_error_message(&error))
}

#[must_use]
pub fn install_error_message(error: &ImportError) -> String {
    match error {
        ImportError::UnsupportedFormat(name) => format!(
            "unsupported theme source '{name}': choose a .tar.gz, .tgz, .tar.xz or .txz archive, or a folder"
        ),
        ImportError::IdCollision(id) => {
            format!("theme '{id}' is already installed; remove it first to replace it")
        }
        ImportError::MissingIndex => "theme has no index.theme".to_owned(),
        ImportError::AmbiguousThemes(ids) => {
            format!(
                "archive holds several themes ({}); keep one per archive",
                ids.join(", ")
            )
        }
        ImportError::Cancelled => "theme install cancelled".to_owned(),
        other => format!("theme install failed: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::env;

    #[test]
    fn hidden_icon_rows_only_decode_the_selected_preview() {
        assert_eq!(preview_budget(0), ICON_PREVIEW_NAMES.len());
        assert_eq!(
            preview_budget(THEME_ROW_SLOTS - 1),
            ICON_PREVIEW_NAMES.len()
        );
        assert_eq!(preview_budget(THEME_ROW_SLOTS), 1);
        assert_eq!(preview_budget(THEME_ROW_SLOTS + 40), 1);
        assert!(preview_budget(THEME_ROW_SLOTS) < preview_budget(0));
    }

    fn item(id: &str, name: &str) -> ThemeItem {
        ThemeItem {
            id: id.to_owned(),
            name: name.to_owned(),
            previews: Vec::new(),
        }
    }

    fn one_pixel_xcursor() -> Vec<u8> {
        let mut bytes = b"Xcur".to_vec();
        for word in [
            16u32,
            0x0001_0000,
            1,
            0xfffd_0002,
            24,
            28,
            36,
            0xfffd_0002,
            24,
            1,
            1,
            1,
            0,
            0,
            0,
        ] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0, 0xff, 0xff]);
        bytes
    }

    #[test]
    fn stored_legacy_icon_values_keep_their_label_and_installed_names_win() {
        let mut registry = ThemeRegistry::default();
        assert_eq!(
            registry.label(PickerKind::Icon, "*:-HighContrast"),
            "FlameWM Breeze"
        );
        assert_eq!(
            registry.label(PickerKind::Icon, "HighContrast"),
            "High Contrast"
        );
        assert_eq!(registry.label(PickerKind::Icon, "custom"), "custom");
        assert_eq!(registry.label(PickerKind::Cursor, ""), "Default");
        registry.icon.push(item("breeze-dark", "Installed Breeze"));
        assert_eq!(
            registry.label(PickerKind::Icon, "breeze-dark"),
            "Installed Breeze"
        );
        assert_eq!(
            registry.label(PickerKind::Icon, "*:-HighContrast"),
            "FlameWM Breeze"
        );
    }

    #[test]
    fn icon_picker_lists_bundled_defaults_and_installed_system_themes() {
        let ids =
            |items: &[ThemeItem]| items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        let names = |items: &[ThemeItem]| {
            items
                .iter()
                .map(|item| item.name.clone())
                .collect::<Vec<_>>()
        };
        let empty = with_bundled_icon_themes(Vec::new());
        assert_eq!(ids(&empty), ["breeze"]);
        let found = with_bundled_icon_themes(vec![
            item("Papirus", "Papirus"),
            item("breeze", "Custom display name"),
            item("candy-icons", "Candy"),
        ]);
        assert_eq!(ids(&found), ["breeze", "candy-icons", "Papirus"]);
        assert_eq!(names(&found), ["breeze", "Candy", "Papirus"]);
        assert_eq!(found.len(), 3);
        let only_cursor = item("Bibata", "Bibata");
        let mut registry = ThemeRegistry::default();
        registry.cursor.push(only_cursor);
        assert_eq!(registry.cursor[0].name, "Bibata");
    }

    #[test]
    fn scan_lists_and_previews_system_icon_and_cursor_themes() {
        let data = std::env::temp_dir().join(format!(
            "flamewm-settings-system-themes-{}",
            std::process::id()
        ));
        let theme = data.join("icons/SystemPack");
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(theme.join("16x16/apps")).unwrap();
        std::fs::create_dir_all(theme.join("cursors")).unwrap();
        std::fs::write(
            theme.join("index.theme"),
            "[Icon Theme]\nName=System Pack\nDirectories=16x16/apps\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .unwrap();
        std::fs::write(
            theme.join("16x16/apps/folder.ppm"),
            b"P6\n1 1\n255\n\xff\x00\x00",
        )
        .unwrap();
        std::fs::write(theme.join("cursors/left_ptr"), one_pixel_xcursor()).unwrap();

        let registry = scan(std::slice::from_ref(&data));
        assert!(
            registry
                .icon
                .iter()
                .any(|item| item.id == "SystemPack" && !item.previews.is_empty())
        );
        assert!(
            registry
                .cursor
                .iter()
                .any(|item| item.id == "SystemPack" && !item.previews.is_empty())
        );
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn selected_preview_borrows_cached_thumbnail_or_returns_placeholder() {
        let image = PreviewImage {
            source: "folder".to_owned(),
            width: 1,
            height: 1,
            pixels: Arc::new(vec![30, 40, 50, 255]),
        };
        let mut registry = ThemeRegistry {
            icon: vec![ThemeItem {
                previews: vec![image.clone()],
                ..item("breeze", "breeze")
            }],
            cursor: vec![],
        };
        let preview = registry
            .selected_preview(PickerKind::Icon, "breeze")
            .expect("cached");
        assert!(std::ptr::eq(
            preview,
            registry.icon[0].previews.first().unwrap()
        ));
        assert_eq!(
            registry.selected_preview(PickerKind::Icon, ""),
            Some(preview)
        );
        assert_eq!(registry.selected_preview(PickerKind::Icon, "Removed"), None);
        assert_eq!(
            registry.selected_preview(PickerKind::Icon, "*:-HighContrast"),
            None
        );
        registry = ThemeRegistry::default(); // a rescan invalidates the old cache
        assert!(
            registry
                .selected_preview(PickerKind::Icon, "breeze")
                .is_none()
        );
    }

    #[test]
    fn cursor_picker_includes_all_installed_themes_with_previews() {
        let with_preview = |id: &str, name: &str| ThemeItem {
            previews: vec![PreviewImage {
                source: "left_ptr".to_owned(),
                width: 1,
                height: 1,
                pixels: Arc::new(vec![255, 255, 255, 255]),
            }],
            ..item(id, name)
        };
        let picked = with_installed_cursor_themes(vec![
            with_preview("Bibata-Modern-Ice", "Bibata"),
            with_preview("Oxygen_Black", "Oxygen Black"),
            with_preview("MacTahoe-dark-cursors", "Upstream name"),
            with_preview("oxy-white", "Oxy White"),
            item("Oxygen_Blue", "Oxygen Blue"), // no usable preview
            with_preview("MacTahoeX", "Not a MacTahoe variant"),
        ]);
        assert_eq!(
            picked
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            [
                "MacTahoe-dark-cursors",
                "oxy-white",
                "Oxygen_Black",
                "Bibata-Modern-Ice",
                "MacTahoeX"
            ]
        );
        assert_eq!(picked[0].name, "MacTahoe");
        assert_eq!(picked[2].name, "Oxygen Black");
        assert_eq!(THEME_ROW_SLOTS, 32);
        assert_eq!(
            preview_node(PickerKind::Icon, 3, 1),
            "theme-icon-preview-3-1"
        );
        assert_eq!(
            preview_node(PickerKind::Cursor, 3, 0),
            "theme-cursor-preview-3"
        );
        assert_eq!(SELECTED_ICON_PREVIEW_NODE, "icon-theme-selected-preview");
    }

    #[test]
    fn install_dir_is_user_data_only_and_search_puts_user_home_first() {
        let xdg = |pairs: &[(&str, &str)]| {
            flamewm_api::paths::XdgDirs::from_lookup(|key| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| std::ffi::OsString::from(*value))
            })
        };
        assert_eq!(
            xdg(&[("HOME", "/home/u")]).data_dir(),
            Some(Path::new("/home/u/.local/share"))
        );
        assert_eq!(
            xdg(&[("HOME", "/home/u"), ("XDG_DATA_HOME", "/xdg")]).data_dir(),
            Some(Path::new("/xdg"))
        );
        assert_eq!(
            xdg(&[("XDG_DATA_HOME", "")]).data_dir(),
            None,
            "never install into a system prefix"
        );
        assert_eq!(
            theme_data_dirs(&xdg(&[
                ("HOME", "/home/u"),
                ("XDG_DATA_DIRS", "/opt/share:")
            ])),
            vec![
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/opt/share"),
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        );
        assert_eq!(
            theme_data_dirs(&xdg(&[("HOME", "/home/u")])),
            vec![
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        );
    }

    #[test]
    fn install_error_mapping_uses_a_fake_installer() {
        let unsupported = install_with(
            |_, _, _, _| Err(ImportError::UnsupportedFormat("theme.tar.xz".to_owned())),
            Path::new("/src/theme.tar.xz"),
            Path::new("/icons"),
        );
        let message = unsupported.expect_err("xz must be rejected");
        assert!(
            message.contains("theme.tar.xz") && message.contains(".txz"),
            "{message}"
        );

        let collision = install_with(
            |_, _, _, _| Err(ImportError::IdCollision("Papirus".to_owned())),
            Path::new("/src/Papirus"),
            Path::new("/icons"),
        );
        assert!(
            collision
                .expect_err("collision")
                .contains("already installed")
        );

        let calls = Cell::new(0);
        let installed = install_with(
            |source, icons, options, _| {
                calls.set(calls.get() + 1);
                assert!(!options.overwrite, "a fresh install never overwrites");
                assert_eq!(source, Path::new("/src/ok.tgz"));
                assert_eq!(icons, Path::new("/icons"));
                Ok(InstalledTheme {
                    id: "ok".to_owned(),
                    kind: ThemeKind::Cursor,
                    root: PathBuf::from("/icons/ok"),
                })
            },
            Path::new("/src/ok.tgz"),
            Path::new("/icons"),
        )
        .expect("fake installer succeeds");
        assert_eq!(calls.get(), 1);
        assert_eq!(installed.id, "ok");
    }

    #[test]
    fn cursor_preview_maps_to_straight_rgba_image() {
        let image = cursor_image(CursorPreview {
            nominal_size: 24,
            width: 2,
            height: 1,
            hotspot: (0, 0),
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 0],
        });
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(*image.pixels, vec![1, 2, 3, 255, 4, 5, 6, 0]);
    }

    fn with_cursor_preview(id: &str, name: &str) -> ThemeItem {
        ThemeItem {
            previews: vec![PreviewImage {
                source: "left_ptr".to_owned(),
                width: 1,
                height: 1,
                pixels: Arc::new(vec![255, 255, 255, 255]),
            }],
            ..item(id, name)
        }
    }

    #[test]
    fn cursor_picker_orders_breeze_adwaita_then_mactahoe_oxygen_then_rest() {
        let picked = with_installed_cursor_themes(vec![
            with_cursor_preview("zeta", "Zeta"),
            with_cursor_preview("Oxygen_White", "Oxygen White"),
            with_cursor_preview("MacTahoe-dark-cursors", "MacTahoe"),
            with_cursor_preview("Adwaita", "Adwaita"),
            with_cursor_preview("breeze_cursors", "Breeze"),
            with_cursor_preview("FlameWM-Breeze-Dark", "FlameWM Breeze Dark"),
        ]);
        let ids: Vec<&str> = picked.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "breeze_cursors",
                "FlameWM-Breeze-Dark",
                "Adwaita",
                "MacTahoe-dark-cursors",
                "Oxygen_White",
                "zeta",
            ]
        );
    }

    #[test]
    fn incomplete_cursor_themes_carry_warning_label() {
        assert_eq!(cursor_label("Partial", (14, 15)), "Partial (incomplete)");
        assert_eq!(cursor_label("Full", (15, 15)), "Full");
    }

    #[test]
    fn cursor_coverage_counts_raw_and_alias_names() {
        let root = env::temp_dir().join(format!("flamewm-picker-coverage-{}", std::process::id()));
        let cursors = root.join("cursors");
        std::fs::create_dir_all(&cursors).expect("cursors dir");
        std::fs::write(cursors.join("left_ptr"), b"x").expect("left_ptr");
        std::fs::create_dir(cursors.join("directory-only")).expect("cursor-shaped directory");
        assert_eq!(
            cursor_coverage(&root),
            (1, 15),
            "left_ptr covers only default"
        );
        for name in STANDARD_CURSOR_NAMES {
            std::fs::write(cursors.join(name), b"x").expect("raw name");
        }
        assert_eq!(cursor_coverage(&root), (15, 15));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn breeze_icon_theme_has_a_label_without_installed_item() {
        let registry = ThemeRegistry::default();
        assert_eq!(registry.label(PickerKind::Icon, "breeze"), "Breeze");
    }
}
