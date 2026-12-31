use std::borrow::Cow;
use std::fmt::Write as _;
use std::os::raw::{c_char, c_int, c_uint, c_ulong};

use flamewm_api::keysym::{keysym_char, legacy_keysym_char};

use super::input::{
    ScrollbarPress, apply_scrollbar_drag, apply_scrollbar_press, apply_wheel_scroll,
    wheel_node_target,
};
use super::xdnd::SELECTION_NOTIFY;
use super::*;
use crate::WindowGeometrySlot;
use crate::runtime::{RawPress, RawPressWatch};
use crate::xinput::{GENERIC_EVENT, generic_cookie};

/// Folds a run of queued ConfigureNotify events into the newest one. `next_matching` yields
/// the next queued event only while it belongs to this window; the first `None` ends the run.
pub(crate) fn newest_configure<T>(first: T, mut next_matching: impl FnMut() -> Option<T>) -> T {
    let mut newest = first;
    while let Some(next) = next_matching() {
        newest = next;
    }
    newest
}

/// How long the reactor may block. A handled event can latch damage without painting (a live
/// backdrop change, a window move that keeps its size); the paint gate runs after the dispatch,
/// so blocking with damage pending would show the stale frame until the next unrelated event.
pub(crate) fn reactor_wait_timeout(
    events_queued: bool,
    damage_pending: bool,
    backdrop_wait: Option<std::time::Duration>,
) -> Option<std::time::Duration> {
    let ready = (events_queued || damage_pending).then_some(std::time::Duration::ZERO);
    match (ready, backdrop_wait) {
        (Some(ready), Some(wait)) => Some(ready.min(wait)),
        (ready, wait) => ready.or(wait),
    }
}

mod event_loop;
mod window;

#[cfg(test)]
#[path = "events/tests/key_text_regressions.rs"]
mod key_text_regressions;

/// Runtime proof against a private X display (never the host display). Run with
/// `FLAMEWM_KEY_TEST_DISPLAY=:200 cargo test -p flamewm-render-x11 xkb_lookup -- --ignored`.
/// Uses the server's keymap as-is: Shift+2 is `@` on the default us layout.
#[cfg(test)]
#[path = "events/tests/xkb_lookup_runtime.rs"]
mod xkb_lookup_runtime;

#[cfg(test)]
#[path = "events/tests/configure_coalescing_regressions.rs"]
mod configure_coalescing_regressions;

fn keyboard_text(symbol: u64, input_text: Option<&str>) -> Option<String> {
    match symbol {
        XK_BACK_SPACE => Some("\u{8}".to_string()),
        XK_DELETE => Some("\u{7f}".to_string()),
        XK_RETURN | XK_KP_ENTER => Some("\n".to_string()),
        XK_ESCAPE => Some("\u{1b}".to_string()),
        _ => printable_text(symbol, input_text),
    }
}

/// Printable text of a key: the input method's text when it gave some, else the keysym's Unicode
/// character. Control characters the method reports (Tab, Return, BackSpace) are not text.
fn printable_text(symbol: u64, input_text: Option<&str>) -> Option<String> {
    match input_text.filter(|text| !text.is_empty() && !text.chars().any(char::is_control)) {
        Some(text) => Some(text.to_string()),
        None => keysym_char(symbol).map(String::from),
    }
}

/// The desktop is intentionally below managed windows and is not normally
/// focusable through the WM taskbar. A primary click that selects desktop
/// entries must give it keyboard focus so Delete is delivered there. Other
/// roles retain their existing focus owner.
fn desktop_takes_focus_on_press(role: X11WindowRole, button: u32) -> bool {
    matches!(role, X11WindowRole::Desktop | X11WindowRole::PopupMenu) && matches!(button, 1 | 3)
}

const TYPED_KEY_ACTION: &str = "__flamewm.ui.key";
const KEY_PAYLOAD_SEPARATOR: char = '\u{1f}';

fn normalized_modifiers(state: u32) -> impl Iterator<Item = &'static str> {
    [
        (CONTROL_MASK, "Ctrl"),
        (SHIFT_MASK, "Shift"),
        (MOD1_MASK, "Alt"),
        (MOD4_MASK, "Super"),
    ]
    .into_iter()
    .filter(move |(mask, _)| state & mask != 0)
    .map(|(_, name)| name)
}

