use super::super::*;

/// Document ids of one inline text field span (`<base>-text`, `-pre`, `-sel`, `-post`), built once.
struct FieldSpanIds {
    text: String,
    pre: String,
    sel: String,
    post: String,
}

impl FieldSpanIds {
    fn new(base: &str) -> Self {
        Self {
            text: format!("{base}-text"),
            pre: format!("{base}-pre"),
            sel: format!("{base}-sel"),
            post: format!("{base}-post"),
        }
    }
}

static ADDRESS_FIELD: std::sync::LazyLock<FieldSpanIds> =
    std::sync::LazyLock::new(|| FieldSpanIds::new("address"));
static SEARCH_FIELD: std::sync::LazyLock<FieldSpanIds> =
    std::sync::LazyLock::new(|| FieldSpanIds::new("search"));

/// Rubber-band node in ui/explorer/explorer.html: the desktop's rect style (`.selection-rectangle`).
const BAND_ID: &str = "selection-rect";

// Projection revision: incremented by every wake, action or key that can change chrome, rows or
// their inputs. A scroll wheel or a window move advances nothing, so a projection triggered only by
// the glide offset repaints the row window and the scrollbar instead of the whole window.
thread_local! {
    static STATE_EPOCH:std::cell::Cell<u64>=const { std::cell::Cell::new(0) };
}
pub(crate) fn note_state_change() {
    STATE_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}
fn state_epoch() -> u64 {
    STATE_EPOCH.with(std::cell::Cell::get)
}

/// Identity of the last full chrome projection: the revision, the app it belongs to, the window it
/// was laid out for, and the theme colours the literal fills were written with. Equal means nothing
/// outside the row pane changed. The window size is part of the key because a resize applies
/// without advancing the revision (`apply_size` has no `note_state_change`), while it moves every
/// piece of chrome the projection positions.
type ChromeKey = (u64, usize, (u32, u32), [flamewm_ui_x11::UiColor; 4]);
thread_local! {
    static CHROME_KEY:std::cell::Cell<Option<ChromeKey>>=const { std::cell::Cell::new(None) };
}

/// Everything a full row pass renders beyond the entry text: the app it belongs to, the window it
/// filled, the day its relative dates were built for, the column widths and the literal theme
/// fills. Equal means a new full pass only has to move the rows the last one filled to the current
/// glide offset.
#[derive(Clone, Copy, PartialEq)]
struct RowsKey {
    epoch: u64,
    app: usize,
    origin: usize,
    rows: usize,
    first: usize,
    day: chrono::NaiveDate,
    window_w: f32,
    name_w: f32,
    mod_w: f32,
    size_w: f32,
    kind_w: f32,
    kind_shown: bool,
    view_mode: prefs::ViewMode,
    selected: flamewm_ui_x11::UiColor,
    clear: flamewm_ui_x11::UiColor,
    alternate: flamewm_ui_x11::UiColor,
    selection_fill: flamewm_ui_x11::UiColor,
}
thread_local! {
    static ROWS_KEY:std::cell::Cell<Option<RowsKey>>=const { std::cell::Cell::new(None) };
}
impl RowsKey {
    /// Equal when only the window origin (and `first`, which derives from it) can differ: a scroll
    /// moved the window without changing what any row renders.
    fn same_content(self, other: Self) -> bool {
        Self {
            origin: other.origin,
            first: other.first,
            ..self
        } == other
    }
}
/// Makes the next row pass rewrite every slot, for inputs `RowsKey` does not carry.
pub(crate) fn forget_written_rows() {
    ROWS_WRITTEN_KEY.with(|cell| cell.set(None));
}
// Item index last written to each DOM row slot, and the row-pass inputs that produced it. A slot
// is skipped only while it still shows that item under the same inputs. The array is never
// rotated: a rotated entry would claim content the slot's node does not hold.
thread_local! {
    static ROW_WRITTEN:std::cell::RefCell<[Option<isize>;ROW_SLOTS]>=
        const { RefCell::new([None;ROW_SLOTS]) };
    static ROWS_WRITTEN_KEY:std::cell::Cell<Option<RowsKey>>=const { std::cell::Cell::new(None) };
}

/// Tab strip slots compiled into the template (`tab-0`…`tab-4`).
const TAB_SLOTS: usize = 5;

/// Context-menu entries, mirroring `MENU_ITEMS`; the per-projection offer pass uses a fixed array.
const MENU_SLOTS: usize = MENU_ITEMS.len();

/// Node ids for one sidebar slot, formatted once instead of on every projection.
struct SidebarIds {
    head: String,
    head_label: String,
    prow: String,
    place: String,
    place_label: String,
    pact: String,
    pact_eject: String,
    pact_mount: String,
    ico: [String; PLACE_ICONS.len()],
}
/// Node ids for one list row slot.
struct SlotIds {
    row: String,
    preview: String,
    grid_icon: String,
    cell: String,
    name: String,
    name_dim: String,
    grid_name: String,
    grid_name_dim: String,
    size: String,
    modified: String,
    kind: String,
    ico_thumb: String,
    lock: String,
    ico: [String; ROW_ICONS.len()],
    gico: [String; ROW_ICONS.len()],
}
/// Node ids for one Open With row.
struct ChooserIds {
    choice: String,
    label: String,
    sub: String,
    badge: String,
    icon: String,
}
/// Every template id the projection writes, built once per process. The projection runs on each
/// input and glide frame, so the roughly one thousand `format!("…-{slot}")` calls it made per frame
/// were the largest steady-state allocation source in the explorer window.
/// Body line slots in the shared dialog. A folder's Properties take about ten lines and a `.desktop`
/// file about twenty; each slot in `explorer.html` (`dialog-line-N`) is shown only while its line has text.
/// A detail line has a label cell (`dialog-key-N`) and a value cell (`dialog-value-N`).
pub(crate) const DIALOG_LINE_SLOTS: usize = 24;
/// Longest edge of the Quick Look image, in logical pixels, so the picture fits the panel beside
/// its name and metadata lines.
const PREVIEW_IMAGE_EDGE: u32 = 456;

struct IdTables {
    sidebar: Vec<SidebarIds>,
    rows: Vec<SlotIds>,
    tabs: Vec<String>,
    menus: Vec<String>,
    col_sep: [String; 3],
    col_grip: [String; 3],
    sort_asc: [String; 4],
    sort_desc: [String; 4],
    crumbs: Vec<String>,
    crumb_seps: Vec<String>,
    dialog_lines: [String; DIALOG_LINE_SLOTS],
    dialog_keys: [String; DIALOG_LINE_SLOTS],
    dialog_values: [String; DIALOG_LINE_SLOTS],
    dialog_buttons: [String; 4],
    preview_lines: [String; flamewm_explorer::preview::PREVIEW_LINES],
    chooser: Vec<ChooserIds>,
}
thread_local! {
    static ID_TABLES:RefCell<Option<Rc<IdTables>>>=const { RefCell::new(None) };
}
impl IdTables {
    fn get() -> Rc<IdTables> {
        ID_TABLES.with(|cell| {
            Rc::clone(
                cell.borrow_mut()
                    .get_or_insert_with(|| Rc::new(Self::build())),
            )
        })
    }
    fn build() -> Self {
        Self {
            sidebar: (0..SIDEBAR_SLOTS)
                .map(|slot| SidebarIds {
                    head: format!("sb-head-{slot}"),
                    head_label: format!("sb-head-label-{slot}"),
                    prow: format!("prow-{slot}"),
                    place: format!("place-{slot}"),
                    place_label: format!("place-label-{slot}"),
                    pact: format!("pact-{slot}"),
                    pact_eject: format!("pact-eject-{slot}"),
                    pact_mount: format!("pact-mount-{slot}"),
                    ico: PLACE_ICONS.map(|kind| format!("pico-{slot}-{kind}")),
                })
                .collect(),
            rows: (0..ROW_SLOTS)
                .map(|slot| SlotIds {
                    row: format!("row-{slot}"),
                    preview: format!("preview-{slot}"),
                    grid_icon: format!("grid-icon-{slot}"),
                    cell: format!("cell-{slot}"),
                    name: format!("name-{slot}"),
                    name_dim: format!("name-dim-{slot}"),
                    grid_name: format!("grid-name-{slot}"),
                    grid_name_dim: format!("grid-name-dim-{slot}"),
                    size: format!("size-{slot}"),
                    modified: format!("modified-{slot}"),
                    kind: format!("kind-{slot}"),
                    ico_thumb: format!("ico-{slot}-thumb"),
                    lock: format!("lock-{slot}"),
                    ico: ROW_ICONS.map(|kind| format!("ico-{slot}-{kind}")),
                    gico: ROW_ICONS.map(|kind| format!("gico-{slot}-{kind}")),
                })
                .collect(),
            tabs: (0..TAB_SLOTS).map(|i| format!("tab-{i}")).collect(),
            menus: MENU_ITEMS
                .iter()
                .map(|item| format!("menu-{item}"))
                .collect(),
            col_sep: ["mod", "size", "kind"].map(|key| format!("col-sep-{key}")),
            col_grip: ["mod", "size", "kind"].map(|key| format!("col-grip-{key}")),
            sort_asc: ["name", "mod", "size", "kind"].map(|key| format!("sort-{key}-asc")),
            sort_desc: ["name", "mod", "size", "kind"].map(|key| format!("sort-{key}-desc")),
            crumbs: (0..BREADCRUMB_SLOTS)
                .map(|i| format!("breadcrumb-{i}"))
                .collect(),
            crumb_seps: (0..BREADCRUMB_SLOTS)
                .map(|i| format!("crumb-sep-{i}"))
                .collect(),
            dialog_lines: std::array::from_fn(|i| format!("dialog-line-{i}")),
            dialog_keys: std::array::from_fn(|i| format!("dialog-key-{i}")),
            dialog_values: std::array::from_fn(|i| format!("dialog-value-{i}")),
            dialog_buttons: std::array::from_fn(|i| format!("dialog-b{}", i + 1)),
            preview_lines: std::array::from_fn(|i| format!("preview-line-{i}")),
            chooser: (0..CHOICE_ROWS)
                .map(|slot| ChooserIds {
                    choice: format!("openwith-choice-{slot}"),
                    label: format!("openwith-label-{slot}"),
                    sub: format!("openwith-sub-{slot}"),
                    badge: format!("openwith-badge-{slot}"),
                    icon: format!("openwith-icon-{slot}"),
                })
                .collect(),
        }
    }
}

// `HOME` resolved once: `home_dir` stats the candidate, and the address bar asks on every projection.
thread_local! {
    static HOME_DIR:std::cell::OnceCell<PathBuf>=const { std::cell::OnceCell::new() };
}
fn display_home(path: &Path) -> String {
    HOME_DIR.with(|cell| display_location(path, cell.get_or_init(home_dir)))
}

// Address bar text for the last folder: `display_location` formats a new string per call and the
// bar is re-projected on every wake, so the same folder reuses its text.
thread_local! {
    static ADDRESS_TEXT:RefCell<Option<(PathBuf,Rc<String>)>>=const { RefCell::new(None) };
}
fn cached_address(path: &Path) -> Rc<String> {
    ADDRESS_TEXT.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, text)) = cell.as_ref()
            && cached.as_path() == path
        {
            return Rc::clone(text);
        }
        let text = Rc::new(display_home(path));
        *cell = Some((path.to_path_buf(), Rc::clone(&text)));
        text
    })
}

// Tab titles, kept per tab path so a projection does not rebuild them from `file_name` (which
// allocates through `to_string_lossy`) for every tab on every wake.
thread_local! {
    static TAB_TITLES:RefCell<Vec<(PathBuf,Rc<String>)>>=const { RefCell::new(Vec::new()) };
}

// Item count for the status strip, rebuilt only when the counts change (text_ref then skips the copy).
thread_local! {
    #[allow(clippy::type_complexity)]
    static COUNT_TEXT:RefCell<Option<((usize,usize),Rc<String>)>>=const { RefCell::new(None) };
}
fn cached_count(total: usize, selected: usize) -> Rc<String> {
    COUNT_TEXT.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, text)) = cell.as_ref()
            && *cached == (total, selected)
        {
            return Rc::clone(text);
        }
        let text = Rc::new(view::items_text(total, selected));
        *cell = Some(((total, selected), Rc::clone(&text)));
        text
    })
}
// Free-space label, rebuilt only when the statvfs sample changes.
thread_local! {
    static FREE_TEXT:RefCell<Option<(Option<u64>,Rc<String>)>>=const { RefCell::new(None) };
}
fn cached_free(free: Option<u64>) -> Rc<String> {
    FREE_TEXT.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, text)) = cell.as_ref()
            && *cached == free
        {
            return Rc::clone(text);
        }
        let text = Rc::new(free.map_or_else(String::new, |bytes| {
            format!("{} free", flamewm_api::format::human_size(bytes))
        }));
        *cell = Some((free, Rc::clone(&text)));
        text
    })
}
// Drop-target status changes only when the target folder changes, not on each pointer projection.
thread_local! {
    static DROP_STATUS:RefCell<Option<(PathBuf,Rc<String>)>>=const { RefCell::new(None) };
}
fn cached_drop_status(folder: &Path) -> Rc<String> {
    DROP_STATUS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, text)) = cell.as_ref()
            && cached.as_path() == folder
        {
            return Rc::clone(text);
        }
        let text = Rc::new(format!(
            "Drop into {} · Move (Ctrl to copy)",
            folder.file_name().unwrap_or_default().to_string_lossy()
        ));
        *cell = Some((folder.to_path_buf(), Rc::clone(&text)));
        text
    })
}

