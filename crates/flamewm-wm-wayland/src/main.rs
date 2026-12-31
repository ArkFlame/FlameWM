//! `FlameWM` Wayland compositor: nested under a host session via the winit backend, or on a tty via
//! the `drm` backend (cargo feature `drm`), with `XWayland`.
//!
//! Environment:
//! - `FLAMEWM_WAYLAND_BACKEND` (`drm`/`native` or `winit`/`nested`): backend choice. When unset, a
//!   build with the `drm` feature runs the native backend and every other build runs nested. The
//!   choice never comes from `DISPLAY`/`WAYLAND_DISPLAY`: a session wrapper states its intent.
//! - `FLAMEWM_WAYLAND_SOCKET` (default `wayland-flame`): socket name under `XDG_RUNTIME_DIR`.
//! - `FLAMEWM_WAYLAND_AUTOSTART` (colon-separated programs): started once `XWayland` is ready, with
//!   `DISPLAY` pointing at `XWayland`. The session wrapper passes the shell and desktop clients.
//! - `FLAMEWM_WAYLAND_DUMP=<file.ppm>`: write one framebuffer readback after
//!   `FLAMEWM_WAYLAND_DUMP_AFTER_MS` (default 2000); with `FLAMEWM_WAYLAND_EXIT_AFTER_DUMP=1`
//!   the compositor exits right after the dump (used by the headless evidence run).
//!   `FLAMEWM_WAYLAND_DUMP_POINTER=<x>,<y>` places the pointer there half a second before the dump,
//!   so the frame shows the cursor the client under it asked for.
//! - `FLAMEWM_PROFILE_COMPOSE=1`: print one `FLAMEWM-WAYLAND-COMPOSE` window per second to stderr
//!   with the thread's span shares (Wayland dispatch, control/D-Bus, input, render, timers,
//!   `XWayland`), then the profiler report. Off by default; no timer, no clock read.
//!
//! There is no headless render backend, by design of the stack: smithay 0.7 ships only the winit,
//! x11 and drm/udev backends, its `EGLDisplay` is built from a native display handle, and this
//! crate's render path is `GlowRenderer`-typed throughout, so every frame presents through a winit
//! window. An active-use sample without a host session therefore runs that window on a private
//! Xvfb (`scripts/compose-scenario --xvfb`), where the swap is a local copy instead of a host round
//! trip. Offscreen rendering exists only as the one-shot readback below (`FLAMEWM_WAYLAND_DUMP`).
//!
//! Two non-compositing entry points exist for packaging and diagnostics:
//! - `--capabilities`: machine-readable build facts on stdout, exit 0. Touches no bus, no `/dev`
//!   and nothing on `PATH`, so the packaging gate can run it before installing dependencies.
//! - `--probe`: read-only prerequisite report, exit 0 when every required prerequisite exists.
//! - `--greeter [--variant wayland] [--config <path>]`: greetd greeter host only. Runs the greeter
//!   client, no `XWayland`, shell, control API or user-config reads; exits with the client's status
//!   (0 after a started session). Refuses to start unless `GREETD_SOCK` is reachable (exit 1).
//!
//! Startup diagnostics: every stage writes
//! `FLAMEWM-WAYLAND-STARTUP stage=<name> status=<ok|fail|skip> code=<0..8> detail=<tokens> t=<ms>ms`
//! to stderr (the session wrapper redirects that into its log and its failure report). `t` is
//! milliseconds since this process started, so a slow stage is visible without a trace tool. A
//! startup that dies before `stage=ready` also emits `stage=ready status=fail`, which is what the
//! wrapper's exit watchdog keys on; a normal exit emits nothing extra.
//!
//! Three markers say three different things about the native backend, and only the last one is
//! readiness:
//! * `stage=ready status=ok code=6 detail=backend_init` — the event loop is running (socket,
//!   `XWayland`, sources installed). It says nothing about the panel.
//! * `stage=firstframe status=ok code=7` — a flip was queued to KMS. Diagnostic only: a queued flip
//!   can still fail, leaving a black panel under a compositor that holds DRM master.
//! * `stage=presented status=ok code=8` — the first flip actually completed. That is the only
//!   evidence a pixel reached the screen, and on the native backend it is also the moment the seat
//!   is grabbed (see `startup` and `drm::Drm::note_presented`).
//!
//! The tty backend paints its first frame inside its own `init`, so on the native backend these two
//! lines come *before* `stage=ready`. A session that reports `ready` but neither of them is the
//! black-VT case; a session that reports `firstframe` but not `presented` is the black-panel case, and
//! the backend's own bounded deadline turns it into a reported failure instead of a dead VT.
//!
//! The native backend also prints one `flamewm-wayland: startup timing session=Nms gpu=Nms gbm=Nms
//! egl=Nms renderer=Nms scan=Nms queue=Nms present=Nms` line right after the presented frame (or, on a
//! failed startup, with the steps that completed and `none` for a boundary that was never reached).
//! Every init step carries its own elapsed milliseconds in the `detail` of its stage line, so the next
//! hardware log localizes a slowdown without a trace tool.
//!
//! # Session activation
//!
//! A session manager may start this process before the VT and the seat are active: at that moment the
//! greeter still owns the tty, and logind reports the session as not yet `Active`. The tty backend
//! therefore activates the session itself (`Session.Activate`, plus `Seat.SwitchTo(XDG_VTNR)`), waits
//! for `Active` with a budget of ~5 s and FAILS the open when it stays inactive: taking DRM master on
//! an inactive session blanks the VT, presents no frame and cannot be escaped, so a reported startup
//! failure is strictly better than a dead black screen. `stage=seat` is what reports this; a session
//! that never becomes active fails with `reason=inactive_after_activate`.
//!
//! `XWayland` is optional. If it cannot be spawned the compositor keeps running as a pure Wayland
//! compositor (`stage=xwayland status=fail`), no X11 client is served and the X11 shell/desktop
//! autostart is skipped instead of aborting the session.

mod backend;
mod chrome_buttons;
mod clip;
// Matrix model: settings -> State -> colour_pass composite pass.
mod colour_filter;
mod colour_pass;
mod commit_gate;
mod control;
mod cursor;
mod cursor_warp;
mod dbus_inhibit;
mod debug_outputs;
mod dmabuf;
mod dnd_icon;
#[cfg(feature = "drm")]
#[allow(unsafe_code)]
// EGL display and renderer creation are unsafe in smithay; no other module may.
mod drm;
mod fatal_signal;
mod font;
mod geometry_hold;
mod greeter;
mod handlers;
mod input;
mod launch_badge;
mod mode_lease_queue;
mod zoom;
// Compiled without the `drm` feature too: the D-Bus surface and the `Session` impl are the only
// feature-gated parts, which keeps the pause/resume state machine testable on any host.
#[path = "protocols/clipboard.rs"]
mod clipboard;
#[path = "protocols/compat.rs"]
mod compat;
mod fullscreen_focus_restore;
mod fullscreen_or_child;
mod fullscreen_stretch;
mod gamma_control;
mod health;
#[path = "protocols/idle_notify.rs"]
mod idle_notify;
mod input_trace;
mod lock_cover;
mod lock_global;
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
mod logind;
mod loop_turn;
mod marquee;
mod model;
mod output_brightness;
mod output_layout;
mod overview;
mod pointer_stats;
mod popup_grab;
mod presentation;
mod presentation_scale;
mod probe;
mod profile;
mod render;
mod resource_emit;
mod scanout_overlay_veto;
mod scene;
mod screencopy;
mod session_lock;
mod snap_preview;
mod stall_watch;
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
// The native backend's first-frame gate; pure, so it is compiled (and tested) without a GPU.
mod startup;
mod startup_diag;
mod state;
mod transient;
mod virtual_output;
mod watchdog;
mod xdg_foreign;
mod xdnd_bridge;
mod xwayland;
mod xwayland_xsettings;

