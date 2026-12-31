//! `FlameWM` Screenshot: an on-demand, native Rust/X11 capture, selection,
//! annotation, export and clipboard utility. No Qt/GTK/WebView process.

mod capture;
mod clipboard;
mod last_region;
mod notify;
mod outputs;
mod portal;
mod portal_inhibit;
mod portal_settings;
mod record;
mod region;
mod screencast;
mod selection_wayland;
mod ui;
mod wayland;

use capture::{Capture as _, Image, Rect};
use flamewm_session_core::diagnostics::{fallback_log_path, install_panic_hook, session_log_path};
use rustix::process::getuid;
use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use x11rb::connection::Connection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Full,
    Screen,
    Region,
    Active,
    Window,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Screen => "screen",
            Self::Region => "region",
            Self::Active => "active",
            Self::Window => "window",
        }
    }
}

#[derive(Debug)]
struct Options {
    mode: Mode,
    save: bool,
    copy: bool,
    annotate: bool,
    cursor: bool,
    output: Option<PathBuf>,
    name_template: String,
    delay: Duration,
    record: Option<u64>,
    fps: u32,
    audio_source: Option<String>,
    last_region: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Region,
            save: true,
            copy: false,
            annotate: false,
            cursor: false,
            output: None,
            name_template: "FlameWM-{timestamp}-{nanos}".into(),
            delay: Duration::ZERO,
            record: None,
            fps: 30,
            audio_source: None,
            last_region: false,
        }
    }
}

const HELP: &str = "FlameWM Screenshot — lightweight native Rust/X11 capture\n\
Usage: flamewm-screenshot [--region|--full|--screen|--active|--window] [OPTIONS]\n\
  --region         Drag to select a rectangle (default); release captures, Esc or\n\
                   right click cancels\n\
  --last-region    With --region: reuse the last confirmed rectangle when the layout is\n\
                   unchanged; otherwise the overlay opens with it pre-filled\n\
  --full           Capture all X11 monitors as one canvas\n\
  --screen         Monitor containing the mouse pointer\n\
  --active         Active window, including FlameWM decorations\n\
  --window         Window under the pointer\n\
  --annotate       Native editor: P pen, L line, R rectangle, E ellipse,\n\
                   A arrow, X blackout, C color, U undo, Enter save, Esc cancel\n\
  --copy           Copy image/png to the X11 clipboard (survives command exit)\n\
  --no-save        Do not save to Pictures/Screenshots; combine with --copy\n\
  --output PATH    Save new PNG at PATH (never silently overwrite)\n\
  --name-template STEM  Saved filename; supports {timestamp}, {nanos}, {mode},\n\
                        {width}, and {height}; extension is added automatically\n\
  --delay SEC      Capture delay, 0..30 seconds\n\
  --cursor         Include mouse pointer in saved image (if XFixes available)\n\
  --record SEC     Record X11 screen/region/window, 1..3600 seconds;\n\
                   requires optional ffmpeg; output supports MP4, WebM or GIF\n\
  --fps N          Recording frame rate, 1..60 (default 30)\n\
  --audio-source SOURCE  Optional PulseAudio monitor source (off by default)\n\
  --portal         Serve org.freedesktop.impl.portal.Screenshot and Inhibit on the session bus\n\
  -h, --help       Show this help\n\
Notes: Full, screen and region captures use compositor screencopy when available,\n\
so native Wayland windows are visible. --window/--active select X11\n\
windows only: on a native Wayland session use --region or --screen.\n\
Recording uses screencopy when available and requires the selection to fit\n\
its output. Without screencopy, recordings use the X11 root.\n";

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--region" => o.mode = Mode::Region,
            "--full" => o.mode = Mode::Full,
            "--screen" => o.mode = Mode::Screen,
            "--active" => o.mode = Mode::Active,
            "--window" => o.mode = Mode::Window,
            "--copy" | "--clipboard" => o.copy = true,
            "--last-region" => o.last_region = true,
            "--no-save" => o.save = false,
            "--annotate" => o.annotate = true,
            "--cursor" => o.cursor = true,
            "--output" | "--name-template" | "--delay" | "--record" | "--fps"
            | "--audio-source" => {
                let kind = args[i].as_str();
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| format!("missing value for {kind}"))?;
                match kind {
                    "--output" => {
                        o.output = Some(PathBuf::from(value));
                        o.save = true;
                    }
                    "--name-template" => {
                        if value.is_empty() {
                            return Err("name template must not be empty".into());
                        }
                        o.name_template.clone_from(value);
                    }
                    "--delay" => {
                        let seconds = value.parse::<f64>().map_err(|_| "delay must be a number")?;
                        if !seconds.is_finite() || !(0.0..=30.0).contains(&seconds) {
                            return Err("delay must be 0..30 seconds".into());
                        }
                        o.delay = Duration::from_secs_f64(seconds);
                    }
                    "--record" => {
                        let seconds = value
                            .parse::<u64>()
                            .map_err(|_| "record duration must be an integer")?;
                        if !(1..=3600).contains(&seconds) {
                            return Err("record duration must be 1..3600 seconds".into());
                        }
                        o.record = Some(seconds);
                    }
                    "--fps" => {
                        o.fps = value
                            .parse::<u32>()
                            .map_err(|_| "fps must be a positive integer")?;
                        if !(1..=60).contains(&o.fps) {
                            return Err("fps must be 1..60".into());
                        }
                    }
                    "--audio-source" => {
                        if value.is_empty() {
                            return Err("audio source must not be empty".into());
                        }
                        o.audio_source = Some(value.clone());
                    }
                    _ => unreachable!(),
                }
            }
            "--serve-clipboard" | "--temporary-clipboard" => {
                return Err("internal clipboard mode must be invoked by the owner".into());
            }
            other => return Err(format!("unknown option {other}; use --help")),
        }
        i += 1;
    }
    if !o.save && !o.copy && o.record.is_none() {
        return Err("--no-save requires --copy".into());
    }
    if o.last_region && o.mode != Mode::Region {
        return Err("--last-region applies to --region only".into());
    }
    if o.record.is_some() {
        if o.copy || o.annotate || o.cursor || o.last_region {
            return Err(
                "--record does not support --copy, --cursor, --annotate or --last-region".into(),
            );
        }
        if let Some(path) = &o.output {
            match path.extension().and_then(|s| s.to_str()) {
                Some("mp4" | "webm") => {}
                Some("gif") if o.audio_source.is_none() => {}
                Some("gif") => return Err("GIF does not support audio".into()),
                _ => return Err("video output path must use .mp4, .webm or .gif".into()),
            }
        }
    } else if o.audio_source.is_some() {
        return Err("--audio-source requires --record".into());
    }
    Ok(o)
}

