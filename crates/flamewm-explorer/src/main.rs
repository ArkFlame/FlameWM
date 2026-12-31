//! FlameWM Explorer — native X11 retained UI; scans and transfers have separate workers.
mod mime;
mod theme;
use flamewm_explorer::ops::{self, Verdict};
use mime::{CHOICE_ROWS, ChooserAction, OpenWithChooser};
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_clipboard::{Clipboard, FileOp};
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::{ControlClient, ControlSignal, ControlSignalClient, IFACE_SETTINGS};
use flamewm_dbus_reactor::BusKind;
use flamewm_desktop_core::{file_actions::create_new_folder, trash::Trash};
use flamewm_explorer::clipboard::{resolve_paste, settle_cut};
use flamewm_explorer::columns::{Divider, Widths};
use flamewm_explorer::jobs::{
    self, CancellationToken, Conflict, JobId, JobState, TransferSink, Undo,
};
use flamewm_explorer::preview::{self, Preview};
use flamewm_explorer::progress::{self, Snapshot};
use flamewm_explorer::remote::{self, CopyEvent, RemoteOps};
use flamewm_explorer::scroll::{self, Resize, ResizeGate, RowGlide};
use flamewm_explorer::thumbs::{self, GRID_THUMB_SIZE, Lookup, THUMB_SIZE, ThumbKey, Thumbnails};
use flamewm_explorer::view::{self, Column, ColumnSort};
use flamewm_explorer::{
    AddressTarget, BatchReport, Entry, Explorer, Place, PlaceGroup, ROW_SLOTS, SidebarRow,
    add_bookmark, display_location, fill_entry_facts_cancellable, fill_entry_facts_in_place,
    fill_sidebar_rows, home_dir, home_dir_opt, is_archive, list_directory_capped, parse_address,
    prefs,
};
use flamewm_explorer::{
    archive, places as bookmarks, properties,
    refresh::DirWatch,
    scan_gate::ScanOwner,
    search::{SearchEvent, SearchWorker},
    trash,
};
use flamewm_integrations_linux::device_watch::DeviceWatch;
use flamewm_integrations_linux::job_view::KioJobClient;
use flamewm_remote_fs::{
    Cancel as RemoteCancel, Config as RemoteConfig, Error as RemoteError, HostKeyPrompt, ListEvent,
    RemoteFs, TransferEvent, Url as RemoteUrl,
};
use flamewm_ui_x11::{
    SharedDisplay, UiActionEvent, UiActionPhase, UiControllerEvent, UiDocumentAccess, UiDragEvent,
    UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, decode_document,
    run_on_display_role_and_readable_fd,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use theme::ExplorerTheme;

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-explorer.rwr"));
/// Menu commands that also work in remote folders; every other command is refused there until its remote path exists.
const REMOTE_ACTIONS: [&str; 7] = [
    "open",
    "showtype",
    "hidden",
    "copy",
    "paste",
    "rename",
    "newfolder",
];
const MENU_ITEMS: [&str; 32] = [
    "connect",
    "showtype",
    "open",
    "openwith",
    "convert",
    "setwallpaper",
    "cut",
    "copy",
    "paste",
    "selectall",
    "rename",
    "duplicate",
    "newfolder",
    "bookmark",
    "trash",
    "properties",
    "terminal",
    "compress",
    "extract",
    "extracthere",
    "newtab",
    "opencontaining",
    "restore",
    "emptytrash",
    "placerename",
    "placeremove",
    "unmount",
    "eject",
    "hidden",
    "viewmode",
    "view-thumbnails",
    "view-details",
];
/// Sidebar rows (group headings plus places) that the template provides; extra rows are not drawn.
const SIDEBAR_SLOTS: usize = 32;
const BREADCRUMB_SLOTS: usize = 6;

// Keep the deepest ancestors when the fixed template cannot show the whole path.
fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    if remote::is_remote(path) {
        return Vec::new();
    }
    // Drop the leading components while walking instead of building a label and an ancestor path
    // for every component only to drain all but the last `BREADCRUMB_SLOTS`.
    let total = path.components().count();
    let skip = total.saturating_sub(BREADCRUMB_SLOTS);
    let mut result = Vec::with_capacity(total - skip);
    let mut ancestor = PathBuf::new();
    for (index, component) in path.components().enumerate() {
        ancestor.push(component.as_os_str());
        if index >= skip {
            result.push((
                component.as_os_str().to_string_lossy().into_owned(),
                ancestor.clone(),
            ));
        }
    }
    result
}
// Canonical geometry: paint (project) and hit-testing (cell_rect, folder_at, select bands) all derive from these.
const TOOLBAR_HEIGHT: f32 = 45.0;
const TABBAR_HEIGHT: f32 = 36.0;
const HEADER_HEIGHT: f32 = 29.0;
/// Half the hit width of a column divider grip, centred on the divider line.
const COLUMN_GRIP_HALF: f32 = 4.0;
/// Scrollbar strip on the list's right edge; the thumb is inset inside it.
const SCROLLBAR_TRACK_WIDTH: f32 = 10.0;
const SCROLLBAR_THUMB_WIDTH: f32 = 6.0;
const SCROLLBAR_THUMB_INSET: f32 = 2.0;
const ROW_HEIGHT: f32 = 35.0;
const GRID_CELL_WIDTH: f32 = 128.0;
const GRID_CELL_HEIGHT: f32 = 142.0;
fn grid_columns_for_width(width: f32) -> usize {
    (width.max(GRID_CELL_WIDTH) / GRID_CELL_WIDTH).floor().max(1.0) as usize
}
#[cfg(test)]
fn grid_step_target(current: usize, count: usize, columns: usize) -> usize {
    current.saturating_add(columns).min(count.saturating_sub(1))
}
fn cell_rect(index: usize, columns: usize, origin: usize, top: f32) -> (f32, f32) {
    let columns = columns.max(1);
    (
        SIDEBAR_WIDTH + (index % columns) as f32 * GRID_CELL_WIDTH,
        top + (index / columns).saturating_sub(origin / columns) as f32 * GRID_CELL_HEIGHT,
    )
}
fn grid_index_at(x: f32, y: f32, columns: usize, origin: usize, top: f32) -> Option<usize> {
    let columns = columns.max(1);
    if !x.is_finite() || !y.is_finite() || x < SIDEBAR_WIDTH || y < top {
        return None;
    }
    let column = ((x - SIDEBAR_WIDTH) / GRID_CELL_WIDTH) as usize;
    let row = ((y - top) / GRID_CELL_HEIGHT) as usize;
    if column >= columns {
        return None;
    }
    let index = origin + row * columns + column;
    let (left, upper) = cell_rect(index, columns, origin, top);
    (x < left + GRID_CELL_WIDTH && y < upper + GRID_CELL_HEIGHT).then_some(index)
}

#[cfg(test)]
mod grid_layout_tests {
    use super::*;

    #[test]
    fn grid_column_count_tracks_available_width() {
        assert_eq!(grid_columns_for_width(127.0), 1);
        assert_eq!(grid_columns_for_width(256.0), 2);
        assert_eq!(grid_columns_for_width(511.0), 3);
    }

    #[test]
    fn grid_vertical_step_uses_column_delta_and_clamps() {
        assert_eq!(grid_step_target(2, 12, 4), 6);
        assert_eq!(grid_step_target(10, 12, 4), 11);
    }

    #[test]
    fn grid_cell_geometry_round_trips_indices() {
        let (x, y) = cell_rect(38, 13, 26, 100.0);
        assert_eq!(grid_index_at(x + 1.0, y + 1.0, 13, 26, 100.0), Some(38));
    }

    #[test]
    fn grid_origin_stays_column_aligned() {
        assert_eq!(26 / 13 * 13, 26);
        assert_eq!(27 / 13 * 13, 26);
    }
}
/// Status strip (30px) plus the hairline above it; the file rows fill the space above.
const STATUS_STRIP_HEIGHT: f32 = 31.0;
/// Painted width of `#progress-fill`; the popup track is 274px wide with 6px of inset.
const PROGRESS_TRACK_WIDTH: f32 = 274.0;
/// Rows moved by one wheel notch.
const WHEEL_ROWS: isize = 3;
const SIDEBAR_WIDTH: f32 = 201.0;
const DRAG_THRESHOLD_PX: f32 = 7.0;
// Maximum window size; the actual size is clamped to 90% of the root (see `window_size`).
const WINDOW_WIDTH: u32 = 1250;
const WINDOW_HEIGHT: u32 = 740;
/// Icon families compiled into the template; each slot toggles the one it needs (`pico-<slot>-<kind>`, `ico-<slot>-<kind>`).
const PLACE_ICONS: [&str; 11] = [
    "home",
    "desktop",
    "documents",
    "downloads",
    "music",
    "pictures",
    "videos",
    "trash",
    "folder",
    "drive",
    "usb",
];
const ROW_ICONS: [&str; 4] = ["folder", "pdf", "source", "file"];
/// Side of the square that holds a row's icon (`.row-ico` in explorer.css, and `.row-thumb`, which
/// inherits the same box). The type glyph and the thumbnail are laid out in this exact square, so a
/// row never reflows when a thumbnail arrives and the glyph is never squeezed out of the cell.
const ROW_ICON_BOX: f32 = 18.0;
/// Width of the status-strip usage track (`.usage-track` in explorer.css).
const USAGE_TRACK_WIDTH: f32 = 114.0;

