//! Launch feedback on the Wayland compositor: the launching application's icon beside the pointer,
//! bouncing while the launch is pending. The motion is `KWin`'s default `startupfeedback` bounce, ported
//! in `flamewm_applications::launch_feedback::motion`.
//!
//! The badge is a memory element in the topmost pointer prefix, next to the cursor and the drag icon,
//! so it is composited with the pointer and never drawn by a client. It is drawn only while a launch
//! is pending. It repaints once per frame only while it is visible, so an idle desktop has no wake-ups.
//!
//! A launch ends when its window opens (the global window count passes the count taken at spawn), when
//! its child exits without a window, or after `TIMEOUT`. Wayland windows carry no startup ID, so the
//! window-count check cannot tell which launch opened a window. Any new window ends every pending launch
//! started before it. Shell-hosted windows and the `XWayland` path behave the same way.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use flamewm_applications::launch_feedback::{TIMEOUT, motion};
use flamewm_applications::launch_watch::OPENED_WINDOWS;
use flamewm_integrations_linux::icons::{IconResolver, IconSize};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::utils::{Physical, Point, Size, Transform};

use crate::render::Elem;

/// Launches shown at once. Each pending launch holds a timer-free slot; an older one is dropped first.
const MAX_PENDING: usize = 8;

/// One icon request to the worker: a freedesktop name at logical and device pixel size.
struct Request {
    name: String,
    logical: u32,
    physical: u32,
}

/// A decoded icon, premultiplied ARGB8888, waiting to become a memory buffer on the paint thread.
struct Decoded {
    width: i32,
    height: i32,
    argb: Vec<u8>,
}

struct Pending {
    id: String,
    started: Instant,
    /// `OPENED_WINDOWS.count()` at spawn. A higher count means a window opened after the launch.
    windows_at_start: u64,
}

/// `launchFeedbackAnimation`: how the icon moves while its launch is pending.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Style {
    /// Static icon: no frame is requested after the first paint of a launch.
    #[default]
    None,
    Bounce,
    Fade,
}

impl Style {
    /// Parses the stored value. Anything unknown reads as the static default.
    pub(crate) fn from_setting(text: &str) -> Self {
        match text {
            "bounce" => Self::Bounce,
            "fade" => Self::Fade,
            _ => Self::None,
        }
    }
}

#[derive(Default)]
pub(crate) struct LaunchBadge {
    pending: Vec<Pending>,
    /// Name, logical edge and device edge last requested. A launch with the same three reuses the
    /// decoded icon. `None` until a request reached a worker, so a failed send is retried by the next launch.
    requested: Option<(String, u32, u32)>,
    side: u32,
    /// Reduced motion: a static icon, sampled once per launch from the startup settings.
    still: bool,
    /// `launchFeedback` off. Stored inverted so the derived default means on.
    disabled: bool,
    /// `launchFeedbackAnimation` as the user set it. Reduced motion overrides it per launch.
    style: Style,
    requests: Option<mpsc::Sender<Request>>,
    slot: Option<Arc<Mutex<Option<Decoded>>>>,
    buffer: Option<(i32, i32, MemoryRenderBuffer)>,
}

impl LaunchBadge {
    /// Applies the live `launchFeedback` and `launchFeedbackAnimation` settings. Turning the badge off
    /// drops every pending launch. Returns whether what is on screen may have changed.
    pub(crate) fn configure(&mut self, enabled: bool, style: Style) -> bool {
        let disabled = !enabled;
        let changed = self.disabled != disabled || self.style != style;
        self.disabled = disabled;
        self.style = style;
        if disabled {
            self.pending.clear();
        }
        changed
    }

    /// The motion in effect: reduced motion holds the icon still whatever the setting says.
    fn animation(&self) -> Style {
        if self.still { Style::None } else { self.style }
    }

    /// Whether the badge needs a frame of its own: visible and moving. A static badge is painted with
    /// the pointer and asks for nothing more.
    pub(crate) fn is_animated(&self) -> bool {
        self.is_visible() && self.animation() != Style::None
    }

