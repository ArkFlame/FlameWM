//! Native Wayland region picker. The compositor places one fullscreen surface per output.
//! The selection is in logical desktop coordinates, while the saved image retains its
//! original screencopy pixel grid. No X11 connection is required for selection.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};

use crate::capture::{Image, Rect, bounded_frame_len};
use crate::outputs::{self, Grid};
use crate::region::{SelectionEvent, SelectionState, SelectionStep};

#[derive(Default)]
struct Output {
    proxy: Option<wl_output::WlOutput>,
    x: i32,
    y: i32,
    mode: (u32, u32),
    scale: u32,
    logical: Option<(u32, u32)>,
    surface: Option<wl_surface::WlSurface>,
    /// Maps the device-pixel buffer onto the logical surface. `None` without a viewporter.
    viewport: Option<WpViewport>,
    xdg: Option<xdg_surface::XdgSurface>,
    top: Option<xdg_toplevel::XdgToplevel>,
    configured: bool,
    size: (u32, u32),
    dirty: bool,
    buffers: Vec<Buffer>,
    /// The selection the surface shows. `None` until the first commit, so the first frame is whole.
    #[allow(clippy::option_option)]
    committed: Option<Option<Rect>>,
    /// The geometry the buffers were rendered for: root rect, surface size and buffer size. Any
    /// change makes the buffers stale even when the selection itself did not move.
    #[allow(clippy::type_complexity)]
    layout: Option<(Rect, (u32, u32), (u32, u32))>,
}

impl Output {
    fn rect(&self) -> Rect {
        let (w, h) =
            crate::outputs::logical_size(self.logical, self.mode, self.scale).unwrap_or((0, 0));
        Rect {
            x: self.x,
            y: self.y,
            w,
            h,
        }
    }

    /// The overlay buffer's pixel size, see [`overlay_px`].
    fn buffer_px(&self) -> (u32, u32) {
        overlay_px(self.mode, self.rect(), self.viewport.is_some(), self.size)
    }

    /// Translate a surface-local pointer position to the output's logical desktop rectangle.
    fn point(&self, x: f64, y: f64) -> (i32, i32) {
        let r = self.rect();
        let (w, h) = self.size;
        let x = if w == 0 {
            0
        } else {
            (x * f64::from(r.w) / f64::from(w)).floor() as i32
        };
        let y = if h == 0 {
            0
        } else {
            (y * f64::from(r.h) / f64::from(h)).floor() as i32
        };
        (r.x.saturating_add(x), r.y.saturating_add(y))
    }
}

struct Buffer {
    proxy: wl_buffer::WlBuffer,
    file: File,
    busy: bool,
    /// The selection whose pixels this buffer holds. `None` until it is first written.
    #[allow(clippy::option_option)]
    shown: Option<Option<Rect>>,
}

#[derive(Default)]
struct Picker {
    outputs: Vec<Output>,
    pointer_output: Option<usize>,
    pointer_position: (i32, i32),
    selection: SelectionState,
    done: PickerOutcome,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    bounds: Option<Rect>,
    /// Shift is held, from the keyboard's modifier state: arrow keys move ten pixels.
    shift: bool,
    /// Reused render buffers for the changed area of one output, so motion allocates nothing.
    scratch: Scratch,
}

#[derive(Clone, Copy, Default)]
enum PickerOutcome {
    #[default]
    Pending,
    Done(Option<Rect>),
}

impl Picker {
    fn input(&mut self, event: SelectionEvent) {
        if matches!(self.done, PickerOutcome::Done(_)) {
            return;
        }
        let Some(bounds) = self.bounds else { return };
        match self.selection.apply(event, bounds) {
            SelectionStep::Ignore => return,
            SelectionStep::Redraw => {}
            SelectionStep::Done(result) => self.done = PickerOutcome::Done(result),
        }
        for output in &mut self.outputs {
            output.dirty = true;
        }
    }