/// Resolve XDG user-dirs once per process. Config edits take effect on the next short-lived
/// invocation, never halfway through a capture that saves several files.
fn pictures_dir() -> &'static Path {
    static CACHE: OnceLock<PathBuf> = OnceLock::new();
    CACHE.get_or_init(|| {
        pictures_dir_from(
            std::env::var_os("HOME").as_deref(),
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        )
    })
}

fn pictures_dir_from(home: Option<&OsStr>, config_home: Option<&OsStr>) -> PathBuf {
    // XDG user-dirs is intentionally not parsed as shell: unsafe interpolation must never execute.
    let home = home.map_or_else(std::env::temp_dir, PathBuf::from);
    let config = config_home.map_or_else(|| home.join(".config"), PathBuf::from);
    if let Ok(contents) = fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in contents.lines() {
            if let Some((_, value)) = line.trim().split_once('=') {
                if !line.trim().starts_with("XDG_PICTURES_DIR=") {
                    continue;
                }
                let value = value.trim().trim_matches('"');
                if let Some(relative) = value.strip_prefix("$HOME/") {
                    // A leading '/' would make `join` discard `home`; keep the value under $HOME.
                    let relative = relative.trim_start_matches('/');
                    if !relative.contains("..") {
                        return home.join(relative).join("Screenshots");
                    }
                } else if value == "$HOME" {
                    return home.join("Screenshots");
                } else if Path::new(value).is_absolute() {
                    return PathBuf::from(value).join("Screenshots");
                }
            }
        }
    }
    home.join("Pictures/Screenshots")
}
fn render_name(
    template: &str,
    mode: Mode,
    rect: Rect,
    extension: &str,
    timestamp: u64,
    nanos: u128,
) -> Result<String, String> {
    let name = template
        .replace("{timestamp}", &timestamp.to_string())
        .replace("{nanos}", &format!("{nanos:09}"))
        .replace("{mode}", mode.as_str())
        .replace("{width}", &rect.w.to_string())
        .replace("{height}", &rect.h.to_string());
    if name.is_empty()
        || matches!(name.as_str(), "." | "..")
        || name.contains(['/', '\\', '\0'])
        || name.contains(['{', '}'])
    {
        return Err("name template must produce one plain filename with known placeholders".into());
    }
    Ok(format!("{name}.{extension}"))
}

fn created_dirs() -> &'static Mutex<HashSet<PathBuf>> {
    static CACHE: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Create each parent once per process; directories already known to exist are left untouched.
fn ensure_dir(dir: &Path, created: &mut HashSet<PathBuf>) -> Result<(), String> {
    if !created.contains(dir) {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        created.insert(dir.to_path_buf());
    }
    Ok(())
}

fn ensure_dir_cached(dir: &Path) -> Result<(), String> {
    // A poisoned lock still holds a valid set of created directories.
    let mut created = created_dirs()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if created.contains(dir) {
        return Ok(());
    }
    ensure_dir(dir, &mut created)
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir_cached(parent)
    } else {
        Ok(())
    }
}

fn default_output(
    extension: &str,
    template: &str,
    mode: Mode,
    rect: Rect,
) -> Result<PathBuf, String> {
    let dir = pictures_dir();
    ensure_dir_cached(dir)?;
    let name = render_name(
        template,
        mode,
        rect,
        extension,
        flamewm_api::clock::unix_seconds(),
        flamewm_api::clock::unix_nanos() % 1_000_000_000,
    )?;
    Ok(dir.join(name))
}

/// The `XFixes` pointer is positioned in X root coordinates, so it only lines up with pixels read
/// from the X11 root. Screencopy frames are output-local, so the pointer is skipped for them.
fn draws_pointer(requested: bool, from_screencopy: bool) -> bool {
    requested && !from_screencopy
}

/// Opens `path` as a new owner-only file and never an existing one. `create_new` guards user data
/// against accidental overwrite and symlink tricks. A missing parent is created and the open retried
/// once: the cached directory may have been removed while a long-lived process kept running.
fn open_new(path: &Path) -> std::io::Result<fs::File> {
    let open = || {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    };
    match open() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            open()
        }
        other => other,
    }
}

fn new_file(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<(), String>,
) -> Result<(), String> {
    ensure_parent(path)?;
    let mut f = open_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Err(e) = write(&mut f).and_then(|()| f.flush().map_err(|e| e.to_string())) {
        let _ = fs::remove_file(path);
        return Err(format!("write {}: {e}", path.display()));
    }
    Ok(())
}

/// The remembered region, read only when `--last-region` asks for it.
fn remembered_region(enabled: bool) -> Option<last_region::Stored> {
    if !enabled {
        return None;
    }
    last_region::load(&last_region::default_path()?)
}

/// Remembers a confirmed region for `--last-region`. `rect` is in pixels of the frame that `grid`
/// describes, and the stored rectangle is in root space. A failure is reported and never fatal.
fn remember_region(rect: Rect, grid: Option<outputs::Grid>, layout: outputs::Grid) {
    let stored = last_region::Stored {
        rect: grid.map_or(rect, |g| outputs::px_to_root(g, rect)),
        layout,
    };
    let saved = last_region::default_path()
        .ok_or_else(|| "no state directory (HOME unset)".to_string())
        .and_then(|path| last_region::save(&path, stored));
    if let Err(error) = saved {
        eprintln!("FlameWM: last region not remembered: {error}");
    }
}

/// What a selection resolved to: the rectangle in pixels of the frame that holds it, that frame when
/// screencopy supplied one, whether the frame is screencopy's, and where the frame sits in root space.
/// The X11 root frame needs no grid because its pixels are root pixels.
type Selection = (Rect, Option<Image>, bool, Option<outputs::Grid>);

