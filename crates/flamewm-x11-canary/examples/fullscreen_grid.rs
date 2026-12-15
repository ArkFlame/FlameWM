//! Uniform marker-coloured grid client for `scripts/fullscreen-frames`.
//!
//! usage: fullscreen_grid --mode windowed|fullscreen|or [--size WxH] [--marker R,G,B]
//!
//! The window paints one uniform colour so the frame harness can verify content geometry:
//! the corners inside the content rectangle must match the marker, and the compositor's own
//! letterbox bars are the only dark pixels. `fullscreen` asks the WM for
//! `_NET_WM_STATE_FULLSCREEN` after mapping; `or` creates an override-redirect window; `windowed`
//! maps a normal managed window. It never reads or writes anything but the X connection.

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageData, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
    EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

fn parse_size(text: &str) -> Result<(u16, u16), String> {
    let (w, h) = text.split_once('x').ok_or("--size wants WxH")?;
    Ok((
        w.parse().map_err(|_| "bad --size width")?,
        h.parse().map_err(|_| "bad --size height")?,
    ))
}

fn parse_marker(text: &str) -> Result<u32, String> {
    let mut channels = text.split(',').map(|value| value.parse::<u32>());
    let (Some(Ok(r)), Some(Ok(g)), Some(Ok(b))) =
        (channels.next(), channels.next(), channels.next())
    else {
        return Err("--marker wants R,G,B".into());
    };
    if r > 255 || g > 255 || b > 255 {
        return Err("--marker channels must be 0..255".into());
    }
    Ok((r << 16) | (g << 8) | b)
}

fn intern(conn: &RustConnection, name: &str) -> Result<u32, String> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| format!("intern {name}: {e}"))?
        .reply()
        .map_err(|e| format!("intern reply {name}: {e}"))
        .map(|reply| reply.atom)
}

fn ask_fullscreen(conn: &RustConnection, root: u32, window: u32) -> Result<(), String> {
    let state = intern(conn, "_NET_WM_STATE")?;
    let fullscreen = intern(conn, "_NET_WM_STATE_FULLSCREEN")?;
    let event = ClientMessageEvent::new(
        32,
        window,
        state,
        ClientMessageData::from([1, fullscreen, 0, 1, 0]),
    );
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )
    .map_err(|e| format!("send fullscreen request: {e}"))?
    .check()
    .map_err(|e| format!("fullscreen request: {e}"))
}

fn main() -> Result<(), String> {
    let mut mode = String::from("fullscreen");
    let mut size = (640u16, 480u16);
    let mut marker = 0x00FF_00FFu32;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => mode = args.next().ok_or("--mode wants a value")?,
            "--size" => size = parse_size(&args.next().ok_or("--size wants WxH")?)?,
            "--marker" => marker = parse_marker(&args.next().ok_or("--marker wants R,G,B")?)?,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if !matches!(mode.as_str(), "windowed" | "fullscreen" | "or") {
        return Err(format!("bad --mode {mode}"));
    }
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("connect: {e}"))?;
    let screen = &conn.setup().roots[screen];
    let root = screen.root;
    let window = conn.generate_id().map_err(|e| format!("window id: {e}"))?;
    conn.create_window(
        screen.root_depth,
        window,
        root,
        0,
        0,
        size.0,
        size.1,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(marker)
            .override_redirect(u32::from(mode == "or")),
    )
    .map_err(|e| format!("create window: {e}"))?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"FlameWM Fullscreen Grid",
    )
    .map_err(|e| format!("wm name: {e}"))?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"flamewm-grid\0FlameWM Grid\0",
    )
    .map_err(|e| format!("wm class: {e}"))?;
    // The frame harness waits for a viewable window whose _NET_WM_PID matches the process.
    let pid_atom = intern(&conn, "_NET_WM_PID")?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        pid_atom,
        AtomEnum::CARDINAL,
        &[std::process::id()],
    )
    .map_err(|e| format!("wm pid: {e}"))?;
    conn.map_window(window).map_err(|e| format!("map: {e}"))?;
    conn.flush().map_err(|e| format!("flush: {e}"))?;
    if mode == "fullscreen" {
        ask_fullscreen(&conn, root, window)?;
        conn.flush().map_err(|e| format!("flush fullscreen: {e}"))?;
    }
    loop {
        let event = conn.wait_for_event().map_err(|e| format!("event: {e}"))?;
        match event {
            Event::Expose(expose) if expose.count == 0 => {
                conn.clear_area(false, window, 0, 0, 0, 0)
                    .map_err(|e| format!("clear: {e}"))?;
                conn.flush().map_err(|e| format!("flush clear: {e}"))?;
            }
            Event::ClientMessage(message) => {
                let delete = intern(&conn, "WM_DELETE_WINDOW")?;
                if message.data.as_data32()[0] == delete {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}
