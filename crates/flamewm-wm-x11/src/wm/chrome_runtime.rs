//! Chrome runtime: cached scene invalidation and the bridge from a cached
//! [`ChromeScene`] to the external renderer. Manage/property paths own all X
//! round-trips, catalog, and decode work; paint consumes cached rasters only
//! via the `with_icon`/`render` path. No icon I/O during paint.

use std::rc::Rc;
use std::sync::Arc;

use crate::chrome::IconImage;
use crate::frame::chrome::{
    ChromeScene, plan_scene_with_titlebar, render_inner, titlebar_fill_pixels, with_icon,
};
use crate::frame::model::FrameControl;
use crate::frame::titlebar_backdrop;
use flamewm_skin::recipes::decoration::ChromeTokens;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;

/// The renderer path's only synchronous drawable-validity probe: a libX11
/// `XGetGeometry` failure on the retargeted frame, which on a live
/// connection means the frame was destroyed first. The renderer API returns
/// `String`, not `ReplyError`, so this exact text is the one place where the
/// renderer boundary is classified into the typed channel.
const DESTROYED_DRAWABLE_PROBE: &str = "XGetGeometry failed for core-X11 drawable depth";

/// Typed form of a renderer `String` error: the destroyed-drawable probe
/// becomes a `Drawable` `X11Error`; every other source (validation,
/// unavailable backend, the `XFlush` latch) stays a `ConnectionError`.
/// On a dead connection the probe fails identically and is misread as a
/// race, but the trailing renderer `flush` still surfaces the dead
/// connection as a `ConnectionError` there, and synchronous callers
/// propagate either variant unchanged.
fn paint_reply_error(error: String, frame_xid: u64) -> ReplyError {
    if error == DESTROYED_DRAWABLE_PROBE {
        return ReplyError::X11Error(x11rb::x11_utils::X11Error {
            error_kind: ErrorKind::Drawable,
            error_code: 9,
            sequence: 0,
            bad_value: u32::try_from(frame_xid).unwrap_or(u32::MAX),
            minor_opcode: 0,
            major_opcode: 14,
            extension_name: None,
            request_name: Some("GetGeometry"),
        });
    }
    ReplyError::from(std::io::Error::other(error))
}

/// Geometry and paint options shared by `paint_cached_typed` and
/// `paint_cached_deferred_typed`.
struct PaintArgs<'a> {
    frame_xid: u64,
    origin: (i32, i32),
    root: (u32, u32),
    paint_ring: bool,
    client_edges: Option<&'a Rc<crate::frame::chrome::ClientEdges>>,
}

/// Cached identity inputs owned outside paint (manage/property paths). `Arc<str>` makes the
/// per-paint handoff a refcount bump instead of three `String` allocations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChromeIdentity {
    pub title: Arc<str>,
    pub wm_instance: Arc<str>,
    pub wm_class: Arc<str>,
}

/// State inputs that invalidate the cached scene when they change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromeState {
    pub frame_w: u32,
    pub frame_h: u32,
    pub titlebar_height: u16,
    pub active: bool,
    pub hover: Option<FrameControl>,
    pub pressed: Option<FrameControl>,
    pub maximized: bool,
    pub fullscreen: bool,
    pub floating: bool,
    pub tokens: ChromeTokens,
}

/// Decide whether state inputs differ enough to invalidate the scene.
#[must_use]
pub fn state_changed(old: Option<ChromeState>, next: ChromeState) -> bool {
    old != Some(next)
}

/// Hover/pressed-only repaint targets: one cell per control plus how many are valid.
type PartialCells = ([(FrameControl, i32, u16); 3], usize);

/// Restrict a ring upload to pixels overwritten by a control repaint.
fn clip_outline_to_cell(
    strip: &crate::frame::chrome::OutlineBlit,
    cell_x: i32,
    cell_width: u16,
    titlebar_height: u16,
) -> Option<crate::frame::chrome::OutlineBlit> {
    let (x, y, w, h, pixels) = strip;
    let cell_x = u32::try_from(cell_x).ok()?;
    let left = (*x).max(cell_x);
    let right = x
        .checked_add(*w)?
        .min(cell_x.checked_add(u32::from(cell_width))?);
    let bottom = y.checked_add(*h)?.min(u32::from(titlebar_height));
    if left >= right || *y >= bottom {
        return None;
    }
    let mut clipped = Vec::new();
    for row in *y..bottom {
        let start = ((row - *y) as usize * *w as usize + (left - *x) as usize) * 4;
        let end = start + (right - left) as usize * 4;
        clipped.extend_from_slice(pixels.get(start..end)?);
    }
    Some((left, *y, right - left, bottom - *y, clipped))
}

