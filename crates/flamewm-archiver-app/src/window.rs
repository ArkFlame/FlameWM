//! The archive window: browse one archive, extract all or the selection, or create an archive from
//! paths. Each operation runs on one worker thread that reports through the library's `Reporter`
//! sink. The window only places the numbers it receives. Closing the window cancels the running
//! job and any listing still reading, and joins both before it exits. A cancelled create removes its `.partial` output, and a create whose target already exists
//! writes nothing and asks for another file name in the status line. A cancelled zip or tar
//! extraction keeps the files it had already finished; a cancelled 7z extraction rolls its moved
//! items back. The status line says which.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flamewm_api::format::human_size;
use flamewm_api::settings::SettingsSnapshot;
use flamewm_archiver::{ArchiveError, CancelToken, Entry, Format, Kind, Progress, Summary};
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::ControlClient;
use flamewm_dbus_reactor::BusKind;
use flamewm_ui_core::glass;
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    UiActionEvent, UiActionPhase, UiColor, UiControllerEvent, UiDocumentAccess, UiKeyEvent,
    UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity, decode_document,
    run_with_controller_events_role_and_two_readable_fds,
};

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-archiver.rwr"));
const WIDTH: u32 = 560;
const HEIGHT: u32 = 520;
/// Most entry slots the document has; `ui/archiver/archiver.html` declares `row-0` to `row-11`.
const ROWS: usize = 12;
/// Smallest gap between two progress replies from a job: about 30 per second at most.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(34);
/// Geometry the stylesheet fixes, in logical px. Must match `.list`, `.row`, `.footer` and `.track`
/// in `ui/archiver/archiver.css`; the layout functions below derive rows and track width from them.
const LIST_TOP_PX: f32 = 88.0;
const ROW_PX: f32 = 24.0;
const ROW_GAP_PX: f32 = 2.0;
const FOOTER_BOTTOM_PX: f32 = 8.0;
const FOOTER_HEIGHT_PX: f32 = 24.0;
/// Space kept between the last visible row and the footer.
const FOOTER_CLEARANCE_PX: f32 = 8.0;
/// Side margins of the footer, the gap between status and progress, the status minimum and the
/// percent label plus Cancel button. Estimates from the stylesheet's 13px text; the track takes
/// whatever width is left.
const FOOTER_MARGIN_PX: f32 = 28.0;
const FOOTER_GAP_PX: f32 = 10.0;
const STATUS_MIN_PX: f32 = 96.0;
const PROGRESS_TEXT_PX: f32 = 124.0;
const TRACK_MAX_PX: f32 = 260.0;
const TRACK_MIN_PX: f32 = 48.0;
/// Below this width the toolbar shows short labels and hides the page counter. The full toolbar
/// needs about 434px plus the 28px margins.
const COMPACT_TOOLBAR_BELOW_PX: f32 = 480.0;
/// Error ink for the status line: the dark value on dark glass, a deeper red on light glass.
const ERROR_DARK_RGB: u32 = 0x00ff_858d;
const ERROR_LIGHT_RGB: u32 = 0x00b3_261e;
/// How long the settings round trip may take before the window keeps its defaults.
const SETTINGS_TIMEOUT: Duration = Duration::from_millis(300);

/// Layout that depends on the window size. Rows and track width are recomputed on every
/// `Resized` event; the document is never rebuilt.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    /// Entry rows that fit between the list top and the footer, `1..=ROWS`.
    rows: usize,
    /// Progress track width in logical px.
    track_px: f32,
    /// Short toolbar labels, and no page counter.
    compact: bool,
}

/// Rows that fit in a window of `height` px: each row adds `ROW_PX + ROW_GAP_PX`, and the last one
/// must end at or above `height - FOOTER_*`. Always at least one row and at most `ROWS`.
#[must_use]
fn visible_rows(height: f32) -> usize {
    let footer_reserve = FOOTER_BOTTOM_PX + FOOTER_HEIGHT_PX + FOOTER_CLEARANCE_PX;
    let room = height - footer_reserve - LIST_TOP_PX + ROW_GAP_PX;
    let fit = (room / (ROW_PX + ROW_GAP_PX)).floor();
    if fit.is_finite() && fit >= 1.0 {
        (fit as usize).min(ROWS)
    } else {
        1
    }
}

/// Track width left once the footer's fixed parts take their share of `width`.
#[must_use]
fn track_px(width: f32) -> f32 {
    let fixed = FOOTER_MARGIN_PX + FOOTER_GAP_PX + STATUS_MIN_PX + PROGRESS_TEXT_PX;
    (width - fixed).clamp(TRACK_MIN_PX, TRACK_MAX_PX)
}

#[must_use]
fn layout_for(width: f32, height: f32) -> Layout {
    Layout {
        rows: visible_rows(height),
        track_px: track_px(width),
        compact: width < COMPACT_TOOLBAR_BELOW_PX,
    }
}

/// Live settings from the session control service; `None` when it is unavailable, so the window
/// keeps the default appearance.
fn initial_settings() -> Option<SettingsSnapshot> {
    let client = ControlClient::connect(BusKind::Session).ok()?;
    match client.call_with_timeout(&ControlRequest::GetSettings, SETTINGS_TIMEOUT) {
        Ok(ControlResponse::Settings(snapshot)) => Some(snapshot),
        _ => None,
    }
}

/// Node ids never change for a row: build them once instead of formatting three
/// short strings per row on every paint.
static ROW_IDS: OnceLock<Vec<(String, String, String)>> = OnceLock::new();

fn row_ids(row: usize) -> &'static (String, String, String) {
    ROW_IDS
        .get_or_init(|| {
            (0..ROWS)
                .map(|index| {
                    let id = format!("row-{index}");
                    (id.clone(), format!("{id}-name"), format!("{id}-meta"))
                })
                .collect()
        })
        .get(row)
        .expect("row id within ROWS")
}

/// Cached row text: keyed by exactly the fields the labels derive from. A progress
/// repaint with an unchanged listing then touches no path formatting or size formatting.
struct RowText {
    path: PathBuf,
    size: u64,
    kind: Kind,
    selected: bool,
    name: String,
    meta: String,
}

thread_local! {
    static ROW_TEXT: RefCell<Vec<Option<RowText>>> = const { RefCell::new(Vec::new()) };
}

/// Paging bookkeeping for the loaded prefix in `App::entries`: the entry count loaded
/// so far (exact once the single streaming pass reaches the end) and whether that pass
/// is still in flight. Batches stay bounded at `LISTING_BATCH`; retained entries grow
/// to the full listing as the pass delivers them. Keyed by archive path like the other
/// paint caches, so a stale batch for a replaced archive cannot claim the new counts.
struct ListingState {
    archive: PathBuf,
    total: usize,
    loading: bool,
    /// The last pass for this archive ended in `LoadFailed` with a loaded prefix
    /// retained, so a later page/End demand may resume from that prefix. Cleared
    /// whenever a fresh pass (batch, `ListingDone`, `Listed`) reports progress.
    failed: bool,
}

thread_local! {
    static LISTING_STATE: RefCell<Option<ListingState>> = const { RefCell::new(None) };
}

fn set_listing_state(archive: &Path, total: usize, loading: bool) {
    LISTING_STATE.with(|cell| {
        *cell.borrow_mut() = Some(ListingState {
            archive: archive.to_path_buf(),
            total,
            loading,
            failed: false,
        });
    });
}

fn listing_state_for(archive: Option<&Path>) -> Option<(usize, bool)> {
    LISTING_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .filter(|state| archive == Some(state.archive.as_path()))
            .map(|state| (state.total, state.loading))
    })
}

fn set_listing_failed(archive: &Path, failed: bool) {
    LISTING_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut()
            && state.archive.as_path() == archive
        {
            state.failed = failed;
        }
    });
}

fn listing_failed_for(archive: Option<&Path>) -> bool {
    LISTING_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|state| archive == Some(state.archive.as_path()) && state.failed)
    })
}

/// The header and footer strings a paint writes. Each label is keyed by exactly the state it
/// derives from, so a progress repaint with the same archive, page and typed characters reuses
/// its strings instead of formatting them again. One slot and one buffer per label keeps the
/// storage bounded; a changed key clears and refills the existing buffer rather than allocating
/// a new one. The archive path is part of the name key and progress is part of the percent key,
/// so opening another archive or starting another job invalidates the affected labels.
struct PaintText {
    name_for: Option<PathBuf>,
    name_create: bool,
    name_ready: bool,
    name: String,
    page_for: Option<(usize, usize)>,
    page: String,
    percent_for: Option<u32>,
    percent: String,
    password_for: Option<(bool, usize)>,
    password: String,
}

impl PaintText {
    const fn new() -> Self {
        Self {
            name_for: None,
            name_create: false,
            name_ready: false,
            name: String::new(),
            page_for: None,
            page: String::new(),
            percent_for: None,
            percent: String::new(),
            password_for: None,
            password: String::new(),
        }
    }

    fn name(&mut self, archive: Option<&Path>, create: bool) -> &str {
        if !self.name_ready || self.name_create != create || self.name_for.as_deref() != archive {
            self.name_for = archive.map(Path::to_path_buf);
            self.name_create = create;
            self.name_ready = true;
            self.name.clear();
            match archive.and_then(Path::file_name) {
                Some(file_name) => self.name.push_str(&file_name.to_string_lossy()),
                None => self
                    .name
                    .push_str(if create { "New archive" } else { "No archive" }),
            }
        }
        &self.name
    }