// Fault-injection tests for the backend fallback decision; the file exists before this declaration.
#[cfg(test)]
mod backend_fallback_tests;

// The implementations moved into responsibility modules; these re-exports keep every crate-root
// caller, including the event loop below and the unit tests, on the same names as before.
pub(crate) use backend::*;
pub(crate) use startup_diag::*;

use std::cell::{Cell, RefCell};
use std::env;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flamewm_api::graphics::{DisplayProtocol, choose_provider};
use flamewm_render_core::RenderAcceleration;
use flamewm_session_core::diagnostics::{guard, install_panic_hook};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::wayland::socket::ListeningSocketSource;

use state::{ClientState, State};

fn main() {
    // One pass over argv: `args()` allocates every argument, and two separate `any` scans read
    // the same list twice.
    let mut capabilities = false;
    let mut probe = false;
    for arg in std::env::args() {
        capabilities |= arg == "--capabilities";
        probe |= arg == "--probe";
    }
    // A flag-only run exits 0 and needs none of the session log, signal handlers, panic hook,
    // allocator tuning or logger below.
    if capabilities {
        flamewm_api::diag_print!("{}", capabilities_text());
        return;
    }
    // Greeter mode is checked before any log, signal or allocator setup: a refused start touches nothing.
    let greeter = match greeter::parse(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(greeter) => greeter,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: {error}");
            std::process::exit(2);
        }
    };
    // Before the first settings, layout or user-path read: every such reader checks this flag.
    if greeter.is_some() {
        greeter::mark_active();
    }
    if greeter.is_some()
        && let Err(error) = greeter::check_socket()
    {
        flamewm_api::diag_eprintln!("flamewm-wayland: {error}");
        std::process::exit(1);
    }
    let log_path = startup_diag::session_log_location();
    fatal_signal::install(&log_path);
    // Regression hook: proves the abort-forensics path end to end (scripts/tests). Inert unless set.
    if env::var_os("FLAMEWM_DEBUG_ABORT_AT_START").is_some() {
        std::process::abort();
    }
    install_panic_hook(log_path);
    // The `t=` field of every stage line is measured from here, so the timer covers argument
    // parsing, the seat, DRM init and the socket, not just the event loop.
    let _ = START.set(Instant::now());
    tune_malloc();
    install_smithay_logger();
    // Diagnostics only: `--probe` reports prerequisites and exits without starting a compositor.
    if probe {
        std::process::exit(probe::run());
    }
    match run(greeter) {
        Ok(0) => flamewm_api::diag_eprintln!("{}", startup_diag::exit_text(0, "event_loop_ended")),
        Ok(code) => {
            flamewm_api::diag_eprintln!("{}", startup_diag::exit_text(code, "startup_code"));
            abort_startup(&format!("startup aborted: exit code {code}"));
            std::process::exit(code);
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: {error}");
            flamewm_api::diag_eprintln!(
                "{}",
                startup_diag::exit_text(1, &format!("startup_error {error}"))
            );
            abort_startup(&format!("startup aborted: {error}"));
            std::process::exit(1);
        }
    }
}

/// Pins glibc's mmap and trim thresholds to 128 KiB before any large buffer exists. Without this,
/// glibc raises its dynamic mmap threshold after the first freed multi-megabyte capture, so the
/// desktop backdrop and blur temporaries land in the brk heap, which fragments and keeps the
/// freed pages resident. Measured on the nested session: `[heap]` anon 45 MB -> 24 MB and
/// compositor anon 67 MB -> 49 MB, identical to `GLIBC_TUNABLES` with the same values.
#[allow(unsafe_code)] // mallopt only sets allocator tunables; called once, before threads start.
fn tune_malloc() {
    const M_TRIM_THRESHOLD: i32 = -1;
    const M_MMAP_THRESHOLD: i32 = -3;
    const M_ARENA_MAX: i32 = -8;
    const THRESHOLD: i32 = 128 * 1024;
    unsafe extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    // SAFETY: `mallopt` only reads and writes glibc's global tunables with plain integer
    // arguments; it does not touch any pointer owned by Rust.
    unsafe {
        mallopt(M_MMAP_THRESHOLD, THRESHOLD);
        mallopt(M_TRIM_THRESHOLD, THRESHOLD);
        mallopt(M_ARENA_MAX, 1);
    }
}

/// Raises the send buffer every client gets from libwayland's 4 KiB. A client that stalls for a
/// moment (`Xwayland` during fast pointer motion) otherwise overflows it, is disconnected with
/// "Data too big for buffer", and takes every X11 window with it. libwayland 1.23 added the call;
/// it is looked up at run time because the package is built against older headers.
#[allow(unsafe_code)] // dlopen/dlsym of one libwayland function, called before any client exists.
fn enlarge_client_buffers(display: *mut std::ffi::c_void) {
    use std::ffi::{CStr, c_char, c_int, c_void};
    const RTLD_NOW: c_int = 2;
    const MAX_CLIENT_BUFFER: usize = 4 << 20;
    const LIBRARY: &CStr = c"libwayland-server.so.0";
    const SYMBOL: &CStr = c"wl_display_set_default_max_buffer_size";
    unsafe extern "C" {
        fn dlopen(file: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    // SAFETY: both strings are NUL-terminated; the symbol, when present, has the signature
    // `void (struct wl_display *, size_t)` and `display` is the live display just created.
    unsafe {
        let library = dlopen(LIBRARY.as_ptr(), RTLD_NOW);
        let symbol = if library.is_null() {
            std::ptr::null_mut()
        } else {
            dlsym(library, SYMBOL.as_ptr())
        };
        if symbol.is_null() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: libwayland older than 1.23; client buffers stay at 4 KiB"
            );
            return;
        }
        let set: unsafe extern "C" fn(*mut c_void, usize) = std::mem::transmute(symbol);
        set(display, MAX_CLIENT_BUFFER);
    }
}

