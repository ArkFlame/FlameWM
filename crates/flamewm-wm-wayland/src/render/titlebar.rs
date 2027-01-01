//! Window chrome: decoration cache, titlebar and outline rasterisation, corner geometry.

use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::{ErasedContextId, Renderer};

use super::*;
use crate::chrome_buttons::{self, Feedback};

#[derive(Default)]
pub struct Decorations {
    pub(super) parts: HashMap<WindowId, ChromeBuffer>,
    /// Blurred desktop layer per output (straight RGBA, output-sized), keyed by the output's name.
    /// Translucent chrome on an output blends over that output's entry only.
    pub(super) desktops: HashMap<String, DesktopBackdrop>,
    /// Per-output GL textures the desktop captures render into, kept between captures and replaced
    /// only when that output's size changes. About 4 bytes per output pixel while resident.
    pub(super) scratch: HashMap<String, ((usize, usize), GlesTexture)>,
    /// Popup tiles keyed by capture generation, rect and corner radius (a radius change re-masks the
    /// same rect). The generation names the capture the tile was cropped from, so tiles from another
    /// output's capture never alias one another.
    pub(super) surfaces: HashMap<(u64, i32, i32, i32, i32, u32), MemoryRenderBuffer>,
    /// Stable element identity of every GPU-drawn bar and popup backdrop, so damage is tracked.
    pub(super) gpu_ids: HashMap<GpuElementKey, Id>,
    /// Scene beneath translucent Docks and managed windows, keyed by site identity.
    pub(super) docks: HashMap<BackdropSite, DockBacking>,
    /// Dock-sized GL texture the dock scene is rendered into; reused while the size matches.
    pub(super) dock_scratch: Option<((usize, usize), GlesTexture)>,
    /// Rounded-client clip program and the GL context that compiled it. A program name is valid only
    /// in its own context, and resume builds a new context, so the cache is replaced when the context
    /// id changes. `None` records a failed compile for that context, so it is tried once per context.
    pub(super) clip: Option<(ErasedContextId, Option<GlesTexProgram>)>,
    /// Resolved `windowOutlineColor` / `windowOutlineOpacity` / `windowOutlineWidth` / `outlines`,
    /// pushed from the shared settings owner. `None` until the first settings sync draws nothing.
    pub(super) outline: Option<OutlinePaint>,
    /// Ring strips per managed window from the shared rasteriser, rebuilt only on input change.
    pub(super) rings: HashMap<WindowId, OutlineRing>,
    /// `windowShadows` pieces per managed window, rebuilt only when the corner radius changes.
    pub(super) shadows: shadow::ShadowCache,
}

/// Which GPU backdrop an element id belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum GpuElementKey {
    Bar(WindowId),
    /// Device rect of an override-redirect surface.
    Popup(i32, i32, i32, i32),
}

/// Ids kept before they start over; a fresh id only repaints its element once.
const MAX_GPU_IDS: usize = 256;

fn element_id(ids: &mut HashMap<GpuElementKey, Id>, key: GpuElementKey) -> Id {
    if ids.len() >= MAX_GPU_IDS && !ids.contains_key(&key) {
        ids.clear();
    }
    ids.entry(key).or_insert_with(Id::new).clone()
}

/// Resolved window outline colour, opacity and band width.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct OutlinePaint {
    pub(super) rgb: u32,
    pub(super) alpha: u8,
    pub(super) width: u32,
}

/// One uploaded ring strip: offset from the frame origin, size in pixels, and its buffer.
pub(super) struct OutlineStrip {
    pub(super) offset: (i32, i32),
    pub(super) size: (i32, i32),
    pub(super) buffer: MemoryRenderBuffer,
}

/// One window's cached outline: the inputs it was built from and the strips to draw.
pub(super) struct OutlineRing {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) radius: u32,
    pub(super) paint: OutlinePaint,
    /// How many times the strips below were rasterised (a cache hit keeps the count).
    pub(super) builds: u32,
    pub(super) strips: Vec<OutlineStrip>,
}

impl OutlineRing {
    /// Whether the cached strips still describe this window at these inputs. The frame position is
    /// not an input: strips are offsets from the frame origin and are placed when the element is
    /// built, so a moved window reuses them instead of re-rasterising and re-uploading every frame.
    pub(super) fn matches(&self, size: (u32, u32), radius: u32, paint: OutlinePaint) -> bool {
        (self.width, self.height) == size && self.radius == radius && self.paint == paint
    }
}

/// Opaque ARGB8888 bytes (little-endian B, G, R, A) from straight RGBA pixels.
pub(super) fn opaque_argb_bytes(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| [px[2], px[1], px[0], 255])
        .collect()
}

/// Premultiplied ARGB8888 bytes (little-endian B, G, R, A) from straight RGBA pixels. The memory
/// element's texture is premultiplied, so a straight-alpha outline would show a bright fringe on
/// its antialiased arc.
pub(crate) fn premultiplied_argb_bytes(rgba: &[u8]) -> Vec<u8> {
    let (source, _) = rgba.as_chunks::<4>();
    let mut out = vec![0_u8; source.len() * 4];
    let (target, _) = out.as_chunks_mut::<4>();
    for (dst, px) in target.iter_mut().zip(source) {
        let alpha = u32::from(px[3]);
        // Opaque pixels dominate (`(c * 255 + 127) / 255 == c`): only reorder their channels.
        *dst = if alpha == 255 {
            [px[2], px[1], px[0], 255]
        } else {
            let scale = |channel: u8| ((u32::from(channel) * alpha + 127) / 255) as u8;
            [scale(px[2]), scale(px[1]), scale(px[0]), px[3]]
        };
    }
    out
}

/// A bar's GPU copy of the desktop capture, cropped to just the region the bar samples.
/// Cropping keeps each bar's element id its own while cutting the per-bar texture from the
/// whole reduced output to the bar's few stored rows.
pub(super) struct DesktopUpload {
    /// Capture generation the pixels came from.
    generation: u64,
    /// Stored-texel origin of the crop. With the generation and `size` it is the content stamp of
    /// the upload: equal stamps hold equal pixels, so a bar that moves onto the same texels keeps
    /// its buffer and only takes the new `src`.
    origin: (usize, usize),
    /// Sampling rect inside the cropped texture, in stored texels (fractional, follows the bar).
    src: Rectangle<f64, Logical>,
    /// Cropped texture size in stored texels.
    size: (usize, usize),
    buffer: MemoryRenderBuffer,
}

pub(super) struct ChromeBuffer {
    pub(super) origin: (i32, i32),
    pub(super) width: i32,
    /// Device scale the cached pixels were rasterised at: the buffer is `device_bar_size(width, scale)`.
    pub(super) scale: f64,
    pub(super) active: bool,
    pub(super) maximized: bool,
    /// Corner-radius eligibility of the window's placement mode (see `Mode::rounded_frame`).
    pub(super) rounded: bool,
    /// Pointer feedback the cached pixels were drawn with.
    pub(super) feedback: Feedback,
    pub(super) title: String,
    /// The bar itself: translucent fill, border and controls, with nothing under it. The blurred
    /// desktop is a separate GPU element, so moving the bar never rebuilds these pixels.
    pub(super) buffer: MemoryRenderBuffer,
    /// This bar's cropped uploads of the reduced desktop captures, one per output the bar is drawn on
    /// (keyed by output name), each keyed by capture generation and bar rect. Each upload owns its
    /// buffer because an element id is the buffer's identity.
    pub(super) desktop: HashMap<String, DesktopUpload>,
}

/// Source of capture generations. Process-wide and never reused, so a generation names one capture
/// unambiguously even across outputs.
static CAPTURE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Whether one control draws differently between two feedback states.
fn slot_state_changed(from: Feedback, to: Feedback, button: Button) -> bool {
    (from.hover == Some(button), from.pressed == Some(button))
        != (to.hover == Some(button), to.pressed == Some(button))
}

/// Union of the bar columns owned by every control whose state changed, or `None` when no
/// control changed on this bar.
///
/// The controls are adjacent, so moving hover between two of them is one small span (the
/// intervening control is conservatively included) rather than one damage entry per button.
/// The memory buffer's upload merges a frame's damage into a single region anyway.
fn feedback_damage(
    from: Feedback,
    to: Feedback,
    slots: &[ControlSlot],
    width: i32,
) -> Option<(i32, i32)> {
    let mut span: Option<(i32, i32)> = None;
    for slot in slots {
        if !slot_state_changed(from, to, slot.button) {
            continue;
        }
        // Narrow bars place controls past their right edge; damage and clear only the columns
        // the buffer owns, or the GL upload exceeds the texture.
        let Some((x0, x1)) = owned_span(slot.x0, slot.x1, width) else {
            continue;
        };
        span = Some(match span {
            Some((a, b)) => (a.min(x0), b.max(x1)),
            None => (x0, x1),
        });
    }
    span
}

/// Repaints every control whose state changed and returns the single damage span covering them.
/// `None` when nothing on this bar changed (or every changed control lies outside it).
fn repaint_feedback_into(
    out: &mut [u8],
    (w, h): (usize, usize),
    rounded: bool,
    previous: Feedback,
    feedback: Feedback,
    slots: &[ControlSlot],
    edge: u32,
) -> Option<Rectangle<i32, Buffer>> {
    let (x0, x1) = feedback_damage(previous, feedback, slots, w as i32)?;
    for slot in slots {
        if !slot_state_changed(previous, feedback, slot.button) {
            continue;
        }
        let Some((sx0, sx1)) = owned_span(slot.x0, slot.x1, w as i32) else {
            continue;
        };
        // The glyph and disk stay on the unclipped cell, so a narrow bar never shifts them.
        let cell = (slot.x0, slot.x1);
        let mut clipped = *slot;
        clipped.x0 = sx0;
        clipped.x1 = sx1;
        repaint_slot(out, w, h, rounded, None, &clipped, cell, feedback, edge);
    }
    // Device rows: the bar is `h` device pixels tall, which is TITLEBAR_HEIGHT only at scale 1. A
    // logical height uploads just the top 1/scale of a repainted control, and the rest keeps stale
    // texels on the GPU until the texture is re-imported.
    Some(Rectangle::new((x0, 0).into(), ((x1 - x0), h as i32).into()))
}