fn canonical_key_name(symbol: u64) -> Cow<'static, str> {
    match symbol {
        XK_BACK_SPACE => Cow::Borrowed("BackSpace"),
        XK_DELETE => Cow::Borrowed("Delete"),
        XK_TAB => Cow::Borrowed("Tab"),
        XK_SPACE => Cow::Borrowed("Space"),
        XK_RETURN => Cow::Borrowed("Return"),
        XK_ESCAPE => Cow::Borrowed("Escape"),
        XK_LEFT => Cow::Borrowed("Left"),
        XK_UP => Cow::Borrowed("Up"),
        XK_RIGHT => Cow::Borrowed("Right"),
        XK_DOWN => Cow::Borrowed("Down"),
        XK_HOME => Cow::Borrowed("Home"),
        XK_END => Cow::Borrowed("End"),
        XK_PAGE_UP => Cow::Borrowed("Page_Up"),
        XK_PAGE_DOWN => Cow::Borrowed("Page_Down"),
        XK_ISO_LEFT_TAB => Cow::Borrowed("ISO_Left_Tab"),
        XK_SUPER_L => Cow::Borrowed("Super_L"),
        XK_SUPER_R => Cow::Borrowed("Super_R"),
        0xffe1 => Cow::Borrowed("Shift_L"),
        0xffe2 => Cow::Borrowed("Shift_R"),
        0xffe3 => Cow::Borrowed("Control_L"),
        0xffe4 => Cow::Borrowed("Control_R"),
        0xffe7 => Cow::Borrowed("Meta_L"),
        0xffe8 => Cow::Borrowed("Meta_R"),
        0xffe9 => Cow::Borrowed("Alt_L"),
        0xffea => Cow::Borrowed("Alt_R"),
        0x1008_ff18 => Cow::Borrowed("XF86HomePage"),
        0x1008_ff2e => Cow::Borrowed("XF86WWW"),
        0x1008_ff1b => Cow::Borrowed("XF86Search"),
        0x1008_ff19 => Cow::Borrowed("XF86Mail"),
        0x1008_ff1d => Cow::Borrowed("XF86Calculator"),
        0x1008_ff5d => Cow::Borrowed("XF86Explorer"),
        0x1008_ff30 => Cow::Borrowed("XF86Favorites"),
        0x1008_ff33 => Cow::Borrowed("XF86MyComputer"),
        0x1008_ff81 => Cow::Borrowed("XF86Tools"),
        0x1008_ff2d => Cow::Borrowed("XF86ScreenSaver"),
        0x1008_ff2f => Cow::Borrowed("XF86Sleep"),
        0x1008_ff14 => Cow::Borrowed("XF86AudioPlay"),
        0x1008_ff15 => Cow::Borrowed("XF86AudioStop"),
        0x1008_ff16 => Cow::Borrowed("XF86AudioPrev"),
        0x1008_ff17 => Cow::Borrowed("XF86AudioNext"),
        0x1008_ff02 => Cow::Borrowed("XF86MonBrightnessUp"),
        0x1008_ff03 => Cow::Borrowed("XF86MonBrightnessDown"),
        0x1008_ff26 => Cow::Borrowed("XF86Back"),
        0x1008_ff27 => Cow::Borrowed("XF86Forward"),
        0x1008_ff29 => Cow::Borrowed("XF86Refresh"),
        0x1008_ff11 => Cow::Borrowed("XF86AudioLowerVolume"),
        0x1008_ff12 => Cow::Borrowed("XF86AudioMute"),
        0x1008_ff13 => Cow::Borrowed("XF86AudioRaiseVolume"),
        0x1008_ffb2 => Cow::Borrowed("XF86AudioMicMute"),
        0xffbe..=0xffc9 => Cow::Owned(format!("F{}", symbol - 0xffbd)),
        // Legacy Cyrillic and Greek keysyms keep their hex name: shortcut capture resolves names
        // through `keysym_for_name`, which cannot map a non-ASCII character back to its keysym.
        _ if legacy_keysym_char(symbol).is_some() => Cow::Owned(format!("Keysym(0x{symbol:x})")),
        _ => match keysym_char(symbol) {
            Some(key) => Cow::Owned(key.to_string()),
            None => Cow::Owned(format!("Keysym(0x{symbol:x})")),
        },
    }
}

