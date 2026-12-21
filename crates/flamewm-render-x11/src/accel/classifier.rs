//! Backend selection: the saved acceleration request, the `FLAMEWM_GPU` override, and the
//! software-renderer marker used by the device fallback chain.

use super::*;

/// Environment override for the saved setting: `FLAMEWM_GPU=0` forces the CPU path (the opt-out),
/// `FLAMEWM_GPU=1` forces the GPU path. Any other value is ignored.
pub const GPU_ENV: &str = "FLAMEWM_GPU";

pub(crate) fn apply_env_override(mode: RenderAcceleration) -> RenderAcceleration {
    resolve_env_override(std::env::var(GPU_ENV).ok().as_deref(), mode)
}

pub(crate) fn resolve_env_override(
    value: Option<&str>,
    mode: RenderAcceleration,
) -> RenderAcceleration {
    match value.map(str::trim) {
        Some("0") => RenderAcceleration::Cpu,
        Some("1") => RenderAcceleration::Gpu,
        _ => mode,
    }
}

/// Software GL drivers (llvmpipe/softpipe/swrast) are the second fallback stage, not a hard stop.
pub(crate) fn is_software_renderer(renderer: &str) -> bool {
    // Byte windows with ASCII case folding match the old lowercase-then-contains result
    // without allocating a copy of the renderer name on every call.
    let haystack = renderer.as_bytes();
    ["llvmpipe", "softpipe", "swrast"].iter().any(|marker| {
        haystack
            .windows(marker.len())
            .any(|window| window.eq_ignore_ascii_case(marker.as_bytes()))
    })
}

/// Applies the requested acceleration. An effective change starts a new generation, which
/// invalidates every thread's slot; the calling thread releases its slot now.
pub fn set_render_acceleration(mode: RenderAcceleration) {
    let mode = apply_env_override(mode);
    let previous = REQUESTED.swap(mode as u8, Ordering::Relaxed);
    if previous == mode as u8 {
        return;
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
    let before = if previous == RenderAcceleration::Gpu as u8 {
        RenderAcceleration::Gpu
    } else {
        RenderAcceleration::Cpu
    };
    eprintln!(
        "flamewm-render-x11: render acceleration: {} -> {}",
        before.as_setting(),
        mode.as_setting()
    );
    release_if_stale();
}

#[must_use]
pub fn render_acceleration() -> RenderAcceleration {
    if REQUESTED.load(Ordering::Relaxed) == RenderAcceleration::Gpu as u8 {
        RenderAcceleration::Gpu
    } else {
        RenderAcceleration::Cpu
    }
}
