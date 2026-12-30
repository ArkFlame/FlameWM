//! Keyboard and pointer input: shortcut dispatch, pointer focus, move/resize grabs.

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::desktop::WindowSurfaceType;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::input::keyboard::xkb;
use smithay::input::keyboard::{FilterResult, ModifiersState, XkbConfig};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use flamewm_api::settings::{DEFAULT_KEYBOARD_LAYOUT, KEYBOARD_LAYOUTS};
use flamewm_api::shortcuts::{
    ACTION_CLIPBOARD_HISTORY, ACTION_DOCK_AUTO_HIDE_TOGGLE, ACTION_FULLSCREEN_ESCAPE,
    ACTION_LAUNCHER, ACTION_SCREENSHOT_FULL, ACTION_SCREENSHOT_REGION, ACTION_SCREENSHOT_WINDOW,
    ACTION_SESSION_LOCK, ACTION_SESSION_LOCK_CTRL_ALT, ACTION_SHOW_DESKTOP,
    ACTION_SHOW_DESKTOP_CTRL_ALT, ACTION_TOGGLE_START_MENU, ACTION_WINDOW_CLOSE,
    ACTION_WINDOW_CLOSE_CTRL_Q, ACTION_WINDOW_CYCLE_NEXT, ACTION_WINDOW_CYCLE_PREV,
    ACTION_WINDOW_FLOAT, ACTION_WINDOW_FULLSCREEN, ACTION_WINDOW_MAXIMIZE, ACTION_WINDOW_MINIMIZE,
    ACTION_WINDOW_RESIZE_GROW, ACTION_WINDOW_RESIZE_SHRINK, ACTION_WINDOW_SWITCH, focus_direction,
    move_direction, workspace_activate_index, workspace_direction, workspace_move_index,
};
use flamewm_platform::shortcuts::{
    ACTION_BRIGHTNESS_DOWN, ACTION_BRIGHTNESS_UP, ACTION_MIC_MUTE, ACTION_OPEN_ASSISTANT_CTRL_ALT,
    ACTION_OPEN_ASSISTANT_SUPER, ACTION_OPEN_FILES_CTRL_ALT, ACTION_OPEN_FILES_SUPER,
    ACTION_OPEN_FINDER, ACTION_OPEN_FINDER_CTRL_ALT, ACTION_OPEN_TERMINAL_CTRL_ALT,
    ACTION_OPEN_TERMINAL_SUPER, ACTION_VOLUME_DOWN, ACTION_VOLUME_MUTE, ACTION_VOLUME_UP,
};
use flamewm_platform::system::MediaAudioKey;

use crate::model::{
    Button, Hit, Mode, Mods, Rect, ResizeEdge, TITLEBAR_HEIGHT, WindowId, resize_edge_at,
};
use crate::state::{Grab, State, next_serial};
use flamewm_window_core::{SnapTarget, keep_visible};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// One media-key action the compositor routes through the platform system service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaKey {
    Brightness(bool),
    Audio(MediaAudioKey),
}

/// Maps a shortcut action id to its media key, so the registry binding and the dispatch table
/// cannot drift apart. Every other action yields `None`.
fn media_key(action: &str) -> Option<MediaKey> {
    match action {
        ACTION_BRIGHTNESS_UP => Some(MediaKey::Brightness(true)),
        ACTION_BRIGHTNESS_DOWN => Some(MediaKey::Brightness(false)),
        ACTION_VOLUME_UP => Some(MediaKey::Audio(MediaAudioKey::VolumeUp)),
        ACTION_VOLUME_DOWN => Some(MediaKey::Audio(MediaAudioKey::VolumeDown)),
        ACTION_VOLUME_MUTE => Some(MediaKey::Audio(MediaAudioKey::VolumeMute)),
        ACTION_MIC_MUTE => Some(MediaKey::Audio(MediaAudioKey::MicMute)),
        _ => None,
    }
}

fn mods_of(state: &ModifiersState) -> Mods {
    Mods {
        ctrl: state.ctrl,
        alt: state.alt,
        shift: state.shift,
        logo: state.logo,
    }
}

/// Keysym names to look up for one key event, in priority order: the unshifted symbol first,
/// then the symbol the active level produces. `Ctrl+Alt` is level 3 on several layouts, where
/// `Ctrl+Alt+d` would otherwise be reported under a different keysym and the chord would miss.
fn name_candidates<'a>(raw: &'a str, modified: &'a str) -> impl Iterator<Item = &'a str> {
    std::iter::once(raw)
        .chain(std::iter::once(modified))
        .filter(|name| !name.is_empty())
}

/// Monotonic milliseconds for a stamp the compositor writes itself, when no backend supplied one.
pub(crate) fn monotonic_msec() -> u32 {
    let now: std::time::Duration = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
        .now()
        .into();
    wrapping_msec(now)
}

/// Wayland timestamps are wrapping `u32` milliseconds. Keeps the low 32 bits, as smithay's frame
/// callbacks and the libinput times do, so the stamp keeps counting past about 49.7 days of uptime
/// instead of sticking at zero.
fn wrapping_msec(time: std::time::Duration) -> u32 {
    time.as_millis() as u32
}

/// A libinput device report time (microseconds) as wrapping milliseconds. A saturated stamp would
/// freeze the shake window and the relative batch age.
fn device_msec(time_usec: u64) -> u32 {
    wrapping_msec(std::time::Duration::from_micros(time_usec))
}

pub(crate) mod activity;
pub(crate) mod aids;
mod buttons;
mod capture;
pub(crate) mod deadline_timer;
pub(crate) mod desktop_edge;
pub(crate) mod gestures;
mod hit_cache;
pub(crate) mod hot_corner;
pub(crate) mod shake_locate;
pub(crate) mod sticky_keys;
pub(crate) use self::hit_cache::hover_managed_hit;
mod keyboard;
mod keyboard_move;
mod keyboard_tile;
mod move_feedback;
pub(crate) mod pointer;
mod settings;
mod shortcuts;
mod snap;
pub(crate) mod swipe;
mod swipe_actions;
pub(crate) mod tablet;
#[cfg(test)]
mod tests;
pub(crate) mod touch;
mod virtual_input;
pub use self::buttons::TitleClick;
pub use self::keyboard::{
    apply_keyboard_layout, install_seat_keyboard, resolved_layout, saved_keyboard_layout,
    startup_keyboard_layout,
};
use self::move_feedback::*;
pub use self::settings::{saved_drag_feedback, saved_focus_follows_mouse, saved_model_settings};
use self::snap::*;
