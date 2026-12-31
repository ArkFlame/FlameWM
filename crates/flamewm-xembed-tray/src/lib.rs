//! XEmbed-to-StatusNotifierItem proxy for legacy X tray icons (Steam and similar).
//!
//! The design follows KDE's `xembed-sni-proxy`: the proxy owns `_NET_SYSTEM_TRAY_S0`, receives
//! `SYSTEM_TRAY_REQUEST_DOCK` client messages, captures each docked window offscreen, and republishes
//! it as a `StatusNotifierItem`. Clicks from the tray come back as synthetic X button events.
//!
//! The pure parts (dock-request decoding, the pixel conversion into the `IconPixmap` wire layout, the
//! mapping from a tray click to an X button, and the wire bytes of the forwarded click) live here.
//! [`x11::XEmbedTray`] is the X11 owner, [`export`] and [`bus`] are the D-Bus item, and [`run`] is
//! the reactor loop that joins them.

pub mod bus;
pub mod export;
pub mod run;
pub mod sni;
pub mod x11;

pub use run::run;
pub use x11::{TrayEvent, XEmbedTray};

/// `SYSTEM_TRAY_REQUEST_DOCK`, the opcode in `data.l[1]` of a `_NET_SYSTEM_TRAY_OPCODE` message.
pub const SYSTEM_TRAY_REQUEST_DOCK: u32 = 0;

/// X core event code of `ButtonPress`.
pub const BUTTON_PRESS_EVENT: u8 = 4;
/// X core event code of `ButtonRelease`.
pub const BUTTON_RELEASE_EVENT: u8 = 5;

/// Largest icon edge the proxy publishes. Matches the `StatusNotifierItem` host's pixmap bound of
/// 256 x 256 x 4 bytes in `flamewm-tray`. [`sni_pixels_from_zpixmap`] rejects a larger capture,
/// so the caller decides whether to scale it or skip that frame.
pub const MAX_ICON_EDGE: u32 = 256;

/// One captured icon: `argb` is in the `IconPixmap` layout (`ARGB32`, network byte order,
/// row-major, `width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedIcon {
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u8>,
}

/// Decodes a `_NET_SYSTEM_TRAY_OPCODE` client message. `data` is the 5-long `data.l` array:
/// `[timestamp, opcode, window, ...]`. Returns the window to dock, or `None` for any other opcode
/// or a null window. The caller has already matched the message type.
#[must_use]
pub fn dock_request_window(data: [u32; 5]) -> Option<u32> {
    (data[1] == SYSTEM_TRAY_REQUEST_DOCK && data[2] != 0).then_some(data[2])
}

/// Converts one captured icon into the `StatusNotifierItem` `IconPixmap` layout: `ARGB32`, network
/// byte order, row-major, `width * height * 4` bytes.
///
/// `bgra` is the X `ZPixmap` read-back at 32 bits per pixel on a little-endian server, so each
/// pixel is stored as `B, G, R, X` where `X` is alpha for `depth == 32` and padding otherwise.
/// Colours from a 32-bit visual are premultiplied by alpha (cairo and Qt write that way); the
/// output is non-premultiplied, which is what SNI hosts expect. Returns `None` if the size is zero,
/// exceeds [`MAX_ICON_EDGE`], or does not match the byte count.
#[must_use]
pub fn sni_pixels_from_zpixmap(bgra: &[u8], width: u32, height: u32, depth: u8) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > MAX_ICON_EDGE || height > MAX_ICON_EDGE {
        return None;
    }
    let pixels = (width as usize).checked_mul(height as usize)?;
    if bgra.len() != pixels.checked_mul(4)? {
        return None;
    }
    let has_alpha = depth == 32;
    let mut out = Vec::with_capacity(pixels * 4);
    for pixel in bgra.as_chunks::<4>().0 {
        let (blue, green, red, x) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        if has_alpha {
            out.push(x);
            out.push(unpremultiply(red, x));
            out.push(unpremultiply(green, x));
            out.push(unpremultiply(blue, x));
        } else {
            out.extend_from_slice(&[0xFF, red, green, blue]);
        }
    }
    Some(out)
}