/// Controls whose hover/pressed look differs between two states, as one bit per
/// control in `[Minimize, MaximizeRestore, Close]` order, when that is the *only*
/// difference. `None` (unchanged, or any other input moved) means the next paint
/// must be a full scene paint, never a partial one. A bitmask keeps the per-paint
/// path allocation-free.
fn control_only_affected(old: ChromeState, new: ChromeState) -> Option<u8> {
    if old == new {
        return None;
    }
    let (mut bare_old, mut bare_new) = (old, new);
    bare_old.hover = None;
    bare_old.pressed = None;
    bare_new.hover = None;
    bare_new.pressed = None;
    if bare_old != bare_new {
        return None;
    }
    let mut affected = 0_u8;
    for (bit, control) in [
        FrameControl::Minimize,
        FrameControl::MaximizeRestore,
        FrameControl::Close,
    ]
    .into_iter()
    .enumerate()
    {
        if (old.hover == Some(control) || old.pressed == Some(control))
            != (new.hover == Some(control) || new.pressed == Some(control))
        {
            affected |= 1 << bit;
        }
    }
    (affected != 0).then_some(affected)
}

/// What the last successful paint put on the frame, for the hover-only fast
/// path: a partial repaint is only sound when every other input (identity,
/// fill key, ring inputs) still matches what is already on screen.
#[derive(Clone, Debug)]
struct PaintedChrome {
    identity: Option<ChromeIdentity>,
    state: ChromeState,
    fill: FillKey,
    paint_ring: bool,
    edges: Option<Rc<crate::frame::chrome::ClientEdges>>,
}

/// Every input the titlebar base fill reads. Equal keys give identical bytes, so a hover, focus
/// or title repaint on an unmoved frame reuses the fill instead of re-blurring the wallpaper crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FillKey {
    origin: (i32, i32),
    root: (u32, u32),
    frame_w: u32,
    titlebar_height: u16,
    bg: (u8, u8, u8),
    bg_alpha: u8,
    blur_percent: u8,
    radius: u16,
    stamp: (u32, u64),
}

/// Per-client chrome cache: last identity/state plus the planned scene.
/// Paint clones out of the cache; invalidation only flips `dirty`.
#[derive(Debug, Clone, Default)]
pub struct ChromeRuntime {
    identity: Option<ChromeIdentity>,
    state: Option<ChromeState>,
    icon_present: bool,
    scene: Option<ChromeScene>,
    dirty: bool,
    /// Last titlebar base fill (before control backplates) and the key it was made for.
    fill: Option<(FillKey, Vec<u8>)>,
    painted: Option<PaintedChrome>,
}

impl ChromeRuntime {
    /// Empty cache; first `scene_for` call always (re)builds.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forces the next `scene_for` to rebuild the scene. Used when an input the state comparison
    /// does not carry changed (INTERNAL live outline tuning radius). The cached fill goes too.
    pub fn invalidate(&mut self) {
        self.dirty = true;
        self.fill = None;
        self.painted = None;
    }

    /// Rebuild (when dirty) and return the cached scene for these inputs.
    /// `icon` is the already-cached raster; no lookup or decode happens here.
    pub fn scene_for(
        &mut self,
        identity: &ChromeIdentity,
        state: ChromeState,
        icon: Option<&IconImage>,
    ) -> &ChromeScene {
        let identity_changed = self.identity.as_ref() != Some(identity);
        let state_dirty = state_changed(self.state, state);
        let icon_dirty = self.icon_present != icon.is_some();
        if identity_changed || state_dirty || icon_dirty || self.scene.is_none() {
            self.dirty = true;
        }
        if self.dirty {
            let planned = plan_scene_with_titlebar(
                state.frame_w.max(1),
                state.frame_h.max(1),
                state.titlebar_height,
                &identity.title,
                state.active,
                state.hover,
                state.pressed,
                state.maximized,
                state.fullscreen,
                state.floating,
                &state.tokens,
            );
            self.scene = Some(with_icon(planned, icon.cloned()));
            self.identity = Some(identity.clone());
            self.state = Some(state);
            self.icon_present = self.scene.as_ref().is_some_and(|s| s.icon_present);
            self.dirty = false;
        }
        self.scene.as_ref().expect("scene rebuilt when missing")
    }