    fn page(&mut self, page: usize, pages: usize) -> &str {
        let key = (page, pages);
        if self.page_for != Some(key) {
            self.page.clear();
            let _ = write!(self.page, "Page {} / {pages}", page + 1);
            self.page_for = Some(key);
        }
        &self.page
    }

    fn percent(&mut self, percent: u32) -> &str {
        if self.percent_for != Some(percent) {
            self.percent.clear();
            let _ = write!(self.percent, "{percent}%");
            self.percent_for = Some(percent);
        }
        &self.percent
    }

    /// Stars go straight into the reused buffer; only the character count of the typed
    /// password is used, never its text.
    fn password(&mut self, wrong: bool, chars: usize) -> &str {
        let key = (wrong, chars);
        if self.password_for != Some(key) {
            self.password.clear();
            self.password.push_str("Password");
            if wrong {
                self.password.push_str(" (wrong, try again)");
            }
            self.password.push_str(": ");
            for _ in 0..chars {
                self.password.push('*');
            }
            self.password.push_str("  Enter extracts, Backspace edits");
            self.password_for = Some(key);
        }
        &self.password
    }
}

thread_local! {
    static PAINT_TEXT: RefCell<PaintText> = const { RefCell::new(PaintText::new()) };
}

/// What the window starts with.
pub enum Start {
    /// No archive yet: the window opens empty and waits for one.
    Empty,
    /// Browse `path`.
    Browse(PathBuf),
    /// Create `out` from `inputs` immediately, showing progress.
    Create { out: PathBuf, inputs: Vec<PathBuf> },
}

/// Status text when a new job is requested while another one still runs.
const BUSY_STATUS: &str = "Busy: cancel the running job first";
/// Status text for a cancelled create: the library removed its `.partial` output.
const CANCELLED_CREATE: &str = "Cancelled, partial output removed";
/// Status text for a cancelled zip or tar extraction: the library keeps the entries it finished.
const CANCELLED_EXTRACT: &str = "Cancelled, finished files were kept";
/// Status text for a cancelled 7z extraction: its staged output and moved items are rolled back.
const CANCELLED_EXTRACT_7Z: &str = "Cancelled, partial output removed";

/// The cancelled status for an extraction of `archive`: only 7z rolls its moved items back.
fn cancelled_extract_text(archive: &Path) -> &'static str {
    if matches!(Format::detect(archive), Ok(Format::SevenZ)) {
        CANCELLED_EXTRACT_7Z
    } else {
        CANCELLED_EXTRACT
    }
}

/// A unit of work: runs against the cancel token and reports progress through the sink.
type Work = Box<
    dyn FnOnce(&CancelToken, &mut dyn FnMut(Progress)) -> flamewm_archiver::Result<Summary> + Send,
>;

/// An extraction that needs a password. `typed` stays in memory only and is never shown in clear.
struct PasswordPrompt {
    typed: String,
    selection: Vec<PathBuf>,
    wrong: bool,
}

/// A create whose target already exists. `typed` is the file name being edited; `dir` and `inputs`
/// are the request as the user made it, so Enter retries that same request under the new name.
struct NamePrompt {
    typed: String,
    dir: PathBuf,
    inputs: Vec<PathBuf>,
}

/// Messages from the worker thread to the window.
enum Reply {
    /// Result of the listing started by `App::open`.
    Listed {
        generation: u64,
        archive: PathBuf,
        result: Result<Vec<Entry>, String>,
    },
    /// One batch of the single streaming pass started by `App::open`: `offset` entries
    /// were already loaded when it was sent (0 for the first batch, which replaces the
    /// listing) and `total` is the count loaded so far, a lower bound that grows until
    /// `ListingDone` reports the archive's exact entry count.
    ListedBatch {
        generation: u64,
        archive: PathBuf,
        offset: usize,
        entries: Vec<Entry>,
        total: usize,
    },
    /// End-of-archive sentinel for the streaming pass: `total` is the exact entry
    /// count, known only now that the single pass has walked the whole archive.
    ListingDone {
        generation: u64,
        archive: PathBuf,
        total: usize,
    },
    /// A load-more batch failed; the loaded prefix stays usable.
    LoadFailed {
        generation: u64,
        archive: PathBuf,
        error: String,
    },
    /// The session's settings, once the control service answers.
    Settings(SettingsSnapshot),
    Progress(Progress),
    Done {
        what: String,
        /// Status text when the user cancelled this job.
        cancelled: &'static str,
        result: flamewm_archiver::Result<Summary>,
        stopped: bool,
    },
}

impl Reply {
    /// The listing pass that sent this reply, for the four listing variants; `None` otherwise.
    fn listing_generation(&self) -> Option<u64> {
        match self {
            Reply::Listed { generation, .. }
            | Reply::ListedBatch { generation, .. }
            | Reply::ListingDone { generation, .. }
            | Reply::LoadFailed { generation, .. } => Some(*generation),
            Reply::Settings(_) | Reply::Progress(_) | Reply::Done { .. } => None,
        }
    }
}

/// Spaces wake bytes at least `interval` apart, as job progress is spaced. The first call is due.
struct WakeThrottle {
    interval: Duration,
    last: Option<Instant>,
}

impl WakeThrottle {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: None,
        }
    }

    /// Whether a wake may be written at `now`; records the wake when it may.
    fn due(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|at| now.duration_since(at) < self.interval)
        {
            return false;
        }
        self.last = Some(now);
        true
    }

    /// Time from `now` until the next wake may be written; zero when one is due.
    fn remaining(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |at| {
            self.interval.saturating_sub(now.duration_since(at))
        })
    }
}

/// Worker side of one listing pass. Each batch goes over the channel at once, so none is lost or
/// reordered; only the wake byte is coalesced. The closing reply always wakes the window, so the
/// last batch is applied even when its own wake was held back.
struct ListingSink {
    tx: Sender<Reply>,
    wake: UnixStream,
    throttle: WakeThrottle,
    generation: u64,
    archive: PathBuf,
    /// Set while a trailing wake is sleeping, so at most one helper thread is in flight.
    trailing: Arc<AtomicBool>,
}

impl ListingSink {
    /// Queues one batch. Returns false once the window has gone, which stops the walk.
    fn batch(&mut self, offset: usize, entries: Vec<Entry>) -> bool {
        let total = offset + entries.len();
        let sent = self
            .tx
            .send(Reply::ListedBatch {
                generation: self.generation,
                archive: self.archive.clone(),
                offset,
                entries,
                total,
            })
            .is_ok();
        if sent {
            let now = Instant::now();
            if self.throttle.due(now) {
                let _ = self.wake.write(&[1]);
            } else {
                self.arm_trailing_wake(now);
            }
        }
        sent
    }