/// Height kept free at the bottom of the screen for the taskbar panel.
const TASKBAR_RESERVE: u32 = 56;
/// Top edge of the window when there is room for it.
const WINDOW_TOP: u32 = 65;
/// WM frame chrome around the client: a 31px titlebar (flamewm-wm-x11 frame/layout `TITLEBAR_H`) plus a 1px border on each side.
/// The WM draws it outside the client rect, so the height budget must include it or the bottom of the client (the status strip) lands under the taskbar.
const FRAME_CHROME_HEIGHT: u32 = 31 + 2;
/// Client size and top edge. The whole framed window (client plus chrome) is clamped to 90% of the work area (root minus taskbar),
/// so the status strip stays above the taskbar at any screen size.
fn window_frame(root: (u32, u32)) -> (u32, u32, i32) {
    let work_w = root.0;
    let work_h = root.1.saturating_sub(TASKBAR_RESERVE);
    let w = WINDOW_WIDTH.min((u64::from(work_w) * 9 / 10) as u32).max(1);
    let frame_h = (WINDOW_HEIGHT + FRAME_CHROME_HEIGHT).min((u64::from(work_h) * 9 / 10) as u32);
    let h = frame_h.saturating_sub(FRAME_CHROME_HEIGHT).max(1);
    let y = WINDOW_TOP.min(work_h.saturating_sub(frame_h));
    (w, h, y as i32)
}
/// Top of the column header: below the toolbar and, with more than one tab, the tab strip.
fn header_top(tab_strip: bool) -> f32 {
    TOOLBAR_HEIGHT + if tab_strip { TABBAR_HEIGHT } else { 0.0 }
}
/// Top of the first row, directly below the column header.
fn list_top(tab_strip: bool) -> f32 {
    header_top(tab_strip) + HEADER_HEIGHT
}
/// Frame interval of the sub-row scroll glide (timing lives in `scroll::RowGlide`).
const SCROLL_FRAME: Duration = Duration::from_millis(16);
/// Typing pauses longer than this start a fresh type-ahead prefix.
const TYPEAHEAD_RESET: Duration = Duration::from_millis(800);

/// A pressed file row can become a drag only after measurable pointer motion.
/// Release outside a folder cancels without changing files or the clipboard.
#[derive(Debug)]
struct RowDrag {
    source: PathBuf,
    origin: (f32, f32),
    /// Latest pointer position; the drag ghost follows it.
    pointer: (f32, f32),
    dragging: bool,
    /// Files the drag carries, frozen the first time a spring-loaded folder opens: the selection of
    /// the folder being left must still decide the drop after the list has changed.
    sources: Option<Vec<PathBuf>>,
}
impl RowDrag {
    fn new(source: PathBuf, x: f32, y: f32) -> Self {
        Self {
            source,
            origin: (x, y),
            pointer: (x, y),
            dragging: false,
            sources: None,
        }
    }
    fn motion(&mut self, x: f32, y: f32) -> bool {
        self.pointer = (x, y);
        if (x - self.origin.0).hypot(y - self.origin.1) >= DRAG_THRESHOLD_PX {
            self.dragging = true;
        }
        self.dragging
    }
}

enum WorkerJob {
    /// `changed` names the children a live refresh must re-stat; `None` is unknown (rotating window).
    Scan {
        generation: u64,
        path: PathBuf,
        hidden: bool,
        sort: ColumnSort,
        stream: bool,
        changed: Option<Vec<std::ffi::OsString>>,
    },
    Transfer {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        conflict: Conflict,
        cancel: CancellationToken,
    },
    Drop {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        force_copy: bool,
        cancel: CancellationToken,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
    EmptyTrash {
        base: PathBuf,
    },
    Restore {
        base: PathBuf,
        stored: PathBuf,
    },
    Create {
        directory: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    /// Several renames from the batch dialog: all of them, or none (see `bulk_rename::rename_all_or_none`).
    BulkRename {
        renames: Vec<flamewm_explorer::bulk_rename::Rename>,
    },
    Undo,
    Redo,
    /// Work on a remote folder. Blocking ssh calls run here, never on the UI thread.
    /// `fs` is the job's cancellable ops wrapper: the UI keeps a clone of its token
    /// (in `remote_cancel`), so cancel/navigation can stop this job in flight.
    Remote {
        fs: Arc<remote::CancellableRemoteOps>,
        op: RemoteOp,
    },
}
enum RemoteOp {
    NewFolder {
        parent: RemoteUrl,
    },
    Rename {
        from: RemoteUrl,
        to: RemoteUrl,
    },
    Delete {
        urls: Vec<RemoteUrl>,
    },
    Copy {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        cancel: CancellationToken,
    },
}
enum ChooserJob {
    Discover {
        request: u64,
        path: PathBuf,
        /// Flame `iconTheme` and the generation that fences the chooser's icon
        /// cache and the worker's resolver, captured when the dialog opened.
        icon_theme: Option<String>,
        generation: u64,
    },
    /// The open chooser's theme changed without a new discovery; the worker
    /// updates the bounded theme pair so later icon requests use it.
    Theme {
        generation: u64,
        icon_theme: Option<String>,
    },
    /// One visible chooser row's icon. The worker rebuilds the resolver from
    /// the captured input instead of borrowing the chooser on the UI thread.
    Icon {
        request_id: u64,
        desktop_id: String,
        icon_name: String,
        edge: u32,
        generation: u64,
        packaged_root: PathBuf,
    },
    /// One accepted chooser intent. Revalidation, the Always-open write and
    /// the launch run on this worker, never on the UI thread; the completion
    /// carries the exact state reached so the UI can report a partial outcome.
    Commit {
        request: u64,
        generation: u64,
        action: ChooserAction,
        desktop_id: String,
        path: PathBuf,
        mime: String,
    },
}
/// Exact terminal state of one chooser intent, applied only to the chooser
/// identified by its `request` and `generation` in `WorkerResult::ChooserActionDone`.
enum ChooserActionOutcome {
    /// Target and handler were still valid and the app launched; `default_saved`
    /// is true when an Always-open intent persisted the default first.
    Launched { name: String, default_saved: bool },
    /// The target or handler changed; nothing was written or launched.
    Rejected { message: String },
    /// Always-open could not persist the default; nothing launched.
    DefaultNotSaved { message: String },
    /// The write succeeded but another handler is still effective; nothing launched.
    DefaultUnconfirmed { effective: String },
    /// The write succeeded but could not be confirmed; nothing launched.
    ConfirmFailed { message: String },
    /// The app did not start; `default_saved` separates a plain failure from a
    /// partial Always-open that already wrote the default.
    LaunchFailed {
        name: String,
        error: String,
        default_saved: bool,
    },
}
fn chooser_worker(rx: Receiver<ChooserJob>, result: Sender<WorkerResult>, mut wake: UnixStream) {
    // One resolver per theme generation: the index build is a directory scan,
    // so it is paid once per generation, never once per row.
    let mut icons: Option<(u64, flamewm_integrations_linux::icons::IconResolver)> = None;
    // The latest discovery's theme, keyed by generation: icon requests carry only
    // the generation, so this bounded pair tells the resolver which theme it means.
    let mut icon_theme: Option<(u64, Option<String>)> = None;
    for job in rx {
        match job {
            ChooserJob::Theme {
                generation,
                icon_theme: theme,
            } => {
                icon_theme = Some((generation, theme));
            }
            ChooserJob::Icon {
                request_id,
                desktop_id,
                icon_name,
                edge,
                generation,
                packaged_root,
            } => {
                // A discovery that was already in flight when the theme changed
                // carries the older generation; the newer theme is still the right
                // one for its rows, and the request id fences any stale result.
                let preferred = icon_theme
                    .as_ref()
                    .filter(|(cached, _)| *cached >= generation)
                    .and_then(|(_, theme)| theme.as_deref());
                if icons
                    .as_ref()
                    .is_none_or(|(cached, _)| *cached != generation)
                {
                    icons = Some((
                        generation,
                        flamewm_integrations_linux::icons::IconResolver::from_environment_with_theme(
                            &packaged_root,
                            generation,
                            preferred,
                        ),
                    ));
                }
                let icon = icons.as_mut().and_then(|(_, resolver)| {
                    mime::resolve_choice_icon(resolver, &icon_name, edge)
                });
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::ChooserIcon {
                        request_id,
                        desktop_id,
                        edge,
                        generation,
                        icon,
                    },
                );
            }
            ChooserJob::Discover {
                request,
                path,
                icon_theme: theme,
                generation,
            } => {
                icon_theme = Some((generation, theme));
                let chooser = mime::discover(
                    path,
                    &flamewm_api::paths::workspace_packaged_root(),
                    generation,
                );
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::ChooserReady { request, chooser },
                );
            }
            ChooserJob::Commit {
                request,
                generation,
                action,
                desktop_id,
                path,
                mime,
            } => {
                let outcome = commit_chooser_action(action, &path, &mime, &desktop_id);
                send_wake(
                    &mut wake,
                    &result,
                    WorkerResult::ChooserActionDone {
                        request,
                        generation,
                        action,
                        desktop_id,
                        outcome,
                    },
                );
            }
        }
    }
}
/// Runs one accepted chooser intent off the UI thread: revalidate the
/// immutable target snapshot and the selected desktop id, persist an
/// Always-open default and confirm it, then launch exactly once. Each early
/// return names the exact state reached, so the UI never guesses what a
/// partial run did.
fn commit_chooser_action(
    action: ChooserAction,
    path: &Path,
    mime: &str,
    desktop_id: &str,
) -> ChooserActionOutcome {
    let entry = match mime::revalidate_target(path, mime, desktop_id) {
        Ok(entry) => entry,
        Err(error) => {
            return ChooserActionOutcome::Rejected {
                message: format!("Cannot open with {desktop_id}: {error}"),
            };
        }
    };
    let mut default_saved = false;
    if action == ChooserAction::AlwaysOpen {
        if let Err(error) = mime::set_default(mime, desktop_id) {
            return ChooserActionOutcome::DefaultNotSaved {
                message: format!("Default was not saved: {error}"),
            };
        }
        default_saved = true;
        match mime::effective_default(mime) {
            Ok(effective) if effective.as_str() == desktop_id => {}
            Ok(effective) => {
                return ChooserActionOutcome::DefaultUnconfirmed { effective };
            }
            Err(error) => {
                return ChooserActionOutcome::ConfirmFailed {
                    message: format!("Default saved for {mime}; could not confirm it: {error}"),
                };
            }
        }
    }
    match mime::launch(&entry, path) {
        Ok(()) => ChooserActionOutcome::Launched {
            name: entry.name().to_owned(),
            default_saved,
        },
        Err(error) => ChooserActionOutcome::LaunchFailed {
            name: entry.name().to_owned(),
            error,
            default_saved,
        },
    }
}
/// What a validated transfer request was for, so its verdict resumes the right flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransferIntent {
    Paste { move_it: bool },
    Drop { force_copy: bool },
    Duplicate,
}

