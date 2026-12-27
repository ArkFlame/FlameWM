//! GPU device init, the per-thread slot and its generation, and the fallback chain's tier choice.

use super::*;

/// A GPU pixel backend. `PixelBackend` stays the op contract: on error the frame is untouched.
pub(crate) trait GpuPixels: PixelBackend {
    fn kind(&self) -> RenderBackend;
    fn device(&self) -> &str;
}

/// One opened device, as the fallback chain returns it from whichever thread ran the open.
pub(crate) type OpenedGpu = Box<dyn GpuPixels + Send>;

pub(crate) enum GpuSlot {
    Untried,
    /// The open runs on a worker thread (it spawns the helper and waits for its handshake, which
    /// can take seconds under load). Pixel ops paint on the CPU until the result arrives.
    Opening(std::sync::mpsc::Receiver<Option<OpenedGpu>>),
    Ready(Box<dyn GpuPixels>),
    Failed,
}

/// Bumped by every effective backend change. A thread whose slot was created under an older
/// generation drops that slot before using it, so the GPU memory is freed after a switch.
pub(crate) static GENERATION: AtomicU32 = AtomicU32::new(0);

pub(crate) struct ThreadGpu {
    pub(crate) generation: u32,
    pub(crate) slot: GpuSlot,
}

impl Drop for ThreadGpu {
    /// A thread that exits with a live GPU slot frees the device here, so the status must follow.
    fn drop(&mut self) {
        let slot = std::mem::replace(&mut self.slot, GpuSlot::Untried);
        if matches!(slot, GpuSlot::Ready(_)) {
            drop(slot);
            record_released();
        }
    }
}

thread_local! {
    pub(crate) static GPU: RefCell<ThreadGpu> = const {
        RefCell::new(ThreadGpu { generation: 0, slot: GpuSlot::Untried })
    };
}

#[cfg(test)]
thread_local! {
    /// Counts GPU backend init attempts on this thread; the CPU-path test asserts it stays put.
    pub(crate) static INIT_CALLS: Cell<usize> = const { Cell::new(0) };
}

impl PixelBackend for gles::GpuBlur {
    fn blur_rgba(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        radius: f32,
    ) -> Result<(), String> {
        self.blur_sigma(pixels, width, height, radius / 2.0)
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
        self.rounded_fill(pixels, width, height, outer, hole, color)
    }

