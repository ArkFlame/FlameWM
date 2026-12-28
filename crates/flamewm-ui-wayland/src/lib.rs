//! Wayland UI backend: one xdg-toplevel window presented from CPU pixels, with keyboard input.
//!
//! [`run_window`] connects to the compositor named by `WAYLAND_DISPLAY`, creates the window, and
//! runs a calloop loop until the compositor closes it. Pixels come from a [`PaintFn`]; the shared
//! painter is [`paint::paint_document`], the same one `flamewm-lock` presents, and [`shm`] puts the
//! frame in a bounded ring of shared-memory buffers. Fractional scale renders at device pixels when
//! the compositor offers `wp_viewporter`; otherwise the buffer stays at logical size.
//!
//! [`run_window_with`] adds the two things a login screen needs: a fullscreen request and a key
//! callback. Keys come decoded through the seat's keymap ([`keyboard`]), and the callback answers
//! each one with a [`KeyFlow`]. [`run_window`] is the same window with neither.
//!
//! [`run_per_output`] opens one fullscreen window per connected output, each painted at its own size
//! and scale, and follows outputs as they are plugged in and removed. Its pointer input is the left
//! button, the wheel and touch, with a hand cursor over the spots the owner names clickable. Releases and a
//! per-turn timer let the owner end a press and time a hold, such as a key that repeats.
//!
//! Wheel scrolling reaches the owner through its scroll callback. Not here yet: right and middle
//! buttons, text input (IME), drag and drop, popups, layer shell, and cursor themes (cursor-shape
//! only).

pub mod keyboard;
pub mod paint;
pub mod shm;

mod conn;
mod window;

pub use keyboard::Key;
pub use paint::Frame;
pub use paint::ScrollDelta;
pub use shm::ShmError;

use std::time::Instant;

/// What the window asks the compositor for. Sizes are logical; the compositor may override them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowSpec {
    pub title: String,
    pub app_id: String,
    pub width: u32,
    pub height: u32,
}

/// Produces one frame: `(physical width, physical height, scale)`. The scale is the device scale
/// the buffer was sized for, so a `1.0` frame is already at logical size.
pub type PaintFn = Box<dyn FnMut(u32, u32, f32) -> Result<Frame, String>>;

/// What the window does after the owner has seen a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFlow {
    /// Keep the window open. It repaints after every key, so the owner's new state shows.
    Continue,
    /// Close the window: the run returns `Ok` once the current turn ends.
    Close,
}

/// Receives each key press the window decodes, in order.
pub type KeyFn = Box<dyn FnMut(Key) -> KeyFlow>;

/// Options beyond the size and title. The default is a plain window that ignores the keyboard.
#[derive(Default)]
pub struct WindowOptions {
    /// Ask the compositor for a fullscreen toplevel.
    pub fullscreen: bool,
    /// Where key presses go. Without it the keyboard is still read and the keys are dropped.
    pub on_key: Option<KeyFn>,
}

/// Why the window could not run.
#[derive(Debug)]
pub enum WindowError {
    /// No Wayland connection: `WAYLAND_DISPLAY` is unset or the socket refused.
    Connect(String),
    /// The compositor does not offer a global the window cannot run without.
    MissingGlobal(&'static str),
    /// The protocol exchange or the event loop failed.
    Protocol(String),
    /// A frame could not be painted or sized.
    Paint(String),
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(message) => write!(f, "connect to Wayland: {message}"),
            Self::MissingGlobal(name) => write!(f, "compositor does not offer {name}"),
            Self::Protocol(message) => write!(f, "Wayland protocol: {message}"),
            Self::Paint(message) => write!(f, "paint window: {message}"),
        }
    }
}

impl std::error::Error for WindowError {}

impl From<ShmError> for WindowError {
    fn from(error: ShmError) -> Self {
        match error {
            ShmError::Paint(message) => Self::Paint(message),
            ShmError::Protocol(message) => Self::Protocol(message),
        }
    }
}

/// Identifies one output's window in a [`run_per_output`] run: the registry name of its `wl_output`.
/// It is fixed while that output stays connected, so it can key a per-output cache.
pub type OutputId = u32;

/// Paints one output's frame: `(output, physical width, physical height, scale)`.
pub type OutputPaintFn = Box<dyn FnMut(OutputId, u32, u32, f32) -> Result<Frame, String>>;

/// A pointer position on one output's window in device pixels, the grid its frame is painted on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerPoint {
    pub output: OutputId,
    pub x: f64,
    pub y: f64,
    /// The physical size the frame was painted at: `x` and `y` lie inside it.
    pub width: u32,
    pub height: u32,
}

/// Receives each left-button press on an output's window, in order.
pub type ClickFn = Box<dyn FnMut(PointerPoint) -> KeyFlow>;

/// Answers whether a position is over something clickable. A `true` shows the hand cursor there.
pub type HitFn = Box<dyn FnMut(PointerPoint) -> bool>;

/// Receives each left-button release and each touch lift, in order. It ends a press that
/// [`ClickFn`] answered, so the owner can stop a hold it started. A press whose output is removed,
/// or whose pointer or touch device is withdrawn, is ended here too, since the compositor sends no
/// release for it then.
pub type ReleaseFn = Box<dyn FnMut()>;