#[cfg(test)]
fn printable_key_text(symbol: u64) -> Option<String> {
    keysym_char(symbol).map(|key| key.to_string())
}

/// Reusable buffers for ActionEvent strings. A buffer is moved into the event
/// for the callback and reclaimed afterwards, so steady-state dispatch does not
/// allocate action names or typed-key payloads.
#[derive(Default)]
struct ActionBuffers {
    action: String,
    payload: String,
}

/// Invokes the callback with `event.action` taken from `buffers.action`, then
/// returns that buffer for reuse. `buffers.action` must already hold the name.
fn invoke_action<F>(
    app: &mut X11App,
    on_action: &mut F,
    document: &mut RuntimeDocument,
    buffers: &mut ActionBuffers,
    event: &mut ActionEvent,
) -> Result<(), String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    event.action = std::mem::take(&mut buffers.action);
    let scale = document.ui_scale();
    let result = app.with_callback_text(scale, || on_action(&*event, document));
    buffers.action = std::mem::take(&mut event.action);
    result
}

/// Dispatches `event` under a static or caller-owned action name.
fn fire_static<F>(
    app: &mut X11App,
    on_action: &mut F,
    document: &mut RuntimeDocument,
    buffers: &mut ActionBuffers,
    name: &str,
    event: &mut ActionEvent,
) -> Result<(), String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    buffers.action.clear();
    buffers.action.push_str(name);
    invoke_action(app, on_action, document, buffers, event)
}

/// Dispatches `event` under the action name of `nodes[node]`. Returns Ok(false)
/// without invoking the callback when that name is empty.
fn fire_node<F>(
    app: &mut X11App,
    on_action: &mut F,
    document: &mut RuntimeDocument,
    buffers: &mut ActionBuffers,
    node: u32,
    event: &mut ActionEvent,
) -> Result<bool, String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    let name: &str = &document.compiled().nodes[node as usize].action;
    if name.is_empty() {
        return Ok(false);
    }
    buffers.action.clear();
    buffers.action.push_str(name);
    invoke_action(app, on_action, document, buffers, event)?;
    Ok(true)
}

/// Pointer or key ActionEvent; device coordinates are scaled to logical points.
#[allow(clippy::too_many_arguments)]
fn action_event(
    scale: f32,
    phase: ActionPhase,
    button: u32,
    (x, y): (i32, i32),
    inside: bool,
    time_ms: u64,
    text: Option<String>,
    modifiers: u32,
) -> ActionEvent {
    ActionEvent {
        action: String::new(),
        phase,
        button,
        modifiers,
        x: x as f32 / scale,
        y: y as f32 / scale,
        inside,
        time_ms,
        text,
    }
}

/// Writes the slider value text for a drag whose track starts at `track_x` (logical points) into
/// the caller's reusable buffer. A drag emits one event per motion, so allocating here would
/// allocate on every pointer sample.
fn range_drag_text(track_x: f32, track_w: f32, min: f32, max: f32, x: f32, out: &mut String) {
    let track = Rect {
        x: track_x,
        y: 0.0,
        width: track_w,
        height: 8.0,
    };
    out.clear();
    let value = slider_value_from_pointer(track, min, max, 0.0, x);
    let _ = write!(out, "{value}");
}

/// Takes the payload buffer for an event with text and gives it back after the callback, which
/// only borrows the event for the duration of the call.
fn reclaim_payload(buffers: &mut ActionBuffers, event: &mut ActionEvent) {
    buffers.payload = event.text.take().unwrap_or_default();
}