enum WorkerResult {
    Scanned {
        generation: u64,
        path: PathBuf,
        entries: std::io::Result<Vec<Entry>>,
        /// The folder holds more rows than the listing kept (`MAX_LISTED_ENTRIES`).
        truncated: bool,
    },
    /// One sorted batch of a local listing still being read; `first` restarts the rows of a fresh load.
    ScanBatch {
        generation: u64,
        path: PathBuf,
        first: bool,
        entries: Vec<Entry>,
    },
    /// Filled metadata (size, time, lock, symlink target) for rows of a listing already shown.
    Facts {
        generation: u64,
        path: PathBuf,
        entries: Vec<(usize, Entry)>,
    },
    /// One throttled job snapshot from the worker that owns the transfer.
    Progress(Box<progress::Snapshot>),
    /// The desktop job notice's Cancel action was invoked; the UI runs the Cancel button's path.
    JobNoticeCancel,
    /// Recursive size of a folder shown in Properties; `path` identifies the dialog it belongs to
    /// and `generation` identifies the walk that produced it, so a completion queued by a
    /// previous dialog for the same path cannot fill a reopened one.
    SizeReady {
        generation: u64,
        path: PathBuf,
        bytes: std::io::Result<u64>,
    },
    /// One frame of the list scroll glide.
    ScrollTick,
    /// Search worker has a new poll result; the app drains it on the UI thread.
    SearchTick,
    /// Directory watcher saw a change in the listed folder: the changed child names, or `None` if unknown.
    DirChanged(Option<Vec<std::ffi::OsString>>),
    /// Outcome of a background "Convert to" run; the listing refreshes on success.
    Converted(Result<PathBuf, String>),
    /// Outcome of a background "Extract here" run; the listing refreshes on success.
    ExtractedHere(Result<PathBuf, String>),
    ChooserReady {
        request: u64,
        chooser: Result<OpenWithChooser, String>,
    },
    /// One chooser row icon resolved on the mime worker. `request_id` and
    /// `generation` fence it to the chooser and theme that asked, so a
    /// dismissed or rethemed chooser never adopts a stale raster.
    ChooserIcon {
        request_id: u64,
        desktop_id: String,
        edge: u32,
        generation: u64,
        icon: Option<mime::ChoiceIcon>,
    },
    /// Completion of one chooser intent. `request` and `generation` identify the
    /// originating chooser, so a result queued for a dismissed or replaced
    /// chooser is dropped instead of mutating a newer one.
    ChooserActionDone {
        request: u64,
        generation: u64,
        action: ChooserAction,
        desktop_id: String,
        outcome: ChooserActionOutcome,
    },
    BatchCompleted {
        report: BatchReport,
        action: &'static str,
        cut_sources: Option<Vec<PathBuf>>,
    },
    Completed(Result<String, String>),
    RenameCompleted(Result<String, String>),
    /// A new folder's path, so its inline rename starts once a listing shows it.
    FolderCreated(Result<PathBuf, String>),
    /// Outcome of a batch rename. `keep_open` is false when a step could not be put back, so the
    /// dialog closes rather than offering a retry against a changed folder.
    BulkRenameCompleted {
        result: Result<String, String>,
        keep_open: bool,
    },
    /// Rebuilt sidebar places from the background loader; `generation` drops a stale result.
    Places {
        generation: u64,
        list: Vec<Place>,
    },
    /// Metadata read for the Properties dialog on a worker (`stat/read_link` off the UI thread).
    /// The first field is the `properties_request` of the read; a result of an older request is dropped.
    Properties(u64, Result<properties::Properties, String>),
    /// Bounded Quick Look text for the preview panel; `generation` rejects a superseded read.
    PreviewReady {
        generation: u64,
        entry: Entry,
        content: Preview,
    },
    /// Unmounted filesystems from lsblk; `None` when lsblk gave no answer, so the list is kept.
    Devices(Option<Vec<bookmarks::BlockDevice>>),
    /// Free/total bytes of the filesystem behind `path`, sampled on a worker; `None` when statvfs failed.
    Space {
        path: PathBuf,
        value: Option<(u64, u64)>,
    },
    /// A block device or mount-table change arrived from the kernel; the sidebar reloads.
    DevicesChanged,
    /// Outcome of a udisks2 mount/unmount/eject, already worded for the status strip.
    DeviceDone(Result<String, String>),
    /// Paste decision from the system clipboard read; `None` means nothing to paste.
    PasteResolved(Option<(Vec<PathBuf>, bool)>),
    /// Clipboard text read for Ctrl+V in an active text field.
    FieldPaste(String),
    /// Outcome of "Fix permissions" (recursive owner unlock) run on the aux pool.
    PermissionsFixed {
        path: PathBuf,
        origin: PathBuf,
        result: Result<(), String>,
    },
    /// Existing-name count for a paste or drop into a folder that is not on screen, checked on the aux pool.
    TransferChecked {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        count: usize,
    },
    /// Pre-flight verdict for a paste, drop or duplicate. The destination is canonicalized and probed on the aux pool.
    TransferValidated {
        intent: TransferIntent,
        directory: PathBuf,
        verdict: Verdict,
    },
    /// Default-app lookup for a double-clicked file; `Ok(false)` means no default, so the chooser opens.
    OpenResolved {
        path: PathBuf,
        result: Result<bool, String>,
    },
    /// Decoded 24px row thumbnail (`None` when the image could not be thumbnailed).
    Thumbnail {
        key: ThumbKey,
        edge: u32,
        pixels: Option<Vec<u8>>,
    },
    /// Trailing-edge timer for held resize sizes.
    ResizeFlush,
    /// Trailing-edge timer for a rubber band motion held by the frame gate.
    RubberFlush,
    /// The hidden-window grace elapsed: drop this window's decoded thumbnails and queued decodes.
    HiddenCacheDue,
    /// A spring-loaded folder timer fired; stale generations are ignored by the app.
    SpringLoadDue {
        generation: u64,
    },
    /// Streamed remote listing chunk, converted off the UI thread.
    RemoteRows {
        generation: u64,
        path: PathBuf,
        rows: Vec<Entry>,
    },
    /// End of a remote listing; `failure` is worded for the status strip.
    RemoteDone {
        generation: u64,
        path: PathBuf,
        failure: Option<String>,
    },
    /// Remote file downloaded to the cache (`Ok`) or failed (`Err`); `local` is the
    /// intended destination either way, so a late failure can be matched against the
    /// in-flight download instead of clearing a newer one.
    RemoteDownloaded {
        local: PathBuf,
        result: Result<(), String>,
    },
    /// The listing needs the user first: an unknown host key or a failed sign-in.
    RemoteBlocked {
        generation: u64,
        path: PathBuf,
        error: RemoteError,
    },
    /// Host key fetched for the trust dialog; `Err` is worded for the status strip.
    /// `generation` is captured when the probe is submitted (navigation), so a
    /// completion from a superseded probe for the same URL can be told apart
    /// from the current dialog's probe.
    HostKeyProbed {
        generation: u64,
        url: RemoteUrl,
        result: Result<HostKeyPrompt, String>,
    },
    /// Outcome of appending the confirmed host key to `known_hosts`.
    HostKeyTrusted {
        url: RemoteUrl,
        result: Result<(), String>,
    },
}
/// Runs one remote operation on the file worker and reports it through the same result paths as local work.
fn remote_job(
    ops: &remote::CancellableRemoteOps,
    op: RemoteOp,
    wake: &mut UnixStream,
    result: &Sender<WorkerResult>,
) {
    // Use the wrapper carried with the job (built on the UI thread, whose token clone
    // `cancel_job`/navigation can cancel). `send_remote` builds a fresh wrapper (hence a
    // fresh, uncancelled token) per job, so there is nothing to renew at job start — and
    // renewing here would resurrect a job the user cancelled while it was still queued:
    // the cancel landed on this job's token clone, and a renewed token would let the
    // mkdir/rename/delete/copy run anyway. Instead, a token already cancelled when the
    // worker picks the job up means "cancelled while queued": report the same cancelled
    // result the cancelled operation would have produced, without touching the host.
    // A cancel landing after this check is still honoured by the operations themselves,
    // which test the token before mutating.
    if ops.token().is_cancelled() {
        let action = match &op {
            RemoteOp::Delete { .. } => "Deleted",
            RemoteOp::Copy { .. } => "Copied",
            RemoteOp::NewFolder { .. } | RemoteOp::Rename { .. } => "",
        };
        match op {
            RemoteOp::NewFolder { .. } | RemoteOp::Rename { .. } => {
                let done = Err(remote::describe(&RemoteError::Cancelled));
                send_wake(wake, result, WorkerResult::Completed(done));
            }
            RemoteOp::Delete { .. } | RemoteOp::Copy { .. } => {
                send_wake(
                    wake,
                    result,
                    WorkerResult::BatchCompleted {
                        report: BatchReport {
                            cancelled: true,
                            ..BatchReport::default()
                        },
                        action,
                        cut_sources: None,
                    },
                );
            }
        }
        return;
    }
    match op {
        RemoteOp::NewFolder { parent } => {
            let done = remote::new_folder(ops, &parent)
                .map(|name| format!("Created {name}"))
                .map_err(|e| remote::describe(&e));
            send_wake(wake, result, WorkerResult::Completed(done));
        }
        RemoteOp::Rename { from, to } => {
            let done = remote::rename_item(ops, &from, &to)
                .map(|()| "Renamed".to_owned())
                .map_err(|e| remote::describe(&e));
            send_wake(wake, result, WorkerResult::Completed(done));
        }
        RemoteOp::Delete { urls } => {
            let report = remote::delete_items(ops, &urls);
            send_wake(
                wake,
                result,
                WorkerResult::BatchCompleted {
                    report,
                    action: "Deleted",
                    cut_sources: None,
                },
            );
        }
        RemoteOp::Copy {
            sources,
            directory,
            cancel,
        } => {
            let mut reporter = progress::Reporter::connected(
                JobId::next(),
                cancel.clone(),
                snapshot_sink_cancellable(result, wake, &cancel),
            );
            let report =
                run_transfer(&mut reporter, &cancel, |reporter| {
                    remote::copy_items(ops, &sources, &directory, &cancel, &mut |event| match event
                    {
                        CopyEvent::Total(bytes) => reporter.set_totals(bytes, sources.len() as u64),
                        CopyEvent::Progress(bytes) => TransferSink::bytes(reporter, bytes),
                    })
                });
            send_wake(
                wake,
                result,
                WorkerResult::BatchCompleted {
                    report,
                    action: "Copied",
                    cut_sources: None,
                },
            );
        }
    }
}
mod workers;
use workers::*;
/// Work that waits for a dialog answer before it touches files.
enum Pending {
    Delete(Vec<PathBuf>),
    Trash(Vec<PathBuf>),
    EmptyTrash(PathBuf),
    Transfer {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        conflict: Conflict,
    },
    RemoteDelete(Vec<PathBuf>),
    Drop {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        force_copy: bool,
    },
    RemoteCopy {
        sources: Vec<PathBuf>,
        directory: PathBuf,
    },
    /// An executable or `AppImage` the user chose to run from its prompt (never run by a double-click).
    /// The identity is the file the prompt showed; the run goes ahead only while the path still names it.
    Run(PathBuf, flamewm_explorer::run_file::RunIdentity),
}
/// One modal at a time. Buttons map to fixed slots: primary, secondary, tertiary, cancel.
enum Dialog {
    Properties {
        props: properties::Properties,
        page: properties::PropertiesPage,
        size: Option<u64>,
        /// Generation of the size walk started for this dialog; a `SizeReady`
        /// carrying any other generation belongs to a previous walk for the
        /// same path and is dropped.
        size_generation: u64,
        cancel: ScanOwner,
    },
    Conflicts {
        sources: Vec<PathBuf>,
        directory: PathBuf,
        move_it: bool,
        count: usize,
    },
    Confirm {
        title: String,
        lines: Vec<String>,
        pending: Pending,
    },
    /// Unknown host key: `prompt` is `None` while the key is being fetched.
    /// `probe_generation` identifies the in-flight probe; it is bumped on each
    /// new probe dialog open, so a stale completion for the same URL (from a
    /// cancelled/superseded probe) cannot fill or close this dialog.
    HostKey {
        url: RemoteUrl,
        probe_generation: u64,
        prompt: Option<HostKeyPrompt>,
    },
    AuthFailed {
        url: RemoteUrl,
        password_possible: bool,
    },
    /// "Permission denied" acknowledge popup: the diagnosis names the owner, mode and fixes.
    Access {
        diagnosis: flamewm_explorer::access::Diagnosis,
    },
}
#[derive(Clone, Copy)]
enum EditMode {
    Path,
    Search,
    Rename,
    /// Several items selected: the typed name pattern renames all of them (`#` runs are counters).
    BulkRename,
    PlaceName,
    Mode,
    /// Ctrl+S: the typed wildcard pattern selects the visible matching rows.
    Select,
}
/// A row to select once a listing of `folder` shows it. `rename` also starts that row's inline rename.
struct PendingSelection {
    folder: PathBuf,
    path: PathBuf,
    rename: bool,
}
struct ExplorerApp {
    model: Explorer,
    tx: Sender<WorkerJob>,
    scan_tx: Sender<WorkerJob>,
    pending_navigation: Option<(u64, usize, flamewm_explorer::Tab)>,
    pending_directory_dirty: bool,
    /// Names changed since the last listing while `pending_directory_dirty`; `None` is unknown.
    pending_directory_names: Option<Vec<std::ffi::OsString>>,
    chooser_tx: Sender<ChooserJob>,
    chooser: Option<OpenWithChooser>,
    // Row thumbnails: the cache and the image id each row slot currently shows. `project` takes `&self`, hence the cells.
    thumbs: RefCell<Thumbnails>,
    thumb_queue: Option<Arc<thumbs::ThumbQueue>>,
    thumb_bound: RefCell<[Option<u64>; ROW_SLOTS]>,
    grid_thumb_bound: RefCell<[Option<u64>; ROW_SLOTS]>,
    /// Hidden-window policy and the one long-lived timer lane that arms its single deadline wake.
    hidden: thumbs::HiddenCache,
    hidden_timer: Option<std::sync::mpsc::Sender<()>>,
    /// Internal drag targets outside the file list (sidebar places, breadcrumbs), as layout boxes read during the drag.
    drop_zones: Vec<flamewm_explorer::dropzone::DropZone>,
    /// Spring-loaded folders: the folder under an internal drag and its open timer generation.
    spring: flamewm_explorer::dropzone::SpringLoad,
    chooser_loading: bool,
    chooser_request: u64,
    places: Vec<Place>,
    /// Source file of the open "Convert to" picker; `None` when the picker is closed.
    convert_picker: Option<PathBuf>,
    context: Option<(f32, f32)>,
    edit: Option<EditMode>,
    field: flamewm_explorer::TextField,
    rename_target: Option<PathBuf>,
    /// Items of the open batch-rename field, in display order; read only while `edit` is `BulkRename`.
    bulk_rename: Option<Vec<PathBuf>>,
    /// Row to select, and whether to start its rename, once the listing that shows the result arrives.
    pending_selection: Option<PendingSelection>,
    /// Paths handed to the trash or delete worker; its completion picks the row to keep selected.
    removal_paths: Vec<PathBuf>,
    /// Folder or file of the last local create/rename, so a refusal can open its popup.
    op_path: Option<(PathBuf, flamewm_explorer::access::Operation)>,
    theme: ExplorerTheme,
    /// Flame `iconTheme` from the last settings snapshot and the generation that
    /// advances only when it changes, fencing chooser icon caches and resolvers.
    icon_theme: Option<String>,
    icon_theme_generation: u64,
    window: (f32, f32),
    last_click: Option<(PathBuf, Instant)>,
    /// Mouse double-click window (`pointerDoubleClickMs`) from the last settings snapshot.
    double_click: Duration,
    progress: Option<progress::Snapshot>,
    /// KIO `JobView` client and the path of the job currently published to the shell taskbar.
    /// `None` when the session bus/provider is unavailable; progress still fills the explorer's
    /// own status strip in that case.
    job_view: Option<KioJobClient>,
    /// The session-bus connect is deferred to the first determinate transfer (it blocks on D-Bus), once.
    job_view_tried: bool,
    job_path: Option<String>,
    /// Desktop notice with progress and a Cancel action for the running file operation.
    job_notice: flamewm_explorer::job_notice::Slot,
    context_on_entry: bool,
    rubber: Option<((f32, f32), (f32, f32))>,
    activity: Option<String>,
    busy: bool,
    row_drag: Option<RowDrag>,
    drop_folder: Option<PathBuf>,
    file_drag_out: Option<Vec<PathBuf>>,
    /// Ark drag-out extractions in flight; polled from the event loop.
    ark_extracts: Vec<
        std::sync::mpsc::Receiver<
            Result<flamewm_explorer::dndext::ExtractReport, flamewm_explorer::dndext::ExtractError>,
        >,
    >,
    cancel: CancellationToken,
    menu_overflow: bool,
    view_menu_open: bool,
    context_scroll: usize,
    glide: RowGlide,
    scroll_origin: usize,
    scroll_ticking: bool,
    /// One long-lived ticker thread for the row glide; requests wake it, it never spawns per frame.
    scroll_timer: Option<Sender<()>>,
    /// The window origin or its end-of-glide position changed since the last full projection.
    list_dirty: bool,
    /// Set when a tab action asks the window to close (Ctrl+W on the last tab); the event loop
    /// applies it after the event, as Settings does for Ctrl+Q.
    close_requested: bool,
    /// Resize coalescing (one relayout per interval) and whether its trailing-edge timer is already queued.
    resize_gate: ResizeGate,
    resize_flush_scheduled: bool,
    /// Rubber band frame gate (shared with the desktop band). A motion inside its interval stays
    /// deferred in `rubber` and the trailing `RubberFlush` wake applies the newest point.
    rubber_gate: flamewm_desktop_core::rubber_gate::RubberGate,
    rubber_deferred: bool,
    rubber_flush_scheduled: bool,
    /// Header columns: fixed widths for Modified, Size and Type, and whether the Type column is shown.
    widths: Widths,
    show_type: bool,
    view_mode: prefs::ViewMode,
    col_drag: Option<(Divider, f32)>,
    /// Scrollbar thumb drag: pointer y and the origin at press time.
    scroll_drag: Option<(f32, usize)>,
    column_sort: ColumnSort,
    /// The view preferences this window last loaded or wrote; a save writes only what differs from it.
    saved_prefs: prefs::Prefs,
    typed: String,
    typed_at: Option<Instant>,
    dialog: Option<Dialog>,
    /// Focused button slot of the open dialog; while the Open With chooser is
    /// open it holds that dialog's footer focus (rows, Open, Always open).
    dialog_focus: usize,
    /// The dialog button a press began on while a dialog was open; only its release runs the button.
    dialog_press: Option<String>,
    /// One paste waiting for a busy operation or an open dialog to finish; the latest paste wins.
    deferred_transfer: Option<(Vec<PathBuf>, PathBuf, bool)>,
    ark: bool,
    search: Option<SearchWorker>,
    search_id: u64,
    search_text: String,
    /// True between a job's start and its `Done`, so re-committing the identical query does not restart the walk.
    search_running: bool,
    /// Paths of the shown search results, for de-duplicating streamed hits (the rows live on the tab).
    search_paths: Option<std::collections::HashSet<PathBuf>>,
    watch: Option<DirWatch>,
    watched: Option<PathBuf>,
    device_watch: Option<DeviceWatch>,
    context_place: Option<usize>,
    /// The open context menu was summoned on the active path/search field: it offers only text commands.
    context_field: bool,
    /// Shift as the context menu sees it: relabels Move to Trash and tells a click which delete it asks for.
    menu_shift: flamewm_explorer::shift_delete::MenuShift,
    /// A left press in the active text field is held: pointer motion extends the selection.
    field_drag: bool,
    /// Previous left press in the active text field, for double-click word selection.
    field_click: Option<Instant>,
    trash_base: Option<PathBuf>,
    /// Latest sidebar rebuild requested; a worker result with an older id is ignored.
    places_gen: u64,
    /// Removable filesystems that are present but unmounted; merged into the sidebar's Devices group.
    unmounted: Vec<bookmarks::BlockDevice>,
    /// UI-side free-space sample for the status strip. The projection only reads it; `statvfs`
    /// runs on a background lane, so a stale network mount can never stall a frame.
    space: RefCell<view::SpaceCache>,
    /// Wake channel for background threads (watcher, search, size). Set once in `run`.
    events: Option<(Sender<WorkerResult>, UnixStream)>,
    /// Cut sources the explorer already moved; the system clipboard still lists them, so they are not pasted twice.
    system_spent: Option<Vec<PathBuf>>,
    /// One remote client per process; listings and downloads run on its workers.
    remote: RemoteFs,
    /// Cancels the streaming listing that is still running; replaced on the next listing.
    remote_cancel: Option<RemoteCancel>,
    /// Identity `(url, local cache path, token)` of the in-flight cache download, if any.
    /// The shared `remote_cancel` slot cannot prove its token belongs to a download of a
    /// given URL to a given destination (listings, probes and remote ops share it), so a
    /// same-URL re-open dedupes only against this state. The token clone lets the check
    /// reject a transfer cancelled through the shared slot by a site that cannot clear
    /// this field (e.g. a remote file-op supersede in `transfers.rs`).
    remote_download: Option<(RemoteUrl, PathBuf, RemoteCancel, u64)>,
    /// Bumped on every explicit cancel/navigation supersede that clears
    /// `remote_download`. A completion arriving untracked with this above zero
    /// belongs to a transfer cancelled after its identity was cleared, so it
    /// must not open; only a legacy untracked completion at generation zero
    /// (no tracked download was ever cancelled in this session) still opens.
    remote_download_gen: u64,
    /// Bumped on each new host-key probe dialog open (navigation); the value is
    /// stored in the `Dialog::HostKey` and carried by its `HostKeyProbed`
    /// completion, so a stale probe for the same URL cannot fill or close a
    /// newer dialog for that URL.
    host_key_probe_gen: u64,
    /// Bumped on each Properties dialog open that starts a recursive size walk;
    /// the value is stored in the `Dialog::Properties` and carried by its
    /// `SizeReady` completion, so a stale walk for the same path (dismissal
    /// cancels further walking, but a result may already be queued) cannot
    /// fill a reopened dialog.
    size_gen: u64,
    /// Bumped by every `open_properties`. A metadata read that lands after a newer request (slow
    /// mount first, fast file second) is dropped by this value; the newest request opens the dialog.
    properties_request: u64,
    /// Recently visited remote URLs (no secrets), newest first, persisted in explorer.toml.
    remote_recent: Vec<String>,
}
mod app {
    mod access_ui;
    mod address_bar;
    mod convert;
    mod drop_targets;
    mod editing;
    mod input;
    mod lifecycle;
    mod menus;
    mod navigation;
    mod places;
    pub(crate) mod projection;
    mod scroll;
    mod transfers;
}