/// Receives each wheel scroll over an output's window, with the pointer's position at the time. The
/// delta is in logical pixels: one wheel notch is 72, and a positive `dy` scrolls down.
pub type ScrollFn = Box<dyn FnMut(PointerPoint, ScrollDelta)>;

/// What a [`TimerFn`] call reports: when the window should call again, and whether the owner's
/// state changed, so every window repaints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tick {
    /// The next call is due then. `None` waits for input.
    pub next: Option<Instant>,
    pub changed: bool,
}

/// Called once per turn of the loop, after that turn's input. It advances timed state, such as a
/// held key's repeat, and says when it next needs a call.
pub type TimerFn = Box<dyn FnMut(Instant) -> Tick>;

/// Wakes a window's loop from another thread, so its [`TimerFn`] runs at once instead of at the time
/// it last asked for. Clones share one wake and may be used from any thread.
#[derive(Clone, Debug)]
pub struct LoopWaker(calloop::ping::Ping);

impl LoopWaker {
    /// Wakes the loop. Wakes that arrive while the loop is busy stay pending until it next waits,
    /// and several before then count as one.
    pub fn wake(&self) {
        self.0.ping();
    }
}

/// The receiving half of a loop wake. Give it to [`OutputWindowOptions::wake`].
pub struct LoopWakeSource(calloop::ping::PingSource);

/// Creates a wake pair for one window's loop.
///
/// # Errors
/// Returns the OS error when the wake descriptor cannot be created.
pub fn loop_wake() -> std::io::Result<(LoopWaker, LoopWakeSource)> {
    let (ping, source) = calloop::ping::make_ping()?;
    Ok((LoopWaker(ping), LoopWakeSource(source)))
}

/// Options for [`run_per_output`]: the same key and fullscreen rules as [`WindowOptions`], plus the
/// pointer, touch, timer and wake.
#[derive(Default)]
pub struct OutputWindowOptions {
    /// Ask each window for fullscreen on its own output.
    pub fullscreen: bool,
    /// Where key presses go, shared by every window.
    pub on_key: Option<KeyFn>,
    /// Where left-button presses and touch-downs go, shared by every window.
    pub on_click: Option<ClickFn>,
    /// Where left-button releases and touch-ups go, shared by every window.
    pub on_release: Option<ReleaseFn>,
    /// Where wheel scrolls go, shared by every window.
    pub on_scroll: Option<ScrollFn>,
    /// Advances timed state once per loop turn, shared by every window.
    pub on_timer: Option<TimerFn>,
    /// Decides the cursor shape over a window. Without it the cursor stays the default arrow.
    pub is_clickable: Option<HitFn>,
    /// Lets another thread wake the loop, which then calls `on_timer`. Its [`LoopWaker`] comes from
    /// [`loop_wake`]. Without it the loop wakes only for input and for the time `on_timer` asked for.
    pub wake: Option<LoopWakeSource>,
}

/// Opens one window per connected output and runs until the compositor or the key callback closes
/// them. Outputs plugged in or removed while it runs gain or lose their window. Every window repaints
/// after any key or click, because the owner's state is shared.
///
/// # Errors
/// As [`run_window`]. Without any output the run waits for one to appear.
pub fn run_per_output(
    spec: WindowSpec,
    paint: OutputPaintFn,
    options: OutputWindowOptions,
) -> Result<(), WindowError> {
    conn::run(spec, paint, options, true)
}

/// Opens the window and runs until the compositor asks it to close.
///
/// # Errors
/// Returns [`WindowError`] when the connection, a required global, the protocol, or a paint fails.
/// A missing optional global (fractional scale, decorations, cursor shape) is not an error.
pub fn run_window(spec: WindowSpec, paint: PaintFn) -> Result<(), WindowError> {
    run_window_with(spec, paint, WindowOptions::default())
}

/// Opens the window with `options` and runs until the compositor or the key callback closes it.
///
/// # Errors
/// As [`run_window`].
pub fn run_window_with(
    spec: WindowSpec,
    mut paint: PaintFn,
    options: WindowOptions,
) -> Result<(), WindowError> {
    let WindowOptions { fullscreen, on_key } = options;
    let paint: OutputPaintFn = Box::new(move |_: OutputId, width: u32, height: u32, scale: f32| {
        paint(width, height, scale)
    });
    let options = OutputWindowOptions {
        fullscreen,
        on_key,
        ..OutputWindowOptions::default()
    };
    conn::run(spec, paint, options, false)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_wake_from_another_thread_reaches_the_loop() {
        let (waker, source) = loop_wake().expect("wake pair");
        let mut event_loop: calloop::EventLoop<bool> =
            calloop::EventLoop::try_new().expect("event loop");
        event_loop
            .handle()
            .insert_source(source.0, |(), _, woken: &mut bool| *woken = true)
            .ok()
            .expect("wake source registered");
        std::thread::spawn(move || waker.wake())
            .join()
            .expect("waker thread");
        let mut woken = false;
        event_loop
            .dispatch(Some(Duration::from_secs(5)), &mut woken)
            .expect("dispatch");
        assert!(woken, "the ping must end the wait with its callback run");
    }
}