fn selection(
    conn: &x11rb::rust_connection::RustConnection,
    screen: usize,
    mode: Mode,
    cursor: bool,
    backend: &dyn capture::Capture,
    screencopy_unavailable: bool,
    remembered: Option<last_region::Stored>,
) -> Result<Selection, String> {
    let root = conn.setup().roots[screen].root;
    let full = capture::root_bounds(conn, screen);
    match mode {
        Mode::Full => Ok((full, None, false, None)),
        Mode::Screen => Ok((
            capture::current_screen(conn, root, full)?,
            None,
            false,
            None,
        )),
        Mode::Active | Mode::Window => {
            let window = if mode == Mode::Active {
                capture::active_window(conn, root)?
            } else {
                capture::pointer_window(conn, root)?
            };
            let rect = capture::window_rect(conn, root, window)?
                .intersect(full)
                .ok_or("window is offscreen")?;
            // An XWayland window rect is in root space. Screencopy frames are per output, so the
            // window is cropped from the output that holds most of it. Native Wayland windows have
            // no X11 handle and remain unaddressable here (see --help).
            if let Some(selected) =
                wayland::capture_selected(cursor, |layout| outputs::index_for_rect(layout, rect))?
            {
                // A window that spans outputs is cut at the edge of the output its frame came from:
                // `part_of` clips it to that output's pixels, so the crop stays inside the frame.
                let mapped = outputs::part_of(selected.grid, rect)
                    .map(|(_, px)| px)
                    .ok_or("window is offscreen")?;
                return Ok((mapped, Some(selected.image), true, Some(selected.grid)));
            }
            Ok((rect, None, false, None))
        }
        Mode::Region => {
            // The X11 root never holds native Wayland windows, so on a Wayland session the frozen
            // frame comes from screencopy. A screencopy failure is reported, not replaced by black.
            // The flag records the source: an X11 root frame is still an X11 root frame. When the caller
            // already asked screencopy and it is absent, asking again would only repeat that answer.
            let desktop = if screencopy_unavailable {
                None
            } else {
                wayland::capture_desktop(cursor)?
            };
            let (full_image, from_screencopy, grid) = match desktop {
                Some(desktop) => (desktop.image, true, Some(desktop.grid)),
                None => (backend.capture(full)?, false, None),
            };
            // Remembered rectangles are root space; the frame's pixels are mapped through its grid.
            let layout = last_region::layout_of(grid, full);
            let to_px = |root: Rect| grid.map_or(root, |g| outputs::root_to_px(g, root));
            if let Some(root) = remembered.and_then(|stored| last_region::reusable(stored, layout))
            {
                return Ok((to_px(root), Some(full_image), from_screencopy, grid));
            }
            let prefill = remembered
                .and_then(|stored| last_region::prefill(stored, layout))
                .map(to_px);
            let Some(rect) = ui::select_region(conn, screen, &full_image, prefill)? else {
                return Err("cancelled".into());
            };
            Ok((rect, Some(full_image), from_screencopy, grid))
        }
    }
}

/// The output `--screen` means: the one the pointer is on. A single output needs no pointer, and
/// without an X11 connection the pointer cannot be placed, so `None` reports that.
fn pointer_output(layout: &[outputs::Output]) -> Option<usize> {
    if layout.len() <= 1 {
        return Some(0);
    }
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let full = capture::root_bounds(&conn, screen);
    let pointer_screen = capture::current_screen(&conn, root, full).ok()?;
    outputs::index_for_rect(layout, pointer_screen)
}

/// Creates the output file exclusively (mode 0600) so that this process owns it. An existing
/// file, including one that appears between a check and this call, is refused and left untouched.
fn claim_output(path: &Path) -> Result<(), String> {
    ensure_parent(path)?;
    match open_new(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(format!("output already exists: {}", path.display()))
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Removes the file this process claimed unless `keep` is set. Covers early returns and panics,
/// so a failed or interrupted recording never leaves a partial file behind.
struct PartialOutput<'a> {
    path: &'a Path,
    keep: bool,
}

impl Drop for PartialOutput<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(self.path);
        }
    }
}

/// Kills and reaps the encoder while armed, so a panic unwinding past
/// `record::finish_encoder` cannot leave ffmpeg running on stdin EOF alone.
/// Disarmed once `finish_encoder` returns; its own kill/wait and the caller's
/// retry on error own reaping from there. Drop never panics.
struct EncoderChild {
    child: std::process::Child,
    armed: bool,
}