/// Marks the startup as aborted when the compositor never reached [`Stage::Ready`]: the session
/// wrapper's exit watchdog reports that case as a failure and needs the stage it died in. Nothing is
/// printed when the loop ran and `stage=ready` was already reported, so a normal exit stays clean.
/// Logs the saved `renderAcceleration` in the shared `RenderAcceleration` vocabulary. The compositor
/// composites through smithay's GL renderer, so the shared pixel backends do not run here yet.
fn report_render_acceleration() {
    let requested = control::startup_settings().map_or(RenderAcceleration::Cpu, |settings| {
        RenderAcceleration::from_setting(&settings.render_acceleration)
    });
    flamewm_api::diag_eprintln!(
        "FLAMEWM_RENDER_ACCELERATION {} pixel-backends=x11-only",
        requested.as_setting()
    );
}

/// Fatal startup step: prints one classified `FLAMEWM-WAYLAND-FATAL` line naming the stage and what
/// the operator loses, then returns the error so `main` still exits 1 with the same message.
fn fatal_stage(stage: &str, blast_radius: &str, error: impl std::fmt::Display) -> Box<dyn Error> {
    let cause = error.to_string();
    flamewm_api::diag_eprintln!(
        "FLAMEWM-WAYLAND-FATAL stage={stage} cause={cause} blast_radius={blast_radius}"
    );
    cause.into()
}

fn abort_startup(reason: &str) {
    if !stage_reported(Stage::Ready) {
        stage_line(Stage::Ready, StageStatus::Fail, reason);
    }
}

/// Runs a non-essential startup subsystem behind `guard`, returning `None` when it panicked so the
/// caller degrades instead of ending the session. The installed panic hook already appended the
/// `code=panic` record with this subsystem as its stage, so this only reports the degrade on stderr;
/// the event loop core is deliberately never wrapped.
fn guard_startup<T>(subsystem: &'static str, operation: impl FnOnce() -> T) -> Option<T> {
    match guard(subsystem, operation) {
        Ok(value) => Some(value),
        Err(failure) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: {subsystem} panicked ({}); continuing without it",
                failure.cause
            );
            None
        }
    }
}

/// Attempt budget for the env-gated dump timer (`FLAMEWM_WAYLAND_DUMP`). It re-arms every 250 ms until
/// a frame is written; 240 attempts is about one minute, then it gives up instead of re-arming forever.
const DUMP_MAX_ATTEMPTS: u32 = 240;
/// Tick budget for the env-gated pointer-move timer (`FLAMEWM_WAYLAND_SCRIPT_MOVE`), which otherwise
/// re-arms for the life of the process. At 1 ms per step this is 20 s of motion.
const SCRIPT_MOVE_MAX_TICKS: u32 = 20_000;

/// Consumes one attempt from a bounded budget. Returns `false` once the budget is spent, so a timer
/// callback can stop re-arming itself. Pure: no clock, no I/O.
fn take_attempt(used: &mut u32, max: u32) -> bool {
    if *used >= max {
        return false;
    }
    *used += 1;
    true
}

/// Parses a comma-separated script spec (`FLAMEWM_WAYLAND_SCRIPT_DRAG` / `_MOVE`) into its seven
/// numbers. Unparseable fields are skipped and anything but exactly seven values disables the
/// script, matching the inline parsing both scripts used to carry.
fn parse_script_spec(value: &str) -> Option<[f64; 7]> {
    let mut spec = [0.0; 7];
    let mut len = 0;
    for field in value.split(',') {
        let Ok(parsed) = field.trim().parse::<f64>() else {
            continue;
        };
        if len == spec.len() {
            return None; // more than seven values: the old length check rejected it too
        }
        spec[len] = parsed;
        len += 1;
    }
    (len == spec.len()).then_some(spec)
}