impl ChromeBuffer {
    /// Repaints the controls whose hover or pressed state differs from the cached bar. Only those
    /// button rects are damaged; the rest of the bitmap and its damage bag are untouched.
    /// Returns whether any pixels were repainted.
    pub(super) fn repaint_feedback(&mut self, feedback: Feedback) -> bool {
        let previous = self.feedback;
        if previous == feedback {
            return false;
        }
        let (w, h) = device_bar_size(self.width, self.scale);
        let edge = device_px(chrome_buttons::glyph_edge() as i32, self.scale) as u32;
        let slots = device_slots(control_slots(self.width, self.maximized), self.scale);
        // No control on this bar changed (or every changed one lies outside it): store the new
        // state without opening the buffer, so its commit and cached element stay untouched.
        if feedback_damage(previous, feedback, &slots, w as i32).is_none() {
            self.feedback = feedback;
            return false;
        }
        let rounded = self.rounded;
        let ChromeBuffer { buffer, .. } = self;
        let mut ctx = buffer.render();
        // One draw for the whole union: the upload merges the frame's damage into one region,
        // so a draw per button would only add bookkeeping around the same single update.
        let mut damage: Option<Rectangle<i32, Buffer>> = None;
        let _ = ctx.draw(|mem| {
            damage = repaint_feedback_into(mem, (w, h), rounded, previous, feedback, &slots, edge);
            Ok::<_, std::convert::Infallible>(damage.iter().copied().collect())
        });
        drop(ctx);
        self.feedback = feedback;
        damage.is_some()
    }
}

/// Repaints a `width`-wide bar into its existing render buffer. The buffer was created at this
/// width and [`TITLEBAR_HEIGHT`], so the pixels fit without a reallocation.
#[allow(clippy::too_many_arguments)]
fn paint_bar_into(
    buffer: &mut MemoryRenderBuffer,
    width: i32,
    active: bool,
    maximized: bool,
    rounded: bool,
    feedback: Feedback,
    title: &str,
    scale: f64,
) {
    let (w, h) = device_bar_size(width, scale);
    let full = Rectangle::<i32, Buffer>::from_size(Size::from((w as i32, h as i32)));
    let mut ctx = buffer.render();
    let _ = ctx.draw(|mem| {
        chrome_pixels_into(
            mem, width, active, maximized, rounded, feedback, title, None, scale,
        );
        Ok::<_, std::convert::Infallible>(vec![full])
    });
    drop(ctx);
}

/// Columns `x0..x1` clipped to a `w`-wide bar, or `None` when the bar owns none of them.
fn owned_span(x0: i32, x1: i32, w: i32) -> Option<(i32, i32)> {
    let (x0, x1) = (x0.clamp(0, w), x1.clamp(0, w));
    (x1 > x0).then_some((x0, x1))
}

/// One titlebar control: its button, glyph role and horizontal span in the bar.
#[derive(Clone, Copy)]
pub(super) struct ControlSlot {
    pub(super) button: Button,
    role: WindowControlRole,
    x0: i32,
    x1: i32,
}

/// The control spans of [`control_slots`] in device pixels at `scale`.
pub(super) fn device_slots(slots: [ControlSlot; 3], scale: f64) -> [ControlSlot; 3] {
    slots.map(|slot| ControlSlot {
        x0: (f64::from(slot.x0) * scale).round() as i32,
        x1: (f64::from(slot.x1) * scale).round() as i32,
        ..slot
    })
}

pub(super) fn control_slots(width: i32, maximized: bool) -> [ControlSlot; 3] {
    chrome::control_button_geometries(chrome::SceneRect::new(0, 0, width, TITLEBAR_HEIGHT)).map(
        |geometry| {
            let role = match geometry.role {
                WindowControlRole::Maximize if maximized => WindowControlRole::Restore,
                role => role,
            };
            let button = match role {
                WindowControlRole::Close => Button::Close,
                WindowControlRole::Minimize => Button::Minimize,
                WindowControlRole::Maximize | WindowControlRole::Restore => Button::Maximize,
            };
            ControlSlot {
                button,
                role,
                x0: geometry.bounds.x,
                x1: geometry.bounds.x + geometry.bounds.width,
            }
        },
    )
}

/// Opaque-over-backdrop titlebar background for columns `x0..x1` of a `w` x `h` bar.
#[allow(clippy::too_many_arguments)]
fn paint_background(
    out: &mut [u8],
    w: usize,
    h: usize,
    rounded: bool,
    backdrop: Option<&[u8]>,
    x0: i32,
    x1: i32,
) {
    // Rounded top corners use alpha, not an opaque bounding rectangle. The actual pixels
    // underneath remain visible via Smithay's compositor.
    let radius = titlebar_corner_radius(rounded, w as i32, h as i32);
    // Flat glass takes no blurred desktop under the fill: the opaque solid covers it anyway.
    let backdrop = if glass_flat() { None } else { backdrop };
    let (_, fill_alpha) = titlebar_fill();
    // One atomic material load and two loop bounds for the whole bar, not per pixel.
    let material = current_titlebar_material();
    let width = w as i32;
    let (first, last) = (x0.max(0), x1.min(width));
    for y in 0..h as i32 {
        for x in first..last {
            let corner = if y < radius && x < radius {
                Some((radius - 1 - x, radius - 1 - y))
            } else if y < radius && x >= width - radius {
                Some((x - (width - radius), radius - 1 - y))
            } else {
                None
            };
            let coverage = corner.map_or(1.0, |(dx, dy)| {
                let distance = ((dx as f32 + 0.5).powi(2) + (dy as f32 + 0.5).powi(2)).sqrt();
                (radius as f32 + 0.5 - distance).clamp(0.0, 1.0)
            });
            if let Some(back) = backdrop {
                let at = (y as usize * w + x as usize) * 4;
                let rgb = u32::from_be_bytes([0, back[at], back[at + 1], back[at + 2]]);
                put(out, w, h, x, y, rgb, (255.0 * coverage).round() as u8);
            }
            let alpha = (f32::from(fill_alpha) * coverage).round() as u8;
            put(out, w, h, x, y, material, alpha);
            if y == 0 || x == 0 || x == width - 1 {
                put(out, w, h, x, y, BORDER, (63.0 * coverage).round() as u8);
            }
        }
    }
}

/// Rebuilds one control's columns: clears them, lays the background, then draws the control.
/// Only these columns change; the rest of the bar is left as it was.
#[allow(clippy::too_many_arguments)]
fn repaint_slot(
    out: &mut [u8],
    w: usize,
    h: usize,
    rounded: bool,
    backdrop: Option<&[u8]>,
    slot: &ControlSlot,
    cell: (i32, i32),
    feedback: Feedback,
    edge: u32,
) {
    for y in 0..h {
        let row = y * w * 4;
        out[row + slot.x0 as usize * 4..row + slot.x1 as usize * 4].fill(0);
    }
    paint_background(out, w, h, rounded, backdrop, slot.x0, slot.x1);
    chrome_buttons::paint_control(
        out,
        w,
        h,
        cell,
        edge,
        slot.role,
        slot.button,
        feedback,
        crate::render::titlebar_button_shape(),
    );
}

/// The texels a bar samples from the stored capture: the crop origin and size (with one texel of
/// margin so bilinear sampling and edge clamping see the same texels as the full image), and the
/// sampling rect relative to the crop. Pure geometry: no pixels are copied, so a bar can tell
/// whether its crop would hold the same texels as the one already uploaded.
#[derive(Clone, Copy)]
struct CropRegion {
    origin: (usize, usize),
    size: (usize, usize),
    src: Rectangle<f64, Logical>,
}

/// The crop region of a `rect` bar in a capture stored at `stored` texels, or `None` when the bar
/// lies outside the capture.
fn desktop_crop_region(
    stored: (usize, usize),
    rect: Rect,
    scale: f64,
    // Layout-space physical origin of the capture (`super::capture_origin`).
    capture_origin: Point<i32, smithay::utils::Physical>,
) -> Option<CropRegion> {
    let (sw, sh) = stored;
    let mut src = super::backing_element::source_rect(
        (rect.x, rect.y),
        rect.w.max(1) as usize,
        TITLEBAR_HEIGHT as usize,
        scale,
        DESKTOP_SCALE,
    );
    // The bar's texels are layout-space; the capture's first texel is the primary's origin.
    src.loc.x -= f64::from(capture_origin.x) / DESKTOP_SCALE as f64;
    src.loc.y -= f64::from(capture_origin.y) / DESKTOP_SCALE as f64;
    let x0 = (src.loc.x.floor() as i64 - 1).clamp(0, sw as i64) as usize;
    let y0 = (src.loc.y.floor() as i64 - 1).clamp(0, sh as i64) as usize;
    let x1 = ((src.loc.x + src.size.w).ceil() as i64 + 1).clamp(0, sw as i64) as usize;
    let y1 = ((src.loc.y + src.size.h).ceil() as i64 + 1).clamp(0, sh as i64) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(CropRegion {
        origin: (x0, y0),
        size: (x1 - x0, y1 - y0),
        src: Rectangle::new(
            (src.loc.x - x0 as f64, src.loc.y - y0 as f64).into(),
            src.size,
        ),
    })
}

/// Stored texels a fresh upload extends past the bar's own crop on each side. A bar that moves
/// within this margin keeps its upload and only takes a new sampling rect
/// (see [`upload_offset`]).
const UPLOAD_MARGIN_TEXELS: usize = 8;

