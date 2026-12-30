use super::*;
use std::time::SystemTime;

/// Once startup (wallpaper decode, icon loads, first paints) has settled, its freed heap is handed
/// back.
pub(crate) const STARTUP_HEAP_TRIM_DELAY: Duration = Duration::from_secs(10);

pub(crate) const SLOT_COUNT: usize = 128;

pub(crate) const BLANK_ROW_IDS: [&str; 7] = [
    "menu-row-terminal",
    "menu-row-folder",
    "menu-row-note",
    "menu-row-widgets",
    "menu-row-desktop",
    "menu-row-icons",
    "menu-row-settings",
];

pub(crate) const ENTRY_ROW_IDS: [&str; 6] = [
    "menu-row-empty-trash",
    "menu-row-rename",
    "menu-row-shortcut",
    "menu-row-convert",
    "menu-row-properties",
    "menu-row-delete",
];

/// Rows of the sticky-note menu. Its root `sticky-menu` is hosted by the menu popup window too.
#[allow(dead_code)] // clippy: no reader in this crate yet
pub(crate) const STICKY_ROW_IDS: [&str; 6] = [
    "sticky-row-yellow",
    "sticky-row-pink",
    "sticky-row-blue",
    "sticky-row-green",
    "sticky-row-bold",
    "sticky-row-delete",
];

#[derive(Clone)]
pub(crate) struct LauncherMeta {
    pub(crate) icon: String,
    pub(crate) name: String,
    pub(crate) valid: bool,
    /// File identity captured when this entry was parsed; an unchanged stamp reuses the entry
    /// after a rescan instead of re-reading and re-parsing the `.desktop` file.
    pub(crate) stamp: LauncherStamp,
}

/// Cheap file identity for launcher cache reuse (`len` plus last modification time). `linked` says the
/// desktop entry is a symlink, so its `len` and `modified` describe a target outside the desktop folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LauncherStamp {
    pub(crate) len: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) linked: bool,
}

/// Desktop selection outline last written to the document: accent and the exact selected set.
/// Selection is outline-only, so there is no fill to track. A sync whose inputs match this
/// snapshot issues no document writes. The rubber path keeps `selected` current toggle by toggle,
/// so the next sync does not rescan or rewrite the tiles the band already painted.
pub(crate) struct SelectionVisuals {
    pub(crate) accent: UiColor,
    pub(crate) selected: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKind {
    Blank,
    Entry,
    ConvertWheel,
    Sticky,
    Widget,
    WidgetGallery,
    WidgetConfig,
}

pub(crate) struct MenuState {
    pub(crate) kind: MenuKind,
    pub(crate) anchor: Point,
    pub(crate) output: OutputId,
    pub(crate) selected_id: Option<String>,
}

pub(crate) struct ClickRecord {
    pub(crate) id: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) at: Instant,
}

/// Layout inputs a rubber snapshot reads: grid dims per output, the fallback grid, the default
/// output, and the item set in model order (id, output, cell). Equal keys yield equal snapshots.
pub(crate) struct RubberLayoutKey {
    grid: GridConfig,
    output_grids: BTreeMap<OutputId, GridConfig>,
    default_output: OutputId,
    items: Vec<(String, OutputId, Cell)>,
}

impl RubberLayoutKey {
    pub(crate) fn capture(state: &DesktopState) -> Self {
        Self {
            grid: state.grid,
            output_grids: state.output_grids.clone(),
            default_output: state.default_output.clone(),
            items: state
                .model
                .items()
                .map(|item| (item.id.clone(), item.output.clone(), item.cell))
                .collect(),
        }
    }

    pub(crate) fn matches(&self, state: &DesktopState) -> bool {
        if self.grid != state.grid
            || self.default_output != state.default_output
            || self.output_grids != state.output_grids
        {
            return false;
        }
        let mut live = state.model.items();
        self.items.iter().all(|(id, output, cell)| {
            live.next()
                .is_some_and(|item| item.id == *id && item.output == *output && item.cell == *cell)
        }) && live.next().is_none()
    }
}