/// Reverses premultiplication for one channel, rounding to nearest and saturating at 255.
fn unpremultiply(channel: u8, alpha: u8) -> u8 {
    match alpha {
        0 => 0,
        255 => channel,
        alpha => {
            let alpha = u32::from(alpha);
            let value = (u32::from(channel) * 255 + alpha / 2) / alpha;
            u8::try_from(value.min(255)).unwrap_or(u8::MAX)
        }
    }
}

/// A click the tray host forwards to a docked icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayClick {
    /// `StatusNotifierItem` `Activate`: the primary (left) button.
    Activate,
    /// `StatusNotifierItem` `SecondaryActivate`: the middle button.
    SecondaryActivate,
    /// `StatusNotifierItem` `ContextMenu`: the secondary (right) button, which the icon's own
    /// application answers with its menu.
    ContextMenu,
}

impl TrayClick {
    /// The X core button number sent to the embedded window.
    #[must_use]
    pub const fn x_button(self) -> u8 {
        match self {
            Self::Activate => 1,
            Self::SecondaryActivate => 2,
            Self::ContextMenu => 3,
        }
    }
}

/// The point, in the icon's own coordinates, where a forwarded click lands: the centre of the
/// captured area. Clamped so a zero or oversized geometry still yields a point inside the icon.
#[must_use]
pub fn click_point(width: u32, height: u32) -> (i16, i16) {
    let centre = |edge: u32| i16::try_from(edge / 2).unwrap_or(i16::MAX);
    (centre(width), centre(height))
}

/// Clamps a root-space coordinate into the signed 16-bit field the X wire format uses.
#[must_use]
pub fn wire_coordinate(value: i32) -> i16 {
    i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}