/// `needed` widened by [`UPLOAD_MARGIN_TEXELS`] on each side, clamped to the capture. The sampled
/// texels and their values are unchanged; the upload just holds more of them for reuse.
fn padded_crop_region(stored: (usize, usize), needed: CropRegion) -> CropRegion {
    let (sw, sh) = stored;
    let x0 = needed.origin.0.saturating_sub(UPLOAD_MARGIN_TEXELS);
    let y0 = needed.origin.1.saturating_sub(UPLOAD_MARGIN_TEXELS);
    let x1 = (needed.origin.0 + needed.size.0 + UPLOAD_MARGIN_TEXELS).min(sw);
    let y1 = (needed.origin.1 + needed.size.1 + UPLOAD_MARGIN_TEXELS).min(sh);
    let shift = ((needed.origin.0 - x0) as f64, (needed.origin.1 - y0) as f64);
    CropRegion {
        origin: (x0, y0),
        size: (x1 - x0, y1 - y0),
        src: Rectangle::new(
            (needed.src.loc.x + shift.0, needed.src.loc.y + shift.1).into(),
            needed.src.size,
        ),
    }
}

/// Texel offset of the `needed` crop inside an upload holding `cached` (both as `(origin, size)` in
/// stored texels), or `None` when the upload lacks a texel the bar samples. Same capture plus this
/// offset means the same pixels: the bar only moves its sampling rect by the offset.
fn upload_offset(
    cached: ((usize, usize), (usize, usize)),
    needed: ((usize, usize), (usize, usize)),
) -> Option<(usize, usize)> {
    let ((cx, cy), (cw, ch)) = cached;
    let ((nx, ny), (nw, nh)) = needed;
    let covers_x = nx >= cx && nx + nw <= cx + cw;
    let covers_y = ny >= cy && ny + nh <= cy + ch;
    // `then`, not `then_some`: the offset subtracts only when the crop is covered, so an uncovered
    // crop never underflows.
    (covers_x && covers_y).then(|| (nx - cx, ny - cy))
}

/// Writes the opaque BGRA bytes of the `size` texels at `origin` in the stored capture `pixels`
/// (straight RGBA, `stored` texels wide) into `out`, one row at a time. `out` is the upload's own
/// memory, so no intermediate copy is made.
fn desktop_crop_into(
    out: &mut [u8],
    pixels: &[u8],
    stored: (usize, usize),
    origin: (usize, usize),
    size: (usize, usize),
) {
    let sw = stored.0;
    let (x0, y0) = origin;
    let (cw, ch) = size;
    for (y, out_row) in out[..cw * ch * 4].chunks_exact_mut(cw * 4).enumerate() {
        let row = ((y0 + y) * sw + x0) * 4;
        for (out, px) in out_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels[row..row + cw * 4].as_chunks::<4>().0)
        {
            *out = [px[2], px[1], px[0], 255];
        }
    }
}

impl Decorations {
    /// Replaces the desktop capture. Surface backdrops cropped from the old one are rebuilt; titlebars
    /// re-upload their GPU copy when they see the new generation.
    pub(super) fn set_desktop(
        &mut self,
        name: &str,
        size: (usize, usize),
        origin: Point<i32, Physical>,
        commits: Vec<StampEntry>,
        pixels: Vec<u8>,
    ) {
        let (sw, sh) = stored_size(size);
        debug_assert_eq!(
            pixels.len(),
            sw * sh * 4,
            "capture must be stored at the reduced size"
        );
        self.store_desktop(name, size, origin, commits, pixels, None);
    }

    /// [`Self::set_desktop`] for a capture blurred on the GPU: no pixels are kept.
    pub(super) fn set_desktop_gpu(
        &mut self,
        name: &str,
        size: (usize, usize),
        origin: Point<i32, Physical>,
        commits: Vec<StampEntry>,
        gpu: gpu_blur::GpuTexture,
    ) {
        self.store_desktop(name, size, origin, commits, Vec::new(), Some(gpu));
    }

    fn store_desktop(
        &mut self,
        name: &str,
        size: (usize, usize),
        origin: Point<i32, Physical>,
        commits: Vec<StampEntry>,
        pixels: Vec<u8>,
        gpu: Option<gpu_blur::GpuTexture>,
    ) {
        // Popup tiles cropped from the replaced capture are stale: drop them by its generation.
        if let Some(old) = self.desktops.get(name).map(|d| d.generation) {
            self.surfaces.retain(|key, _| key.0 != old);
        }
        let generation = CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.desktops.insert(
            name.to_owned(),
            DesktopBackdrop {
                width: size.0,
                height: size.1,
                origin,
                commits,
                pending_damage: PendingDamage::default(),
                generation,
                pixels,
                gpu,
            },
        );
    }

    /// Blurred desktop of output `name` under a `w` x `h` titlebar at `origin`, clamped to the output
    /// edges. `origin` and `w`/`h` are logical; each logical pixel samples the physical capture at `scale`.
    pub(super) fn crop(
        &self,
        name: &str,
        origin: (i32, i32),
        w: usize,
        h: usize,
        scale: f64,
    ) -> Option<Vec<u8>> {
        let desktop = self.desktops.get(name)?;
        Some(crop_capture(
            &desktop.pixels,
            (desktop.width, desktop.height),
            origin,
            w,
            h,
            scale,
        ))
    }

    /// Frees output `name`'s capture and everything baked from it, for an idle desktop. Each bar keeps
    /// its own pixels and decoration cache: only its upload of that capture goes away. Clearing `parts`
    /// here re-rasterised every titlebar on every idle frame (the default flat glass never captures at
    /// all), which was pure repeated CPU work.
    pub(super) fn drop_desktop(&mut self, name: &str) {
        // A bar's desktop upload only exists while a capture does, so the common flat-glass
        // frame (no capture) skips the per-window walk entirely.
        if let Some(desktop) = self.desktops.remove(name) {
            self.surfaces.retain(|key, _| key.0 != desktop.generation);
            for part in self.parts.values_mut() {
                part.desktop.remove(name);
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "per-frame element inputs passed positionally by the single caller"
    )]
    pub(super) fn element(
        &mut self,
        renderer: &mut GlowRenderer,
        window: WindowId,
        rect: Rect,
        (active, maximized, rounded): (bool, bool, bool),
        feedback: Feedback,
        title: &str,
        scale: f64,
    ) -> Option<Elem> {
        // GL texture dimensions must match the allocated CPU surface, even for narrow frames.
        if rect.w <= 0 || rect.w > 32_767 {
            self.parts.remove(&window);
            return None;
        }
        let origin = (rect.x, rect.y);
        // A moved bar is the same pixels at a new place; only its content or size rebuilds it.
        // A scale change re-rasterises the bar at the new device density, as a new width does.
        let same = self.parts.get(&window).is_some_and(|part| {
            part.width == rect.w
                && part.scale == scale
                && part.active == active
                && part.maximized == maximized
                && part.rounded == rounded
                && part.title == title
        });
        if same {
            // Only pointer feedback moved: repaint the affected controls in place.
            if let Some(part) = self.parts.get_mut(&window) {
                part.repaint_feedback(feedback);
                part.origin = origin;
            }
        } else if let Some(part) = self.parts.get_mut(&window).filter(|part| {
            super::dock_backdrop::same_size(part.width, rect.w) && part.scale == scale
        }) {
            // Same bar width: repaint the existing texture in place. The buffer and its element id
            // survive the title or state change, and no pixel Vec is allocated.
            paint_bar_into(
                &mut part.buffer,
                rect.w,
                active,
                maximized,
                rounded,
                feedback,
                title,
                scale,
            );
            part.origin = origin;
            part.active = active;
            part.maximized = maximized;
            part.rounded = rounded;
            part.feedback = feedback;
            part.title.clear();
            part.title.push_str(title);
        } else {
            let pixels =
                chrome_pixels_device(rect.w, active, maximized, rounded, feedback, title, scale);
            let (dw, dh) = device_bar_size(rect.w, scale);
            let buffer = MemoryRenderBuffer::from_slice(
                &pixels,
                Fourcc::Argb8888,
                (dw as i32, dh as i32),
                1,
                Transform::Normal,
                None,
            );
            // Update the existing entry in place: one hash lookup instead of remove + insert, and
            // the desktop upload plus the title String's capacity survive a resize/retitle.
            if let Some(part) = self.parts.get_mut(&window) {
                part.origin = origin;
                part.width = rect.w;
                part.scale = scale;
                part.active = active;
                part.maximized = maximized;
                part.rounded = rounded;
                part.feedback = feedback;
                part.title.clear();
                part.title.push_str(title);
                part.buffer = buffer;
            } else {
                self.parts.insert(
                    window,
                    ChromeBuffer {
                        origin,
                        width: rect.w,
                        scale,
                        active,
                        maximized,
                        rounded,
                        feedback,
                        title: title.to_owned(),
                        buffer,
                        desktop: HashMap::new(),
                    },
                );
            }
        }
        // The buffer is device px; its logical size keeps the output scale from applying twice, and
        // the origin is a whole device pixel so the draw is not sub-pixel resampled.
        let location = super::physical_point(rect.x, rect.y, scale).to_f64();
        // The source must be named: smithay otherwise takes it from the logical size, which shows only
        // the top-left 1/scale of the device buffer, magnified, and crops the controls off the bar.
        let (dw, dh) = device_bar_size(rect.w, scale);
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            location,
            &self.parts.get(&window)?.buffer,
            None,
            Some(Rectangle::from_size((dw as f64, dh as f64).into())),
            Some(Size::from((rect.w, TITLEBAR_HEIGHT))),
            Kind::Unspecified,
        )
        .ok()
        .map(Elem::Memory)
    }

