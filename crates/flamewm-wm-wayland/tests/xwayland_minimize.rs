//! End-to-end X11 iconify checks.
//!
//! A real X client sends ICCCM `WM_CHANGE_STATE(IconicState)` to the root window, as `XIconifyWindow`
//! does. The window manager must hide the window, publish `_NET_WM_STATE_HIDDEN` and
//! `WM_STATE = IconicState`, keep the window managed, and undo all of it on `WM_CHANGE_STATE(NormalState)`.
//!
//! Two sessions are covered: the `XWayland` windows of the nested `flamewm-wayland` compositor, and the
//! native X11 session of the `flamewm` WM (its binary path comes from `FLAMEWM_X11_WM`).
//!
//! Isolation: each test starts its own Xvfb and never reads the user's `DISPLAY`.
//! `scripts/xwayland-minimize-check` runs them inside `bwrap` (private `/tmp`, PID and network
//! namespaces). The tests are `#[ignore]`d so a plain `cargo test` does not need Xvfb.
//!
//! Waits block on X events (no sleep loops). A watchdog ends the run if an event never arrives.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use x11rb::COPY_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
    EventMask, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const READY_TIMEOUT: Duration = Duration::from_secs(60);
const WATCHDOG: Duration = Duration::from_secs(120);
const ICONIC: u32 = 3;
const NORMAL: u32 = 1;

/// Kills its child on drop so a failed assertion leaves no compositor, WM or Xvfb behind.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts this test's own Xvfb and returns it with its display name (`:N`).
fn start_xvfb() -> (Guard, String) {
    // `-displayfd` writes the display number once Xvfb listens, so no polling is needed.
    let mut xvfb = Command::new("Xvfb")
        .args([
            "-displayfd",
            "1",
            "-nolisten",
            "tcp",
            "-screen",
            "0",
            "1280x800x24",
            "-noreset",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn Xvfb");
    let mut display_line = String::new();
    let xvfb_stdout = xvfb.stdout.take().expect("Xvfb stdout");
    BufReader::new(xvfb_stdout)
        .read_line(&mut display_line)
        .expect("read Xvfb display number");
    (Guard(xvfb), format!(":{}", display_line.trim()))
}

/// A fresh runtime and settings directory under this test's private `TMPDIR`.
fn test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flamewm-{tag}-{}", std::process::id()));
    let runtime = dir.join("runtime");
    fs::create_dir_all(&runtime).expect("create runtime dir");
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).expect("chmod runtime dir");
    fs::write(dir.join("settings.toml"), "revision=2\n").expect("write settings");
    eprintln!("logs: {}", dir.display());
    dir
}

/// Runs the watchdog: a stuck wait ends the run with a failure instead of hanging the harness.
fn arm_watchdog() {
    thread::spawn(|| {
        thread::sleep(WATCHDOG);
        eprintln!("FAIL: iconify check exceeded {WATCHDOG:?}");
        std::process::exit(1);
    });
}

/// `format=32` property as raw words; `None` when the property is absent.
fn words(conn: &RustConnection, window: Window, atom: u32, ty: u32) -> Option<Vec<u32>> {
    let reply = conn
        .get_property(false, window, atom, ty, 0, 64)
        .ok()?
        .reply()
        .ok()?;
    reply.value32().map(Iterator::collect)
}

/// The current `_NET_WM_STATE` of `window` contains `_NET_WM_STATE_HIDDEN`.
fn hidden(conn: &RustConnection, window: Window, net_state: u32, hidden_atom: u32) -> bool {
    words(conn, window, net_state, AtomEnum::ATOM.into())
        .is_some_and(|states| states.contains(&hidden_atom))
}

/// The ICCCM `WM_STATE` state field (first word), if written.
fn wm_state(conn: &RustConnection, window: Window, wm_state_atom: u32) -> Option<u32> {
    words(conn, window, wm_state_atom, wm_state_atom).and_then(|words| words.first().copied())
}