    /// Shows the badge for a new launch. `icon` is the freedesktop icon name, empty when unknown.
    pub(crate) fn start(
        &mut self,
        id: &str,
        icon: &str,
        cursor_size: u32,
        scale: f64,
        still: bool,
    ) {
        if self.disabled {
            return;
        }
        // A repeat of an ID already shown is a duplicate start: keep the first timing.
        if self.pending.iter().any(|launch| launch.id == id) {
            return;
        }
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(Pending {
            id: id.to_owned(),
            started: Instant::now(),
            windows_at_start: OPENED_WINDOWS.count(),
        });
        self.still = still;
        let side = motion::icon_side(cursor_size).round() as u32;
        self.side = side;
        let physical = (f64::from(side) * scale).round().max(1.0) as u32;
        if !same_request(self.requested.as_ref(), icon, side, physical) {
            let sent = self.request(Request {
                name: icon.to_owned(),
                logical: side,
                physical,
            });
            self.requested = sent.then(|| (icon.to_owned(), side, physical));
        }
    }

    /// Ends the launch with `id`, if it is pending.
    pub(crate) fn finish(&mut self, id: &str) {
        self.pending.retain(|launch| launch.id != id);
    }

    /// Whether any launch is pending. Paint requests stay paced while this holds.
    pub(crate) fn is_visible(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Drops launches whose window opened or that timed out. Returns whether the badge is still shown.
    pub(crate) fn retire(&mut self, now: Instant) -> bool {
        let opened = OPENED_WINDOWS.count();
        self.pending
            .retain(|launch| retained(launch.windows_at_start, launch.started, opened, now));
        self.is_visible()
    }

    /// The badge as a top-of-scene element for the pointer. `output` is the pointer's output rect in
    /// logical pixels. Empty while no icon is decoded yet.
    pub(crate) fn elements(
        &mut self,
        renderer: &mut GlowRenderer,
        pointer: Point<f64, smithay::utils::Logical>,
        cursor_size: u32,
        scale: f64,
        output: crate::model::Rect,
        now: Instant,
    ) -> Vec<Elem> {
        self.take_decoded();
        let (Some(newest), Some((_, _, buffer))) = (self.pending.last(), self.buffer.as_ref())
        else {
            return Vec::new();
        };
        let phase = motion::bounce_phase(now.saturating_duration_since(newest.started));
        let (bounce, alpha) = match self.animation() {
            Style::None => (motion::Bounce::REST, 1.0),
            Style::Bounce => (motion::bounce(phase), 1.0),
            Style::Fade => (motion::Bounce::REST, motion::fade(phase)),
        };
        let side = f64::from(self.side.max(1));
        let (x, y, w, h) = clamp_icon_rect_to_output(
            bounce_rect(pointer, cursor_size, side, output, bounce),
            output,
        );
        // Transform placement can extend beyond the box that `motion::placement` clamps:
        // bounce scales and lifts after that clamp. Keep the final glyph inside this output.
        // Device rectangle rounded outwards: the far edges must not fall short of the bounced icon. Rounding
        // the origin and the logical size separately left the bottom-right up to a device pixel short at
        // fractional scales (1.25 and the like). The logical size is then the smallest that covers it.
        let left = (x * scale).floor();
        let top = (y * scale).floor();
        let right = ((x + w) * scale).ceil();
        let bottom = ((y + h) * scale).ceil();
        let at = Point::<f64, Physical>::from((left, top));
        let dst = Size::<i32, smithay::utils::Logical>::from((
            ((right - left) / scale).ceil().max(1.0) as i32,
            ((bottom - top) / scale).ceil().max(1.0) as i32,
        ));
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at,
            buffer,
            Some(alpha as f32),
            None,
            Some(dst),
            Kind::Unspecified,
        )
        .map(Elem::Memory)
        .into_iter()
        .collect()
    }