    /// The blurred desktop under a titlebar: the reduced capture drawn at the bar's size by the GPU
    /// (the filter does the upscale the CPU used to write per moved frame) with the bar's rounded
    /// top corners. Placed beneath [`Self::element`]. `None` without a capture, with flat glass (the
    /// opaque fill covers it) or without the clip program.
    pub(super) fn titlebar_backdrop(
        &mut self,
        renderer: &mut GlowRenderer,
        name: &str,
        window: WindowId,
        rect: Rect,
        scale: f64,
    ) -> Option<Elem> {
        if glass_flat() {
            return None;
        }
        if rect.w <= 0 {
            return None;
        }
        // No capture means no backdrop to draw: check before compiling/cloning the clip program.
        self.desktops.get(name)?;
        let program = self.clip_program(renderer)?;
        let desktop = self.desktops.get(name)?;
        let generation = desktop.generation;
        let stored = stored_size((desktop.width, desktop.height));
        let region = desktop_crop_region(stored, rect, scale, desktop.origin)?;
        if let Some(gpu) = desktop.gpu.as_ref() {
            // The whole blurred capture is already a texture: the bar only samples its own rect.
            let part = self.parts.get(&window)?;
            let radius =
                titlebar_corner_radius(part.rounded, rect.w, TITLEBAR_HEIGHT).clamp(0, 255) as u8;
            let radius = super::physical_radius(radius, scale);
            let mut src = region.src;
            src.loc.x += region.origin.0 as f64;
            src.loc.y += region.origin.1 as f64;
            let location = Point::<f64, smithay::utils::Physical>::from((
                f64::from(rect.x) * scale,
                f64::from(rect.y) * scale,
            ));
            return Some(Elem::GpuBackdrop(gpu_blur::GpuBackdropElement::new(
                element_id(&mut self.gpu_ids, GpuElementKey::Bar(window)),
                generation,
                gpu,
                program,
                src,
                location.to_i32_round(),
                Size::from((rect.w.max(1), TITLEBAR_HEIGHT)),
                [radius, radius, 0, 0],
            )));
        }
        let part = self.parts.get_mut(&window)?;
        // The upload holds the same pixels while it came from this capture and still holds every
        // texel this crop samples, wherever the bar now sits. Then the bar only takes a new sampling
        // rect (offset into the upload): no crop, no buffer, no upload.
        let reused = part
            .desktop
            .get_mut(name)
            .filter(|upload| upload.generation == generation)
            .and_then(|upload| {
                let (dx, dy) =
                    upload_offset((upload.origin, upload.size), (region.origin, region.size))?;
                upload.src = Rectangle::new(
                    (region.src.loc.x + dx as f64, region.src.loc.y + dy as f64).into(),
                    region.src.size,
                );
                Some(())
            })
            .is_some();
        if !reused {
            // Rebuild with a margin so the next few texels of drag are covered (see
            // `UPLOAD_MARGIN_TEXELS`). The crop is written straight into the render buffer.
            let padded = padded_crop_region(stored, region);
            let size = (padded.size.0 as i32, padded.size.1 as i32);
            // A previous upload of the same texel size keeps its GL texture: the whole crop is
            // rewritten below and damaged as one rect. A size change allocates a new buffer.
            let mut buffer = match part.desktop.remove(name) {
                Some(previous) if super::dock_backdrop::same_size(previous.size, padded.size) => {
                    previous.buffer
                }
                _ => MemoryRenderBuffer::new(Fourcc::Argb8888, size, 1, Transform::Normal, None),
            };
            let mut ctx = buffer.render();
            let _ = ctx.draw(|mem| {
                desktop_crop_into(mem, &desktop.pixels, stored, padded.origin, padded.size);
                Ok::<_, std::convert::Infallible>(vec![Rectangle::from_size(Size::from(size))])
            });
            drop(ctx);
            part.desktop.insert(
                name.to_owned(),
                DesktopUpload {
                    generation,
                    origin: padded.origin,
                    src: padded.src,
                    size: padded.size,
                    buffer,
                },
            );
        }
        let part = self.parts.get(&window)?;
        let upload = part.desktop.get(name)?;
        let radius =
            titlebar_corner_radius(part.rounded, rect.w, TITLEBAR_HEIGHT).clamp(0, 255) as u8;
        let radius = super::physical_radius(radius, scale);
        let inner = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::from((f64::from(rect.x) * scale, f64::from(rect.y) * scale)),
            &upload.buffer,
            None,
            Some(upload.src),
            Some(Size::from((rect.w.max(1), TITLEBAR_HEIGHT))),
            Kind::Unspecified,
        )
        .ok()?;
        Some(Elem::Backing(
            super::backing_element::RoundedMemoryElement::new(
                inner,
                &program,
                [radius, radius, 0, 0],
                upload.size,
            ),
        ))
    }

    /// Blurred desktop under an override-redirect surface at `rect` (logical). Placed beneath the
    /// surface, so only its translucent pixels show it; opaque pixels cover it. `radius` is the
    /// popup's published corner radius in device px, the same unit as the scaled popup. The tile is
    /// built, masked and drawn at the popup's device rect (`client_backdrop_rect`): a logical-size
    /// tile covered only 1/scale of a scaled popup and sampled the capture at the wrong size.
    /// Radius 0 is opaque.
    pub(super) fn surface_backdrop(
        &mut self,
        renderer: &mut GlowRenderer,
        name: &str,
        rect: Rect,
        scale: f64,
        radius: u32,
    ) -> Option<Elem> {
        let device = super::client_backdrop_rect(rect, scale);
        if device.size.w <= 0
            || device.size.h <= 0
            || device.size.w > 32_767
            || device.size.h > 32_767
        {
            return None;
        }
        // The capture is a texel frame of its output, so the popup's device rect is shifted by that
        // capture's origin before it crops. The element itself stays at its layout position.
        let Some((capture_origin, generation)) = self
            .desktops
            .get(name)
            .map(|desktop| (desktop.origin, desktop.generation))
        else {
            super::backdrop::popup_tile_miss(name, "no desktop capture installed");
            return None;
        };
        let texel = (
            device.loc.x - capture_origin.x,
            device.loc.y - capture_origin.y,
        );
        if self.desktops.get(name)?.gpu.is_some() {
            let program = self.clip_program(renderer)?;
            let gpu = self.desktops.get(name)?.gpu.as_ref()?;
            // The capture is physical, so the device rect is sampled 1:1 (scale 1).
            let src = super::backing_element::source_rect(
                texel,
                device.size.w as usize,
                device.size.h as usize,
                1.0,
                DESKTOP_SCALE,
            );
            let radius = u8::try_from(radius).unwrap_or(u8::MAX);
            let key =
                GpuElementKey::Popup(device.loc.x, device.loc.y, device.size.w, device.size.h);
            return Some(Elem::GpuBackdrop(gpu_blur::GpuBackdropElement::new(
                element_id(&mut self.gpu_ids, key),
                generation,
                gpu,
                program,
                src,
                device.loc,
                Size::from((rect.w, rect.h)),
                [radius; 4],
            )));
        }
        let key = (
            generation,
            texel.0,
            texel.1,
            device.size.w,
            device.size.h,
            radius,
        );
        if !self.surfaces.contains_key(&key) {
            // Bounded: a menu moved around leaves stale rects behind, so start over when full.
            if self.surfaces.len() >= 32 {
                self.surfaces.clear();
            }
            // The capture is physical, so the device rect is sampled 1:1 (scale 1).
            let (w, h) = (device.size.w as usize, device.size.h as usize);
            let Some(mut pixels) = self.crop(name, texel, w, h, 1.0) else {
                super::backdrop::popup_tile_miss(name, "tile lies outside the capture");
                return None;
            };
            let bytes = if radius > 0 {
                super::backdrop::round_popup_rgba(&mut pixels, w, h, radius);
                premultiplied_argb_bytes(&pixels)
            } else {
                opaque_argb_bytes(&pixels)
            };
            let buffer = MemoryRenderBuffer::from_slice(
                &bytes,
                Fourcc::Argb8888,
                (device.size.w, device.size.h),
                1,
                Transform::Normal,
                None,
            );
            self.surfaces.insert(key, buffer);
        }
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::from((f64::from(device.loc.x), f64::from(device.loc.y))),
            self.surfaces.get(&key)?,
            None,
            // The whole device buffer: an unset source is taken from the logical size and shows only
            // the top-left 1/scale of it, magnified (the same fault `element` fixes for the titlebar).
            Some(Rectangle::<f64, Logical>::from_size(Size::from((
                f64::from(device.size.w),
                f64::from(device.size.h),
            )))),
            // The buffer is device px; without a logical size the output scale applies twice.
            Some(Size::from((rect.w, rect.h))),
            Kind::Unspecified,
        )
        .ok()
        .map(Elem::Memory)
    }

    pub(super) fn retain(&mut self, live: impl Fn(WindowId) -> bool) {
        self.parts.retain(|window, _| live(*window));
        self.rings.retain(|window, _| live(*window));
        self.shadows.retain(&live);
        self.docks.retain(|site, _| match site {
            BackdropSite::Window(window) => live(*window),
            BackdropSite::Dock(_) => true,
        });
    }

    /// Drops every cached bar and outline ring. Used when the titlebar material or its ink changes,
    /// since both are baked into the cached pixels.
    pub fn invalidate_bars(&mut self) {
        self.parts.clear();
        self.rings.clear();
    }

    /// Records the resolved `windowShadows` setting. Returns whether it changed, so the caller only
    /// requests a full redraw for a real change.
    pub fn set_window_shadows(&mut self, on: bool) -> bool {
        self.shadows.set_enabled(on)
    }

    /// Records the resolved outline settings. Returns whether the value changed, so the caller
    /// only requests a redraw for a real settings change.
    pub fn set_outline(&mut self, rgb: u32, alpha: u8, width: u32) -> bool {
        let paint = OutlinePaint { rgb, alpha, width };
        if self.outline == Some(paint) {
            return false;
        }
        self.outline = Some(paint);
        // Every cached strip carries the colour and alpha, so all of them are stale now.
        self.rings.clear();
        true
    }

    /// Ring strips for `window`, rebuilt only when the frame, the radius or the outline settings
    /// changed. `None` when outlines are off (`outlines=false` or zero opacity).
    pub(super) fn ring_strips(
        &mut self,
        window: WindowId,
        frame: Rect,
        radius: u8,
    ) -> Option<&OutlineRing> {
        let paint = self.outline?;
        // GL texture bound, the same one the titlebar buffer is limited to.
        if paint.alpha == 0
            || paint.width == 0
            || frame.w <= 0
            || frame.h <= 0
            || frame.w > 32_767
            || frame.h > 32_767
        {
            return None;
        }
        let size = (frame.w as u32, frame.h as u32);
        let radius = u32::from(radius);
        let stale = self
            .rings
            .get(&window)
            .is_none_or(|ring| !ring.matches(size, radius, paint));
        if stale {
            let builds = self.rings.get(&window).map_or(0, |ring| ring.builds) + 1;
            let strips = outline::outline_strips(
                size.0,
                size.1,
                radius,
                paint.width,
                paint.rgb,
                paint.alpha,
            )
            .into_iter()
            .map(|(x, y, w, h, rgba)| OutlineStrip {
                offset: (x as i32, y as i32),
                size: (w as i32, h as i32),
                buffer: MemoryRenderBuffer::from_slice(
                    &premultiplied_argb_bytes(&rgba),
                    Fourcc::Argb8888,
                    (w as i32, h as i32),
                    1,
                    Transform::Normal,
                    None,
                ),
            })
            .collect();
            self.rings.insert(
                window,
                OutlineRing {
                    width: size.0,
                    height: size.1,
                    radius,
                    paint,
                    builds,
                    strips,
                },
            );
        }
        self.rings.get(&window)
    }

    /// The 1px window outline as overlay elements positioned at `frame`: the shared rasteriser's
    /// perimeter strips, rounded to the same physical radius as the client clip. Appends straight
    /// into `out` so a per-window `Vec` is not allocated and moved on every painted frame.
    pub(super) fn outline_elements_into(
        &mut self,
        renderer: &mut GlowRenderer,
        window: WindowId,
        frame: Rect,
        radius: u8,
        scale: f64,
        out: &mut Vec<Elem>,
    ) {
        let Some(ring) = self.ring_strips(window, frame, radius) else {
            return;
        };
        out.extend(ring.strips.iter().filter_map(|strip| {
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                {
                    // Same physical rounding as surfaces (`physical_point`), so a strip
                    // never lands 1px off its window at fractional scales.
                    let at = super::physical_point(
                        frame.x.saturating_add(strip.offset.0),
                        frame.y.saturating_add(strip.offset.1),
                        scale,
                    );
                    Point::from((f64::from(at.x), f64::from(at.y)))
                },
                &strip.buffer,
                None,
                None,
                Some(Size::from(strip.size)),
                Kind::Unspecified,
            )
            .ok()
            .map(Elem::Memory)
        }));
    }

    /// Appends the window's shadow cast to `out`, which the caller pushes after the window's own
    /// elements. Nothing is appended when `windowShadows` is off or the window casts none.
    pub(super) fn shadow_elements_into(
        &mut self,
        renderer: &mut GlowRenderer,
        managed: &Managed,
        scale: f64,
        out: &mut Vec<Elem>,
    ) {
        if !self.shadows.is_enabled() || !shadow::casts(managed) {
            return;
        }
        self.shadows.elements_into(
            renderer,
            managed.id,
            managed.frame(),
            outline_radius(managed),
            scale,
            out,
        );
    }

    /// The rounded-client clip program, compiled on first use in each GL context.
    ///
    /// Fails open: a shader that does not compile logs once per context and every window keeps its
    /// square silhouette, which is exactly the pre-clip behaviour, instead of failing the frame.
    pub(super) fn clip_program(&mut self, renderer: &mut GlowRenderer) -> Option<GlesTexProgram> {
        let context = Renderer::context_id(&*renderer).erased();
        if !matches!(&self.clip, Some((key, _)) if *key == context) {
            let program = crate::clip::compile(renderer)
                .map_err(|error| {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: rounded client clip disabled: {error}"
                    );
                })
                .ok();
            self.clip = Some((context, program));
        }
        self.clip.as_ref().and_then(|(_, program)| program.clone())
    }
}