/// Blocks on X events until `done` holds. Every property change on the window or root arrives as an
/// event, so a change made between the check and the wait still wakes the loop.
fn wait_until(conn: &RustConnection, what: &str, mut done: impl FnMut(&RustConnection) -> bool) {
    while !done(conn) {
        conn.wait_for_event()
            .unwrap_or_else(|error| panic!("X connection lost while waiting for {what}: {error}"));
    }
}

fn send_change_state(
    conn: &RustConnection,
    root: Window,
    window: Window,
    change_state: u32,
    state: u32,
) {
    let event = ClientMessageEvent::new(32, window, change_state, [state, 0, 0, 0, 0]);
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )
    .expect("send WM_CHANGE_STATE");
    conn.flush().expect("flush WM_CHANGE_STATE");
}

/// The shared probe. Creates one normal window, waits until the WM manages it (`WM_STATE` Normal),
/// then iconifies it with `WM_CHANGE_STATE` and restores it, twice. Each step waits for the published
/// EWMH and ICCCM state. `who` names the session in failure messages.
fn probe_iconify(conn: &RustConnection, root: Window, who: &str, dir: &Path) {
    let intern = |name: &str| {
        conn.intern_atom(false, name.as_bytes())
            .expect("intern atom")
            .reply()
            .expect("intern atom reply")
            .atom
    };
    let change_state = intern("WM_CHANGE_STATE");
    let net_state = intern("_NET_WM_STATE");
    let net_hidden = intern("_NET_WM_STATE_HIDDEN");
    let wm_state_atom = intern("WM_STATE");

    let window = conn.generate_id().expect("window id");
    conn.create_window(
        COPY_FROM_PARENT as u8,
        window,
        root,
        40,
        40,
        320,
        240,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
    )
    .expect("create window");
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"iconify-probe",
    )
    .expect("set WM_NAME");
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .expect("watch root");
    conn.map_window(window).expect("map window");
    conn.flush().expect("flush");

    wait_until(conn, &format!("{who}: the window to be managed"), |conn| {
        wm_state(conn, window, wm_state_atom) == Some(NORMAL)
    });
    assert!(
        !hidden(conn, window, net_state, net_hidden),
        "{who}: a new window starts visible; see {}",
        dir.display()
    );

    send_change_state(conn, root, window, change_state, ICONIC);
    wait_until(
        conn,
        &format!("{who}: WM_CHANGE_STATE(Iconic) to publish HIDDEN and IconicState"),
        |conn| {
            hidden(conn, window, net_state, net_hidden)
                && wm_state(conn, window, wm_state_atom) == Some(ICONIC)
        },
    );
    conn.get_geometry(window)
        .expect("query geometry")
        .reply()
        .unwrap_or_else(|error| panic!("{who}: iconified window is gone: {error}"));

    send_change_state(conn, root, window, change_state, NORMAL);
    wait_until(
        conn,
        &format!("{who}: WM_CHANGE_STATE(Normal) to clear HIDDEN and restore NormalState"),
        |conn| {
            !hidden(conn, window, net_state, net_hidden)
                && wm_state(conn, window, wm_state_atom) == Some(NORMAL)
        },
    );

    // Second round: publication must follow every minimize, not only the first.
    send_change_state(conn, root, window, change_state, ICONIC);
    wait_until(
        conn,
        &format!("{who}: a second iconify to publish HIDDEN"),
        |conn| hidden(conn, window, net_state, net_hidden),
    );
}

