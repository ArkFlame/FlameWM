//! Passive X11 startup-notification observer and cursor-adjacent icon overlay.
//! No global cursor changes, pointer grabs or idle polling. One retained overlay is
//! created only on demand and its `XShape` input region is empty.

use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use flamewm_api::display::{DisplaySnapshot, OutputSnapshot};
use flamewm_api::settings::SettingsSnapshot;
use flamewm_applications::launch_feedback::{Counters, Fragments, Sequences};
use flamewm_shell::async_projection::{note_icon_result, shared_icon_raster, IconRaster};
use flamewm_shell::game_mode::{GameMode, GameModeEdge};
use flamewm_shell::icon_loader::{IconLoader, IconTarget, GENERIC_APP_ICON};
use flamewm_ui_x11::{
    decode_document, StartupX11Event, StartupX11Observer, SurfaceConfig, SurfaceHandle,
    SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiBackendError, UiDocumentAccess, UiTemplate,
};

const ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-launch-feedback.rwr"));
/// Pointer query cadence while the pointer moved recently (the badge must follow it).
const POLL_MOVING: Duration = Duration::from_millis(50);
/// Pointer query cadence once the pointer has been still for [`MOTION_WINDOW`].
const POLL_STILL: Duration = Duration::from_millis(250);
const MOTION_WINDOW: Duration = Duration::from_secs(1);
/// The pending badge is static: no frame cycling, so the dot highlight stays on dot 0.
const PINNED_DOT: usize = 0;
const BASE_ICON: i32 = 16;
const BASE_OFFSET: i32 = 13;
/// The four pending-launch dots from `ui/shell/launch-feedback.html`, in 16px CSS units:
/// 4x4 circles (`border-radius: 2px`) at these `(left, top)` offsets.
const DOT_OFFSETS: [(f32, f32); 4] = [(6.0, 0.0), (12.0, 6.0), (6.0, 12.0), (0.0, 6.0)];
/// Template ids of the four pending dots, in [`DOT_OFFSETS`] order: no `format!` per frame.
const DOT_IDS: [&str; 4] = [
    "launch-dot-0",
    "launch-dot-1",
    "launch-dot-2",
    "launch-dot-3",
];
const DOT_SIZE: f32 = 4.0;
/// `XShape` is 1-bit. An icon pixel with alpha at or above this cutoff is part of the
/// silhouette; anything below it (antialiased fringe, near-transparent padding) is not drawn.
const ALPHA_SHAPE_CUTOFF: u8 = 8;

pub struct LaunchFeedback {
    observer: StartupX11Observer,
    fragments: Fragments,
    sequences: Sequences,
    surface: Option<SurfaceHandle>,
    visible: bool,
    requested: Option<(String, String, u32)>,
    painted: Option<(String, String, u32)>,
    loader: Option<IconLoader>,
    loader_root: PathBuf,
    icon_theme: String,
    last_poll: Option<Instant>,
    last_pointer: Option<(i32, i32)>,
    last_motion: Option<Instant>,
    indicator_frame: Option<usize>,
    /// Icon decoded fully transparent for `requested`: the badge stays unmapped and costs
    /// nothing (no pointer query, move or repaint) until the launch or its size changes.
    concealed: bool,
    /// Last `(x, y, side)` sent to `move_resize`; unchanged placement sends no request.
    placed: Option<(i32, i32, u32)>,
    scale_applied: Option<u32>,
    /// `(side, spans)` of the pending-dot `XShape`; a relaunch at the same size reuses it
    /// instead of re-sampling every pixel of the dot silhouette.
    #[allow(clippy::type_complexity)]
    dot_mask: Option<(u32, Vec<(u32, u32, u32)>)>,
    /// Game mode (focused fullscreen) fed by the shell. While active the badge stays unmapped.
    game_mode: GameMode,
}

/// Pure cadence rule: fast while the pointer moved within [`MOTION_WINDOW`], slow once still.
#[must_use]
fn poll_interval(since_motion: Duration) -> Duration {
    if since_motion < MOTION_WINDOW {
        POLL_MOVING
    } else {
        POLL_STILL
    }
}

/// Whether this turn owes an X pointer query. Only a shown badge is sampled, and a sample
/// from an earlier turn is reused until the poll interval elapses: the badge is static, so
/// its placement is recomputed from that sample without another server round trip.
#[must_use]
fn needs_pointer_query(shown: bool, poll_due: bool, has_sample: bool) -> bool {
    shown && (poll_due || !has_sample)
}

/// Single badge deadline: the earliest of the launch expiry and the pointer poll. The badge
/// is static, so there is no frame candidate. `None` means nothing is in flight, so the
/// reactor parks with no badge wakeup at all. Overlapping launches never add a timer: the
/// smallest candidate wins, so several pending launches share this one wakeup.
#[must_use]
fn next_tick(expiry: Option<Instant>, poll: Option<Instant>) -> Option<Instant> {
    expiry.into_iter().chain(poll).min()
}