    fn present(
        &mut self,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        image: &Image,
        grid: Grid,
    ) -> Result<(), String> {
        let selected = self.bounds.and_then(|bounds| self.selection.live(bounds));
        let scratch = &mut self.scratch;
        for (index, output) in self.outputs.iter_mut().enumerate() {
            if !output.configured || !output.dirty {
                continue;
            }
            // The logical surface size: pointer and damage coordinates are in it.
            let (w, h) = output.size;
            if w == 0 || h == 0 {
                continue;
            }
            let rect = output.rect();
            // The buffer's own size: device pixels when a viewport maps it (see `buffer_px`).
            let (bw, bh) = output.buffer_px();
            // Pixels are a render of this geometry, so any change makes every buffer stale. Destroying
            // a wl_buffer after commit is legal; the compositor retains its own reference until it is
            // done with it. The next commit then damages the whole surface.
            let layout = (rect, (w, h), (bw, bh));
            if output.layout != Some(layout) {
                for buffer in output.buffers.drain(..) {
                    buffer.proxy.destroy();
                }
                output.committed = None;
                output.layout = Some(layout);
            }
            // What differs from the frame on screen. `None` when the selection did not move: the
            // commit still goes out (it acknowledges configures), but with no pixels and no damage.
            let on_screen = changed(output.committed, selected, rect);
            let slot = if let Some(slot) = output.buffers.iter().position(|b| !b.busy) {
                slot
            } else if output.buffers.len() < OVERLAY_BUFFERS {
                let stride = bw.checked_mul(4).ok_or("selection stride overflow")?;
                let len = bounded_frame_len(stride as usize, bh)?;
                let len_i32 = i32::try_from(len).map_err(|_| "selection buffer too large")?;
                let file = crate::wayland::temp_file(len as u64)?;
                let pool = shm.create_pool(file.as_fd(), len_i32, qh, ());
                let proxy = pool.create_buffer(
                    0,
                    bw as i32,
                    bh as i32,
                    stride as i32,
                    wl_shm::Format::Argb8888,
                    qh,
                    index,
                );
                pool.destroy();
                output.buffers.push(Buffer {
                    proxy,
                    file,
                    busy: false,
                    shown: None,
                });
                output.buffers.len() - 1
            } else {
                // A release event will wake the loop and retry this dirty output.
                continue;
            };
            let buffer = &mut output.buffers[slot];
            // The buffer still holds the frame it last showed; rewrite only what differs from now.
            if let Some(area) =
                changed(buffer.shown, selected, rect).and_then(|r| pixel_damage(r, rect, (bw, bh)))
            {
                render(image, grid, rect, (bw, bh), selected, area, scratch)?;
                write_area(&buffer.file, &scratch.pixels, bw, area)?;
            }
            buffer.shown = Some(selected);
            let surface = output.surface.as_ref().ok_or("selection surface missing")?;
            surface.attach(Some(&buffer.proxy), 0, 0);
            // The viewport scales the device-pixel buffer onto the logical surface. Set per commit:
            // the request is cheap and tracks a resized surface without extra state.
            if let Some(viewport) = &output.viewport {
                viewport.set_destination(w as i32, h as i32);
            }
            // Damage only what differs from the frame on screen, in surface (logical) coordinates
            // whatever the buffer size. wl_surface.damage works with all compositor versions.
            if let Some(area) = on_screen.and_then(|r| surface_damage(r, rect, (w, h))) {
                surface.damage(area.x, area.y, area.w as i32, area.h as i32);
            }
            surface.commit();
            buffer.busy = true;
            output.committed = Some(selected);
            output.dirty = false;
        }
        Ok(())
    }
}

/// The logical area whose pixels can differ between two selection states on one output, or `None`
/// when they are identical. `old` is the state last drawn: `None` means nothing was drawn yet, so
/// the whole output (`output`) is the area.
#[allow(clippy::option_option)]
fn changed(old: Option<Option<Rect>>, new: Option<Rect>, output: Rect) -> Option<Rect> {
    match old {
        None => Some(output),
        Some(previous) if previous == new => None,
        Some(Some(a)) => Some(new.map_or(a, |b| a.union(b))),
        // Not equal to `new` and not `Some(_)`: the old state had no selection, so `new` is set.
        Some(None) => new,
    }
}

