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

/// `GL_RENDERER` text used when the driver returns NULL. Never a usable device.
pub(crate) const UNKNOWN_RENDERER: &str = "unknown OpenGL ES renderer";

/// Software rasterisers (Mesa llvmpipe/softpipe/swrast, SwiftShader) run on the CPU. They are not a
/// GPU, so they are never used: the CPU path runs instead.
pub(crate) fn is_software_renderer(renderer: &str) -> bool {
    // Byte windows with ASCII case folding match the old lowercase-then-contains result
    // without allocating a copy of the renderer name on every call.
    let haystack = renderer.as_bytes();
    ["llvmpipe", "softpipe", "swrast", "swiftshader"]
        .iter()
        .any(|marker| {
            haystack
                .windows(marker.len())
                .any(|window| window.eq_ignore_ascii_case(marker.as_bytes()))
        })
}

/// Why a started hardware GL device must not be used, or `None` when it is usable. Pure: the
/// input is the `GL_RENDERER` text the helper child reported.
pub(crate) fn unusable_device(renderer: &str) -> Option<FallbackReason> {
    let name = renderer.trim();
    if name.is_empty() || name == UNKNOWN_RENDERER {
        return Some(FallbackReason::InitFailed(
            "driver reported no OpenGL ES renderer".to_owned(),
        ));
    }
    if is_software_renderer(name) {
        return Some(FallbackReason::SoftwareDevice(name.to_owned()));
    }
    None
}

/// The single line that says which backend a GPU request chose and why. Whitespace in the
/// device or reason becomes `_` so the line stays greppable.
pub(crate) fn choice_line(
    active: RenderBackend,
    device: Option<&str>,
    reason: Option<&FallbackReason>,
) -> String {
    let squash = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_whitespace() || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect()
    };
    let device = device.map_or_else(|| "none".to_owned(), squash);
    let reason = reason.map_or_else(|| "none".to_owned(), |reason| squash(&reason.to_string()));
    format!(
        "FLAMEWM_RENDER_BACKEND requested=opengl active={} device={device} reason={reason}",
        active.as_setting()
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_rasterisers_are_recognised_in_any_case() {
        for renderer in [
            "llvmpipe (LLVM 17.0.6, 256 bits)",
            "softpipe",
            "SWRast",
            "SwiftShader Device (Subzero)",
            "Mesa SwiftShader",
        ] {
            assert!(is_software_renderer(renderer), "{renderer}");
        }
    }

    #[test]
    fn real_drivers_are_not_software() {
        for renderer in [
            "NVIDIA GeForce RTX 3050 Ti Laptop GPU/PCIe/SSE2",
            "Mesa Intel(R) Graphics (TGL GT2)",
            "Mali-G78",
            "Adreno (TM) 650",
        ] {
            assert!(!is_software_renderer(renderer), "{renderer}");
            assert_eq!(unusable_device(renderer), None, "{renderer}");
        }
    }

    #[test]
    fn missing_or_unknown_renderer_is_an_init_failure() {
        for renderer in ["", "   ", UNKNOWN_RENDERER] {
            assert!(
                matches!(
                    unusable_device(renderer),
                    Some(FallbackReason::InitFailed(_))
                ),
                "{renderer:?}"
            );
        }
    }

    #[test]
    fn software_renderer_is_rejected_with_its_name() {
        assert_eq!(
            unusable_device("llvmpipe (LLVM 17.0.6, 256 bits)"),
            Some(FallbackReason::SoftwareDevice(
                "llvmpipe (LLVM 17.0.6, 256 bits)".to_owned()
            ))
        );
    }

    #[test]
    fn choice_line_names_the_active_backend_and_the_reason() {
        assert_eq!(
            choice_line(RenderBackend::OpenGl, Some("Mesa Intel(R) TGL"), None),
            "FLAMEWM_RENDER_BACKEND requested=opengl active=opengl device=Mesa_Intel(R)_TGL reason=none"
        );
        let reason = FallbackReason::SoftwareDevice("llvmpipe 17".to_owned());
        assert_eq!(
            choice_line(RenderBackend::Cpu, Some("llvmpipe 17"), Some(&reason)),
            "FLAMEWM_RENDER_BACKEND requested=opengl active=cpu device=llvmpipe_17 reason=software_GL_renderer_llvmpipe_17"
        );
        assert_eq!(
            choice_line(
                RenderBackend::Cpu,
                None,
                Some(&FallbackReason::InitFailed("no libEGL".to_owned()))
            ),
            "FLAMEWM_RENDER_BACKEND requested=opengl active=cpu device=none reason=no_libEGL"
        );
    }
}