    /// A held-back wake must not wait for the walk's next batch, which a stalled walk may never send.
    /// A helper thread writes it once the interval has passed. The batch is already queued, so that
    /// write drains it. The flag clears before the write: a batch sent after it arms again or wakes.
    /// The helper's write does not reset the throttle, so a batch arriving right after it may wake
    /// once more, a harmless extra drain. Failures only lose the trailing wake, never a batch.
    fn arm_trailing_wake(&mut self, now: Instant) {
        if self.trailing.swap(true, Ordering::AcqRel) {
            return;
        }
        let wait = self.throttle.remaining(now);
        let flag = Arc::clone(&self.trailing);
        let Ok(mut wake) = self.wake.try_clone() else {
            self.trailing.store(false, Ordering::Release);
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("flamewm-archiver-wake".into())
            .spawn(move || {
                std::thread::sleep(wait);
                flag.store(false, Ordering::Release);
                let _ = wake.write(&[1]);
            });
        if spawned.is_err() {
            self.trailing.store(false, Ordering::Release);
        }
    }

    /// Queues the closing reply and always wakes the window for it.
    fn finish(&mut self, reply: Reply) {
        if self.tx.send(reply).is_ok() {
            let _ = self.wake.write(&[1]);
        }
    }
}

/// The listing pass whose replies the window applies: its cancel flag and its worker thread.
struct ListingJob {
    cancel: CancelToken,
    worker: JoinHandle<()>,
}

struct Running {
    cancel: CancelToken,
    worker: JoinHandle<()>,
}

struct App {
    create: bool,
    archive: Option<PathBuf>,
    entries: Vec<Entry>,
    selected: BTreeSet<usize>,
    page: usize,
    status: String,
    /// The status line is an error: the document shows it in the error ink.
    status_error: bool,
    progress: Option<Progress>,
    job: Option<Running>,
    /// Selection of the last extraction, so a password retry repeats the same request.
    last_selection: Vec<PathBuf>,
    password: Option<PasswordPrompt>,
    /// The create job's output and inputs, kept while it runs so a taken name can reopen the request.
    create_request: Option<(PathBuf, Vec<PathBuf>)>,
    /// Open while a create waits for another file name after its target already existed.
    name_prompt: Option<NamePrompt>,
    layout: Layout,
    settings: SettingsSnapshot,
    /// Set when `settings` changes; the next paint projects the appearance tokens once.
    theme_dirty: bool,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    wake: UnixStream,
    /// Held by the running job so at most one wake byte is outstanding.
    wake_pending: Arc<AtomicBool>,
    /// The listing pass in flight, if any. Opening another archive or resuming a listing cancels it.
    listing: Option<ListingJob>,
    /// Generation of the current listing pass; replies from any other generation are stale.
    listing_gen: u64,
    /// Superseded listing passes being joined off the UI thread; `shutdown` joins the rest.
    reapers: Vec<JoinHandle<()>>,
}

/// Opens the window and runs until it is closed or Escape is pressed.
pub fn run(start: Start) -> Result<(), String> {
    let mut document = decode_document(UI)?.with_keyboard_focus();
    let (mut reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    writer
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let (tx, rx) = mpsc::channel();
    let mut app = App {
        create: false,
        archive: None,
        entries: Vec::new(),
        selected: BTreeSet::new(),
        page: 0,
        status: String::from("Ready"),
        status_error: false,
        progress: None,
        job: None,
        last_selection: Vec::new(),
        password: None,
        create_request: None,
        name_prompt: None,
        layout: layout_for(WIDTH as f32, HEIGHT as f32),
        settings: SettingsSnapshot::new(0),
        theme_dirty: true,
        tx,
        rx,
        wake: writer,
        wake_pending: Arc::new(AtomicBool::new(false)),
        listing: None,
        listing_gen: 0,
        reapers: Vec::new(),
    };
    // The settings round trip runs off the UI thread; its reply wakes the window like a job does.
    let settings_tx = app.tx.clone();
    let mut settings_wake = app.wake.try_clone().map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("flamewm-archiver-settings".into())
        .spawn(move || {
            if let Some(snapshot) = initial_settings()
                && settings_tx.send(Reply::Settings(snapshot)).is_ok()
            {
                let _ = settings_wake.write(&[1]);
            }
        })
        .map_err(|error| error.to_string())?;
    match start {
        Start::Empty => app.set_status("Ready", false),
        Start::Browse(path) => app.open(&path)?,
        Start::Create { out, inputs } => app.start_create(out, inputs)?,
    }
    app.paint(&mut document)?;
    let window = Rc::new(RefCell::new(app));
    let event_window = Rc::clone(&window);
    let wake_window = Rc::clone(&window);
    let fd = reader.as_raw_fd();
    let result = run_with_controller_events_role_and_two_readable_fds(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x: 75,
            y: 55,
            title: "FlameWM Archiver".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-archiver".into(),
                class: "flamewm-archiver".into(),
            }),
        },
        UiWindowRole::Normal,
        fd,
        move || {
            let mut buffer = [0_u8; 128];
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
        },
        None,
        move |event, doc| {
            let mut app = event_window.borrow_mut();
            match event {
                UiControllerEvent::Action(action) => app.action(action, doc),
                UiControllerEvent::Key(key) => app.key(key, doc),
                UiControllerEvent::Resized { width, height } => {
                    app.resize(*width, *height);
                    app.paint(doc)
                }
                UiControllerEvent::Drag(_)
                | UiControllerEvent::Visibility { .. }
                | UiControllerEvent::FocusLost
                | UiControllerEvent::FocusGained => Ok(()),
            }
        },
        move |doc| wake_window.borrow_mut().drain(doc),
    );
    // The window is gone: stop any running job so its partial output is removed before exit.
    window.borrow_mut().shutdown();
    result
}

impl App {
    /// Lists `path` on a worker thread: the window paints its first frame at once and the entries
    /// arrive as a `Reply::Listed`, so a large archive never holds up the window.
    fn open(&mut self, path: &Path) -> Result<(), String> {
        self.archive = Some(path.to_path_buf());
        set_listing_failed(path, false);
        // Rows of the previous archive must not stand in for this one before its first batch lands.
        self.entries.clear();
        self.selected.clear();
        self.page = 0;
        self.set_status("Reading archive", false);
        self.spawn_listing(path.to_path_buf(), 0, true)
    }

