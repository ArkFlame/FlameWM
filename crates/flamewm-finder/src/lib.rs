//! Native `FlameWM` file finder: one glass search window over a bounded filename index.
//!
//! The index is read from the on-disk cache at start, so the first query answers at once. A walk of
//! the home folder runs on one worker thread and replaces the index when it finishes. The window is
//! toggled by the session shortcut; see [`instance`].

mod format;
mod index;
mod input;
mod instance;
mod keys;
mod kind;
mod paint;
mod palette;
mod preview;
mod quick;
mod rank;
mod recent_docs;
mod search;
mod settings_sync;
mod state;
mod verbs;
mod watch;

use std::cell::{Cell, RefCell};
use std::env;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use calloop::Interest;
use flamewm_api::applications::{ApplicationLaunchOptions, DesktopApplication};
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_applications::ApplicationCatalog;
use flamewm_control_dbus::{ControlSignal, ControlSignalClient, IFACE_SETTINGS, initial_settings};
use flamewm_reactor::{FdAction, Reactor, WakeDeadline};
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    RawPressWatch, UiActionEvent, UiActionPhase, UiColor, UiControllerEvent, UiDocumentAccess,
    UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, WindowGeometrySlot,
    X11WindowIdentity, decode_document,
    run_with_controller_events_role_with_presses_and_reactor_geometry,
};

use index::{Entry, Index, Shared};
use keys::{Command, Modifiers};
use kind::{KINDS, Kind};
use palette::{CommandSpec, Mode};
use preview::Preview;
use search::{Hits, Query};

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-finder.rwr"));
const WIDTH: u32 = 720;
const HEIGHT: u32 = 520;
/// Result rows that exist in the document; the list scrolls through them.
const ROW_SLOTS: usize = 8;
/// Preview lines that exist in the document.
const PREVIEW_SLOTS: usize = 24;
/// Name pieces per row that exist in the document; a name split by more terms merges the tail.
const SEGMENT_SLOTS: usize = 8;
/// Tiles per row in the grid view.
const GRID_COLUMNS: usize = 4;
/// Duplicate groups shown by the duplicates dialog.
const DUPLICATE_SLOTS: usize = 6;
const QUERY_LIMIT: usize = 256;
const PLACEHOLDER_INTERVAL: Duration = Duration::from_secs(5);
const PLACEHOLDERS: [&str; 4] = [
    "Search everything",
    "report type:pdf",
    "in:~/Projects config",
    "photo.jpg",
];
const TEXT_RGB: u32 = 0x00f5_f5f7;
const MUTED_RGB: u32 = 0x00a1_a1a6;
const SUBTLE_RGB: u32 = 0x0086_868b;
/// Settings `accent` default; keep equal to `DEFAULT_ACCENT` in `flamewm-api/src/settings.rs`.
const ACCENT_RGB: u32 = 0x00d3_2f2f;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    None,
    Preview,
    Details,
    Help,
    Duplicates,
    Setup,
    /// Tab sheet of actions for the selected file or app.
    Verbs,
    /// Cancel-first sheet before a session-ending system action runs.
    Confirm,
}

/// One row or tile of the current view.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Entry(usize),
    Command(&'static CommandSpec),
    Scope(palette::Choice),
    /// Calculator answer; Enter puts the result into the search box.
    Calc(quick::Answer),
    /// Index into `Finder::apps`.
    App(usize),
    Action(&'static quick::SystemAction),
}

/// What the background worker sends the window: the application list first, then the file index.
enum Loaded {
    /// The live appearance settings, once the control service answers (defaults until then).
    Settings(SettingsSnapshot),
    Apps(Vec<DesktopApplication>),
    /// Whether the session allows the log out action.
    Session(bool),
    /// The launch-frequency table that ranks applications.
    Frecency(quick::Frecency),
    /// The recently used documents, when their read missed the startup deadline.
    Docs(Vec<String>),
    /// The shared index holds the cached listing; the fresh walk still runs.
    Cached,
    /// The shared index holds the fresh walk.
    Files,
    /// The live watcher changed the shared index.
    Changed,
    /// A preview load finished: its generation, the entry and the content.
    Preview(u64, Entry, Preview),
    /// A ranking finished or failed: applied only when it is for the newest request.
    Ranked(rank::Reply),
}

/// Text and accent colours for the current glass tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    text: u32,
    muted: u32,
    subtle: u32,
    accent: u32,
}

