//! `flamewm-terminal [--working-directory DIR] [-e CMD [ARGS...]]`. Without `-e` the user's shell starts.
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::{ControlClient, ControlSignal, ControlSignalClient, IFACE_SETTINGS};
use flamewm_dbus_reactor::BusKind;
use flamewm_ui_x11::{
    UiControllerEvent, UiKeyPhase, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity,
    decode_document, run_with_controller_events_role_and_two_readable_fds,
};

use flamewm_terminal::app::App;
use flamewm_terminal::pty::Launch;
use flamewm_terminal::session::SessionEvent;
use flamewm_terminal::settings_cache;
use flamewm_terminal::store::{self, ThemeStore};
use flamewm_terminal::theme;
use flamewm_terminal::wake::{self, ALL_TABS_CLOSED};

/// Compiled UI per pool tier, smallest first (see `pool.rs`). A window keeps the tier its grid needs.
const UI: [&[u8]; 5] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-terminal-0.rwr")),
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-terminal-1.rwr")),
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-terminal-2.rwr")),
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-terminal-3.rwr")),
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-terminal-4.rwr")),
];
const _: () = assert!(UI.len() == flamewm_terminal::pool::TIERS.len());
const DEFAULT_WINDOW: (u32, u32) = (880, 540);

/// Swaps the window's document when the pool tier the layout now needs differs from the one shown. Shared by the
/// configure path and the wake path, which both lay out the window (see `App::window_resized`).
macro_rules! sync_tier {
    ($app:expr, $document:expr, $shown:expr) => {
        if $app.pool_tier != $shown.get() {
            // A replacement document starts with no projection: every node is written again.
            $shown.set($app.pool_tier);
            $document.replace_document(decode_document(UI[$shown.get()])?);
            $app.ui = Default::default();
        }
    };
}

pub fn main() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some("--flamefetch-shell") {
        let shell = arguments.next().unwrap_or_else(|| "/bin/sh".into());
        flamewm_terminal::fetch::exec_shell(&shell, &arguments.collect::<Vec<_>>());
    }
    if let Err(error) = run()
        && error != ALL_TABS_CLOSED
    {
        eprintln!("flamewm-terminal: {error}");
        std::process::exit(1);
    }
}

