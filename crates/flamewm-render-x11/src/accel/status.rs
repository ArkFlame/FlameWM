//! Shared acceleration status and the single-line fallback record emitted for each GPU stage.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccelerationStatus {
    pub requested: RenderAcceleration,
    pub gpu_renderer: Option<String>,
    pub gpu_error: Option<String>,
}

pub(crate) static REQUESTED: AtomicU8 = AtomicU8::new(0);
pub(crate) static STATUS: Mutex<RenderBackendStatus> = Mutex::new(RenderBackendStatus {
    requested: RenderBackend::Cpu,
    active: RenderBackend::Cpu,
    device: None,
    fallback: None,
});
pub(crate) static PROBE: Mutex<Option<Result<String, String>>> = Mutex::new(None);

/// What the process runs now. `requested` is the acceleration setting mapped to a backend.
#[must_use]
pub fn render_backend_status() -> RenderBackendStatus {
    let mut status = STATUS
        .lock()
        .map(|status| status.clone())
        .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
    status.requested = match render_acceleration() {
        RenderAcceleration::Gpu => RenderBackend::OpenGl,
        RenderAcceleration::Cpu => RenderBackend::Cpu,
    };
    status
}

/// Kept for `flamewm-ui-x11` and the WM until no caller is left; use [`render_backend_status`].
#[must_use]
pub fn render_acceleration_status() -> AccelerationStatus {
    let status = render_backend_status();
    AccelerationStatus {
        requested: render_acceleration(),
        gpu_renderer: status.device,
        gpu_error: status.fallback.map(|reason| reason.to_string()),
    }
}

pub fn probe_gpu_renderer() -> Result<String, String> {
    let mut cached = PROBE
        .lock()
        .map_err(|_| "GPU probe state is poisoned".to_owned())?;
    cached
        .get_or_insert_with(|| gles::GpuBlur::new().map(|gpu| gpu.device().to_owned()))
        .clone()
}

pub(crate) fn record_ready(kind: RenderBackend, device: &str) {
    if let Ok(mut status) = STATUS.lock() {
        status.active = kind;
        status.device = Some(device.to_owned());
        status.fallback = None;
    }
}

pub(crate) fn record_released() {
    if let Ok(mut status) = STATUS.lock() {
        status.active = RenderBackend::Cpu;
        status.device = None;
    }
    trim_heap();
}

/// Returns freed driver-side heap pages to the OS. glibc keeps them mapped otherwise.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn trim_heap() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    // SAFETY: malloc_trim takes a pad size and no pointers; it only releases unused heap memory.
    unsafe {
        malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) fn trim_heap() {}

pub(crate) fn record_fallback(reason: FallbackReason) {
    if let Ok(mut status) = STATUS.lock() {
        status.active = RenderBackend::Cpu;
        status.device = None;
        status.fallback = Some(reason);
    }
}

/// The single greppable line emitted for a failed GPU init stage: stage, concrete cause and what
/// still works afterwards. Kept pure so a fault test can assert its exact shape.
pub(crate) fn gpu_failure_line(stage: &str, cause: &str, blast_radius: &str) -> String {
    format!(
        "FLAMEWM-GPU-FALLBACK stage={stage} status=fail cause={cause} blast_radius={blast_radius}"
    )
}

/// Emits one failure record for a GPU init stage.
pub(crate) fn gpu_failure_record(stage: &str, cause: &str, blast_radius: &str) {
    eprintln!("{}", gpu_failure_line(stage, cause, blast_radius));
}

/// CPU mode skips the GL chain before any probe, so a default session needs one explicit record too.
pub(crate) static CPU_SKIP_RECORDED: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
thread_local! {
    /// Counts CPU-skip records on this thread so the fault test can assert exactly one line.
    pub(crate) static CPU_SKIP_RECORDS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn record_cpu_skip_once() {
    if CPU_SKIP_RECORDED.swap(1, Ordering::Relaxed) == 0 {
        #[cfg(test)]
        CPU_SKIP_RECORDS.with(|records| records.set(records.get() + 1));
        eprintln!(
            "FLAMEWM-GPU-FALLBACK stage=cpu-default status=skip cause=render-acceleration-cpu blast_radius=works:cpu-raster|degraded:hardware-gl,software-gl"
        );
    }
}

/// Records a usable software-GL device: the GPU path is active, but the fallback reason records
/// why it is not hardware acceleration.
pub(crate) fn record_software(kind: RenderBackend, device: &str) {
    if let Ok(mut status) = STATUS.lock() {
        status.active = kind;
        status.device = Some(device.to_owned());
        status.fallback = Some(FallbackReason::SoftwareDevice(device.to_owned()));
    }
}