/// Straight alpha composition into little-endian, premultiplied BGRA (DRM Argb8888).
pub(super) fn blend(px: &mut [u8], rgb: u32, alpha: u8) {
    if alpha == 255 {
        // Opaque paint replaces the pixel; the blend below computes exactly these bytes.
        px[0] = rgb as u8;
        px[1] = (rgb >> 8) as u8;
        px[2] = (rgb >> 16) as u8;
        px[3] = 255;
        return;
    }
    let a = u32::from(alpha);
    let inv = 255 - a;
    let r = (rgb >> 16) & 255;
    let g = (rgb >> 8) & 255;
    let b = rgb & 255;
    for (index, color) in [b, g, r].into_iter().enumerate() {
        px[index] = ((color * a + u32::from(px[index]) * inv + 127) / 255) as u8;
    }
    px[3] = (a + (u32::from(px[3]) * inv + 127) / 255) as u8;
}

/// Pixel size of the titlebar title: the built-in size, then the Fonts page offset (logical pixels),
/// then `textScalePercent`, then the device scale. The device scale stays separate from the text scale.
pub(crate) fn title_font_px(style: crate::font::TitleStyle, scale: f32) -> f32 {
    let built_in = (TITLEBAR_HEIGHT as f32 * 0.42).max(8.0);
    (built_in + f32::from(style.size_offset)) * style.text_scale() * scale
}

/// Baseline of the title in a bar `bar_h` device pixels tall: the x-height is centred in the bar.
pub(crate) fn title_baseline(bar_h: i32, px: f32) -> i32 {
    bar_h / 2 + (px * 0.36).round() as i32
}

/// Coverage of glyph pixel `index` when the title is bold: the stroke is widened one pixel to the right by
/// taking the left neighbour's coverage. The loaded face is a single file with no bold variant.
pub(crate) fn emboldened(coverage: &[u8], index: usize, width: usize) -> u8 {
    let own = coverage[index];
    if index.is_multiple_of(width) {
        own
    } else {
        own.max(coverage[index - 1])
    }
}

pub(crate) fn put(pixels: &mut [u8], width: usize, height: usize, x: i32, y: i32, rgb: u32, a: u8) {
    if x < 0 || y < 0 || x as usize >= width || y as usize >= height {
        return;
    }
    let at = (y as usize * width + x as usize) * 4;
    blend(&mut pixels[at..at + 4], rgb, a);
}

/// Minimal 5x7 fallback glyphs used only for native titlebars. The X11 backend continues to
/// use IBM Plex/Xft; the compositor does not call X11 or a subprocess during frame painting.
pub(super) fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [14, 17, 16, 16, 16, 17, 14],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 18, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 30, 1, 1, 17, 14],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 12, 12],
        '/' => [1, 2, 2, 4, 8, 8, 16],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        ':' => [0, 12, 12, 0, 12, 12, 0],
        ' ' => [0; 7],
        _ => [0, 0, 4, 10, 4, 0, 0],
    }
}

/// Top-corner radius of a Wayland titlebar. The skin decoration owner supplies the system Rounded
/// radius for a window the placement policy rounds (see `Mode::rounded_frame`), scaled from the
/// logical titlebar to the physical titlebar height. Layout states stay square. Clamped to half
/// the width.
pub(super) fn titlebar_corner_radius(rounded: bool, width: i32, height: i32) -> i32 {
    scaled_corner_radius(rounded, DecorationStyle::Rounded, height).min(width.max(0) / 2)
}

/// Skin radius in physical pixels: the logical radius scaled from the logical titlebar metric to
/// a physical titlebar `physical_height` pixels tall, the same rounding as the X11 frame shape.
/// Zero for a squared decoration style and for windows outside the rounded-eligible set.
pub(super) fn scaled_corner_radius(
    floating: bool,
    style: DecorationStyle,
    physical_height: i32,
) -> i32 {
    let logical = u32::from(flamewm_skin::recipes::decoration::corner_radius(
        floating, style,
    ));
    let logical_h = u32::from(
        flamewm_skin::recipes::window_chrome::WINDOW_CHROME
            .metrics
            .titlebar,
    );
    let scaled = (logical * physical_height.max(0) as u32 + logical_h / 2) / logical_h.max(1);
    i32::try_from(scaled).unwrap_or(i32::MAX)
}

/// Per-corner radius of a managed window's client silhouette, in physical pixels, ordered
/// top left, top right, bottom right, bottom left — the clip shader's `corner_radius` order.
///
/// This is the X11 client shape expressed as a radius instead of an `XShape` mask: the titlebar
/// band above the client is straight, so a decorated window only rounds its bottom corners, while
/// a window without the band rounds all four. Maximized and fullscreen clients stay square
/// (`maximized_and_fullscreen_radius_zero`).
pub(super) fn client_corner_radii(managed: &Managed, titlebars: bool) -> [u8; 4] {
    // A client-side window draws its own rounded frame, so it takes no compositor rounding.
    if managed.client_side {
        return [0; 4];
    }
    client_corner_radii_for(
        managed.mode,
        titlebars,
        managed.rect.w,
        managed.rect.h,
        DecorationStyle::Rounded,
    )
}