    fn paint_batch(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        ops: &[PixelOp<'_>],
    ) -> Result<(), String> {
        self.paint_ops(pixels, width, height, ops)
    }
}

/// Opens a GPU device through the fallback chain: hardware GL, then software GL (llvmpipe on the
/// child), then `Failed` so the caller runs the CPU raster. Every failed stage emits one failure
/// record; the first usable device is kept, with software devices marked as degraded.
pub(crate) fn open_gpu() -> GpuSlot {
    let (sender, receiver) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("flamewm-gpu-open".to_owned())
        .spawn(move || {
            let opened = open_chain(&|mode| {
                helper::RemoteGpu::spawn(mode).map(|gpu| Box::new(gpu) as OpenedGpu)
            });
            // A receiver dropped with its thread means nobody wants the device: dropping `opened`
            // here kills the helper child.
            let _ = sender.send(opened);
        });
    match started {
        Ok(_) => GpuSlot::Opening(receiver),
        Err(error) => {
            let error = format!("failed to start the GPU open thread: {error}");
            gpu_failure_record("hardware-gl", &error, "works:render|degraded:cpu-raster");
            record_fallback(FallbackReason::InitFailed(error));
            GpuSlot::Failed
        }
    }
}

/// The chain with the helper spawn injectable, run to completion on the calling thread. Fault tests
/// fail each tier without a GPU child; production runs [`open_chain`] on a worker via [`open_gpu`].
#[cfg(test)]
pub(crate) fn open_gpu_with(
    spawn: &dyn Fn(helper::GpuMode) -> Result<OpenedGpu, String>,
) -> GpuSlot {
    match open_chain(spawn) {
        Some(gpu) => GpuSlot::Ready(gpu),
        None => GpuSlot::Failed,
    }
}

/// Walks the fallback chain: hardware GL, then software GL, then `None` (the CPU raster). Records the
/// outcome of each stage. Pure with respect to the UI thread, so it may run on a worker.
fn open_chain(spawn: &dyn Fn(helper::GpuMode) -> Result<OpenedGpu, String>) -> Option<OpenedGpu> {
    let hardware = match spawn(helper::GpuMode::Hardware) {
        // A cold driver start can outlast the startup deadline. One more hardware start is tried
        // before the software tier; any other failure (missing binary, GL init error) is final.
        Err(error) if error == helper::REPLY_TIMEOUT => {
            eprintln!("flamewm-render-x11: hardware GL helper was slow to start, retrying once");
            spawn(helper::GpuMode::Hardware)
        }
        result => result,
    };
    match hardware {
        Ok(gpu) if !is_software_renderer(gpu.device()) => {
            eprintln!("flamewm-render-x11: GPU acceleration on {}", gpu.device());
            record_ready(gpu.kind(), gpu.device());
            return Some(gpu);
        }
        Ok(gpu) => {
            // A hardware request that resolves to llvmpipe has already reached the software-GL
            // stage; keep that device instead of launching a second software child for it.
            gpu_failure_record(
                "hardware-gl",
                &format!("software renderer {}", gpu.device()),
                "works:gpu-raster|degraded:hardware-accel",
            );
            record_software(gpu.kind(), gpu.device());
            return Some(gpu);
        }
        Err(error) => gpu_failure_record(
            "hardware-gl",
            &error,
            "works:render|degraded:next=software-gl",
        ),
    }
    match spawn(helper::GpuMode::Software) {
        Ok(gpu) => {
            record_software(gpu.kind(), gpu.device());
            Some(gpu)
        }
        Err(error) => {
            gpu_failure_record("software-gl", &error, "works:render|degraded:cpu-raster");
            record_fallback(FallbackReason::InitFailed(error));
            None
        }
    }
}

/// Runs one pixel operation on the GPU when `renderAcceleration` is `gpu` and the GPU is healthy.
/// `false` means the operation did not run on the GPU and the caller must run it on the CPU; the
/// GPU contract leaves the frame untouched on error, so the CPU sees the original pixels.
pub(crate) fn try_gpu(op: &mut dyn FnMut(&mut dyn PixelBackend) -> Result<(), String>) -> bool {
    try_gpu_with(op, render_acceleration(), &|| open_gpu())
}

/// `try_gpu` body with the acceleration request and slot opener injectable. Fault tests pass `Gpu`
/// and a failing spawn chain without changing the process-wide acceleration setting.
pub(crate) fn try_gpu_with(
    op: &mut dyn FnMut(&mut dyn PixelBackend) -> Result<(), String>,
    acceleration: RenderAcceleration,
    open: &dyn Fn() -> GpuSlot,
) -> bool {
    if acceleration != RenderAcceleration::Gpu {
        record_cpu_skip_once();
        return false;
    }
    release_if_stale();
    GPU.with(|cell| {
        let mut thread = cell.borrow_mut();
        let slot = &mut thread.slot;
        if matches!(*slot, GpuSlot::Untried) {
            #[cfg(test)]
            INIT_CALLS.with(|calls| calls.set(calls.get() + 1));
            *slot = open();
        }
        // An open still running on its worker never blocks this call: the op paints on the CPU and
        // the device is picked up by a later op.
        let polled = match &*slot {
            GpuSlot::Opening(receiver) => Some(receiver.try_recv()),
            _ => None,
        };
        match polled {
            None => {}
            Some(Ok(Some(gpu))) => *slot = GpuSlot::Ready(gpu),
            Some(Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                *slot = GpuSlot::Failed;
            }
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return false,
        }
        let GpuSlot::Ready(gpu) = &mut *slot else {
            return false;
        };
        let backend: &mut dyn PixelBackend = &mut **gpu;
        match op(backend) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("flamewm-render-x11: GPU pixel op failed, using CPU: {error}");
                record_fallback(FallbackReason::DeviceLost(error));
                *slot = GpuSlot::Failed;
                false
            }
        }
    })
}

/// Drops this thread's GPU slot when it was created under an older generation, which frees the
/// device. Called eagerly by [`set_render_acceleration`] and before each GPU-mode op. No idle hook
/// calls it yet, so a paint thread that never runs a GPU op keeps its slot until it does.
pub fn release_if_stale() {
    let current = GENERATION.load(Ordering::Relaxed);
    let stale = GPU.with(|cell| {
        let mut thread = cell.borrow_mut();
        if thread.generation == current {
            return None;
        }
        thread.generation = current;
        Some(std::mem::replace(&mut thread.slot, GpuSlot::Untried))
    });
    // The device is freed here, outside the thread-local borrow; the trim must follow the free.
    let released = matches!(stale, Some(GpuSlot::Ready(_)));
    drop(stale);
    if released {
        record_released();
    }
}

pub(crate) fn gpu_blur_rgba(pixels: &mut [u8], width: u32, height: u32, radius: f32) -> bool {
    if radius < 0.5 || (width as usize) * (height as usize) < MIN_GPU_PIXELS {
        return false;
    }
    try_gpu(&mut |backend| backend.blur_rgba(pixels, width, height, radius))
}

/// Runs `ops` on the GPU only. `false` means the GPU did not run them and the frame is untouched,
/// so the caller keeps its own painter; the CPU batch is not used because its edges differ.
pub(crate) fn try_gpu_batch(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> bool {
    try_gpu(&mut |backend| backend.paint_batch(pixels, width, height, ops))
}