/// Keysyms `(unshifted, typed)` resolved through the server keymap. Both honor the
/// keyboard group, Level3 (Mod5/AltGr) and CapsLock, so layouts such as `de` or `es`
/// decode `AltGr+Q` as `@`. `unshifted` drives shortcut matching; `typed` names the key.
unsafe fn key_symbols(key: &XKeyEvent) -> (u64, u64) {
    let unshifted = key.state & !(SHIFT_MASK | LOCK_MASK);
    // SAFETY: key is an initialized XKeyEvent copied from a key XEvent.
    let typed = unsafe { lookup_keysym(key, key.state) };
    // Without Shift or CapsLock the two states are identical: reuse the one lookup instead
    // of asking the server keymap a second time for the same answer.
    let shortcut = if unshifted == key.state {
        typed
    } else {
        // SAFETY: same initialized key event, only the modifier state differs.
        unsafe { lookup_keysym(key, unshifted) }
    };
    (shortcut, typed)
}

/// Keysym for `key` under `state`. XLookupString ignores Ctrl/Alt/Super for level selection.
unsafe fn lookup_keysym(key: &XKeyEvent, state: c_uint) -> u64 {
    let mut event = *key;
    event.state = state;
    let mut keysym: c_ulong = 0;
    let mut buffer = [0 as c_char; 8];
    // SAFETY: event is a private copy; buffer and keysym outlive the call; no compose status.
    unsafe {
        XLookupString(
            &mut event,
            buffer.as_mut_ptr(),
            buffer.len() as c_int,
            &mut keysym,
            std::ptr::null_mut(),
        )
    };
    keysym as u64
}

/// Whether a key with `state` carries its printable character. Ctrl and Super are always
/// shortcuts. Alt carries the character too: terminals send it as `ESC` + char (Meta), and
/// the start menu types it. Bound shortcuts still win because they are matched before text.
/// Shift and CapsLock are part of the keysym already.
fn inserts_text(state: u32) -> bool {
    state & (CONTROL_MASK | MOD4_MASK) == 0
}

/// Typed-key payload `modifiers US key US text`, e.g. `Ctrl\x1fa\x1f` for Ctrl+A (no text).
/// Text is present only when `inserts_text` allows it; the key name is always set.
fn typed_key_payload(state: u32, symbol: u64, input_text: Option<&str>, payload: &mut String) {
    payload.clear();
    for (index, modifier) in normalized_modifiers(state).enumerate() {
        if index > 0 {
            payload.push('+');
        }
        payload.push_str(modifier);
    }
    payload.push(KEY_PAYLOAD_SEPARATOR);
    payload.push_str(&canonical_key_name(symbol));
    payload.push(KEY_PAYLOAD_SEPARATOR);
    if let Some(text) = inserts_text(state)
        .then(|| printable_text(symbol, input_text))
        .flatten()
    {
        payload.push_str(&text);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_typed_key<F>(
    app: &mut X11App,
    key: &XKeyEvent,
    symbol: u64,
    input_text: Option<&str>,
    phase: ActionPhase,
    document: &mut RuntimeDocument,
    on_action: &mut F,
    buffers: &mut ActionBuffers,
) -> Result<(), String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    let mut payload = std::mem::take(&mut buffers.payload);
    typed_key_payload(key.state, symbol, input_text, &mut payload);
    let mut event = action_event(
        document.ui_scale(),
        phase,
        0,
        (key.x, key.y),
        true,
        key.time as u64,
        Some(payload),
        key.state,
    );
    let result = fire_static(
        app,
        on_action,
        document,
        buffers,
        TYPED_KEY_ACTION,
        &mut event,
    );
    buffers.payload = event.text.take().unwrap_or_default();
    result
}

/// Logs a dropped foreign event: the first ones, then every power of two, so a storm stays
/// visible without flooding the log.
fn note_foreign_event_dropped(event: &XEvent) {
    static DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if count <= 4 || count.is_power_of_two() {
        // SAFETY: type_ and xany are the common prefix of every XEvent.
        let (kind, window) = unsafe { (event.type_, event.xany.window) };
        eprintln!("FLAMEWM_EVENT_FOREIGN_DROPPED type={kind} window={window:#x} count={count}");
    }
}

impl X11App {
    /// Delivers the latest settled client size once the X queue is empty. Called from both the
    /// event loop and the reactor turn: an early-return event (foreign window, backdrop, mapping)
    /// can drain the queue without reaching the event loop's own check, and the reactor then blocks
    /// until unrelated input, so the resize would otherwise stay unapplied.
    pub(crate) unsafe fn flush_pending_window_resize<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        // Nothing to deliver: skip the queue probe, which can read the socket.
        if self.pending_window_resize.is_none() {
            return Ok(());
        }
        if unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } > 0 {
            return Ok(());
        }
        // Read without clearing: the size stays latched until the hand-off succeeds, so a failed
        // dispatch is not lost and the next flush delivers it again.
        let Some((width, height)) = self.pending_window_resize else {
            return Ok(());
        };
        let scale = document.ui_scale();
        // The stored size is device pixels; the resize contract is logical px, as every consumer
        // lays out in logical px. Divide once here so no consumer needs the scale.
        let (x, y) = logical_window_size(width, height, scale);
        let resize = ActionEvent {
            action: WINDOW_RESIZE_ACTION.to_string(),
            phase: flamewm_render_core::ActionPhase::Release,
            button: 0,
            modifiers: 0,
            x,
            y,
            inside: true,
            time_ms: 0,
            text: None,
        };
        self.with_callback_text(scale, || on_action(&resize, document))?;
        self.pending_window_resize = None;
        // The resize hand-off relayouts the document, so the whole window is stale. Latch a
        // full repaint only; the caller runs the one retained paint gate right after this
        // (event_loop.rs and window.rs both do), so a shrink shows the new layout with exactly
        // one paint and no second repaint here.
        self.mark_full();
        Ok(())
    }

    pub(crate) unsafe fn event_loop_once<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        self.single_event = true;
        // SAFETY: This wrapper is itself called under the same live-display invariant.
        let result = unsafe { self.event_loop(document, on_action) };
        self.single_event = false;
        result
    }
}