/// A startup settings answer is applied only while no live snapshot has been applied; a live one is newer.
fn startup_settings_apply(live_seen: bool) -> bool {
    !live_seen
}

#[cfg(test)]
mod startup_settings_guard_tests {
    use super::startup_settings_apply;

    #[test]
    fn late_startup_settings_are_dropped_after_a_live_snapshot() {
        assert!(startup_settings_apply(false));
        assert!(!startup_settings_apply(true));
    }
}

/// Live settings at startup; `None` when the control service is unavailable (defaults apply).
fn initial_settings() -> Option<SettingsSnapshot> {
    let client = ControlClient::connect(BusKind::Session).ok()?;
    match client.call_with_timeout(&ControlRequest::GetSettings, Duration::from_millis(300)) {
        Ok(ControlResponse::Settings(snapshot)) => Some(snapshot),
        _ => None,
    }
}

/// Session-bus settings worker. It subscribes to settings changes, reads the startup snapshot, then
/// forwards every live change through `live` and the wake socket until the bus connection goes away.
/// Subscribing first means a change made during the startup read waits on the bus socket, not lost.
fn settings_worker(
    startup: mpsc::SyncSender<SettingsSnapshot>,
    live: Arc<Mutex<Option<SettingsSnapshot>>>,
    wake: UnixStream,
) {
    let signals = ControlSignalClient::connect_session_scoped(Some(IFACE_SETTINGS)).ok();
    if let Some(snapshot) = initial_settings()
        && startup.try_send(snapshot).is_ok()
    {
        let _ = (&wake).write_all(&[1]);
    }
    let Some(signals) = signals else {
        return;
    };
    let fd = signals.watch().fd;
    // A dead connection can stay readable, so the connection state ends the loop as well as the wait.
    while signals.is_connected() && wait_readable(fd) {
        let mut changed = None;
        if signals
            .on_ready(|signal| {
                if let ControlSignal::SettingsSnapshotChanged { snapshot } = signal {
                    changed = Some(snapshot);
                }
            })
            .is_err()
        {
            return;
        }
        if let Some(snapshot) = changed {
            if let Ok(mut slot) = live.lock() {
                *slot = Some(snapshot);
            }
            let _ = (&wake).write_all(&[1]);
        }
    }
}