pub(crate) struct DesktopState {
    pub(crate) directory: PathBuf,
    pub(crate) model: DesktopModel,
    pub(crate) grid: GridConfig,
    pub(crate) output_grids: BTreeMap<OutputId, GridConfig>,
    pub(crate) entry_scale_percent: u16,
    pub(crate) output_geometries: Vec<(OutputId, Rect)>,
    /// Root-sized surface this desktop paints; updated when a RandR/root `ConfigureNotify`
    /// changes the root extent (see `surface_after_root_resize`).
    pub(crate) surface: Rect,
    pub(crate) default_output: OutputId,
    /// Output under the pointer at its latest event. Monitor-centred desktop surfaces open here.
    /// It can name an output that was since unplugged, so read it through `live_output`.
    pub(crate) pointer_output: OutputId,
    pub(crate) icons: projection::ParallelIconService,
    pub(crate) icon_slots: Vec<Option<IconKey>>,
    /// Inputs last projected into each slot; equal inputs skip re-projection.
    pub(crate) slot_inputs: Vec<Option<SlotInputs>>,
    /// False until the first slot pass has cleared every empty slot.
    pub(crate) slots_primed: bool,
    /// Last `projected_cells` result with the exact inputs it was computed from.
    pub(crate) projected_cache: Option<ProjectedCellsCache>,
    pub(crate) layout_path: PathBuf,
    pub(crate) sticky: sticky::StickyState,
    pub(crate) widgets: widgets::WidgetState,
    pub(crate) selection: SelectionModel,
    /// Selection styling last projected; equal inputs skip the per-item document writes.
    pub(crate) selection_visuals: Option<SelectionVisuals>,
    pub(crate) selection_start: Option<Point>,
    /// Latest rubber pointer position; applied once per flush so motion never redraws per event.
    pub(crate) rubber_pending: Option<Point>,
    pub(crate) selection_output: Option<OutputId>,
    /// Item rects frozen at rubber-gesture start; empty outside a gesture. Each item shares the
    /// gesture's spatial index (see `crate::rubber::RubberItem`).
    pub(crate) rubber_items: Vec<RubberItem>,
    /// Layout inputs `rubber_items` was frozen from; `None` outside a gesture.
    pub(crate) rubber_layout_key: Option<RubberLayoutKey>,
    /// Overlay rect currently shown; `None` while hidden (initially hidden by the first-paint guard).
    pub(crate) selection_overlay: Option<Rect>,
    /// Sends the rubber band to a compositor that draws it; see `crate::rubber::MarqueeLink`.
    pub(crate) marquee: crate::entry::rubber::MarqueeLink,
    pub(crate) item_drag: Option<ItemDrag>,
    /// Latest item-drag pointer; applied once per flush so motion never rebuilds the ghost.
    pub(crate) drag_pending: Option<(f32, f32)>,
    pub(crate) launchers: BTreeMap<PathBuf, LauncherMeta>,
    /// Off-turn launcher reads (stamp and parse); completion arrives on the reactor wake fd.
    pub(crate) launcher_jobs: LauncherJobs,
    /// Generation of the read still awaited for each launcher path. A finished read lands only when
    /// its generation matches here; a path with no entry has no read in flight.
    pub(crate) launcher_pending: BTreeMap<PathBuf, u64>,
    /// Source of `launcher_pending` generations; each new read takes the next value.
    pub(crate) launcher_generation: u64,
    /// When the symlinked launchers are next restatted. Their targets live outside the desktop folder,
    /// so the folder watch never names them. `None` while no cached launcher is a symlink.
    pub(crate) launcher_link_recheck: Option<Instant>,
    /// Double-clicks on launchers whose first read is still in flight, oldest first, each with the
    /// time it was made. Each runs when its read lands, unless its wait passes
    /// `DEFERRED_OPEN_MAX_WAIT`. Bounded by `DEFERRED_OPEN_CAP`; cleared on a workspace switch.
    pub(crate) deferred_opens: std::collections::VecDeque<(PathBuf, Instant)>,
    pub(crate) menu: Option<MenuState>,
    /// Rects of the menus and confirm currently shown (logical px); empty when none is open.
    pub(crate) menu_rects: Vec<Rect>,
    /// Device scale the current output layout was resolved at. A live scale that differs from it
    /// re-runs the layout; it is a change detector, not a value read at startup.
    pub(crate) layout_device_scale: f64,
    /// Popup window hosting the blank desktop menu; `None` only in headless tests.
    pub(crate) menu_popup: Option<super::menu_popup::MenuPopup>,
    pub(crate) wheel_hover: Option<usize>,
    /// Sector and accent of the highlight raster already uploaded; an equal pair reuses it.
    pub(crate) wheel_highlight: Option<(usize, [u8; 3])>,
    pub(crate) wheel_mode: WheelMode,
    /// Paths awaiting the shared confirm. `Some` with no paths is the Empty Trash confirm.
    pub(crate) pending_delete: Option<Vec<PathBuf>>,
    /// Resolved multi-select open awaiting the shared confirm. Cleared by every `pending_delete` set.
    pub(crate) pending_open_batch: Option<Vec<(DesktopItemKind, PathBuf)>>,
    pub(crate) last_click: Option<ClickRecord>,
    pub(crate) dirty: Arc<AtomicBool>,
    /// Names the desktop directory watch reported since the last rescan; launcher stamps reuse
    /// cached metadata for entries a burst never touched.
    pub(crate) changed: Arc<ChangedPaths>,
    pub(crate) icons_pending: Arc<AtomicBool>,
    pub(crate) rename: Option<RenameState>,
    pub(crate) drag_ghost: Option<DragGhost>,
    /// Last closed sync wrote `desktop-rename` hidden; skip repeats until it opens again.
    pub(crate) rename_hidden_written: bool,
    /// Last closed sync wrote `desktop-drag-ghost` hidden; skip repeats until it shows again.
    pub(crate) drag_ghost_hidden_written: bool,
    pub(crate) conversion_preview: Option<ConversionPreview>,
    pub(crate) workspace: workspace_sync::WorkspaceAuthority,
    pub(crate) workspace_visual_dirty: bool,
    pub(crate) workspace_present_pending: bool,
    pub(crate) workspace_present_span: Option<flamewm_profiler::SpanGuard>,
    pub(crate) settings: SettingsSnapshot,
    pub(crate) settings_visual_dirty: bool,
    /// Shell-published forecast feed (the same payload the tray reads); revision 0 when none.
    pub(crate) weather: flamewm_api::weather::WeatherFeedSnapshot,
    pub(crate) weather_visual_dirty: bool,
    pub(crate) downloads: downloads::Organizer,
    /// Off-turn trash moves and emptying; completion arrives on the reactor wake fd.
    pub(crate) trash: TrashJobs,
    /// Move/Copy confirmation for files dropped on the wallpaper, and its progress line.
    pub(crate) drop_dialog: super::drop_dialog::DropDialog,
    /// Off-turn drop runs; completion arrives on the reactor wake fd.
    pub(crate) drop_jobs: super::drop_dialog::DropJobs,
    /// Resolved cursor theme last loaded into the live cursor owners.
    pub(crate) applied_cursor_theme: Option<String>,
    /// Pending backoff for a failed cursor theme reload; `None` after a success.
    pub(crate) cursor_theme_failure: Option<refresh::CursorThemeFailure>,
    /// Last `iconTheme` applied from the settings snapshot.
    pub(crate) icon_theme: String,
    /// Set when `iconTheme` changed; cleared once the new theme generation is installed.
    pub(crate) icon_theme_pending: bool,
    pub(crate) wallpaper_loader: wallpaper_loader::WallpaperLoader,
    /// Non-blocking control queue for derived settings (`wallpaperMeanRgb`). `None` when degraded.
    pub(crate) mutations: Option<std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    /// Loader generation whose mean was last computed; the mean is recomputed only on change.
    pub(crate) wallpaper_mean_generation: Option<u64>,
    /// Mean last published to the settings owner.
    pub(crate) published_wallpaper_mean: Option<u32>,
    /// A listing sync was started and has not completed (it failed). The next directory burst
    /// projects again even when its listing is unchanged, as it did before the listing skip.
    pub(crate) listing_projection_stale: bool,
}