/// `XWayland` windows of the nested compositor: `flamewm-wayland` (this crate's own binary).
#[test]
#[ignore = "starts a private Xvfb and compositor; run scripts/xwayland-minimize-check"]
fn x11_iconify_hides_publishes_state_and_restores() {
    arm_watchdog();
    let dir = test_dir("xwayland-iconify");
    let (_xvfb, x_display) = start_xvfb();

    let socket = format!("flame-iconify-{}", std::process::id());
    let mut compositor = Command::new(env!("CARGO_BIN_EXE_flamewm-wayland"))
        .env_remove("WAYLAND_DISPLAY")
        .env("DISPLAY", &x_display)
        .env("XDG_RUNTIME_DIR", dir.join("runtime"))
        .env("FLAMEWM_WAYLAND_BACKEND", "winit")
        .env("FLAMEWM_SETTINGS_PATH", dir.join("settings.toml"))
        .env("FLAMEWM_WAYLAND_SOCKET", &socket)
        .env("FLAMEWM_WAYLAND_AUTOSTART", "")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn flamewm-wayland");
    let stderr = compositor.stderr.take().expect("compositor stderr");
    let (lines_tx, lines_rx) = mpsc::channel::<String>();
    let log_path = dir.join("compositor.log");
    thread::spawn(move || {
        let mut log = fs::File::create(log_path).expect("create compositor log");
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = writeln!(log, "{line}");
            let _ = lines_tx.send(line);
        }
    });
    let mut compositor = Guard(compositor);

    let marker = "XWayland ready on DISPLAY=";
    let x_wayland = loop {
        let line = lines_rx
            .recv_timeout(READY_TIMEOUT)
            .unwrap_or_else(|_| panic!("XWayland never reported ready; see {}", dir.display()));
        if let Some(index) = line.find(marker) {
            break line[index + marker.len()..].trim().to_owned();
        }
    };

    let (conn, screen) = RustConnection::connect(Some(&x_wayland))
        .unwrap_or_else(|error| panic!("connect to XWayland {x_wayland}: {error}"));
    let root = conn.setup().roots[screen].root;
    probe_iconify(&conn, root, "XWayland", &dir);
    assert!(
        compositor
            .0
            .try_wait()
            .expect("compositor status")
            .is_none(),
        "compositor exited during the iconify check; see {}",
        dir.display()
    );
    eprintln!(
        "PASS: XWayland iconify hid the window, published HIDDEN and IconicState, restored both, and repeated"
    );
}

/// Native X11 session: the `flamewm` WM on its own Xvfb. Needs `FLAMEWM_X11_WM` (the WM binary).
#[test]
#[ignore = "starts a private Xvfb and the flamewm X11 WM; run scripts/xwayland-minimize-check"]
fn native_x11_session_iconify_hides_publishes_state_and_restores() {
    arm_watchdog();
    let wm_bin = std::env::var("FLAMEWM_X11_WM").expect("FLAMEWM_X11_WM names the flamewm binary");
    let dir = test_dir("native-x11-iconify");
    let (_xvfb, x_display) = start_xvfb();

    let wm = Command::new(&wm_bin)
        .env_remove("WAYLAND_DISPLAY")
        .env("DISPLAY", &x_display)
        .env("XDG_RUNTIME_DIR", dir.join("runtime"))
        .env("FLAMEWM_SETTINGS_PATH", dir.join("settings.toml"))
        .env("FLAMEWM_AUTOSTART", "")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("spawn {wm_bin}: {error}"));
    let _wm = Guard(wm);

    let (conn, screen) = RustConnection::connect(Some(&x_display))
        .unwrap_or_else(|error| panic!("connect to {x_display}: {error}"));
    let root = conn.setup().roots[screen].root;
    // The WM claims the session by publishing `_NET_SUPPORTING_WM_CHECK` on the root.
    let supporting = conn
        .intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")
        .expect("intern atom")
        .reply()
        .expect("intern atom reply")
        .atom;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .expect("watch root");
    conn.flush().expect("flush");
    wait_until(&conn, "the flamewm WM to claim the session", |conn| {
        words(conn, root, supporting, AtomEnum::WINDOW.into())
            .is_some_and(|words| !words.is_empty())
    });
    probe_iconify(&conn, root, "native X11", &dir);
    eprintln!(
        "PASS: native X11 iconify hid the window, published HIDDEN and IconicState, restored both, and repeated"
    );
}