/// [`client_corner_radii`] with the window dimensions and skin style passed in, so the policy is
/// testable without a `Managed` and so a squared decoration style is provably square.
pub(super) fn client_corner_radii_for(
    mode: Mode,
    titlebars: bool,
    width: i32,
    height: i32,
    style: DecorationStyle,
) -> [u8; 4] {
    // Only a floating window is rounded; every layout state is square, exactly as on X11.
    let floating = mode.rounded_frame();
    let band = titlebars && !matches!(mode, Mode::Fullscreen);
    let radius = scaled_corner_radius(floating, style, TITLEBAR_HEIGHT).max(0);
    // Each arc needs its own diameter of room: half the short side keeps four corners distinct,
    // while a banded client has only the bottom pair to fit.
    let room = if band {
        width.min(height)
    } else {
        width.min(height) / 2
    };
    let radius = u8::try_from(radius.min(room).min(i32::from(u8::MAX))).unwrap_or(u8::MAX);
    if band {
        [0, 0, radius, radius]
    } else {
        [radius; 4]
    }
}

/// Physical radius of the window outline ring: the same skin radius the client clip arcs use at
/// this compositor's physical titlebar height, so the ring arc and the clipped client corner are
/// concentric. Square for every layout state and for a squared decoration style; a radius of 0
/// makes the ring raster a plain rectangular border on all four edges.
pub(super) fn outline_radius(managed: &Managed) -> u8 {
    let radius = scaled_corner_radius(
        managed.mode.rounded_frame(),
        DecorationStyle::Rounded,
        TITLEBAR_HEIGHT,
    )
    .max(0);
    u8::try_from(radius.min(i32::from(u8::MAX))).unwrap_or(u8::MAX)
}

/// Whether a window draws the outline ring. A fullscreen window (an explicit request, or an
/// Alt+Enter toggle, which both produce `Mode::Fullscreen` on X11 and Wayland) and an inferred
/// borderless cover fill the output edge to edge, so a ring would only trace the output edge.
/// Every other placement keeps its ring, including a borderless detached window that is not a
/// cover.
#[must_use]
pub(super) fn outline_allowed(mode: Mode, borderless_cover: bool) -> bool {
    !matches!(mode, Mode::Fullscreen) && !borderless_cover
}

#[cfg(test)]
pub(super) fn chrome_pixels(
    width: i32,
    active: bool,
    mode: Mode,
    hover: Option<Button>,
    title: &str,
) -> Vec<u8> {
    chrome_pixels_over(
        width,
        active,
        mode == Mode::Maximized,
        mode.rounded_frame(),
        Feedback {
            hover,
            pressed: None,
        },
        title,
        None,
    )
}

/// Titlebar pixels. With `backdrop` (straight RGBA, one opaque pixel per titlebar pixel, the
/// blurred desktop beneath) the translucent fill composes over it, so the bar is opaque inside
/// its rounded shape and matches the X11 baked titlebar. `maximized` picks the control glyph,
/// `rounded` the corner arc: both come from the window's placement mode, never from each other.
/// Test-only: the live path draws through [`chrome_pixels_into`].
#[cfg(test)]
pub(super) fn chrome_pixels_over(
    width: i32,
    active: bool,
    maximized: bool,
    rounded: bool,
    feedback: Feedback,
    title: &str,
    backdrop: Option<&[u8]>,
) -> Vec<u8> {
    let w = width.max(1).min(32767) as usize;
    let h = TITLEBAR_HEIGHT as usize;
    let mut out = vec![0u8; w * h * 4];
    chrome_pixels_into(
        &mut out, width, active, maximized, rounded, feedback, title, backdrop, 1.0,
    );
    out
}

/// Titlebar pixels at the output's device scale: a `device_px(width)` x `device_px(TITLEBAR_HEIGHT)`
/// ARGB buffer, so the compositor draws it 1:1 instead of resampling a logical-size raster.
pub(super) fn chrome_pixels_device(
    width: i32,
    active: bool,
    maximized: bool,
    rounded: bool,
    feedback: Feedback,
    title: &str,
    scale: f64,
) -> Vec<u8> {
    let (w, h) = device_bar_size(width, scale);
    let mut out = vec![0u8; w * h * 4];
    chrome_pixels_into(
        &mut out, width, active, maximized, rounded, feedback, title, None, scale,
    );
    out
}

/// Device size of a `width` x [`TITLEBAR_HEIGHT`] bar at `scale`, as buffer dimensions.
pub(super) fn device_bar_size(width: i32, scale: f64) -> (usize, usize) {
    let w = width.max(1).min(32767);
    (
        device_px(w, scale) as usize,
        device_px(TITLEBAR_HEIGHT, scale) as usize,
    )
}

/// A logical extent in device pixels at `scale`, never below one pixel.
pub(super) fn device_px(logical: i32, scale: f64) -> i32 {
    ((f64::from(logical) * scale).round() as i32).max(1)
}

