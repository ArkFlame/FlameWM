//! The archive window: browse one archive, extract all or the selection, or create an archive from
//! paths. Each operation runs on one worker thread that reports through the library's `Reporter`
//! sink. The window only places the numbers it receives. Closing the window cancels the running
//! job; the library removes its `.partial` output on cancel, so nothing is left behind.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use flamewm_api::format::human_size;
use flamewm_api::settings::SettingsSnapshot;
use flamewm_archiver::{ArchiveError, CancelToken, Entry, Format, Kind, Progress, Summary, list};
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_x11::{
    UiActionEvent, UiActionPhase, UiColor, UiControllerEvent, UiDocumentAccess, UiKeyEvent,
    UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity, decode_document,
    run_with_controller_events_role_and_two_readable_fds,
};

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-archiver.rwr"));
const WIDTH: u32 = 560;
const HEIGHT: u32 = 520;
/// Rows of the entry list; must match the `row-N` elements in `ui/archiver/archiver.html`.
const ROWS: usize = 12;
/// Width of the progress track in logical px; must match `.track` in `ui/archiver/archiver.css`.
const TRACK_PX: f32 = 260.0;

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
    /// Browse `path`.
    Browse(PathBuf),
    /// Create `out` from `inputs` immediately, showing progress.
    Create { out: PathBuf, inputs: Vec<PathBuf> },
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