impl Palette {
    /// Light text on dark glass, dark text on light glass, and the Settings `accent` colour.
    fn for_theme(theme: &SettingsSnapshot) -> Self {
        let accent = match theme.values.get("accent") {
            Some(SettingValue::Text(hex)) => u32::from_str_radix(hex.trim_start_matches('#'), 16)
                .map_or(ACCENT_RGB, |rgb| rgb & 0x00ff_ffff),
            _ => ACCENT_RGB,
        };
        if flamewm_api::color::luminance(surface_fill(theme).rgb) > 150 {
            Self {
                text: 0x001d_1d1f,
                muted: 0x0051_5154,
                subtle: 0x006e_6e73,
                accent,
            }
        } else {
            Self {
                text: TEXT_RGB,
                muted: MUTED_RGB,
                subtle: SUBTLE_RGB,
                accent,
            }
        }
    }
}

struct Finder {
    home: String,
    index: Shared,
    walking: bool,
    query: String,
    parsed: Query,
    hits: Hits,
    /// Index revision and day the current `hits` were computed for, and the query text, so an
    /// unchanged request reuses the ranking instead of scanning the index again.
    hits_revision: u64,
    hits_now: i64,
    hits_query: String,
    /// Parsed form of `hits_query` and every index position it matched, so a query that only adds
    /// terms rescans those matches instead of the whole index (see `search::narrows`). Shared with
    /// the ranking worker, which may scan only these positions.
    hits_parsed: Query,
    hits_matches: Arc<Vec<usize>>,
    /// Recent superseded pools, newest last, capped by `HITS_HISTORY_LIMIT`. Backspace (or any
    /// edit that widens the query) is not a narrowing of the current pool, so without these it
    /// rescanned the whole index; any entry whose query narrows to the current one is a valid
    /// superset pool instead. Cleared whenever the index revision moves.
    hits_history: Vec<(Query, Arc<Vec<usize>>)>,
    /// Scans the index for the file results on the ranking worker (see `rank`).
    rank_loader: rank::Loader,
    selected: usize,
    first: usize,
    navigating: bool,
    placeholder: usize,
    overlay: Overlay,
    preview: Option<(Entry, Preview)>,
    preview_offset: usize,
    /// Asks the preview worker for the selected entry's content, off the UI thread.
    preview_loader: preview::Loader,
    /// The user's list or grid choice for search results. The home view is always tiles.
    grid: bool,
    groups: Vec<Vec<usize>>,
    /// `Index::duplicates_revision` the `groups` were computed for.
    groups_revision: u64,
    theme: SettingsSnapshot,
    palette: Palette,
    pid_file: PathBuf,
    last_click: Option<(usize, Instant)>,
    apps: Vec<DesktopApplication>,
    /// Calculator answer, application matches and system actions for the current query.
    answer: Option<quick::Answer>,
    app_hits: Vec<usize>,
    actions: Vec<&'static quick::SystemAction>,
    /// Stays false until the session says logout is allowed (fail closed).
    logout: bool,
    /// System action waiting for the confirm sheet's Confirm row.
    pending: Option<&'static quick::SystemAction>,
    /// Actions for the selected result while the Tab sheet is open.
    verbs: &'static [verbs::Verb],
    /// Highlighted row of the Tab sheet.
    verb: usize,
    frecency: quick::Frecency,
    frecency_file: Option<PathBuf>,
    /// Saves the table off the UI thread, in launch order (see `quick::FrecencyWriter`).
    frecency_writer: quick::FrecencyWriter,
    /// Stays false until the worker delivers the table; applications are not ranked before that.
    frecency_ready: bool,
    /// Bumped by `accept_apps`; keys the cached application rows (see `state::QuickInputs`).
    apps_revision: u64,
    /// Bumped by `accept_frecency` and `launch_app`; keys the cached application rows.
    frecency_revision: u64,
    /// Query and inputs the calculator, application and action rows were last built for.
    quick_key: Option<(String, state::QuickInputs)>,
    /// Bumped whenever a result, quick or application row would paint differently.
    list_revision: u64,
    /// What the result rows last painted; an identical key skips the row repaint (see `paint`).
    rows_key: Option<paint::RowsKey>,
    /// Previous projection key for each visible result slot.
    row_keys: [Option<paint::RowKey>; ROW_SLOTS],
    /// Footer content key of the last paint; equal means the line is unchanged.
    selection_key: Option<paint::SelectionKey>,
    /// Footer text for the selected result; a reused buffer filled from indexed entry fields only.
    selection_text: String,
    /// Index state shown by the status text; equal means the text node is unchanged.
    status_key: Option<(bool, bool, usize)>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or(0)
}

