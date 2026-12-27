use super::*;

/// Adds `FLAMEWM_RENDER_FONT_FILES` to the process-wide fontconfig config. Every `XftBackend`
/// calls this, and each call would re-add the files and rebuild the whole font set, so the first
/// result is cached and returned unchanged to later backends.
pub(super) unsafe fn register_application_fonts(api: FontconfigApi) -> Result<(), String> {
    static REGISTERED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            // SAFETY: the caller's contract on `api` (see `XftBackend::new`) holds for this call.
            unsafe { register_into_current_config(api) }
        })
        .clone()
}

unsafe fn register_into_current_config(api: FontconfigApi) -> Result<(), String> {
    let Some(value) = env::var_os("FLAMEWM_RENDER_FONT_FILES") else {
        return Ok(());
    };
    // SAFETY: the config pointer is returned by fontconfig itself; NULL is rejected above.
    let config = unsafe { (api.config_get_current)() };
    if config.is_null() {
        return Err("FcConfigGetCurrent returned NULL".to_string());
    }
    let mut added = 0usize;
    for path in env::split_paths(&value) {
        // One bad entry must not disable Xft for every other font: log it and keep the rest.
        if !path.is_file() {
            eprintln!(
                "FLAMEWM_RENDER_FONT_FILES skipped missing entry: {}",
                path.display()
            );
            continue;
        }
        let Ok(bytes) = path_bytes(&path) else {
            eprintln!(
                "FLAMEWM_RENDER_FONT_FILES skipped non-UTF-8 entry: {}",
                path.display()
            );
            continue;
        };
        let Ok(c_path) = CString::new(bytes) else {
            eprintln!(
                "FLAMEWM_RENDER_FONT_FILES skipped entry with NUL: {}",
                path.display()
            );
            continue;
        };
        // SAFETY: `config` is non-NULL per the check above; `c_path` stays alive
        // for the call. A zero return means fontconfig rejected the file.
        if unsafe { (api.config_app_font_add_file)(config, c_path.as_ptr() as *const c_uchar) } == 0
        {
            eprintln!(
                "FLAMEWM_RENDER_FONT_FILES skipped entry fontconfig rejected: {}",
                path.display()
            );
            continue;
        }
        added += 1;
    }
    // SAFETY: `config` is the non-NULL fontconfig handle checked above.
    if added > 0 && unsafe { (api.config_build_fonts)(config) } == 0 {
        return Err("FcConfigBuildFonts failed after adding application fonts".to_string());
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn path_bytes(path: &Path) -> Result<Vec<u8>, String> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(not(unix))]
pub(super) fn path_bytes(path: &Path) -> Result<Vec<u8>, String> {
    path.to_str()
        .map(|value| value.as_bytes().to_vec())
        .ok_or_else(|| format!("font path is not UTF-8: {}", path.display()))
}

pub(super) fn normalize_weight(weight: u16) -> u16 {
    match weight {
        0..=450 => 400,
        451..=550 => 500,
        551..=650 => 600,
        _ => 700,
    }
}

/// Runs `f` with layout widths measured by `xft` (`XftTextExtentsUtf8` at the requested weight).
/// With no Xft backend, layout falls back to the render-core model. Advances are cached per text,
/// size and weight in the backend, so repeated prefixes during wrapping and relayout do not issue
/// a second server round trip. The backend's measure epoch keys the render-core layout cache, so
/// layouts persist across frames until the backend's fonts or scale change.
///
/// Paint opens Xft at the device size `round(size * scale)`, so widths are measured at that same
/// size and divided by `scale`, keeping layout in logical units. `scale` also keys the epoch.
pub(crate) fn scoped_text_measure<R>(
    xft: Option<&mut XftBackend>,
    scale: f32,
    f: impl FnOnce() -> R,
) -> R {
    match xft {
        None => f(),
        Some(backend) => {
            let epoch =
                (backend.measure_epoch() & 0xFFFF_FFFF) | (u64::from(scale.to_bits()) << 32);
            let cell = std::cell::RefCell::new(backend);
            let measure = |text: &str, family: Option<&str>, size: f32, weight: u16| {
                // SAFETY: the backend's display, fonts and draw surface live as long as the
                // surface, and `f` runs strictly inside this scope.
                unsafe {
                    cell.borrow_mut()
                        .measure_text_in(family, (size * scale).round(), weight, text)
                        .0
                        / scale
                }
            };
            flamewm_render_core::text_layout::with_measure_epoch(epoch, &measure, f)
        }
    }
}

thread_local! {
    /// Per-thread Xft measurer for the process-wide default; opened on first measure, closed on
    /// thread exit. `None` when the display or Xft cannot open (the estimate is used then).
    static DEFAULT_XFT: std::cell::OnceCell<Option<DefaultXft>> = const { std::cell::OnceCell::new() };
}

/// Root-window measurer owned by one thread. Its display is never shared across threads.
pub(super) struct DefaultXft {
    pub(super) backend: std::cell::RefCell<Option<XftBackend>>,
    pub(super) display: *mut Display,
}

impl DefaultXft {
    pub(super) fn measure(&self, family: Option<&str>, size: f32, weight: u16, text: &str) -> f32 {
        match self.backend.borrow_mut().as_mut() {
            // SAFETY: `backend` was built on `display`, which stays open until `Drop`.
            Some(backend) => unsafe { backend.measure_text_in(family, size, weight, text).0 },
            None => xft_measure_estimate(text, size).0,
        }
    }
}

impl Drop for DefaultXft {
    fn drop(&mut self) {
        if let Some(mut backend) = self.backend.get_mut().take() {
            // SAFETY: the display is still open; this frees the backend's Xft handles first.
            unsafe { backend.release_resources() };
            // shortcut: libXft/libXrender register Xlib close hooks that run inside XCloseDisplay,
            // so the backend's dlopen handles are leaked (once per thread exit); revisit when the
            // Xft symbols are linked directly or the hooks are unregistered before unload.
            std::mem::forget(backend);
        }
        // SAFETY: `display` was opened by `open_default_xft` on this thread and is closed once.
        unsafe { XCloseDisplay(self.display) };
    }
}

pub(super) fn open_default_xft() -> Option<DefaultXft> {
    // SAFETY: a NULL name opens `$DISPLAY`; each handle is checked before use and the root
    // window, visual and colormap belong to that display for its lifetime.
    unsafe {
        let display = XOpenDisplay(ptr::null());
        if display.is_null() {
            return None;
        }
        let screen = XDefaultScreen(display);
        let root = XRootWindow(display, screen);
        let visual = XDefaultVisual(display, screen);
        let colormap = XDefaultColormap(display, screen);
        match XftBackend::new(display, screen, root, visual, colormap) {
            Ok(backend) => Some(DefaultXft {
                backend: std::cell::RefCell::new(Some(backend)),
                display,
            }),
            Err(error) => {
                eprintln!(
                    "flamewm-render-x11: Xft font backend unavailable: {error}; using width estimate; blast_radius=works:text-layout|degraded:type-metrics"
                );
                XCloseDisplay(display);
                None
            }
        }
    }
}

pub(super) fn default_text_measure(
    text: &str,
    family: Option<&str>,
    size: f32,
    weight: u16,
) -> f32 {
    DEFAULT_XFT.with(|cell| {
        let xft = cell.get_or_init(|| {
            // Only the first layout on each thread opens a display and an Xft backend.
            let _span = flamewm_profiler::start("xft.default_open");
            open_default_xft()
        });
        match xft {
            Some(xft) => xft.measure(family, size, weight, text),
            None => xft_measure_estimate(text, size).0,
        }
    })
}

/// Installs Xft as the process-wide layout measure, so layout outside a scoped measure matches
/// the X11 paint. Each thread opens its own display lazily. First install wins.
pub fn install_default_layout_measure() -> bool {
    static MEASURE: fn(&str, Option<&str>, f32, u16) -> f32 = default_text_measure;
    flamewm_render_core::text_layout::set_default_measure(&MEASURE)
}

/// Pure estimate backing [`XftBackend::measure_text`]: 0.58em per char,
/// 1.30em line height. Shared so the fallback path is unit-testable.
pub(crate) fn xft_measure_estimate(text: &str, size: f32) -> (f32, f32) {
    let height = (size.max(1.0) * 1.30).round();
    ((text.chars().count() as f32 * size * 0.58).round(), height)
}

/// Straight-alpha `Color` -> 16-bit XRender color triple used by
/// `XftColorAllocValue`. Pure so the alpha expansion is unit-testable.
pub(crate) fn xrender_color_for(color: Color) -> (u16, u16, u16, u16) {
    (
        u16::from(color.r) * 257,
        u16::from(color.g) * 257,
        u16::from(color.b) * 257,
        u16::from(color.a) * 257,
    )
}