/// Messages from the worker thread to the window.
enum Reply {
    /// Result of the listing started by `App::open`.
    Listed {
        archive: PathBuf,
        result: Result<Vec<Entry>, String>,
    },
    Progress(Progress),
    Done {
        what: String,
        result: flamewm_archiver::Result<Summary>,
        stopped: bool,
    },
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
    progress: Option<Progress>,
    job: Option<Running>,
    /// Selection of the last extraction, so a password retry repeats the same request.
    last_selection: Vec<PathBuf>,
    password: Option<PasswordPrompt>,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    wake: UnixStream,
    /// Held by the running job so at most one wake byte is outstanding.
    wake_pending: Arc<AtomicBool>,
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
        progress: None,
        job: None,
        last_selection: Vec::new(),
        password: None,
        tx,
        rx,
        wake: writer,
        wake_pending: Arc::new(AtomicBool::new(false)),
    };
    match start {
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
                UiControllerEvent::Resized { .. } => app.paint(doc),
                UiControllerEvent::Drag(_) | UiControllerEvent::Visibility { .. } => Ok(()),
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
        self.status = String::from("Reading archive");
        let wake = self.wake.try_clone().map_err(|error| error.to_string())?;
        let tx = self.tx.clone();
        let archive = path.to_path_buf();
        std::thread::Builder::new()
            .name("flamewm-archiver-list".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                let mut wake = wake;
                let result = list(&archive).map_err(|error| error.to_string());
                if tx.send(Reply::Listed { archive, result }).is_ok() {
                    let _ = wake.write(&[1]);
                }
            })
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn start_create(&mut self, out: PathBuf, inputs: Vec<PathBuf>) -> Result<(), String> {
        self.create = true;
        self.status = format!("Creating {}", out.display());
        let what = format!("Created {}", out.display());
        self.start_job(
            what,
            Box::new(move |cancel, sink| flamewm_archiver::create(&out, &inputs, cancel, sink)),
        )
    }

    /// Starts `work` on a worker thread. Refused while another job runs.
    fn start_job(&mut self, what: String, work: Work) -> Result<(), String> {
        if self.job.is_some() {
            self.status = String::from("Busy: cancel the running job first");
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
                    let mut sink = |progress: Progress| {
                        if tx.send(Reply::Progress(progress)).is_ok() {
                            signal();
                        }
                    };
                    work(&worker_cancel, &mut sink)
                };
                let stopped = worker_cancel.is_cancelled();
                if tx
                    .send(Reply::Done {
                        what,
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
        self.status = String::from("Working");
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
        let dest = free_destination(&archive);
        self.status = format!("Extracting to {}", dest.display());
        let what = format!("Extracted to {}", dest.display());
        self.last_selection.clone_from(&selection);
        self.start_job(
            what,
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
        match key {
            "return" | "enter" | "kp_enter" => {
                if prompt.typed.is_empty() {
                    return None;
                }
                let typed = std::mem::take(&mut prompt.typed);
                let prompt = self.password.take()?;
                return Some((prompt.selection, typed));
            }
            "backspace" => {
                prompt.typed.pop();
            }
            _ => {
                if let Some(text) =
                    text.filter(|t| !t.is_empty() && !ctrl && !t.chars().any(char::is_control))
                {
                    prompt.typed.push_str(text);
                }
            }
        }
        None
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
                    self.status = String::from("Select entries first");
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
            "up" | "pageup" => self.turn(false),
            "down" | "pagedown" => self.turn(true),
            _ => {}
        }
        self.paint(doc)
    }

    fn toggle(&mut self, row: usize) {
        if row >= ROWS {
            return;
        }
        let index = self.page * ROWS + row;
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
    }

    fn pages(&self) -> usize {
        self.entries.len().div_ceil(ROWS).max(1)
    }

    fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.cancel();
            self.status = String::from("Cancelling");
        }
    }

    /// Folds one worker reply into the state. Painting is the caller's job, so a wake that
    /// drains thousands of progress messages still paints once.
    fn reply(&mut self, reply: Reply) {
        match reply {
            Reply::Listed { archive, result } => {
                // A listing for an archive that is no longer the window's target is stale.
                if self.archive.as_deref() != Some(archive.as_path()) {
                    return;
                }
                match result {
                    Ok(entries) => {
                        self.status = if entries.is_empty() {
                            String::from("Empty archive")
                        } else {
                            format!("{} entries", entries.len())
                        };
                        self.entries = entries;
                        self.selected.clear();
                        self.page = 0;
                    }
                    Err(error) => self.status = format!("Cannot open: {error}"),
                }
            }
            Reply::Progress(progress) => self.progress = Some(progress),
            Reply::Done {
                what,
                result,
                stopped,
            } => {
                self.join_job();
                self.progress = None;
                if let Err(ArchiveError::PasswordRequired | ArchiveError::WrongPassword) = &result {
                    let wrong = matches!(result, Err(ArchiveError::WrongPassword));
                    self.password = Some(PasswordPrompt {
                        typed: String::new(),
                        selection: self.last_selection.clone(),
                        wrong,
                    });
                    return;
                }
                self.status = match result {
                    Ok(summary) => format!(
                        "{what}: {} files, {} folders, {} skipped",
                        summary.files, summary.dirs, summary.skipped
                    ),
                    Err(_) if stopped => String::from("Cancelled, partial output removed"),
                    Err(error) => format!("Failed: {error}"),
                };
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
    }

    fn paint(&self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = surface_fill(&SettingsSnapshot::new(0));
        doc.background("archiver", UiColor::from_rgb(surface.rgb, surface.alpha))?;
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
            let index = self.page * ROWS + row;
            let entry = self.entries.get(index);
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
        doc.visible("list", !self.create)?;
        doc.visible("toolbar", !self.create)?;
        doc.visible("progress", self.job.is_some())?;
        doc.size("progress-fill", TRACK_PX * fraction, 6.0)?;
        PAINT_TEXT.with(|cell| -> Result<(), String> {
            let mut text = cell.borrow_mut();
            doc.text_ref("progress-text", text.percent(percent))?;
            match &self.password {
                Some(prompt) => doc.text_ref(
                    "status",
                    text.password(prompt.wrong, prompt.typed.chars().count()),
                ),
                None => doc.text_ref("status", &self.status),
            }
        })
    }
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
    while candidate.exists() {
        candidate = parent.join(format!("{stem}-{number}"));
        number += 1;
    }
    candidate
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
            progress: None,
            job: None,
            last_selection: Vec::new(),
            password: None,
            tx,
            rx: mpsc::channel().1,
            wake,
            wake_pending: Arc::new(AtomicBool::new(false)),
        };
        (app, rx)
    }

    #[test]
    fn listed_reply_applies_entries_for_the_open_archive() {
        let (mut app, _rx) = idle_app();
        app.archive = Some(PathBuf::from("/x/a.zip"));
        app.reply(Reply::Listed {
            archive: PathBuf::from("/x/a.zip"),
            result: Ok(vec![]),
        });
        assert_eq!(app.status, "Empty archive");
        app.reply(Reply::Listed {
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
        let reply = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("listing reply");
        app.reply(reply);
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
}