struct Options {
    working_directory: Option<PathBuf>,
    command: Option<Launch>,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut options = Options {
        working_directory: None,
        command: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "FlameWM Terminal — usage: flamewm-terminal [--working-directory DIR] [-e CMD [ARGS...]]"
                );
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("flamewm-terminal {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--working-directory" => {
                let dir = args.next().ok_or("--working-directory needs a directory")?;
                options.working_directory = Some(PathBuf::from(dir));
            }
            "-e" | "--command" => {
                let program = args.next().ok_or("-e needs a command")?;
                options.command = Some(Launch {
                    program,
                    args: args.by_ref().collect(),
                    cwd: None,
                });
                break;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Some(options))
}

fn run() -> Result<(), String> {
    let Some(options) = parse_args(std::env::args().skip(1))? else {
        return Ok(());
    };
    flamewm_profiler::init_process("flamewm-terminal");
    // Pre-window phases are timed under FLAMEWM_PROFILE=1 (no cost otherwise); `to_window` is the total before the
    // window loop takes over.
    let started = Instant::now();
    // One-shot: startup's font and config temporaries stay free-but-resident in the malloc arena.
    // A single sleeping thread hands them back; no periodic wake is added.
    // Both threads are best-effort: a refused spawn keeps the terminal running, it only forgoes
    // the one-time heap trim or the profiling window.
    let _ = std::thread::Builder::new()
        .name("flamewm-terminal-trim".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(10));
            flamewm_ui_x11::release_free_heap();
        });
    if flamewm_profiler::enabled() {
        // No reactor timer here: a plain thread drains the span window every interval, as the explorer does.
        let interval = Duration::from_secs(flamewm_profiler::profile_interval_secs());
        let _ = std::thread::Builder::new()
            .name("flamewm-terminal-profile".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);
                    let _ = flamewm_profiler::report_window();
                }
            });
    }
    let cwd = options
        .working_directory
        .map(|dir| fs::canonicalize(&dir).map_err(|error| format!("{}: {error}", dir.display())))
        .transpose()?;
    let config_dir = store::config_dir();
    let config_path = config_dir.join("terminal.toml");
    let config = {
        let _span = flamewm_profiler::start("terminal.startup.config");
        store::load_config(&config_path)
    };
    let store = ThemeStore::new(config_dir.join("themes"));
    let (events_tx, events) = mpsc::channel::<SessionEvent>();
    let (mut reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    // First paint never waits on the desktop: it uses the last-known snapshot (or defaults on a first run). The live
    // `GetSettings` answer arrives on a worker thread and is applied from the wake socket.
    let (snapshot, settings_rx, live_settings) = {
        let _span = flamewm_profiler::start("terminal.startup.settings_cache");
        let cache_path = settings_cache::cache_path();
        let cached = cache_path.as_deref().and_then(settings_cache::load);
        let snapshot = cached.clone();
        let (settings_tx, settings_rx) = mpsc::channel::<SettingsSnapshot>();
        let live_settings = Arc::new(Mutex::new(None::<SettingsSnapshot>));
        let settings_wake = writer.try_clone().map_err(|error| error.to_string())?;
        spawn_settings_fetch(
            cache_path,
            cached,
            settings_tx,
            Arc::clone(&live_settings),
            settings_wake,
        );
        (snapshot, settings_rx, live_settings)
    };
    // Compute the backdrop before the snapshot moves into the app, so no owned snapshot is cloned.
    let (root, backdrop) = {
        let _span = flamewm_profiler::start("terminal.startup.backdrop");
        let root = flamewm_api::paths::workspace_packaged_root();
        let backdrop = backdrop_for(snapshot.as_ref(), &root, config.background_opacity);
        flamewm_terminal::settings::prewarm_mono_fonts();
        (root, backdrop)
    };
    let mut app = {
        let _span = flamewm_profiler::start("terminal.startup.app_new");
        App::new(
            config,
            config_path,
            store,
            snapshot,
            root,
            events_tx,
            writer,
            DEFAULT_WINDOW,
            None,
        )
    };
    let normal_shell = options.command.is_none();
    let launch = options.command.unwrap_or_else(|| Launch::shell(cwd));
    let launch = if normal_shell && flamewm_terminal::fetch::startup_enabled() {
        if let Ok(exe) = std::env::current_exe() {
            let mut args = vec!["--flamefetch-shell".to_owned(), launch.program];
            args.extend(launch.args);
            Launch {
                program: exe.to_string_lossy().into_owned(),
                args,
                cwd: launch.cwd,
            }
        } else {
            launch
        }
    } else {
        launch
    };
    {
        let _span = flamewm_profiler::start("terminal.startup.open_tab");
        app.open_tab(launch)?;
    }
    // The system clipboard is not connected here: it is a second X connection, so it connects on the first copy or
    // paste (`ensure_clipboard` in app/selection.rs) instead of before first paint.
    // The pool tier the window's document was built with. Both loop callbacks swap the document when a layout needs another.
    let tier = Rc::new(std::cell::Cell::new(app.pool_tier));
    let mut doc = {
        let _span = flamewm_profiler::start("terminal.startup.decode");
        // Files dragged onto the window are pasted at the prompt (see `drop_target`).
        let doc = decode_document(UI[tier.get()])?.with_file_drop_target();
        match backdrop {
            Some(spec) => doc.with_window_backdrop(spec),
            None => doc,
        }
    };
    {
        let _span = flamewm_profiler::start("terminal.startup.project");
        app.project(&mut doc)?;
    }
    flamewm_profiler::record_elapsed("terminal.startup.to_window", started.elapsed());
    let app = Rc::new(RefCell::new(app));
    let event_app = Rc::clone(&app);
    let wake_app = Rc::clone(&app);
    let event_tier = Rc::clone(&tier);
    let wake_tier = Rc::clone(&tier);
    let fd = reader.as_raw_fd();
    // Output keeps parsing while the window is fully obscured, but nothing it changes can be seen, so the frame is
    // projected once when the window is uncovered instead of on every burst.
    let visible = Rc::new(std::cell::Cell::new(true));
    let event_visible = Rc::clone(&visible);
    let wake_visible = Rc::clone(&visible);
    // Live settings arrive from the settings worker, which owns the bus connection (see `settings_worker`).
    let wake_live = Arc::clone(&live_settings);
    // Output pulled off the session channel and held per tab between wakes, so one tab's flood cannot starve others.
    let wake_backlog = Rc::new(RefCell::new(wake::OutputBacklog::default()));
    let event_backlog = Rc::clone(&wake_backlog);
    let exit_app = Rc::clone(&app);
    let result = run_with_controller_events_role_and_two_readable_fds(
        doc,
        UiWindowConfig {
            width: DEFAULT_WINDOW.0,
            height: DEFAULT_WINDOW.1,
            x: 80,
            y: 60,
            title: "FlameWM Terminal".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-terminal".to_owned(),
                class: "flamewm-terminal".to_owned(),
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
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        return UiWakeDrain::Keep;
                    }
                    // A signal interrupting the read is not the end of the wake source: retiring it would stop every
                    // output and settings wake for the rest of the session.
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return UiWakeDrain::Retire,
                }
            }
        },
        None,
        move |event, document| {
            let mut app = event_app.borrow_mut();
            let changed = match event {
                UiControllerEvent::Action(action) => app.pointer(action),
                UiControllerEvent::Key(key) => {
                    // A release changes no state (`App::key` ignores it), so it must not request a frame.
                    let pressed = key.phase == UiKeyPhase::Press;
                    app.key(key);
                    pressed
                }
                UiControllerEvent::Resized { width, height } => {
                    // A configure that keeps the size moves nothing, so it asks for no frame. A held size lays out
                    // from the wake path once per frame, which also projects it.
                    app.window_resized(*width, *height)
                }
                UiControllerEvent::Drag(drag) => app.drag(drag),
                UiControllerEvent::FocusLost => app.focus_lost(),
                UiControllerEvent::FocusGained => false,
                UiControllerEvent::Visibility { obscured } => {
                    let shown = !*obscured;
                    let was = event_visible.replace(shown);
                    shown && !was
                }
            };
            // Keys, font and tab changes can move the pool tier through `set_window` too, so every event checks it
            // before the frame is projected into the document.
            sync_tier!(app, document, event_tier);
            // The title follows the focused pane's foreground job, so it is checked on every event, visible or not.
            if let Some(title) = app.take_window_title() {
                document.window_title(&title);
            }
            if changed && event_visible.get() {
                if app.presentation_held(Instant::now()) {
                    // Inside a synchronized-output window the frame waits; the window's end wakes the loop to commit.
                    event_backlog.borrow_mut().defer();
                    return Ok(());
                }
                // Any frame projected here, including the one an uncover asks for, shows every event applied so far.
                // Recording it keeps a flood's frame pacing from painting again within the same frame.
                event_backlog.borrow_mut().projected();
                app.project(document)
            } else {
                Ok(())
            }
        },
        move |document| {
            let mut app = wake_app.borrow_mut();
            let mut settings_changed = false;
            if let Ok(snapshot) = settings_rx.try_recv() {
                settings_changed |= apply_settings(&mut app, snapshot);
            }
            if let Some(snapshot) = wake_live.lock().ok().and_then(|mut slot| slot.take()) {
                settings_changed |= apply_settings(&mut app, snapshot);
            }
            if settings_changed {
                // The window backdrop is fixed at creation; a changed snapshot re-requests it. An equal
                // spec is a no-op in the window loop, so this repaints only when the backdrop changes.
                document.request_window_backdrop(backdrop_for(
                    app.snapshot.as_ref(),
                    &app.packaged_root,
                    app.config.background_opacity,
                ));
            }
            let _wake = flamewm_profiler::start("terminal.wake");
            // A held window size lays out here once a frame has passed; the timer from `window_resized` wakes this path.
            let window_changed = app.flush_window_layout();
            sync_tier!(app, document, wake_tier);
            // ARK extractions that finished since the last wake are pasted here, on the UI thread.
            let drops_changed = app.poll_ark_drops();
            let mut backlog = wake_backlog.borrow_mut();
            let committed = wake::drain_and_commit(
                &mut app,
                &mut backlog,
                &events,
                settings_changed || drops_changed || window_changed,
                |app| {
                    if !wake_visible.get() {
                        return Ok(());
                    }
                    let _project = flamewm_profiler::start("terminal.project");
                    app.project(document)
                },
            );
            // Program output (a `cd` and its new prompt, an OSC title) arrives on this path.
            if let Some(title) = app.take_window_title() {
                document.window_title(&title);
            }
            committed
        },
    );
    // The window loop has returned, so no borrow of the app is live: drop folders go before the process exits.
    exit_app.borrow_mut().remove_ark_drop_dirs();
    result
}