/// Blocks until `fd` is readable or hung up. False when the wait fails for good. The caller keeps the
/// bus connection that owns `fd` alive for the whole wait.
fn wait_readable(fd: RawFd) -> bool {
    // `BorrowedRawFd` is the project's safe `AsFd` wrapper, so this crate needs no `unsafe`.
    let source = flamewm_reactor::BorrowedRawFd(fd);
    let mut fds = [rustix::event::PollFd::new(
        &source,
        rustix::event::PollFlags::IN,
    )];
    loop {
        match rustix::event::poll(&mut fds, None) {
            Ok(_) => return true,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

/// Packaged asset root for the default wallpaper: the installed share directory, else the source tree (same rule as the desktop).
/// Sets the window title to `folder` when it differs from the folder `shown` holds; the title is built only on a change.
fn sync_window_title(
    document: &mut flamewm_ui_document::UiDocumentView<'_>,
    folder: &Path,
    shown: &RefCell<PathBuf>,
) {
    let mut shown = shown.borrow_mut();
    if shown.as_path() != folder {
        *shown = folder.to_path_buf();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        document.window_title(&flamewm_explorer::window_title::window_title(
            folder,
            home.as_deref(),
        ));
    }
}

pub fn main() {
    if let Err(error) = run() {
        eprintln!("flamewm-explorer: {error}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    flamewm_profiler::init_process("flamewm-explorer");
    // Explorer's launches (terminal, Ark, image viewer, xdg-open) get their own app scope. Without it
    // they stay in this process's unit, so their memory and CPU are charged to Explorer's limits.
    flamewm_applications::set_app_scopes(true);
    if flamewm_profiler::enabled() {
        // No reactor timer in this process: a plain thread drains the span window every interval.
        let interval = std::time::Duration::from_secs(flamewm_profiler::profile_interval_secs());
        // A refused thread only costs profiling samples, never the window.
        let _ = std::thread::Builder::new()
            .name("flamewm-explorer-profiler".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);
                    let _ = flamewm_profiler::report_window();
                }
            });
    }
    // One-shot: startup's scan and decode temporaries stay free-but-resident in the malloc arena.
    // A single sleeping thread hands them back; no periodic wake is added.
    // Heap trimming is optional: a refused thread keeps the memory but must not panic the window.
    let _ = std::thread::Builder::new()
        .name("flamewm-explorer-trim".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(10));
            flamewm_ui_x11::release_free_heap();
        });
    // Pre-first-frame steps are timed one by one (`explorer.startup.*`) so the open cost can be attributed.
    let span = flamewm_profiler::start("explorer.startup.args");
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args
        .iter()
        .any(|a| matches!(a.to_string_lossy().as_ref(), "--help" | "-h"))
    {
        println!("FlameWM Explorer — usage: flamewm-explorer [DIRECTORY] | --properties PATH");
        return Ok(());
    }
    // `--properties PATH` opens the folder holding PATH and the Properties dialog for PATH (desktop Properties row).
    let properties_target = match args
        .first()
        .map(|a| a.to_string_lossy().into_owned())
        .as_deref()
    {
        Some("--properties") => args.get(1).map(PathBuf::from),
        _ => None,
    };
    let path = match &properties_target {
        Some(target) => target.clone(),
        None => args.first().map_or_else(home_dir, PathBuf::from),
    };
    let directory = if properties_target.is_some() {
        path.parent().unwrap_or(Path::new("/")).to_path_buf()
    } else if flamewm_explorer::probe::is_dir(&path) {
        path
    } else if flamewm_explorer::probe::is_file(&path) {
        path.parent().unwrap_or(Path::new("/")).to_path_buf()
    } else {
        return Err(format!("not a directory: {}", path.display()));
    };
    // The UI thread waits here before the window opens, so a hung mount must not hold it:
    // bounded like the probes above.
    let canonical = {
        let target = directory.clone();
        flamewm_explorer::probe::run_bounded(flamewm_explorer::probe::PROBE_TIMEOUT, move || {
            fs::canonicalize(target)
        })
    };
    let directory = match canonical {
        Some(resolved) => resolved.map_err(|e| e.to_string())?,
        None => return Err(format!("not responding: {}", directory.display())),
    };
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.workers");
    let (tx, jobs) = mpsc::channel();
    let (scan_tx, scans) = mpsc::channel();
    let (result_tx, results) = mpsc::channel();
    let (chooser_tx, chooser_jobs) = mpsc::channel();
    let (mut reader, writer) = UnixStream::pair().map_err(|e| e.to_string())?;
    reader.set_nonblocking(true).map_err(|e| e.to_string())?;
    // Every clone shares this open file description, so one call makes all wake writers non-blocking.
    writer.set_nonblocking(true).map_err(|e| e.to_string())?;
    let scan_wake = writer.try_clone().map_err(|e| e.to_string())?;
    let chooser_wake = writer.try_clone().map_err(|e| e.to_string())?;
    let chooser_results = result_tx.clone();
    std::thread::Builder::new()
        .name("flamewm-explorer-mime".into())
        .spawn(move || chooser_worker(chooser_jobs, chooser_results, chooser_wake))
        .map_err(|e| e.to_string())?;
    let (preview_loader, preview_job) = preview::channel();
    let preview_results = result_tx.clone();
    let preview_wake = writer.try_clone().map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-explorer-preview".into())
        .spawn(move || preview_worker(preview_job, preview_results, preview_wake))
        .map_err(|e| e.to_string())?;
    let scan_results = result_tx.clone();
    std::thread::Builder::new()
        .name("flamewm-explorer-scan".into())
        .spawn(move || scan_worker(scans, scan_results, scan_wake))
        .map_err(|e| e.to_string())?;
    let thumb_queue = Arc::new(thumbs::ThumbQueue::default());
    let thumb_results = result_tx.clone();
    let thumb_wake = writer.try_clone().map_err(|e| e.to_string())?;
    let thumb_jobs = Arc::clone(&thumb_queue);
    std::thread::Builder::new()
        .name("flamewm-explorer-thumbs".into())
        .spawn(move || {
            flamewm_integrations_linux::background::lower_current_thread();
            thumb_worker(thumb_jobs, thumb_results, thumb_wake);
        })
        .map_err(|e| e.to_string())?;
    // Background threads (search, watcher, recursive size) wake the UI through the same socket.
    let app_events = (
        result_tx.clone(),
        writer.try_clone().map_err(|e| e.to_string())?,
    );
    // At most one SearchTick is queued: the search worker's wake passes through this flag, and the UI
    // clears it when it drains the tick, before it reads the search results.
    let search_tick_pending = Arc::new(AtomicBool::new(false));
    let tick_flag = Arc::clone(&search_tick_pending);
    let (search_tx, search_wake) = (
        result_tx.clone(),
        writer.try_clone().map_err(|e| e.to_string())?,
    );
    let search = SearchWorker::spawn(move || {
        if workers::claim_tick(&tick_flag) && search_tx.send(WorkerResult::SearchTick).is_ok() {
            workers::wake_byte(&search_wake);
        }
    })
    .map_err(|e| e.to_string())?;
    let settings_wake = writer.try_clone().map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-explorer-io".into())
        .spawn(move || worker(jobs, result_tx, writer))
        .map_err(|e| e.to_string())?;
    // The session-bus work (connect, subscribe, the startup round trip and live signals) runs on the
    // settings worker, never on the UI thread, and reaches the UI through the wake socket. It
    // subscribes before it reads the startup snapshot, so a change made in between is queued on the
    // bus socket instead of lost. The first frame uses the default theme and no backdrop.
    let live_settings = Arc::new(Mutex::new(None::<SettingsSnapshot>));
    let (settings_tx, settings_rx) = mpsc::sync_channel::<SettingsSnapshot>(1);
    let settings_live = Arc::clone(&live_settings);
    std::thread::Builder::new()
        .name("flamewm-explorer-settings".into())
        .spawn(move || settings_worker(settings_tx, settings_live, settings_wake))
        .map_err(|e| e.to_string())?;
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.window_geometry");
    // One X connection serves both the root query and the window open.
    let display = SharedDisplay::open()?;
    let (window_w, window_h, window_y) =
        window_frame(display.root_geometry().unwrap_or((u32::MAX, u32::MAX)));
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.app_new");
    let app = Rc::new(RefCell::new(ExplorerApp::new(
        directory, tx, scan_tx, chooser_tx,
    )));
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.places_and_scan");
    {
        let mut app = app.borrow_mut();
        app.window = (window_w as f32, window_h as f32);
        app.events = Some(app_events);
        app.model.preview.loader = preview_loader;
        app.thumb_queue = Some(thumb_queue);
        app.search = Some(search);
        // The first frame shows the quick sidebar; the full one (mount table, GVFS shares) follows as WorkerResult::Places.
        app.reload_places_async();
    }
    // Saved view preferences apply before the first listing: the request carries the hidden flag and the
    // sort order, so applying them after it would leave the first listing unfiltered or in the default order.
    let prefs_span = flamewm_profiler::start("explorer.startup.prefs");
    let saved = prefs::load(&prefs::config_dir());
    {
        let mut app = app.borrow_mut();
        app.model.hidden = saved.show_hidden;
        app.show_type = saved.show_type;
        app.view_mode = saved.view_mode;
        app.column_sort = saved.sort;
        app.saved_prefs = saved;
        app.widths = Widths {
            modified: saved.col_modified as f32,
            size: saved.col_size as f32,
            kind: saved.col_kind as f32,
        }
        .clamped();
    }
    drop(prefs_span);
    // The listing starts before the template decodes, so rows stream in while the window is built.
    app.borrow_mut().scan();
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.template");
    let mut doc = decode_document(UI)?.with_file_drop_target();
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.properties");
    if let Some(target) = properties_target {
        app.borrow_mut().open_properties(target);
    }
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.first_project");
    app.borrow().project(&mut doc)?;
    drop(span);
    // Present-but-unmounted devices arrive from lsblk on a worker, and the udev watch is a background
    // thread: neither blocks the window. Both are started here, before the event loop opens.
    let span = flamewm_profiler::start("explorer.startup.devices");
    app.borrow().refresh_devices();
    app.borrow_mut().watch_devices();
    drop(span);
    let span = flamewm_profiler::start("explorer.startup.event_fds");
    let event_app = Rc::clone(&app);
    let wake_app = Rc::clone(&app);
    let fd = reader.as_raw_fd();
    let wake_live = Arc::clone(&live_settings);
    // Set once a live snapshot is applied; a late startup answer is then dropped.
    let live_seen = Rc::new(std::cell::Cell::new(false));
    let wake_live_seen = Rc::clone(&live_seen);
    // Folder last shown in the window title, shared by the event and wake paths; the title is rebuilt only on a change.
    let event_shown_folder = Rc::new(RefCell::new(PathBuf::new()));
    let wake_shown_folder = Rc::clone(&event_shown_folder);
    // The window maps with its folder title, not the app name, so the first frame is already correct.
    let initial_title = {
        let app = app.borrow();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        flamewm_explorer::window_title::window_title(app.model.tab().path(), home.as_deref())
    };
    let tick_clear = Arc::clone(&search_tick_pending);
    // Ends here: the event loop (window open, first paint) runs inside the call below and is not a startup step.
    drop(span);
    let outcome = run_on_display_role_and_readable_fd(
        display,
        doc,
        UiWindowConfig {
            width: window_w,
            height: window_h,
            x: 80,
            y: window_y,
            title: initial_title,
            identity: Some(flamewm_ui_x11::X11WindowIdentity {
                // Matches flamewm-explorer.desktop (StartupWMClass) so the taskbar resolves the app icon.
                instance: "flamewm-explorer".to_owned(),
                class: "flamewm-explorer".to_owned(),
            }),
        },
        UiWindowRole::Normal,
        fd,
        move || {
            let mut bytes = [0_u8; 1024];
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) => return UiWakeDrain::Retire,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        return UiWakeDrain::Keep;
                    }
                    Err(_) => return UiWakeDrain::Retire,
                }
            }
        },
        move |event, document| {
            let mut app = event_app.borrow_mut();
            let _event_span = flamewm_profiler::start(match event {
                UiControllerEvent::Resized { .. } => "explorer.event.resized",
                UiControllerEvent::Action(_) => "explorer.event.action",
                UiControllerEvent::Key(_) => "explorer.event.key",
                UiControllerEvent::Drag(_) => "explorer.event.other",
                UiControllerEvent::Visibility { .. } => "explorer.event.other",
                UiControllerEvent::FocusLost => "explorer.event.other",
                UiControllerEvent::FocusGained => "explorer.event.other",
            });
            // The body keeps its early returns; the title below is synced after every event whichever path it took.
            let result = (|| -> Result<(), String> {
                match event {
                    UiControllerEvent::Action(action) => {
                        let rubber_before = app.rubber;
                        let scroll_origin_before = app.scroll_origin;
                        let band_before = app.model.tab().band_epoch;
                        // Selection flags of the painted rows as they stand before a rubber step (see `project_rubber_step`).
                        // Only a Motion that changes the band's window rows can flip a selection, so only it takes the
                        // whole-window flag scan; a corner move inside the same rows skips it (same clamp `event` applies).
                        let rubber_rows_move = matches!(action.phase, UiActionPhase::Motion)
                            && app.rubber_rows_move(action.x, action.y);
                        let marquee_before = if rubber_rows_move {
                            Some((
                                app.marquee_selected_slots(),
                                app.model.tab().selected_paths.len(),
                            ))
                        } else {
                            None
                        };
                        // Sidebar and breadcrumb boxes come from the layout engine; read them once per pointer event of a row drag.
                        if app.row_drag.is_some()
                            && matches!(
                                action.phase,
                                UiActionPhase::Motion | UiActionPhase::Release
                            )
                        {
                            app.refresh_drop_zones(&*document);
                        }
                        // A row drag already past the threshold: remember the drop target so a motion that only
                        // moves the ghost can skip the whole-window projection below.
                        let ghost_drag_before = action.phase == UiActionPhase::Motion
                            && app.row_drag.as_ref().is_some_and(|drag| drag.dragging);
                        let drop_before = if ghost_drag_before {
                            app.drop_folder.clone()
                        } else {
                            None
                        };
                        app.event(action);
                        // Before the early returns below: the drag must start while the button is still down.
                        if let Some(paths) = app.file_drag_out.take()
                            && let Err(error) = document.begin_file_drag(paths)
                        {
                            app.model.status = error;
                        }
                        app.sync_scroll();
                        // A wheel notch during a glide only moves the target: the next frame tick projects the burst, so
                        // N notches cost one relayout per frame instead of N.
                        if action.action == "scroll" && app.glide.is_animating(Instant::now()) {
                            return Ok(());
                        }
                        // Motion of a running row drag over the same drop target, origin and list moves only the
                        // ghost (`project_drag_ghost`); a target, origin, list or drag-state change projects in full.
                        if ghost_drag_before
                            && !app.list_dirty
                            && app.scroll_origin == scroll_origin_before
                            && app.drop_folder == drop_before
                            && app.row_drag.as_ref().is_some_and(|drag| drag.dragging)
                            && app.chooser.is_none()
                            && app.rubber.is_none()
                            && app.col_drag.is_none()
                            && app.scroll_drag.is_none()
                            && !app.glide.is_animating(Instant::now())
                        {
                            return app.project_drag_ghost(document);
                        }
                        // A hover is a pointer position, not a state change: the Explorer paints no hover
                        // state, so every pointer move over a row would otherwise re-project the whole window.
                        let pointer_drag = app.row_drag.is_some()
                            || app.rubber.is_some()
                            || app.col_drag.is_some()
                            || app.scroll_drag.is_some();
                        if hover_skips_projection(action.phase, app.list_dirty, pointer_drag) {
                            return Ok(());
                        }
                        // A thumb drag step that clamps to the origin already shown moves nothing: `set_origin`
                        // stores the new origin at once, so an equal origin means rows, thumb and glide are
                        // already right. A real step (origin differs) falls through to the full projection.
                        if action.phase == UiActionPhase::Motion
                            && app.scroll_drag.is_some()
                            // The chooser thumb drag shares `scroll_drag` but pages through `chooser_set_page`
                            // and never touches `scroll_origin`, so it must always project.
                            && app.chooser.is_none()
                            && app.row_drag.is_none()
                            && app.rubber.is_none()
                            && app.col_drag.is_none()
                            && !app.list_dirty
                            && app.scroll_origin == scroll_origin_before
                            && !app.glide.is_animating(Instant::now())
                        {
                            return Ok(());
                        }
                        // A rubber drag changes only the overlay and the rows it crosses (selection is live).
                        if rubber_motion_only(
                            action.phase,
                            app.list_dirty,
                            app.rubber.is_some(),
                            app.row_drag.is_some()
                                || app.col_drag.is_some()
                                || app.scroll_drag.is_some(),
                        ) {
                            // A motion held by the band frame gate paints nothing; the trailing RubberFlush wake does.
                            if app.rubber_deferred {
                                return Ok(());
                            }
                            // Sub-pixel pointer moves clamp to the same rubber corners: the overlay is already right.
                            let band_changed = app.model.tab().band_epoch != band_before;
                            if app.rubber == rubber_before && !band_changed {
                                return Ok(());
                            }
                            if !band_changed {
                                return app.project_rubber(document);
                            }
                            // Rows joined or left the band: repaint only the rows whose selection flipped, the count and the overlay.
                            if let Some((before, count_before)) = marquee_before {
                                return app.project_rubber_step(document, &before, count_before);
                            }
                        }
                    }
                    UiControllerEvent::Key(key) => {
                        app.key(key);
                        app.sync_scroll();
                        if app.close_requested {
                            app.close_requested = false;
                            document.request_close();
                        }
                    }
                    // Settled client size: sizes, scroll window and rows all follow from `window` in project.
                    UiControllerEvent::Resized { width, height } => {
                        // Held sizes are projected by the trailing ResizeFlush wake, not on every event.
                        if !app.resize(*width, *height) {
                            return Ok(());
                        }
                    }
                    UiControllerEvent::Drag(UiDragEvent::Drop {
                        payload: flamewm_ui_x11::DropPayload::ArkExtract { service, path },
                        ..
                    }) => app.ark_drop(service.clone(), path.clone()),
                    UiControllerEvent::Drag(UiDragEvent::Drop { paths, x, y, .. }) => {
                        app.external_drop(paths.clone(), *x, *y);
                    }
                    // Enter/over/leave do not change the list layout.
                    UiControllerEvent::Drag(_) => {}
                    UiControllerEvent::Visibility { obscured } => app.visibility(*obscured),
                    UiControllerEvent::FocusLost => app.focus_lost(),
                    UiControllerEvent::FocusGained => {}
                }
                // A row dragged out of the window starts the XDND drag here, once the event is handled.
                if let Some(paths) = app.file_drag_out.take()
                    && let Err(error) = document.begin_file_drag(paths)
                {
                    app.model.status = error;
                }
                // A dialog that just closed (or any event that ended a blocker) releases its deferred relist.
                app.relist_deferred_if_idle();
                app.list_dirty = false;
                app.project(document)
            })();
            sync_window_title(document, app.model.tab().path(), &event_shown_folder);
            result
        },
        move |document| {
            let mut app = wake_app.borrow_mut();
            let result = (|| -> Result<(), String> {
                // The startup answer arrives after the first frame; a live signal reuses this path.
                // The packaged root (an `current_exe` readlink and a stat) is needed only when a snapshot applies,
                // so it is resolved inside those branches rather than on every X wake.
                let mut snapshot_changed = match settings_rx.try_recv() {
                    Ok(snapshot) if startup_settings_apply(wake_live_seen.get()) => {
                        app.theme = ExplorerTheme::from_snapshot(&snapshot);
                        app.apply_double_click(&snapshot);
                        app.apply_icon_theme(&snapshot);
                        let root = flamewm_api::paths::workspace_packaged_root();
                        let backdrop = theme::window_backdrop(&snapshot, &root);
                        document.request_window_backdrop(Some(backdrop));
                        true
                    }
                    _ => false,
                };
                if let Some(snapshot) = wake_live.lock().ok().and_then(|mut slot| slot.take()) {
                    wake_live_seen.set(true);
                    app.theme = ExplorerTheme::from_snapshot(&snapshot);
                    app.apply_double_click(&snapshot);
                    app.apply_icon_theme(&snapshot);
                    let root = flamewm_api::paths::workspace_packaged_root();
                    let backdrop = theme::window_backdrop(&snapshot, &root);
                    document.request_window_backdrop(Some(backdrop));
                    snapshot_changed = true;
                }
                // Every X wake (a pure window move included) lands here. Project only when something this
                // closure owns changed: a worker message, a settings snapshot, the list origin, or a running glide.
                let mut changed = snapshot_changed;
                let mut rubber_flush = false;
                loop {
                    match results.try_recv() {
                        Ok(WorkerResult::RubberFlush) => rubber_flush = true,
                        Ok(message) => {
                            // Clear before the app reads search results, so a tick claimed after this point is sent again.
                            if matches!(message, WorkerResult::SearchTick) {
                                tick_clear.store(false, Ordering::Release);
                            }
                            app.wake(message);
                            changed = true;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            // No worker can report again: a stuck busy flag would block every later action.
                            if app.busy {
                                app.busy = false;
                                app.model.status = "File worker stopped".into();
                                changed = true;
                            }
                            break;
                        }
                    }
                }
                for rx in std::mem::take(&mut app.ark_extracts) {
                    match rx.try_recv() {
                        Ok(Ok(report)) => {
                            app.busy = false;
                            app.model.status =
                                format!("Extracted {} item(s) from Ark", report.created.len());
                            app.scan();
                        }
                        Ok(Err(flamewm_explorer::dndext::ExtractError::Cancelled)) => {
                            app.busy = false;
                            app.cancel = CancellationToken::new();
                            app.model.status =
                                "Extraction cancelled; no partial files were left".into();
                        }
                        Ok(Err(error)) => {
                            app.busy = false;
                            app.cancel = CancellationToken::new();
                            app.model.status = format!("Ark extraction failed: {error:?}");
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => app.ark_extracts.push(rx),
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            app.busy = false;
                            app.model.status = "Ark extraction ended unexpectedly".into();
                        }
                    }
                }
                app.resume_deferred_transfer();
                app.sync_scroll();
                // A batch or operation that just finished (even one that completed nothing) releases its deferred relist.
                app.relist_deferred_if_idle();
                changed |= std::mem::take(&mut app.list_dirty);
                // Trailing edge of the band gate: apply the held point. Only the band's rows and overlay repaint
                // (a full projection would relayout the window at frame rate); a same-wake change projects in full.
                if rubber_flush {
                    let before = app.marquee_selected_slots();
                    let count_before = app.model.tab().selected_paths.len();
                    let epoch_before = app.model.tab().band_epoch;
                    if app.flush_rubber_band(Instant::now()) && !changed && !app.hidden.is_hidden()
                    {
                        return if app.model.tab().band_epoch == epoch_before {
                            app.project_rubber(document)
                        } else {
                            app.project_rubber_step(document, &before, count_before)
                        };
                    }
                }
                // A covered window paints nothing: worker results stay in the model, and the uncover
                // projection (`UiControllerEvent::Visibility`) paints them once. Thumbnail completions and
                // glide ticks would otherwise re-project a hidden window on every decode.
                if app.hidden.is_hidden() {
                    return Ok(());
                }
                if changed {
                    return app.project(document);
                }
                // A glide frame moves the rows only: no text, icon or chrome relayout.
                if app.glide.is_animating(Instant::now()) {
                    return app.project_rows(document, false);
                }
                Ok(())
            })();
            // A wake can change the folder (a finished worker, a deferred navigation), so the title is synced here too.
            sync_window_title(document, app.model.tab().path(), &wake_shown_folder);
            result
        },
    );
    // Closing the window cancels a running transfer and waits for its staging
    // output to be gone before the process exits, so no partial file survives.
    // This runs on every exit path, including a failed event loop: a broken window
    // must not leave half-published staging entries behind.
    Rc::clone(&app).borrow_mut().close();
    outcome
}