    /// Starts one streaming pass over `archive` on a worker thread. The pass walks past the `skip`
    /// entries already loaded (0 for a fresh listing) and sends batches at their absolute offsets,
    /// then one closing reply. `cap` is the flag `stream_entry_batches_from` takes. A pass still
    /// running is superseded: it is cancelled, and its replies are dropped by generation.
    fn spawn_listing(&mut self, archive: PathBuf, skip: usize, cap: bool) -> Result<(), String> {
        let wake = self.wake.try_clone().map_err(|error| error.to_string())?;
        let generation = self.listing_gen + 1;
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let state_archive = archive.clone();
        let mut sink = ListingSink {
            tx: self.tx.clone(),
            wake,
            throttle: WakeThrottle::new(PROGRESS_INTERVAL),
            generation,
            archive: archive.clone(),
            trailing: Arc::new(AtomicBool::new(false)),
        };
        let worker = std::thread::Builder::new()
            .name("flamewm-archiver-list".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                // Batches of LISTING_BATCH go out as the walk reaches them, and the closing reply
                // carries the exact total. A compressed tar is decoded through once, not once per
                // batch. A cancelled pass has no one left to tell, so it sends nothing more.
                let mut sent_any = false;
                let result = crate::stream_entry_batches_from(
                    &archive,
                    &worker_cancel,
                    skip,
                    crate::LISTING_BATCH,
                    cap,
                    |offset, entries| {
                        sent_any = true;
                        sink.batch(offset, entries)
                    },
                );
                if worker_cancel.is_cancelled() {
                    return;
                }
                let reply = match result {
                    Ok(total) => Reply::ListingDone {
                        generation,
                        archive,
                        total,
                    },
                    // A resume always has a loaded prefix, so its failure is a load-more failure.
                    Err(error) if skip == 0 && !sent_any => Reply::Listed {
                        generation,
                        archive,
                        result: Err(error.to_string()),
                    },
                    Err(error) => Reply::LoadFailed {
                        generation,
                        archive,
                        error: error.to_string(),
                    },
                };
                sink.finish(reply);
            })
            .map_err(|error| error.to_string())?;
        if let Some(previous) = self.listing.replace(ListingJob { cancel, worker }) {
            // The superseded walk stops at its next read or 7z poll, but that can still take a
            // moment on a large archive, so the join runs on a reaper thread rather than the UI
            // thread. The reaper still reaps that pass's `7z l` child; `shutdown` joins it.
            previous.cancel.cancel();
            self.reapers.retain(|reaper| !reaper.is_finished());
            let reaper = std::thread::Builder::new()
                .name("flamewm-archiver-reap".into())
                .spawn(move || {
                    let _ = previous.worker.join();
                });
            // If spawning fails the walk is already cancelled and is simply detached.
            if let Ok(handle) = reaper {
                self.reapers.push(handle);
            }
        }
        self.listing_gen = generation;
        set_listing_state(&state_archive, skip, true);
        Ok(())
    }

    fn start_create(&mut self, out: PathBuf, inputs: Vec<PathBuf>) -> Result<(), String> {
        self.set_status(format!("Creating {}", out.display()), false);
        let what = format!("Created {}", out.display());
        let idle = self.job.is_none();
        let request = (out.clone(), inputs.clone());
        self.start_job(
            what,
            CANCELLED_CREATE,
            Box::new(move |cancel, sink| flamewm_archiver::create(&out, &inputs, cancel, sink)),
        )?;
        // Only a create that actually started switches the window to create mode. A request
        // refused because another job runs must leave the archive view as it was.
        if idle && self.job.is_some() {
            self.create = true;
            self.create_request = Some(request);
        }
        Ok(())
    }

    /// Reopens a create whose target name is taken. The file name becomes editable in the status
    /// line; the directory and inputs stay as the user asked. Nothing was written, so Escape stops.
    fn open_name_prompt(&mut self, out: PathBuf, inputs: Vec<PathBuf>) {
        let Some(name) = out.file_name().and_then(|name| name.to_str()) else {
            self.set_status(
                format!("Not created: {} already exists", out.display()),
                true,
            );
            return;
        };
        let dir = match out.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        self.name_prompt = Some(NamePrompt {
            typed: name.to_owned(),
            dir,
            inputs,
        });
        self.refresh_name_prompt();
    }

    /// Writes the name prompt into the status line, in error ink, with the keys that act on it.
    fn refresh_name_prompt(&mut self) {
        let Some(prompt) = &self.name_prompt else {
            return;
        };
        let line = format!(
            "Name taken, type another: {}  Enter creates, Escape cancels",
            prompt.typed
        );
        self.set_status(line, true);
    }

    /// Edits the name prompt from one key. Returns the output path parts to retry with when Enter
    /// submits a plain file name; every other key only edits the line.
    fn name_prompt_key(
        &mut self,
        key: &str,
        text: Option<&str>,
        ctrl: bool,
    ) -> Option<(PathBuf, Vec<PathBuf>, String)> {
        let prompt = self.name_prompt.as_mut()?;
        if !edit_typed(&mut prompt.typed, key, text, ctrl) {
            self.refresh_name_prompt();
            return None;
        }
        let plain = is_plain_file_name(&prompt.typed);
        if !plain {
            self.set_status("Use a plain file name: no /, and not . or ..", true);
            return None;
        }
        let prompt = self.name_prompt.take()?;
        Some((prompt.dir, prompt.inputs, prompt.typed))
    }

    /// Starts `work` on a worker thread. Refused while another job runs.
    fn start_job(
        &mut self,
        what: String,
        cancelled: &'static str,
        work: Work,
    ) -> Result<(), String> {
        if self.job.is_some() {
            self.set_status(BUSY_STATUS, false);
            return Ok(());
        }
        let wake = self.wake.try_clone().map_err(|error| error.to_string())?;
        let tx = self.tx.clone();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        // One wake byte may be in flight at a time. Without the flag a fast job fills the socket
        // buffer, the write fails silently, and the final reply is never drained.
        let pending = Arc::new(AtomicBool::new(false));
        self.wake_pending = Arc::clone(&pending);
        let worker = std::thread::Builder::new()
            .name("flamewm-archiver-job".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                let mut signal = {
                    let mut wake = wake;
                    let pending = Arc::clone(&pending);
                    move || {
                        if !pending.swap(true, Ordering::Relaxed) {
                            let _ = wake.write(&[1]);
                        }
                    }
                };
                let result = {
                    // Progress is forwarded at most once per PROGRESS_INTERVAL, so a chunked job cannot wake
                    // and repaint the window per chunk. A snapshot inside the window is held, not dropped:
                    // the next one past the interval replaces it, and the flush below sends the newest held
                    // snapshot before the Done reply, so the final step always reaches the window.
                    let mut last_sent: Option<Instant> = None;
                    let mut held: Option<Progress> = None;
                    let mut sink = |progress: Progress| {
                        let now = Instant::now();
                        if last_sent.is_some_and(|at| now.duration_since(at) < PROGRESS_INTERVAL) {
                            held = Some(progress);
                            return;
                        }
                        held = None;
                        last_sent = Some(now);
                        if tx.send(Reply::Progress(progress)).is_ok() {
                            signal();
                        }
                    };
                    let result = work(&worker_cancel, &mut sink);
                    if let Some(progress) = held
                        && tx.send(Reply::Progress(progress)).is_ok()
                    {
                        signal();
                    }
                    result
                };
                let stopped = worker_cancel.is_cancelled();
                if tx
                    .send(Reply::Done {
                        what,
                        cancelled,
                        result,
                        stopped,
                    })
                    .is_ok()
                {
                    signal();
                }
            })
            .map_err(|error| error.to_string())?;
        self.job = Some(Running { cancel, worker });
        self.progress = None;
        self.set_status("Working", false);
        Ok(())
    }

    fn extract(&mut self, selection: Vec<PathBuf>) -> Result<(), String> {
        self.start_extract(selection, None)
    }

    /// Extracts with an optional password. A missing or wrong password comes back as a reply
    /// that reopens the prompt, so nothing is written before the password is accepted.
    fn start_extract(
        &mut self,
        selection: Vec<PathBuf>,
        password: Option<String>,
    ) -> Result<(), String> {
        let Some(archive) = self.archive.clone() else {
            return Ok(());
        };
        // A refused request must not replace the selection a password retry would reuse.
        if self.job.is_some() {
            self.set_status(BUSY_STATUS, false);
            return Ok(());
        }
        let dest = free_destination(&archive);
        self.set_status(format!("Extracting to {}", dest.display()), false);
        let what = format!("Extracted to {}", dest.display());
        let cancelled = cancelled_extract_text(&archive);
        self.last_selection.clone_from(&selection);
        self.start_job(
            what,
            cancelled,
            Box::new(move |cancel, sink| match password {
                Some(password) => flamewm_archiver::extract_with_password(
                    &archive,
                    &dest,
                    &selection,
                    Some(&password),
                    cancel,
                    sink,
                ),
                None => flamewm_archiver::extract(&archive, &dest, &selection, cancel, sink),
            }),
        )
    }

    /// Handles a key while the password prompt is open. Returns the request to retry when Enter
    /// submits a non-empty password. Plain text is typed, Backspace edits, and other keys are ignored.
    fn prompt_key(
        &mut self,
        key: &str,
        text: Option<&str>,
        ctrl: bool,
    ) -> Option<(Vec<PathBuf>, String)> {
        let prompt = self.password.as_mut()?;
        if !edit_typed(&mut prompt.typed, key, text, ctrl) {
            return None;
        }
        let prompt = self.password.take()?;
        Some((prompt.selection, prompt.typed))
    }

    fn action(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.phase != UiActionPhase::Press {
            return Ok(());
        }
        match event.action.as_str() {
            "ar.prev" => self.turn(false),
            "ar.next" => self.turn(true),
            "ar.all" => self.extract(Vec::new())?,
            "ar.selected" => {
                if self.selected.is_empty() {
                    self.set_status("Select entries first", false);
                } else {
                    let paths = self
                        .selected
                        .iter()
                        .filter_map(|&index| self.entries.get(index))
                        .map(|entry| entry.path.clone())
                        .collect();
                    self.extract(paths)?;
                }
            }
            "ar.cancel" => self.cancel(),
            other => {
                if let Some(row) = other
                    .strip_prefix("ar.row")
                    .and_then(|number| number.parse::<usize>().ok())
                {
                    self.toggle(row);
                }
            }
        }
        self.paint(doc)
    }

    fn key(&mut self, key: &UiKeyEvent, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if key.phase != UiKeyPhase::Press {
            return Ok(());
        }
        match key.key.as_str() {
            // Escape closes the password prompt first, so a mistyped extract never quits the app.
            "escape" | "esc" if self.password.is_some() => {
                self.password = None;
                self.set_status("Password cancelled", false);
            }
            // Escape stops the name prompt the same way; the create never wrote anything.
            "escape" | "esc" if self.name_prompt.is_some() => {
                self.name_prompt = None;
                self.set_status("Create cancelled, nothing was written", false);
            }
            "escape" | "esc" => {
                self.shutdown();
                std::process::exit(0);
            }
            _ if self.password.is_some() => {
                let ctrl = key.modifiers.iter().any(|m| m == "ctrl");
                if let Some((selection, password)) =
                    self.prompt_key(key.key.as_str(), key.text.as_deref(), ctrl)
                {
                    self.start_extract(selection, Some(password))?;
                }
            }
            _ if self.name_prompt.is_some() => {
                let ctrl = key.modifiers.iter().any(|m| m == "ctrl");
                if let Some((dir, inputs, name)) =
                    self.name_prompt_key(key.key.as_str(), key.text.as_deref(), ctrl)
                {
                    self.start_create(dir.join(name), inputs)?;
                }
            }
            "up" | "pageup" => self.turn(false),
            "down" | "pagedown" => self.turn(true),
            "home" => self.page = 0,
            "end" => {
                self.page = self.pages().saturating_sub(1);
                // The streaming pass is already walking toward the total on its own.
                self.ensure_loaded(self.known_total());
            }
            _ => {}
        }
        self.paint(doc)
    }

    fn toggle(&mut self, row: usize) {
        if row >= self.layout.rows {
            return;
        }
        let index = self.page * self.layout.rows + row;
        if index < self.entries.len() && !self.selected.insert(index) {
            self.selected.remove(&index);
        }
    }

    fn turn(&mut self, forward: bool) {
        let pages = self.pages();
        if forward && self.page + 1 < pages {
            self.page += 1;
        } else if !forward && self.page > 0 {
            self.page -= 1;
        }
        // The new page may sit past the loaded prefix; the stream will reach it.
        let need = (self.page + 1) * self.layout.rows;
        self.ensure_loaded(need);
    }

    /// Entry count loaded so far (exact once the streaming pass sends its
    /// `ListingDone`), falling back to the loaded prefix while none has arrived
    /// (or a fixture replaced `entries` directly).
    fn known_total(&self) -> usize {
        listing_state_for(self.archive.as_deref()).map_or(self.entries.len(), |(total, _)| total)
    }

    fn pages(&self) -> usize {
        self.known_total().div_ceil(self.layout.rows).max(1)
    }

    /// Demand hook for the loaded prefix, called on page turns, End and resize.
    /// While the single streaming pass from `App::open` is running (or a resume
    /// already is) this is a no-op. After a mid-stream `LoadFailed` left a loaded
    /// prefix (`offset > 0`) retained, a demand that reaches the end of that
    /// prefix — paging onto its last page or pressing End, whose need is the
    /// known total — resumes the listing from `entries.len()` on a worker that
    /// walks the archive once, skipping the loaded prefix (`crate::stream_entry_batches_from`),
    /// sending `ListedBatch` replies at their absolute offsets (the usual stale-offset drop
    /// applies them) and the `ListingDone` sentinel at the end. A failed resume re-arms `failed`, so
    /// the next demand retries; nothing retries on its own, so a repeatedly
    /// failing archive never spins the worker.
    fn ensure_loaded(&mut self, need: usize) {
        let Some(archive) = self.archive.clone() else {
            return;
        };
        let loaded = self.entries.len();
        if loaded == 0 || need < loaded {
            return;
        }
        let Some((_, loading)) = listing_state_for(Some(&archive)) else {
            return;
        };
        if loading || !listing_failed_for(Some(&archive)) {
            return;
        }
        // One walk from the loaded prefix, as `spawn_listing` runs it: the batches carry absolute
        // offsets, so they apply like the first pass's, and a walk per batch would be quadratic.
        if let Err(error) = self.spawn_listing(archive.clone(), loaded, false) {
            set_listing_state(&archive, loaded, false);
            set_listing_failed(&archive, true);
            self.set_status(format!("Cannot load more: {error}"), true);
        }
    }

    /// Applies a window size. A shorter list can leave the page past the last one, so it is clamped.
    fn resize(&mut self, width: u32, height: u32) {
        self.layout = layout_for(width as f32, height as f32);
        self.page = self.page.min(self.pages() - 1);
        let need = (self.page + 1) * self.layout.rows;
        self.ensure_loaded(need);
    }

    /// Sets the status line and whether it is an error. Every status write goes through here so the
    /// error flag never outlives the message it describes.
    fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = text.into();
        self.status_error = error;
    }

    fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.cancel();
            self.set_status("Cancelling", false);
        }
    }

    /// Folds one worker reply into the state. Painting is the caller's job, so a wake that
    /// drains thousands of progress messages still paints once.
    fn reply(&mut self, reply: Reply) {
        // A pass superseded by a newer one (another archive, or a resume) may still send replies:
        // they describe a listing the window no longer shows, so they are dropped whole.
        if reply
            .listing_generation()
            .is_some_and(|generation| generation != self.listing_gen)
        {
            return;
        }
        match reply {
            Reply::Listed {
                archive, result, ..
            } => {
                // A listing for an archive that is no longer the window's target is stale.
                if self.archive.as_deref() != Some(archive.as_path()) {
                    return;
                }
                match result {
                    Ok(entries) => {
                        let text = if entries.is_empty() {
                            String::from("Empty archive")
                        } else {
                            format!("{} entries", entries.len())
                        };
                        self.set_status(text, false);
                        set_listing_state(&archive, entries.len(), false);
                        self.entries = entries;
                        self.selected.clear();
                        self.page = 0;
                    }
                    Err(error) => self.set_status(format!("Cannot open: {error}"), true),
                }
            }
            Reply::ListedBatch {
                archive,
                offset,
                entries: batch,
                total,
                ..
            } => {
                if self.archive.as_deref() != Some(archive.as_path()) {
                    return;
                }
                // Still streaming: `total` is only the count loaded so far and the
                // ListingDone sentinel clears `loading` with the exact count.
                set_listing_state(&archive, total, true);
                if offset == 0 {
                    self.entries = batch;
                    self.selected.clear();
                    self.page = 0;
                } else if offset == self.entries.len() {
                    self.entries.extend(batch);
                }
                // A batch whose offset no longer matches the prefix is stale; dropping
                // it keeps indices aligned with the streamed prefix.
            }
            Reply::ListingDone { archive, total, .. } => {
                if self.archive.as_deref() != Some(archive.as_path()) {
                    return;
                }
                set_listing_state(&archive, total, false);
                if total == 0 {
                    // No batch ever arrived to replace the previous listing.
                    self.entries.clear();
                    self.selected.clear();
                    self.page = 0;
                    self.set_status("Empty archive", false);
                } else {
                    self.set_status(format!("{total} entries"), false);
                }
            }
            Reply::LoadFailed { archive, error, .. } => {
                if self.archive.as_deref() != Some(archive.as_path()) {
                    return;
                }
                let total = self.known_total();
                set_listing_state(&archive, total, false);
                if !self.entries.is_empty() {
                    // The loaded prefix stays usable; the next page/End demand
                    // resumes from it via `ensure_loaded`.
                    set_listing_failed(&archive, true);
                }
                self.set_status(format!("Cannot load more: {error}"), true);
            }
            Reply::Settings(snapshot) => {
                self.settings = snapshot;
                self.theme_dirty = true;
            }
            Reply::Progress(progress) => self.progress = Some(progress),
            Reply::Done {
                what,
                cancelled,
                result,
                stopped,
            } => {
                self.join_job();
                self.progress = None;
                // A create whose target already exists wrote nothing: ask for another name instead.
                // AlreadyExists also comes from a collision on an internal partial path, so only a
                // target that is really there (a dangling link counts) reopens the prompt.
                if let Some((out, inputs)) = self.create_request.take()
                    && let Err(ArchiveError::Io(error)) = &result
                    && error.kind() == std::io::ErrorKind::AlreadyExists
                    && out.symlink_metadata().is_ok()
                {
                    self.open_name_prompt(out, inputs);
                    return;
                }
                if let Err(ArchiveError::PasswordRequired | ArchiveError::WrongPassword) = &result {
                    let wrong = matches!(result, Err(ArchiveError::WrongPassword));
                    self.password = Some(PasswordPrompt {
                        typed: String::new(),
                        selection: self.last_selection.clone(),
                        wrong,
                    });
                    return;
                }
                // A cancel is a stop the user asked for, not an error.
                let failed = result.is_err() && !stopped;
                let text = match result {
                    Ok(summary) => format!(
                        "{what}: {} files, {} folders, {} skipped",
                        summary.files, summary.dirs, summary.skipped
                    ),
                    Err(_) if stopped => String::from(cancelled),
                    Err(error) => format!("Failed: {error}"),
                };
                self.set_status(text, failed);
            }
        }
    }

    /// Applies every queued reply, then paints once. `on_wake` runs on each wake byte, so a job
    /// that reports per chunk would otherwise repaint for every chunk it produced and never
    /// present a frame until it finished.
    fn drain(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // Re-arm the worker's wake: the byte that started this drain has been consumed.
        self.wake_pending.store(false, Ordering::Relaxed);
        let mut changed = false;
        while let Ok(reply) = self.rx.try_recv() {
            // A progress snapshot equal to the one on screen changes nothing to paint; skipping it
            // keeps a wake that only repeats the bar from re-sending every text and size node.
            if let Reply::Progress(progress) = &reply
                && self.progress == Some(*progress)
            {
                continue;
            }
            self.reply(reply);
            changed = true;
        }
        if changed {
            self.paint(doc)?;
        }
        Ok(())
    }

    fn join_job(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }

    /// Cancels the running job and waits for it, so its partial output is removed.
    fn shutdown(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.cancel();
            let _ = job.worker.join();
        }
        // A listing still walking stops at its next entry, read or 7z poll. Joining it reaps its
        // `7z l` child before the process exits.
        if let Some(listing) = self.listing.take() {
            listing.cancel.cancel();
            let _ = listing.worker.join();
        }
        for reaper in self.reapers.drain(..) {
            let _ = reaper.join();
        }
    }

    /// Projects the surface, the text and overlay tokens for the session's appearance, and the error
    /// ink. Runs once per settings change: the tokens do not move between paints.
    fn paint_theme(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = surface_fill(&self.settings);
        doc.background("archiver", UiColor::from_rgb(surface.rgb, surface.alpha))?;
        flamewm_ui_x11::project_appearance_tokens(doc, &self.settings)?;
        let light = glass::appearance_is_light(&self.settings);
        let error = if light {
            ERROR_LIGHT_RGB
        } else {
            ERROR_DARK_RGB
        };
        doc.color_variable("--error", UiColor::from_rgb(error, 255))
    }

    fn paint(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        if std::mem::take(&mut self.theme_dirty) {
            self.paint_theme(doc)?;
        }
        let layout = self.layout;
        let (fraction, percent) = progress_fraction(self.progress);
        let pages = self.pages();
        PAINT_TEXT.with(|cell| -> Result<(), String> {
            let mut text = cell.borrow_mut();
            doc.text_ref(
                "archive-name",
                text.name(self.archive.as_deref(), self.create),
            )?;
            doc.text_ref("page", text.page(self.page, pages))?;
            Ok(())
        })?;
        for row in 0..ROWS {
            let index = self.page * layout.rows + row;
            // Slots past the rows that fit stay hidden even when the page has entries for them.
            let entry = if row < layout.rows {
                self.entries.get(index)
            } else {
                None
            };
            let (row_id, name_id, meta_id) = row_ids(row);
            doc.visible(row_id.as_str(), entry.is_some())?;
            if let Some(entry) = entry {
                let selected = self.selected.contains(&index);
                ROW_TEXT.with(|cell| -> Result<(), String> {
                    let mut cache = cell.borrow_mut();
                    if cache.len() <= row {
                        cache.resize_with(row + 1, || None);
                    }
                    let stale = cache[row].as_ref().is_none_or(|cached| {
                        cached.path != entry.path
                            || cached.size != entry.size
                            || cached.kind != entry.kind
                            || cached.selected != selected
                    });
                    if stale {
                        let (name, meta) = row_text(entry, selected);
                        cache[row] = Some(RowText {
                            path: entry.path.clone(),
                            size: entry.size,
                            kind: entry.kind,
                            selected,
                            name,
                            meta,
                        });
                    }
                    let cached = cache[row].as_ref().expect("row text filled above");
                    doc.text_ref(name_id.as_str(), &cached.name)?;
                    doc.text_ref(meta_id.as_str(), &cached.meta)?;
                    Ok(())
                })?;
            }
        }
        let idle_empty = self.archive.is_none() && !self.create && self.job.is_none();
        doc.visible("empty", idle_empty)?;
        doc.visible("list", !self.create && !idle_empty)?;
        doc.visible("toolbar", !self.create && !idle_empty)?;
        doc.visible("page", !layout.compact)?;
        let (prev, next, selected, all) = if layout.compact {
            ("<", ">", "Selected", "All")
        } else {
            ("Prev", "Next", "Extract selected", "Extract all")
        };
        doc.text_ref("btn-prev", prev)?;
        doc.text_ref("btn-next", next)?;
        doc.text_ref("btn-selected", selected)?;
        doc.text_ref("btn-all", all)?;
        doc.visible("progress", self.job.is_some())?;
        doc.size("progress-track", layout.track_px, 6.0)?;
        doc.size("progress-fill", layout.track_px * fraction, 6.0)?;
        // A wrong password is an error; the prompt itself is not.
        let error = match &self.password {
            Some(prompt) => prompt.wrong,
            None => self.status_error,
        };
        doc.visible("status", !error)?;
        doc.visible("status-error", error)?;
        PAINT_TEXT.with(|cell| -> Result<(), String> {
            let mut text = cell.borrow_mut();
            doc.text_ref("progress-text", text.percent(percent))?;
            let line: &str = match &self.password {
                Some(prompt) => text.password(prompt.wrong, prompt.typed.chars().count()),
                None => self.status.as_str(),
            };
            doc.text_ref("status", line)?;
            doc.text_ref("status-error", line)
        })
    }
}

