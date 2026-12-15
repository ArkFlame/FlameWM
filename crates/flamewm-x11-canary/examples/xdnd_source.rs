//! Synthetic XDND drag source that hovers over a taskbar entry, for the drag-hover activation check.
//!
//! Grabs the pointer, sends `XdndEnter` and then `XdndPosition` every 100 ms at root coordinates
//! `(x, y)` over the taskbar surface for `hold_ms` (default 1200), then sends `XdndLeave`. It never
//! drops, so no selection is requested and no file is opened. Nothing is sent to windows other
//! than the taskbar surface.
//!
//!   DISPLAY=:301 cargo run -p flamewm-x11-canary --example `xdnd_source` -- <x> <y> [`hold_ms`] [title]
//!
//! `title` defaults to "`FlameWM` panel", the `WM_NAME` of the floating taskbar surface.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME};

const DEFAULT_TITLE: &str = "FlameWM panel";
const PULSE: Duration = Duration::from_millis(100);

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: xdnd_source <x> <y> [hold_ms] [title]";
    let parse = |index: usize, default: Option<u32>| -> Result<u32, String> {
        match (args.get(index), default) {
            (Some(v), _) => v.parse().map_err(|e| format!("arg {index}: {e}")),
            (None, Some(default)) => Ok(default),
            (None, None) => Err(usage.to_string()),
        }
    };
    let x = parse(1, None)?;
    let y = parse(2, None)?;
    let hold = Duration::from_millis(u64::from(parse(3, Some(1200))?));
    let title = args.get(4).map_or(DEFAULT_TITLE, String::as_str);

    let (conn, screen_num) = x11rb::connect(None).map_err(|e| format!("connect: {e}"))?;
    let root = conn.setup().roots[screen_num].root;
    let atom = |name: &str| -> Result<u32, String> {
        conn.intern_atom(false, name.as_bytes())
            .map_err(|e| format!("intern {name}: {e}"))?
            .reply()
            .map(|r| r.atom)
            .map_err(|e| format!("intern {name}: {e}"))
    };
    let enter = atom("XdndEnter")?;
    let position = atom("XdndPosition")?;
    let leave = atom("XdndLeave")?;
    let uri_list = atom("text/uri-list")?;
    let action = atom("XdndActionCopy")?;

    let target =
        find_window(&conn, root, title, 0)?.ok_or_else(|| format!("no window titled '{title}'"))?;

    let source = conn.generate_id().map_err(|e| format!("id: {e}"))?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        source,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )
    .map_err(|e| format!("create source: {e}"))?;

    let grab = conn
        .grab_pointer(
            false,
            root,
            EventMask::POINTER_MOTION | EventMask::BUTTON_RELEASE,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            x11rb::NONE,
            x11rb::NONE,
            CURRENT_TIME,
        )
        .map_err(|e| format!("grab pointer: {e}"))?
        .reply()
        .map_err(|e| format!("grab pointer: {e}"))?;
    if grab.status != GrabStatus::SUCCESS {
        return Err(format!("pointer grab refused: {:?}", grab.status));
    }

    let send = |data: [u32; 5], kind: u32| -> Result<(), String> {
        let event = ClientMessageEvent::new(32, target, kind, data);
        conn.send_event(false, target, EventMask::NO_EVENT, event)
            .map_err(|e| format!("send client message: {e}"))?;
        conn.flush().map_err(|e| format!("flush: {e}"))
    };

    send([source, 5 << 24, uri_list, 0, 0], enter)?;
    let started = Instant::now();
    let mut pulses = 0_u32;
    while started.elapsed() < hold {
        send([source, 0, (x << 16) | y, CURRENT_TIME, action], position)?;
        pulses += 1;
        std::thread::sleep(PULSE);
    }
    send([source, 0, 0, 0, 0], leave)?;
    conn.ungrab_pointer(CURRENT_TIME)
        .map_err(|e| format!("ungrab: {e}"))?;
    conn.flush().map_err(|e| format!("flush: {e}"))?;
    eprintln!(
        "xdnd_source: held {} ms over '{title}' at ({x},{y}) with {pulses} XdndPosition, then XdndLeave",
        started.elapsed().as_millis()
    );
    Ok(())
}

/// Depth-first search of the window tree for a window whose `WM_NAME` equals `title`.
fn find_window(
    conn: &RustConnection,
    window: Window,
    title: &str,
    depth: usize,
) -> Result<Option<Window>, String> {
    if depth > 4 {
        return Ok(None);
    }
    let name = conn
        .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
        .map_err(|e| format!("name: {e}"))?
        .reply()
        .map_err(|e| format!("name: {e}"))?;
    if String::from_utf8_lossy(&name.value) == title {
        return Ok(Some(window));
    }
    let tree = conn
        .query_tree(window)
        .map_err(|e| format!("tree: {e}"))?
        .reply()
        .map_err(|e| format!("tree: {e}"))?;
    for child in tree.children {
        if let Some(found) = find_window(conn, child, title, depth + 1)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}