    /// Paint bridge: execute the cached scene against the external renderer.
    /// Cached rasters only; no X round-trips, catalog, or decode work. The
    /// destroyed-drawable race reaches the caller typed as an `X11Error`
    /// (`ErrorKind::Drawable`), so refresh sites can filter it with
    /// `ignore_destroyed_window_race` instead of matching probe text.
    pub(crate) fn paint_cached_typed(
        &mut self,
        renderer: &mut flamewm_render_x11::ExternalDecorationRenderer,
        frame_xid: u64,
        origin: (i32, i32),
        root: (u32, u32),
        paint_ring: bool,
        client_edges: Option<&Rc<crate::frame::chrome::ClientEdges>>,
    ) -> Result<(), ReplyError> {
        self.paint_cached_inner(
            renderer,
            PaintArgs {
                frame_xid,
                origin,
                root,
                paint_ring,
                client_edges,
            },
            false,
        )
    }

    /// Like [`Self::paint_cached_typed`] but the partial path skips its
    /// `flush`: the caller flushes the renderer once after the whole batch.
    /// Requests stay ordered on the renderer's connection, so per-client
    /// pixels are unchanged. The full path gates its flush on the same flag.
    pub(crate) fn paint_cached_deferred_typed(
        &mut self,
        renderer: &mut flamewm_render_x11::ExternalDecorationRenderer,
        frame_xid: u64,
        origin: (i32, i32),
        root: (u32, u32),
        paint_ring: bool,
        client_edges: Option<&Rc<crate::frame::chrome::ClientEdges>>,
    ) -> Result<(), ReplyError> {
        self.paint_cached_inner(
            renderer,
            PaintArgs {
                frame_xid,
                origin,
                root,
                paint_ring,
                client_edges,
            },
            true,
        )
    }