/// Startup fetches `GetSettings` off the main thread, in short attempts within a bounded budget.
const SETTINGS_ATTEMPT: Duration = Duration::from_millis(300);
const SETTINGS_BUDGET: Duration = Duration::from_millis(2_000);
const SETTINGS_RETRY_PAUSE: Duration = Duration::from_millis(100);

/// Session-bus settings worker: subscribes to settings changes, fetches the live snapshot, then forwards
/// every later change through `live` and the wake socket until the bus connection goes away. Subscribing
/// first means a change made during the fetch waits on the bus socket, not lost. A changed startup
/// snapshot is persisted to the cache; an unchanged one is only sent (the UI loop skips the repaint).
fn settings_worker(
    cache_path: Option<PathBuf>,
    cached: Option<SettingsSnapshot>,
    tx: Sender<SettingsSnapshot>,
    live: Arc<Mutex<Option<SettingsSnapshot>>>,
    mut wake: UnixStream,
) {
    let signals = ControlSignalClient::connect_session_scoped(Some(IFACE_SETTINGS)).ok();
    if let Some(snapshot) = initial_settings() {
        if let Some(path) = cache_path.as_deref()
            && cached.as_ref() != Some(&snapshot)
        {
            let _ = settings_cache::store(path, &snapshot);
        }
        if tx.send(snapshot).is_ok() {
            let _ = wake.write(&[1]);
        }
    }
    let Some(signals) = signals else {
        return;
    };
    let fd = signals.watch().fd;
    while wait_readable(fd) {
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
            let _ = wake.write(&[1]);
        }
        // A dead bus connection can stay readable; stop here rather than poll it again at once.
        if !signals.is_connected() {
            return;
        }
    }
}