    /// Sends `request` to the icon worker, starting the worker on first use. Returns false when no
    /// worker took it; the badge still bounces without an icon.
    fn request(&mut self, request: Request) -> bool {
        if self.requests.is_none() {
            self.spawn_worker();
        }
        let Some(tx) = &self.requests else {
            return false;
        };
        let Err(mpsc::SendError(request)) = tx.send(request) else {
            return true;
        };
        // The worker has exited (a decode panicked). Start a fresh one and send once more, so a single
        // failure cannot silence every later launch icon for the rest of the session.
        self.requests = None;
        self.slot = None;
        self.spawn_worker();
        self.requests
            .as_ref()
            .is_some_and(|tx| tx.send(request).is_ok())
    }

    fn spawn_worker(&mut self) {
        let (tx, rx) = mpsc::channel();
        let slot = Arc::new(Mutex::new(None));
        let worker_slot = Arc::clone(&slot);
        let root = flamewm_api::paths::workspace_packaged_root();
        let spawned = std::thread::Builder::new()
            .name("launch-badge-icon".to_owned())
            .spawn(move || icon_worker(&root, &rx, &worker_slot));
        if let Err(error) = spawned {
            flamewm_api::diag_eprintln!("flamewm-wayland: launch badge icon not loaded: {error}");
            return;
        }
        self.requests = Some(tx);
        self.slot = Some(slot);
    }

    /// Moves a freshly decoded icon into a memory buffer. The lock is held only for the swap; the
    /// buffer is uploaded to the GPU by the element on first draw.
    fn take_decoded(&mut self) {
        let Some(slot) = &self.slot else {
            return;
        };
        let decoded = slot.lock().ok().and_then(|mut guard| guard.take());
        if let Some(decoded) = decoded {
            let buffer = MemoryRenderBuffer::from_slice(
                &decoded.argb,
                Fourcc::Argb8888,
                (decoded.width, decoded.height),
                1,
                Transform::Normal,
                None,
            );
            self.buffer = Some((decoded.width, decoded.height, buffer));
        }
    }
}

/// Icon geometry for one frame: the logical rect the bounced icon is drawn at.
fn bounce_rect(
    pointer: Point<f64, smithay::utils::Logical>,
    cursor_size: u32,
    side: f64,
    output: crate::model::Rect,
    bounce: motion::Bounce,
) -> (f64, f64, f64, f64) {
    let output = (
        f64::from(output.x),
        f64::from(output.y),
        f64::from(output.w),
        f64::from(output.h),
    );
    let origin = motion::placement((pointer.x, pointer.y), cursor_size, side, output, bounce);
    motion::icon_rect(origin, side, bounce)
}

fn clamp_icon_rect_to_output(
    (x, y, w, h): (f64, f64, f64, f64),
    output: crate::model::Rect,
) -> (f64, f64, f64, f64) {
    let left = f64::from(output.x);
    let top = f64::from(output.y);
    let right = left + f64::from(output.w);
    let bottom = top + f64::from(output.h);
    let w = w.max(0.0).min(right - left);
    let h = h.max(0.0).min(bottom - top);
    (x.clamp(left, right - w), y.clamp(top, bottom - h), w, h)
}

/// Whether the icon already requested is this name at this logical and device edge. The device edge
/// counts: the same icon on an output with another scale needs a raster at that size.
fn same_request(
    requested: Option<&(String, u32, u32)>,
    name: &str,
    logical: u32,
    physical: u32,
) -> bool {
    requested.is_some_and(|(held, side, device)| {
        held.as_str() == name && *side == logical && *device == physical
    })
}

/// Whether a launch stays pending: no window opened since spawn, and it has not timed out.
fn retained(windows_at_start: u64, started: Instant, opened: u64, now: Instant) -> bool {
    opened <= windows_at_start && now.saturating_duration_since(started) < TIMEOUT
}