/// A hover moves no Explorer state, so it needs no projection unless a list change is already pending.
/// A hover, or a motion with no drag in progress, changes no state, so it does not re-project the window.
fn hover_skips_projection(phase: UiActionPhase, list_dirty: bool, pointer_drag: bool) -> bool {
    !list_dirty
        && (phase == UiActionPhase::Hover || (phase == UiActionPhase::Motion && !pointer_drag))
}

/// Motion during a pure rubber-band drag (no row, column or scroll drag) with a clean list.
fn rubber_motion_only(
    phase: UiActionPhase,
    list_dirty: bool,
    rubber: bool,
    other_drag: bool,
) -> bool {
    !list_dirty && phase == UiActionPhase::Motion && rubber && !other_drag
}

#[cfg(test)]
#[path = "tests/internal_drag_tests.rs"]
mod internal_drag_tests;

#[cfg(test)]
#[path = "tests/window_frame_tests.rs"]
mod window_frame_tests;

#[cfg(test)]
#[path = "tests/explorer_resize_tests.rs"]
mod explorer_resize_tests;

#[cfg(test)]
#[path = "tests/open_status_tests.rs"]
mod open_status_tests;

#[cfg(test)]
#[path = "tests/input_focus_tests.rs"]
mod input_focus_tests;

