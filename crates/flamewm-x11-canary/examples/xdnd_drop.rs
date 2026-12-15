//! Synthetic XDND drag source for the `FlameWM` desktop, for manual frame checks.
//!
//! Sends `XdndEnter`, `XdndPosition` (with the requested action), and `XdndDrop` to the window titled
//! "`FlameWM` Desktop", then serves `text/uri-list` for `XdndSelection` with the given file.
//!
//!   DISPLAY=:201 cargo run -p flamewm-x11-canary --example `xdnd_drop` -- <file> <move|copy|link> [x y]
//!
//! The source owns `XdndSelection` until the target converts it, then exits.

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SelectionNotifyEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME};

const TARGET_TITLE: &str = "FlameWM Desktop";

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let file = args
        .get(1)
        .ok_or("usage: xdnd_drop <file> <move|copy|link> [x y]")?;
    let action_name = args.get(2).map_or("move", String::as_str);
    let x: u32 = args
        .get(3)
        .map_or(Ok(640), |v| v.parse())
        .map_err(|e| format!("x: {e}"))?;
    let y: u32 = args
        .get(4)
        .map_or(Ok(400), |v| v.parse())
        .map_err(|e| format!("y: {e}"))?;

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
    let status = atom("XdndStatus")?;
    let drop_msg = atom("XdndDrop")?;
    let selection = atom("XdndSelection")?;
    let uri_list = atom("text/uri-list")?;
    let action = atom(match action_name {
        "copy" => "XdndActionCopy",
        "link" => "XdndActionLink",
        _ => "XdndActionMove",
    })?;

    let target = find_window(&conn, root, TARGET_TITLE, 0)?
        .ok_or_else(|| format!("no window titled '{TARGET_TITLE}'"))?;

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
    conn.set_selection_owner(source, selection, CURRENT_TIME)
        .map_err(|e| format!("own XdndSelection: {e}"))?;
    conn.flush().map_err(|e| format!("flush: {e}"))?;

    let send = |data: [u32; 5], kind: u32| -> Result<(), String> {
        let event = ClientMessageEvent::new(32, target, kind, data);
        conn.send_event(false, target, EventMask::NO_EVENT, event)
            .map_err(|e| format!("send client message: {e}"))?;
        conn.flush().map_err(|e| format!("flush: {e}"))
    };

    send([source, 5 << 24, uri_list, 0, 0], enter)?;
    send([source, 0, (x << 16) | y, CURRENT_TIME, action], position)?;
    wait_for(
        &conn,
        |event| matches!(event, Event::ClientMessage(m) if m.type_ == status),
    )?;
    eprintln!("xdnd_drop: XdndStatus received");
    send([source, 0, CURRENT_TIME, 0, 0], drop_msg)?;

    let bytes = uri_list_bytes(file)?;
    loop {
        let event = conn.wait_for_event().map_err(|e| format!("wait: {e}"))?;
        if let Event::SelectionRequest(request) = event {
            let property = if request.property == 0 {
                request.target
            } else {
                request.property
            };
            if request.target == uri_list {
                conn.change_property8(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    uri_list,
                    &bytes,
                )
                .map_err(|e| format!("set uri-list: {e}"))?;
            }
            let notify = SelectionNotifyEvent {
                response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: if request.target == uri_list {
                    property
                } else {
                    0
                },
            };
            conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify)
                .map_err(|e| format!("notify: {e}"))?;
            conn.flush().map_err(|e| format!("flush: {e}"))?;
            eprintln!("xdnd_drop: served {} bytes of uri-list", bytes.len());
            return Ok(());
        }
    }
}

fn wait_for(conn: &RustConnection, matches: impl Fn(&Event) -> bool) -> Result<(), String> {
    loop {
        let event = conn.wait_for_event().map_err(|e| format!("wait: {e}"))?;
        if matches(&event) {
            return Ok(());
        }
    }
}

fn uri_list_bytes(file: &str) -> Result<Vec<u8>, String> {
    let path = std::fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))?;
    Ok(format!("file://{}\r\n", path.display()).into_bytes())
}

/// Depth-first search of the window tree for a window whose `WM_NAME` contains `title`.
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
    if String::from_utf8_lossy(&name.value).contains(title) {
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