    fn paint_cached_inner(
        &mut self,
        renderer: &mut flamewm_render_x11::ExternalDecorationRenderer,
        args: PaintArgs<'_>,
        defer_flush: bool,
    ) -> Result<(), ReplyError> {
        let PaintArgs {
            frame_xid,
            origin,
            root,
            paint_ring,
            client_edges,
        } = args;
        let Some(scene) = self.scene.as_ref() else {
            return Ok(());
        };
        // The stamp is read before the fill is built: a backdrop change in between
        // leaves a fill tagged with an older key, which the next paint rebuilds.
        let key = FillKey {
            origin,
            root,
            frame_w: scene.frame_w,
            titlebar_height: scene.titlebar_height,
            bg: scene.bg,
            bg_alpha: scene.bg_alpha,
            blur_percent: scene.tokens.titlebar_blur_percent,
            radius: scene.radius,
            stamp: titlebar_backdrop::backdrop_stamp(),
        };
        if self.fill.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let pixels =
                titlebar_fill_pixels(scene, u32::from(scene.titlebar_height), origin, root);
            self.fill = Some((key, pixels));
        }
        let Some((_, fill)) = self.fill.as_ref() else {
            return Ok(());
        };
        // Hover/pressed-only change since the last successful paint: repaint
        // just the affected control cells (exact cell rects) instead of
        // recommitting the whole scene. Every other input must still match
        // what is on screen; an Expose repaint arrives with no such delta
        // (or after a full paint reset the marker), so it stays a full paint.
        let partial_cells: Option<PartialCells> = (|| {
            let painted = self.painted.as_ref()?;
            let state = self.state?;
            let affected = control_only_affected(painted.state, state)?;
            if painted.identity != self.identity
                || painted.fill != key
                || painted.paint_ring != paint_ring
                || painted.edges.as_ref() != client_edges
            {
                return None;
            }
            let h = i32::from(scene.titlebar_height);
            if h <= 0 {
                return None;
            }
            let thickness = crate::frame::layout::resize_thickness_for_titlebar(h);
            let layout = crate::frame::layout::layout_frame_children(
                i32::try_from(scene.frame_w).unwrap_or(i32::MAX),
                h + thickness,
                h,
                crate::frame::layout::controls_width_for_titlebar(h),
                thickness,
            );
            // At most three controls: a fixed array keeps the partial-paint path
            // allocation-free.
            let mut cells = [(FrameControl::Minimize, 0_i32, 0_u16); 3];
            let mut count = 0;
            for (index, control) in [
                FrameControl::Minimize,
                FrameControl::MaximizeRestore,
                FrameControl::Close,
            ]
            .into_iter()
            .enumerate()
            {
                if affected & (1 << index) == 0 {
                    continue;
                }
                let rect = layout.controls[index];
                let width = u16::try_from(rect.w).ok()?;
                if rect.w <= 0
                    || rect.x < 0
                    || rect.x + rect.w > i32::try_from(scene.frame_w).ok()?
                    || fill.len() != scene.frame_w as usize * scene.titlebar_height as usize * 4
                {
                    return None;
                }
                cells[count] = (control, rect.x, width);
                count += 1;
            }
            Some((cells, count))
        })();
        if let Some((cells, count)) = partial_cells {
            let result = (|| -> Result<(), ReplyError> {
                use flamewm_render_core::Rect;
                renderer
                    .retarget(frame_xid, scene.frame_w, scene.frame_h)
                    .map_err(|error| paint_reply_error(error, frame_xid))?;
                let plates = crate::chrome::control_backplates_for(
                    scene.frame_w,
                    scene.titlebar_height,
                    scene.radius,
                    scene.hover,
                    scene.pressed,
                    &scene.tokens,
                );
                let glyphs = crate::chrome::control_blits_for_height(
                    scene.frame_w,
                    scene.titlebar_height,
                    scene.maximized,
                    scene.fullscreen,
                    scene.hover,
                    scene.pressed,
                    &scene.tokens,
                );
                for (control, cell_x, cell_w) in &cells[..count] {
                    // Clear the cell to the cached base fill, then the new
                    // backplate: this removes the old hover/pressed plate
                    // (and, for circle buttons, the old glyph disk under it).
                    let stride = scene.frame_w as usize * 4;
                    let mut pixels =
                        vec![0_u8; *cell_w as usize * scene.titlebar_height as usize * 4];
                    for row in 0..scene.titlebar_height as usize {
                        let src = row * stride + *cell_x as usize * 4;
                        let dst = row * *cell_w as usize * 4;
                        pixels[dst..dst + *cell_w as usize * 4]
                            .copy_from_slice(&fill[src..src + *cell_w as usize * 4]);
                    }
                    let shifted: Vec<crate::chrome::ControlBackplate> = plates
                        .iter()
                        .cloned()
                        .map(|mut plate| {
                            plate.x -= *cell_x;
                            plate
                        })
                        .collect();
                    crate::chrome::composite_control_backplates(
                        &mut pixels,
                        u32::from(*cell_w),
                        scene.titlebar_height,
                        &shifted,
                    );
                    renderer
                        .blit_rgba(
                            &pixels,
                            u32::from(*cell_w),
                            u32::from(scene.titlebar_height),
                            Rect {
                                x: *cell_x as f32,
                                y: 0.0,
                                width: f32::from(*cell_w),
                                height: f32::from(scene.titlebar_height),
                            },
                        )
                        .map_err(|error| paint_reply_error(error, frame_xid))?;
                    if let Some(glyph) = glyphs.iter().find(|gl| gl.control == *control) {
                        renderer
                            .blit_rgba(
                                &glyph.raster.pixels,
                                glyph.raster.width,
                                glyph.raster.height,
                                Rect {
                                    x: glyph.dest_x,
                                    y: glyph.dest_y,
                                    width: glyph.dest_w,
                                    height: glyph.dest_h,
                                },
                            )
                            .map_err(|error| paint_reply_error(error, frame_xid))?;
                    }
                }
                // The ring strips over an affected cell were overwritten by
                // the cell clear; repaint exactly the intersecting strips.
                if paint_ring {
                    for strip in crate::frame::chrome::outline_blits(
                        scene,
                        origin,
                        root,
                        client_edges.map(|edges| &**edges),
                    ) {
                        for (_, cell_x, cell_w) in &cells[..count] {
                            let Some((x, y, w, h, pixels)) = clip_outline_to_cell(
                                &strip,
                                *cell_x,
                                *cell_w,
                                scene.titlebar_height,
                            ) else {
                                continue;
                            };
                            renderer
                                .blit_rgba(
                                    &pixels,
                                    w,
                                    h,
                                    Rect {
                                        x: x as f32,
                                        y: y as f32,
                                        width: w as f32,
                                        height: h as f32,
                                    },
                                )
                                .map_err(|error| paint_reply_error(error, frame_xid))?;
                        }
                    }
                }
                if !defer_flush {
                    renderer
                        .flush()
                        .map_err(|error| paint_reply_error(error.into_message(), frame_xid))?;
                }
                Ok(())
            })();
            if result.is_ok()
                && let Some(state) = self.state
            {
                self.painted = Some(PaintedChrome {
                    identity: self.identity.clone(),
                    state,
                    fill: key,
                    paint_ring,
                    edges: client_edges.cloned(),
                });
            }
            return result;
        }
        let result = render_inner(
            renderer,
            frame_xid,
            scene,
            origin,
            root,
            paint_ring,
            client_edges.map(|edges| &**edges),
            fill,
            !defer_flush,
        )
        .map_err(|error| paint_reply_error(error, frame_xid));
        if result.is_ok()
            && let Some(state) = self.state
        {
            self.painted = Some(PaintedChrome {
                identity: self.identity.clone(),
                state,
                fill: key,
                paint_ring,
                edges: client_edges.cloned(),
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_ring_upload_is_limited_to_the_repainted_cell() {
        let strip = (10, 1, 4, 2, (0_u8..32).collect::<Vec<_>>());
        let clipped = clip_outline_to_cell(&strip, 12, 1, 2).unwrap();
        assert_eq!((clipped.0, clipped.1, clipped.2, clipped.3), (12, 1, 1, 1));
        assert_eq!(clipped.4, vec![8, 9, 10, 11]);
        let clipped = clip_outline_to_cell(&strip, 11, 2, 3).unwrap();
        assert_eq!(
            clipped.4,
            vec![4, 5, 6, 7, 8, 9, 10, 11, 20, 21, 22, 23, 24, 25, 26, 27]
        );
        assert!(clip_outline_to_cell(&strip, 14, 2, 3).is_none());
        assert!(clip_outline_to_cell(&strip, 10, 4, 1).is_none());
    }

    fn identity() -> ChromeIdentity {
        ChromeIdentity {
            title: Arc::from("xterm"),
            wm_instance: Arc::from("xterm"),
            wm_class: Arc::from("XTerm"),
        }
    }

    fn state() -> ChromeState {
        ChromeState {
            frame_w: 320,
            frame_h: 240,
            titlebar_height: 31,
            active: true,
            hover: None,
            pressed: None,
            maximized: false,
            fullscreen: false,
            floating: true,
            tokens: ChromeTokens::default(),
        }
    }

    fn catalog_icon() -> IconImage {
        IconImage {
            width: 2,
            height: 2,
            argb: vec![0xff11_2233, 0xff44_5566, 0x8077_8899, 0x0000_0000],
        }
    }

    #[test]
    fn titlebar_metrics_change_invalidates_existing_frame_scene() {
        let mut runtime = ChromeRuntime::new();
        let first = runtime.scene_for(&identity(), state(), None).clone();
        let mut scaled = state();
        scaled.titlebar_height = 62;
        let next = runtime.scene_for(&identity(), scaled, None);
        assert_ne!(first, *next);
        assert_eq!(next.titlebar_height, 62);
        assert_eq!(next.radius, 24);
        assert!(next.title_size_px > first.title_size_px);
    }

    #[test]
    fn catalog_icon_is_used_for_titlebar_slot_and_retained_across_rebuild() {
        let mut runtime = ChromeRuntime::new();
        let scene = runtime.scene_for(&identity(), state(), Some(&catalog_icon()));
        assert!(scene.icon_present, "catalog raster must reach the scene");
        assert_eq!(scene.icon.as_ref(), Some(&catalog_icon()));

        // Unchanged inputs reuse the cached scene and keep the raster.
        let scene = runtime.scene_for(&identity(), state(), Some(&catalog_icon()));
        assert!(scene.icon_present, "cached rebuild must keep the raster");
        assert_eq!(scene.icon.as_ref(), Some(&catalog_icon()));

        // A state change (e.g. hover) rebuilds the scene; the icon must
        // still be carried from the cached raster the caller passes in.
        let mut hovered = state();
        hovered.hover = Some(FrameControl::Close);
        let scene = runtime.scene_for(&identity(), hovered, Some(&catalog_icon()));
        assert!(scene.icon_present, "state rebuild must keep the raster");
        assert_eq!(scene.icon.as_ref(), Some(&catalog_icon()));
    }

    #[test]
    fn same_presence_icon_replacement_is_painted_after_invalidate() {
        let mut runtime = ChromeRuntime::new();
        runtime.scene_for(&identity(), state(), Some(&catalog_icon()));
        let replacement = IconImage {
            width: 2,
            height: 2,
            argb: vec![0xffaa_bbcc; 4],
        };
        runtime.invalidate();
        let scene = runtime.scene_for(&identity(), state(), Some(&replacement));
        assert_eq!(scene.icon.as_ref(), Some(&replacement));
    }

    #[test]
    fn missing_icon_clears_slot_only_when_caller_passes_none() {
        let mut runtime = ChromeRuntime::new();
        runtime.scene_for(&identity(), state(), Some(&catalog_icon()));
        let scene = runtime.scene_for(&identity(), state(), None);
        assert!(!scene.icon_present);
        assert!(scene.icon.is_none());
    }
}