/// Progress rows depend on one snapshot. The snapshot is compared, not copied, so a transfer that is
/// not advancing costs no string formatting on the exploration window's frames.
struct ProgressLabels {
    label: String,
    percent: String,
    current: String,
    bytes: String,
}
thread_local! {
    static PROGRESS_TEXT:RefCell<Option<(Option<progress::Snapshot>,Rc<ProgressLabels>)>>=const { RefCell::new(None) };
}
fn cached_progress(snapshot: Option<&progress::Snapshot>) -> Rc<ProgressLabels> {
    PROGRESS_TEXT.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, text)) = cell.as_ref()
            && cached.as_ref() == snapshot
        {
            return Rc::clone(text);
        }
        let text = Rc::new(match snapshot {
            Some(snapshot) => ProgressLabels {
                label: snapshot.label(),
                percent: format!("{}%", snapshot.percent()),
                current: snapshot
                    .current
                    .clone()
                    .unwrap_or_else(|| "Starting…".into()),
                bytes: snapshot.bytes_text(),
            },
            None => ProgressLabels {
                label: String::new(),
                percent: String::new(),
                current: "Starting…".into(),
                bytes: String::new(),
            },
        });
        *cell = Some((snapshot.cloned(), Rc::clone(&text)));
        text
    })
}

// Reused sidebar row buffer: `sidebar_rows` allocated a result vector plus one index vector per
// group on every projection.
thread_local! {
    static SIDEBAR_ROWS:RefCell<Vec<SidebarRow>>=const { RefCell::new(Vec::new()) };
}

/// Identity of the thumbnail requests one full pass makes: the listing generation, the window origin and
/// the visible-row count. The painted band (window plus overscan) follows from those two, so the glide
/// offset and the in-view flags do not change it. A projection that shows the same window re-requests
/// exactly the rows that are already queued, so the queue is left alone instead of cloning and re-hashing
/// every waiting key. `origin` (not `first`, which saturates to zero for both origin 0 and 1) is part of
/// it because a one-row scroll moves the band while the row count stays equal.
struct ThumbPassKey {
    path: PathBuf,
    revision: u64,
    origin: usize,
    rows: usize,
}
thread_local! {
    static THUMB_PASS:RefCell<Option<ThumbPassKey>>=const { RefCell::new(None) };
}
/// `true` when this pass paints a different band than the last one and must restart the queue.
fn thumb_pass_changed(tab: &flamewm_explorer::Tab, origin: usize, rows: usize) -> bool {
    THUMB_PASS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some(key) = cell.as_ref()
            && key.path == tab.path()
            && key.revision == tab.revision()
            && key.origin == origin
            && key.rows == rows
        {
            return false;
        }
        *cell = Some(ThumbPassKey {
            path: tab.path().to_path_buf(),
            revision: tab.revision(),
            origin,
            rows,
        });
        true
    })
}

// Breadcrumb labels depend only on the current path: rebuilding them on every projection walked all
// components and allocated one string plus one ancestor path per crumb.
thread_local! {
    #[allow(clippy::type_complexity)]
    static CRUMBS:RefCell<Option<(PathBuf,Rc<Vec<(String,PathBuf)>>)>>=const { RefCell::new(None) };
}
/// Whether the separator in front of crumb `slot` is shown: a visible crumb that is not the first one
/// and does not follow the root "/" segment. Pure, so the separator layout is unit-testable.
#[must_use]
pub(crate) fn crumb_separator_shown(crumbs: Option<&[(String, PathBuf)]>, slot: usize) -> bool {
    let Some(crumbs) = crumbs else { return false };
    if slot == 0 || slot >= crumbs.len() {
        return false;
    }
    crumbs[slot - 1].0 != "/"
}

fn breadcrumbs_cached(path: &Path) -> Rc<Vec<(String, PathBuf)>> {
    CRUMBS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached, crumbs)) = cell.as_ref()
            && cached.as_path() == path
        {
            return Rc::clone(crumbs);
        }
        let crumbs = Rc::new(breadcrumbs(path));
        *cell = Some((path.to_path_buf(), Rc::clone(&crumbs)));
        crumbs
    })
}

// Leading-crumb fold for the address bar, keyed by path, window width, font size and the layout
// measure. Measuring a candidate fold lays the document out, so all four inputs can affect its
// result; the measure carries the output scale and the backend that widths came from.
thread_local! {
    #[allow(clippy::type_complexity)]
    static CRUMB_FOLD:RefCell<Option<(PathBuf,u32,i32,flamewm_ui_document::MeasureSource,usize)>>=const { RefCell::new(None) };
}
/// Right inset of the address field's content box: 9px padding plus the 1px border
/// (`ui/explorer/explorer.css` `.field`).
const ADDRESS_CONTENT_INSET: f32 = 10.0;

/// Row text depends only on the entry itself, so it is formatted when the entry at a slot changes
/// instead of on every frame. `day` keeps the relative "Today"/"Yesterday" label correct at midnight.
struct LabelKey {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    directory: bool,
    symlink: bool,
    day: chrono::NaiveDate,
}
/// Everything a row shows that derives only from its entry: the three labels, the icon family, and the
/// thumbnail key. `file_icon` lowercases the extension and `ThumbKey::of` clones the path, so building
/// them per frame cost two allocations per visible row on every full projection.
struct RowLabels {
    size: String,
    modified: String,
    kind: String,
    icon: &'static str,
    thumb: Option<ThumbKey>,
}
thread_local! {
    static ROW_LABELS:RefCell<Vec<Option<(LabelKey,RowLabels)>>>=const { RefCell::new(Vec::new()) };
    /// Which slots held an entry in the last full projection. A glide frame moves those rows and touches
    /// nothing else, so it no longer re-filters the listing up to the scroll origin to rebuild them.
    static ROW_OCCUPANCY:RefCell<[bool;ROW_SLOTS]>=const { RefCell::new([false;ROW_SLOTS]) };
    /// Type-icon family each slot currently shows. `show_type_icon` hides every other family before it
    /// shows one; skipping that pass when the family is unchanged removes `ROW_ICONS.len()` document
    /// lookups per visible row per full projection, the largest per-row cost left in a scroll frame.
    static TYPE_ICON_SHOWN:RefCell<[Option<&'static str>;ROW_SLOTS]>=const { RefCell::new([None;ROW_SLOTS]) };
}
// Local date for the "Today"/"Yesterday" labels. Shares the once-per-second clock with the row labels
// (`flamewm_explorer::local_now`), so one projection never resolves the time zone twice.
fn today_cached() -> chrono::NaiveDate {
    flamewm_explorer::local_now().date_naive()
}

/// Labels for row `slot`, rebuilt only when its entry or the local date changes.
fn row_labels<'a>(
    cache: &'a mut Vec<Option<(LabelKey, RowLabels)>>,
    slot: usize,
    entry: &Entry,
    day: chrono::NaiveDate,
) -> &'a RowLabels {
    if cache.len() <= slot {
        cache.resize_with(slot + 1, || None);
    }
    let stale = match cache[slot].as_ref() {
        Some((key, _)) => {
            key.path != entry.path
                || key.size != entry.size
                || key.modified != entry.modified
                || key.directory != entry.directory
                || key.symlink != entry.symlink
                || key.day != day
        }
        None => true,
    };
    if stale {
        let labels = RowLabels {
            size: entry.size_label(),
            modified: entry.modified_label(),
            kind: view::kind_name(entry),
            icon: view::file_icon(entry),
            // The key carries a path clone and a normalised extension; remote paths never thumbnail.
            thumb: (!remote::is_remote(&entry.path))
                .then(|| ThumbKey::of(entry))
                .flatten(),
        };
        match cache[slot].as_mut() {
            // A scroll step restales every visible slot: reuse the slot's path buffer (`clone_from`)
            // instead of allocating a fresh `PathBuf` for each one.
            Some((key, old)) => {
                key.path.clone_from(&entry.path);
                key.size = entry.size;
                key.modified = entry.modified;
                key.directory = entry.directory;
                key.symlink = entry.symlink;
                key.day = day;
                *old = labels;
            }
            None => {
                cache[slot] = Some((
                    LabelKey {
                        path: entry.path.clone(),
                        size: entry.size,
                        modified: entry.modified,
                        directory: entry.directory,
                        symlink: entry.symlink,
                        day,
                    },
                    labels,
                ));
            }
        }
    }
    cache[slot]
        .as_ref()
        .map_or(&EMPTY_LABELS, |(_, labels)| labels)
}
/// Fallback for a slot the fill above did not produce (it always does): keeps the projection free of a
/// panic path if that invariant ever breaks.
static EMPTY_LABELS: RowLabels = RowLabels {
    size: String::new(),
    modified: String::new(),
    kind: String::new(),
    icon: "file",
    thumb: None,
};

/// What decides the context-menu offer. Building it is cheap; the flags it guards are not
/// (`offered_formats` walks `PATH` and stats each candidate), and an open menu re-projects on every wake.
struct MenuKey {
    context_place: Option<usize>,
    context_on_entry: bool,
    /// Menu opened on the active path/search field; its offers depend on the field's selection and text.
    context_field: bool,
    field_state: (bool, bool),
    selected: Option<PathBuf>,
    many: bool,
    in_trash: bool,
    searching: bool,
    overflow: bool,
    view_menu_open: bool,
    ark: bool,
    places_len: usize,
    /// Kind and state of the sidebar place the menu targets: mount and bookmark offers depend on them.
    place_state: Option<(bool, bool, PlaceGroup)>,
}
thread_local! {
    static MENU_ENABLED:RefCell<Option<(MenuKey,Rc<Vec<bool>>)>>=const { RefCell::new(None) };
}

impl ExplorerApp {
    /// A row drag that stays over the same drop target, scroll origin and list only moves the drag
    /// ghost; everything else `project` writes derives from state that did not change. Same position
    /// formula as `project`, so the next full projection agrees.
    pub(crate) fn project_drag_ghost(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if let Some(drag) = self.row_drag.as_ref().filter(|drag| drag.dragging) {
            doc.position("drag-ghost", drag.pointer.0 - 12.0, drag.pointer.1 + 16.0)?;
        }
        Ok(())
    }

    /// The rubber-band overlay is one rect node, the same shape and style as the desktop band
    /// (`desktop-selection`, `.selection-rectangle`). A step moves and resizes that node only; the
    /// render layer damages its old and new box, which is the union the band covers.
    pub(crate) fn project_rubber(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let band = self.rubber.and_then(|((x0, y0), (x1, y1))| {
            let width = (x1 - x0).abs();
            let height = (y1 - y0).abs();
            (width > 5.0 || height > 5.0)
                .then(|| (x0.min(x1), y0.min(y1), width.max(1.0), height.max(1.0)))
        });
        let Some((left, top, width, height)) = band else {
            doc.visible(BAND_ID, false)?;
            return Ok(());
        };
        doc.visible(BAND_ID, true)?;
        doc.position(BAND_ID, left, top)?;
        doc.size(BAND_ID, width, height)?;
        Ok(())
    }

    /// A rubber step that moved the selection: the overlay, each painted row whose selection flipped against
    /// `before` (read by `marquee_selected_slots` before the event), and the selection count. Rows that did not
    /// flip keep their text, icon and fill; a full pass would rewrite all of them.
    pub(crate) fn project_rubber_step(
        &self,
        doc: &mut impl UiDocumentAccess,
        before: &[bool; ROW_SLOTS],
        count_before: usize,
    ) -> Result<(), String> {
        self.project_rubber(doc)?;
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        let tab = self.model.tab();
        let ids = IdTables::get();
        let written = ROW_WRITTEN.with(|cell| *cell.borrow());
        for (slot, was) in before
            .iter()
            .enumerate()
            .take(flamewm_explorer::scroll::painted_slots(rows))
        {
            let index = flamewm_explorer::row_slot_index(origin, slot);
            // Only repaint a row if this DOM slot still contains the item whose selection
            // state was sampled. A recycled slot must wait for the next full row projection.
            if written[slot] != Some(index) {
                continue;
            }
            let Some(entry) = self.entry_at(index) else {
                continue;
            };
            let selected = tab.selected_paths.contains(&entry.path);
            if selected == *was {
                continue;
            }
            doc.background(
                &ids.rows[slot].row,
                if self.drop_folder.as_deref() == Some(entry.path.as_path()) || selected {
                    self.theme.selected()
                } else if index % 2 == 0 {
                    self.theme.clear()
                } else {
                    self.theme.row_alternate()
                },
            )?;
        }
        // The count text only changes when the selection size does; a band step that swaps rows keeps it.
        if tab.selected_paths.len() != count_before {
            doc.text_ref(
                "status-count",
                cached_count(tab.entries.len(), tab.selected_paths.len()).as_str(),
            )?;
        }
        Ok(())
    }