/// Runs the compositor and returns its exit code.
fn run(greeter: Option<greeter::Options>) -> Result<i32, Box<dyn Error>> {
    // This process adopts windows (`OPENED_WINDOWS.note()` in the handlers), so its launches may be judged by them.
    flamewm_applications::launch_watch::observe_windows();
    // Before any thread or child exists: XWayland, the session clients and the compositor's own
    // pointer read the theme from this process's environment.
    let graphics_request = flamewm_api::graphics::provider_request(
        flamewm_api::graphics::WAYLAND_PROVIDER_VARIABLE,
        flamewm_api::graphics::LEGACY_PROVIDER_VARIABLE,
    );
    // An unknown or misspelled provider in the environment must not abort the session: log it and
    // use the default GLES provider, which every Wayland request resolves to.
    let graphics =
        match choose_provider(DisplayProtocol::Wayland, graphics_request.as_deref(), false) {
            Ok(provider) => provider,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: {error}; using the default graphics provider"
                );
                choose_provider(DisplayProtocol::Wayland, None, false)?
            }
        };
    flamewm_api::diag_eprintln!(
        "FLAMEWM_RENDER_PROVIDER {} (real GL driver reported as FLAMEWM_GL_RENDERER)",
        graphics.name()
    );
    // Greeter mode reads no user configuration: the saved appearance is read only in a user session.
    if greeter.is_none() {
        let _ = guard_startup("render-acceleration", report_render_acceleration);
        let _ = guard_startup("cursor-theme", || {
            let (theme, size) = cursor::saved_appearance();
            cursor::export_session_theme(theme.as_deref(), size);
        });
    } else {
        cursor::restrict_to_system_themes();
    }
    let explicit = std::env::var("FLAMEWM_WAYLAND_BACKEND").ok();
    // Trim once: the selection and the warning below used to classify the same value twice.
    let requested = explicit
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let backend = select_backend(requested);
    if let Some(requested) = requested
        && !matches!(requested, "drm" | "native" | "winit" | "nested")
    {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: unknown FLAMEWM_WAYLAND_BACKEND={requested}, using {}",
            backend.name()
        );
    }
    if native_unavailable_falls_back(backend, cfg!(feature = "drm")) {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: the native backend needs a build with `--features drm`; falling back to nested"
        );
    }

    // Shell priority, KWin-style: this thread runs the compositor and libinput, so it asks for
    // real-time through RealtimeKit and degrades rung by rung. Children reset their own priority
    // in `State::spawn`. A refusal is reported in this one line and never fails startup.
    flamewm_api::diag_eprintln!(
        "{}",
        flamewm_integrations_linux::realtime::boost_shell_thread().line()
    );
    let socket_name =
        std::env::var("FLAMEWM_WAYLAND_SOCKET").unwrap_or_else(|_| "wayland-flame".to_owned());
    let mut event_loop: EventLoop<State> = EventLoop::try_new().map_err(|error| {
        fatal_stage(
            "event-loop",
            "compositor cannot start; no socket, windows or input",
            error,
        )
    })?;
    let handle = event_loop.handle();
    let _ = guard_startup("profiling", || {
        profile::init();
        profile::install_compose_dump(&handle);
    });
    let mut display: Display<State> = Display::new().map_err(|error| {
        fatal_stage(
            "display",
            "compositor cannot start; no Wayland clients can connect",
            error,
        )
    })?;
    let dh = display.handle();
    enlarge_client_buffers(display.backend().handle().display_ptr().cast());
    // calloop watches a duplicate of the display fd; the Display itself is dispatched through the
    // shared cell, which keeps this crate free of `unsafe`.
    let poll_fd = display
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .map_err(|error| {
            fatal_stage(
                "display-fd",
                "compositor cannot watch client traffic; no Wayland clients are served",
                error,
            )
        })?;
    let xwayland_dh = dh.clone();
    let startup_layout = input::startup_keyboard_layout(greeter.is_some());
    let mut state = State::new(
        dh,
        event_loop.get_signal(),
        socket_name.clone(),
        handle.clone(),
        &startup_layout,
    )
    .map_err(|error| {
        fatal_stage(
            "state",
            "compositor state could not be built; no windows, input or Wayland clients",
            error,
        )
    })?;
    // Advertise ext-session-lock-v1 before clients connect: the lock UI is an ordinary client,
    // so this global is the only way it can paint while the session is locked.
    let _ = guard_startup("session-protocols", || {
        state.init_session_lock();
        state.init_screencopy();
        state.init_gamma_control();
        state.init_virtual_input();
    });
    // Adaptive resource feed: no emitter, and no snapshot work, while the preference is off. It is
    // created before the control service so the service can read its status source.
    // Greeter mode has no shell: no resource feed and no control API, and their prefs are user config.
    let mut resource = if greeter.is_some() {
        None
    } else {
        resource_emit::ResourceEmitter::start(&resource_emit::startup_prefs())
    };
    let status_publisher = resource
        .as_ref()
        .map(resource_emit::ResourceEmitter::status_publisher);
    // Control service: a failed bus connection (or a panic in the bus setup) leaves the compositor
    // usable without the shell API.
    // Non-fatal and classified: the compositor keeps windows, keys and the socket; only the shell
    // control API (D-Bus) is missing until the session restarts.
    let control_result = if greeter.is_some() {
        None
    } else {
        guard_startup("control", || control::install(&mut state, status_publisher))
    };
    if let Some(Err(error)) = control_result {
        flamewm_api::diag_eprintln!(
            "FLAMEWM-WAYLAND-DEGRADED stage=control cause={error} blast_radius=shell control API unavailable; windows, keys and the socket keep working"
        );
    }
    // Session-bus inhibitions (video, calls) hold the idle lock and display-off back, as on X11. Not
    // served on the greeter, which has no user session.
    let inhibit_result = if greeter.is_some() {
        None
    } else {
        guard_startup("inhibit", || dbus_inhibit::install(&mut state))
    };
    if let Some(Err(error)) = inhibit_result {
        flamewm_api::diag_eprintln!(
            "FLAMEWM-WAYLAND-DEGRADED stage=inhibit cause={error} blast_radius=session-bus inhibitions unavailable; the idle lock and display-off ignore video and call players"
        );
    }

    // Titlebar font search starts on its worker here; `fc-match` and the directory walks never run on
    // the loop. Titlebars paint without text until the worker pings this source, which repaints them.
    let (font_ping, font_source) = smithay::reexports::calloop::ping::make_ping()?;
    handle.insert_source(font_source, |(), (), state| {
        if font::take_ready() {
            // Cached bars hold the pixels they were painted with: those without the font hold the
            // bitmap fallback, so they are dropped and rasterised again with the real glyphs.
            state.decorations.borrow_mut().invalidate_bars();
            state.request_redraw();
        }
    })?;
    font::set_wake(font_ping);
    font::warm();

    // Backend first: the seat is taken here, and a failure must not leave a half-started
    // compositor holding the session. The guard owns the backend handle and finishes it on drop,
    // which also covers the error paths below.
    // A failed native init is a recoverable BackendInitError (its stages already wrote failure
    // records): a hardware gap falls through to the nested window, then to a headless/minimal
    // compositor that still serves the socket. A missing logind seat exits with a clear code.
    let native = match backend {
        Backend::Native => match start_native(&mut state, &handle) {
            Ok(native) => Some(native),
            Err(error) if error.cause.contains(DRM_MASTER_BUSY) => {
                // Another compositor owns the panel. Nested would only be a second attempt on the same
                // seat, so exit with a distinct code and let the session wrapper fall through.
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: {error}; DRM master held elsewhere, exiting with code {EXIT_DRM_MASTER_BUSY}"
                );
                return Ok(EXIT_DRM_MASTER_BUSY);
            }
            Err(error) => {
                // The facts come from the failed stage; the pure chooser decides between the nested
                // window and a clear exit. A missing seat cannot be recovered by a session wrapper,
                // so it exits with a distinct code instead of hiding behind a headless compositor.
                match choose_native_fallback(NativeAvailability::from_failed_stage(&error.stage)) {
                    NativeFallbackDecision::ExitWithCode(code) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: {error}; no logind seat, exiting with code {code}"
                        );
                        return Ok(code);
                    }
                    NativeFallbackDecision::KeepNative | NativeFallbackDecision::NestedWinit => {
                        // The session wrapper owns the native -> nested -> x11 chain; a second,
                        // silent chain here could attach to an unrelated display or run headless.
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: {error}; native backend failed, exiting so the wrapper chooses the next backend"
                        );
                        return Err(format!("native backend failed: {error}").into());
                    }
                }
            }
        },
        Backend::Nested => start_nested_or_headless(&mut state, &handle),
    };
    if backend == Backend::Nested
        && state.backend.is_none()
        && std::env::var("FLAMEWM_WAYLAND_HEADLESS").as_deref() != Ok("1")
    {
        return Err(
            "nested backend failed to initialise; headless needs FLAMEWM_WAYLAND_HEADLESS=1".into(),
        );
    }
    fill_backend_stages();
    // Debug-only virtual outputs (env-gated); needs the primary size the backend just set.
    let _ = guard_startup("debug-outputs", || {
        debug_outputs::install_from_env(&mut state);
    });
    // Extra headless outputs for multi-head testing (env-gated, nested backend only).
    let _ = guard_startup("virtual-outputs", || {
        virtual_output::install_from_env(&mut state);
    });

    // The socket exists before XWayland connects back to this compositor.
    let listening = match ListeningSocketSource::with_name(&socket_name) {
        Ok(listening) => {
            stage_line(Stage::Socket, StageStatus::Ok, &socket_name);
            listening
        }
        Err(error) => {
            stage_line(Stage::Socket, StageStatus::Fail, &format!("{error}"));
            return Err(error.into());
        }
    };
    handle.insert_source(listening, |client, (), state| {
        if let Err(error) = state
            .display
            .insert_client(client, Arc::new(ClientState::default()))
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: client rejected: {error}");
        }
    })?;
    // Greeter mode: the client is started once the socket exists; its exit stops the loop below.
    let greeter_exit: Rc<Cell<Option<i32>>> = Rc::new(Cell::new(None));
    if let Some(options) = &greeter {
        greeter::start_client(
            options,
            &socket_name,
            &handle,
            event_loop.get_signal(),
            Rc::clone(&greeter_exit),
        )?;
    }
    let display = Rc::new(RefCell::new(display));
    let dispatch_display = Rc::clone(&display);
    handle.insert_source(
        Generic::new(poll_fd, Interest::READ, Mode::Level),
        move |_, _, state| {
            let _span = profile::wayland_dispatch();
            let _step = loop_turn::timed("wayland_dispatch");
            dispatch_display.borrow_mut().dispatch_clients(state)?;
            // A dead locker's surface is removed by this dispatch's client disconnect, which pings nothing.
            session_lock::wake_supervisor_after_client_dispatch();
            Ok(PostAction::Continue)
        },
    )?;

    // XWayland reads WAYLAND_DISPLAY, so it starts after the socket exists; it is never gated on a
    // vblank, and autostart still fires from the XWayland ready handler.
    //
    // X11 is optional: a session without XWayland still serves Wayland clients, so a spawn failure is
    // reported and survived instead of aborting a compositor that already owns the seat. Autostart
    // lives in the XWayland ready handler (`State::xwayland_ready`), which can never run without a
    // client, so the list is dropped here to make the skip explicit.
    // Greeter mode never starts X11 or the shell: the greeter client is the only program it runs.
    let xwayland_client = if greeter.is_some() {
        stage_line(Stage::Xwayland, StageStatus::Skip, "greeter");
        state.autostart.clear();
        None
    } else {
        match guard_startup("xwayland", || {
            xwayland::spawn_xwayland(&xwayland_dh, &handle)
        }) {
            Some(Ok(client)) => {
                stage_line(Stage::Xwayland, StageStatus::Ok, "spawned");
                Some(client)
            }
            Some(Err(error)) => {
                let detail = xwayland_unavailable_detail(&error);
                stage_line(Stage::Xwayland, StageStatus::Fail, &detail);
                append_xwayland_unavailable_record(&backend_failure_log_path(), &detail);
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: XWayland unavailable ({error}); continuing without X11 clients"
                );
                state.autostart.clear();
                None
            }
            None => {
                stage_line(Stage::Xwayland, StageStatus::Fail, "panic");
                append_xwayland_unavailable_record(&backend_failure_log_path(), "panic");
                state.autostart.clear();
                None
            }
        }
    };

    if let Some(path) = std::env::var_os("FLAMEWM_WAYLAND_DUMP") {
        state.exit_after_dump = std::env::var_os("FLAMEWM_WAYLAND_EXIT_AFTER_DUMP").is_some();
        let after = std::env::var("FLAMEWM_WAYLAND_DUMP_AFTER_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(2000);
        let path = PathBuf::from(path);
        let mut place_pointer =
            std::env::var("FLAMEWM_WAYLAND_DUMP_POINTER")
                .ok()
                .and_then(|value| {
                    let (x, y) = value.split_once(',')?;
                    Some((x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?))
                });
        // Re-armed until the frame is written: a redraw request is only honoured once the host
        // delivers a frame callback, so a single shot can be lost. Bounded by DUMP_MAX_ATTEMPTS so a
        // frame that never lands cannot keep this timer alive for the life of the process.
        let mut attempts = 0_u32;
        handle.insert_source(
            Timer::from_duration(Duration::from_millis(after)),
            move |_, (), state| {
                if state.dumped {
                    return TimeoutAction::Drop;
                }
                if !take_attempt(&mut attempts, DUMP_MAX_ATTEMPTS) {
                    flamewm_api::diag_eprintln!(
                        "FLAMEWM_WAYLAND_DUMP: no frame written after {DUMP_MAX_ATTEMPTS} attempts; giving up"
                    );
                    return TimeoutAction::Drop;
                }
                if let Some((x, y)) = place_pointer.take() {
                    // The client under the pointer answers the enter with its cursor; give it time.
                    state.on_motion((x, y).into(), 0);
                    state.request_redraw();
                    return TimeoutAction::ToDuration(Duration::from_millis(500));
                }
                state.dump = Some(path.clone());
                state.request_redraw();
                TimeoutAction::ToDuration(Duration::from_millis(250))
            },
        )?;
    }

    // Nested measurement: `FLAMEWM_WAYLAND_SCRIPT_DRAG=x0,y0,x1,y1,steps,start_ms,total_ms` presses
    // the titlebar at (x0,y0) after `start_ms`, moves to (x1,y1) in `steps` equal motion events
    // spread over `total_ms`, releases, and prints the backdrop captures made during the drag. It is
    // inert when unset and is read only here, so the tty backend never runs it.
    if let Some(spec) = std::env::var("FLAMEWM_WAYLAND_SCRIPT_DRAG")
        .ok()
        .as_deref()
        .and_then(parse_script_spec)
    {
        let (x0, y0, x1, y1) = (spec[0], spec[1], spec[2], spec[3]);
        let steps = spec[4].max(1.0) as u32;
        let (start, total) = (spec[5] as u64, spec[6] as u64);
        let mut step = 0_u32;
        let mut captures_at_start = 0_u64;
        let mut began_at = std::time::Instant::now();
        let mut begun = false;
        handle.insert_source(
            Timer::from_duration(Duration::from_millis(start)),
            move |_, (), state| {
                if !begun {
                    begun = state.script_drag_begin(x0, y0);
                    if !begun {
                        flamewm_api::diag_eprintln!("SCRIPT_DRAG no titlebar at ({x0},{y0})");
                        return TimeoutAction::Drop;
                    }
                    captures_at_start = render::backdrop_captures();
                    render::stage_timers::reset();
                    began_at = std::time::Instant::now();
                }
                step += 1;
                let t = f64::from(step) / f64::from(steps);
                state.on_motion((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t).into(), step);
                state.request_redraw();
                if step >= steps {
                    state.grab = None;
                    flamewm_api::diag_eprintln!(
                        "SCRIPT_DRAG steps={steps} planned_ms={total} elapsed_ms={} backdrop_captures={} {}",
                        began_at.elapsed().as_millis(),
                        render::backdrop_captures() - captures_at_start,
                        render::stage_timers::report()
                    );
                    return TimeoutAction::Drop;
                }
                TimeoutAction::ToDuration(Duration::from_millis((total / u64::from(steps)).max(1)))
            },
        )?;
    }

    // Nested measurement: `FLAMEWM_WAYLAND_SCRIPT_MOVE=x0,y0,x1,y1,steps,start_ms,step_ms` moves the
    // pointer back and forth between (x0,y0) and (x1,y1), one motion event every `step_ms`, after
    // `start_ms`. No button and no grab, so it exercises the plain motion path (hover and static
    // content). Inert when unset; read only here, so the tty backend never runs it.
    if let Some(spec) = std::env::var("FLAMEWM_WAYLAND_SCRIPT_MOVE")
        .ok()
        .as_deref()
        .and_then(parse_script_spec)
    {
        let (x0, y0, x1, y1) = (spec[0], spec[1], spec[2], spec[3]);
        let steps = spec[4].max(1.0) as u32;
        let (start, step_ms) = (spec[5] as u64, (spec[6] as u64).max(1));
        let mut tick = 0_u32;
        let mut budget = 0_u32;
        handle.insert_source(
            Timer::from_duration(Duration::from_millis(start)),
            move |_, (), state| {
                if !take_attempt(&mut budget, SCRIPT_MOVE_MAX_TICKS) {
                    flamewm_api::diag_eprintln!(
                        "SCRIPT_MOVE done ticks={SCRIPT_MOVE_MAX_TICKS} (budget spent)"
                    );
                    return TimeoutAction::Drop;
                }
                let leg = tick / steps;
                let t = f64::from(tick % steps) / f64::from(steps);
                let (a, b) = if leg % 2 == 0 { (0.0, 1.0) } else { (1.0, 0.0) };
                let k = a + (b - a) * t;
                state.on_motion((x0 + (x1 - x0) * k, y0 + (y1 - y0) * k).into(), tick);
                tick = tick.wrapping_add(1);
                TimeoutAction::ToDuration(Duration::from_millis(step_ms))
            },
        )?;
    }

    // Nested measurement: `FLAMEWM_WAYLAND_SCRIPT_REL=dx,dy,reports,start_ms,step_ms,wheel_every,wheel_v120`
    // feeds libinput-shaped input, which the winit backend never produces. Each tick is one relative
    // report through `on_device_report`, flushed in `apply_motion`'s order (relative batch, then the
    // absolute motion). Every `wheel_every` ticks a wheel step of `wheel_v120` follows, and the
    // direction reverses every 60 ticks so the pointer stays on screen. Inert when unset.
    if let Some(spec) = env::var("FLAMEWM_WAYLAND_SCRIPT_REL")
        .ok()
        .as_deref()
        .and_then(parse_script_spec)
    {
        let [dx, dy, reports, start, step_ms, wheel_every, wheel_v120] = spec;
        let reports = reports.max(1.0) as u32;
        let (start, step_ms) = (start as u64, (step_ms as u64).max(1));
        let wheel_every = wheel_every.max(0.0) as u32;
        let mut tick = 0_u32;
        handle.insert_source(
            Timer::from_duration(Duration::from_millis(start)),
            move |_, (), state| {
                if tick >= reports {
                    flamewm_api::diag_eprintln!("SCRIPT_REL done reports={reports}");
                    return TimeoutAction::Drop;
                }
                if tick % 100 == 0 {
                    flamewm_api::diag_eprintln!("SCRIPT_REL tick={tick}");
                }
                let sign = if (tick / 60) % 2 == 0 { 1.0 } else { -1.0 };
                let delta = smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                    dx * sign,
                    dy * sign,
                ));
                let time_ms = (u64::from(tick) * step_ms) as u32;
                let time_usec = u64::from(time_ms) * 1000;
                state.on_device_report(delta, delta, time_usec);
                state.flush_relative_motion_joining_frame();
                let current = state
                    .seat
                    .get_pointer()
                    .map(|pointer| pointer.current_location())
                    .unwrap_or_default();
                let _ = state.on_motion(current + delta, time_ms);
                state.close_open_relative_frame();
                if wheel_every > 0 && tick % wheel_every == wheel_every - 1 {
                    state.on_axis_raw(
                        time_ms,
                        smithay::backend::input::AxisSource::Wheel,
                        [None, None],
                        [None, Some(wheel_v120)],
                    );
                }
                tick += 1;
                TimeoutAction::ToDuration(Duration::from_millis(step_ms))
            },
        )?;
    }

    // A completed flip is not a desktop. The first frame is painted inside backend init, before
    // XWayland exists, and contains only the clear colour and the cursor; XWayland readiness is what
    // actually puts windows on screen. This deadline is a diagnostic only: a slow XWayland (a thrashing
    // machine took 27 s) is still a start in progress, so it is reported and the loop keeps running.
    // A stalled loop is a different case and is handled by the freeze watchdog, which declares it,
    // waits, and only then aborts. A session with no autostart clients (a nested dev run, or one that
    // deliberately skipped XWayland) is not waiting for a desktop and arms no deadline.
    if !state.autostart.is_empty() {
        handle.insert_source(
            Timer::from_duration(Duration::from_millis(CONTENT_DEADLINE_MS)),
            |_, (), state| {
                if state.desktop_pending() {
                    stage_line(
                        Stage::Xwayland,
                        StageStatus::Fail,
                        "slow_no_desktop,continuing",
                    );
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: no desktop after {CONTENT_DEADLINE_MS}ms \
                         (XWayland still starting); continuing, a slow start is not a failure"
                    );
                }
                TimeoutAction::Drop
            },
        )?;
    }

    // The event loop is about to run, nothing more: `detail=backend_init` keeps this line from being
    // read as "something is on screen" — that is `stage=presented`, reported by the tty backend when
    // the first flip completes.
    stage_line(Stage::Ready, StageStatus::Ok, "backend_init");
    // Freeze recovery. The loop announces every poll through a pre-poll source with no fd
    // (`ParkedMarker`, calloop `before_sleep`), so an idle loop blocked in poll is parked, not
    // frozen, and needs no wake-up timer. The watchdog thread reads the main thread's syscall state
    // while the beat is stale. Only where that state cannot be read from /proc is the old 1 Hz timer
    // kept: there an idle, healthy session would otherwise look frozen after the limit and abort.
    if watchdog::parked_probe_available() {
        handle.insert_source(watchdog::ParkedMarker, |(), (), _| {})?;
    } else {
        handle.insert_source(
            Timer::from_duration(watchdog::CHECK_INTERVAL),
            |_, (), _state| {
                watchdog::beat();
                TimeoutAction::ToDuration(watchdog::CHECK_INTERVAL)
            },
        )?;
    }
    // Beat once before the watchdog thread starts, so a hang before the first poll returns is seen.
    watchdog::beat();
    watchdog::start();
    // Non-fatal stall reporter and the periodic health line; see `stall_watch` and `health`.
    handle.insert_source(stall_watch::PhaseMarker, |(), (), _| {})?;
    stall_watch::start();
    #[cfg(feature = "drm")]
    let sync_handle = event_loop.handle();
    let result = event_loop.run(None, &mut state, |state| {
        watchdog::beat();
        stall_watch::progress();
        watchdog::set_parked(false);
        // Arm the acquire fences of commits dispatched this turn. Never tie this to a paint: a blocked
        // commit requests no redraw, so with nothing else damaging the screen it would stay blocked.
        #[cfg(feature = "drm")]
        {
            let _step = loop_turn::timed("drain_sync");
            drm::sync::drain_pending_sources(&sync_handle, state);
        }
        let flush_span = profile::wayland_flush();
        let flush_step = loop_turn::timed("flush_clients");
        let _ = state.display.flush_clients();
        drop(flush_step);
        drop(flush_span);
        // A capture change that arrived inside smithay's pointer dispatch re-syncs here, outside it.
        if state.drain_capture_resync() {
            state.request_cursor_paint();
        }
        // Publishes EWMH/ICCCM minimized state for XWayland windows after any model change this turn.
        {
            let _step = loop_turn::timed("x11_minimized");
            state.sync_x11_minimized();
        }
        if let Some(service) = state.control.clone() {
            service.after_dispatch(state);
            if let (Some(emitter), Some(snapshot)) =
                (resource.as_mut(), service.resource_settings_update())
            {
                emitter.update_settings(&snapshot);
            }
        }
        if let Some(emitter) = resource.as_mut() {
            let _step = loop_turn::timed("resource_emit");
            emitter.emit(state);
        }
        #[cfg(feature = "drm")]
        if let Some(turn) = loop_turn::end() {
            drm::slow_frame::note_turn(turn);
        }
    });
    // Runs on the loop error path too, before backend teardown: release everything we may hold.
    if let Some(emitter) = resource.take() {
        emitter.shutdown();
    }
    // The loop has returned, including the `?` error path that skips the callback above. Nothing is
    // parked any more, so teardown must not be read as an idle poll.
    watchdog::set_parked(false);
    // A backend that decided the run cannot continue (the tty first-frame escape hatch) has to exit
    // non-zero after the backend is torn down, so the session wrapper reports a failure and the
    // console comes back instead of a dead black VT.
    let startup_failure = state.startup_failure();
    // Backend teardown after the loop: releases DRM master and the logind session, then the
    // XWayland client (dropping it ends the X server connection).
    #[cfg_attr(not(feature = "drm"), allow(clippy::drop_non_drop))]
    drop(native);
    drop(display);
    drop(xwayland_client);
    result?;
    if let Some(reason) = startup_failure {
        return Err(format!("startup failed: {reason}").into());
    }
    Ok(greeter_exit.get().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::{
        BACKEND_STAGES, Backend, MAX_DETAIL, Stage, StageStatus, StartupTiming, capabilities_text,
        detail_tokens, select_backend, stage_text, subscriber_wants, xwayland_unavailable_detail,
    };

    #[test]
    fn subscriber_prints_warn_events_and_never_spans() {
        use tracing::Level;
        // smithay's `warn_span!("output_bind")` is a WARN span: it must not print.
        const OTHER: &str = "flamewm_wm_wayland::drm";
        assert!(!subscriber_wants(Level::WARN, true, OTHER));
        assert!(!subscriber_wants(Level::ERROR, true, OTHER));
        assert!(subscriber_wants(Level::WARN, false, OTHER));
        assert!(subscriber_wants(Level::ERROR, false, OTHER));
        assert!(!subscriber_wants(Level::INFO, false, OTHER));
        assert!(!subscriber_wants(Level::DEBUG, false, OTHER));
    }

    #[test]
    fn subscriber_admits_info_from_multigpu_target_only() {
        use tracing::Level;
        const MULTIGPU: &str = "smithay::backend::renderer::multigpu";
        assert!(subscriber_wants(Level::INFO, false, MULTIGPU));
        assert!(subscriber_wants(
            Level::INFO,
            false,
            "smithay::backend::renderer::multigpu::x"
        ));
        assert!(!subscriber_wants(Level::INFO, true, MULTIGPU));
        assert!(!subscriber_wants(Level::DEBUG, false, MULTIGPU));
        assert!(!subscriber_wants(
            Level::INFO,
            false,
            "smithay::backend::renderer::multigpuX"
        ));
        assert!(!subscriber_wants(
            Level::INFO,
            false,
            "smithay::backend::renderer"
        ));
    }

    #[test]
    fn capabilities_lines_are_exact() {
        let expected = format!(
            "flamewm-capabilities=1\ndrm_compiled={}\nbackend={}\n",
            cfg!(feature = "drm"),
            Backend::default().name()
        );
        assert_eq!(capabilities_text(), expected);
    }

    #[test]
    fn capabilities_keep_the_packaging_gate_greppable() {
        let text = capabilities_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text:?}");
        assert_eq!(lines[0], "flamewm-capabilities=1");
        let drm_line = if cfg!(feature = "drm") {
            "drm_compiled=true"
        } else {
            "drm_compiled=false"
        };
        assert_eq!(lines[1], drm_line);
        assert!(
            matches!(lines[2], "backend=native" | "backend=nested"),
            "{text:?}"
        );
        assert!(
            text.contains("drm_compiled="),
            "gate string missing: {text:?}"
        );
    }

    #[test]
    fn backend_selection_follows_override_then_feature() {
        assert_eq!(select_backend(Some("drm")), Backend::Native);
        assert_eq!(select_backend(Some("native")), Backend::Native);
        assert_eq!(select_backend(Some(" drm ")), Backend::Native);
        assert_eq!(select_backend(Some("winit")), Backend::Nested);
        assert_eq!(select_backend(Some("nested")), Backend::Nested);
        // No override, no value, or an unknown value: the compiled feature decides.
        assert_eq!(select_backend(None), Backend::default());
        assert_eq!(select_backend(Some("")), Backend::default());
        assert_eq!(select_backend(Some("   ")), Backend::default());
        assert_eq!(select_backend(Some("weston")), Backend::default());
    }

    #[test]
    fn backend_default_matches_the_compiled_feature() {
        let expected = if cfg!(feature = "drm") {
            Backend::Native
        } else {
            Backend::Nested
        };
        assert_eq!(Backend::default(), expected);
    }

    #[test]
    fn stage_codes_match_their_order() {
        assert_eq!(Stage::Seat.code(), 0);
        assert_eq!(Stage::Drm.code(), 1);
        assert_eq!(Stage::Outputs.code(), 2);
        assert_eq!(Stage::Libinput.code(), 3);
        assert_eq!(Stage::Socket.code(), 4);
        assert_eq!(Stage::Xwayland.code(), 5);
        assert_eq!(Stage::Ready.code(), 6);
        // The two frame markers take the next free codes so no existing number moves, and they keep
        // their order: a queued flip (7) before a completed one (8).
        assert_eq!(Stage::Firstframe.code(), 7);
        assert_eq!(Stage::Presented.code(), 8);
        assert!(Stage::Firstframe.code() < Stage::Presented.code());
        assert_eq!(Stage::Seat.name(), "seat");
        assert_eq!(Stage::Xwayland.name(), "xwayland");
        assert_eq!(Stage::Firstframe.name(), "firstframe");
        assert_eq!(Stage::Presented.name(), "presented");
    }

    /// The queue marker is what a reader of a black-screen log looks for, but it is *not* readiness:
    /// stage, status, code and the GPU token must be exactly this, and it is emitted once per session
    /// (`stage_line` never dedupes, the backend does). The wrapper logs it as a timing diagnostic only.
    #[test]
    fn first_frame_marker_has_the_documented_shape() {
        let line = stage_text(Stage::Firstframe, StageStatus::Ok, "card0");
        let (head, stamp) = line.split_once(" t=").unwrap_or((line.as_str(), ""));
        assert_eq!(
            head,
            "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7 detail=card0"
        );
        assert!(stamp.ends_with("ms"), "{line}");
        // A failure of the same stage must never look like that marker.
        let failed = stage_text(
            Stage::Firstframe,
            StageStatus::Fail,
            "pageflip_timeout queued=1 presented=0 crtc=63 elapsed=8003ms",
        );
        assert!(
            failed.starts_with(
                "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=fail code=7 \
                 detail=pageflip_timeout_queued_1_presented_0_crtc_63_elapsed_8003ms t="
            ),
            "{failed}"
        );
    }

    /// The presented marker is the readiness signal: `code=8`, the GPU and the CRTC in `detail`, and a
    /// trailing timestamp. The wrapper's readiness gate greps exactly this prefix, so the field order
    /// must not drift.
    #[test]
    fn presented_marker_has_the_documented_shape() {
        let line = stage_text(Stage::Presented, StageStatus::Ok, "card0 crtc=63");
        let (head, stamp) = line.split_once(" t=").unwrap_or((line.as_str(), ""));
        assert_eq!(
            head,
            "FLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8 detail=card0_crtc_63"
        );
        assert!(stamp.ends_with("ms"), "{line}");
        // A queued flip is a different line: dropping the code would make the two indistinguishable.
        assert_ne!(Stage::Presented.code(), Stage::Firstframe.code());
    }

    /// A backend init success only vouches for seat, DRM and outputs. Input is grabbed after the first
    /// *presented* frame, and neither frame marker comes from a queued flip alone, so neither may be
    /// filled in by `fill_backend_stages`.
    #[test]
    fn backend_stage_fill_never_claims_input_or_a_frame() {
        assert_eq!(
            BACKEND_STAGES,
            [Stage::Seat, Stage::Drm, Stage::Outputs],
            "a backend that never grabbed the seat must not report libinput"
        );
        assert!(!BACKEND_STAGES.contains(&Stage::Libinput));
        assert!(!BACKEND_STAGES.contains(&Stage::Firstframe));
        assert!(
            !BACKEND_STAGES.contains(&Stage::Presented),
            "only a completed flip may report presented"
        );
    }

    /// The one-shot timing line keeps its documented field order: the next hardware log is read with a
    /// grep for `startup timing` plus these keys. `queue` and `present` are separate boundaries.
    #[test]
    fn startup_timing_line_lists_every_step_in_order() {
        let timing = StartupTiming {
            session_ms: 412,
            gpu_ms: 180,
            gbm_ms: 3,
            egl_ms: 95,
            renderer_ms: 240,
            scan_ms: 310,
            queue_ms: Some(5912),
            present_ms: Some(5931),
        };
        assert_eq!(
            timing.line(),
            "flamewm-wayland: startup timing session=412ms gpu=180ms gbm=3ms egl=95ms \
             renderer=240ms scan=310ms queue=5912ms present=5931ms"
        );
        // A failed startup reports the steps that completed and says neither boundary was reached.
        let failed = StartupTiming {
            session_ms: 1,
            ..StartupTiming::default()
        };
        assert_eq!(
            failed.line(),
            "flamewm-wayland: startup timing session=1ms gpu=0ms gbm=0ms egl=0ms renderer=0ms \
             scan=0ms queue=none present=none"
        );
        // A flip that was queued and never completed is the black-panel case and must look like it.
        let queued_only = StartupTiming {
            queue_ms: Some(250),
            ..StartupTiming::default()
        };
        assert!(queued_only.line().ends_with("queue=250ms present=none"));
    }

    #[test]
    fn stage_detail_is_reduced_to_short_tokens() {
        assert_eq!(detail_tokens("backend init"), "backend_init");
        assert_eq!(detail_tokens("/dev/dri/card0"), "dev_dri_card0");
        assert_eq!(detail_tokens(""), "none");
        assert_eq!(detail_tokens("   "), "none");
        assert!(!detail_tokens("fd 7 leaked").contains('/'));
        assert_eq!(detail_tokens(&"a".repeat(200)).len(), MAX_DETAIL);
    }

    /// X11 is optional: a spawn failure is a `status=fail` line that also says `continuing`, and the
    /// session keeps running. The error text may be truncated; the tokens that matter come first.
    #[test]
    fn xwayland_failure_is_reported_as_non_fatal() {
        let detail = xwayland_unavailable_detail(&"missing");
        let line = stage_text(Stage::Xwayland, StageStatus::Fail, &detail);
        assert!(
            line.starts_with(
                "FLAMEWM-WAYLAND-STARTUP stage=xwayland status=fail code=5 \
                 detail=continuing_no_x11_client_autostart_skipped_error_missing"
            ),
            "{line}"
        );
        // A pathological error message cannot push the fixed tokens out of the field.
        let long = xwayland_unavailable_detail(&"x".repeat(200));
        let line = stage_text(Stage::Xwayland, StageStatus::Fail, &long);
        assert!(
            line.contains("detail=continuing_no_x11_client_autostart_skipped_error_"),
            "{line}"
        );
        assert!(!line.contains("status=ok"), "{line}");
    }

    #[test]
    fn take_attempt_stops_exactly_at_the_budget() {
        use super::take_attempt;
        let mut used = 0_u32;
        for _ in 0..3 {
            assert!(take_attempt(&mut used, 3));
        }
        assert_eq!(used, 3);
        assert!(!take_attempt(&mut used, 3));
        assert!(!take_attempt(&mut used, 3));
        assert_eq!(used, 3, "a spent budget must not count further");
        let mut zero = 0_u32;
        assert!(!take_attempt(&mut zero, 0));
    }

    /// The wrapper's exit watchdog reads `stage=ready` with `code=6`: the field order and the trailing
    /// `t=<ms>ms` timestamp must stay exactly this, or a failure report silently loses its evidence.
    #[test]
    fn stage_text_keeps_the_documented_field_order_and_the_timestamp() {
        let line = stage_text(Stage::Socket, StageStatus::Ok, "wayland-flame");
        let (head, stamp) = line.split_once(" t=").unwrap_or((line.as_str(), ""));
        assert_eq!(
            head,
            "FLAMEWM-WAYLAND-STARTUP stage=socket status=ok code=4 detail=wayland-flame"
        );
        let millis = stamp.strip_suffix("ms").unwrap_or("");
        assert!(
            !millis.is_empty() && millis.chars().all(|digit| digit.is_ascii_digit()),
            "{line}"
        );
        // The abort line must never look like a success to the watchdog.
        let abort = stage_text(Stage::Ready, StageStatus::Fail, "startup aborted: no seat");
        assert!(
            abort.starts_with(
                "FLAMEWM-WAYLAND-STARTUP stage=ready status=fail code=6 \
                 detail=startup_aborted_no_seat t="
            ),
            "{abort}"
        );
    }
}