/// Decodes requested icons on a background thread, so the paint thread never scans the theme index.
fn icon_worker(
    root: &std::path::Path,
    requests: &mpsc::Receiver<Request>,
    slot: &Mutex<Option<Decoded>>,
) {
    flamewm_integrations_linux::background::lower_current_thread();
    // The resolver scans the theme index on first use, not at thread start.
    let mut resolver: Option<IconResolver> = None;
    while let Ok(request) = requests.recv() {
        let resolver = resolver.get_or_insert_with(|| {
            IconResolver::from_environment_with_theme(root.to_path_buf(), 0, None)
        });
        let size = IconSize {
            logical: request.logical,
            physical: request.physical,
        };
        let raster = if request.name.is_empty() {
            resolver.prepare_generic_application(size)
        } else {
            resolver
                .prepare_application(request.name, size)
                .or_else(|_| resolver.prepare_generic_application(size))
        };
        let Ok(raster) = raster else {
            continue;
        };
        let decoded = Decoded {
            width: i32::try_from(raster.width).unwrap_or(i32::MAX),
            height: i32::try_from(raster.height).unwrap_or(i32::MAX),
            argb: crate::render::premultiplied_argb_bytes(&raster.pixels),
        };
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(decoded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(ms: u64) -> Instant {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
    }

    #[test]
    fn launch_stays_pending_until_a_window_opens() {
        assert!(retained(4, at(0), 4, at(1_000)));
        assert!(!retained(4, at(0), 5, at(1_000)), "a new window ends it");
    }

    #[test]
    fn a_new_output_scale_needs_its_own_raster() {
        let held = ("firefox".to_owned(), 24, 24);
        assert!(same_request(Some(&held), "firefox", 24, 24));
        assert!(
            !same_request(Some(&held), "firefox", 24, 48),
            "the same icon at 2x needs a new raster"
        );
        assert!(!same_request(Some(&held), "gimp", 24, 24));
        assert!(
            !same_request(None, "firefox", 24, 24),
            "nothing requested yet"
        );
    }

    #[test]
    fn launch_times_out_with_the_shared_feedback_timeout() {
        let limit = TIMEOUT.as_millis() as u64;
        assert!(retained(0, at(0), 0, at(limit - 1)));
        assert!(!retained(0, at(0), 0, at(limit)));
    }

    #[test]
    fn bounce_rect_at_rest_applies_the_icon_transform() {
        let output = crate::model::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let (x, y, w, h) = bounce_rect(
            Point::from((100.0, 100.0)),
            24,
            16.0,
            output,
            motion::Bounce::REST,
        );
        // Placement starts at (123, 123); the resting icon transform shifts it by (-4, -4).
        assert_eq!((x, y, w, h), (119.0, 119.0, 16.0, 16.0));
    }

    #[test]
    fn transformed_badge_bounds_stay_inside_output_at_every_edge() {
        let output = crate::model::Rect {
            x: -1280,
            y: 24,
            w: 1280,
            h: 960,
        };
        for pointer in [
            Point::from((-1280.0, 24.0)),
            Point::from((-1.0, 24.0)),
            Point::from((-1280.0, 983.0)),
            Point::from((-1.0, 983.0)),
        ] {
            for motion in [
                motion::Bounce::REST,
                motion::bounce(0.25),
                motion::bounce(0.5),
            ] {
                let rect = clamp_icon_rect_to_output(
                    bounce_rect(pointer, 24, 16.0, output, motion),
                    output,
                );
                let (x, y, w, h) = rect;
                assert!(x >= -1280.0 && y >= 24.0);
                assert!(x + w <= 0.0 && y + h <= 984.0);
            }
        }
    }

    #[test]
    fn bounce_rect_moves_with_the_pointer_and_scales_with_the_bounce() {
        let output = crate::model::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let squeezed = bounce_rect(
            Point::from((100.0, 100.0)),
            24,
            16.0,
            output,
            motion::bounce(0.25),
        );
        let moved = bounce_rect(
            Point::from((200.0, 100.0)),
            24,
            16.0,
            output,
            motion::bounce(0.25),
        );
        assert!((moved.0 - squeezed.0 - 100.0).abs() < 1e-9);
        assert!(
            squeezed.2 > 16.0 && squeezed.3 < 16.0,
            "width grows, height shrinks"
        );
    }
}