/// The pixels of one axis whose logical position lies in `[low, high)`. Pixel `p` shows logical
/// position `origin + p * extent / pixels` (integer division, as [`render`] computes it), which
/// never decreases, so the pixels form one run. Both ends widen by one pixel: a redrawn pixel that
/// did not change costs nothing, while a missed one would leave a stale edge.
fn pixel_span(low: i64, high: i64, origin: i64, extent: i64, pixels: i64) -> (i64, i64) {
    let first = ((low - origin) * pixels).div_euclid(extent) - 1;
    let end = -((-((high - origin) * pixels)).div_euclid(extent)) + 1;
    (first.clamp(0, pixels), end.clamp(0, pixels))
}

/// Buffer pixels of an output at `output` (logical) and `size` that a logical `area` can change.
/// `None` when the area misses the output.
fn pixel_damage(area: Rect, output: Rect, (w, h): (u32, u32)) -> Option<Rect> {
    if output.w == 0 || output.h == 0 {
        return None;
    }
    let (x0, x1) = pixel_span(
        i64::from(area.x),
        i64::from(area.x) + i64::from(area.w),
        i64::from(output.x),
        i64::from(output.w),
        i64::from(w),
    );
    let (y0, y1) = pixel_span(
        i64::from(area.y),
        i64::from(area.y) + i64::from(area.h),
        i64::from(output.y),
        i64::from(output.h),
        i64::from(h),
    );
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0 as i32,
        y: y0 as i32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    })
}

/// Shared-memory buffers per output. One is on screen while the next is drawn, so two never stall
/// the picker in steady state; a third only doubled the memory.
const OVERLAY_BUFFERS: usize = 2;

/// Largest device-pixel overlay frame. Above it (an 8K-class panel at a fractional scale) the overlay
/// falls back to the logical size: the compositor upscales a little, and each output keeps at most
/// `OVERLAY_BUFFERS` frames of this size instead of the 128 MiB raw-frame limit.
const OVERLAY_MAX_DEVICE_BYTES: usize = 64 * 1024 * 1024;