/// Edits a typed line from one key: Backspace deletes, plain text is appended, and other keys and
/// control chords are ignored. Returns true when Enter submits a non-empty line.
fn edit_typed(typed: &mut String, key: &str, text: Option<&str>, ctrl: bool) -> bool {
    match key {
        "return" | "enter" | "kp_enter" => return !typed.is_empty(),
        "backspace" => {
            typed.pop();
        }
        _ => {
            if let Some(text) =
                text.filter(|t| !t.is_empty() && !ctrl && !t.chars().any(char::is_control))
            {
                typed.push_str(text);
            }
        }
    }
    false
}

/// True for one file name: non-empty, no separator, and not `.` or `..`, so joining it onto the
/// directory cannot reach anywhere else.
fn is_plain_file_name(name: &str) -> bool {
    Path::new(name).file_name().is_some_and(|file| file == name)
}

/// Fraction in `0..=1` and whole percent of the running job. Bytes drive the bar when known,
/// otherwise entries.
fn progress_fraction(progress: Option<Progress>) -> (f32, u32) {
    let Some(progress) = progress else {
        return (0.0, 0);
    };
    let (done, total) = if progress.bytes_total > 0 {
        (progress.bytes_done, progress.bytes_total)
    } else {
        (progress.entries_done as u64, progress.entries_total as u64)
    };
    if total == 0 {
        return (0.0, 0);
    }
    let fraction = (done as f64 / total as f64).clamp(0.0, 1.0);
    (fraction as f32, (fraction * 100.0).round() as u32)
}