/// The badge is shown only for a visible launch while no fullscreen app holds focus.
#[must_use]
fn badge_shown(launch_visible: bool, game_mode: GameMode) -> bool {
    launch_visible && !game_mode.active()
}

/// Absolute pointer-poll deadline. Returning `last_poll + interval` instead of
/// `now + interval` keeps unrelated shell ticks from postponing the query.
#[must_use]
fn poll_deadline(last_poll: Option<Instant>, interval: Duration) -> Option<Instant> {
    last_poll.map(|at| at + interval)
}

impl LaunchFeedback {
    pub fn connect(loader_root: PathBuf) -> Result<Self, String> {
        Ok(Self {
            observer: StartupX11Observer::connect()?,
            fragments: Fragments::default(),
            sequences: Sequences::default(),
            surface: None,
            visible: false,
            requested: None,
            painted: None,
            loader: None,
            loader_root,
            icon_theme: String::new(),
            last_poll: None,
            last_pointer: None,
            last_motion: None,
            indicator_frame: None,
            concealed: false,
            placed: None,
            scale_applied: None,
            dot_mask: None,
            game_mode: GameMode::default(),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.observer.fd()
    }

    /// Feeds the shell's focused-fullscreen fact. An edge forces the next pointer query, so
    /// leaving game mode re-shows a still-live launch at once instead of after the poll delay.
    pub fn observe_focused_fullscreen(&mut self, focused_fullscreen: bool) {
        if self.game_mode.observe(focused_fullscreen) != GameModeEdge::Unchanged {
            self.last_poll = None;
        }
    }

    pub fn pointer_position(&self) -> Option<(i32, i32)> {
        self.observer.pointer_position()
    }

    /// Called only on readiness. The platform backend owns all X11 protocol I/O.
    pub fn on_ready(&mut self) -> Result<(), String> {
        let previous = self.sequences.counters;
        for event in self.observer.on_ready(self.sequences.active())? {
            match event {
                StartupX11Event::Fragment {
                    sender,
                    begin,
                    data,
                } => {
                    if let Some(message) = self.fragments.push(sender, begin, data) {
                        self.sequences.accept(message, Instant::now());
                    }
                }
                StartupX11Event::WindowIdentity {
                    startup_id,
                    classes,
                } => {
                    if self
                        .sequences
                        .complete_for_window(startup_id.as_deref(), None)
                        .is_none()
                    {
                        for class in classes {
                            if self
                                .sequences
                                .complete_for_window(None, Some(&class))
                                .is_some()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }
        self.report_transition(previous);
        Ok(())
    }

    fn report_transition(&self, previous: Counters) {
        let current = self.sequences.counters;
        if current == previous {
            return;
        }
        flamewm_debug::emit(
            flamewm_debug::DebugEventId("shell.launch-feedback.lifecycle"),
            Duration::ZERO,
            || {
                format!(
                    "started={} completed={} expired={}",
                    current.started, current.completed, current.expired
                )
            },
        );
    }

    /// No motion events are assumed to originate from `XFixes` cursor-image subscriptions.
    /// One active-only query per 50ms follows the pointer above *all* client windows.
    pub fn tick(
        &mut self,
        runtime: &mut SurfaceRuntime,
        displays: &DisplaySnapshot,
        settings: Option<&SettingsSnapshot>,
        now: Instant,
    ) -> Result<Option<Instant>, UiBackendError> {
        let previous = self.sequences.counters;
        self.sequences.expire(now);
        self.report_transition(previous);
        // One expiry for every launch still running (silent ones included). `None` when
        // the last launch ended, which disarms the badge timer completely.
        let expiry = self.sequences.next_deadline();
        // `launchFeedback` off: the badge stays hidden, but the launches still expire on their deadline.
        let enabled = settings.is_none_or(|snapshot| {
            flamewm_api::settings::setting_bool(snapshot, "launchFeedback", true)
        });
        if !enabled || !badge_shown(self.sequences.visible().is_some(), self.game_mode) {
            // No visible launch, or a fullscreen app holds focus. A SILENT launch still
            // needs its expiry deadline, without pointer polling.
            self.hide(runtime)?;
            return Ok(expiry);
        }
        let since_motion = self
            .last_motion
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        let interval = poll_interval(since_motion);
        let should_poll = self
            .last_poll
            .is_none_or(|last| now.saturating_duration_since(last) >= interval);
        let icon_theme = crate::settings_projection::icon_theme_name(settings);
        if self.icon_theme != icon_theme {
            if let Some(loader) = &mut self.loader {
                loader.set_theme(&icon_theme);
            }
            self.icon_theme = icon_theme;
            self.requested = None;
            self.painted = None;
        }
        if self.concealed {
            // Same launch and size: stay unmapped with no pointer work. A new launch key
            // (or a theme change, which clears `requested`) falls through to a normal frame.
            let same_launch = self.sequences.visible().is_some_and(|s| {
                let side = self.requested.as_ref().map_or(0, |r| r.2);
                updated_launch_key(&s.id, &s.icon, side, self.requested.as_ref()).is_none()
            });
            if same_launch {
                return Ok(expiry);
            }
            self.concealed = false;
        }
        // Bounded active-only pointer query; XFixes cursor notifications do not report motion.
        // The shell's motion events are surface-local (drag, taskbar, popups) and never cover
        // the pointer above client windows, so the badge keeps sampling, but only when the
        // poll is due or it has no sample yet: a still pointer costs no server round trip.
        let mut moved = false;
        if needs_pointer_query(true, should_poll, self.last_pointer.is_some()) {
            let Some((px, py)) = self.observer.pointer_position() else {
                self.hide(runtime)?;
                return Ok(expiry);
            };
            moved = self.last_pointer != Some((px, py));
            if moved || self.last_motion.is_none() {
                self.last_motion = Some(now);
            }
            self.last_pointer = Some((px, py));
            self.last_poll = Some(now);
        }
        let Some((px, py)) = self.last_pointer else {
            self.hide(runtime)?;
            return Ok(expiry);
        };
        let output = output_at(displays, px, py);
        let scale = u32::from(crate::runtime::output_x_scale_percent(output)).clamp(50, 400);
        let side = ((BASE_ICON as u32 * scale + 50) / 100).clamp(8, 64);
        // Compare borrowed sequence fields before allocating a new request key.
        // Pointer updates must not clone app IDs/icons on every active poll.
        let visible = self.sequences.visible().map(|sequence| {
            updated_launch_key(&sequence.id, &sequence.icon, side, self.requested.as_ref())
        });
        let Some(replacement) = visible else {
            self.hide(runtime)?;
            return Ok(expiry);
        };
        let mut ready: Option<IconRaster> = None;
        if let Some(key) = replacement {
            self.requested = Some(key);
            self.painted = None;
            self.concealed = false;
            self.indicator_frame = None;
            // The dot silhouette is the only pixel set while pending. Without an explicit
            // mask the coverage fallback is the full rounded backdrop square.
            let surface = self.surface(runtime)?;
            // A relaunch at the same badge size reuses the previous dot mask instead of
            // re-sampling the silhouette pixel by pixel.
            let cached = self
                .dot_mask
                .as_ref()
                .filter(|entry| entry.0 == side)
                .map(|entry| entry.1.clone());
            let mask = if let Some(spans) = cached {
                spans
            } else {
                let spans = dot_shape_spans(side);
                self.dot_mask = Some((side, spans.clone()));
                spans
            };
            runtime.set_surface_shape_mask(surface, Some(mask))?;
            runtime.with_document(surface, |doc| {
                for id in DOT_IDS {
                    doc.visible(id, true)?;
                }
                doc.visible("launch-icon", false)
            })?;
            runtime.redraw(surface)?;
            if self.loader.is_none() {
                self.loader = IconLoader::spawn(self.loader_root.clone(), self.icon_theme.clone());
            }
            if let Some((_, icon, _)) = &self.requested {
                // The taskbar and Start already decoded this icon into the shared cache: a hit
                // reuses that Arc, so the badge keeps the same colours and holds no private copy.
                ready = shared_icon_raster(icon, side, side)
                    .or_else(|| shared_icon_downscaled(icon, side));
                if ready.is_none() {
                    if let Some(loader) = &mut self.loader {
                        loader.request(IconTarget::TaskSlot(0), icon, side, side);
                    }
                }
            }
        }
        // Queries are paced by the poll deadline above; draining the loader needs no pointer.
        let results = self
            .loader
            .as_mut()
            .map(IconLoader::drain_ready)
            .unwrap_or_default();
        let mut icon_ready = false;
        for result in results {
            // The loader deduplicates by icon identity, not by startup ID. If
            // another launch of the same app begins during a pending decode,
            // the first result is still the correct raster for the new badge.
            if !self
                .requested
                .as_ref()
                .is_some_and(|(_, icon, requested_side)| {
                    matches_icon_result(
                        result.target,
                        &result.name,
                        result.width,
                        result.height,
                        icon,
                        *requested_side,
                    )
                })
            {
                continue;
            }
            let Some(raster) = result.raster else {
                continue;
            };
            // Publish the decoded icon under its shared key (moves the Arc, no pixel copy) so the
            // taskbar and later badges reuse it; the badge paints from the same handle.
            let raster = IconRaster::from(raster);
            note_icon_result(&result.name, result.width, result.height, raster.clone());
            ready = Some(raster);
        }
        if let Some(raster) = ready {
            let surface = self.surface(runtime)?;
            // XShape clips the 24-bit overlay at real PNG/SVG alpha boundaries, so
            // pixels outside the app glyph reveal the desktop instead of opaque black.
            let Some(shape) = alpha_shape_spans(&raster.pixels, raster.width, raster.height) else {
                // Fully transparent glyph: nothing to draw for this launch. Unmap the badge
                // rather than keep dots or a square; it stays concealed until the key changes.
                self.painted.clone_from(&self.requested);
                self.concealed = true;
                self.hide(runtime)?;
                return Ok(expiry);
            };
            runtime.set_surface_shape_mask(surface, Some(shape))?;
            runtime.with_document(surface, |doc| {
                doc.image_rgba8_shared_slice(
                    "launch-icon",
                    raster.source.to_string(),
                    raster.width,
                    raster.height,
                    raster.pixels.clone(),
                )?;
                doc.visible("launch-icon", true)?;
                for id in DOT_IDS {
                    doc.visible(id, false)?;
                }
                Ok(())
            })?;
            self.painted.clone_from(&self.requested);
            icon_ready = true;
        }
        let surface = self.surface(runtime)?;
        // No global cursor replacement and no pointer-event interception.
        let (x, y) = badge_position(px, py, side as i32, scale, output);
        // Static pending badge: the dots are painted once per launch key, highlight on PINNED_DOT.
        if self.painted.is_none() && self.indicator_frame != Some(PINNED_DOT) {
            runtime.with_document(surface, |doc| {
                for (index, id) in DOT_IDS.iter().enumerate() {
                    let color = if index == PINNED_DOT {
                        flamewm_ui_x11::UiColor {
                            r: 101,
                            g: 168,
                            b: 255,
                            a: 255,
                        }
                    } else {
                        flamewm_ui_x11::UiColor {
                            r: 70,
                            g: 80,
                            b: 90,
                            a: 160,
                        }
                    };
                    doc.background(id, color)?;
                }
                Ok(())
            })?;
            self.indicator_frame = Some(PINNED_DOT);
        }
        if self.scale_applied != Some(scale) {
            runtime.apply_output_scale(surface, scale as f32 / 100.0)?;
            self.scale_applied = Some(scale);
        }
        if placement_changed(self.placed, (x, y, side)) {
            // `side` and the origin are X px (the raster and XShape are device px); the request is logical.
            // Raster extent can exceed the nearest-rounded logical extent by one pixel
            // on fractional X device scales; keep the whole icon and XShape inside the surface.
            let logical = crate::runtime::x_rect_to_logical_covering((x, y, side, side));
            runtime.move_resize(surface, logical.0, logical.1, logical.2, logical.3)?;
            self.placed = Some((x, y, side));
        }
        let was_visible = self.visible;
        if !was_visible {
            runtime.show(surface)?;
            self.visible = true;
        }
        // Blend translucent icon edges over the window actually beneath the badge. The live
        // composition is a server round trip, so it follows the pointer poll (windows beneath can
        // move while the pointer stays still) and the badge's own changes, never every shell tick.
        // The desktop layer is the fallback when redirected frames are unavailable.
        if should_poll || icon_ready || !was_visible {
            let rect = (x, y, side, side);
            match runtime.live_backdrop(surface, rect, 0).ok().flatten() {
                Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Pixels(words)) => {
                    runtime.set_surface_backdrop(surface, Some((words.as_slice(), side, side)))?;
                }
                Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Unchanged) => {}
                None => {
                    let words = runtime.desktop_backdrop(rect, 100, 0);
                    runtime.set_surface_backdrop(
                        surface,
                        words.as_deref().map(|words| (words, side, side)),
                    )?;
                }
            }
        }
        if moved || icon_ready || !was_visible {
            runtime.redraw(surface)?;
        }
        // One wakeup covers everything still in flight: the launch expiry and the pointer
        // poll. A skipped query keeps the original deadline, so unrelated ticks never
        // postpone it. The badge is static, so no frame timer is ever armed.
        Ok(next_tick(expiry, poll_deadline(self.last_poll, interval)))
    }

    fn surface(&mut self, runtime: &mut SurfaceRuntime) -> Result<SurfaceHandle, UiBackendError> {
        if let Some(surface) = self.surface {
            return Ok(surface);
        }
        let template = decode_document(ARTIFACT).map_err(UiBackendError::Document)?;
        let surface = runtime.create_surface(
            UiTemplate::new(template),
            SurfaceConfig {
                width: 16,
                height: 16,
                title: "FlameWM launch feedback".into(),
                role: SurfaceRole::Overlay,
                input: SurfaceInputMode::PassThrough,
                initially_visible: false,
                x: 0,
                y: 0,
                identity: None,
            },
        )?;
        self.surface = Some(surface);
        Ok(surface)
    }
    fn hide(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        if self.visible {
            if let Some(surface) = self.surface {
                runtime.hide_refreshing_underlay(surface)?;
            }
            self.visible = false;
        }
        if !self.sequences.active() {
            self.requested = None;
            self.painted = None;
            self.concealed = false;
            self.last_poll = None;
            self.last_pointer = None;
            self.last_motion = None;
            // The existing icon resolver runs on a dedicated worker. Dropping
            // it when the last launch ends closes the queue and terminates
            // that thread instead of retaining a needless idle worker.
            self.loader = None;
        }
        Ok(())
    }
}

/// Convert RGBA8 icon alpha into per-row runs for `XShape`'s 1-bit bounding region.
/// A small alpha cutoff preserves antialiased edges without expanding transparent padding.
fn alpha_shape_spans(pixels: &[u8], width: u32, height: u32) -> Option<Vec<(u32, u32, u32)>> {
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || width > 64 || height > 64 || pixels.len() != len {
        return None;
    }
    let spans = runs_from_coverage(width, height, |x, y| {
        pixels[((y * width + x) * 4 + 3) as usize] >= ALPHA_SHAPE_CUTOFF
    });
    (!spans.is_empty()).then_some(spans)
}

/// Row runs `(y, left, right)` of the pixels for which `covered` holds.
fn runs_from_coverage(
    width: u32,
    height: u32,
    covered: impl Fn(u32, u32) -> bool,
) -> Vec<(u32, u32, u32)> {
    let mut spans = Vec::new();
    for y in 0..height {
        let mut start = None;
        for x in 0..=width {
            if x < width && covered(x, y) {
                start.get_or_insert(x);
            } else if let Some(left) = start.take() {
                spans.push((y, left, x));
            }
        }
    }
    spans
}

/// Device-pixel `XShape` runs for the four pending dots at `side` px. Pixel centres are
/// sampled against the CSS circles, so the mask scales with the badge and holds no pixel
/// outside a dot.
fn dot_shape_spans(side: u32) -> Vec<(u32, u32, u32)> {
    let css_per_px = BASE_ICON as f32 / side.max(1) as f32;
    let radius = DOT_SIZE / 2.0;
    runs_from_coverage(side, side, |x, y| {
        let u = (x as f32 + 0.5) * css_per_px;
        let v = (y as f32 + 0.5) * css_per_px;
        DOT_OFFSETS.iter().any(|&(left, top)| {
            let (dx, dy) = (u - (left + radius), v - (top + radius));
            dx * dx + dy * dy <= radius * radius
        })
    })
}

/// Repaint and move only when the placement differs from the last one sent.
fn placement_changed(last: Option<(i32, i32, u32)>, next: (i32, i32, u32)) -> bool {
    last != Some(next)
}

fn updated_launch_key(
    id: &str,
    icon: &str,
    side: u32,
    existing: Option<&(String, String, u32)>,
) -> Option<(String, String, u32)> {
    let icon = if icon.trim().is_empty() {
        GENERIC_APP_ICON
    } else {
        icon
    };
    if existing.is_some_and(|(old_id, old_icon, old_side)| {
        old_id.as_str() == id && old_icon.as_str() == icon && *old_side == side
    }) {
        None
    } else {
        Some((id.to_owned(), icon.to_owned(), side))
    }
}

/// Box-filter downscale of straight RGBA8 to `dst_w x dst_h`. Colour is averaged premultiplied by
/// alpha, so transparent pixels do not darken edges; the result is straight alpha again. `None`
/// unless the target is strictly smaller on both axes and the buffer matches the source size.
fn downscale_rgba8_box(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 || dst_w >= src_w || dst_h >= src_h {
        return None;
    }
    let (sw, sh) = (src_w as usize, src_h as usize);
    let (dw, dh) = (dst_w as usize, dst_h as usize);
    if src.len() != sw.checked_mul(sh)?.checked_mul(4)? {
        return None;
    }
    let mut out = vec![0u8; dw.checked_mul(dh)?.checked_mul(4)?];
    for dy in 0..dh {
        // Use integer coverage in destination-grid units. Rounding the source
        // bounds to whole pixels gives uneven weights at nonintegral ratios.
        let y_start = dy as u64 * sh as u64;
        let y_end = (dy + 1) as u64 * sh as u64;
        let y0 = (y_start / dh as u64) as usize;
        let y1 = y_end.div_ceil(dh as u64) as usize;
        for dx in 0..dw {
            let x_start = dx as u64 * sw as u64;
            let x_end = (dx + 1) as u64 * sw as u64;
            let x0 = (x_start / dw as u64) as usize;
            let x1 = x_end.div_ceil(dw as u64) as usize;
            let (mut sum_r, mut sum_g, mut sum_b, mut sum_a) = (0u128, 0u128, 0u128, 0u128);
            for y in y0..y1 {
                let wy = y_end.min((y + 1) as u64 * dh as u64) - y_start.max(y as u64 * dh as u64);
                for x in x0..x1 {
                    let wx =
                        x_end.min((x + 1) as u64 * dw as u64) - x_start.max(x as u64 * dw as u64);
                    let i = (y * sw + x) * 4;
                    let a = u128::from(src[i + 3]) * u128::from(wx) * u128::from(wy);
                    sum_r += u128::from(src[i]) * a;
                    sum_g += u128::from(src[i + 1]) * a;
                    sum_b += u128::from(src[i + 2]) * a;
                    sum_a += a;
                }
            }
            let count = sw as u128 * sh as u128;
            let o = (dy * dw + dx) * 4;
            let half = sum_a / 2;
            if let (Some(r), Some(g), Some(b)) = (
                (sum_r + half).checked_div(sum_a),
                (sum_g + half).checked_div(sum_a),
                (sum_b + half).checked_div(sum_a),
            ) {
                out[o] = r as u8;
                out[o + 1] = g as u8;
                out[o + 2] = b as u8;
            }
            out[o + 3] = ((sum_a + count / 2) / count) as u8;
        }
    }
    Some(out)
}

/// Badge raster when the exact size is not cached: the taskbar's larger raster of the same icon,
/// box-downscaled to `side`. The large entry stays shared; only the small badge copy is new.
fn shared_icon_downscaled(name: &str, side: u32) -> Option<IconRaster> {
    [32u32, 48, 64]
        .into_iter()
        .filter(|&s| s > side)
        .find_map(|s| {
            let src = shared_icon_raster(name, s, s)?;
            let pixels = downscale_rgba8_box(&src.pixels, src.width, src.height, side, side)?;
            Some(IconRaster {
                source: src.source,
                width: side,
                height: side,
                pixels: std::sync::Arc::from(pixels),
            })
        })
}

fn matches_icon_result(
    target: IconTarget,
    name: &str,
    width: u32,
    height: u32,
    requested: &str,
    side: u32,
) -> bool {
    target == IconTarget::TaskSlot(0) && name == requested && width == side && height == side
}

fn output_at(displays: &DisplaySnapshot, x: i32, y: i32) -> Option<&OutputSnapshot> {
    displays
        .outputs
        .iter()
        .filter(|o| o.connected)
        .find(|o| {
            let r = o.geometry;
            x >= r.x
                && y >= r.y
                && x < r.x.saturating_add(r.width)
                && y < r.y.saturating_add(r.height)
        })
        .or_else(|| displays.outputs.iter().find(|o| o.primary && o.connected))
}

fn badge_position(
    px: i32,
    py: i32,
    side: i32,
    scale: u32,
    output: Option<&OutputSnapshot>,
) -> (i32, i32) {
    let offset = ((i64::from(BASE_OFFSET) * i64::from(scale) + 50) / 100) as i32;
    let (mut x, mut y) = (px.saturating_add(offset), py.saturating_add(offset));
    if let Some(out) = output {
        let r = out.geometry;
        let right = r.x.saturating_add(r.width);
        let bottom = r.y.saturating_add(r.height);
        // Flip rather than clamp across the pointer hot spot at screen edges.
        if x.saturating_add(side) > right {
            x = px.saturating_sub(offset).saturating_sub(side);
        }
        if y.saturating_add(side) > bottom {
            y = py.saturating_sub(offset).saturating_sub(side);
        }
        x = x.clamp(r.x, right.saturating_sub(side).max(r.x));
        y = y.clamp(r.y, bottom.saturating_sub(side).max(r.y));
    }
    (x, y)
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_mask_drops_transparent_corners_and_keeps_the_half_alpha_edge() {
        // 3x1 icon: alpha 0 corner (RGB 000000), half-alpha edge, opaque centre.
        let pixels = [0, 0, 0, 0, 200, 50, 50, 128, 255, 255, 255, 255];
        assert_eq!(
            alpha_shape_spans(&pixels, 3, 1),
            Some(vec![(0, 1, 3)]),
            "transparent corner is outside the shape; the edge is inside"
        );
        assert_eq!(alpha_shape_spans(&[0, 0, 0, 0], 1, 1), None);
    }

    use super::*;
    use flamewm_api::{ModeId, OutputId, Rect};
    fn snapshot() -> DisplaySnapshot {
        DisplaySnapshot {
            generation: 0,
            pending: None,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("left"),
                connector: "DP-1".into(),
                edid_identity: String::new(),
                connected: true,
                primary: true,
                geometry: Rect::new(-1920, -100, 1920, 1080),
                current_mode: ModeId(1),
                modes: vec![],
                shell_scale_percent: 150,

                rotation: flamewm_api::display::Rotation::Normal,
            }],
        }
    }
    #[test]
    fn badge_icon_keeps_colours_and_shares_the_cached_pixels() {
        // 2x1 opaque icon: red and blue. The badge must keep both colours and read the same
        // Arc the shared cache holds, not a private copy.
        let key = "flamewm-test-launch-badge-colours";
        let raster = flamewm_integrations_linux::icons::Rgba8Raster {
            source: std::sync::Arc::from(key),
            width: 2,
            height: 1,
            pixels: std::sync::Arc::from(vec![255_u8, 0, 0, 255, 0, 0, 255, 255]),
            origin: flamewm_integrations_linux::icons::IconOrigin::PackagedFallback,
            fallback_reason: None,
        };
        note_icon_result(key, 16, 16, raster);
        let hit = shared_icon_raster(key, 16, 16).expect("cached badge icon");
        assert_eq!(hit.pixels.as_ref(), &[255, 0, 0, 255, 0, 0, 255, 255]);
        let colours: std::collections::BTreeSet<[u8; 3]> = hit
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| [px[0], px[1], px[2]])
            .collect();
        assert_eq!(colours.len(), 2, "multi-colour icon must stay multi-colour");
        let again = shared_icon_raster(key, 16, 16).expect("second lookup");
        assert!(std::sync::Arc::ptr_eq(&hit.pixels, &again.pixels));
    }

    #[test]
    fn same_app_overlapping_launch_uses_inflight_icon_result() {
        // A first launch's result is reusable by a second launch with the
        // same icon. The loader does not know startup IDs and coalesces keys.
        assert!(matches_icon_result(
            IconTarget::TaskSlot(0),
            "org.kde.dolphin",
            24,
            24,
            "org.kde.dolphin",
            24
        ));
        assert!(!matches_icon_result(
            IconTarget::TaskSlot(0),
            "org.kde.dolphin",
            24,
            24,
            "org.kde.kate",
            24
        ));
        assert!(!matches_icon_result(
            IconTarget::TaskSlot(0),
            "org.kde.dolphin",
            16,
            16,
            "org.kde.dolphin",
            24
        ));
    }

    #[test]
    fn stable_launch_key_does_not_allocate_another_owned_key() {
        let current = ("launch-1".to_owned(), "org.kde.kate".to_owned(), 24);
        assert_eq!(
            updated_launch_key("launch-1", "org.kde.kate", 24, Some(&current)),
            None
        );
        assert_eq!(
            updated_launch_key("launch-2", "org.kde.kate", 24, Some(&current)),
            Some(("launch-2".to_owned(), "org.kde.kate".to_owned(), 24))
        );
        assert_eq!(
            updated_launch_key("launch-1", "org.kde.kate", 32, Some(&current)),
            Some(("launch-1".to_owned(), "org.kde.kate".to_owned(), 32))
        );
        assert_eq!(
            updated_launch_key("launch-1", "  ", 24, None),
            Some((
                "launch-1".to_owned(),
                "application-x-executable".to_owned(),
                24
            ))
        );
    }

    #[test]
    fn alpha_shape_excludes_transparent_padding_and_holes() {
        let mut rgba = vec![0_u8; 4 * 4 * 4];
        for (x, y) in [(1, 1), (2, 1), (2, 2)] {
            rgba[(y * 4 + x) * 4 + 3] = 255;
        }
        assert_eq!(
            alpha_shape_spans(&rgba, 4, 4),
            Some(vec![(1, 1, 3), (2, 2, 3)])
        );
        assert_eq!(alpha_shape_spans(&[], 4, 4), None);
        assert_eq!(alpha_shape_spans(&[0; 16 * 4], 4, 4), None);
    }

    #[test]
    fn dot_mask_is_exactly_the_four_circles() {
        let spans = dot_shape_spans(16);
        // Four disjoint 4px circles: 2 + 4 + 4 + 2 pixels each.
        let area: u32 = spans.iter().map(|&(_, l, r)| r - l).sum();
        assert_eq!(area, 48);
        let dots = [(6, 0), (12, 6), (6, 12), (0, 6)];
        for &(y, left, right) in &spans {
            for x in left..right {
                let inside_rect = dots
                    .iter()
                    .any(|&(dx, dy)| x >= dx && x < dx + 4 && y >= dy && y < dy + 4);
                assert!(inside_rect, "pixel ({x},{y}) outside every dot rect");
            }
        }
        // Rounded: the top-left corner of the first dot is not drawn.
        assert!(!spans.contains(&(0, 6, 10)));
        assert!(spans.contains(&(0, 7, 9)));
        // Scaled badge keeps the mask inside the window and non-empty.
        let big = dot_shape_spans(24);
        assert!(big.iter().all(|&(y, l, r)| y < 24 && l < r && r <= 24));
        assert_ne!(big.len(), 0);
    }

    #[test]
    fn placement_change_gates_move_requests() {
        assert!(placement_changed(None, (1, 2, 16)));
        assert!(!placement_changed(Some((1, 2, 16)), (1, 2, 16)));
        assert!(placement_changed(Some((1, 2, 16)), (1, 3, 16)));
        assert!(placement_changed(Some((1, 2, 16)), (1, 2, 24)));
    }

    #[test]
    fn placement_handles_negative_origin_and_output_corner() {
        let snap = snapshot();
        let output = output_at(&snap, -1910, -90).expect("left output");
        assert_eq!(
            badge_position(-1910, -90, 24, 150, Some(output)),
            (-1890, -70)
        );
        assert_eq!(badge_position(-5, 970, 24, 150, Some(output)), (-49, 926));
    }

    #[test]
    fn pointer_cadence_is_fast_only_while_moving() {
        assert_eq!(poll_interval(Duration::ZERO), POLL_MOVING);
        assert_eq!(
            poll_interval(MOTION_WINDOW.checked_sub(Duration::from_millis(1)).unwrap()),
            POLL_MOVING
        );
        assert_eq!(poll_interval(MOTION_WINDOW), POLL_STILL);
        assert_eq!(poll_interval(Duration::from_secs(14)), POLL_STILL);
    }

    #[test]
    fn pointer_query_is_skipped_without_a_shown_badge() {
        // No launch or a fullscreen host: the pointer is never sampled, due or not.
        assert!(!needs_pointer_query(false, true, true));
        assert!(!needs_pointer_query(false, true, false));
    }

    #[test]
    fn known_pointer_is_reused_until_the_poll_is_due() {
        // Still pointer with a sample: placement reuses it, no X server round trip.
        assert!(!needs_pointer_query(true, false, true));
        // Due poll, or the first placement without a sample: query.
        assert!(needs_pointer_query(true, true, true));
        assert!(needs_pointer_query(true, false, false));
        assert!(needs_pointer_query(true, true, false));
    }

    #[test]
    fn idle_badge_arms_no_timer() {
        // No launch in flight: expiry, poll and animation are all absent, so the reactor
        // parks instead of waking for a badge that has nothing to show.
        assert_eq!(next_tick(None, None), None);
        assert_eq!(poll_deadline(None, POLL_MOVING), None);
    }

    #[test]
    fn static_badge_has_no_frame_deadline() {
        // The pending badge no longer cycles frames: only expiry and the pointer poll wake it.
        let t0 = Instant::now();
        let expiry = t0 + Duration::from_secs(15);
        let poll = t0 + POLL_MOVING;
        assert_eq!(next_tick(Some(expiry), None), Some(expiry));
        assert_eq!(next_tick(Some(expiry), Some(poll)), Some(poll));
        assert_eq!(next_tick(None, Some(poll)), Some(poll));
    }

    #[test]
    fn overlapping_launches_share_one_earliest_deadline() {
        let t0 = Instant::now();
        let expiry = t0 + Duration::from_secs(15);
        let poll = t0 + Duration::from_millis(250);
        let sooner = t0 + Duration::from_secs(3);
        assert_eq!(next_tick(Some(expiry), Some(poll)), Some(poll));
        assert_eq!(next_tick(Some(sooner), Some(poll)), Some(poll));
        assert_eq!(next_tick(Some(sooner), None), Some(sooner));
    }

    #[test]
    fn fullscreen_focus_hides_and_restores_the_badge() {
        let mut game = GameMode::default();
        assert!(badge_shown(true, game), "visible launch shows by default");
        assert!(!badge_shown(false, game), "no launch, no badge");
        game.observe(true);
        assert!(
            !badge_shown(true, game),
            "focused fullscreen hides the badge"
        );
        game.observe(false);
        assert!(badge_shown(true, game), "leaving fullscreen shows it again");
    }

    #[test]
    fn generic_icon_is_used_for_unknown_or_blank_icons() {
        let blank = updated_launch_key("launch-1", "  ", 16, None);
        assert_eq!(
            blank.as_ref().map(|key| key.1.as_str()),
            Some(GENERIC_APP_ICON)
        );
    }

    #[test]
    fn poll_deadline_is_absolute_and_not_pushed_by_unrelated_ticks() {
        let t0 = Instant::now();
        let due = poll_deadline(Some(t0), POLL_STILL);
        assert_eq!(due, Some(t0 + POLL_STILL));
        // Recomputing from the same last_poll keeps the original instant.
        assert_eq!(poll_deadline(Some(t0), POLL_STILL), due);
    }
}

#[cfg(test)]
mod downscale_tests {
    use super::downscale_rgba8_box;

