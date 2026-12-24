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
    xdg: Option<xdg_surface::XdgSurface>,
    top: Option<xdg_toplevel::XdgToplevel>,
    configured: bool,
    size: (u32, u32),
    dirty: bool,
    buffers: Vec<Buffer>,
}

impl Output {
    fn rect(&self) -> Rect {
        let (w, h) = self.logical.unwrap_or((
            self.mode.0 / self.scale.max(1),
            self.mode.1 / self.scale.max(1),
        ));
        Rect {
            x: self.x,
            y: self.y,
            w,
            h,
        }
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
    size: (u32, u32),
    busy: bool,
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
        for (index, output) in self.outputs.iter_mut().enumerate() {
            if !output.configured || !output.dirty {
                continue;
            }
            let (w, h) = output.size;
            if w == 0 || h == 0 {
                continue;
            }
            let rect = output.rect();
            // A display resize invalidates the old pool. Destroying a wl_buffer after commit
            // is legal; the compositor retains its own reference until it is done with it.
            if output.buffers.first().is_some_and(|b| b.size != (w, h)) {
                for buffer in output.buffers.drain(..) {
                    buffer.proxy.destroy();
                }
            }
            let slot = if let Some(slot) = output.buffers.iter().position(|b| !b.busy) {
                slot
            } else if output.buffers.len() < 3 {
                let stride = w.checked_mul(4).ok_or("selection stride overflow")?;
                let len = bounded_frame_len(stride as usize, h)?;
                let len_i32 = i32::try_from(len).map_err(|_| "selection buffer too large")?;
                let file = crate::wayland::temp_file(len as u64)?;
                let pool = shm.create_pool(file.as_fd(), len_i32, qh, ());
                let proxy = pool.create_buffer(
                    0,
                    w as i32,
                    h as i32,
                    stride as i32,
                    wl_shm::Format::Argb8888,
                    qh,
                    index,
                );
                pool.destroy();
                output.buffers.push(Buffer {
                    proxy,
                    file,
                    size: (w, h),
                    busy: false,
                });
                output.buffers.len() - 1
            } else {
                // A release event will wake the loop and retry this dirty output.
                continue;
            };
            let pixels = render(image, grid, rect, (w, h), selected)?;
            let buffer = &mut output.buffers[slot];
            buffer
                .file
                .write_all_at(&pixels, 0)
                .map_err(|e| format!("selection buffer: {e}"))?;
            let surface = output.surface.as_ref().ok_or("selection surface missing")?;
            surface.attach(Some(&buffer.proxy), 0, 0);
            // wl_surface.damage works with all compositor versions.
            surface.damage(0, 0, w as i32, h as i32);
            surface.commit();
            buffer.busy = true;
            output.dirty = false;
        }
        Ok(())
    }
}

/// Render from the frozen capture. Logical coordinates may have negative origins or gaps.
/// Sampling uses the capture grid, so selection and export share the same geometry.
fn render(
    image: &Image,
    grid: Grid,
    output: Rect,
    size: (u32, u32),
    selected: Option<Rect>,
) -> Result<Vec<u8>, String> {
    let (w, h) = size;
    let stride = w.checked_mul(4).ok_or("selection stride overflow")?;
    let mut pixels = vec![0; bounded_frame_len(stride as usize, h)?];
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
    let left = i64::from(grid.rect.x);
    let top = i64::from(grid.rect.y);
    for y in 0..h {
        let ry = i64::from(output.y) + i64::from(y) * i64::from(output.h) / i64::from(h);
        let py = ((ry - top) * i64::from(image.height)).div_euclid(i64::from(grid.rect.h));
        for x in 0..w {
            let rx = i64::from(output.x) + i64::from(x) * i64::from(output.w) / i64::from(w);
            let px = ((rx - left) * i64::from(image.width)).div_euclid(i64::from(grid.rect.w));
            let dest = y as usize * stride as usize + x as usize * 4;
            if px < 0 || py < 0 || px >= i64::from(image.width) || py >= i64::from(image.height) {
                pixels[dest + 3] = 255;
                continue;
            }
            let src = py as usize * image_stride + px as usize * 4;
            let inside = selected.is_some_and(|r| {
                rx >= i64::from(r.x)
                    && ry >= i64::from(r.y)
                    && rx < i64::from(r.x) + i64::from(r.w)
                    && ry < i64::from(r.y) + i64::from(r.h)
            });
            let border = selected.is_some_and(|r| {
                inside
                    && (rx == i64::from(r.x)
                        || ry == i64::from(r.y)
                        || rx == i64::from(r.x) + i64::from(r.w) - 1
                        || ry == i64::from(r.y) + i64::from(r.h) - 1)
            });
            if border {
                pixels[dest..dest + 4].fill(255);
            } else {
                let dim = |v: u8| if inside { v } else { v / 2 };
                pixels[dest] = dim(image.rgba[src + 2]);
                pixels[dest + 1] = dim(image.rgba[src + 1]);
                pixels[dest + 2] = dim(image.rgba[src]);
                pixels[dest + 3] = 255;
            }
        }
    }
    Ok(pixels)
}

/// Opens fullscreen surfaces after the screenshot has been captured. Returns a crop in the
/// screenshot's pixel coordinates. Cancellation returns `None`.
pub fn select(image: &Image, grid: Grid) -> Result<Option<Rect>, String> {
    // The same connection the capture used: WAYLAND_DISPLAY, or the compositor's hinted socket.
    let conn = crate::wayland::connect_display()?
        .ok_or_else(|| "Wayland selection: no live compositor socket".to_owned())?;
    let (globals, mut queue) = registry_queue_init::<Picker>(&conn)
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
    let advertised: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == "wl_output")
            .map(|g| (g.name, g.version))
            .collect()
    });
    let mut picker = Picker {
        bounds: Some(grid.rect),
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
    let result = loop {
        picker.present(&shm, &qh, image, grid)?;
        conn.flush()
            .map_err(|e| format!("Wayland selection flush: {e}"))?;
        if let PickerOutcome::Done(result) = picker.done {
            break result.map(|r| outputs::root_to_px(grid, r));
        }
        queue
            .blocking_dispatch(&mut picker)
            .map_err(|e| format!("Wayland selection: {e}"))?;
    };
    for output in &mut picker.outputs {
        if let Some(top) = output.top.take() {
            top.destroy();
        }
        if let Some(xdg) = output.xdg.take() {
            xdg.destroy();
        }
        if let Some(surface) = output.surface.take() {
            surface.destroy();
        }
        for buffer in output.buffers.drain(..) {
            buffer.proxy.destroy();
        }
    }
    let _ = conn.flush();
    Ok(result)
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
        // Wayland keycodes are Linux evdev codes. KEY_ESC is 1 independently of the layout.
        if let wl_keyboard::Event::Key {
            key: 1,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            state.input(SelectionEvent::Cancel);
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
    zxdg_output_manager_v1::ZxdgOutputManagerV1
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
        let dim = render(&image, grid, rect, (2, 1), None).unwrap();
        assert_eq!(dim, [15, 10, 5, 255, 50, 45, 40, 255]);
        let bright = render(&image, grid, rect, (2, 1), Some(rect)).unwrap();
        assert_eq!(bright, [255; 8]); // one-pixel-high selection is all border
    }
}