/// Blocks until `fd` is readable or hung up. False when the wait fails for good.
fn wait_readable(fd: RawFd) -> bool {
    // The caller keeps the bus connection that owns `fd` alive for the whole wait.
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

/// Runs `settings_worker` on its own thread. A refused thread keeps the cached/default palette: the terminal must still open.
fn spawn_settings_fetch(
    cache_path: Option<PathBuf>,
    cached: Option<SettingsSnapshot>,
    tx: Sender<SettingsSnapshot>,
    live: Arc<Mutex<Option<SettingsSnapshot>>>,
    wake: UnixStream,
) {
    let spawned = std::thread::Builder::new()
        .name("flamewm-terminal-settings".into())
        .spawn(move || settings_worker(cache_path, cached, tx, live, wake));
    if spawned.is_err() {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            eprintln!(
                "flamewm-terminal: settings worker could not start; cached theme stays in use"
            );
        }
    }
}

/// The window backdrop for a settings snapshot: `None` when there is no snapshot or the window is opaque.
fn backdrop_for(
    snapshot: Option<&SettingsSnapshot>,
    packaged_root: &Path,
    opacity: u8,
) -> Option<flamewm_ui_x11::backdrop::WindowBackdrop> {
    snapshot.and_then(|s| theme::window_backdrop(s, packaged_root, opacity))
}