/// Titlebar pixels written into `out`, a `width` x [`TITLEBAR_HEIGHT`] ARGB buffer. `out` is zeroed
/// first, so a reused buffer yields the same bytes as `chrome_pixels_over` (test-only).
#[allow(clippy::too_many_arguments)]
pub(super) fn chrome_pixels_into(
    out: &mut [u8],
    width: i32,
    active: bool,
    maximized: bool,
    rounded: bool,
    feedback: Feedback,
    title: &str,
    backdrop: Option<&[u8]>,
    scale: f64,
) {
    // Layout runs in logical units; the painter gets device units. Every logical extent (control
    // cells, glyph edge, title padding and font size) is scaled once here, so a 1.25 bar is painted
    // at 1.25 density and the compositor draws the buffer 1:1.
    let (w, h) = device_bar_size(width, scale);
    let (w_i, h_i) = (w as i32, h as i32);
    out.fill(0);
    paint_background(out, w, h, rounded, backdrop, 0, w_i);
    let glyph_edge = device_px(chrome_buttons::glyph_edge() as i32, scale) as u32;
    for slot in device_slots(control_slots(width, maximized), scale) {
        chrome_buttons::paint_control(
            out,
            w,
            h,
            (slot.x0, slot.x1),
            glyph_edge,
            slot.role,
            slot.button,
            feedback,
            crate::render::titlebar_button_shape(),
        );
    }
    // Stable, centered title, ellipsized before reaching the controls. Rasterised only when
    // text/size changes. The source atlas is deliberately tiny for safe nested startup.
    let slot = device_px(chrome::controls_width(), scale);
    let pad = device_px(chrome::TITLE_PAD, scale);
    let right_occupied = w_i.saturating_sub(slot);
    let available = chrome::title_available_width(0, right_occupied, pad);
    let alpha: u8 = if active { 230 } else { 166 };
    let ink_rgb = titlebar_ink().text.0;
    let style = crate::font::title_style();
    let px = title_font_px(style, scale as f32);
    // The shadow is one dark copy a device pixel down and right, at half the title's alpha, painted first.
    let shadow = style.shadow.then_some((1_i32, 0x0000_0000_u32, alpha / 2));
    let drawn = crate::font::with_glyphs(px, |glyph_of| {
        // Path titles lose leading parts (`…/last/parts`), measured with this bar's glyph advances.
        let visible = chrome::elide_title_path(title, available, |c| glyph_of(c).advance);
        let text_width: i32 = visible.chars().map(|c| glyph_of(c).advance).sum();
        let start_x = chrome::center_title_x(w_i, text_width, 0, right_occupied, pad);
        let baseline = title_baseline(h_i, px);
        let title_pass = (0_i32, ink_rgb, alpha);
        for (offset, rgb, pass_alpha) in shadow.into_iter().chain(std::iter::once(title_pass)) {
            let mut pen = start_x + offset;
            for c in visible.chars() {
                let glyph = glyph_of(c);
                for (index, stored) in glyph.coverage.iter().enumerate() {
                    let coverage = if style.bold {
                        emboldened(&glyph.coverage, index, glyph.width)
                    } else {
                        *stored
                    };
                    if coverage == 0 || glyph.width == 0 {
                        continue;
                    }
                    let gx = pen + glyph.left + (index % glyph.width) as i32;
                    let gy = baseline + offset - glyph.top + (index / glyph.width) as i32;
                    // Never paint into the controls strip, whatever the glyph overhang.
                    if gx < right_occupied {
                        let a = (u32::from(coverage) * u32::from(pass_alpha) / 255) as u8;
                        put(out, w, h, gx, gy, rgb, a);
                    }
                }
                pen += glyph.advance;
            }
        }
    });
    if drawn.is_none() {
        // Bitmap fallback: one device pixel per glyph bit, advances scaled with the bar.
        let adv = device_px(6, scale);
        // The bitmap table has no U+2026 (an unknown character draws as a box), so the marker is ASCII here.
        let visible_title = chrome::elide_title_path_with(title, available, "...", |_| adv);
        let chars: Vec<char> = visible_title.chars().collect();
        let text_width = chars.len() as i32 * adv;
        let start_x = chrome::center_title_x(w_i, text_width, 0, right_occupied, pad);
        let baseline = device_px((TITLEBAR_HEIGHT - 7) / 2, scale);
        for (i, c) in chars.into_iter().enumerate() {
            for (y, row) in glyph(c).into_iter().enumerate() {
                for x in 0..5 {
                    if row & (1 << (4 - x)) != 0 {
                        put(
                            out,
                            w,
                            h,
                            start_x + i as i32 * adv + x,
                            baseline + y as i32,
                            ink_rgb,
                            alpha,
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod in_place_paint_tests {
    use super::*;

    #[test]
    fn into_a_reused_buffer_matches_a_fresh_bar_byte_for_byte() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let width = 320;
        let fresh = chrome_pixels_over(width, true, false, false, Feedback::default(), "A", None);
        // A buffer holding a previous title's pixels must be fully overwritten.
        let previous =
            chrome_pixels_over(width, false, true, true, Feedback::default(), "Old", None);
        let mut reused = previous;
        chrome_pixels_into(
            &mut reused,
            width,
            true,
            false,
            false,
            Feedback::default(),
            "A",
            None,
            1.0,
        );
        assert_eq!(reused, fresh);
    }
}

#[cfg(test)]
mod hover_repaint_tests {
    use super::*;

    const W: i32 = 400;
    const H: usize = TITLEBAR_HEIGHT as usize;

    fn bar(feedback: Feedback) -> Vec<u8> {
        chrome_pixels_over(W, true, false, false, feedback, "Terminal", None)
    }

    #[test]
    fn hover_repaint_touches_only_the_button_rect() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let rest = bar(Feedback::default());
        let slot = control_slots(W, false)
            .into_iter()
            .find(|slot| slot.button == Button::Minimize)
            .expect("minimize slot");
        let hover = Feedback {
            hover: Some(Button::Minimize),
            pressed: None,
        };

        let mut partial = rest.clone();
        repaint_slot(
            &mut partial,
            W as usize,
            H,
            false,
            None,
            &slot,
            (slot.x0, slot.x1),
            hover,
            chrome_buttons::glyph_edge(),
        );

        // Same result as a full rebuild with the hover state...
        assert_eq!(partial, bar(hover));
        // ...and every pixel outside the button's columns is byte-identical to the rest bar.
        for y in 0..H {
            for x in 0..W as usize {
                if (slot.x0..slot.x1).contains(&(x as i32)) {
                    continue;
                }
                let at = (y * W as usize + x) * 4;
                assert_eq!(
                    partial[at..at + 4],
                    rest[at..at + 4],
                    "pixel ({x},{y}) changed"
                );
            }
        }
    }

    #[test]
    fn moving_hover_between_buttons_repaints_both_back_to_match_full_rebuild() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let mut pixels = bar(Feedback::default());
        let slots = control_slots(W, false);
        let min = Feedback {
            hover: Some(Button::Minimize),
            pressed: None,
        };
        let close = Feedback {
            hover: Some(Button::Close),
            pressed: Some(Button::Close),
        };
        let first = repaint_feedback_into(
            &mut pixels,
            (W as usize, H),
            false,
            Feedback::default(),
            min,
            &slots,
            chrome_buttons::glyph_edge(),
        )
        .expect("entering minimize damages its control");
        let second = repaint_feedback_into(
            &mut pixels,
            (W as usize, H),
            false,
            min,
            close,
            &slots,
            chrome_buttons::glyph_edge(),
        )
        .expect("moving to close damages both controls");
        // The incremental path lands on exactly the full rebuild's pixels.
        assert_eq!(pixels, bar(close));
        let slot = |button| {
            slots
                .iter()
                .find(|slot| slot.button == button)
                .expect("control slot")
        };
        let (min_slot, close_slot) = (slot(Button::Minimize), slot(Button::Close));
        assert_eq!(
            (first.loc.x, first.size.w),
            (min_slot.x0, min_slot.x1 - min_slot.x0)
        );
        // One span from the left edge of the first changed control to the right edge of the last.
        assert_eq!(
            (second.loc.x, second.size.w),
            (min_slot.x0, close_slot.x1 - min_slot.x0)
        );
    }

    #[test]
    fn unchanged_feedback_repaints_nothing() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let rest = Feedback::default();
        let mut pixels = bar(rest);
        let before = pixels.clone();
        assert!(
            repaint_feedback_into(
                &mut pixels,
                (W as usize, H),
                false,
                rest,
                rest,
                &control_slots(W, false),
                chrome_buttons::glyph_edge(),
            )
            .is_none()
        );
        assert_eq!(pixels, before);
    }

    #[test]
    fn repaint_feedback_on_cached_bar_skips_unchanged_bar() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let rest = Feedback::default();
        let mut buffer = ChromeBuffer {
            origin: (0, 0),
            width: W,
            scale: 1.0,
            active: true,
            maximized: false,
            rounded: false,
            feedback: rest,
            title: "Terminal".to_owned(),
            buffer: MemoryRenderBuffer::from_slice(
                &bar(rest),
                Fourcc::Argb8888,
                (W, TITLEBAR_HEIGHT),
                1,
                Transform::Normal,
                None,
            ),
            desktop: HashMap::new(),
        };
        // Same feedback: no repaint, no damage, feedback stays put.
        assert!(!buffer.repaint_feedback(rest));
        assert_eq!(buffer.feedback, rest);
        let hover = Feedback {
            hover: Some(Button::Close),
            pressed: None,
        };
        assert!(buffer.repaint_feedback(hover));
        assert_eq!(buffer.feedback, hover);
        // A repeated hover state is not painted again.
        assert!(!buffer.repaint_feedback(hover));
    }

    #[test]
    fn unchanged_feedback_damages_nothing() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let slots = control_slots(W, false);
        let rest = Feedback::default();
        assert_eq!(feedback_damage(rest, rest, &slots, W), None);
        let hover = Feedback {
            hover: Some(Button::Close),
            pressed: None,
        };
        assert_eq!(feedback_damage(hover, hover, &slots, W), None);
    }

    #[test]
    fn moving_hover_between_buttons_damages_one_span_covering_both() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let slots = control_slots(W, false);
        let span = |button| {
            let slot = slots
                .iter()
                .find(|slot| slot.button == button)
                .expect("control slot");
            (slot.x0, slot.x1)
        };
        let (min_x0, _) = span(Button::Minimize);
        let (_, close_x1) = span(Button::Close);
        let from = Feedback {
            hover: Some(Button::Minimize),
            pressed: None,
        };
        let to = Feedback {
            hover: Some(Button::Close),
            pressed: None,
        };
        // One span from the left edge of the first affected control to the right edge of the
        // last, never the whole bar.
        assert_eq!(
            feedback_damage(from, to, &slots, W),
            Some((min_x0, close_x1))
        );
        assert!(min_x0 > 0);
        // A press on the hovered control repaints just that control.
        let (max_x0, max_x1) = span(Button::Maximize);
        let hovered = Feedback {
            hover: Some(Button::Maximize),
            pressed: None,
        };
        let pressed = Feedback {
            pressed: Some(Button::Maximize),
            ..hovered
        };
        assert_eq!(
            feedback_damage(hovered, pressed, &slots, W),
            Some((max_x0, max_x1))
        );
    }

    #[test]
    fn feedback_damage_is_clipped_to_the_bar() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let rest = Feedback::default();
        let narrow = 10;
        let slots = control_slots(narrow, false);
        for button in [Button::Close, Button::Minimize, Button::Maximize] {
            let hover = Feedback {
                hover: Some(button),
                pressed: None,
            };
            if let Some((x0, x1)) = feedback_damage(rest, hover, &slots, narrow) {
                assert!(0 <= x0 && x0 < x1 && x1 <= narrow, "{button:?}: {x0}..{x1}");
            }
        }
        // The close control ends at the bar's right edge; a control fully left of it owns nothing.
        let close = Feedback {
            hover: Some(Button::Close),
            pressed: None,
        };
        assert_eq!(
            feedback_damage(rest, close, &slots, narrow),
            Some((0, narrow))
        );
        let minimize = Feedback {
            hover: Some(Button::Minimize),
            pressed: None,
        };
        assert_eq!(feedback_damage(rest, minimize, &slots, narrow), None);
    }

    #[test]
    fn feedback_damage_spans_the_device_bar_height_at_scale_two() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let scale = 2.0;
        let rest = Feedback::default();
        let hover = Feedback {
            hover: Some(Button::Close),
            pressed: None,
        };
        let (w, h) = device_bar_size(W, scale);
        let slots = device_slots(control_slots(W, false), scale);
        let edge = device_px(chrome_buttons::glyph_edge() as i32, scale) as u32;
        let mut pixels = chrome_pixels_device(W, true, false, false, rest, "", scale);
        let damage = repaint_feedback_into(&mut pixels, (w, h), false, rest, hover, &slots, edge)
            .expect("the close control repaints");
        // The whole device height: the GPU upload must cover every row the control draws in.
        assert_eq!(damage.loc.y, 0);
        assert_eq!(damage.size.h, h as i32);
        assert_eq!(h, 2 * TITLEBAR_HEIGHT as usize);
    }

    #[test]
    fn repaint_feedback_on_narrow_bar_stays_inside_buffer() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        // Narrower than the three controls: their spans start left of 0 or end past the bar.
        let narrow = 10;
        let rest = Feedback::default();
        let mut buffer = ChromeBuffer {
            origin: (0, 0),
            width: narrow,
            scale: 1.0,
            active: true,
            maximized: false,
            rounded: false,
            feedback: rest,
            title: String::new(),
            buffer: MemoryRenderBuffer::from_slice(
                &chrome_pixels_over(narrow, true, false, false, rest, "", None),
                Fourcc::Argb8888,
                (narrow, TITLEBAR_HEIGHT),
                1,
                Transform::Normal,
                None,
            ),
            desktop: HashMap::new(),
        };
        for button in [Button::Close, Button::Minimize, Button::Maximize] {
            let feedback = Feedback {
                hover: Some(button),
                pressed: Some(button),
            };
            buffer.repaint_feedback(feedback);
            buffer.repaint_feedback(rest);
        }
        assert_eq!(buffer.feedback, rest);
    }

    #[test]
    fn repaint_feedback_with_no_visible_change_skips_the_buffer() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        // Minimize lies outside a bar this narrow, so its hover changes no pixel.
        let narrow = 10;
        let rest = Feedback::default();
        let minimize = Feedback {
            hover: Some(Button::Minimize),
            pressed: None,
        };
        let mut buffer = ChromeBuffer {
            origin: (0, 0),
            width: narrow,
            scale: 1.0,
            active: true,
            maximized: false,
            rounded: false,
            feedback: rest,
            title: String::new(),
            buffer: MemoryRenderBuffer::from_slice(
                &chrome_pixels_over(narrow, true, false, false, rest, "", None),
                Fourcc::Argb8888,
                (narrow, TITLEBAR_HEIGHT),
                1,
                Transform::Normal,
                None,
            ),
            desktop: HashMap::new(),
        };
        // The early return in `repaint_feedback` never opens the buffer, so its commit is
        // untouched. Vendored smithay exposes no commit accessor on `MemoryRenderBuffer`
        // (`current_commit` lives on the render element), so the test asserts the return value.
        assert!(!buffer.repaint_feedback(minimize));
        assert_eq!(buffer.feedback, minimize);
    }

    #[test]
    fn owned_span_never_leaves_the_bar_texture() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        // Every control on every narrow bar: the damaged columns must stay inside the texture.
        for w in 1..=64 {
            for slot in control_slots(w, false) {
                if let Some((x0, x1)) = owned_span(slot.x0, slot.x1, w) {
                    assert!(0 <= x0 && x0 < x1 && x1 <= w, "w={w} span={x0}..{x1}");
                }
            }
        }
        assert_eq!(owned_span(-22, 10, 10), Some((0, 10)));
        assert_eq!(owned_span(12, 40, 10), None);
    }
}