/// Short mark for the type column: the extension in capitals, or `DIR` / `FILE`.
fn mark_for(entry: &Entry) -> String {
    if entry.is_dir {
        return "DIR".to_owned();
    }
    let name = entry.name();
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 4 => {
            ext.to_uppercase()
        }
        _ => "FILE".to_owned(),
    }
}

/// Builds the size/age line in `out`, which is cleared first. The middle dot is inserted in place,
/// so a repeated row keeps the buffer it already allocated.
fn meta_line_into(entry: &Entry, now: i64, out: &mut String) {
    out.clear();
    meta_into(entry.is_dir, entry.size, entry.modified, now, out);
}

/// Appends the size/age part of a row's meta line to `out` without clearing it.
fn meta_into(is_dir: bool, size: u64, modified: i64, now: i64, out: &mut String) {
    if is_dir {
        out.push_str("Folder");
    } else {
        format::bytes_into(size, out);
    }
    let head = out.len();
    format::relative_time_into(modified, now, out);
    if out.len() > head {
        out.insert_str(head, " · ");
    }
}

fn meta_line(entry: &Entry, now: i64) -> String {
    let mut out = String::new();
    meta_line_into(entry, now, &mut out);
    out
}

fn window_backdrop(snapshot: &SettingsSnapshot) -> flamewm_ui_x11::backdrop::WindowBackdrop {
    let blur = match snapshot.values.get("surfaceBlurPercent") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => 80,
    };
    let opacity = match snapshot.values.get("surfaceOpacity") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => 50,
    };
    // One call: the pair was resolved twice, once per field, re-reading the appearance settings.
    let (opacity_percent, blur_percent) =
        flamewm_ui_core::glass::window_backdrop_material(snapshot, opacity, blur);
    flamewm_ui_x11::backdrop::WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot,
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent,
        blur_percent,
    }
}

/// Drains a wake pipe. The pipe carries only "something changed" bytes, so the data is discarded.
fn drain(reader: &mut UnixStream) -> UiWakeDrain {
    let mut buffer = [0_u8; 64];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return UiWakeDrain::Retire,
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return UiWakeDrain::Keep;
            }
            Err(_) => return UiWakeDrain::Retire,
        }
    }
}

