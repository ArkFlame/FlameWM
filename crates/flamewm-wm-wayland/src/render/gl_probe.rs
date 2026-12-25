use smithay::backend::renderer::glow::GlowRenderer;

/// True for Mesa's CPU rasterizers: GLES works but nothing is hardware accelerated.
pub fn is_software_renderer(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software rasterizer"]
        .iter()
        .any(|soft| lower.contains(soft))
}

/// Set once a driver refuses `EGL_BUFFER_AGE_EXT`: every later frame repaints in full.
pub(super) static BUFFER_AGE_REFUSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Set after the first successful submit, when the window surface is bound and presented.
pub(super) static FIRST_FRAME_SUBMITTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Set from the one post-present buffer-age query when the nested winit surface answers with a
/// real age. A positive answer proves the EGL surface supports both `EGL_EXT_buffer_age` and a
/// damage-based swap, so a cursor-only frame can report only the cursor rectangles. A refusal
/// (or age 0, which smithay also returns when damage swaps are unavailable) leaves this clear and
/// the full-repaint fallback in force.
pub(super) static WINIT_DAMAGE_SWAP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Guards the post-present probe so a driver that refuses the query is never asked twice.
static WINIT_PROBE_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record the single post-present buffer-age answer. Later frames read [`WINIT_DAMAGE_SWAP`]
/// directly, so the EGL query is never repeated on a driver that refused it.
pub(super) fn note_winit_buffer_age(age: Option<usize>) {
    if WINIT_PROBE_DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    WINIT_DAMAGE_SWAP.store(
        age.is_some_and(|age| age > 0),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Whether the buffer-age query may run: only once a frame was submitted and no driver refused it.
pub(crate) const fn buffer_age_probe_allowed(first_frame_submitted: bool, refused: bool) -> bool {
    first_frame_submitted && !refused
}

/// How a pointer-only change reaches the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorPath {
    /// The cursor sits on the DRM hardware cursor plane: nothing is composited for it. Unchanged.
    Hardware,
    /// Software cursor, pointer-only change, primary is direct-scanout: damage only the old and new
    /// cursor rectangles as a cursor-slice overlay. No scene rebuild and no new primary buffer.
    OverlayDamage,
    /// Anything else (scene changed, or a composited primary): the existing path, unchanged.
    Unchanged,
}

/// Decide the cursor path for one frame. The hardware plane always wins, so its behaviour is
/// untouched; the overlay path needs a pointer-only frame over a direct-scanout primary.
pub(crate) const fn cursor_path(
    scene_dirty: bool,
    hardware_cursor: bool,
    direct_scanout: bool,
) -> CursorPath {
    if hardware_cursor {
        CursorPath::Hardware
    } else if !scene_dirty && direct_scanout {
        CursorPath::OverlayDamage
    } else {
        CursorPath::Unchanged
    }
}

/// Age handed to the damage tracker for one nested frame. A cursor-only frame (no scene rebuild,
/// no dump, no lock, no colour/magnifier composite) on a damage-capable swap uses 1, which makes
/// smithay report the moved cursor's old and new rectangles only. Every other frame keeps the
/// caller's real or fallback age. The caller derives `cursor_only_inputs` from [`cursor_path`]:
/// it is `CursorPath::OverlayDamage` with `damage_swap` as the direct-scanout input.
pub(crate) const fn frame_age(
    cursor_only_inputs: bool,
    damage_swap: bool,
    fallback_age: usize,
) -> usize {
    if cursor_only_inputs && damage_swap {
        1
    } else {
        fallback_age
    }
}

/// Whether the buffer-age probe is skipped from the start: a software renderer never answers it.
pub fn buffer_age_unsupported(renderer_name: &str) -> bool {
    is_software_renderer(renderer_name)
}

/// Whether the buffer-age probe is skipped from the start on this backend. The nested winit EGL
/// surface answers `EGL_BAD_SURFACE` to `BUFFER_AGE` on real Intel GL too (reproduced on
/// `Mesa Intel(R) UHD Graphics (TGL GT1)`, one ERROR per first redraw), so nested sessions always
/// repaint in full: age 0 is the always-correct fallback.
pub fn buffer_age_unsupported_on(backend: &str, renderer_name: &str) -> bool {
    backend == "winit" || buffer_age_unsupported(renderer_name)
}

/// Logs the real GL driver once, so "gles" is never mistaken for hardware acceleration.
#[allow(unsafe_code)] // glGetString is a read-only query on the current context.
pub fn log_gl_renderer(renderer: &mut GlowRenderer, backend: &str) {
    use smithay::reexports::glow::HasContext;
    let name = renderer
        .with_context(|gl| unsafe { gl.get_parameter_string(smithay::reexports::glow::RENDERER) })
        .unwrap_or_else(|_| "unknown".to_owned());
    let class = if is_software_renderer(&name) {
        "software"
    } else {
        "hardware"
    };
    if buffer_age_unsupported_on(backend, &name) {
        BUFFER_AGE_REFUSED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    flamewm_api::diag_eprintln!(
        "FLAMEWM_GL_RENDERER backend={backend} renderer=\"{name}\" class={class}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_path_table() {
        assert_eq!(cursor_path(false, false, true), CursorPath::OverlayDamage);
        assert_eq!(cursor_path(true, false, true), CursorPath::Unchanged);
        assert_eq!(cursor_path(false, false, false), CursorPath::Unchanged);
        assert_eq!(cursor_path(true, false, false), CursorPath::Unchanged);
        // The hardware plane wins regardless of the other inputs.
        for scene in [false, true] {
            for scanout in [false, true] {
                assert_eq!(cursor_path(scene, true, scanout), CursorPath::Hardware);
            }
        }
    }

    #[test]
    fn overlay_path_drives_age_one_only_with_damage_swap() {
        let overlay = cursor_path(false, false, true) == CursorPath::OverlayDamage;
        assert_eq!(frame_age(overlay, true, 0), 1);
        assert_eq!(frame_age(overlay, false, 2), 2);
        let scene = cursor_path(true, false, true) == CursorPath::OverlayDamage;
        assert_eq!(frame_age(scene, true, 2), 2);
    }

    #[test]
    fn buffer_age_probe_needs_a_submitted_frame_and_no_refusal() {
        assert!(buffer_age_probe_allowed(true, false));
        assert!(!buffer_age_probe_allowed(false, false));
        assert!(!buffer_age_probe_allowed(true, true));
    }
}