fn entry_meta(entry: &Entry) -> String {
    match entry.kind {
        Kind::File => human_size(entry.size),
        Kind::Dir => String::from("folder"),
        Kind::Symlink => String::from("link"),
        Kind::Other => String::from("other"),
    }
}

/// The two strings a row shows, derived only from fields captured in [`RowText`].
fn row_text(entry: &Entry, selected: bool) -> (String, String) {
    let mark = if selected { "x" } else { " " };
    (
        format!("[{mark}] {}", entry.path.display()),
        entry_meta(entry),
    )
}

/// `dir/name.tar.gz` extracts to `dir/name`, or `dir/name-2` and so on when that exists.
/// The suffix list comes from the archive core so a new format never lands here twice.
fn free_destination(archive: &Path) -> PathBuf {
    let name = archive.file_name().map_or_else(
        || String::from("archive"),
        |name| name.to_string_lossy().into_owned(),
    );
    let stem = Format::strip_suffix(&name)
        .filter(|stem| !stem.is_empty())
        .unwrap_or(name.as_str());
    let parent = archive.parent().unwrap_or(Path::new("."));
    let mut candidate = parent.join(stem);
    let mut number = 2;
    while name_taken(&candidate) {
        candidate = parent.join(format!("{stem}-{number}"));
        number += 1;
    }
    candidate
}