#[cfg(test)]
mod translucent_backdrop_tests {
    use super::*;

    /// Black glass at 75% over a known wallpaper pixel (240, 0, 15) must composite in channel order,
    /// giving (60, 0, 4). The bug read the blurred desktop with R and B swapped, so the bar came out
    /// as (4, 0, 60). Restores the default fill afterwards, as the other glass tests do.
    #[test]
    fn translucent_bar_composites_known_wallpaper_in_rgb_order() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let width = 400usize;
        let h = TITLEBAR_HEIGHT as usize;
        let backdrop: Vec<u8> = (0..width * h).flat_map(|_| [240u8, 0, 15, 255]).collect();
        crate::render::set_glass_fill(0x0000_0000, 191, 0, false);
        let pixels = chrome_pixels_over(
            width as i32,
            true,
            false,
            false,
            Feedback {
                hover: None,
                pressed: None,
            },
            "",
            Some(&backdrop),
        );
        crate::render::set_glass_fill(flamewm_ui_core::glass::STANDARD_RGB, 255, 0, true);
        // Left of the empty centred title and clear of the controls on the right.
        let at = ((h / 2) * width + 20) * 4;
        assert_eq!(&pixels[at..at + 4], &[4, 0, 60, 255]);
    }
}

#[cfg(test)]
mod crop_stamp_tests {
    use super::*;

    #[test]
    fn crop_copies_only_its_texels_as_opaque_bgra() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        // Stored 2x2 RGBA texels; the crop is the right column (x = 1), both rows.
        let pixels = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut bytes = [0_u8; 8];
        desktop_crop_into(&mut bytes, &pixels, (2, 2), (1, 0), (1, 2));
        assert_eq!(bytes, [7, 6, 5, 255, 15, 14, 13, 255]);
    }

    #[test]
    fn upload_is_reused_at_an_offset_while_it_covers_the_crop() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        // Upload holds texels x 10..30, y 4..12. A crop inside it reuses it at that offset.
        let cached = ((10, 4), (20, 8));
        assert_eq!(upload_offset(cached, ((12, 5), (5, 3))), Some((2, 1)));
        // Exactly the cached range is still covered.
        assert_eq!(upload_offset(cached, ((10, 4), (20, 8))), Some((0, 0)));
        // One texel past either edge is not.
        assert_eq!(upload_offset(cached, ((9, 4), (5, 3))), None);
        assert_eq!(upload_offset(cached, ((28, 4), (3, 3))), None);
        assert_eq!(upload_offset(cached, ((12, 3), (5, 3))), None);
        assert_eq!(upload_offset(cached, ((12, 10), (5, 3))), None);
    }

    #[test]
    fn padded_region_keeps_sampled_texels_and_shifts_src_to_match() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let needed = CropRegion {
            origin: (20, 6),
            size: (10, 5),
            src: Rectangle::new((1.5, 1.25).into(), (8.0, 3.0).into()),
        };
        let padded = padded_crop_region((100, 100), needed);
        assert_eq!(padded.origin, (12, 0));
        assert_eq!(padded.size, (26, 19));
        // Same absolute sample position: needed origin + src, relative to the padded origin.
        assert_eq!(padded.src.loc.x, 1.5 + 8.0);
        assert_eq!(padded.src.loc.y, 1.25 + 6.0);
        assert_eq!(padded.src.size, needed.src.size);
    }

    #[test]
    fn moving_bar_changes_its_texels_but_not_when_it_stays_put() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let rect = Rect::new(0, 0, 100, TITLEBAR_HEIGHT);
        let stored = (100, 100);
        let here =
            desktop_crop_region(stored, rect, 1.0, (0, 0).into()).expect("bar inside capture");
        let again =
            desktop_crop_region(stored, rect, 1.0, (0, 0).into()).expect("bar inside capture");
        assert_eq!(here.origin, again.origin);
        assert_eq!(here.size, again.size);
        let moved = desktop_crop_region(
            stored,
            Rect::new(40, 0, 100, TITLEBAR_HEIGHT),
            1.0,
            (0, 0).into(),
        )
        .expect("moved bar inside capture");
        assert_ne!(here.origin, moved.origin);
    }

    #[test]
    fn bar_outside_the_capture_has_no_crop() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let far = Rect::new(1_000_000, 0, 100, TITLEBAR_HEIGHT);
        assert!(desktop_crop_region((100, 100), far, 1.0, (0, 0).into()).is_none());
    }

    /// Texel origin of a bar's crop: the layout texel minus the capture origin / `DESKTOP_SCALE`.
    /// Primary right of a 100% head: origin physical (1700,0), bar at logical (1400,100), 125%.
    /// Texel x = (1400*1.25 - 1700)/4 = 12.5 (floor 12, minus the one-texel margin) -> 11.
    #[test]
    fn bar_crop_is_relative_to_a_primary_that_is_not_at_the_origin() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let stored = (480, 270);
        let bar = Rect::new(1400, 100, 300, TITLEBAR_HEIGHT);
        let region = desktop_crop_region(stored, bar, 1.25, (1700, 0).into()).expect("inside");
        assert_eq!(region.origin, (11, 30));
    }

    /// Primary below a 100% head: origin physical (0,960). Bar at logical (100,800), 125%.
    /// Texel y = (800*1.25 - 960)/4 = 10 (about 9.97) -> floor 9, minus the margin -> 8.
    #[test]
    fn bar_crop_is_relative_to_a_primary_below_the_origin() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let stored = (480, 270);
        let bar = Rect::new(100, 800, 300, TITLEBAR_HEIGHT);
        let region = desktop_crop_region(stored, bar, 1.25, (0, 960).into()).expect("inside");
        assert_eq!(region.origin, (30, 8));
    }

    /// A bar at logical y=1000 is texel row ~312, past the 270-row capture when the origin is
    /// ignored. Subtracting the primary's origin (960) brings it back to row ~71: the crop reads
    /// the primary's own pixels instead of falling off the texture.
    #[test]
    fn bar_below_the_primary_origin_is_cropped_only_after_subtracting_it() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let stored = (480, 270);
        let bar = Rect::new(100, 1000, 300, TITLEBAR_HEIGHT);
        assert!(desktop_crop_region(stored, bar, 1.25, (0, 0).into()).is_none());
        let region = desktop_crop_region(stored, bar, 1.25, (0, 960).into()).expect("inside");
        assert!(
            region.origin.1 < 270,
            "row {} must be inside the capture",
            region.origin.1
        );
        assert_eq!(region.origin.1, 71);
    }
}

#[cfg(test)]
mod title_text_tests {
    use super::*;
    use crate::font::TitleStyle;

    fn with_style(size_offset: i8, scale_percent: u16) -> TitleStyle {
        TitleStyle {
            size_offset,
            scale_percent,
            ..TitleStyle::DEFAULT
        }
    }

    #[test]
    fn default_style_keeps_the_built_in_title_size() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let built_in = (TITLEBAR_HEIGHT as f32 * 0.42).max(8.0);
        assert_eq!(title_font_px(TitleStyle::DEFAULT, 1.0), built_in);
        assert_eq!(title_font_px(TitleStyle::DEFAULT, 2.0), built_in * 2.0);
    }

    #[test]
    fn size_offset_adds_logical_pixels_before_the_device_scale() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let base = title_font_px(with_style(0, 100), 1.0);
        assert!((title_font_px(with_style(2, 100), 1.0) - (base + 2.0)).abs() < 1e-4);
        assert!((title_font_px(with_style(2, 100), 1.25) - (base + 2.0) * 1.25).abs() < 1e-4);
    }

    #[test]
    fn text_scale_multiplies_the_title_and_device_scale_applies_once_more() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let base = title_font_px(with_style(0, 100), 1.0);
        assert!((title_font_px(with_style(0, 125), 1.0) - base * 1.25).abs() < 1e-4);
        assert!((title_font_px(with_style(0, 125), 1.25) - base * 1.25 * 1.25).abs() < 1e-4);
    }

    #[test]
    fn baseline_centres_the_x_height_and_follows_the_title_size() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        assert_eq!(title_baseline(40, 10.0), 20 + 4);
        assert_eq!(title_baseline(40, 12.0), 20 + 4);
        let larger = title_font_px(with_style(2, 125), 1.0);
        let default = title_font_px(TitleStyle::DEFAULT, 1.0);
        assert_eq!(
            title_baseline(40, larger),
            20 + (larger * 0.36).round() as i32
        );
        assert!(title_baseline(40, larger) >= title_baseline(40, default));
    }

    #[test]
    fn bold_widens_each_stroke_one_pixel_to_the_right_within_its_row() {
        let _guard = crate::font::lock_for_test(crate::font::TestFont::Absent);
        let row = [0_u8, 255, 0];
        assert_eq!(emboldened(&row, 0, 3), 0);
        assert_eq!(emboldened(&row, 1, 3), 255);
        assert_eq!(emboldened(&row, 2, 3), 255);
        // The first column of the next row must not read the previous row's last pixel.
        let two_rows = [0_u8, 0, 255, 0, 0, 0];
        assert_eq!(emboldened(&two_rows, 3, 3), 0);
    }
}