    /// Whether each `MENU_ITEMS` entry is offered for the current context, cached until that context
    /// changes. `offered_formats` walks `PATH` with a stat per directory; recomputing the flags on every
    /// wake while a menu is open put filesystem work on the UI thread per frame.
    fn menu_enabled(
        &self,
        selected: Option<&Path>,
        many: bool,
        in_trash: bool,
        searching: bool,
    ) -> Rc<Vec<bool>> {
        let place_state = self
            .context_place
            .and_then(|i| self.places.get(i))
            .map(|p| (p.removable, p.mounted(), p.group));
        let context_field = self.context_field && self.edit.is_some();
        let field_state = (self.field.has_selection(), !self.field.text.is_empty());
        MENU_ENABLED.with(|cell| {
            let mut cell = cell.borrow_mut();
            let stale = match cell.as_ref() {
                Some((cached, _)) => {
                    cached.context_place != self.context_place
                        || cached.context_on_entry != self.context_on_entry
                        || cached.context_field != context_field
                        || cached.field_state != field_state
                        || cached.selected.as_deref() != selected
                        || cached.many != many
                        || cached.in_trash != in_trash
                        || cached.searching != searching
                        || cached.overflow != self.menu_overflow
                        || cached.view_menu_open != self.view_menu_open
                        || cached.ark != self.ark
                        || cached.places_len != self.places.len()
                        || cached.place_state != place_state
                }
                None => true,
            };
            if stale {
                let flags = MENU_ITEMS
                    .iter()
                    .map(|item| self.menu_item_enabled(item, selected, many, in_trash, searching))
                    .collect::<Vec<_>>();
                *cell = Some((
                    MenuKey {
                        context_place: self.context_place,
                        context_on_entry: self.context_on_entry,
                        context_field,
                        field_state,
                        selected: selected.map(Path::to_path_buf),
                        many,
                        in_trash,
                        searching,
                        overflow: self.menu_overflow,
                        view_menu_open: self.view_menu_open,
                        ark: self.ark,
                        places_len: self.places.len(),
                        place_state,
                    },
                    Rc::new(flags),
                ));
            }
            match cell.as_ref() {
                Some((_, flags)) => Rc::clone(flags),
                // The fill above always stores a state; keep the projection panic-free if it ever did not.
                None => Rc::new(Vec::new()),
            }
        })
    }
    /// One context-menu entry's offer state; the arms cover the sidebar, entry and background menus.
    pub(crate) fn menu_item_enabled(
        &self,
        item: &str,
        selected: Option<&Path>,
        many: bool,
        in_trash: bool,
        searching: bool,
    ) -> bool {
        if self.context_field && self.edit.is_some() {
            // Path/search field menu: text commands only.
            return match item {
                "cut" | "copy" => self.field.has_selection(),
                "paste" => true,
                "selectall" => !self.field.text.is_empty(),
                _ => false,
            };
        }
        if self.context_place.is_some() {
            // Sidebar menu: bookmarks can be renamed or removed, mounted devices unmounted or ejected.
            match item {
                "placerename" | "placeremove" => {
                    self.context_place.is_some_and(|i| self.is_bookmark(i))
                }
                "unmount" | "eject" => self.context_place.is_some_and(|i| {
                    self.places
                        .get(i)
                        .is_some_and(|p| p.removable && p.mounted())
                }),
                "open" | "newtab" | "properties" => self.context_place.is_some(),
                "emptytrash" => self
                    .context_place
                    .and_then(|i| self.places.get(i))
                    .is_some_and(|place| self.is_trash_files(&place.path)),
                _ => false,
            }
        } else {
            match item {
                // Folder-only actions: a file entry offers none; a folder entry offers its own; the background offers the current folder.
                "newfolder" => !self.context_on_entry,
                "terminal" | "bookmark" | "newtab" => {
                    !self.context_on_entry || self.selected_folder().is_some()
                }
                "paste" => true,
                "emptytrash" => in_trash,
                "extract" => {
                    self.ark && self.context_on_entry && !many && selected.is_some_and(is_archive)
                }
                "extracthere" => {
                    self.context_on_entry
                        && !many
                        && selected.is_some_and(|p| {
                            !remote::is_remote(p) && crate::archive::is_native_archive(p)
                        })
                }
                "compress" => self.ark && self.context_on_entry && selected.is_some(),
                "copy" | "cut" | "trash" | "duplicate" => {
                    self.context_on_entry && selected.is_some()
                }
                // Background Properties describes the viewed folder even when a row stays selected;
                // the overflow menu stays a view/options menu.
                "properties" => {
                    (self.context_on_entry && !many && selected.is_some())
                        || (!self.context_on_entry && !self.menu_overflow)
                }
                "open" | "openwith" => self.context_on_entry && !many && selected.is_some(),
                // One item renames inline; several go through the batch field.
                "rename" => self.context_on_entry && selected.is_some(),
                // Offered only for a local regular file whose format has at least one conversion target.
                "convert" => {
                    self.context_on_entry
                        && !many
                        && selected.is_some_and(|p| {
                            !remote::is_remote(p)
                                && self.listed_is_file(p)
                                && !flamewm_conversion_core::conversion::offered_formats(p)
                                    .is_empty()
                        })
                }
                "setwallpaper" => {
                    self.context_on_entry
                        && !many
                        && selected.is_some_and(|p| {
                            !remote::is_remote(p)
                                && self.listed_is_file(p)
                                && thumbs::thumb_format(p)
                                    .is_some_and(crate::thumbs::ThumbFormat::is_image)
                        })
                }
                "opencontaining" => {
                    searching && self.context_on_entry && !many && selected.is_some()
                }
                "restore" => in_trash && self.context_on_entry && selected.is_some(),
                "hidden" | "showtype" | "connect" | "viewmode" => self.menu_overflow,
                "view-thumbnails" | "view-details" => self.menu_overflow && self.view_menu_open,
                _ => false,
            }
        }
    }

    /// Listed fact: the row at `path` is a folder. Reads the lister's row, never the filesystem.
    fn listed_is_dir(&self, path: &Path) -> bool {
        self.model
            .tab()
            .entry_for_path(path)
            .is_some_and(|entry| entry.directory)
    }
    /// Listed fact: the row at `path` is not a folder (a file, or a symlink the fill has not resolved).
    fn listed_is_file(&self, path: &Path) -> bool {
        self.model
            .tab()
            .entry_for_path(path)
            .is_some_and(|entry| !entry.directory)
    }