/// True unless the path is known to be absent. `exists()` maps every stat error (permission
/// denied, a dangling symlink) to "absent", which would hand extraction a name that is in use and
/// let it write over files there. Only a clean `NotFound` leaves the name free.
fn name_taken(path: &Path) -> bool {
    !matches!(
        fs::symlink_metadata(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_ids_are_built_once_and_stay_stable() {
        for row in 0..ROWS {
            let ids = row_ids(row);
            assert_eq!(ids.0, format!("row-{row}"));
            assert_eq!(ids.1, format!("row-{row}-name"));
            assert_eq!(ids.2, format!("row-{row}-meta"));
        }
        assert!(std::ptr::eq(row_ids(0), row_ids(0)));
    }

    #[test]
    fn free_destination_skips_every_name_in_use_including_dangling_links() {
        let dir = std::env::temp_dir().join(format!("flamewm-free-dest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("photos"), b"taken").expect("file");
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("photos-2")).expect("link");
        assert_eq!(
            free_destination(&dir.join("photos.tar.gz")),
            dir.join("photos-3")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn row_text_tracks_selection_kind_and_size() {
        let entry = Entry {
            path: PathBuf::from("dir/photo.png"),
            size: 2048,
            kind: Kind::File,
            mode: None,
            encrypted: false,
        };
        assert_eq!(
            row_text(&entry, false),
            ("[ ] dir/photo.png".into(), human_size(2048))
        );
        assert_eq!(
            row_text(&entry, true),
            ("[x] dir/photo.png".into(), human_size(2048))
        );
        let folder = Entry {
            kind: Kind::Dir,
            ..entry
        };
        assert_eq!(row_text(&folder, false).1, "folder");
    }

    #[test]
    fn destination_strips_archive_suffixes() {
        assert_eq!(
            free_destination(Path::new("/nonexistent-dir-xyz/photos.tar.gz")),
            PathBuf::from("/nonexistent-dir-xyz/photos")
        );
        assert_eq!(
            free_destination(Path::new("/nonexistent-dir-xyz/docs.zip")),
            PathBuf::from("/nonexistent-dir-xyz/docs")
        );
    }

    /// Every format the core accepts must lose its whole suffix, or `a.tar.xz` would extract into a
    /// directory named `a.tar`.
    #[test]
    fn destination_strips_every_supported_suffix() {
        for name in [
            "photos.tar",
            "photos.tar.gz",
            "photos.tgz",
            "photos.tar.xz",
            "photos.txz",
            "photos.tar.bz2",
            "photos.tbz2",
            "photos.tbz",
            "photos.tar.zst",
            "photos.tzst",
            "photos.7z",
            "photos.zip",
        ] {
            assert_eq!(
                free_destination(&Path::new("/nonexistent-dir-xyz").join(name)),
                PathBuf::from("/nonexistent-dir-xyz/photos"),
                "{name}"
            );
        }
    }

    #[test]
    fn progress_prefers_bytes_then_entries() {
        let bytes = Progress {
            bytes_done: 50,
            bytes_total: 200,
            entries_done: 9,
            entries_total: 10,
        };
        assert_eq!(progress_fraction(Some(bytes)), (0.25, 25));
        let entries = Progress {
            bytes_done: 0,
            bytes_total: 0,
            entries_done: 1,
            entries_total: 4,
        };
        assert_eq!(progress_fraction(Some(entries)), (0.25, 25));
        assert_eq!(progress_fraction(None), (0.0, 0));
    }

    /// Rows at the two sizes the window must handle: 701x438 shows every slot, 320x240 shows four.
    #[test]
    fn rows_at_the_checked_sizes() {
        assert_eq!(visible_rows(438.0), 12);
        assert_eq!(visible_rows(240.0), 4);
        assert_eq!(
            visible_rows(520.0),
            ROWS,
            "capped at the slots the document has"
        );
        assert_eq!(visible_rows(10.0), 1, "never zero rows");
    }

    /// For every height the last visible row ends above the footer with the clearance, and one more
    /// row would not fit unless every slot is already shown.
    #[test]
    fn rows_never_run_into_the_footer() {
        let footer_top = |height: f32| height - FOOTER_BOTTOM_PX - FOOTER_HEIGHT_PX;
        for height in 152..=1200 {
            let height = height as f32;
            let rows = visible_rows(height);
            assert!((1..=ROWS).contains(&rows), "height {height}");
            let last_bottom =
                |n: usize| LIST_TOP_PX + n as f32 * ROW_PX + (n as f32 - 1.0) * ROW_GAP_PX;
            assert!(
                last_bottom(rows) + FOOTER_CLEARANCE_PX <= footer_top(height),
                "height {height}: {rows} rows overlap the footer"
            );
            if rows < ROWS {
                assert!(
                    last_bottom(rows + 1) + FOOTER_CLEARANCE_PX > footer_top(height),
                    "height {height}: a row would still fit"
                );
            }
        }
    }

    /// The track takes the width the footer leaves, between its minimum and the 260px maximum.
    #[test]
    fn track_width_follows_the_window_width() {
        assert_eq!(track_px(701.0), TRACK_MAX_PX);
        assert_eq!(track_px(320.0), 62.0);
        assert_eq!(track_px(100.0), TRACK_MIN_PX);
        let wide = Layout {
            rows: 12,
            track_px: 260.0,
            compact: false,
        };
        assert_eq!(layout_for(701.0, 438.0), wide);
        let narrow = Layout {
            rows: 4,
            track_px: 62.0,
            compact: true,
        };
        assert_eq!(layout_for(320.0, 240.0), narrow);
    }

    /// A window state with no archive open, plus the reply receiver the worker threads feed.
    fn idle_app() -> (App, Receiver<Reply>) {
        let (wake, _keep) = UnixStream::pair().expect("socket pair");
        let (tx, rx) = mpsc::channel();
        let app = App {
            create: false,
            archive: None,
            entries: Vec::new(),
            selected: BTreeSet::new(),
            page: 0,
            status: String::from("Ready"),
            status_error: false,
            progress: None,
            job: None,
            last_selection: Vec::new(),
            password: None,
            create_request: None,
            name_prompt: None,
            layout: layout_for(WIDTH as f32, HEIGHT as f32),
            settings: SettingsSnapshot::new(0),
            theme_dirty: false,
            tx,
            rx: mpsc::channel().1,
            wake,
            wake_pending: Arc::new(AtomicBool::new(false)),
            listing: None,
            listing_gen: 0,
            reapers: Vec::new(),
        };
        (app, rx)
    }

    /// A failed listing sets the error flag; the next status write without an error clears it.
    #[test]
    fn failed_listing_sets_the_error_flag_and_success_clears_it() {
        let (mut app, _rx) = idle_app();
        app.archive = Some(PathBuf::from("/x/a.zip"));
        app.reply(Reply::Listed {
            generation: 0,
            archive: PathBuf::from("/x/a.zip"),
            result: Err("bad".into()),
        });
        assert!(app.status_error);
        app.set_status("Extracting to /x/a", false);
        assert!(
            !app.status_error,
            "a new status without an error clears the flag"
        );
        app.reply(Reply::Listed {
            generation: 0,
            archive: PathBuf::from("/x/a.zip"),
            result: Ok(vec![]),
        });
        assert!(!app.status_error);
    }

    fn entries(count: usize) -> Vec<Entry> {
        (0..count)
            .map(|index| Entry {
                path: PathBuf::from(format!("f{index}.txt")),
                size: 1,
                kind: Kind::File,
                mode: None,
                encrypted: false,
            })
            .collect()
    }

    /// Resizing shrinks the page count with the rows, and a page past the new last one is clamped.
    #[test]
    fn resize_changes_rows_and_clamps_the_page() {
        let (mut app, _rx) = idle_app();
        app.entries = entries(40);
        app.resize(320, 240);
        assert_eq!(app.layout.rows, 4);
        assert_eq!(app.pages(), 10);
        app.page = 9;
        app.resize(701, 438);
        assert_eq!(app.layout.rows, 12);
        assert_eq!(app.pages(), 4);
        assert_eq!(app.page, 3);
    }

    #[test]
    fn settings_reply_marks_the_theme_for_projection() {
        let (mut app, _rx) = idle_app();
        app.theme_dirty = false;
        app.reply(Reply::Settings(SettingsSnapshot::new(7)));
        assert!(app.theme_dirty);
    }

    #[test]
    fn listed_reply_applies_entries_for_the_open_archive() {
        let (mut app, _rx) = idle_app();
        app.archive = Some(PathBuf::from("/x/a.zip"));
        app.reply(Reply::Listed {
            generation: 0,
            archive: PathBuf::from("/x/a.zip"),
            result: Ok(vec![]),
        });
        assert_eq!(app.status, "Empty archive");
        app.reply(Reply::Listed {
            generation: 0,
            archive: PathBuf::from("/x/a.zip"),
            result: Err("bad".into()),
        });
        assert_eq!(app.status, "Cannot open: bad");
    }

    #[test]
    fn stale_listing_is_ignored() {
        let (mut app, _rx) = idle_app();
        app.archive = Some(PathBuf::from("/x/b.zip"));
        app.status = String::from("Reading archive");
        app.reply(Reply::Listed {
            generation: 0,
            archive: PathBuf::from("/x/a.zip"),
            result: Err("stale".into()),
        });
        assert_eq!(app.status, "Reading archive");
    }

    /// `open` returns before the archive is read: the listing arrives later as a `Reply::Listed`.
    #[test]
    fn open_lists_on_a_worker_and_replies() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-archiver-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let input = dir.join("note.txt");
        std::fs::write(&input, b"hello").expect("input");
        let archive = dir.join("open-test.zip");
        flamewm_archiver::create(
            &archive,
            std::slice::from_ref(&input),
            &flamewm_archiver::CancelToken::new(),
            &mut |_| {},
        )
        .expect("create zip");

        let (mut app, _unused) = idle_app();
        let (tx, rx) = mpsc::channel();
        app.tx = tx;
        app.open(&archive).expect("open starts");
        assert_eq!(app.status, "Reading archive");
        // The listing streams: batches first, then the ListingDone sentinel that
        // carries the exact count and clears the loading status.
        loop {
            let reply = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("listing reply");
            let done = matches!(reply, Reply::ListingDone { .. });
            app.reply(reply);
            if done {
                break;
            }
        }
        assert_eq!(app.entries.len(), 1);
        assert_eq!(app.status, "1 entries");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Applies replies until the job's `Done` arrives, skipping progress updates.
    fn finish_job(app: &mut App, rx: &Receiver<Reply>) {
        loop {
            let reply = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("job reply");
            let done = matches!(reply, Reply::Done { .. });
            app.reply(reply);
            if done {
                return;
            }
        }
    }

    /// Each cancelled job names what it kept: a create removes its output, a zip or tar extraction
    /// keeps its finished files, and a 7z extraction rolls back.
    #[test]
    fn cancelled_jobs_report_what_they_kept() {
        let (mut app, _rx) = idle_app();
        for cancelled in [CANCELLED_CREATE, CANCELLED_EXTRACT, CANCELLED_EXTRACT_7Z] {
            app.reply(Reply::Done {
                what: String::from("job"),
                cancelled,
                result: Err(ArchiveError::Cancelled),
                stopped: true,
            });
            assert_eq!(app.status, cancelled);
        }
    }

    #[test]
    fn cancelled_extract_text_follows_the_format() {
        assert_eq!(
            cancelled_extract_text(Path::new("a.zip")),
            CANCELLED_EXTRACT
        );
        assert_eq!(
            cancelled_extract_text(Path::new("a.tar")),
            CANCELLED_EXTRACT
        );
        assert_eq!(
            cancelled_extract_text(Path::new("a.7z")),
            CANCELLED_EXTRACT_7Z
        );
    }

    /// A refused extract leaves the running job's selection and status alone, so a password retry
    /// for that job still extracts what it was started with.
    #[test]
    fn refused_extract_keeps_the_running_selection() {
        let (mut app, _rx) = idle_app();
        app.archive = Some(PathBuf::from("/x/a.zip"));
        app.last_selection = vec![PathBuf::from("first")];
        let (release, gate) = mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = gate.recv();
        });
        app.job = Some(Running {
            cancel: CancelToken::new(),
            worker,
        });
        app.extract(vec![PathBuf::from("second")])
            .expect("a refused extract is not an error");
        assert_eq!(app.last_selection, vec![PathBuf::from("first")]);
        assert_eq!(app.status, BUSY_STATUS);
        drop(release);
        app.join_job();
    }

    /// A create refused because another job runs leaves the window in its archive view, and asks
    /// for nothing to be retried.
    #[test]
    fn refused_create_does_not_switch_the_window_to_create_mode() {
        let (mut app, _rx) = idle_app();
        let (release, gate) = mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = gate.recv();
        });
        app.job = Some(Running {
            cancel: CancelToken::new(),
            worker,
        });
        app.start_create(PathBuf::from("/x/new.zip"), vec![PathBuf::from("/x/a")])
            .expect("a refused create is not an error");
        assert!(!app.create);
        assert!(app.create_request.is_none());
        assert_eq!(app.status.as_str(), BUSY_STATUS);
        drop(release);
        app.join_job();
    }

    /// Encrypted zip: no password opens the prompt, a wrong one reopens it, the right one extracts.
    #[test]
    fn encrypted_zip_asks_for_a_password_then_extracts() {
        let dir = std::env::temp_dir().join(format!("flamewm-archiver-pw-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let input = dir.join("secret.txt");
        std::fs::write(&input, b"classified").expect("input");
        let archive = dir.join("pw.zip");
        flamewm_archiver::create_encrypted(
            &archive,
            std::slice::from_ref(&input),
            "open-sesame",
            &CancelToken::new(),
            &mut |_| {},
        )
        .expect("create encrypted zip");

        let (mut app, rx) = idle_app();
        app.archive = Some(archive.clone());
        app.start_extract(Vec::new(), None).expect("start");
        finish_job(&mut app, &rx);
        assert!(app.password.is_some(), "no prompt after PasswordRequired");
        assert!(!app.password.as_ref().unwrap().wrong);

        for ch in "nope".chars() {
            let text = ch.to_string();
            assert!(app.prompt_key(&text, Some(&text), false).is_none());
        }
        let (selection, typed) = app
            .prompt_key("return", None, false)
            .expect("enter submits typed password");
        assert_eq!(typed, "nope");
        app.start_extract(selection, Some(typed)).expect("retry");
        finish_job(&mut app, &rx);
        assert!(
            app.password.as_ref().is_some_and(|p| p.wrong),
            "wrong password not reported: status={} prompt={}",
            app.status,
            app.password.is_some()
        );

        app.password.as_mut().unwrap().typed.clear();
        for ch in "open-sesame".chars() {
            let text = ch.to_string();
            app.prompt_key(&text, Some(&text), false);
        }
        let (selection, typed) = app.prompt_key("enter", None, false).expect("submit");
        app.start_extract(selection, Some(typed)).expect("retry");
        finish_job(&mut app, &rx);
        assert!(app.password.is_none(), "prompt stays open after success");
        assert!(app.status.contains("1 files"), "status: {}", app.status);
        assert_eq!(
            std::fs::read(dir.join("pw").join("secret.txt")).expect("extracted"),
            b"classified"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_ignores_control_chords_and_edits_with_backspace() {
        let (mut app, _rx) = idle_app();
        app.password = Some(PasswordPrompt {
            typed: String::new(),
            selection: Vec::new(),
            wrong: false,
        });
        assert!(app.prompt_key("c", Some("c"), true).is_none());
        app.prompt_key("a", Some("ab"), false);
        app.prompt_key("backspace", None, false);
        assert_eq!(app.password.as_ref().unwrap().typed, "a");
        app.prompt_key("backspace", None, false);
        assert!(
            app.prompt_key("return", None, false).is_none(),
            "empty must not submit"
        );
        assert!(app.password.is_some());
    }

    /// A create whose target exists reopens the name prompt with the same directory and inputs,
    /// prefilled with the taken name, and says so in the error line.
    #[test]
    fn taken_create_name_reopens_the_prompt_with_the_request() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-archiver-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("photos.zip");
        std::fs::write(&out, b"existing").unwrap();
        let (mut app, _rx) = idle_app();
        app.create_request = Some((out, vec![PathBuf::from("src")]));
        app.reply(Reply::Done {
            what: String::from("Created"),
            cancelled: CANCELLED_CREATE,
            result: Err(ArchiveError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "exists",
            ))),
            stopped: false,
        });
        let prompt = app.name_prompt.as_ref().expect("prompt reopened");
        assert_eq!(prompt.typed, "photos.zip");
        assert_eq!(prompt.dir, dir);
        assert_eq!(prompt.inputs, vec![PathBuf::from("src")]);
        assert!(app.status_error);
        assert!(app.status.starts_with("Name taken"), "{}", app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `AlreadyExists` from an internal partial path, with no output present, is a plain failure:
    /// the prompt must not claim the chosen name is taken.
    #[test]
    fn already_exists_without_an_output_is_a_plain_failure() {
        let (mut app, _rx) = idle_app();
        app.create_request = Some((
            PathBuf::from("/nonexistent-dir-xyz/photos.zip"),
            vec![PathBuf::from("src")],
        ));
        app.reply(Reply::Done {
            what: String::from("Created"),
            cancelled: CANCELLED_CREATE,
            result: Err(ArchiveError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "partial collision",
            ))),
            stopped: false,
        });
        assert!(app.name_prompt.is_none());
        assert!(app.status_error);
        assert!(app.status.starts_with("Failed:"), "{}", app.status);
    }

    /// A held-back wake is delivered by a trailing write even when no further batch arrives.
    #[test]
    fn held_back_listing_wake_is_delivered_without_a_later_batch() {
        let (tx, _rx) = mpsc::channel();
        let (mut reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut sink = ListingSink {
            tx,
            wake: writer,
            throttle: WakeThrottle::new(PROGRESS_INTERVAL),
            generation: 1,
            archive: PathBuf::from("/x/a.zip"),
            trailing: Arc::new(AtomicBool::new(false)),
        };
        let mut byte = [0_u8; 1];
        assert!(sink.batch(0, Vec::new()));
        reader.read_exact(&mut byte).unwrap();
        assert!(sink.batch(0, Vec::new()));
        let started = Instant::now();
        reader.read_exact(&mut byte).unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    /// Typing edits the name, Enter returns the new name for the same directory, and a path
    /// instead of a plain name is refused without closing the prompt.
    #[test]
    fn name_prompt_edits_then_submits_a_plain_name() {
        let (mut app, _rx) = idle_app();
        app.name_prompt = Some(NamePrompt {
            typed: String::from("a.zip"),
            dir: PathBuf::from("out"),
            inputs: vec![PathBuf::from("src")],
        });
        assert!(app.name_prompt_key("backspace", None, false).is_none());
        assert!(app.name_prompt_key("x", Some("x"), false).is_none());
        assert_eq!(app.name_prompt.as_ref().unwrap().typed, "a.zix");
        app.name_prompt.as_mut().unwrap().typed = String::from("sub/b.zip");
        assert!(app.name_prompt_key("return", None, false).is_none());
        assert!(app.name_prompt.is_some(), "a path must not submit");
        app.name_prompt.as_mut().unwrap().typed = String::from("b.zip");
        let (dir, inputs, name) = app
            .name_prompt_key("return", None, false)
            .expect("plain name submits");
        assert_eq!(dir, PathBuf::from("out"));
        assert_eq!(inputs, vec![PathBuf::from("src")]);
        assert_eq!(name, "b.zip");
        assert!(app.name_prompt.is_none());
    }

    #[test]
    fn plain_file_names_only() {
        assert!(is_plain_file_name("photos.zip"));
        for bad in ["", ".", "..", "sub/photos.zip", "/abs.zip"] {
            assert!(!is_plain_file_name(bad), "{bad:?}");
        }
    }

    /// An unchanged repaint must not reformat a label: the same buffer and bytes come back.
    #[test]
    fn paint_labels_reuse_their_buffers() {
        let mut text = PaintText::new();
        let archive = Path::new("/nonexistent/a.zip");
        assert_eq!(text.name(Some(archive), false), "a.zip");
        let name_ptr = text.name(Some(archive), false).as_ptr();
        assert_eq!(text.name(Some(archive), false).as_ptr(), name_ptr);
        assert_eq!(text.name(Some(archive), false), "a.zip");

        assert_eq!(text.page(0, 3), "Page 1 / 3");
        let page_ptr = text.page(0, 3).as_ptr();
        assert_eq!(text.page(0, 3).as_ptr(), page_ptr);
        assert_eq!(text.page(1, 3), "Page 2 / 3");
        assert_eq!(text.page(1, 3).as_ptr(), page_ptr);

        assert_eq!(text.percent(25), "25%");
        let percent_ptr = text.percent(25).as_ptr();
        assert_eq!(text.percent(25).as_ptr(), percent_ptr);
        assert_eq!(text.percent(26), "26%");
        assert_eq!(text.percent(26).as_ptr(), percent_ptr);

        assert_eq!(
            text.password(false, 2),
            "Password: **  Enter extracts, Backspace edits"
        );
        let password_ptr = text.password(false, 2).as_ptr();
        assert_eq!(text.password(false, 2).as_ptr(), password_ptr);
    }

    /// Each key change is reflected exactly, including returning to an earlier key, and the
    /// password label only ever sees a character count, never the typed password itself.
    #[test]
    fn paint_labels_follow_path_page_progress_and_password() {
        let mut text = PaintText::new();
        assert_eq!(text.name(None, false), "No archive");
        assert_eq!(text.name(None, true), "New archive");
        assert_eq!(
            text.name(Some(Path::new("/nonexistent/a.zip")), false),
            "a.zip"
        );
        assert_eq!(
            text.name(Some(Path::new("/nonexistent/b.tar.gz")), false),
            "b.tar.gz"
        );
        assert_eq!(text.name(None, false), "No archive");

        assert_eq!(text.page(0, 1), "Page 1 / 1");
        assert_eq!(text.page(4, 12), "Page 5 / 12");
        assert_eq!(text.page(0, 1), "Page 1 / 1");

        assert_eq!(text.percent(0), "0%");
        assert_eq!(text.percent(37), "37%");
        assert_eq!(text.percent(100), "100%");
        assert_eq!(text.percent(0), "0%");

        assert_eq!(
            text.password(false, 0),
            "Password:   Enter extracts, Backspace edits"
        );
        assert_eq!(
            text.password(true, 4),
            "Password (wrong, try again): ****  Enter extracts, Backspace edits"
        );
        assert_eq!(
            text.password(false, 3),
            "Password: ***  Enter extracts, Backspace edits"
        );
    }

    /// The first wake is due at once; later ones wait out the interval, measured from the last one
    /// written, so a burst of batches costs one wake per interval.
    #[test]
    fn wake_throttle_spaces_wakes_at_the_interval() {
        let mut throttle = WakeThrottle::new(PROGRESS_INTERVAL);
        let start = Instant::now();
        assert!(throttle.due(start), "the first wake is due");
        assert!(!throttle.due(start + Duration::from_millis(10)));
        assert!(!throttle.due(start + Duration::from_millis(33)));
        assert!(throttle.due(start + PROGRESS_INTERVAL));
        assert!(!throttle.due(start + PROGRESS_INTERVAL + Duration::from_millis(1)));
    }

    /// Replies stamped with an older listing generation describe a pass the window no longer shows.
    #[test]
    fn replies_from_a_superseded_listing_are_dropped() {
        let (mut app, _rx) = idle_app();
        let archive = PathBuf::from("/x/a.zip");
        app.archive = Some(archive.clone());
        app.listing_gen = 2;
        app.set_status("Reading archive", false);
        app.reply(Reply::ListedBatch {
            generation: 1,
            archive: archive.clone(),
            offset: 0,
            entries: entries(3),
            total: 3,
        });
        app.reply(Reply::ListingDone {
            generation: 1,
            archive: archive.clone(),
            total: 3,
        });
        assert_eq!(app.entries, [] as [flamewm_archiver::Entry; 0]);
        assert_eq!(app.status, "Reading archive");
        app.reply(Reply::ListingDone {
            generation: 2,
            archive,
            total: 0,
        });
        assert_eq!(app.status, "Empty archive");
    }

    /// Opening again supersedes the running pass: its cancel flag is set, and shutdown joins the new
    /// one so no worker outlives the window.
    #[test]
    fn opening_again_cancels_the_running_listing() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-archiver-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let input = dir.join("note.txt");
        std::fs::write(&input, b"hello").expect("input");
        let archive = dir.join("reopen.zip");
        flamewm_archiver::create(
            &archive,
            std::slice::from_ref(&input),
            &CancelToken::new(),
            &mut |_| {},
        )
        .expect("create zip");

        let (mut app, _unused) = idle_app();
        app.open(&archive).expect("first open");
        let first = app.listing.as_ref().expect("first pass").cancel.clone();
        app.open(&archive).expect("second open");
        assert!(first.is_cancelled());
        assert_eq!(app.listing_gen, 2);
        app.shutdown();
        assert!(app.listing.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