/// Whether `next` changes any value the view reads. A snapshot with the same values (a new revision only) is not a
/// change, so an unchanged live answer does not repaint the terminal.
fn settings_differ(current: Option<&SettingsSnapshot>, next: &SettingsSnapshot) -> bool {
    current.map(|current| &current.values) != Some(&next.values)
}

/// Installs a snapshot. Returns whether the palette inputs changed, so the caller repaints only then.
fn apply_settings(app: &mut App, snapshot: SettingsSnapshot) -> bool {
    let changed = settings_differ(app.snapshot.as_ref(), &snapshot);
    app.snapshot = Some(snapshot);
    if changed {
        app.reload_themes();
    }
    changed
}

fn initial_settings() -> Option<SettingsSnapshot> {
    let deadline = Instant::now() + SETTINGS_BUDGET;
    // Each failed attempt opens a fresh bus connection and waits up to
    // `SETTINGS_ATTEMPT`; widen the pause between attempts instead of retrying
    // on a fixed 100 ms tick for the whole budget.
    let mut pause = SETTINGS_RETRY_PAUSE;
    loop {
        // A fresh connection per attempt, so a late reply to an abandoned call cannot be read as the next answer.
        let client = ControlClient::connect(BusKind::Session).ok()?;
        match client.call_with_timeout(&ControlRequest::GetSettings, SETTINGS_ATTEMPT) {
            Ok(ControlResponse::Settings(snapshot)) => return Some(snapshot),
            _ if Instant::now() >= deadline => return None,
            _ => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(500));
            }
        }
    }
}

#[cfg(test)]
mod settings_apply_tests {
    use flamewm_api::settings::SettingValue;

    use super::*;

    #[test]
    fn same_values_under_a_new_revision_do_not_repaint() {
        let mut current = SettingsSnapshot::new(1);
        current.values.insert("accent".into(), SettingValue::Rgb(1));
        let mut next = current.clone();
        next.revision = 2;
        assert!(!settings_differ(Some(&current), &next));
    }

    #[test]
    fn an_equal_snapshot_requests_an_equal_backdrop_and_a_blur_change_a_new_one() {
        let root = Path::new("/share");
        let mut current = SettingsSnapshot::new(1);
        // Glass opt-in: a blur change only makes a new backdrop when the surface is translucent.
        current
            .values
            .insert("reduceTransparency".into(), SettingValue::Boolean(false));
        current
            .values
            .insert("wallpaper".into(), SettingValue::Text("/w.png".into()));
        current
            .values
            .insert("surfaceBlurPercent".into(), SettingValue::Percent(40));
        let mut same = current.clone();
        same.revision = 2;
        let mut blurrier = current.clone();
        blurrier
            .values
            .insert("surfaceBlurPercent".into(), SettingValue::Percent(60));
        let before = backdrop_for(Some(&current), root, 80);
        assert!(before.is_some());
        assert_eq!(before, backdrop_for(Some(&same), root, 80));
        assert_ne!(before, backdrop_for(Some(&blurrier), root, 80));
        assert_eq!(backdrop_for(Some(&current), root, 100), None);
        assert_eq!(backdrop_for(None, root, 80), None);
    }

    #[test]
    fn a_changed_value_or_a_first_arrival_repaints() {
        let mut current = SettingsSnapshot::new(1);
        current.values.insert("accent".into(), SettingValue::Rgb(1));
        let mut next = current.clone();
        next.values.insert("accent".into(), SettingValue::Rgb(2));
        assert!(settings_differ(Some(&current), &next));
        assert!(settings_differ(None, &next));
    }
}