/// The 32-byte `ButtonPress` (`response` = [`BUTTON_PRESS_EVENT`]) or `ButtonRelease` wire event
/// that KDE's proxy sends for a click. `window` is the event window, `root` the root window.
/// `root_point` is the pointer position on the screen; `event_point` is the position inside
/// `window`, the icon's centre. Multi-byte fields use the host's native byte order, which is the
/// order the X connection is set up with.
#[must_use]
pub fn button_event(
    response: u8,
    window: u32,
    root: u32,
    button: u8,
    root_point: (i16, i16),
    event_point: (i16, i16),
    time: u32,
) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = response;
    event[1] = button;
    // Bytes 2..4 are the sequence number, which the server fills in.
    event[4..8].copy_from_slice(&time.to_ne_bytes());
    event[8..12].copy_from_slice(&root.to_ne_bytes());
    event[12..16].copy_from_slice(&window.to_ne_bytes());
    // Bytes 16..20 are the child window, which is none (zero).
    event[20..22].copy_from_slice(&root_point.0.to_ne_bytes());
    event[22..24].copy_from_slice(&root_point.1.to_ne_bytes());
    event[24..26].copy_from_slice(&event_point.0.to_ne_bytes());
    event[26..28].copy_from_slice(&event_point.1.to_ne_bytes());
    // Bytes 28..30 are the modifier and button state, which is clear.
    event[30] = 1; // same_screen
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_request_reads_the_window_after_the_timestamp_and_opcode() {
        assert_eq!(
            dock_request_window([1234, SYSTEM_TRAY_REQUEST_DOCK, 0x0040_0007, 0, 0]),
            Some(0x0040_0007)
        );
    }

    #[test]
    fn dock_request_ignores_other_opcodes_and_null_windows() {
        // SYSTEM_TRAY_BEGIN_MESSAGE (1) and CANCEL_MESSAGE (2) carry no window to dock.
        assert_eq!(dock_request_window([0, 1, 0x40_0007, 0, 0]), None);
        assert_eq!(dock_request_window([0, 2, 0x40_0007, 0, 0]), None);
        assert_eq!(
            dock_request_window([0, SYSTEM_TRAY_REQUEST_DOCK, 0, 0, 0]),
            None
        );
    }

    #[test]
    fn opaque_depth_24_pixel_becomes_full_alpha_argb_in_network_order() {
        // One pixel stored as B=0x10 G=0x20 R=0x30 X=0x00.
        let out = sni_pixels_from_zpixmap(&[0x10, 0x20, 0x30, 0x00], 1, 1, 24).unwrap();
        assert_eq!(out, vec![0xFF, 0x30, 0x20, 0x10]);
    }

    #[test]
    fn depth_32_premultiplied_pixel_is_unpremultiplied_to_its_colour() {
        // Half-transparent white, premultiplied: channels 128, alpha 128 -> colour 255.
        let out = sni_pixels_from_zpixmap(&[128, 128, 128, 128], 1, 1, 32).unwrap();
        assert_eq!(out, vec![128, 255, 255, 255]);
    }

    #[test]
    fn fully_transparent_pixel_has_zero_colour_and_alpha() {
        let out = sni_pixels_from_zpixmap(&[9, 9, 9, 0], 1, 1, 32).unwrap();
        assert_eq!(out, vec![0, 0, 0, 0]);
    }

    #[test]
    fn unpremultiply_saturates_instead_of_overflowing() {
        // Corrupt input where a channel exceeds its alpha must still stay in range.
        assert_eq!(unpremultiply(200, 1), 255);
        assert_eq!(unpremultiply(255, 255), 255);
    }

    #[test]
    fn size_and_byte_count_are_validated() {
        assert_eq!(sni_pixels_from_zpixmap(&[], 0, 1, 24), None);
        assert_eq!(sni_pixels_from_zpixmap(&[0; 4], 1, 2, 24), None);
        let too_wide = vec![0u8; (MAX_ICON_EDGE as usize + 1) * 4];
        assert_eq!(
            sni_pixels_from_zpixmap(&too_wide, MAX_ICON_EDGE + 1, 1, 24),
            None
        );
    }

    #[test]
    fn largest_icon_round_trips_within_the_host_bound() {
        let edge = MAX_ICON_EDGE as usize;
        let bgra = vec![0u8; edge * edge * 4];
        let out = sni_pixels_from_zpixmap(&bgra, MAX_ICON_EDGE, MAX_ICON_EDGE, 24).unwrap();
        assert_eq!(out.len(), edge * edge * 4);
        assert!(out.len() <= 256 * 256 * 4);
    }

    #[test]
    fn tray_clicks_map_to_the_sni_buttons() {
        assert_eq!(TrayClick::Activate.x_button(), 1);
        assert_eq!(TrayClick::SecondaryActivate.x_button(), 2);
        assert_eq!(TrayClick::ContextMenu.x_button(), 3);
    }

    #[test]
    fn click_point_is_the_centre_and_stays_inside_the_icon() {
        assert_eq!(click_point(24, 24), (12, 12));
        assert_eq!(click_point(0, 0), (0, 0));
        let (x, y) = click_point(u32::MAX, u32::MAX);
        assert!(x >= 0 && y >= 0);
    }

    #[test]
    fn button_event_lays_out_the_core_wire_fields() {
        let bytes = button_event(
            BUTTON_PRESS_EVENT,
            0x0040_0007,
            0x100,
            1,
            (700, 400),
            (12, 9),
            77,
        );
        assert_eq!(bytes[0], BUTTON_PRESS_EVENT);
        assert_eq!(bytes[1], 1);
        assert_eq!(u32::from_ne_bytes(bytes[4..8].try_into().unwrap()), 77);
        assert_eq!(u32::from_ne_bytes(bytes[8..12].try_into().unwrap()), 0x100);
        assert_eq!(
            u32::from_ne_bytes(bytes[12..16].try_into().unwrap()),
            0x0040_0007
        );
        assert_eq!(i16::from_ne_bytes(bytes[20..22].try_into().unwrap()), 700);
        assert_eq!(i16::from_ne_bytes(bytes[22..24].try_into().unwrap()), 400);
        assert_eq!(i16::from_ne_bytes(bytes[24..26].try_into().unwrap()), 12);
        assert_eq!(i16::from_ne_bytes(bytes[26..28].try_into().unwrap()), 9);
        assert_eq!(bytes[30], 1);
    }

    #[test]
    fn release_carries_the_release_code_and_the_clicked_button() {
        let button = TrayClick::ContextMenu.x_button();
        let bytes = button_event(BUTTON_RELEASE_EVENT, 7, 1, button, (0, 0), (0, 0), 0);
        assert_eq!(bytes[0], BUTTON_RELEASE_EVENT);
        assert_eq!(bytes[1], 3);
    }

    #[test]
    fn wire_coordinates_saturate_instead_of_wrapping() {
        assert_eq!(wire_coordinate(-5), -5);
        assert_eq!(wire_coordinate(i32::MAX), i16::MAX);
        assert_eq!(wire_coordinate(i32::MIN), i16::MIN);
    }
}