    pub(crate) fn project(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let window_bits = (self.window.0.to_bits(), self.window.1.to_bits());
        let chrome = (
            state_epoch(),
            std::ptr::from_ref(self) as usize,
            window_bits,
            self.chrome_colors(),
        );
        // Only a running glide or a thumb drag projects the same window from a scroll-derived wake;
        // every other projection may carry a state change the revision already records, so keep it
        // complete. A thumb drag resets the glide (`set_origin`), so the drag itself must admit the
        // fast path or every pointer motion of the drag would re-project the whole chrome.
        let scrolling = self.glide.is_animating(Instant::now()) || self.scroll_drag.is_some();
        if scrolling && CHROME_KEY.with(std::cell::Cell::get) == Some(chrome) {
            // A wheel notch, a scrollbar drag or a glide frame only moves the row window. Repaint the
            // rows and the thumb; the sides, toolbar, tabs, status strip and popups are already right.
            self.theme.project(doc)?;
            self.project_rows(doc, true)?;
            return self.project_scroll(doc);
        }
        self.theme.project(doc)?;
        let ids = IdTables::get();
        let tab = self.model.tab();
        // The metadata fill starts with the rows on screen; the window is the listing index range
        // shown. `tab.scroll` is the raw offset, not that range: it can exceed the listing after a
        // resize or a filter change (the display clamps it in `window_start`), and while search
        // results are shown it is a search-result offset. Publish the clamped folder window so the
        // fill prioritizes rows the user actually sees.
        let rows = self.visible_rows();
        let fact_start = tab.window_start(rows);
        // Publish the rows the row projection materializes, not the template's static slot
        // count: the window plus its overscan band on both sides (same range as `project_rows`).
        let band = flamewm_explorer::scroll::overscan_range(fact_start, rows, tab.entries.len());
        super::super::workers::set_fact_window(band.start, band.end);
        // The path bar always shows the folder; search text belongs to the search field only.
        match self.edit {
            Some(EditMode::Path) => doc.text_ref("address-text", &self.field.display())?,
            Some(EditMode::Mode) => doc.text_ref(
                "address-text",
                &format!("Permissions: {}|", self.field.text),
            )?,
            Some(EditMode::Select) => doc.text_ref(
                "address-text",
                &format!("Select matching: {}", self.field.display()),
            )?,
            Some(EditMode::BulkRename) => doc.text_ref(
                "address-text",
                &format!(
                    "Rename {} items to: {}",
                    self.bulk_rename.as_ref().map_or(0, Vec::len),
                    self.field.display()
                ),
            )?,
            _ => {
                let address = cached_address(tab.path());
                doc.text_ref("address-text", address.as_str())?;
            }
        }
        let crumbs: Option<Rc<Vec<(String, PathBuf)>>> = if self.edit.is_none() {
            Some(breadcrumbs_cached(tab.path()))
        } else {
            None
        };
        match crumbs.as_deref() {
            Some(crumbs) if !crumbs.is_empty() => {
                let fold = self.crumb_fold(&mut *doc, crumbs, tab.path(), &ids)?;
                self.project_crumbs(&mut *doc, crumbs, fold, &ids)?;
            }
            _ => self.project_crumbs(&mut *doc, &[], 0, &ids)?,
        }
        self.project_field_parts(
            doc,
            &ADDRESS_FIELD,
            matches!(self.edit, Some(EditMode::Path)),
            crumbs.as_ref().is_none_or(|crumbs| crumbs.is_empty()),
        )?;
        // Toolbar fields have fixed widths (the layout engine cannot shrink them): drop the path bar first, then search, so they never overlap.
        doc.visible("address", self.window.0 >= 480.0)?;
        let searching = matches!(self.edit, Some(EditMode::Search))
            || !self.model.tab().search.is_empty();
        doc.visible("search-toggle", self.window.0 >= 400.0 && !searching)?;
        doc.visible("search-field", self.window.0 >= 400.0 && searching)?;
        // The field shows only the query: a plain placeholder when empty, and the clear button while a search is active.
        match self.edit {
            Some(EditMode::Search) => {}
            _ if self.model.tab().search_rows().is_some() => {
                doc.text_ref("search-text", &self.search_text)?;
            }
            _ => doc.text_ref("search-text", "Search")?,
        }
        self.project_field_parts(
            doc,
            &SEARCH_FIELD,
            matches!(self.edit, Some(EditMode::Search)),
            true,
        )?;
        doc.visible("search-clear", self.model.tab().search_rows().is_some())?;
        for (id, mode) in [
            ("menu-view-thumbnails", prefs::ViewMode::Thumbnails),
            ("menu-view-details", prefs::ViewMode::Details),
        ] {
            doc.visible(id, self.menu_overflow && self.view_menu_open)?;
            doc.background(
                id,
                if self.view_mode == mode {
                    self.theme.selected()
                } else {
                    self.theme.clear()
                },
            )?;
        }
        doc.text_ref("menu-connect-label", "Connect to Server…")?;
        doc.text_ref(
            "menu-trash-label",
            flamewm_explorer::shift_delete::trash_row_label(self.menu_shift),
        )?;
        doc.text_ref(
            "menu-hidden-label",
            if self.model.hidden {
                "Show Hidden Files: On"
            } else {
                "Show Hidden Files: Off"
            },
        )?;
        doc.text_ref(
            "menu-showtype-label",
            if self.show_type {
                "Show Type Column: On"
            } else {
                "Show Type Column: Off"
            },
        )?;
        doc.text_ref(
            "menu-viewmode-label",
            if self.view_mode == prefs::ViewMode::Details {
                "View Mode: Details ›"
            } else {
                "View Mode: Thumbnails ›"
            },
        )?;
        doc.foreground(
            "nav-back",
            if tab.can_back() {
                self.theme.text()
            } else {
                self.theme.muted()
            },
        )?;
        doc.foreground(
            "nav-forward",
            if tab.can_forward() {
                self.theme.text()
            } else {
                self.theme.muted()
            },
        )?;
        // Native Finder-style chrome: a single tab has no visible tab strip.
        let tab_strip = self.model.tabs.len() > 1;
        doc.visible("tabs", tab_strip)?;
        if tab_strip {
            TAB_TITLES.with(|cell| -> Result<(), String> {
                let mut titles = cell.borrow_mut();
                titles.truncate(self.model.tabs.len());
                for (i, tab) in self.model.tabs.iter().enumerate() {
                    if titles
                        .get(i)
                        .is_some_and(|(cached, _)| cached.as_path() == tab.path())
                    {
                        continue;
                    }
                    let name = tab.path().file_name().unwrap_or_default().to_string_lossy();
                    let title = Rc::new(if name.is_empty() {
                        "System".to_string()
                    } else {
                        name.into_owned()
                    });
                    if let Some(slot) = titles.get_mut(i) {
                        *slot = (tab.path().to_path_buf(), title);
                    } else {
                        titles.push((tab.path().to_path_buf(), title));
                    }
                }
                for (i, id) in ids.tabs.iter().enumerate() {
                    let exists = i < self.model.tabs.len();
                    doc.visible(id, exists)?;
                    if let Some((_, title)) = titles.get(i) {
                        doc.text_ref(id, title.as_str())?;
                        doc.background(
                            id,
                            if i == self.model.active {
                                self.theme.selected()
                            } else {
                                self.theme.card()
                            },
                        )?;
                    }
                }
                Ok(())
            })?;
        } else {
            for id in &ids.tabs {
                doc.visible(id, false)?;
            }
        }
        // One reused buffer: the row list depends only on the places, and the projection runs on
        // every wake, so it no longer allocates a result vector plus one index vector per group.
        SIDEBAR_ROWS.with(|cell| -> Result<(), String> {
            let mut rows = cell.borrow_mut();
            fill_sidebar_rows(&mut rows, &self.places);
            for (slot, slot_ids) in ids.sidebar.iter().enumerate() {
                // Each slot shows either a group heading or a place button; the other element stays hidden.
                match rows.get(slot) {
                    Some(SidebarRow::Heading(title)) => {
                        doc.visible(&slot_ids.head, true)?;
                        doc.text_ref(&slot_ids.head_label, title)?;
                        doc.visible(&slot_ids.prow, false)?;
                        doc.visible(&slot_ids.place, false)?;
                    }
                    Some(SidebarRow::Place(index)) => {
                        let place = &self.places[*index];
                        let selected =
                            !place.path.as_os_str().is_empty() && place.path == tab.path();
                        let unmounted = !place.mounted();
                        doc.visible(&slot_ids.head, false)?;
                        doc.visible(&slot_ids.prow, true)?;
                        doc.visible(&slot_ids.place, true)?;
                        for (kind, icon_id) in PLACE_ICONS.iter().zip(&slot_ids.ico) {
                            doc.visible(icon_id, *kind == place.icon)?;
                        }
                        // Inline place rename: the label becomes the field.
                        if matches!(self.edit, Some(EditMode::PlaceName))
                            && self.rename_target.as_ref() == Some(&place.path)
                        {
                            doc.text_ref(&slot_ids.place_label, &self.field.display())?;
                        } else {
                            doc.text_ref(&slot_ids.place_label, &place.name)?;
                        }
                        doc.foreground(
                            &slot_ids.place_label,
                            if unmounted && place.device.is_some() {
                                self.theme.muted()
                            } else {
                                self.theme.text()
                            },
                        )?;
                        // The place under an internal drag wears the same fill as a selected row: the drop target.
                        let drop_here = self.drop_folder.as_deref() == Some(place.path.as_path());
                        doc.background(
                            &slot_ids.place,
                            if selected || drop_here {
                                self.theme.selected()
                            } else {
                                self.theme.clear()
                            },
                        )?;
                        // Device rows get a Dolphin-style button: eject while mounted, mount while not.
                        let device = place.device.is_some();
                        doc.visible(&slot_ids.pact, device)?;
                        doc.visible(&slot_ids.pact_eject, device && place.mounted())?;
                        doc.visible(&slot_ids.pact_mount, device && unmounted)?;
                    }
                    None => {
                        doc.visible(&slot_ids.head, false)?;
                        doc.visible(&slot_ids.prow, false)?;
                        doc.visible(&slot_ids.place, false)?;
                    }
                }
            }
            Ok(())
        })?;
        // Only Details shows the metadata columns; Thumbnails shows names alone.
        // The header and every row share one geometry: flow cells with identical fixed widths.
        doc.position("columns", SIDEBAR_WIDTH, header_top(tab_strip))?;
        doc.size("columns", self.window.0 - SIDEBAR_WIDTH, HEADER_HEIGHT)?;
        doc.visible("columns", self.view_mode == prefs::ViewMode::Details)?;
        // Name fills the space the fixed columns leave. Each divider sits on the left edge of its fixed column.
        let total = self.window.0 - SIDEBAR_WIDTH;
        let kind_shown = self.show_type;
        let name_w = self.widths.name_width(total, kind_shown);
        let mod_x = name_w;
        let size_x = mod_x + self.widths.modified;
        let kind_x = size_x + self.widths.size;
        doc.size("col-name", name_w, HEADER_HEIGHT)?;
        doc.size("col-mod", self.widths.modified, HEADER_HEIGHT)?;
        doc.size("col-size", self.widths.size, HEADER_HEIGHT)?;
        doc.size("col-kind", self.widths.kind, HEADER_HEIGHT)?;
        doc.visible("col-kind", kind_shown)?;
        for (i, (x, shown)) in [(mod_x, true), (size_x, true), (kind_x, kind_shown)]
            .into_iter()
            .enumerate()
        {
            doc.position(&ids.col_sep[i], x, 0.0)?;
            doc.visible(&ids.col_sep[i], shown)?;
            doc.position(&ids.col_grip[i], x - COLUMN_GRIP_HALF, 0.0)?;
            doc.visible(&ids.col_grip[i], shown)?;
        }
        // The engine has no flex-shrink, so a tall sidebar would push the status strip out of the window.
        // The body gets an explicit height: window minus toolbar/tabs, the two 1px hairlines and the status strip.
        // The root follows the settled window size too: a stale root height would keep the status strip below the window.
        doc.size("explorer", self.window.0, self.window.1)?;
        let body_h = (self.window.1 - header_top(tab_strip) - 2.0 - STATUS_STRIP_HEIGHT).max(0.0);
        doc.size("body-area", self.window.0, body_h)?;
        // The sidebar is a row child that would otherwise keep its content height and paint over the status strip.
        doc.size("places", SIDEBAR_WIDTH, body_h)?;
        // Sort direction is a drawn triangle per column; only the active column shows one.
        for (i, column) in [Column::Name, Column::Modified, Column::Size, Column::Type]
            .into_iter()
            .enumerate()
        {
            let active = self.column_sort.column == column;
            doc.visible(&ids.sort_asc[i], active && !self.column_sort.descending)?;
            doc.visible(&ids.sort_desc[i], active && self.column_sort.descending)?;
        }
        self.project_rows(doc, true)?;
        self.project_scroll(doc)?;
        self.project_rubber(doc)?;
        // Empty list space under the rows is the background context surface (rubber band and background menu).
        doc.visible("list-surface", true)?;
        let surface_top = list_top(self.model.tabs.len() > 1);
        let surface_bottom = self.window.1 - STATUS_STRIP_HEIGHT;
        doc.position("list-surface", SIDEBAR_WIDTH, surface_top)?;
        doc.size(
            "list-surface",
            (self.window.0 - SIDEBAR_WIDTH).max(1.0),
            (surface_bottom - surface_top).max(1.0),
        )?;
        // Drag ghost: the dragged file's name and type icon at half opacity, just below the pointer.
        let ghost = self.row_drag.as_ref().filter(|drag| drag.dragging);
        doc.visible("drag-ghost", ghost.is_some())?;
        if let Some(drag) = ghost {
            let folder = self.listed_is_dir(&drag.source);
            doc.text(
                "drag-ghost-label",
                drag.source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            )?;
            doc.visible("drag-ghost-folder", folder)?;
            doc.visible("drag-ghost-file", !folder)?;
            doc.position("drag-ghost", drag.pointer.0 - 12.0, drag.pointer.1 + 16.0)?;
        }
        let dragging = self.row_drag.as_ref().is_some_and(|drag| drag.dragging);
        let drag_status = if dragging {
            self.drop_folder.as_deref().map(cached_drop_status)
        } else {
            None
        };
        let status: &str = if dragging {
            drag_status.as_deref().map_or(
                "Drag onto a folder to move · Hold Ctrl to copy",
                String::as_str,
            )
        } else if self.activity.is_none()
            && self.model.status.is_empty()
            && tab.search_rows().is_none()
            && tab.search.is_empty()
            && tab.entries.is_empty()
        {
            "This folder is empty"
        } else {
            self.activity
                .as_deref()
                .unwrap_or(self.model.status.as_str())
        };
        doc.text_ref("status-message", status)?;
        let count = cached_count(tab.entries.len(), tab.selected_paths.len());
        // A capped listing keeps its mark here: the status message is replaced by the next action.
        let partial_count = tab.partial.then(|| {
            format!(
                "{} · first {} shown",
                count.as_str(),
                flamewm_explorer::MAX_LISTED_ENTRIES
            )
        });
        doc.text_ref(
            "status-count",
            partial_count.as_deref().unwrap_or_else(|| count.as_str()),
        )?;
        // Free space and usage come from an off-thread statvfs sample (see `space_for`); the bar
        // fills by the share of the filesystem in use. Nothing here touches the filesystem.
        let space = self.space_for(tab.path());
        let free = cached_free(space.map(|(free, _)| free));
        doc.text_ref("status-free", free.as_str())?;
        let used = space.map_or(0.0, |(free, total)| {
            if total > 0 {
                1.0 - free as f32 / total as f32
            } else {
                0.0
            }
        });
        doc.size("usage-fill", USAGE_TRACK_WIDTH * used.clamp(0.0, 1.0), 4.0)?;
        // The progress window and the activity entry render one shared snapshot, so
        // the strip always agrees with the window. Nothing here touches the filesystem.
        let snapshot = self.progress.as_ref();
        let job = cached_progress(snapshot);
        doc.text_ref("job-progress", &job.label)?;
        let fraction = snapshot.map_or(0.0, |s| f32::from(s.percent()) / 100.0);
        // The status label is the job's row: its own background fills left to right with the transfer.
        doc.progress_fill(
            "job-progress",
            snapshot.map(|_| flamewm_ui_x11::UiProgress {
                fraction,
                color: self.theme.selection_fill(),
            }),
        )?;
        doc.visible("progress-popup", snapshot.is_some())?;
        doc.text_ref("progress-percent", &job.percent)?;
        doc.text_ref("progress-current", &job.current)?;
        doc.text_ref("progress-bytes", &job.bytes)?;
        doc.size("progress-fill", PROGRESS_TRACK_WIDTH * fraction, 8.0)?;
        doc.visible(
            "context-popup",
            self.context.is_some() && !self.chooser_loading && self.chooser.is_none(),
        )?;
        self.project_chooser(doc)?;
        self.project_convert_picker(doc)?;
        self.project_dialog(doc)?;
        self.project_preview(doc)?;
        // A closed menu's rows are invisible behind a hidden popup. Skipping the offer pass and its
        // `MENU_ITEMS` visibility writes keeps scrolling away from probing/formatting menu state; an
        // opening menu changes the revision, so this pass always runs before its rows are shown.
        if let Some((_x, _y)) = self.context {
            let selected_path = self.selected();
            let many = self.model.tab().selected_paths.len() > 1;
            let in_trash = self.is_trash_files(tab.path());
            let searching = tab.search_rows().is_some();
            let enabled = self.menu_enabled(selected_path.as_deref(), many, in_trash, searching);
            // Offered indices, in menu order. A fixed array keeps this pass allocation-free: the menu
            // can stay open across frames, and a Vec allocated on every projection.
            let mut shown = [0usize; MENU_SLOTS];
            let mut shown_len = 0;
            for (index, menu) in ids.menus.iter().enumerate().take(MENU_ITEMS.len()) {
                let offered = enabled.get(index).copied().unwrap_or(false);
                doc.visible(menu, offered)?;
                if offered {
                    shown[shown_len] = index;
                    shown_len += 1;
                }
            }
            let (x, y) = self.context.unwrap_or_default();
            // Shared desktop context-menu metrics; hidden actions consume no space.
            let metrics = flamewm_ui_core::context_menu::MenuMetrics::canonical();
            let row_h = metrics.row_height as f32;
            let pad = metrics.padding as f32;
            // Rows that fit the window; a taller menu shows a window-sized slice that the wheel moves through.
            let fit =
                (((self.window.1 - 2.0 * pad) / row_h).floor().max(0.0) as usize).min(shown_len);
            let first = self.context_scroll.min(shown_len - fit);
            for (index, &position) in shown[..shown_len].iter().enumerate() {
                doc.visible(&ids.menus[position], index >= first && index < first + fit)?;
            }
            let height = fit as f32 * row_h + 2.0 * pad;
            // The overflow menu hangs from the right edge of its button; other menus open at the pointer.
            let left = if self.menu_overflow { x - 210.0 } else { x };
            doc.position(
                "context-popup",
                left.min(self.window.0 - 210.0).max(0.0),
                y.min(self.window.1 - height).max(0.0),
            )?;
        }
        CHROME_KEY.with(|key| key.set(Some(chrome)));
        Ok(())
    }

    /// Writes an active text field as three adjacent spans (before the selection or caret, the selection, the
    /// rest), so only the selected range carries the selection fill. `base` is `address` or `search`.
    /// Writes one inline text field span. The ids are static (`FieldSpanIds`), so an idle field
    /// costs only the compare-first visibility writes, with no per-frame id formatting.
    fn project_field_parts(
        &self,
        doc: &mut impl UiDocumentAccess,
        field: &FieldSpanIds,
        active: bool,
        idle_text_visible: bool,
    ) -> Result<(), String> {
        doc.visible(&field.text, !active && idle_text_visible)?;
        if !active {
            for id in [&field.pre, &field.sel, &field.post] {
                doc.visible(id, false)?;
            }
            return Ok(());
        }
        let (pre, sel, post) = self.field.parts();
        doc.text_ref(&field.pre, &pre)?;
        doc.text_ref(&field.sel, &sel)?;
        doc.text_ref(&field.post, &post)?;
        doc.background(&field.sel, self.theme.selection_fill())?;
        doc.visible(&field.pre, true)?;
        doc.visible(&field.sel, !sel.is_empty())?;
        doc.visible(&field.post, true)
    }