    #[test]
    fn box_downscale_averages_premultiplied_colour_and_alpha() {
        // Red and blue opaque, two transparent pixels: colour comes only from the opaque pair.
        let src = [255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        let out = downscale_rgba8_box(&src, 2, 2, 1, 1).expect("downscale");
        assert_eq!(out, vec![128, 0, 128, 128]);
    }

    #[test]
    fn box_downscale_weights_partial_pixels_at_noninteger_ratios() {
        // Each destination pixel covers one full column and half the middle one.
        let row = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
        let src = row.repeat(3);
        let out = downscale_rgba8_box(&src, 3, 3, 2, 2).expect("downscale");
        assert_eq!(out, [170, 85, 0, 255, 0, 85, 170, 255].repeat(2));
    }

    #[test]
    fn transparent_colours_do_not_tint_partial_pixel_coverage() {
        let row = [255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 255];
        let src = row.repeat(3);
        let out = downscale_rgba8_box(&src, 3, 3, 2, 2).expect("downscale");
        assert_eq!(out, [255, 0, 0, 170, 0, 0, 255, 170].repeat(2));
    }

    #[test]
    fn box_downscale_refuses_upscale_and_bad_buffers() {
        let src = [0u8; 16];
        assert!(downscale_rgba8_box(&src, 2, 2, 2, 2).is_none());
        assert!(downscale_rgba8_box(&src, 2, 2, 4, 1).is_none());
        assert!(downscale_rgba8_box(&src[..8], 2, 2, 1, 1).is_none());
    }
}