impl Drop for EncoderChild {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Signals that stop a recording as its Stop action does: the terminal interrupt, termination and
/// hang-up.
fn stop_signals() -> [std::ffi::c_int; 3] {
    [SIGINT, SIGTERM, SIGHUP]
}

/// Routes the stop signals to a recording until dropped. Each signal sets `stop`, which ends the
/// recording, and `signalled`, which tells the outcome that a signal did it. Dropping restores the
/// default behaviour, so the save after the recording and the process exit are unchanged. A signal
/// that cannot be routed keeps its default behaviour and is reported.
struct StopSignals(Vec<SigId>);

impl StopSignals {
    fn register(stop: &Arc<AtomicBool>, signalled: &Arc<AtomicBool>) -> Self {
        let mut ids = Vec::new();
        for sig in stop_signals() {
            for flag in [stop, signalled] {
                match signal_hook::flag::register(sig, Arc::clone(flag)) {
                    Ok(id) => ids.push(id),
                    Err(error) => {
                        eprintln!("FlameWM: signal {sig} is not handled while recording: {error}");
                    }
                }
            }
        }
        Self(ids)
    }
}

impl Drop for StopSignals {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Drains ffmpeg's stderr: copies it to ours as it arrives and keeps the tail. The thread ends at
/// EOF, which comes once ffmpeg has exited.
fn drain_stderr(
    mut source: std::process::ChildStderr,
) -> std::io::Result<thread::JoinHandle<record::StderrTail>> {
    thread::Builder::new()
        .name("flamewm-ffmpeg-stderr".to_owned())
        .spawn(move || {
            let mut tail = record::StderrTail::default();
            let mut chunk = [0_u8; 4096];
            loop {
                match source.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        // The copy is best effort: a closed terminal must not stop the tail.
                        let _ = std::io::stderr().write_all(&chunk[..n]);
                        tail.push(&chunk[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            tail
        })
}

/// Free space at or below this stops a recording early, so ffmpeg still has room for its trailer.
const MIN_FREE_BYTES: u64 = 64 * 1024 * 1024;
/// How often the output's filesystem is checked while a recording runs.
const FREE_SPACE_INTERVAL: Duration = Duration::from_secs(1);

/// Bytes available to unprivileged writers, or `None` when the filesystem reports no block size.
/// Saturates rather than overflowing on an implausible report.
fn free_bytes(blocks_available: u64, block_size: u64) -> Option<u64> {
    (block_size != 0).then(|| blocks_available.saturating_mul(block_size))
}

/// Whether `free` is below `min`: exactly `min` is still enough.
fn space_low(free: u64, min: u64) -> bool {
    free < min
}

/// Free bytes on the filesystem holding `dir`, or `None` when it cannot be read.
fn free_space(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    free_bytes(stat.f_bavail, stat.f_frsize)
}

/// Checks free space each interval until `done` disconnects or `stop` is set. A low reading sets
/// `low_space` before `stop`, so the outcome can tell an early stop from a user stop.
fn watch_free_space(
    dir: &Path,
    stop: &AtomicBool,
    low_space: &AtomicBool,
    done: &mpsc::Receiver<()>,
) {
    let mut unreadable_reported = false;
    loop {
        match done.recv_timeout(FREE_SPACE_INTERVAL) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The sender is dropped once the writer has finished.
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match free_space(dir) {
            Some(free) if space_low(free, MIN_FREE_BYTES) => {
                low_space.store(true, Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
                return;
            }
            Some(_) => {}
            None if !unreadable_reported => {
                unreadable_reported = true;
                eprintln!(
                    "FlameWM: free space of {} cannot be read; not watched",
                    dir.display()
                );
            }
            None => {}
        }
    }
}

/// One recording's free-space watch on its own thread. `finish` wakes it and waits, so it never
/// outlives the recording.
struct DiskWatch {
    done: mpsc::Sender<()>,
    thread: thread::JoinHandle<()>,
}

impl DiskWatch {
    /// `None` when the thread cannot start: the recording then continues unwatched.
    fn start(dir: PathBuf, stop: &Arc<AtomicBool>, low_space: &Arc<AtomicBool>) -> Option<Self> {
        let (done, done_rx) = mpsc::channel();
        let stop = Arc::clone(stop);
        let low_space = Arc::clone(low_space);
        let spawned = thread::Builder::new()
            .name("flamewm-disk-watch".to_owned())
            .spawn(move || watch_free_space(&dir, &stop, &low_space, &done_rx));
        match spawned {
            Ok(handle) => Some(Self {
                done,
                thread: handle,
            }),
            Err(error) => {
                eprintln!("FlameWM: free space is not watched: {error}");
                None
            }
        }
    }

    fn finish(self) {
        // Dropping the sender disconnects the channel, which wakes the watch at once.
        drop(self.done);
        let _ = self.thread.join();
    }
}

/// Appends ffmpeg's last error line, when it printed one, to a failure message.
fn with_detail(message: String, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => format!("{message}: {detail}"),
        None => message,
    }
}

/// Combines the writer result with the encoder's exit. An encoder that dies early closes its
/// stdin, so the writer fails first (`Broken pipe`); the exit code it chose is the real cause and
/// is appended, with ffmpeg's last error line when it printed one. A signal status is ours:
/// `finish_encoder` killed an encoder that was still running. After a stop signal ffmpeg may close
/// its input before the last frame lands, so a writer failure is kept as a stop, and the reason is
/// reported. That stop keeps the file but returns `None`: the writer's counts died with its error,
/// so the caller must not report them as zero.
fn encoder_outcome(
    recorded: Result<record::Stats, String>,
    status: Result<std::process::ExitStatus, String>,
    stopped: bool,
    detail: Option<&str>,
) -> Result<Option<record::Stats>, String> {
    match recorded {
        Ok(stats) => {
            let status = status?;
            if status.success() {
                Ok(Some(stats))
            } else {
                Err(with_detail(
                    format!("recording failed: ffmpeg exited {status}"),
                    detail,
                ))
            }
        }
        Err(error) => match status {
            Ok(status) if stopped => {
                eprintln!(
                    "FlameWM: recording stopped by a signal; ffmpeg ended with {status}: {error}"
                );
                Ok(None)
            }
            Ok(status) if !status.success() && status.signal().is_none() => Err(with_detail(
                format!("{error}; ffmpeg exited {status}"),
                detail,
            )),
            _ => Err(error),
        },
    }
}

fn record_video(
    rect: Rect,
    duration: u64,
    fps: u32,
    path: &Path,
    audio_source: Option<&str>,
    make_source: impl FnOnce() -> Result<record::Source, String> + Send,
) -> Result<Option<record::Stats>, String> {
    // The claimed file is always one this process created, so every failure path below may
    // remove it without risking a foreign file. ffmpeg overwrites that empty file with -y.
    claim_output(path)?;
    let mut partial = PartialOutput { path, keep: false };
    let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let args = match record::encoder_args(extension, fps, (rect.w, rect.h), audio_source) {
        Ok(args) => args,
        Err(e) => {
            let _ = fs::remove_file(path);
            return Err(e);
        }
    };
    // ffmpeg reads a relative path that starts with '-' as an option; an absolute path never is.
    let output = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = output.parent().unwrap_or(output.as_path()).to_path_buf();
    // Refused before ffmpeg starts; the claimed file is removed by `partial`.
    if free_space(&dir).is_some_and(|free| space_low(free, MIN_FREE_BYTES)) {
        return Err("not enough free space to record".to_owned());
    }
    let mut encoder = match std::process::Command::new("ffmpeg")
        .args(args)
        .arg("-y")
        .arg(&output)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        // Its own process group: a terminal interrupt reaches only this process, which stops and
        // finishes the file, rather than ffmpeg ending early under the recording.
        .process_group(0)
        .spawn()
    {
        Ok(child) => EncoderChild { child, armed: true },
        Err(e) => {
            let _ = fs::remove_file(path);
            return Err(record::ffmpeg_spawn_error(&e));
        }
    };
    // Drained from the start, since an unread pipe would block ffmpeg. The tail names the cause
    // if the recording fails.
    let stderr_drain = match encoder.child.stderr.take() {
        Some(source) => drain_stderr(source).map_err(|e| format!("ffmpeg stderr: {e}"))?,
        None => return Err("ffmpeg stderr unavailable".to_owned()),
    };
    // A stop signal ends the recording through `stop`, as the indicator's Stop does; `signalled`
    // records that one did. The registrations last until ffmpeg has exited.
    let stop = Arc::new(AtomicBool::new(false));
    let signalled = Arc::new(AtomicBool::new(false));
    let signals = StopSignals::register(&stop, &signalled);
    let low_space = Arc::new(AtomicBool::new(false));
    // The modal selection is already closed.
    let recorded = (|| -> Result<record::Stats, String> {
        let stdin = encoder
            .child
            .stdin
            .take()
            .ok_or("ffmpeg stdin unavailable")?;
        let mut stdin = record::EncoderInput::new(stdin).map_err(|e| e.to_string())?;
        let indicator = notify::recording_indicator(Arc::clone(&stop));
        if indicator.is_none() {
            eprintln!("FlameWM: stop indicator unavailable; recording ends after {duration} s");
        }
        let watch = DiskWatch::start(dir.clone(), &stop, &low_space);
        let result = record::run(
            make_source,
            &mut stdin,
            fps,
            Duration::from_secs(duration),
            &stop,
        );
        if let Some(watch) = watch {
            watch.finish();
        }
        drop(stdin); // EOF lets ffmpeg finish the container.
        drop(indicator);
        result
    })();
    let status =
        record::finish_encoder(&mut encoder.child, recorded.is_ok()).map_err(|e| e.to_string());
    encoder.armed = false;
    if status.is_err() {
        // finish_encoder kills and waits before returning, but a failed wait there
        // propagates without reaping; retry once so dropping `encoder` cannot leave a
        // zombie. After a successful reap this is a cached, immediate no-op.
        let _ = encoder.child.kill();
        let _ = encoder.child.wait();
    }
    // ffmpeg has exited (reaped above or by finish_encoder), so its stderr is at EOF and the drain
    // has ended.
    let detail = stderr_drain.join().unwrap_or_default().last_error_line();
    drop(signals);
    let stopped = signalled.load(Ordering::Relaxed);
    let outcome = encoder_outcome(recorded, status, stopped, detail.as_deref());
    partial.keep = outcome.is_ok();
    if partial.keep && low_space.load(Ordering::Relaxed) {
        eprintln!(
            "FlameWM: recording saved; stopped with {} MiB free",
            MIN_FREE_BYTES / (1024 * 1024)
        );
    }
    outcome
}

/// Runs the annotation editor on a screencopy frame. The editor is an X11 client, so this needs
/// `XWayland`; the error says so instead of discarding the captured image. `None` means cancelled.
fn annotate_native(image: Image) -> Result<Option<Image>, String> {
    let (conn, screen) =
        x11rb::connect(None).map_err(|e| format!("annotation requires XWayland: {e}"))?;
    ui::annotate(&conn, screen, image)
}

/// Shows a failure as a desktop notification, since a keybinding run has no terminal to read the
/// error from, and passes the result on so the exit status is unchanged.
fn report<T>(what: &str, result: Result<T, String>) -> Result<T, String> {
    if let Err(error) = &result {
        notify::failed(what, error);
    }
    result
}

/// Encodes, saves, copies and announces one finished capture. Shared by the X11 and Wayland paths.
fn save_capture(o: Options, rect: capture::Rect, captured: capture::Image) -> Result<(), String> {
    let mut saved = None;
    if o.save {
        let path = o
            .output
            .map_or_else(|| default_output("png", &o.name_template, o.mode, rect), Ok)?;
        new_file(&path, |file| captured.write_png(file))?;
        println!("{}", path.display());
        saved = Some(path);
    }
    if o.copy {
        let temporary = saved.is_none();
        let temporary_path;
        let path = if let Some(p) = saved.as_ref() {
            p.as_path()
        } else {
            temporary_path = std::env::temp_dir().join(format!(
                "flamewm-clipboard-{}-{}.png",
                std::process::id(),
                flamewm_api::clock::unix_nanos()
            ));
            new_file(&temporary_path, |file| captured.write_png(file))?;
            &temporary_path
        };
        // The owner serves the PNG from its file, so the full-size pixels are dead weight while the
        // helper starts and is waited on. Free them before that wait.
        drop(captured);
        let owner = clipboard::spawn_owner(path, temporary);
        if temporary && owner.is_err() {
            // No helper will serve (and so remove) this file: do not leave the screenshot in the temp dir.
            let _ = std::fs::remove_file(path);
        }
        owner?;
        eprintln!("FlameWM: image copied to clipboard");
    } else {
        drop(captured);
    }
    // Free the full-size pixels before the notification opens its D-Bus connection.
    notify::captured(saved.as_deref(), o.copy);
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    if args.first().is_some_and(|s| s == "--portal") {
        return portal::serve();
    }
    if args.first().is_some_and(|s| s == "--serve-clipboard") {
        let path = args.get(1).ok_or("missing clipboard path")?;
        return clipboard::serve(
            Path::new(path),
            args.get(2).is_some_and(|s| s == "--temporary-clipboard"),
        );
    }
    if args.iter().any(|s| s == "--help" || s == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    let o = parse(args)?;
    let what = if o.record.is_some() {
        "Recording failed"
    } else {
        "Screenshot failed"
    };
    report(what, capture_or_record(o))
}

/// Runs one capture or recording once the arguments are parsed. `run` turns its failure into a
/// notification, so the X11 and Wayland paths and the recording path all report the same way.
fn capture_or_record(o: Options) -> Result<(), String> {
    // Full-output, region and window-mode captures use screencopy when available: the X11 root
    // never holds native Wayland windows. Recording probes once and crops screencopy frames when
    // the selection fits; X11 is used only when screencopy is unavailable (see --help).
    // The delay runs once, before the first capture attempt; the X11 fall-through must not repeat it.
    let mut delayed = false;
    // Set when the native attempt below found no screencopy, so the X11 path does not ask again.
    let mut screencopy_unavailable = false;
    // Region selection on a native Wayland client uses fullscreen surfaces on each output. Capture
    // before mapping them so the selection UI can never appear in the saved image. The X11 path
    // below remains available for X11 sessions, recording, and clients that reach the compositor
    // only through FLAMEWM_WAYLAND_DISPLAY: those take screencopy as the X11 overlay's backdrop.
    if o.record.is_none() && o.mode == Mode::Region && wayland::native_configured() {
        if o.delay > Duration::ZERO {
            std::thread::sleep(o.delay);
        }
        delayed = true;
        // The overlay runs on the capture's own connection, so no second connection is opened.
        let remembered = remembered_region(o.last_region);
        let picked = wayland::capture_desktop_then(o.cursor, |conn, desktop| {
            if let Some(root) =
                remembered.and_then(|stored| last_region::reusable(stored, desktop.grid))
            {
                return Ok(Some(outputs::root_to_px(desktop.grid, root)));
            }
            let prefill = remembered.and_then(|stored| last_region::prefill(stored, desktop.grid));
            selection_wayland::select(conn, &desktop.image, desktop.grid, prefill)
        })?;
        match picked {
            Some((desktop, selected)) => {
                let Some(rect) = selected? else {
                    eprintln!("FlameWM: screenshot cancelled");
                    return Ok(());
                };
                if o.last_region {
                    remember_region(rect, Some(desktop.grid), desktop.grid);
                }
                // `crop` consumes the full frame and releases its pixels into the cropped image.
                let captured = desktop.image.crop(rect)?;
                if o.annotate {
                    let Some(captured) = annotate_native(captured)? else {
                        return Ok(());
                    };
                    return save_capture(o, rect, captured);
                }
                return save_capture(o, rect, captured);
            }
            None => screencopy_unavailable = true,
        }
    }
    if o.record.is_none() && matches!(o.mode, Mode::Full | Mode::Screen) {
        if o.delay > Duration::ZERO {
            std::thread::sleep(o.delay);
        }
        delayed = true;
        let frame = match o.mode {
            Mode::Screen => {
                wayland::capture_selected(o.cursor, pointer_output)?.map(|selected| selected.image)
            }
            _ => wayland::capture_output(o.cursor)?,
        };
        if let Some(image) = frame {
            let rect = capture::Rect {
                x: 0,
                y: 0,
                w: image.width,
                h: image.height,
            };
            if o.annotate {
                let Some(annotated) = annotate_native(image)? else {
                    return Ok(());
                };
                return save_capture(o, rect, annotated);
            }
            return save_capture(o, rect, image);
        }
    }
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("X11 connection failed: {e}"))?;
    let backend = capture::X11Capture::new(&conn, screen);
    if !delayed && o.delay > Duration::ZERO {
        std::thread::sleep(o.delay);
    }
    let (rect, full_image, from_screencopy, grid) = match selection(
        &conn,
        screen,
        o.mode,
        o.cursor,
        &backend,
        screencopy_unavailable,
        remembered_region(o.last_region),
    ) {
        Ok(found) => found,
        Err(e) if e == "cancelled" => {
            eprintln!("FlameWM: screenshot cancelled");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if o.last_region {
        let root = capture::root_bounds(&conn, screen);
        remember_region(rect, grid, last_region::layout_of(grid, root));
    }
    if let Some(duration) = o.record {
        drop(full_image);
        // No --output means the default MP4 name, so an absent output counts as MP4.
        let mp4 = o
            .output
            .as_deref()
            .is_none_or(|p| p.extension().and_then(|s| s.to_str()) == Some("mp4"));
        // One probe fixes the output geometry for the whole recording. Only an absent screencopy
        // protocol falls back to the X11 root; a refused or failed screencopy (for example a locked
        // session) aborts before any frame is written, because the root would expose hidden windows.
        // Screencopy reads one output at a time, so the probe takes every output the region
        // touches. One output records its own pixels; several are joined on each frame at the
        // densest scale. The X11 root path already has root pixels.
        let root = grid.map_or(rect, |grid| outputs::px_to_root(grid, rect));
        let probe = match wayland::decide(wayland::probe_region(root)) {
            wayland::Decision::Captured(probe) => Some(probe),
            wayland::Decision::Fallback => None,
            wayland::Decision::Refuse(error) => {
                return Err(format!(
                    "recording refused, no X11 root fallback after screencopy failed: {error}"
                ));
            }
        };
        let rect = probe
            .as_ref()
            .map_or(root, |probe| outputs::root_to_px(probe.grid, root));
        // libx264 with yuv420p needs even sides; only the MP4 arm of encoder_args uses it. The trim
        // runs after the mapping above: a mixed-scale desktop can map an even region onto an
        // odd-sized output. It comes before the name and the frame source, so both agree on size.
        let rect = if mp4 {
            region::even_sides(rect).ok_or("recording region is too small for MP4")?
        } else {
            rect
        };
        let path = o
            .output
            .map_or_else(|| default_output("mp4", &o.name_template, o.mode, rect), Ok)?;
        let make_source = record::frames(rect, probe)?;
        let stats = record_video(
            rect,
            duration,
            o.fps,
            &path,
            o.audio_source.as_deref(),
            make_source,
        )?;
        // `None` after a stop-signal writer failure: its error already explained the stop.
        if let Some(stats) = stats {
            eprintln!(
                "FlameWM: {} frames written, {} captured, {} dropped{}",
                stats.written,
                stats.captured,
                stats.dropped,
                if stats.truncated {
                    "; final frame truncated"
                } else {
                    ""
                }
            );
        }
        println!("{}", path.display());
        return Ok(());
    }
    let mut captured = if let Some(full) = full_image {
        full.crop(rect)?
    } else {
        backend.capture(rect)?
    };
    // The capture is in our memory now; release the shared-memory segment before encoding.
    backend.finish();
    // The pointer is optional: a failed XFixes readback is reported once and the image is saved
    // without it, so a broken cursor extension cannot abort an otherwise valid capture.
    if draws_pointer(o.cursor, from_screencopy)
        && let Err(error) = capture::blend_cursor(&conn, &mut captured, rect)
    {
        eprintln!("FlameWM: cursor unavailable; continuing without pointer: {error}");
    }
    let captured = if o.annotate {
        let Some(annotated) = ui::annotate(&conn, screen, captured)? else {
            return Ok(());
        };
        annotated
    } else {
        captured
    };
    save_capture(o, rect, captured)
}

fn main() {
    install_screenshot_panic_hook();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args) {
        eprintln!("flamewm-screenshot: {error}");
        std::process::exit(1);
    }
}

/// Install the shared panic hook at the canonical session log path, like the WM and shell
/// binaries do. A panic in a portal/capture worker then leaves a `panic` record in the log
/// even though this helper is not a supervised session role.
fn install_screenshot_panic_hook() {
    let fallback = fallback_log_path(getuid().as_raw());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    install_panic_hook_at(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
}

fn install_panic_hook_at(
    xdg_state_home: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    fallback: &Path,
) {
    install_panic_hook(session_log_path(xdg_state_home, home, fallback));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_panic_hook_records_to_resolved_session_log() {
        let dir = std::env::temp_dir().join(format!("flamewm-shot-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let log = dir.join("session.log");
        install_panic_hook_at(None, None, &log);
        assert!(
            std::panic::catch_unwind(|| panic!("screenshot hook boom")).is_err(),
            "the caught panic must reach the installed hook"
        );
        let contents = std::fs::read_to_string(&log).expect("panic record file");
        assert!(contents.contains("code=panic"), "{contents}");
        assert!(
            contents.contains("cause=\"screenshot hook boom\""),
            "{contents}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_save_requires_clipboard() {
        assert!(parse(&["--no-save".into()]).is_err());
        assert!(parse(&["--no-save".into(), "--copy".into()]).is_ok());
    }
    #[test]
    fn invalid_delay_is_rejected() {
        for value in ["-1", "NaN", "100", "Infinity"] {
            assert!(parse(&["--delay".into(), value.into()]).is_err());
        }
    }
    #[test]
    fn recording_does_not_silently_create_screenshots() {
        assert!(parse(&["--record".into(), "10".into(), "--copy".into()]).is_err());
        assert_eq!(
            parse(&["--record".into(), "15".into()]).unwrap().record,
            Some(15)
        );
    }

    #[test]
    fn recording_formats_and_audio_are_validated() {
        for ext in ["mp4", "webm", "gif"] {
            assert!(
                parse(&[
                    "--record".into(),
                    "1".into(),
                    "--output".into(),
                    format!("out.{ext}")
                ])
                .is_ok()
            );
        }
        assert!(parse(&["--audio-source".into(), "monitor".into()]).is_err());
        assert!(
            parse(&[
                "--record".into(),
                "1".into(),
                "--audio-source".into(),
                "monitor".into(),
                "--output".into(),
                "out.gif".into()
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--record".into(),
                "1".into(),
                "--output".into(),
                "out.avi".into()
            ])
            .is_err()
        );
    }

    #[test]
    fn name_template_expands_capture_metadata() {
        let options = parse(&[
            "--window".into(),
            "--name-template".into(),
            "Capture-{mode}-{width}x{height}-{timestamp}-{nanos}".into(),
        ])
        .unwrap();
        let rect = Rect {
            x: 10,
            y: 20,
            w: 2560,
            h: 1440,
        };
        assert_eq!(
            render_name(
                &options.name_template,
                options.mode,
                rect,
                "png",
                1_700_000_000,
                42,
            )
            .unwrap(),
            "Capture-window-2560x1440-1700000000-000000042.png"
        );
    }

    #[test]
    fn name_template_rejects_paths_and_unknown_placeholders() {
        let rect = Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        for template in ["../escape", "nested/name", "{unknown}", ".."] {
            assert!(render_name(template, Mode::Full, rect, "png", 1, 0).is_err());
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-shot-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn new_file_creates_missing_directories_and_never_overwrites() {
        let dir = scratch("create");
        let path = dir.join("missing/nested/shot.png");
        new_file(&path, |file| {
            file.write_all(b"one").map_err(|e| e.to_string())
        })
        .expect("creates parents");
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let again = new_file(&path, |_| panic!("must not write an existing file")).unwrap_err();
        assert!(again.contains("shot.png"), "{again}");
        assert_eq!(
            fs::read(&path).unwrap(),
            b"one",
            "existing capture must survive"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_new_creates_a_missing_parent_and_then_refuses_the_same_name() {
        let dir = scratch("open-new");
        let path = dir.join("a/b/own.png");
        drop(open_new(&path).expect("creates parents"));
        assert!(path.is_file());
        assert!(open_new(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_file_reports_a_parent_that_is_not_a_directory() {
        let dir = scratch("blocked");
        let blocker = dir.join("not-a-dir");
        fs::write(&blocker, b"file").unwrap();
        let error = new_file(&blocker.join("shot.png"), |_| Ok(())).unwrap_err();
        assert!(error.contains("not-a-dir"), "{error}");
        assert_eq!(fs::read(&blocker).unwrap(), b"file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_file_removes_a_partial_encode() {
        let dir = scratch("partial");
        let path = dir.join("shot.png");
        let error = new_file(&path, |file| {
            file.write_all(b"partial").map_err(|e| e.to_string())?;
            Err("encode failed".into())
        })
        .unwrap_err();
        assert!(error.contains("encode failed"), "{error}");
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_output_guard_removes_claimed_file_on_unwind_and_keeps_success() {
        let dir = scratch("partial-guard");
        let failed = dir.join("failed.mp4");
        fs::write(&failed, b"partial").unwrap();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _partial = PartialOutput {
                path: &failed,
                keep: false,
            };
            panic!("encoder crashed");
        }));
        assert!(unwound.is_err());
        assert!(
            !failed.exists(),
            "a panicking recording must not leave a partial file"
        );

        let kept = dir.join("kept.mp4");
        fs::write(&kept, b"done").unwrap();
        drop(PartialOutput {
            path: &kept,
            keep: true,
        });
        assert_eq!(fs::read(&kept).unwrap(), b"done");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_dir_resolver_follows_xdg_config_changes_on_fresh_resolution() {
        let dir = scratch("xdg");
        let home = dir.join("home");
        let config = dir.join("config");
        fs::create_dir_all(&config).unwrap();
        let user_dirs = config.join("user-dirs.dirs");
        let resolve = || pictures_dir_from(Some(home.as_os_str()), Some(config.as_os_str()));

        fs::write(&user_dirs, "XDG_PICTURES_DIR=\"$HOME/My Pics\"\n").unwrap();
        assert_eq!(resolve(), home.join("My Pics/Screenshots"));
        fs::write(&user_dirs, "XDG_PICTURES_DIR=\"../escape\"\n").unwrap();
        assert_eq!(resolve(), home.join("Pictures/Screenshots"));
        fs::write(&user_dirs, "XDG_PICTURES_DIR=\"/srv/shots\"\n").unwrap();
        assert_eq!(resolve(), PathBuf::from("/srv/shots/Screenshots"));
        fs::write(&user_dirs, "XDG_PICTURES_DIR=\"$(touch /tmp/pwned)\"\n").unwrap();
        assert_eq!(resolve(), home.join("Pictures/Screenshots"));
        // `$HOME//x` must stay under home: a leading slash must not make join replace home.
        fs::write(&user_dirs, "XDG_PICTURES_DIR=\"$HOME//Shots\"\n").unwrap();
        assert_eq!(resolve(), home.join("Shots/Screenshots"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_dir_is_resolved_once_per_process() {
        assert!(std::ptr::eq(pictures_dir(), pictures_dir()));
    }

    #[test]
    fn a_cached_directory_is_not_created_again() {
        let parent = scratch("cached");
        let dir = parent.join("shots");
        let mut created = HashSet::new();
        ensure_dir(&dir, &mut created).expect("first save creates the parent");
        assert!(dir.is_dir());
        assert_eq!(created.len(), 1);

        fs::remove_dir(&dir).expect("test removes the cached directory");
        ensure_dir(&dir, &mut created).expect("repeat save uses the cache");
        assert!(!dir.exists(), "a cached parent must not be recreated");
        assert_eq!(created.len(), 1);
        let _ = fs::remove_dir_all(&parent);
    }

    #[test]
    fn repeated_saves_share_a_parent_and_custom_output_still_works() {
        let dir = scratch("saves");
        let shots = dir.join("Screenshots");
        for name in ["first.png", "second.png"] {
            new_file(&shots.join(name), |file| {
                file.write_all(name.as_bytes()).map_err(|e| e.to_string())
            })
            .expect("save");
        }
        assert!(
            created_dirs().lock().expect("cache lock").contains(&shots),
            "the pictures parent must be cached after the first save"
        );

        let first = shots.join("first.png");
        let error = new_file(&first, |file| {
            file.write_all(b"overwrite").map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert!(error.contains("first.png"), "{error}");
        assert_eq!(fs::read(&first).unwrap(), b"first.png");

        let custom = dir.join("custom/nested/clip.png");
        let options = parse(&["--output".into(), custom.to_string_lossy().into_owned()]).unwrap();
        assert!(options.save);
        assert_eq!(options.output.as_deref(), Some(custom.as_path()));
        new_file(options.output.as_ref().unwrap(), |file| {
            file.write_all(b"custom").map_err(|e| e.to_string())
        })
        .expect("custom path");
        assert_eq!(fs::read(&custom).unwrap(), b"custom");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pointer_is_blended_only_for_x11_root_pixels() {
        assert!(
            draws_pointer(true, false),
            "X11 root capture keeps the pointer"
        );
        assert!(
            !draws_pointer(true, true),
            "screencopy pixels are output-local"
        );
        assert!(!draws_pointer(false, false), "no --cursor, no pointer");
        assert!(!draws_pointer(false, true));
    }

    #[test]
    fn claim_output_refuses_a_preexisting_file_and_leaves_it_untouched() {
        let dir = scratch("claim");
        let existing = dir.join("foreign.mp4");
        fs::write(&existing, b"someone else's clip").unwrap();
        let error = claim_output(&existing).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(&existing).unwrap(), b"someone else's clip");

        let fresh = dir.join("new/own.mp4");
        claim_output(&fresh).expect("fresh claim");
        assert_eq!(fs::read(&fresh).unwrap().len(), 0);
        let mode = fs::metadata(&fresh).unwrap().permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_video_never_removes_a_preexisting_file() {
        let dir = scratch("record-exists");
        let existing = dir.join("clip.webm");
        fs::write(&existing, b"keep me").unwrap();
        let rect = Rect {
            x: 0,
            y: 0,
            w: 8,
            h: 8,
        };
        let error = record_video(rect, 1, 10, &existing, None, || {
            Err("source must not be opened for an existing file".to_string())
        })
        .unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoder_exit_explains_a_writer_error_but_not_our_own_kill() {
        fn writer_error() -> Result<record::Stats, String> {
            Err("encoder write failed: Broken pipe".to_owned())
        }
        // Raw wait status: an exit code sits in the high byte, a bare signal number is a kill.
        let exited_one = std::process::ExitStatus::from_raw(1 << 8);
        let killed = std::process::ExitStatus::from_raw(9);
        let clean = std::process::ExitStatus::from_raw(0);
        assert_eq!(
            encoder_outcome(writer_error(), Ok(exited_one), false, None),
            Err("encoder write failed: Broken pipe; ffmpeg exited exit status: 1".to_owned())
        );
        assert_eq!(
            encoder_outcome(writer_error(), Ok(killed), false, None),
            writer_error().map(Some)
        );
        assert_eq!(
            encoder_outcome(writer_error(), Err("wait failed".to_owned()), false, None),
            writer_error().map(Some)
        );
        assert_eq!(
            encoder_outcome(Ok(record::Stats::default()), Ok(exited_one), false, None),
            Err("recording failed: ffmpeg exited exit status: 1".to_owned())
        );
        assert_eq!(
            encoder_outcome(Ok(record::Stats::default()), Ok(clean), false, None),
            Ok(Some(record::Stats::default()))
        );
    }

    #[test]
    fn encoder_failure_quotes_ffmpeg_own_error_line() {
        let exited_one = std::process::ExitStatus::from_raw(1 << 8);
        let detail = Some("[out] No space left on device");
        assert_eq!(
            encoder_outcome(
                Err("encoder write failed: Broken pipe".to_owned()),
                Ok(exited_one),
                false,
                detail
            ),
            Err(
                "encoder write failed: Broken pipe; ffmpeg exited exit status: 1: \
                 [out] No space left on device"
                    .to_owned()
            )
        );
        assert_eq!(
            encoder_outcome(Ok(record::Stats::default()), Ok(exited_one), false, detail),
            Err(
                "recording failed: ffmpeg exited exit status: 1: [out] No space left on device"
                    .to_owned()
            )
        );
    }

    #[test]
    fn stop_signal_keeps_the_file_when_ffmpeg_closed_its_input() {
        fn writer_error() -> Result<record::Stats, String> {
            Err("encoder write failed: Broken pipe".to_owned())
        }
        let exited_one = std::process::ExitStatus::from_raw(1 << 8);
        let clean = std::process::ExitStatus::from_raw(0);
        // A stop keeps the file, and its counts are unknown: `None`, never a zero count.
        assert_eq!(
            encoder_outcome(writer_error(), Ok(clean), true, None),
            Ok(None)
        );
        assert_eq!(
            encoder_outcome(writer_error(), Ok(exited_one), true, None),
            Ok(None)
        );
        assert_eq!(
            encoder_outcome(writer_error(), Err("wait failed".to_owned()), true, None),
            writer_error().map(Some)
        );
    }

    #[test]
    fn stop_signals_are_interrupt_termination_and_hangup() {
        assert_eq!(stop_signals(), [SIGINT, SIGTERM, SIGHUP]);
    }

    #[test]
    fn free_space_threshold_is_exact_and_unknown_block_size_is_not_zero() {
        assert!(!space_low(MIN_FREE_BYTES, MIN_FREE_BYTES));
        assert!(space_low(MIN_FREE_BYTES - 1, MIN_FREE_BYTES));
        assert_eq!(free_bytes(10, 0), None);
        assert_eq!(free_bytes(10, 4096), Some(40960));
        assert_eq!(free_bytes(u64::MAX, 4096), Some(u64::MAX));
    }

    #[test]
    fn region_outside_capture_is_an_error_not_a_blank_image() {
        let image = Image {
            width: 4,
            height: 4,
            rgba: vec![0; 4 * 4 * 4],
            captured_at: std::time::Instant::now(),
        };
        let outside = Rect {
            x: 10,
            y: 10,
            w: 3,
            h: 3,
        };
        assert!(image.clone().crop(outside).is_err());
    }
}