/// The overlay buffer's pixel size for one output. With a viewport the buffer is the output's
/// physical mode and the viewport scales it onto the logical surface, so the overlay is drawn at
/// device resolution rather than upscaled and blurred by the compositor (125% and other fractional
/// scales). Without one, or when that device-pixel frame is over `OVERLAY_MAX_DEVICE_BYTES`, the
/// buffer is the logical surface size `size`, which always fits.
fn overlay_px(mode: (u32, u32), logical: Rect, viewported: bool, size: (u32, u32)) -> (u32, u32) {
    let (mode_w, mode_h) = mode;
    let degenerate = mode_w == 0 || mode_h == 0 || logical.w == 0 || logical.h == 0;
    if !viewported || degenerate {
        return size;
    }
    // `wl_output.mode` is in the panel's native orientation, while the logical rectangle is turned
    // by the output transform: a portrait monitor reports a landscape mode. Turn the mode to match,
    // so the buffer keeps the device density on both axes.
    let (px_w, px_h) = if (mode_w > mode_h) == (logical.w > logical.h) {
        (mode_w, mode_h)
    } else {
        (mode_h, mode_w)
    };
    let device_bytes = (px_w as usize)
        .checked_mul(px_h as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    if device_bytes.is_some_and(|len| len <= OVERLAY_MAX_DEVICE_BYTES) {
        (px_w, px_h)
    } else {
        size
    }
}

/// The surface-local area, in logical pixels, that a logical `area` of `output` can change, for
/// `wl_surface.damage`. Surface coordinates are logical whatever the buffer size, so only the output's
/// own origin is removed. One logical pixel of margin on each side covers the rounding of a fractional
/// buffer. `(w, h)` is the logical surface size. `None` when the area misses the surface.
fn surface_damage(area: Rect, output: Rect, (w, h): (u32, u32)) -> Option<Rect> {
    Rect {
        x: area.x.saturating_sub(output.x).saturating_sub(1),
        y: area.y.saturating_sub(output.y).saturating_sub(1),
        w: area.w.saturating_add(2),
        h: area.h.saturating_add(2),
    }
    .intersect(Rect { x: 0, y: 0, w, h })
}

/// Writes the rows of `pixels` (from [`render`] for `area`) into a frame `frame_width` pixels wide.
fn write_area(file: &File, pixels: &[u8], frame_width: u32, area: Rect) -> Result<(), String> {
    let stride = u64::from(frame_width) * 4;
    let top = u64::from(area.y as u32);
    let left = u64::from(area.x as u32) * 4;
    let write = |bytes: &[u8], offset: u64| {
        file.write_all_at(bytes, offset)
            .map_err(|e| format!("selection buffer: {e}"))
    };
    if area.w == frame_width {
        // Full-width rows are contiguous in the frame: one write covers them all.
        return write(pixels, top * stride);
    }
    let row_bytes = area.w as usize * 4;
    for (row, bytes) in pixels.chunks_exact(row_bytes).enumerate() {
        write(bytes, (top + row as u64) * stride + left)?;
    }
    Ok(())
}

/// Reused buffers for [`render`]: the ARGB pixels of an area, and one entry per column of it.
#[derive(Default)]
struct Scratch {
    pixels: Vec<u8>,
    columns: Vec<Column>,
}

/// What one column of a rendered area needs, worked out once per render rather than once per pixel.
#[derive(Clone, Copy)]
struct Column {
    /// Byte offset of the frame column this one samples; `None` when it falls outside the frame.
    source: Option<usize>,
    /// Inside the selection's horizontal span.
    inside: bool,
    /// On the selection's left or right edge.
    edge: bool,
}

/// Renders the `area` of an output's buffer (buffer pixels; the buffer is `size` pixels) from the
/// frozen capture into `scratch.pixels`: 4 bytes per pixel, `area.w` pixels per row, ARGB order. Every
/// byte of `area` is written, so the buffer may hold stale bytes. Logical coordinates may have negative
/// origins or gaps. Sampling uses the capture grid, so selection and export share the same geometry.
///
/// A column's sample and selection tests depend only on its x, and a row's only on its y. Both are
/// computed once per line, so each pixel costs a lookup and a copy instead of two 64-bit divisions.
fn render(
    image: &Image,
    grid: Grid,
    output: Rect,
    size: (u32, u32),
    selected: Option<Rect>,
    area: Rect,
    scratch: &mut Scratch,
) -> Result<(), String> {
    let (w, h) = size;
    if grid.rect.w == 0 || grid.rect.h == 0 || image.width == 0 || image.height == 0 {
        return Err("empty selection grid".into());
    }
    let image_stride = (image.width as usize)
        .checked_mul(4)
        .ok_or("selection image stride overflow")?;
    let expected = bounded_frame_len(image_stride, image.height)?;
    if image.rgba.len() != expected {
        return Err("invalid selection image".into());
    }
    let row_len = area.w as usize * 4;
    let Scratch { pixels, columns } = scratch;
    pixels.resize(row_len * area.h as usize, 0);
    let left = i64::from(grid.rect.x);
    let top = i64::from(grid.rect.y);
    let (x0, y0) = (area.x as u32, area.y as u32);
    columns.clear();
    columns.extend((x0..x0 + area.w).map(|x| {
        let rx = i64::from(output.x) + i64::from(x) * i64::from(output.w) / i64::from(w);
        let px = ((rx - left) * i64::from(image.width)).div_euclid(i64::from(grid.rect.w));
        Column {
            source: (0..i64::from(image.width))
                .contains(&px)
                .then(|| px as usize * 4),
            inside: selected
                .is_some_and(|r| rx >= i64::from(r.x) && rx < i64::from(r.x) + i64::from(r.w)),
            edge: selected
                .is_some_and(|r| rx == i64::from(r.x) || rx == i64::from(r.x) + i64::from(r.w) - 1),
        }
    }));
    for (row, y) in (y0..y0 + area.h).enumerate() {
        let ry = i64::from(output.y) + i64::from(y) * i64::from(output.h) / i64::from(h);
        let py = ((ry - top) * i64::from(image.height)).div_euclid(i64::from(grid.rect.h));
        let source_row = (0..i64::from(image.height))
            .contains(&py)
            .then(|| py as usize * image_stride);
        let inside_y =
            selected.is_some_and(|r| ry >= i64::from(r.y) && ry < i64::from(r.y) + i64::from(r.h));
        let edge_y = selected
            .is_some_and(|r| ry == i64::from(r.y) || ry == i64::from(r.y) + i64::from(r.h) - 1);
        let line = &mut pixels[row * row_len..(row + 1) * row_len];
        for (pixel, column) in line.as_chunks_mut::<4>().0.iter_mut().zip(columns.iter()) {
            let (Some(source_row), Some(source_col)) = (source_row, column.source) else {
                *pixel = [0, 0, 0, 255];
                continue;
            };
            let inside = column.inside && inside_y;
            if inside && (column.edge || edge_y) {
                *pixel = [255; 4];
            } else {
                let src = source_row + source_col;
                let dim = |v: u8| if inside { v } else { v / 2 };
                *pixel = [
                    dim(image.rgba[src + 2]),
                    dim(image.rgba[src + 1]),
                    dim(image.rgba[src]),
                    255,
                ];
            }
        }
    }
    Ok(())
}

/// Opens fullscreen surfaces after the screenshot has been captured. Returns a crop in the
/// screenshot's pixel coordinates. Cancellation returns `None`. `conn` is the connection the capture
/// used, which stays open for the selection: no second connection is opened.
pub fn select(
    conn: &Connection,
    image: &Image,
    grid: Grid,
    prefill: Option<Rect>,
) -> Result<Option<Rect>, String> {
    let (globals, mut queue) = registry_queue_init::<Picker>(conn)
        .map_err(|e| format!("Wayland selection registry: {e}"))?;
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals
        .bind(&qh, 1..=4, ())
        .map_err(|e| format!("Wayland compositor: {e}"))?;
    let shm: wl_shm::WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("Wayland shared memory: {e}"))?;
    let wm: xdg_wm_base::XdgWmBase = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("Wayland xdg shell: {e}"))?;
    let seat: wl_seat::WlSeat = globals
        .bind(&qh, 1..=5, ())
        .map_err(|e| format!("Wayland input seat: {e}"))?;
    let xdg_outputs: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let advertised: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == "wl_output")
            .map(|g| (g.name, g.version))
            .collect()
    });
    // `prefill` is in root space, like the picker's own selection: a remembered region starts drawn.
    let mut picker = Picker {
        bounds: Some(grid.rect),
        selection: prefill.map_or_else(SelectionState::default, |rect| {
            SelectionState::prefilled(rect, grid.rect)
        }),
        ..Picker::default()
    };
    for (index, (name, version)) in advertised.into_iter().enumerate() {
        let proxy: wl_output::WlOutput = globals.registry().bind(name, version.min(4), &qh, index);
        if let Some(xdg) = &xdg_outputs {
            let _ = xdg.get_xdg_output(&proxy, &qh, index);
        }
        picker.outputs.push(Output {
            proxy: Some(proxy),
            scale: 1,
            ..Output::default()
        });
    }
    // Obtain output geometry and seat capabilities before mapping any surfaces.
    queue
        .roundtrip(&mut picker)
        .map_err(|e| format!("Wayland selection outputs: {e}"))?;
    queue
        .roundtrip(&mut picker)
        .map_err(|e| format!("Wayland selection input: {e}"))?;
    if picker.pointer.is_none() || picker.keyboard.is_none() {
        return Err("Wayland selection requires pointer and keyboard input".into());
    }
    let mut mapped = 0;
    for (index, output) in picker.outputs.iter_mut().enumerate() {
        let rect = output.rect();
        if rect.intersect(grid.rect).is_none() {
            continue;
        }
        let surface = compositor.create_surface(&qh, ());
        output.viewport = viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, &qh, ()));
        let xdg = wm.get_xdg_surface(&surface, &qh, index);
        let top = xdg.get_toplevel(&qh, index);
        top.set_title("Select screenshot region".into());
        top.set_app_id("org.flamewm.Screenshot".into());
        top.set_fullscreen(output.proxy.as_ref());
        surface.commit();
        output.surface = Some(surface);
        output.xdg = Some(xdg);
        output.top = Some(top);
        mapped += 1;
    }
    if mapped == 0 {
        return Err("No Wayland output matches the captured desktop".into());
    }
    // The seat is kept alive until the selection ends.
    let _seat = seat;
    // Errors stay inside this closure so that teardown below runs on every exit path: a `?` in the
    // loop would otherwise leave mapped fullscreen toplevels alive on the compositor.
    let result = (|| -> Result<Option<Rect>, String> {
        loop {
            picker.present(&shm, &qh, image, grid)?;
            conn.flush()
                .map_err(|e| format!("Wayland selection flush: {e}"))?;
            if let PickerOutcome::Done(result) = picker.done {
                return Ok(result.map(|r| outputs::root_to_px(grid, r)));
            }
            queue
                .blocking_dispatch(&mut picker)
                .map_err(|e| format!("Wayland selection: {e}"))?;
        }
    })();
    for output in &mut picker.outputs {
        if let Some(top) = output.top.take() {
            top.destroy();
        }
        if let Some(xdg) = output.xdg.take() {
            xdg.destroy();
        }
        // A viewport is destroyed before its surface: its requests fail once the surface is gone.
        if let Some(viewport) = output.viewport.take() {
            viewport.destroy();
        }
        if let Some(surface) = output.surface.take() {
            surface.destroy();
        }
        for buffer in output.buffers.drain(..) {
            buffer.proxy.destroy();
        }
    }
    // Sync before returning: the caller may keep this process alive (clipboard, notification), and
    // the compositor must have processed the destroys so the overlay and its input grab are gone.
    let _ = queue.roundtrip(&mut picker);
    let _ = conn.flush();
    result
}