/// Waits for a background load until `deadline`. A load still running then is finished by its own
/// thread and delivered later as `wrap(value)`, waking the window, so a slow read neither holds up
/// the index nor loses its value.
fn wait_or_deliver_late<T: Send + 'static>(
    rx: Receiver<T>,
    deadline: Instant,
    sender: &mpsc::SyncSender<Loaded>,
    wake: &UnixStream,
    wrap: fn(T) -> Loaded,
) -> Option<T> {
    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(value) => Some(value),
        Err(RecvTimeoutError::Timeout) => {
            // Without a cloned wake pipe the value is still delivered; the window picks it up at its
            // next wake.
            let mut late_wake = wake.try_clone().ok();
            let late_sender = sender.clone();
            std::thread::spawn(move || {
                let Ok(value) = rx.recv() else {
                    return;
                };
                if late_sender.send(wrap(value)).is_err() {
                    return;
                }
                if let Some(wake) = late_wake.as_mut() {
                    let _ = wake.write(&[1]);
                }
            });
            None
        }
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// Installs `next` as the shared index. Recent documents come from `docs` once they loaded; while
/// they are still loading, the list a late delivery already applied to the shared index is kept.
fn install_index(shared: &Shared, mut next: Index, docs: Option<Vec<String>>) {
    let mut slot = shared.write();
    next.set_docs(docs.unwrap_or_else(|| slot.doc_paths.clone()));
    *slot = next;
}

fn nonblocking_pair() -> Result<(UnixStream, UnixStream), String> {
    let (reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    writer
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    Ok((reader, writer))
}

/// Starts the window. Returns `Ok` without a window when this launch toggled an open finder off.
pub fn run() -> Result<(), String> {
    let home = env::var("HOME").unwrap_or_default();
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let cache_file = index::cache_path(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME"));
    let cache_dir = cache_file.as_deref().and_then(Path::parent);
    let pid_file = instance::pid_path(runtime_dir.as_deref(), cache_dir)
        .ok_or_else(|| "no runtime or cache folder for the finder pid file".to_owned())?;
    if instance::claim(&pid_file, Path::new("/proc")) == instance::Claim::Toggled {
        return Ok(());
    }
    let result = show(&home, cache_file.as_deref(), &pid_file);
    instance::release(&pid_file);
    result
}

/// The next placeholder deadline when `now` has reached `due`; `None` while the tick is not due.
fn placeholder_due(now: Instant, due: Instant) -> Option<Instant> {
    (now >= due).then(|| now + PLACEHOLDER_INTERVAL)
}

/// Arms or disarms the placeholder tick. It is armed only while it can change the paint: the query
/// box is empty and the window is in view. Anywhere else a tick would wake the thread for nothing,
/// so the reactor deadline is cleared instead (zero idle wakeups).
fn sync_placeholder(
    deadline: &WakeDeadline,
    due: &Cell<Option<Instant>>,
    wanted: bool,
    now: Instant,
) {
    match (wanted, due.get()) {
        (true, None) => {
            let next = now + PLACEHOLDER_INTERVAL;
            due.set(Some(next));
            deadline.set(Some(next));
        }
        (false, Some(_)) => {
            due.set(None);
            deadline.set(None);
        }
        _ => {}
    }
}

fn show(home: &str, cache_file: Option<&Path>, pid_file: &Path) -> Result<(), String> {
    // Defaults for the first paint (the same value `initial_settings` falls back to); the live
    // snapshot arrives on the worker below and is applied from the wake pipe.
    let theme = SettingsSnapshot::new(0);
    let backdrop = window_backdrop(&theme);
    let mut document = decode_document(UI)?.with_window_backdrop(backdrop);
    let shared = Shared::default();
    // Connected before the window exists, so the first ranking request already has a worker to reach.
    let (rank_loader, rank_job) = rank::channel(shared.clone());
    let mut app = Finder::new(
        home.to_owned(),
        shared.clone(),
        theme,
        pid_file.to_path_buf(),
        rank_loader,
    );
    app.paint(&mut document)?;

    app.frecency_file = cache_file
        .and_then(Path::parent)
        .map(|dir| dir.join("frecency.tsv"));
    let (mut index_reader, mut index_writer) = nonblocking_pair()?;
    let (sender, receiver) = mpsc::sync_channel::<Loaded>(1);
    let (mut preview_reader, mut preview_writer) = nonblocking_pair()?;
    let (preview_loader, preview_job) = preview::channel();
    app.preview_loader = preview_loader;
    let preview_sender = sender.clone();
    std::thread::spawn(move || {
        flamewm_integrations_linux::background::lower_current_thread();
        // Each answer is for the newest request only; the window drops the rest by generation.
        preview_job.run(|(generation, entry, content)| {
            if preview_sender
                .send(Loaded::Preview(generation, entry, content))
                .is_ok()
            {
                let _ = preview_writer.write(&[1]);
            }
        });
    });
    let (mut rank_reader, mut rank_writer) = nonblocking_pair()?;
    let rank_sender = sender.clone();
    std::thread::spawn(move || {
        // Each reply is for the newest request only; the window drops the rest by generation.
        rank_job.run(|reply| {
            if rank_sender.send(Loaded::Ranked(reply)).is_ok() {
                let _ = rank_writer.write(&[1]);
            }
        });
    });
    let walk_cache = cache_file.map(Path::to_path_buf);
    let roots = index::default_roots(env::var_os("HOME"));
    let worker_index = shared;
    // The frecency table is read on its own thread; applications rank only once it arrives.
    let frecency_rx = app.frecency_file.clone().map(quick::Frecency::load_later);
    // Read once per launch: documents opened later show up after the next start. The read runs on
    // its own thread, so the UI thread never waits on the file before the first paint.
    let docs_rx = recent_docs::path(env::var_os("XDG_DATA_HOME"), env::var_os("HOME"))
        .map(recent_docs::load_later);
    // Subscribe before the initial fetch so a change during startup is not lost. The live
    // snapshot supersedes any late initial response from the detached fetch.
    let settings_signals = match ControlSignalClient::connect_session_scoped(Some(IFACE_SETTINGS)) {
        Ok(signals) => Some(signals),
        Err(error) => {
            eprintln!("flamewm-finder: settings watcher unavailable: {error}");
            None
        }
    };
    let settings_inbox = Rc::new(RefCell::new(settings_sync::SettingsInbox::default()));
    // The live settings callback runs on the UI reactor and needs its own writer: the UI only
    // drains the inbox on a wake, so a live change must write here or it waits for another event.
    let mut live_settings_wake = index_writer
        .try_clone()
        .map_err(|error| error.to_string())?;
    // The control-bus settings round trip runs here, never on the UI thread; its answer joins the
    // loaded-data channel and wakes the window like the index does.
    let settings_sender = sender.clone();
    let mut settings_wake = index_writer
        .try_clone()
        .map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-finder-settings".into())
        .spawn(move || {
            let snapshot = initial_settings();
            if settings_sender.send(Loaded::Settings(snapshot)).is_ok() {
                let _ = settings_wake.write(&[1]);
            }
        })
        .map_err(|error| error.to_string())?;
    std::thread::spawn(move || {
        // Background priority: the file walk must never compete with the UI thread.
        flamewm_integrations_linux::background::lower_current_thread();
        // Applications first: the desktop catalog is a few hundred small files, so it lands
        // long before the file walk finishes.
        let apps = ApplicationCatalog::discover()
            .map(|catalog| catalog.all())
            .unwrap_or_default();
        if sender.send(Loaded::Apps(apps)).is_ok() {
            let _ = index_writer.write(&[1]);
        }
        if sender
            .send(Loaded::Session(quick::logout_allowed()))
            .is_ok()
        {
            let _ = index_writer.write(&[1]);
        }
        // A hung state mount must not keep the file index from ever starting, so both loads share
        // one 5 s deadline. The table is only ever sent when it really loaded: until then it stays
        // "not ready" and `launch_app` will not save over a file that may hold the real counts.
        // A slow read is finished by its own thread and delivered late.
        let deadline = Instant::now() + Duration::from_secs(5);
        let frecency = match frecency_rx {
            None => Some(quick::Frecency::default()),
            Some(rx) => {
                wait_or_deliver_late(rx, deadline, &sender, &index_writer, Loaded::Frecency)
            }
        };
        if let Some(frecency) = frecency
            && sender.send(Loaded::Frecency(frecency)).is_ok()
        {
            let _ = index_writer.write(&[1]);
        }
        // A slow recent-list read is delivered late too, so the list never stays empty all session.
        let docs = docs_rx.and_then(|rx| {
            wait_or_deliver_late(rx, deadline, &sender, &index_writer, Loaded::Docs)
        });
        // The cached index answers queries while the fresh walk runs; reading it here keeps the
        // window's first paint off the disk.
        if let Some(cached) = walk_cache.as_deref().and_then(index::load_cache) {
            install_index(&worker_index, cached, docs.clone());
            if sender.send(Loaded::Cached).is_ok() {
                let _ = index_writer.write(&[1]);
            }
        }
        // Watches are armed before the walk reaches each folder, so a file created while the walk
        // runs is seen by the first watcher batch instead of being missed until a restart.
        let mut session = match watch::Session::new(&roots) {
            Ok(session) => Some(session),
            Err(error) => {
                eprintln!("flamewm-finder: live index updates unavailable: {error}");
                None
            }
        };
        let mut fresh = match session.as_mut() {
            Some(session) => index::walk_watched(
                &roots,
                index::MAX_ENTRIES,
                index::MAX_DEPTH,
                index::WALK_BUDGET,
                |dir| session.watch_dir(dir),
            ),
            None => index::walk(
                &roots,
                index::MAX_ENTRIES,
                index::MAX_DEPTH,
                index::WALK_BUDGET,
            ),
        };
        if let Some(path) = &walk_cache {
            let _ = index::save_cache(path, &fresh);
        }
        install_index(&worker_index, fresh, docs);
        if sender.send(Loaded::Files).is_ok() {
            let _ = index_writer.write(&[1]);
        }
        let Some(session) = session else {
            return;
        };
        // The watcher keeps the shared index current for the life of the window.
        // Blocking send: the channel holds one message, so a `try_send` drops the batch whenever a
        // preview or load result is queued, and the rows stay stale. The watcher calls this after
        // `step` has released the index lock, and the UI drains the channel on every wake.
        let result = session.run(worker_index, roots, move || {
            if sender.send(Loaded::Changed).is_ok() {
                let _ = index_writer.write(&[1]);
            }
        });
        if let Err(error) = result {
            eprintln!("flamewm-finder: live index updates stopped: {error}");
        }
    });

    // One reactor owns both wake sources: the index-ready descriptor and the placeholder deadline.
    // The deadline is a reactor timer, so the placeholder adds no thread and no extra wake, and it
    // is disarmed while the query is typed or the window is hidden (see `sync_placeholder`).
    let mut reactor = Reactor::new().map_err(|error| error.to_string())?;
    let _settings_registration = if let Some(signals) = settings_signals {
        let fd = signals.watch().fd;
        let inbox = Rc::clone(&settings_inbox);
        Some(
            reactor
                .register_raw_fd_with_action(fd, Interest::READ, move |_, _| {
                    match signals.on_ready(|signal| {
                        if let ControlSignal::SettingsSnapshotChanged { snapshot } = signal {
                            inbox.borrow_mut().accept_live(snapshot);
                            let _ = live_settings_wake.write(&[1]);
                        }
                    }) {
                        Ok(_) if signals.is_connected() => FdAction::Continue,
                        Ok(_) => FdAction::Remove,
                        Err(error) => {
                            eprintln!("flamewm-finder: settings watcher stopped: {error}");
                            FdAction::Remove
                        }
                    }
                })
                .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    let placeholder_deadline = reactor.owned_wake_deadline();
    let placeholder_due_at: Rc<Cell<Option<Instant>>> =
        Rc::new(Cell::new(Some(Instant::now() + PLACEHOLDER_INTERVAL)));
    placeholder_deadline.set(placeholder_due_at.get());
    let _index_registration = reactor
        .register_raw_fd_with_action(index_reader.as_raw_fd(), Interest::READ, move |_, _| {
            match drain(&mut index_reader) {
                UiWakeDrain::Keep => FdAction::Continue,
                UiWakeDrain::Retire => FdAction::Remove,
            }
        })
        .map_err(|error| error.to_string())?;
    let _preview_registration = reactor
        .register_raw_fd_with_action(preview_reader.as_raw_fd(), Interest::READ, move |_, _| {
            match drain(&mut preview_reader) {
                UiWakeDrain::Keep => FdAction::Continue,
                UiWakeDrain::Retire => FdAction::Remove,
            }
        })
        .map_err(|error| error.to_string())?;
    let _rank_registration = reactor
        .register_raw_fd_with_action(rank_reader.as_raw_fd(), Interest::READ, move |_, _| {
            match drain(&mut rank_reader) {
                UiWakeDrain::Keep => FdAction::Continue,
                UiWakeDrain::Retire => FdAction::Remove,
            }
        })
        .map_err(|error| error.to_string())?;

    let window = Rc::new(RefCell::new(app));
    let event_window = Rc::clone(&window);
    let wake_window = Rc::clone(&window);
    let obscured = Rc::new(Cell::new(false));
    let event_obscured = Rc::clone(&obscured);
    // Watcher batches that arrived while the window was obscured. Ranking them is deferred to the
    // moment the window comes back into view, so a hidden finder runs no index scans.
    let pending_changes = Rc::new(Cell::new(false));
    let event_pending = Rc::clone(&pending_changes);
    let wake_pending = Rc::clone(&pending_changes);
    let incoming: Rc<RefCell<Receiver<Loaded>>> = Rc::new(RefCell::new(receiver));
    let wake_incoming = Rc::clone(&incoming);
    let event_deadline = placeholder_deadline.clone();
    let event_due_at = Rc::clone(&placeholder_due_at);
    let wake_due_at = Rc::clone(&placeholder_due_at);

    run_with_controller_events_role_with_presses_and_reactor_geometry(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x: 120,
            y: 90,
            title: "FlameWM Finder".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-finder".into(),
                class: "flamewm-finder".into(),
            }),
        },
        UiWindowRole::Normal,
        &mut reactor,
        WindowGeometrySlot::default(),
        RawPressWatch::default(),
        |_, _| Ok(()),
        move |event, doc| {
            let mut app = event_window.borrow_mut();
            let result = match event {
                UiControllerEvent::Action(action) => app.action(action, doc),
                UiControllerEvent::Key(key) => app.key(key, doc),
                UiControllerEvent::Visibility { obscured } => {
                    if event_obscured.replace(*obscured) && !*obscured {
                        // Coming back into view applies the deferred watcher batches once, then
                        // repaints every row, whatever the key says.
                        if event_pending.replace(false) {
                            app.accept_changes();
                        }
                        app.rows_key = None;
                        app.status_key = None;
                        app.selection_key = None;
                        app.paint(doc)
                    } else {
                        Ok(())
                    }
                }
                UiControllerEvent::Resized { .. }
                | UiControllerEvent::Drag(_)
                | UiControllerEvent::FocusLost
                | UiControllerEvent::FocusGained => Ok(()),
            };
            // Typing and visibility changes arm or disarm the tick here, not in the wake handler.
            sync_placeholder(
                &event_deadline,
                &event_due_at,
                app.query.is_empty() && !event_obscured.get(),
                Instant::now(),
            );
            result
        },
        move |doc| {
            let mut app = wake_window.borrow_mut();
            let mut changed = false;
            // A watcher burst queues one `Changed` per commit; each rerank scans the whole index, so
            // the drain applies them once after the loop.
            let mut index_changed = false;
            while let Ok(message) = wake_incoming.borrow().try_recv() {
                match message {
                    Loaded::Settings(snapshot) => {
                        settings_inbox.borrow_mut().accept_startup(snapshot);
                    }
                    Loaded::Apps(apps) => app.accept_apps(apps),
                    Loaded::Session(logout) => app.accept_session(logout),
                    Loaded::Frecency(frecency) => app.accept_frecency(frecency),
                    Loaded::Docs(docs) => app.accept_docs(docs),
                    Loaded::Cached => app.accept_cached(),
                    Loaded::Files => app.accept_index(),
                    Loaded::Changed => {
                        if obscured.get() {
                            wake_pending.set(true);
                        } else {
                            index_changed = true;
                        }
                    }
                    Loaded::Preview(generation, entry, content) => {
                        app.accept_preview(generation, entry, content);
                    }
                    Loaded::Ranked(reply) => app.accept_ranked(reply),
                }
                changed = true;
            }
            if let Some(snapshot) = settings_inbox.borrow_mut().take() {
                doc.request_window_backdrop(Some(window_backdrop(&snapshot)));
                app.accept_settings(snapshot);
                changed = true;
            }
            if index_changed {
                app.accept_changes();
            }
            if let Some(due) = wake_due_at.get()
                && let Some(next) = placeholder_due(Instant::now(), due)
            {
                wake_due_at.set(Some(next));
                placeholder_deadline.set(Some(next));
                if app.query.is_empty() {
                    app.placeholder = (app.placeholder + 1) % PLACEHOLDERS.len();
                    changed = true;
                }
            }
            sync_placeholder(
                &placeholder_deadline,
                &wake_due_at,
                app.query.is_empty() && !obscured.get(),
                Instant::now(),
            );
            if changed && !obscured.get() {
                app.paint(doc)?;
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn placeholder_tick_fires_once_per_interval_from_the_deadline() {
        let start = Instant::now();
        let due = start + PLACEHOLDER_INTERVAL;
        assert_eq!(super::placeholder_due(start, due), None);
        assert_eq!(
            super::placeholder_due(due, due),
            Some(due + PLACEHOLDER_INTERVAL)
        );
    }

    #[test]
    fn palette_accent_follows_the_settings_accent_key() {
        let mut theme = SettingsSnapshot::new(1);
        assert_eq!(Palette::for_theme(&theme).accent, ACCENT_RGB);
        theme.values.insert(
            "accent".to_owned(),
            SettingValue::Text("#EF4048".to_owned()),
        );
        assert_eq!(Palette::for_theme(&theme).accent, 0x00ef_4048);
    }

    use super::*;

    #[test]
    fn marks_use_extension_or_type_word() {
        assert_eq!(
            mark_for(&Entry::new("/h/a/report.pdf".into(), false, 0, 0)),
            "PDF"
        );
        assert_eq!(
            mark_for(&Entry::new("/h/a/Makefile".into(), false, 0, 0)),
            "FILE"
        );
        assert_eq!(mark_for(&Entry::new("/h/a/src".into(), true, 0, 0)), "DIR");
        assert_eq!(
            mark_for(&Entry::new("/h/.bashrc".into(), false, 0, 0)),
            "FILE"
        );
    }

    #[test]
    fn meta_line_joins_size_and_age() {
        let file = Entry::new("/h/a.txt".into(), false, 1536, 1_000);
        assert_eq!(meta_line(&file, 1_000 + 120), "1.5 KB · 2m ago");
        let folder = Entry::new("/h/d".into(), true, 0, 0);
        assert_eq!(meta_line(&folder, 5), "Folder");
    }

    #[test]
    fn meta_line_buffer_matches_previous_output_and_is_reused() {
        let file = Entry::new("/h/a.txt".into(), false, 1536, 1_000);
        let folder = Entry::new("/h/d".into(), true, 0, 0);
        let mut buffer = String::with_capacity(32);
        let mut capacity = buffer.capacity();
        for row in 0..8 {
            let expected = if row % 2 == 0 {
                meta_line(&file, 1_000 + 120)
            } else {
                meta_line(&folder, 5)
            };
            meta_line_into(
                if row % 2 == 0 { &file } else { &folder },
                1_000 + 120,
                &mut buffer,
            );
            assert_eq!(buffer, expected);
            if row == 0 {
                capacity = buffer.capacity();
            }
            assert_eq!(buffer.capacity(), capacity);
        }
        assert_eq!(buffer, "Folder");
    }

    #[test]
    fn rgba_splits_channels() {
        assert_eq!(
            UiColor::from_rgb(0x0012_3456, 7),
            UiColor {
                r: 0x12,
                g: 0x34,
                b: 0x56,
                a: 7
            }
        );
    }
}

#[cfg(test)]
mod bench_finder;