/// Logical size of a settled device-pixel window size at `scale`, rounded to whole logical px.
pub(crate) fn logical_window_size(width: u32, height: u32, scale: f32) -> (f32, f32) {
    (
        (width as f32 / scale).round(),
        (height as f32 / scale).round(),
    )
}

#[cfg(test)]
mod logical_window_size_tests {
    use super::logical_window_size;

    #[test]
    fn settled_size_is_logical_at_each_scale() {
        assert_eq!(logical_window_size(1600, 1000, 1.0), (1600.0, 1000.0));
        assert_eq!(logical_window_size(1600, 1000, 1.5), (1067.0, 667.0));
        assert_eq!(logical_window_size(1600, 1000, 2.0), (800.0, 500.0));
    }
}

/// Logical point sampled for a device pointer pixel: its center, so a fractional
/// layout edge cannot hide the top pixel row the retained paint already shows.
pub(crate) fn pointer_sample_point(x: f32, y: f32, scale: f32) -> (f32, f32) {
    ((x + 0.5) / scale, (y + 0.5) / scale)
}

#[cfg(test)]
#[path = "events/tests/pointer_sample_regressions.rs"]
mod pointer_sample_regressions;

#[cfg(test)]
#[path = "events/tests/reactor_presentation_regressions.rs"]
mod reactor_presentation_regressions;

#[cfg(test)]
mod range_drag_payload_tests {
    use super::*;

    #[test]
    fn slider_value_text_is_written_into_the_reused_buffer() {
        let mut payload = String::from("stale value");
        range_drag_text(0.0, 100.0, 0.0, 100.0, 50.0, &mut payload);
        let first = payload.clone();
        assert!(!first.is_empty());
        let allocation = payload.as_ptr();
        range_drag_text(0.0, 100.0, 0.0, 100.0, 75.0, &mut payload);
        assert_ne!(payload, first, "the final drag value must be emitted");
        assert_eq!(payload.as_ptr(), allocation, "no new buffer was allocated");

        let mut event = action_event(
            1.0,
            ActionPhase::Release,
            1,
            (0, 0),
            true,
            0,
            Some(payload.clone()),
            0,
        );
        let mut buffers = ActionBuffers::default();
        reclaim_payload(&mut buffers, &mut event);
        assert_eq!(buffers.payload, payload);
        assert!(event.text.is_none());
    }
}