impl Dispatch<wl_seat::WlSeat, ()> for Picker {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Picker {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_output = state
                    .outputs
                    .iter()
                    .position(|o| o.surface.as_ref().is_some_and(|s| s.id() == surface.id()));
                if let Some(index) = state.pointer_output {
                    state.pointer_position = state.outputs[index].point(surface_x, surface_y);
                    state.input(SelectionEvent::Motion(state.pointer_position));
                }
            }
            wl_pointer::Event::Leave { .. } => state.pointer_output = None,
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(index) = state.pointer_output {
                    state.pointer_position = state.outputs[index].point(surface_x, surface_y);
                    state.input(SelectionEvent::Motion(state.pointer_position));
                }
            }
            wl_pointer::Event::Button {
                button: 0x110,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } if state.pointer_output.is_some() => {
                state.input(SelectionEvent::Press(state.pointer_position));
            }
            wl_pointer::Event::Button {
                button: 0x110,
                state: WEnum::Value(wl_pointer::ButtonState::Released),
                ..
            } => state.input(SelectionEvent::Release(state.pointer_position)),
            wl_pointer::Event::Button {
                button: 0x111,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => state.input(SelectionEvent::Cancel),
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Picker {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Wayland keycodes are Linux evdev codes, independent of the layout: KEY_ESC is 1, the arrows
        // are 103 (up), 105 (left), 106 (right), 108 (down); Enter is 28 and keypad Enter is 96.
        match event {
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                // Bit 0 of the modifier mask is Shift in the standard xkb keymaps.
                state.shift = mods_depressed & 0x1 != 0;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                let step = if state.shift {
                    crate::region::NUDGE_STEP_SHIFT
                } else {
                    crate::region::NUDGE_STEP
                };
                let selection_event = match key {
                    1 => SelectionEvent::Cancel,
                    103 => SelectionEvent::Nudge((0, -step)),
                    105 => SelectionEvent::Nudge((-step, 0)),
                    106 => SelectionEvent::Nudge((step, 0)),
                    108 => SelectionEvent::Nudge((0, step)),
                    28 | 96 => SelectionEvent::Confirm,
                    _ => return,
                };
                state.input(selection_event);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for Picker {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Geometry { x, y, .. } => {
                out.x = x;
                out.y = y;
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                out.mode = (
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                );
            }
            wl_output::Event::Scale { factor } => {
                out.scale = u32::try_from(factor).unwrap_or(1).max(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for Picker {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                out.x = x;
                out.y = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                out.logical = Some((
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                ));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Picker {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, usize> for Picker {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if let Some(out) = state.outputs.get_mut(*index) {
                    let rect = out.rect();
                    let size = (
                        u32::try_from(width)
                            .ok()
                            .filter(|v| *v > 0)
                            .unwrap_or(rect.w),
                        u32::try_from(height)
                            .ok()
                            .filter(|v| *v > 0)
                            .unwrap_or(rect.h),
                    );
                    if size != out.size {
                        out.size = size;
                        out.dirty = true;
                    }
                }
            }
            xdg_toplevel::Event::Close => state.input(SelectionEvent::Cancel),
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, usize> for Picker {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if let Some(out) = state.outputs.get_mut(*index) {
                if out.size == (0, 0) {
                    let rect = out.rect();
                    out.size = (rect.w, rect.h);
                }
                out.configured = true;
                out.dirty = true;
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for Picker {
    fn event(
        state: &mut Self,
        proxy: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && let Some(out) = state.outputs.get_mut(*index)
            && let Some(buffer) = out.buffers.iter_mut().find(|b| b.proxy.id() == proxy.id())
        {
            buffer.busy = false;
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for Picker {
            fn event(_: &mut Self, _: &$ty, _: <$ty as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    WpViewporter,
    WpViewport
);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Picker {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_maps_scaled_output_with_negative_origin() {
        let output = Output {
            x: -100,
            y: 20,
            logical: Some((100, 50)),
            size: (200, 100),
            ..Output::default()
        };
        assert_eq!(output.point(100.0, 50.0), (-50, 45));
        assert_eq!(output.point(220.0, 100.0), (10, 70));
    }

    #[test]
    fn overlay_is_device_sized_only_when_mapped_and_within_the_frame_limit() {
        let logical = Rect {
            x: 0,
            y: 0,
            w: 5120,
            h: 2880,
        };
        // 5K at 150 %: 5120x2880x4 is 56 MiB, inside the 64 MiB overlay frame limit.
        assert_eq!(
            overlay_px((5120, 2880), logical, true, (3413, 1920)),
            (5120, 2880)
        );
        // 8K UHD at 150 %: 7680x4320x4 is 126 MiB, over the overlay limit: the logical size is used.
        assert_eq!(
            overlay_px((7680, 4320), logical, true, (5120, 2880)),
            (5120, 2880)
        );
        // 8192x4608x4 is about 144 MiB: over the limit too, and not an error.
        assert_eq!(
            overlay_px((8192, 4608), logical, true, (5120, 2880)),
            (5120, 2880)
        );
        // Without a viewport the compositor cannot scale a device-sized buffer.
        assert_eq!(
            overlay_px((7680, 4320), logical, false, (5120, 2880)),
            (5120, 2880)
        );
        // A portrait monitor reports a landscape mode: the buffer turns to match its rotated output
        let portrait = Rect {
            x: 0,
            y: 0,
            w: 1080,
            h: 1920,
        };
        assert_eq!(
            overlay_px((1920, 1080), portrait, true, (1080, 1920)),
            (1080, 1920)
        );
        assert_eq!(
            overlay_px((0, 0), logical, true, (5120, 2880)),
            (5120, 2880)
        );
    }

    #[test]
    fn surface_damage_is_logical_and_local_to_the_output() {
        // Output at (-100, 20), 100x50 logical. The change at (-50, 45) 10x5 is local (50, 25).
        // With a one-pixel margin it starts at (49, 24) and is 12x7, clipped to the surface.
        let output = Rect {
            x: -100,
            y: 20,
            w: 100,
            h: 50,
        };
        let area = Rect {
            x: -50,
            y: 45,
            w: 10,
            h: 5,
        };
        assert_eq!(
            surface_damage(area, output, (100, 50)),
            Some(Rect {
                x: 49,
                y: 24,
                w: 12,
                h: 7
            })
        );
        let outside = Rect {
            x: 200,
            y: 200,
            w: 5,
            h: 5,
        };
        assert_eq!(surface_damage(outside, output, (100, 50)), None);
    }

    #[test]
    fn rendering_keeps_selection_bright_and_converts_rgba_to_argb() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 80, 90, 100, 255],
            captured_at: std::time::Instant::now(),
        };
        let rect = Rect {
            x: -2,
            y: 0,
            w: 2,
            h: 1,
        };
        let grid = Grid { rect, px: (2, 1) };
        let whole = Rect {
            x: 0,
            y: 0,
            w: 2,
            h: 1,
        };
        let mut dim = Scratch::default();
        render(&image, grid, rect, (2, 1), None, whole, &mut dim).unwrap();
        assert_eq!(dim.pixels, [15, 10, 5, 255, 50, 45, 40, 255]);
        let mut bright = Scratch::default();
        render(&image, grid, rect, (2, 1), Some(rect), whole, &mut bright).unwrap();
        assert_eq!(bright.pixels, [255; 8]); // one-pixel-high selection is all border
    }

    #[test]
    fn columns_outside_the_frame_render_black() {
        // A one-pixel frame stretched over two columns: the second column samples past its edge.
        let image = Image {
            width: 1,
            height: 1,
            rgba: vec![200, 100, 50, 255],
            captured_at: std::time::Instant::now(),
        };
        let grid = Grid {
            rect: Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            px: (1, 1),
        };
        let output = Rect {
            x: 0,
            y: 0,
            w: 2,
            h: 1,
        };
        let mut scratch = Scratch::default();
        render(&image, grid, output, (2, 1), None, output, &mut scratch).unwrap();
        assert_eq!(scratch.pixels, [25, 50, 100, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn damaged_area_matches_full_redraw() {
        let rgba: Vec<u8> = (0..48u32)
            .flat_map(|i| [i as u8, (i * 3) as u8, (i * 7) as u8, 255])
            .collect();
        let image = Image {
            width: 8,
            height: 6,
            rgba,
            captured_at: std::time::Instant::now(),
        };
        let output = Rect {
            x: -4,
            y: 0,
            w: 16,
            h: 12,
        };
        let grid = Grid {
            rect: output,
            px: (8, 6),
        };
        let size = (16, 12);
        let whole = Rect {
            x: 0,
            y: 0,
            w: 16,
            h: 12,
        };
        let mut scratch = Scratch::default();
        render(&image, grid, output, size, None, whole, &mut scratch).unwrap();
        let mut frame = std::mem::take(&mut scratch.pixels);
        let selected = Some(Rect {
            x: -1,
            y: 2,
            w: 5,
            h: 4,
        });
        let area = changed(Some(None), selected, output)
            .and_then(|r| pixel_damage(r, output, size))
            .unwrap();
        assert!(area.w < 16 && area.h < 12, "damage must stay partial");
        render(&image, grid, output, size, selected, area, &mut scratch).unwrap();
        for (row, bytes) in scratch.pixels.chunks_exact(area.w as usize * 4).enumerate() {
            let at = ((area.y as usize + row) * 16 + area.x as usize) * 4;
            frame[at..at + bytes.len()].copy_from_slice(bytes);
        }
        let mut full = Scratch::default();
        render(&image, grid, output, size, selected, whole, &mut full).unwrap();
        assert_eq!(frame, full.pixels);
        assert_eq!(changed(Some(selected), selected, output), None);
    }
}

#[cfg(test)]
mod bench_selection;
