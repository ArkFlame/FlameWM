//! Synthetic pointer and key input through XTEST, for driving a nested X display in captures.
//!
//! usage:
//!   cargo run -p flamewm-x11-canary --example xtest_input -- <display> move <x> <y>
//!   cargo run -p flamewm-x11-canary --example xtest_input -- <display> click <x> <y> [button]
//!   cargo run -p flamewm-x11-canary --example xtest_input -- <display> key <keycode>
//!
//! Coordinates are root pixels of the display. Escape is keycode 9 on the usual evdev keymap.

use x11rb::CURRENT_TIME;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::KEY_PRESS_EVENT;
use x11rb::protocol::xproto::KEY_RELEASE_EVENT;
use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

fn fake(
    conn: &RustConnection,
    root: u32,
    kind: u8,
    detail: u8,
    x: i16,
    y: i16,
) -> Result<(), String> {
    conn.xtest_fake_input(kind, detail, CURRENT_TIME, root, x, y, 0)
        .map_err(|e| format!("xtest request: {e}"))?
        .check()
        .map_err(|e| format!("xtest reply: {e}"))?;
    conn.flush().map_err(|e| format!("flush: {e}"))
}

fn parse<T: std::str::FromStr>(args: &[String], index: usize, name: &str) -> Result<T, String> {
    args.get(index)
        .ok_or_else(|| format!("missing {name}"))?
        .parse()
        .map_err(|_| format!("bad {name}"))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let display = args.first().ok_or("missing display")?.clone();
    let action = args.get(1).ok_or("missing action")?.clone();
    let (conn, screen) =
        x11rb::connect(Some(&display)).map_err(|e| format!("connect {display}: {e}"))?;
    let root = conn.setup().roots[screen].root;
    match action.as_str() {
        "move" => {
            let x: i16 = parse(&args, 2, "x")?;
            let y: i16 = parse(&args, 3, "y")?;
            fake(&conn, root, MOTION_NOTIFY_EVENT, 0, x, y)?;
        }
        "click" => {
            let x: i16 = parse(&args, 2, "x")?;
            let y: i16 = parse(&args, 3, "y")?;
            let button: u8 = args.get(4).map_or(Ok(3), |_| parse(&args, 4, "button"))?;
            fake(&conn, root, MOTION_NOTIFY_EVENT, 0, x, y)?;
            fake(&conn, root, BUTTON_PRESS_EVENT, button, x, y)?;
            fake(&conn, root, BUTTON_RELEASE_EVENT, button, x, y)?;
        }
        "key" => {
            let keycode: u8 = parse(&args, 2, "keycode")?;
            fake(&conn, root, KEY_PRESS_EVENT, keycode, 0, 0)?;
            fake(&conn, root, KEY_RELEASE_EVENT, keycode, 0, 0)?;
        }
        other => return Err(format!("unknown action {other}")),
    }
    Ok(())
}
