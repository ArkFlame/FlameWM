//! Repro fixture for the popup-corner bug. Run it as a client of a FlameWM X server (XWayland or
//! Xvfb). It maps three X windows with fixed, distinct colours:
//! - a green `_NET_WM_WINDOW_TYPE_DESKTOP` window covering the root: the "wallpaper" layer,
//! - a solid red normal window: the "window content" a popup corner should reveal,
//! - a 32-bit ARGB override-redirect `_NET_WM_WINDOW_TYPE_POPUP_MENU` overlapping the red window's
//!   corner, with a dark rounded body and fully transparent pixels outside its arc.
//!
//! Expected correct frame: the popup's rounded corners show red (the window beneath), not green.
//! It sets no `_FLAMEWM_DOCK_CORNER_RADIUS`, the same as the shell's popups.
//!
//! usage: `DISPLAY=:N popup_corner_fixture` (keeps running until killed)

use x11rb::COPY_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ColormapAlloc, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    ImageFormat, PropMode, VisualClass, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

const DESKTOP_RGB: u32 = 0x0000_ff00;
const WINDOW_RGB: u32 = 0x00ff_0000;
const RED_WINDOW: (i16, i16, u16, u16) = (120, 120, 620, 420);
// Inside the red window on all four corners, so a corner showing green is the wallpaper leaking in.
const POPUP: (i16, i16, u16, u16) = (420, 260, 300, 200);
const POPUP_RADIUS: u32 = 28;
const POPUP_FILL: [u8; 3] = [0x30, 0x30, 0x30];

/// Premultiplied BGRA rows for a `w` x `h` rounded rect of `fill`, antialiased over `radius`.
fn rounded_popup_bgra(w: u32, h: u32, radius: u32, fill: [u8; 3]) -> Vec<u8> {
    let (wf, hf) = (w as f32, h as f32);
    let r = (radius as f32).min(wf / 2.0).min(hf / 2.0);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (lx, ly) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = lx.clamp(r, wf - r);
            let cy = ly.clamp(r, hf - r);
            let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
            let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
            let alpha = (coverage * 255.0).round() as u32;
            let channel = |c: u8| ((u32::from(c) * alpha + 127) / 255) as u8;
            out.extend_from_slice(&[
                channel(fill[2]),
                channel(fill[1]),
                channel(fill[0]),
                alpha as u8,
            ]);
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen_num) = x11rb::connect(None)?;
    let screen = conn.setup().roots[screen_num].clone();
    let root = screen.root;

    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    };
    let type_atom = atom("_NET_WM_WINDOW_TYPE")?;
    let desktop_type = atom("_NET_WM_WINDOW_TYPE_DESKTOP")?;
    let popup_type = atom("_NET_WM_WINDOW_TYPE_POPUP_MENU")?;

    // Wallpaper: full-root green window typed as the desktop.
    let desktop = conn.generate_id()?;
    conn.create_window(
        COPY_FROM_PARENT as u8,
        desktop,
        root,
        0,
        0,
        screen.width_in_pixels,
        screen.height_in_pixels,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new().background_pixel(DESKTOP_RGB),
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        desktop,
        type_atom,
        AtomEnum::ATOM,
        &[desktop_type],
    )?;
    conn.map_window(desktop)?;

    // Window content: a solid red normal window under the popup corner.
    let red = conn.generate_id()?;
    let (rx, ry, rw, rh) = RED_WINDOW;
    conn.create_window(
        COPY_FROM_PARENT as u8,
        red,
        root,
        rx,
        ry,
        rw,
        rh,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .background_pixel(WINDOW_RGB)
            .event_mask(EventMask::EXPOSURE),
    )?;
    conn.map_window(red)?;

    // Popup: 32-bit ARGB, override-redirect, transparent outside the rounded body.
    let depth32 = screen
        .allowed_depths
        .iter()
        .find(|depth| depth.depth == 32)
        .ok_or("no 32-bit depth on this server")?;
    let visual = depth32
        .visuals
        .iter()
        .find(|visual| visual.class == VisualClass::TRUE_COLOR)
        .ok_or("no 32-bit TrueColor visual")?
        .visual_id;
    let colormap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual)?;
    let popup = conn.generate_id()?;
    let (px, py, pw, ph) = POPUP;
    conn.create_window(
        32,
        popup,
        root,
        px,
        py,
        pw,
        ph,
        0,
        WindowClass::INPUT_OUTPUT,
        visual,
        &CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colormap)
            .override_redirect(1)
            .event_mask(EventMask::EXPOSURE),
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        popup,
        type_atom,
        AtomEnum::ATOM,
        &[popup_type],
    )?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, popup, &CreateGCAux::new())?;
    let pixels = rounded_popup_bgra(u32::from(pw), u32::from(ph), POPUP_RADIUS, POPUP_FILL);
    conn.map_window(popup)?;
    // The WM raises the managed red window above this override-redirect popup on startup, which
    // would hide the popup entirely. Raise it explicitly so the corner test has a popup on top.
    conn.configure_window(
        popup,
        &x11rb::protocol::xproto::ConfigureWindowAux::new()
            .stack_mode(x11rb::protocol::xproto::StackMode::ABOVE),
    )?;
    conn.flush()?;
    eprintln!("popup_corner_fixture: desktop={desktop} red={red} popup={popup}");

    // The popup's pixels are repainted on every Expose: a window the WM remaps or redirects loses
    // a one-off put_image, which made the first capture show no popup at all.
    loop {
        let event = conn.wait_for_event()?;
        if let x11rb::protocol::Event::Expose(expose) = event {
            if expose.window == popup && expose.count == 0 {
                conn.put_image(
                    ImageFormat::Z_PIXMAP,
                    popup,
                    gc,
                    pw,
                    ph,
                    0,
                    0,
                    0,
                    32,
                    &pixels,
                )?;
                conn.flush()?;
            }
        }
    }
}