    /// Leading crumbs folded into the "…" slot: 0 shows every crumb; `fold > 0` hides slots
    /// `0..fold-1`, shows "…" in slot `fold-1` and shows the rest. Slot `fold-1` keeps its own
    /// action, so the chevron navigates to the deepest folded ancestor and repeated clicks walk
    /// up the path. The last crumb is never folded. Cached by path, window width, font size and
    /// measure identity because measuring a candidate fold lays the document out.
    fn crumb_fold(
        &self,
        doc: &mut impl UiDocumentAccess,
        crumbs: &[(String, PathBuf)],
        path: &Path,
        ids: &IdTables,
    ) -> Result<usize, String> {
        let width = self.window.0.to_bits();
        let font_size = self.theme.font_size_offset();
        let measure = flamewm_ui_document::measure_identity();
        let cached = CRUMB_FOLD.with(|cell| {
            cell.borrow()
                .as_ref()
                .filter(|(cached, key, font, cached_measure, _)| {
                    cached.as_path() == path
                        && *key == width
                        && *font == font_size
                        && *cached_measure == measure
                })
                .map(|(_, _, _, _, fold)| *fold)
        });
        if let Some(fold) = cached {
            return Ok(fold);
        }
        // Keep the address visibility used for this measurement in step with the width checked
        // below; the projection writes the same values again later.
        doc.visible("address", self.window.0 >= 480.0)?;
        doc.visible("address-text", false)?;
        // `breadcrumbs` already drops ancestors above the six slots: fold at least one slot so
        // the chevron that reaches them is present even when the deepest six crumbs fit.
        let max_fold = crumbs.len().saturating_sub(1);
        let mut fold = usize::from(path.components().count() > crumbs.len()).min(max_fold);
        self.project_crumbs(&mut *doc, crumbs, fold, ids)?;
        while fold < max_fold && !self.crumb_last_fits(&*doc, crumbs.len() - 1, ids) {
            fold += 1;
            self.project_crumbs(&mut *doc, crumbs, fold, ids)?;
        }
        CRUMB_FOLD.with(|cell| {
            *cell.borrow_mut() = Some((path.to_path_buf(), width, font_size, measure, fold));
        });
        Ok(fold)
    }

    /// Whether the last crumb's right edge stays inside the address field's content box. A
    /// missing box means the address bar is not laid out at this width, which folds nothing.
    fn crumb_last_fits(&self, doc: &impl UiDocumentAccess, slot: usize, ids: &IdTables) -> bool {
        let viewport = (self.window.0, self.window.1);
        let Some((ax, _, aw, _)) = doc.layout_box("address", viewport) else {
            return true;
        };
        let Some((cx, _, cw, _)) = doc.layout_box(&ids.crumbs[slot], viewport) else {
            return true;
        };
        cx + cw <= ax + aw - ADDRESS_CONTENT_INSET
    }

    /// Writes one breadcrumb view: labels, visibility and separator visibility for `fold`.
    fn project_crumbs(
        &self,
        doc: &mut impl UiDocumentAccess,
        crumbs: &[(String, PathBuf)],
        fold: usize,
        ids: &IdTables,
    ) -> Result<(), String> {
        for (slot, id) in ids.crumbs.iter().enumerate().take(BREADCRUMB_SLOTS) {
            let crumb = crumbs.get(slot);
            let shown = crumb.is_some() && (fold == 0 || slot >= fold || slot + 1 == fold);
            doc.visible(id, shown)?;
            if shown && let Some((label, path)) = crumb {
                // The chevron replaces the deepest folded label but keeps that slot's action.
                doc.text_ref(
                    id,
                    if fold > 0 && slot + 1 == fold {
                        "…"
                    } else {
                        label.as_str()
                    },
                )?;
                // A breadcrumb under an internal drag shows the drop-target fill, like a sidebar place.
                let drop_here = self.drop_folder.as_deref() == Some(path.as_path());
                doc.background(
                    id,
                    if drop_here {
                        self.theme.selected()
                    } else {
                        self.theme.clear()
                    },
                )?;
            }
        }
        // A non-clickable "/" between segments. The root segment already is "/", so no separator
        // follows it; the chevron is not root, so one separator follows it.
        for (slot, id) in ids.crumb_seps.iter().enumerate().take(BREADCRUMB_SLOTS) {
            let shown = if fold == 0 || slot > fold {
                crumb_separator_shown(Some(crumbs), slot)
            } else {
                slot == fold && crumbs.get(slot).is_some()
            };
            doc.visible(id, shown)?;
        }
        Ok(())
    }

    /// Literal row fills derived from the theme. A settings snapshot changes these without changing the
    /// projection revision, so they are part of both projection keys.
    fn chrome_colors(&self) -> [flamewm_ui_x11::UiColor; 4] {
        [
            self.theme.selected(),
            self.theme.clear(),
            self.theme.row_alternate(),
            self.theme.selection_fill(),
        ]
    }

    /// Scrollbar geometry: drawn only while some entries are outside the window; thumb size and position
    /// follow the window. Kept separate so a rows-only projection still updates the thumb.
    fn project_scroll(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        let (track_top, track_h) = self.scrollbar_track();
        let track_x = self.window.0 - SCROLLBAR_TRACK_WIDTH;
        if let Some((thumb_top, thumb_len)) =
            scroll::thumb_geometry(track_h, self.model.tab().filtered_count(), rows, origin)
        {
            doc.position("scroll-track", track_x, track_top)?;
            doc.size("scroll-track", SCROLLBAR_TRACK_WIDTH, track_h)?;
            doc.visible("scroll-track", true)?;
            doc.position(
                "scroll-thumb",
                track_x + SCROLLBAR_THUMB_INSET,
                track_top + thumb_top,
            )?;
            doc.size("scroll-thumb", SCROLLBAR_THUMB_WIDTH, thumb_len)?;
            doc.visible("scroll-thumb", true)?;
        } else {
            doc.visible("scroll-track", false)?;
            doc.visible("scroll-thumb", false)?;
        }
        Ok(())
    }

    /// One shared modal: four text lines and four fixed-slot buttons, labelled per dialog kind.
    /// Shows the row's decoded thumbnail, or the type icon until it is ready. A slot is rebound only when its image id changes.
    /// List rows glide: slot k draws listing row `origin + k - OVERSCAN_ROWS` at its eased offset. The overscan band
    /// (`OVERSCAN_ROWS` slots each side) is filled here too, hidden, so its rows are complete when they scroll in.
    /// Rows are filled in `scroll::slot_order`: the window, then the band the list is moving toward.
    /// A glide frame (`full == false`) only moves rows and toggles their visibility: the origin is unchanged, so each
    /// slot keeps the text, icon and background of the last full projection.
    pub(crate) fn project_rows(
        &self,
        doc: &mut impl UiDocumentAccess,
        full: bool,
    ) -> Result<(), String> {
        let top = list_top(self.model.tabs.len() > 1);
        let bottom = self.window.1 - STATUS_STRIP_HEIGHT;
        let glide = self.glide.offset(Instant::now());
        // A glide frame moves only the rows the last full pass filled: their text, icons and backgrounds
        // are already right, so the listing is not filtered again up to the scroll origin or even walked.
        if !full {
            return self.project_rows_positions(doc);
        }
        let tab = self.model.tab();
        let kind_shown = self.show_type;
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        // One snapshot of the source for all slots, same sequence as `entry_at`; slot k maps to position
        // `k - OVERSCAN_ROWS + origin` (`row_slot_index`), so the window starts at the band's first row.
        let grid_view = self.view_mode == prefs::ViewMode::Thumbnails;
        let lead = if grid_view { 0 } else { flamewm_explorer::scroll::OVERSCAN_ROWS };
        let lead_f = lead as f32;
        let painted = if grid_view {
            rows.saturating_add(self.grid_columns()).min(ROW_SLOTS)
        } else {
            flamewm_explorer::scroll::painted_slots(rows)
        };
        let first = if grid_view { origin } else { origin.saturating_sub(lead) };
        let today = today_cached();
        // A scroll wheel repeats a full projection for the same window on every glide tick. This key
        // records everything the last full pass rendered; while the glide is running and nothing else
        // moved, only the row positions need repainting. Outside a glide the pass stays complete, so a
        // fresh document never inherits rows it did not write.
        let animating = self.glide.is_animating(Instant::now());
        let total = self.window.0 - SIDEBAR_WIDTH;
        let key = RowsKey {
            epoch: state_epoch(),
            app: std::ptr::from_ref(self) as usize,
            origin,
            rows,
            first,
            day: today,
            window_w: self.window.0,
            name_w: self.widths.name_width(total, kind_shown),
            mod_w: self.widths.modified,
            size_w: self.widths.size,
            kind_w: self.widths.kind,
            kind_shown,
            view_mode: self.view_mode,
            selected: self.theme.selected(),
            clear: self.theme.clear(),
            alternate: self.theme.row_alternate(),
            selection_fill: self.theme.selection_fill(),
        };
        if animating && ROWS_KEY.with(std::cell::Cell::get) == Some(key) {
            return self.project_rows_positions(doc);
        }
        let mut window: [Option<&Entry>; ROW_SLOTS] = [None; ROW_SLOTS];
        match tab.search_rows() {
            Some(results) => {
                for (slot, entry) in results.iter().skip(first).take(painted).enumerate() {
                    window[slot] = Some(entry);
                }
            }
            // No active query (the common case): copy the window straight out of the sorted listing
            // instead of filtering from row 0 to the scroll origin on every full projection.
            None if tab.search.is_empty() => {
                for (slot, entry) in tab
                    .entries
                    .get(first..)
                    .unwrap_or_default()
                    .iter()
                    .take(painted)
                    .enumerate()
                {
                    window[slot] = Some(entry);
                }
            }
            None => {
                let rows = tab.visible_slice(first, painted);
                for (slot, entry) in rows.into_iter().enumerate() {
                    window[slot] = Some(entry);
                }
            }
        }
        // In-view flags only decide visibility; every painted row, in view or in the overscan band, is prefetched.
        let mut visible = [false; ROW_SLOTS];
        for (slot, shown) in visible.iter_mut().enumerate() {
            let y = top + (slot as f32 - lead_f + glide) * ROW_HEIGHT;
            *shown = if self.view_mode == prefs::ViewMode::Thumbnails {
                let cell_y = top + slot as f32 / self.grid_columns() as f32 * GRID_CELL_HEIGHT;
                cell_y + GRID_CELL_HEIGHT >= top && cell_y < bottom
            } else {
                y >= top - 0.5 && y < bottom
            };
        }
        // A full pass replaces the thumbnail requests, but only when the painted band changed: it follows the
        // origin and the row count, not the glide, so a glide does not re-walk the queue. Pruning and re-requesting
        // the same rows cloned every queued key and re-hashed the pending set on each wake. Search results are
        // re-ordered when the walk finishes, so they always restart. A job whose row left the band is dropped.
        if let Some(queue) = self.thumb_queue.as_ref()
            && (tab.search_rows().is_some() || thumb_pass_changed(tab, origin, rows))
        {
            self.thumbs.borrow_mut().start_pass_keeping(queue, |key| {
                // Window position `pos` holds listing row `first + pos`, painted by slot
                // `first + pos - origin + OVERSCAN_ROWS`; `first` already saturates at zero.
                window.iter().enumerate().any(|(pos, entry)| {
                    let slot = (first + pos) as isize - origin as isize + lead as isize;
                    usize::try_from(slot).is_ok_and(|slot| slot < painted)
                        && matches!(*entry, Some(entry)
                        if entry.path == key.path
                            && (entry.size == key.size || key.size == u64::from(GRID_THUMB_SIZE))
                            && entry.modified == key.modified)
                })
            });
        }
        let ids = IdTables::get();
        // Only the window origin moved since the last full pass (or nothing did): every entry is
        // the same object at a shifted index, so a slot that still shows the same item keeps its
        // text, icon and fill. `written` is indexed by DOM slot and never rotated.
        let reuse =
            ROWS_WRITTEN_KEY.with(|cell| cell.get().is_some_and(|prev| prev.same_content(key)));
        // An early return leaves the pass unrecorded, so the next pass rewrites every slot.
        ROWS_WRITTEN_KEY.with(|cell| cell.set(None));
        let mut written = ROW_WRITTEN.with(|cell| *cell.borrow());
        let occupancy = ROW_LABELS.with(|cell| -> Result<[bool; ROW_SLOTS], String> {
            let mut labels = cell.borrow_mut();
            let mut occupancy = [false; ROW_SLOTS];
            // Slot order is priority order: the window, then the band the list is moving toward. Each slot
            // touches only its own cache entries, so the order changes when a row is prepared, not what it shows.
            for slot in flamewm_explorer::scroll::slot_order(rows, self.glide.direction()) {
                let row = &ids.rows[slot];
                let grid = self.view_mode == prefs::ViewMode::Thumbnails;
                let index = if grid { (origin + slot) as isize } else { flamewm_explorer::row_slot_index(origin, slot) };
                let columns = self.grid_columns();
                let (cell_x, cell_y) = if grid {
                    cell_rect(index.max(0) as usize, columns, origin, top)
                } else {
                    (SIDEBAR_WIDTH, top + (slot as f32 - lead_f + glide) * ROW_HEIGHT)
                };
                let entry = if slot < painted {
                    usize::try_from(index)
                        .ok()
                        .and_then(|i| i.checked_sub(first))
                        .and_then(|p| window.get(p).copied().flatten())
                } else {
                    None
                };
                let in_view = if grid {
                    cell_y + GRID_CELL_HEIGHT >= top && cell_y < bottom
                } else {
                    visible[slot]
                };
                occupancy[slot] = entry.is_some();
                if let Some(entry) = entry {
                    // Contents are set even off-view, so a row that glides into view later already shows its entry.
                    doc.visible(&row.row, in_view)?;
                    let grid = self.view_mode == prefs::ViewMode::Thumbnails;
                    let _columns = self.grid_columns();
                    doc.position(&row.row, if grid { cell_x } else { SIDEBAR_WIDTH }, cell_y)?;
                    let height = if grid { GRID_CELL_HEIGHT } else { ROW_HEIGHT };
                    doc.size(
                        &row.row,
                        if grid { GRID_CELL_WIDTH } else { self.window.0 - SIDEBAR_WIDTH },
                        height.min((bottom - cell_y).max(0.0)),
                    )?;
                    // An inline edit rebinds the name cell, so it always rewrites.
                    if reuse && written[slot] == Some(index) && self.edit.is_none() {
                        continue;
                    }
                    let text = row_labels(&mut labels, slot, entry, today);

                    doc.text_ref(&row.size, &text.size)?;
                    doc.text_ref(&row.modified, &text.modified)?;
                    doc.text_ref(&row.kind, &text.kind)?;
                    doc.size(&row.modified, self.widths.modified, ROW_HEIGHT)?;
                    doc.size(&row.size, self.widths.size, ROW_HEIGHT)?;
                    doc.size(&row.kind, self.widths.kind, ROW_HEIGHT)?;
                    let details = self.view_mode == prefs::ViewMode::Details;
                    doc.visible(&row.preview, grid)?;
                    doc.visible(&row.grid_icon, grid)?;
                    doc.visible(&row.cell, details)?;
                    if grid {
                        doc.position(&row.preview, 8.0, 4.0)?;
                        // The raster's own square: flex centres by this width, not by the CSS
                        // max-width, so a wider one left every preview 8 px left of its name.
                        doc.size(&row.preview, GRID_THUMB_SIZE as f32, GRID_THUMB_SIZE as f32)?;
                        doc.position(&row.grid_icon, 8.0, 4.0)?;
                        doc.size(&row.grid_icon, 112.0, 96.0)?;
                        doc.position(&row.grid_name, 4.0, 102.0)?;
                        doc.position(&row.grid_name_dim, 4.0, 102.0)?;
                        doc.size(&row.grid_name, 120.0, 36.0)?;
                        doc.size(&row.grid_name_dim, 120.0, 36.0)?;
                    }
                    doc.visible(&row.modified, details)?;
                    doc.visible(&row.size, details)?;
                    doc.visible(&row.kind, details && kind_shown)?;
                    // Dot files show the dimmed name twin (`name-dim-*`, CSS colour). Foreground overrides cannot reach a
                    // text child, and the icon raster is shared, so the icon stays full strength.
                    // Only the visible twin is rebound: the hidden one is refreshed the next time it shows.
                    let dim = entry.name.starts_with('.');
                    doc.visible(&row.name, details && !dim)?;
                    doc.visible(&row.name_dim, details && dim)?;
                    doc.visible(&row.grid_name, grid && !dim)?;
                    doc.visible(&row.grid_name_dim, grid && dim)?;
                    if dim {
                        doc.text_ref(if grid { &row.grid_name_dim } else { &row.name_dim }, &entry.name)?;
                    } else {
                        doc.text_ref(if grid { &row.grid_name } else { &row.name }, &entry.name)?;
                    }
                    // Inline rename: the name cell shows the field with its caret; a selected stem is highlighted.
                    // While the rename runs the field is pending: it shows an ellipsis and stays highlighted,
                    // so a second Enter is visibly a no-op instead of an optimistic success.
                    if matches!(self.edit, Some(EditMode::Rename))
                        && self.rename_target.as_ref() == Some(&entry.path)
                    {
                        doc.visible(&row.name, details)?;
                        doc.visible(&row.name_dim, false)?;
                        doc.visible(&row.grid_name, grid)?;
                        doc.visible(&row.grid_name_dim, false)?;
                        let pending = self.busy;
                        let mut shown = self.field.display();
                        if pending {
                            shown.push('…');
                        }
                        doc.text_ref(if grid { &row.grid_name } else { &row.name }, &shown)?;
                        doc.background(
                            if grid { &row.grid_name } else { &row.name },
                            if pending || self.field.has_selection() {
                                self.theme.selection_fill()
                            } else {
                                self.theme.clear()
                            },
                        )?;
                    } else {
                        doc.background(if grid { &row.grid_name } else { &row.name }, self.theme.clear())?;
                    }
                    if grid {
                        self.project_grid_icon(doc, slot, entry, text.icon, text.thumb.as_ref())?;
                    } else {
                        self.project_row_icon(doc, slot, entry, text.icon, text.thumb.as_ref())?;
                    }
                    doc.background(
                        &row.row,
                        if self.drop_folder.as_deref() == Some(entry.path.as_path())
                            || tab.selected_paths.contains(&entry.path)
                        {
                            self.theme.selected()
                        } else if grid || index % 2 == 0 {
                            self.theme.clear()
                        } else {
                            self.theme.row_alternate()
                        },
                    )?;
                    written[slot] = Some(index);
                } else {
                    if !reuse || written[slot].is_some() {
                        doc.visible(&row.row, false)?;
                    }
                    written[slot] = None;
                }
            }
            Ok(occupancy)
        })?;
        ROW_WRITTEN.with(|cell| *cell.borrow_mut() = written);
        ROWS_WRITTEN_KEY.with(|cell| cell.set(Some(key)));
        ROW_OCCUPANCY.with(|cell| *cell.borrow_mut() = occupancy);
        ROWS_KEY.with(|cell| cell.set(Some(key)));
        Ok(())
    }

