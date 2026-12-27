//! CPU raster: the software pixel backend and the op selection around GPU attempts.

use super::*;

pub(crate) const MIN_GPU_PIXELS: usize = 64 * 64;
pub(crate) const CPU_SCRATCH_RETAIN_BUDGET_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct CpuPixels {
    scratch: flamewm_image_core::blur::BlurScratch,
}

impl PixelBackend for CpuPixels {
    fn blur_rgba(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        radius: f32,
    ) -> Result<(), String> {
        let result = flamewm_image_core::blur::gaussian_blur_rgba_with(
            &mut self.scratch,
            pixels,
            width,
            height,
            radius,
        );
        self.scratch
            .release_if_over_budget(CPU_SCRATCH_RETAIN_BUDGET_BYTES);
        result.map_err(|error| format!("{error:?}"))
    }

    fn fill_rounded_rect(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
    ) -> Result<(), String> {
        if pixels.len() != width as usize * height as usize * 4 {
            return Err("pixel buffer does not match its size".to_owned());
        }
        let alpha = f32::from(color[3]) / 255.0;
        for row in 0..outer.height {
            let y = outer.y + row as i32;
            if !(0..height as i32).contains(&y) {
                continue;
            }
            let inset = row_inset(outer.width, outer.height, outer.radius, row) as i32;
            let start = (outer.x + inset).max(0);
            let end = (outer.x + outer.width as i32 - inset).min(width as i32);
            // The hole's uncovered span on this row, resolved once per row instead of per pixel.
            // Pixels in `hole_start..hole_end` are inside the hole and keep the frame.
            let (hole_start, hole_end) = hole
                .and_then(|hole| hole_row_span(hole, y))
                .unwrap_or((end, end));
            let row_base = y as usize * width as usize * 4;
            for (from, to) in [(start, hole_start.min(end)), (hole_end.max(start), end)] {
                if from < to {
                    let span =
                        &mut pixels[row_base + from as usize * 4..row_base + to as usize * 4];
                    blend_span(span, color, alpha);
                }
            }
        }
        Ok(())
    }
}

/// Source-over `color` (straight, coverage `alpha`) onto every RGBA pixel of `span`, with the
/// rounding of the single-pixel fill.
pub(crate) fn blend_span(span: &mut [u8], color: [u8; 4], alpha: f32) {
    let inverse = 1.0 - alpha;
    let [cr, cg, cb, ca] = color.map(f32::from);
    for pixel in span.as_chunks_mut::<4>().0 {
        pixel[0] = (cr * alpha + f32::from(pixel[0]) * inverse).round() as u8;
        pixel[1] = (cg * alpha + f32::from(pixel[1]) * inverse).round() as u8;
        pixel[2] = (cb * alpha + f32::from(pixel[2]) * inverse).round() as u8;
        pixel[3] = (ca + f32::from(pixel[3]) * inverse).round() as u8;
    }
}

thread_local! {
    pub(crate) static CPU: RefCell<CpuPixels> = RefCell::default();
}

pub fn blur_rgba(pixels: &mut [u8], width: u32, height: u32, radius: f32) {
    if gpu_blur_rgba(pixels, width, height, radius) {
        return;
    }
    let result = CPU.with(|cpu| cpu.borrow_mut().blur_rgba(pixels, width, height, radius));
    if let Err(error) = result {
        // Runs once per blurred backdrop per frame: a persistent failure prints once per reason.
        static BLUR_SKIPPED: std::sync::Mutex<flamewm_api::repeat_log::RepeatLog> =
            std::sync::Mutex::new(flamewm_api::repeat_log::RepeatLog::new());
        let fresh = BLUR_SKIPPED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .should_emit(&error);
        if fresh {
            eprintln!("flamewm-render-x11: backdrop blur skipped: {error}");
        }
    }
}

/// Source-over `color` through `outer` minus `hole`. Runs on the GPU when `renderAcceleration` is
/// `gpu`, and on the CPU otherwise or after any GPU failure.
pub fn fill_rounded_rect(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    outer: RoundedRect,
    hole: Option<RoundedRect>,
    color: [u8; 4],
) -> Result<(), String> {
    let outer = outer.normalized();
    let hole = hole.map(RoundedRect::normalized);
    // Per-op fills stay on the CPU: every GPU call pays a full upload and readback, which measured
    // 2.5x to 170x slower than the CPU fill (`pixel_bench`, RTX 3050 Ti). GPU wins are blur and
    // `paint_batch`, which amortise one upload over many ops.
    let mut op = |backend: &mut dyn PixelBackend| {
        backend.fill_rounded_rect(pixels, width, height, outer, hole, color)
    };
    CPU.with(|cpu| op(&mut *cpu.borrow_mut()))
}

/// Source-over ring of `thickness` pixels inside `rect`, through the same selection as
/// [`fill_rounded_rect`].
pub fn stroke_rounded_rect(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    rect: RoundedRect,
    thickness: u32,
    color: [u8; 4],
) -> Result<(), String> {
    let outer = rect.normalized();
    fill_rounded_rect(
        pixels,
        width,
        height,
        outer,
        Some(outer.inset(thickness)),
        color,
    )
}

/// Applies `ops` (normalized, see [`PixelOp::normalized`]) to one frame through the same selection
/// as the single-op calls: one GPU upload and readback when `renderAcceleration` is `gpu`, otherwise
/// the CPU batch. Any GPU failure leaves the frame untouched and runs the batch on the CPU.
pub fn paint_batch(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> Result<(), String> {
    let mut op = |backend: &mut dyn PixelBackend| backend.paint_batch(pixels, width, height, ops);
    if try_gpu(&mut op) {
        return Ok(());
    }
    CPU.with(|cpu| op(&mut *cpu.borrow_mut()))
}