#[derive(Clone)]
pub(crate) struct RenameState {
    pub(crate) item_id: String,
    pub(crate) source_path: PathBuf,
    pub(crate) buffer: String,
}

pub(crate) struct ConversionPreview {
    pub(crate) output: OutputId,
    pub(crate) cell: Cell,
    pub(crate) destination: PathBuf,
    pub(crate) result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

pub(crate) struct DragGhost {
    pub(crate) output: OutputId,
    pub(crate) source_ids: Vec<String>,
    pub(crate) kind: DesktopItemKind,
    pub(crate) icon_override: Option<String>,
    pub(crate) label: String,
    pub(crate) offset_x: f32,
    pub(crate) offset_y: f32,
    pub(crate) count: usize,
    pub(crate) visible: bool,
    /// Constant chrome (geometry, labels, icon) already projected; later motion only moves it.
    pub(crate) chrome_projected: bool,
    /// The icon raster currently shown came from the warm cache, so a drain can still replace it.
    pub(crate) icon_resolved: bool,
    /// Source tiles were already written hidden for this ghost; later flushes skip the rewrite.
    pub(crate) sources_hidden: bool,
}

#[derive(Clone)]
pub(crate) struct ItemDrag {
    pub(crate) anchor_index: usize,
    pub(crate) anchor_id: String,
    pub(crate) start_x: f32,
    pub(crate) start_y: f32,
    pub(crate) originals: Vec<OriginalItem>,
    pub(crate) moved: bool,
}

#[derive(Clone)]
pub(crate) struct OriginalItem {
    pub(crate) id: String,
    pub(crate) path: PathBuf,
    pub(crate) output: OutputId,
    pub(crate) cell: Cell,
    pub(crate) drag_cell: Cell,
}