#[cfg(test)]
#[path = "tests/run_prompt_tests.rs"]
mod run_prompt_tests;

#[cfg(test)]
#[path = "tests/preview_key_tests.rs"]
mod preview_key_tests;

#[cfg(test)]
#[path = "tests/shortcut_parity_tests.rs"]
mod shortcut_parity_tests;

#[cfg(test)]
#[path = "tests/search_visible_app_tests.rs"]
mod search_visible_app_tests;

#[cfg(test)]
#[path = "tests/navigation_worker_tests.rs"]
mod navigation_worker_tests;

#[cfg(test)]
#[path = "tests/address_bar_tests.rs"]
mod address_bar_tests;

#[cfg(test)]
#[path = "tests/access_dialog_tests.rs"]
mod access_dialog_tests;

#[cfg(test)]
#[path = "tests/context_menu_tests.rs"]
mod context_menu_tests;

/// Which image fills a row's icon slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowIcon {
    /// A decoded thumbnail, by cache id.
    Thumbnail(u64),
    /// The embedded type glyph for `view::file_icon`.
    Type(&'static str),
}

/// A row shows the thumbnail only when one is ready in the cache; every other state (queued, failed,
/// empty canvas, non-image row) resolves to a compiled family glyph. Keeping this pure makes the
/// "never blank" contract testable without a live document.
fn row_icon_choice(entry: &Entry, thumbnail: Option<&(u64, Arc<Vec<u8>>)>) -> RowIcon {
    match thumbnail {
        Some((id, _)) => RowIcon::Thumbnail(*id),
        None => RowIcon::Type(view::file_icon(entry)),
    }
}