    /// Positions only: the rows the last full pass filled, moved to the current glide offset. Used by
    /// glide frames and by a repeated full pass for the same window.
    fn project_rows_positions(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let top = list_top(self.model.tabs.len() > 1);
        let bottom = self.window.1 - STATUS_STRIP_HEIGHT;
        let glide = self.glide.offset(Instant::now());
        let ids = IdTables::get();
        let grid = self.view_mode == prefs::ViewMode::Thumbnails;
        let rows = self.visible_rows();
        let origin = self.origin(rows);
        ROW_OCCUPANCY.with(|occupancy| -> Result<(), String> {
            for (slot, occupied) in occupancy.borrow().iter().enumerate() {
                if !*occupied {
                    continue;
                }
                let row = &ids.rows[slot];
                let (x, y) = if grid {
                    cell_rect(origin + slot, self.grid_columns(), origin, top)
                } else {
                    (SIDEBAR_WIDTH, top + (slot as f32 - flamewm_explorer::scroll::OVERSCAN_ROWS as f32 + glide) * ROW_HEIGHT)
                };
                let height = if grid { GRID_CELL_HEIGHT } else { ROW_HEIGHT };
                let in_view = y >= top - 0.5 && y < bottom;
                doc.visible(&row.row, in_view)?;
                doc.position(&row.row, x, y)?;
                doc.size(
                    &row.row,
                    if grid { GRID_CELL_WIDTH } else { self.window.0 - SIDEBAR_WIDTH },
                    height.min((bottom - y).max(0.0)),
                )?;
            }
            Ok(())
        })
    }

