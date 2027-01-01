//! GPU device init, the per-thread slot and its generation, and the hardware start decision.

use super::*;
use flamewm_api::child_wait;
use std::time::Instant;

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
    pub(crate) idle: IdleGate,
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
        RefCell::new(ThreadGpu {
            generation: 0,
            slot: GpuSlot::Untried,
            idle: IdleGate::new(),
        })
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

/// Opens the GPU device for the OpenGL request: one hardware GL start in the helper child. A usable
/// device becomes `Ready`; a missing library, a failed context, a software rasteriser or a driver
/// that reports no renderer leaves the slot `Failed`, so the caller runs the CPU raster.
pub(crate) fn open_gpu() -> GpuSlot {
    let (sender, receiver) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("flamewm-gpu-open".to_owned())
        .spawn(move || {
            let opened = open_chain(&|mode: helper::GpuMode| -> Result<OpenedGpu, String> {
                refuse_while_stuck(child_wait::reaping())?;
                helper::RemoteGpu::spawn(mode).map(|gpu| Box::new(gpu) as OpenedGpu)
            });
            // A receiver dropped with its thread means nobody wants the device: dropping `opened`
            // here kills the helper child.
            let _ = sender.send(opened);
        });
    match started {
        Ok(_) => GpuSlot::Opening(receiver),
        Err(error) => {
            let reason =
                FallbackReason::InitFailed(format!("failed to start the GPU open thread: {error}"));
            eprintln!("{}", choice_line(RenderBackend::Cpu, None, Some(&reason)));
            record_fallback(reason);
            GpuSlot::Failed
        }
    }
}

/// The chain with the helper spawn injectable, run to completion on the calling thread. Fault tests
/// fail each start without a GPU child; production runs [`open_chain`] on a worker via [`open_gpu`].
#[cfg(test)]
pub(crate) fn open_gpu_with(
    spawn: &dyn Fn(helper::GpuMode) -> Result<OpenedGpu, String>,
) -> GpuSlot {
    match open_chain(spawn) {
        Some(gpu) => GpuSlot::Ready(gpu),
        None => GpuSlot::Failed,
    }
}

/// Refuses a new helper start while `stuck` helpers killed earlier are still inside the driver. A
/// start made then would queue behind the same driver lock, and the retry after a timeout would
/// only add another stuck process.
fn refuse_while_stuck(stuck: usize) -> Result<(), String> {
    if stuck == 0 {
        Ok(())
    } else {
        Err(format!(
            "{stuck} earlier GPU helper(s) still stuck in the driver; not starting another"
        ))
    }
}

/// One hardware GL start, retried once when it only timed out. Keeps the device when it is usable
/// hardware; otherwise drops it (which kills the helper child) and returns `None` for the CPU
/// raster. Logs exactly one choice line. Pure with respect to the UI thread, so it may run on a
/// worker.
fn open_chain(spawn: &dyn Fn(helper::GpuMode) -> Result<OpenedGpu, String>) -> Option<OpenedGpu> {
    let hardware = match spawn(helper::GpuMode::Hardware) {
        // A cold driver start can outlast the startup deadline. One retry; any other failure
        // (missing library, context error) is final.
        Err(error) if error == helper::REPLY_TIMEOUT => {
            eprintln!("flamewm-render-x11: hardware GL helper was slow to start, retrying once");
            spawn(helper::GpuMode::Hardware)
        }
        result => result,
    };
    let (device, reason) = match hardware {
        Ok(gpu) => match unusable_device(gpu.device()) {
            None => {
                eprintln!(
                    "{}",
                    choice_line(RenderBackend::OpenGl, Some(gpu.device()), None)
                );
                record_ready(gpu.kind(), gpu.device());
                return Some(gpu);
            }
            Some(reason) => (Some(gpu.device().to_owned()), reason),
        },
        Err(error) => (None, FallbackReason::InitFailed(error)),
    };
    eprintln!(
        "{}",
        choice_line(RenderBackend::Cpu, device.as_deref(), Some(&reason))
    );
    record_fallback(reason);
    None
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
        if !thread.idle.request(Instant::now()) {
            return false;
        }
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
/// device. Called eagerly by [`set_render_acceleration`] and before each GPU-mode op; an unused
/// device of the current generation is left to [`release_idle_gpu`].
pub fn release_if_stale() {
    let current = GENERATION.load(Ordering::Relaxed);
    let stale = GPU.with(|cell| {
        let mut thread = cell.borrow_mut();
        if thread.generation == current {
            return None;
        }
        thread.generation = current;
        thread.idle = IdleGate::new();
        Some(std::mem::replace(&mut thread.slot, GpuSlot::Untried))
    });
    // The device is freed here, outside the thread-local borrow; the trim must follow the free.
    let released = matches!(stale, Some(GpuSlot::Ready(_)));
    drop(stale);
    if released {
        record_released();
    }
}

/// When this thread's device (or its open in flight) falls idle; `None` when it holds neither, so an
/// event loop adds no wake-up.
pub(crate) fn gpu_idle_deadline() -> Option<Instant> {
    GPU.with(|cell| {
        let thread = cell.borrow();
        thread.idle.deadline(holds_device(&thread.slot))
    })
}

/// Drops this thread's device once idle, which ends the helper child. Later ops paint on the CPU
/// until a burst of them opens a new one (see [`IdleGate`]). The reported backend is unchanged: the
/// request is still honoured on demand.
pub(crate) fn release_idle_gpu(now: Instant) {
    let idle = GPU.with(|cell| {
        let mut thread = cell.borrow_mut();
        let holding = holds_device(&thread.slot);
        thread
            .idle
            .expire(now, holding)
            .then(|| std::mem::replace(&mut thread.slot, GpuSlot::Untried))
    });
    if let Some(slot) = idle {
        // The free happens outside the thread-local borrow; the trim must follow it.
        drop(slot);
        trim_heap();
    }
}

fn holds_device(slot: &GpuSlot) -> bool {
    matches!(slot, GpuSlot::Ready(_) | GpuSlot::Opening(_))
}

pub(crate) fn gpu_blur_rgba(pixels: &mut [u8], width: u32, height: u32, radius: f32) -> bool {
    if radius < 0.5 || (width as usize) * (height as usize) < MIN_GPU_PIXELS {
        return false;
    }
    try_gpu(&mut |backend| backend.blur_rgba(pixels, width, height, radius))
}

/// Runs `ops` on the GPU only. `false` means the GPU did not run them and the frame is untouched,
/// so the caller keeps its own painter; the CPU batch is not used because its edges differ.
#[cfg(test)]
pub(crate) fn try_gpu_batch(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> bool {
    try_gpu(&mut |backend| backend.paint_batch(pixels, width, height, ops))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_helper_is_refused_only_while_an_earlier_one_is_stuck() {
        assert_eq!(refuse_while_stuck(0), Ok(()));
        let refused = refuse_while_stuck(2).unwrap_err();
        assert!(refused.starts_with("2 earlier GPU helper(s)"), "{refused}");
    }
}