#[cfg(test)]
#[path = "tests/icon_slot_tests.rs"]
mod icon_slot_tests;

/// Parent directory of the first path, used as the location line of a confirmation.
fn parent_dir(paths: &[PathBuf]) -> PathBuf {
    paths
        .first()
        .and_then(|p| p.parent())
        .unwrap_or(Path::new("/"))
        .to_path_buf()
}

/// Converts `flamewm-remote-fs` listing chunks on this thread and forwards them to the UI loop.
fn forward_listing(
    generation: u64,
    path: PathBuf,
    url: RemoteUrl,
    events: Receiver<ListEvent>,
    tx: Sender<WorkerResult>,
    mut wake: UnixStream,
) {
    loop {
        match events.recv() {
            Ok(ListEvent::Chunk(items)) => {
                let rows = items
                    .iter()
                    .map(|item| remote::entry_of(&url, item))
                    .collect();
                send_wake(
                    &mut wake,
                    &tx,
                    WorkerResult::RemoteRows {
                        generation,
                        path: path.clone(),
                        rows,
                    },
                );
            }
            Ok(ListEvent::Done { .. }) => {
                send_wake(
                    &mut wake,
                    &tx,
                    WorkerResult::RemoteDone {
                        generation,
                        path: path.clone(),
                        failure: None,
                    },
                );
                return;
            }
            Ok(ListEvent::Failed(flamewm_remote_fs::Error::Cancelled)) => return,
            Ok(ListEvent::Failed(error)) => {
                if matches!(
                    error,
                    flamewm_remote_fs::Error::HostKeyUnknown { .. }
                        | flamewm_remote_fs::Error::AuthFailed { .. }
                ) {
                    send_wake(
                        &mut wake,
                        &tx,
                        WorkerResult::RemoteBlocked {
                            generation,
                            path: path.clone(),
                            error,
                        },
                    );
                } else {
                    send_wake(
                        &mut wake,
                        &tx,
                        WorkerResult::RemoteDone {
                            generation,
                            path: path.clone(),
                            failure: Some(remote::describe(&error)),
                        },
                    );
                }
                return;
            }
            Err(_) => {
                send_wake(
                    &mut wake,
                    &tx,
                    WorkerResult::RemoteDone {
                        generation,
                        path: path.clone(),
                        failure: Some("Remote listing ended unexpectedly".into()),
                    },
                );
                return;
            }
        }
    }
}

/// Waits for a remote download and reports the local cache path, or the error, to the UI loop.
fn forward_download(
    local: PathBuf,
    transfers: Receiver<TransferEvent>,
    tx: Sender<WorkerResult>,
    mut wake: UnixStream,
) {
    let result: Result<(), String> = loop {
        match transfers.recv() {
            Ok(TransferEvent::Done { .. }) => break Ok(()),
            Ok(TransferEvent::Progress { .. }) => {}
            Ok(TransferEvent::Failed(error)) => break Err(remote::describe(&error)),
            Err(_) => break Err("Download ended unexpectedly".into()),
        }
    };
    send_wake(
        &mut wake,
        &tx,
        WorkerResult::RemoteDownloaded { local, result },
    );
}

#[cfg(test)]
mod startup_artifact_tests {
    // The app decodes this artifact before showing a window; a duplicate id fails here.
    #[test]
    fn compiled_ui_decodes_like_startup() {
        super::decode_document(super::UI).expect("explorer UI decodes");
    }
}

#[cfg(test)]
mod grid_type_icon_tests {
    // `.cell-name` is hidden in the grid, so a cell's fallback icon must not live inside it.
    #[test]
    fn every_grid_slot_has_its_own_type_icons() {
        let doc = super::decode_document(super::UI).expect("explorer UI decodes");
        for slot in [0, flamewm_explorer::ROW_SLOTS - 1] {
            for kind in super::ROW_ICONS {
                let id = format!("gico-{slot}-{kind}");
                assert!(doc.layout_box_by_id(&id, (1280.0, 720.0)).is_some(), "{id}");
            }
        }
    }
}
