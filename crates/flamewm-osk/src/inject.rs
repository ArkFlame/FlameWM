//! Key injection through the compositor's virtual keyboard (`zwp_virtual_keyboard_v1`).
//!
//! The compositor applies each key through its own seat keyboard. Focus, modifiers and shortcuts
//! therefore behave as they do for a physical keyboard, and the focused window receives the key,
//! whether it is a Wayland client or an `XWayland` one. Keys are evdev codes (`KEY_A` = 30). The
//! compositor keeps its own keymap and modifier state, so this module sends only key transitions.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::time::Instant;

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use xkbcommon::xkb;

/// `XKB_KEYMAP_FORMAT_TEXT_V1`, the only format the protocol defines for a keymap.
const KEYMAP_FORMAT_TEXT_V1: u32 = 1;

/// Virtual keyboard on the seat, with the clock its timestamps count from.
pub struct Injector {
    keyboard: ZwpVirtualKeyboardV1,
    origin: Instant,
}

impl Injector {
    /// Creates the virtual keyboard on `seat` and uploads the keymap. The protocol refuses keys sent
    /// before a keymap, so the upload is the first request.
    pub fn new<D>(
        manager: &ZwpVirtualKeyboardManagerV1,
        seat: &WlSeat,
        qh: &QueueHandle<D>,
    ) -> Result<Self, String>
    where
        D: Dispatch<ZwpVirtualKeyboardV1, ()> + 'static,
    {
        let keymap = default_keymap()?;
        let file = keymap_file(&keymap)?;
        let keyboard = manager.create_virtual_keyboard(seat, qh, ());
        // The size counts the trailing NUL that `keymap_file` wrote.
        keyboard.keymap(KEYMAP_FORMAT_TEXT_V1, file.as_fd(), keymap.len() as u32 + 1);
        Ok(Self {
            keyboard,
            origin: Instant::now(),
        })
    }

    /// Sends one key transition. `evdev` is the kernel key code; `pressed` is the new state.
    pub fn key(&self, evdev: u32, pressed: bool) {
        self.keyboard.key(self.time_ms(), evdev, u32::from(pressed));
    }

    /// Milliseconds since the keyboard was created. Wraps like the protocol's `uint` timestamp.
    fn time_ms(&self) -> u32 {
        self.origin.elapsed().as_millis() as u32
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.keyboard.destroy();
    }
}

/// The default layout, compiled by xkbcommon. The compositor interprets keys with its own keymap, so
/// this only has to be a valid keymap for the protocol.
fn default_keymap() -> Result<String, String> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap =
        xkb::Keymap::new_from_names(&context, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .ok_or_else(|| "xkbcommon could not compile the default keymap".to_string())?;
    Ok(keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
}

/// The keymap in an anonymous file, NUL-terminated as the protocol reads it.
fn keymap_file(text: &str) -> Result<File, String> {
    let fd = memfd_create(c"flamewm-osk-keymap", MemfdFlags::CLOEXEC)
        .map_err(|error| format!("keymap memfd: {error}"))?;
    let mut file = File::from(fd);
    file.write_all(text.as_bytes())
        .and_then(|()| file.write_all(&[0]))
        .map_err(|error| format!("keymap write: {error}"))?;
    Ok(file)
}