    pub(crate) fn project_row_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        entry: &Entry,
        icon: &'static str,
        thumb: Option<&ThumbKey>,
    ) -> Result<(), String> {
        // The key is built with the row labels, so a full pass no longer clones the path per image row.
        // Folders keep their icon in Details; only the Thumbnails grid previews their contents.
        let thumbnail = thumb
            .filter(|_| !entry.directory)
            .and_then(|key| self.row_thumbnail(key));
        let ids = IdTables::get();
        let ids = &ids.rows[slot];
        let icon_size = match self.view_mode {
            prefs::ViewMode::Thumbnails => 28.0,
            prefs::ViewMode::Details => ROW_ICON_BOX,
        };
        // Only the thumbnail branch asks `row_icon_choice`; the type branch reuses the icon family the
        // row labels already resolved instead of lowercasing the extension a second time.
        let choice = if thumbnail.is_some() {
            row_icon_choice(entry, thumbnail.as_ref())
        } else {
            RowIcon::Type(icon)
        };
        match choice {
            RowIcon::Thumbnail(id) => {
                let Some((_, pixels)) = thumbnail else {
                    return self.show_type_icon(doc, slot, icon);
                };
                // The thumbnail draws in the same square as the type glyph. The element is sized to
                // ROW_ICON_BOX explicitly, which overrides the stylesheet's larger `.row-thumb` rule:
                // the name cell never jumps when a thumbnail arrives, and the 24px rule can never
                // squeeze the 18px glyph out of its cell.
                let mut bound = self.thumb_bound.borrow_mut();
                if bound[slot] != Some(id) {
                    // A document that rejects the raster must not blank the row (or abort the whole
                    // projection, which would leave every later slot with a stale icon): fall back to
                    // the embedded type icon for this slot instead.
                    let bound_ok = doc
                        .image_rgba8_shared(
                            &ids.ico_thumb,
                            format!("explorer-thumb-{id}"),
                            THUMB_SIZE,
                            THUMB_SIZE,
                            pixels,
                        )
                        .is_ok();
                    bound[slot] = bound_ok.then_some(id);
                    if !bound_ok {
                        drop(bound);
                        return self.show_type_icon(doc, slot, icon);
                    }
                    for icon_id in &ids.ico {
                        doc.visible(icon_id, false)?;
                    }
                    doc.visible(&ids.ico_thumb, true)?;
                    TYPE_ICON_SHOWN.with(|shown| shown.borrow_mut()[slot] = None);
                }
                doc.size(&ids.ico_thumb, icon_size, icon_size)?;
            }
            RowIcon::Type(icon) => self.show_type_icon(doc, slot, icon)?,
        }
        doc.visible(&ids.lock, entry.locked)?;
        Ok(())
    }

    fn project_grid_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        entry: &Entry,
        icon: &'static str,
        thumb: Option<&ThumbKey>,
    ) -> Result<(), String> {
        let ids = IdTables::get();
        let ids = &ids.rows[slot];
        doc.visible(&ids.ico_thumb, false)?;
        // A folder still decoding shows the plain theme folder, not the generic glyph.
        let pixels = thumb.and_then(|key| self.grid_thumbnail(key)).or_else(|| {
            entry
                .directory
                .then(flamewm_explorer::thumbs::cached_folder_art)
                .flatten()
        });
        if let Some((id, pixels)) = pixels {
            let mut bound = self.grid_thumb_bound.borrow_mut();
            if bound[slot] != Some(id) {
                let ok = doc.image_rgba8_shared(&ids.preview, format!("explorer-grid-{id}"), GRID_THUMB_SIZE, GRID_THUMB_SIZE, pixels).is_ok();
                bound[slot] = ok.then_some(id);
                if !ok {
                    drop(bound);
                    doc.visible(&ids.preview, false)?;
                    return self.show_grid_type_icon(doc, slot, icon);
                }
            }
            doc.visible(&ids.grid_icon, false)?;
            doc.visible(&ids.preview, true)?;
        } else {
            doc.visible(&ids.preview, false)?;
            self.show_grid_type_icon(doc, slot, icon)?;
        }
        doc.visible(&ids.lock, entry.locked)?;
        Ok(())
    }

    fn show_grid_type_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        icon: &'static str,
    ) -> Result<(), String> {
        let ids = &IdTables::get().rows[slot];
        doc.visible(&ids.grid_icon, true)?;
        for (kind, icon_id) in ROW_ICONS.iter().zip(&ids.gico) {
            doc.visible(icon_id, *kind == icon)?;
        }
        Ok(())
    }

    fn grid_thumbnail(&self, key: &ThumbKey) -> Option<(u64, Arc<Vec<u8>>)> {
        let mut cache = self.thumbs.borrow_mut();
        let request = ThumbKey { size: u64::from(GRID_THUMB_SIZE), ..key.clone() };
        match cache.lookup(&request) {
            Lookup::Ready(id, pixels) => Some((id, pixels)),
            Lookup::Failed => None,
            Lookup::Missing => {
                if !self.hidden.is_hidden()
                    && cache.begin(&request)
                    && let Some(queue) = &self.thumb_queue
                    && !queue.push(request.clone())
                {
                    cache.discard(&request);
                }
                None
            }
        }
    }

    /// Shows one embedded `row-*.svg` family icon and hides the thumbnail. The family name always
    /// comes from `view::file_icon`, whose values are the compiled `ROW_ICONS`. The glyph is sized
    /// explicitly so it stays visible even if the stylesheet's `.row-ico` box changes.
    pub(crate) fn show_type_icon(
        &self,
        doc: &mut impl UiDocumentAccess,
        slot: usize,
        icon: &'static str,
    ) -> Result<(), String> {
        // A full projection re-renders every visible row; most rows keep the same family, so the
        // hide-all/show-one pass is skipped unless the slot's icon or its thumbnail binding changed.
        let unchanged = self.thumb_bound.borrow()[slot].is_none()
            && TYPE_ICON_SHOWN.with(|shown| shown.borrow()[slot]) == Some(icon);
        let icon_size = match self.view_mode {
            prefs::ViewMode::Thumbnails => 28.0,
            prefs::ViewMode::Details => ROW_ICON_BOX,
        };
        let ids = IdTables::get();
        let ids = &ids.rows[slot];
        if unchanged {
            if let Some(icon_id) = ROW_ICONS
                .iter()
                .zip(&ids.ico)
                .find_map(|(kind, id)| (*kind == icon).then_some(id))
            {
                doc.size(icon_id, icon_size, icon_size)?;
            }
            return Ok(());
        }
        self.thumb_bound.borrow_mut()[slot] = None;
        doc.visible(&ids.ico_thumb, false)?;
        for (kind, icon_id) in ROW_ICONS.iter().zip(&ids.ico) {
            let shown = *kind == icon;
            doc.visible(icon_id, shown)?;
            if shown {
                doc.size(icon_id, icon_size, icon_size)?;
            }
        }
        TYPE_ICON_SHOWN.with(|shown| shown.borrow_mut()[slot] = Some(icon));
        Ok(())
    }

    /// Cached thumbnail for an image row. A cache miss queues one decode and shows the type icon meanwhile.
    /// Every painted row queues a decode, the window first and the overscan band after it (`slot_order`), so the
    /// rows that scroll in are already decoded. Rows outside the band never reach here.
    /// A covered window queues none: its uncover projection requests the visible rows again.
    pub(crate) fn row_thumbnail(&self, key: &ThumbKey) -> Option<(u64, Arc<Vec<u8>>)> {
        let mut cache = self.thumbs.borrow_mut();
        match cache.lookup(key) {
            Lookup::Ready(id, pixels) => Some((id, pixels)),
            Lookup::Failed => None,
            Lookup::Missing => {
                if !self.hidden.is_hidden() && cache.begin(key)
                    && let Some(queue)=&self.thumb_queue
                    // A full queue must not strand the pending mark: drop it so the row asks again.
                    && !queue.push(key.clone())
                {
                    cache.discard(key);
                }
                None
            }
        }
    }

    /// Title, body lines and the four button slots (`None` hides a slot) for an open dialog.
    pub(crate) fn dialog_model(
        dialog: &Dialog,
    ) -> (String, Vec<String>, [Option<&'static str>; 4]) {
        match dialog {
            Dialog::Properties {
                props, size, page, ..
            } => {
                // Same order as the common file dialogs: type and location, size and contents, then the
                // timestamps, permissions and owner.
                let kind = if props.is_dir {
                    "Folder"
                } else if props.link_target.is_some() {
                    "Link"
                } else {
                    "File"
                };
                let location = props
                    .path
                    .parent()
                    .map_or_else(|| display_home(&props.path), display_home);
                let mut lines = vec![
                    format!("Type: {kind}"),
                    format!("Location: {location}"),
                    format!(
                        "Size: {}",
                        size.map_or_else(
                            || "Calculating…".to_owned(),
                            |bytes| format!(
                                "{} ({bytes} bytes)",
                                flamewm_api::format::human_size(bytes)
                            ),
                        )
                    ),
                ];
                if props.is_dir {
                    lines.push(match props.entries {
                        Some(1) => "Contents: 1 item".to_owned(),
                        Some(count) => format!("Contents: {count} items"),
                        None => "Contents: unavailable".to_owned(),
                    });
                }
                if let Some(target) = &props.link_target {
                    lines.push(format!("Link target: {}", display_home(target)));
                }
                lines.extend([
                    format!(
                        "Created: {}",
                        props
                            .created
                            .map_or("unknown".to_owned(), properties::format_modified)
                    ),
                    format!(
                        "Modified: {}",
                        props
                            .modified
                            .map_or("unknown".to_owned(), properties::format_modified)
                    ),
                    format!(
                        "Accessed: {}",
                        props
                            .accessed
                            .map_or("unknown".to_owned(), properties::format_modified)
                    ),
                    format!(
                        "Permissions: {} ({:04o})",
                        properties::mode_string(props.mode),
                        props.mode
                    ),
                    format!("Owner: uid {} · group {}", props.uid, props.gid),
                ]);
                if let Some(desktop) = &props.desktop {
                    lines.extend(properties::desktop_lines(desktop));
                }
                let buttons = match page {
                    properties::PropertiesPage::General => {
                        lines.retain(|line| {
                            !line.starts_with("Permissions:") && !line.starts_with("Owner:")
                        });
                        if !props.is_dir {
                            lines.insert(
                                3.min(lines.len()),
                                format!(
                                    "Size on disk: {} ({} bytes)",
                                    flamewm_api::format::human_size(props.allocated),
                                    props.allocated
                                ),
                            );
                        }
                        // Application-specific fields belong to Details.
                        if let Some(desktop) = &props.desktop {
                            let count = properties::desktop_lines(desktop).len();
                            lines.truncate(lines.len().saturating_sub(count));
                        }
                        [None, None, None, Some("Close")]
                    }
                    properties::PropertiesPage::Permissions => {
                        let mode = properties::mode_string(props.mode);
                        lines = vec![
                            format!("Owner: uid {}", props.uid),
                            format!("Group: gid {}", props.gid),
                            format!("Permissions: {mode} ({:04o})", props.mode),
                            format!("Owner access: {}", &mode[0..3]),
                            format!("Group access: {}", &mode[3..6]),
                            format!("Other access: {}", &mode[6..9]),
                        ];
                        [Some("Edit Permissions"), None, None, Some("Close")]
                    }
                    properties::PropertiesPage::Details => {
                        lines.clear();
                        if let Some(storage) = &props.storage {
                            lines.push(format!(
                                "Filesystem: {}",
                                storage.filesystem.as_deref().unwrap_or("Unknown")
                            ));
                            lines.push(format!(
                                "Mount point: {}",
                                storage
                                    .mount
                                    .as_deref()
                                    .map_or_else(|| "Unknown".into(), display_home)
                            ));
                            lines.push(format!(
                                "Free space: {}",
                                flamewm_api::format::human_size(storage.free)
                            ));
                            lines.push(format!(
                                "Capacity: {}",
                                flamewm_api::format::human_size(storage.total)
                            ));
                        } else {
                            lines.push("Filesystem: unavailable".into());
                        }
                        if let Some(target) = &props.link_target {
                            lines.push(format!("Link target: {}", display_home(target)));
                        }
                        if let Some(desktop) = &props.desktop {
                            lines.extend(properties::desktop_lines(desktop));
                        }
                        [None, None, None, Some("Close")]
                    }
                };
                ("Properties".into(), lines, buttons)
            }
            Dialog::Conflicts {
                sources,
                directory,
                count,
                ..
            } => {
                // One clash prompt covers the whole batch, so the answer applies to every item.
                // Show the exact source -> destination pairs (capped) before the count summary.
                const SHOWN: usize = 3;
                let mut lines = Vec::new();
                for (index, source) in sources.iter().take(SHOWN).enumerate() {
                    if index > 0 {
                        lines.push(String::new());
                    }
                    let name = source.file_name().unwrap_or(source.as_os_str());
                    lines.push(format!("Source: {}", display_home(source)));
                    lines.push(format!(
                        "Destination: {}",
                        display_home(&directory.join(name))
                    ));
                }
                if sources.len() > SHOWN {
                    lines.push(format!("… and {} more item(s)", sources.len() - SHOWN));
                }
                lines.push(format!("{count} item(s) already exist in this folder."));
                lines.push("Skip leaves the existing items unchanged.".into());
                lines.push("Keep Both adds a numbered copy beside them.".into());
                lines.push("Replace removes the existing items after confirmation.".into());
                (
                    "Items already exist".into(),
                    lines,
                    [
                        Some("Skip"),
                        Some("Keep Both"),
                        Some("Replace…"),
                        Some("Cancel"),
                    ],
                )
            }
            Dialog::Confirm { title, lines, pending } => (
                title.clone(),
                lines.clone(),
                match pending {
                    Pending::Run(..) => [Some("Run"), Some("Open with…"), None, Some("Cancel")],
                    _ => [Some("OK"), None, None, Some("Cancel")],
                },
            ),
            Dialog::HostKey { url, prompt, .. } => match prompt {
                Some(key) => (
                    "Trust this server?".into(),
                    vec![
                        format!("{} ({})", remote::display_text(url), key.key_type),
                        format!("Fingerprint {}", key.fingerprint_sha256),
                        "Compare it with the server's real fingerprint before trusting.".into(),
                        "Trusting saves the key to ~/.ssh/known_hosts.".into(),
                    ],
                    [Some("Trust Key"), None, None, Some("Cancel")],
                ),
                None => (
                    "Checking host key".into(),
                    vec![
                        format!("Fetching the host key for {}…", remote::display_text(url)),
                        String::new(),
                        String::new(),
                        String::new(),
                    ],
                    [None, None, None, Some("Cancel")],
                ),
            },
            Dialog::AuthFailed {
                url,
                password_possible,
            } => (
                "Sign-in failed".into(),
                vec![
                    format!(
                        "The server did not accept a key for {}.",
                        remote::display_text(url)
                    ),
                    "Add a key to ~/.ssh or load an ssh agent, then retry.".into(),
                    if *password_possible {
                        "The server wants a password, which FlameWM does not ask for.".into()
                    } else {
                        String::new()
                    },
                    String::new(),
                ],
                [Some("Retry"), None, None, Some("Close")],
            ),
            Dialog::Access { diagnosis } => (
                diagnosis.title.into(),
                vec![
                    diagnosis.path.display().to_string(),
                    format!("Owner: {} · Mode: {}", diagnosis.owner, diagnosis.mode),
                    diagnosis.message.clone(),
                    String::new(),
                ],
                [
                    diagnosis.fixes.first().map(|fix| fix.label()),
                    diagnosis.fixes.get(1).map(|fix| fix.label()),
                    None,
                    Some("OK"),
                ],
            ),
        }
    }

    pub(crate) fn project_dialog(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let Some(dialog) = self.dialog.as_ref() else {
            doc.visible("dialog", false)?;
            return Ok(());
        };
        doc.visible("dialog", true)?;
        doc.background("dialog", self.theme.menu())?;
        // Keep the modal inside small windows: its CSS width (460px) and fixed top are clamped to the window.
        let dialog_w = 460f32.min(self.window.0 - 16.0).max(1.0);
        let (title, lines, buttons) = Self::dialog_model(dialog);
        let properties = if let Dialog::Properties { props, .. } = dialog {
            Some(props)
        } else {
            None
        };
        doc.visible("dialog-title", properties.is_none())?;
        doc.visible("properties-heading", properties.is_some())?;
        if let Some(props) = properties {
            let name = props.path.file_name().unwrap_or(props.path.as_os_str());
            doc.text("properties-name", name.to_string_lossy().into_owned())?;
            let family = properties::icon_family(props);
            for (kind, id) in [
                ("folder", "properties-icon-folder"),
                ("pdf", "properties-icon-pdf"),
                ("source", "properties-icon-source"),
                ("file", "properties-icon-file"),
            ] {
                doc.visible(id, family == kind)?;
            }
        }
        doc.visible("properties-tabs", properties.is_some())?;
        if let Dialog::Properties { page, .. } = dialog {
            for (id, active) in [
                (
                    "properties-tab-general",
                    *page == properties::PropertiesPage::General,
                ),
                (
                    "properties-tab-permissions",
                    *page == properties::PropertiesPage::Permissions,
                ),
                (
                    "properties-tab-details",
                    *page == properties::PropertiesPage::Details,
                ),
            ] {
                if active {
                    doc.background(id, self.theme.selection_fill())?;
                } else {
                    doc.background_clear(id)?;
                }
            }
        }
        // Reserve room for the title, optional item heading, and actions.
        let shown = lines.len().min(DIALOG_LINE_SLOTS);
        // Properties draws the item name in its heading instead of the generic title line.
        let chrome_h = if properties.is_some() { 184.0 } else { 104.0 };
        // Allow wrapped paths a second line before enabling the body scrollbar.
        let desired_body_h = 24.0 * shown as f32 + if shown > 0 { 32.0 } else { 0.0 };
        let dialog_h = (chrome_h + desired_body_h).min((self.window.1 - 16.0).max(96.0));
        // The body scrolls independently, keeping the actions reachable on small
        // windows and for long .desktop metadata values.
        let body_h = desired_body_h.min((dialog_h - chrome_h).max(0.0));
        doc.size("dialog-body", (dialog_w - 34.0).max(1.0), body_h)?;
        doc.size("dialog", dialog_w, dialog_h)?;
        doc.position(
            "dialog",
            ((self.window.0 - dialog_w) / 2.0).max(0.0),
            150f32.min((self.window.1 - dialog_h).max(8.0)),
        )?;
        let ids = IdTables::get();
        doc.text("dialog-title", title)?;
        // Only Properties lines carry a label column; a Confirm or Conflicts sentence keeps full width.
        let labelled = matches!(dialog, Dialog::Properties { .. });
        let mut lines = lines.into_iter();
        for (i, row) in ids.dialog_lines.iter().enumerate() {
            let Some(line) = lines.next() else {
                // Hidden slots show nothing, so their text is not rewritten on every projection.
                doc.visible(row, false)?;
                continue;
            };
            doc.visible(row, true)?;
            let split = if labelled {
                properties::split_label(&line)
            } else {
                None
            };
            let (label, value) = split.map_or((None, line), |(label, value)| (Some(label), value));
            doc.visible(&ids.dialog_keys[i], label.is_some())?;
            if let Some(label) = label {
                doc.text(&ids.dialog_keys[i], label)?;
            }
            doc.text(&ids.dialog_values[i], value)?;
        }
        for (i, label) in buttons.iter().enumerate() {
            doc.visible(&ids.dialog_buttons[i], label.is_some())?;
            if let Some(label) = label {
                doc.text(&ids.dialog_buttons[i], (*label).to_owned())?;
            }
        }
        // The focused button carries the ring; Enter activates it (WAI-ARIA APG alertdialog).
        let focused = super::input::dialog_focus_slot(&buttons, self.dialog_focus)
            .map(|i| ids.dialog_buttons[i].as_str());
        doc.set_focus_node(focused)?;
        Ok(())
    }

    /// Non-modal Quick Look panel: fixed line slots, metadata line and an empty-state message.
    pub(crate) fn project_preview(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let preview = &self.model.preview;
        doc.visible("preview", preview.open)?;
        if !preview.open {
            return Ok(());
        }
        doc.background("preview", self.theme.menu())?;
        let Some(target) = preview.target.as_ref() else {
            return Ok(());
        };
        let w = 520f32.min(self.window.0 - 16.0).max(1.0);
        let h = 480f32.min(self.window.1 - 16.0).max(120.0);
        doc.size("preview", w, h)?;
        doc.position(
            "preview",
            ((self.window.0 - w) / 2.0).max(0.0),
            64f32.min((self.window.1 - h).max(8.0)),
        )?;
        doc.text_ref("preview-name", &target.name)?;
        doc.text(
            "preview-meta",
            format!(
                "{} · {} · {}",
                target.name,
                target.size_label(),
                target.modified_label()
            ),
        )?;
        let ids = IdTables::get();
        let content = preview
            .content
            .as_ref()
            .filter(|(cached, _)| cached.path == target.path)
            .map(|(_, content)| content);
        // The image node is bound only while an image is shown; every other content resets it, so
        // stale pixels are never left behind and the text slots own the panel again.
        if let Some(Preview::Image {
            width,
            height,
            pixels,
        }) = content
        {
            let bound = doc
                .image_rgba8_shared(
                    "preview-image",
                    format!("explorer-preview-{width}x{height}"),
                    *width,
                    *height,
                    Arc::clone(pixels),
                )
                .is_ok();
            doc.visible("preview-image", bound)?;
            if bound {
                let (fit_w, fit_h) = thumbs::fit_dimensions(*width, *height, PREVIEW_IMAGE_EDGE);
                doc.size("preview-image", fit_w as f32, fit_h as f32)?;
            } else {
                doc.image_reset("preview-image")?;
            }
        } else {
            doc.visible("preview-image", false)?;
            doc.image_reset("preview-image")?;
        }
        let (lines, empty): (&[String], &str) = match content {
            Some(Preview::Text(lines)) if !lines.is_empty() => (lines.as_slice(), ""),
            Some(Preview::Text(_)) => (&[], "Empty file"),
            Some(Preview::Image { .. }) => (&[], ""),
            Some(Preview::Binary) => (&[], "binary file"),
            Some(Preview::Unavailable) if target.directory => (&[], "Folder"),
            Some(Preview::Unavailable) => (&[], "No preview"),
            None => (&[], "Loading…"),
        };
        doc.visible("preview-empty", !empty.is_empty())?;
        doc.text("preview-empty", empty.to_owned())?;
        for (slot, id) in ids.preview_lines.iter().enumerate() {
            doc.text_ref(id, lines.get(slot).map_or("", String::as_str))?;
        }
        Ok(())
    }

    /// Sends one chooser icon request to the existing mime worker. A closed
    /// channel clears the pending marker so a later frame can retry.
    fn dispatch_chooser_icon(
        &self,
        chooser: &OpenWithChooser,
        request: crate::entry::mime::ChoiceIconRequest,
    ) {
        let sent = self
            .chooser_tx
            .send(ChooserJob::Icon {
                request_id: self.chooser_request,
                desktop_id: request.desktop_id.clone(),
                icon_name: request.icon_name,
                edge: request.edge,
                generation: request.generation,
                packaged_root: request.packaged_root,
            })
            .is_ok();
        if !sent {
            chooser.icon_request_failed(&request.desktop_id, request.generation);
        }
    }

    pub(crate) fn project_chooser(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let showing = self.chooser_loading || self.chooser.is_some();
        doc.visible("openwith-dialog", showing)?;
        if !showing {
            doc.visible("openwith-scroll-track", false)?;
            doc.visible("openwith-scroll-thumb", false)?;
            return Ok(());
        }
        // Size the chooser to the rows on this page instead of always taking the full 513px,
        // then clamp to the window so the sticky footer stays reachable at small sizes.
        let layout = super::input::chooser_layout(self.window, self.chooser.as_ref());
        doc.size("openwith-dialog", layout.w, layout.h)?;
        // The app list takes what the fixed header, pages and sticky footer leave, so the footer stays inside the window.
        doc.size("openwith-apps", (layout.w - 2.0).max(0.0), layout.apps_h)?;
        doc.position("openwith-dialog", layout.x, layout.y)?;
        doc.background("openwith-dialog", self.theme.menu())?;
        doc.background("openwith-toolbar", self.theme.card())?;
        // Page scrollbar on the app list's right edge, drawn only while the rows exceed one page.
        // Thumb geometry comes from the same helper the hit-test in input.rs uses.
        let track_x = layout.x + layout.w - 1.0 - SCROLLBAR_TRACK_WIDTH;
        let track_top = layout.y + 1.0 + super::input::CHOOSER_HEADER_H;
        if let Some((thumb_top, thumb_len)) = self
            .chooser
            .as_ref()
            .and_then(|chooser| super::input::chooser_thumb(layout.apps_h, chooser))
        {
            doc.position("openwith-scroll-track", track_x, track_top)?;
            doc.size(
                "openwith-scroll-track",
                SCROLLBAR_TRACK_WIDTH,
                layout.apps_h,
            )?;
            doc.visible("openwith-scroll-track", true)?;
            doc.position(
                "openwith-scroll-thumb",
                track_x + SCROLLBAR_THUMB_INSET,
                track_top + thumb_top,
            )?;
            doc.size("openwith-scroll-thumb", SCROLLBAR_THUMB_WIDTH, thumb_len)?;
            doc.visible("openwith-scroll-thumb", true)?;
        } else {
            doc.visible("openwith-scroll-track", false)?;
            doc.visible("openwith-scroll-thumb", false)?;
        }
        if let Some(chooser) = self.chooser.as_ref() {
            let filename = chooser
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            doc.text("openwith-title", format!("Open {filename} with"))?;
            doc.text(
                "openwith-mime",
                if chooser.show_all {
                    format!("{} · {} apps installed", chooser.mime, chooser.apps.len())
                } else {
                    format!(
                        "{} · {} compatible apps",
                        chooser.mime,
                        chooser.matching_count()
                    )
                },
            )?;
            // Nonselectable section summary: only sections that actually have
            // rows are named, so "Default app" disappears when no valid default
            // exists and "More apps" disappears until it is expanded.
            // One buffer instead of a Vec of formatted parts joined into a second String.
            let mut sections = String::new();
            for (group, count) in chooser.group_counts() {
                if count == 0 {
                    continue;
                }
                if !sections.is_empty() {
                    sections.push_str(" · ");
                }
                let _ = std::fmt::write(&mut sections, format_args!("{} ({count})", group.title()));
            }
            doc.visible("openwith-section", !sections.is_empty())?;
            doc.text("openwith-section", sections)?;
            let (choices, overscan) = chooser.page_choices_with_overscan();
            if choices.is_empty() {
                // An empty list must say why, not present a blank dialog with only Cancel.
                // Esc and the Cancel button both close the chooser (see chooser_action and the
                // chooser key handling); say so plainly instead of leaving a blank rows area.
                doc.text("openwith-title", format!("No app can open {filename}"))?;
                doc.text(
                    "openwith-mime",
                    if chooser.apps.is_empty() || chooser.show_all {
                        format!(
                            "{} — no application can open this type of file. Press Esc or Cancel to close",
                            chooser.mime
                        )
                    } else {
                        format!(
                            "{} — no compatible app found. Choose More apps to browse every installed app, or press Esc or Cancel to close",
                            chooser.mime
                        )
                    },
                )?;
            }
            let ids = IdTables::get();
            for (slot, slot_ids) in ids.chooser.iter().enumerate() {
                let id = &slot_ids.choice;
                if let Some((index, choice)) = choices.get(slot) {
                    doc.visible(id, true)?;
                    doc.text(&slot_ids.label, choice.entry.name().to_owned())?;
                    // Description line: the desktop entry's Comment, falling back to its generic
                    // name, so two same-named launchers stay tellable apart.
                    let sub = [
                        choice.entry.application.comment.as_str(),
                        choice.entry.application.generic_name.as_str(),
                    ]
                    .into_iter()
                    .map(str::trim)
                    .find(|value| !value.is_empty())
                    .unwrap_or_default();
                    doc.visible(&slot_ids.sub, !sub.is_empty())?;
                    if !sub.is_empty() {
                        doc.text(&slot_ids.sub, sub.to_owned())?;
                    }
                    let badge = match choice.group() {
                        crate::entry::mime::ChoiceGroup::Default => Some("Default"),
                        crate::entry::mime::ChoiceGroup::Suggested => None,
                        crate::entry::mime::ChoiceGroup::More => Some("More apps"),
                    };
                    doc.visible(&slot_ids.badge, badge.is_some())?;
                    if let Some(badge) = badge {
                        doc.text(&slot_ids.badge, badge.to_owned())?;
                    }
                    let icon_id = &slot_ids.icon;
                    // Resolve only this visible row, and never decode on the UI
                    // thread: a cold row is queued on the existing chooser worker
                    // and hidden until its generation-fenced result arrives.
                    match chooser.icon_state(*index) {
                        crate::entry::mime::ChoiceIconState::Ready(Some(icon)) => {
                            // Rows bind their icon by application id, so a slot reused for another app rebinds on change.
                            // A rejected raster hides the slot instead of aborting the projection: a failed bind must
                            // never leave the dialog (or the rows below it) unprojected.
                            let source =
                                format!("explorer-app-icon-{}", choice.entry.id().as_str());
                            let bound = doc
                                .image_rgba8_shared(
                                    icon_id,
                                    source,
                                    icon.width,
                                    icon.height,
                                    Arc::clone(&icon.pixels),
                                )
                                .is_ok();
                            doc.visible(icon_id, bound)?;
                        }
                        crate::entry::mime::ChoiceIconState::Ready(None)
                        | crate::entry::mime::ChoiceIconState::Pending => {
                            doc.visible(icon_id, false)?;
                        }
                        crate::entry::mime::ChoiceIconState::Request(request) => {
                            self.dispatch_chooser_icon(chooser, request);
                            doc.visible(icon_id, false)?;
                        }
                    }
                    doc.background(
                        id,
                        if chooser.selected == Some(*index) {
                            self.theme.selected()
                        } else {
                            self.theme.card()
                        },
                    )?;
                } else {
                    doc.visible(id, false)?;
                }
            }
            // One overscan row only: the next page's first row is warmed, never the whole catalog.
            if let Some(index) = overscan
                && let crate::entry::mime::ChoiceIconState::Request(request) =
                    chooser.icon_state(index)
            {
                self.dispatch_chooser_icon(chooser, request);
            }
            doc.text(
                "openwith-page",
                format!("{} / {}", chooser.page + 1, chooser.page_count()),
            )?;
            doc.visible("openwith-prev", chooser.page_count() > 1)?;
            doc.visible("openwith-next", chooser.page_count() > 1)?;
            // "More apps" is a disclosure, never a checkbox: it expands the
            // bounded list with the remaining installed applications.
            doc.text(
                "openwith-more",
                if chooser.show_all {
                    "Fewer apps".into()
                } else {
                    "More apps".into()
                },
            )?;
            doc.visible(
                "openwith-more",
                chooser.apps.iter().any(|app| !app.associated),
            )?;
            doc.visible("openwith-open", chooser.selected.is_some())?;
            doc.visible("openwith-always", chooser.selected.is_some())?;
        } else {
            doc.text("openwith-title", "Finding installed applications…".into())?;
            doc.text("openwith-mime", "Reading desktop MIME handlers".into())?;
            let ids = IdTables::get();
            for slot_ids in &ids.chooser {
                doc.visible(&slot_ids.choice, false)?;
            }
            for id in [
                "openwith-section",
                "openwith-prev",
                "openwith-next",
                "openwith-more",
                "openwith-open",
                "openwith-always",
            ] {
                doc.visible(id, false)?;
            }
            doc.text("openwith-page", String::new())?;
        }
        Ok(())
    }
}
