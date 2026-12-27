use super::*;
use std::cell::Cell;

/// Root property on which the desktop surface publishes its presented frame for in-process readers:
/// `CARDINAL[6]` = backbuffer pixmap, window root `x`, `y` (two's complement), `width`, `height`,
/// present serial. The pixmap holds what the desktop shows, so readers sample it without reading
/// the root. It is rewritten when the presented framebuffer identity changes (new pixmap, origin
/// or size); an in-place regional repaint keeps the serial because readers compose from the live
/// pixmap and detect content changes by pixel hash. Deleted when the desktop surface goes away.
pub const DESKTOP_FRAME_PROPERTY: &str = "_FLAMEWM_DESKTOP_FRAME";

/// Root property on which the WM lists the frames it redirects automatically through Composite
/// (`WINDOW[]`, bottom to top). Their contents stay valid off screen even where other windows
/// cover them, so translucent app windows compose what lies behind them from these pixmaps.
/// Absent when the WM does not redirect (no Composite, or a compositing manager runs).
pub const REDIRECTED_FRAMES_PROPERTY: &str = "_FLAMEWM_REDIRECTED_FRAMES";

/// A desktop frame read back from [`DESKTOP_FRAME_PROPERTY`]: the pixmap and its window's root
/// origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DesktopFrame {
    pub(crate) pixmap: Pixmap,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// Parses the [`DESKTOP_FRAME_PROPERTY`] words; `None` when malformed.
pub(super) fn desktop_frame_from_words(words: &[u32]) -> Option<DesktopFrame> {
    let [pixmap, x, y, width, height, _serial] = *words else {
        return None;
    };
    (pixmap != 0 && width > 0 && height > 0).then_some(DesktopFrame {
        pixmap: Pixmap::from(pixmap),
        x: x as i32,
        y: y as i32,
    })
}

/// The desktop frame currently published on the root of `display`; `None` without a desktop.
///
/// # Safety
///
/// `display` must be live.
pub(crate) unsafe fn published_desktop_frame(display: *mut Display) -> Option<DesktopFrame> {
    // SAFETY: live display per the contract.
    desktop_frame_from_words(&unsafe { root_cardinals(display, DESKTOP_FRAME_PROPERTY, 6) })
}

/// Interns [`DESKTOP_FRAME_PROPERTY`] without creating it; `0` while nothing publishes it yet.
///
/// # Safety
///
/// `display` must be live.
pub(crate) unsafe fn intern_desktop_frame_atom(display: *mut Display) -> Atom {
    let Ok(name) = std::ffi::CString::new(DESKTOP_FRAME_PROPERTY) else {
        return 0;
    };
    // SAFETY: live display per the contract; `only_if_exists` keeps the lookup from creating it.
    unsafe { XInternAtom(display, name.as_ptr(), 1) }
}

/// The published desktop frame as last read from the root, plus the property's atom. A read
/// hits the server only after an invalidation: a PropertyNotify on the atom
/// ([`Self::is_desktop_atom`]) or a scene reset. An absent property is cached too, since
/// publishing it sends that notify. Nothing is cached while the atom does not exist, so the
/// first publish is always read.
#[derive(Default)]
pub(crate) struct DesktopFrameCache {
    /// `0` until the atom exists on the server.
    atom: Cell<Atom>,
    /// Outer `None`: unknown, read again. Inner `None`: the property is absent.
    frame: Cell<Option<Option<DesktopFrame>>>,
}

impl DesktopFrameCache {
    /// Forgets the frame; the next [`Self::get`] reads the root again. The atom is kept.
    pub(crate) fn invalidate(&self) {
        self.frame.set(None);
    }

    /// Whether `atom` is the desktop frame property, once this cache has resolved its atom.
    pub(crate) fn is_desktop_atom(&self, atom: Atom) -> bool {
        atom != 0 && atom == self.atom.get()
    }

    /// The published desktop frame: the cached value, or a fresh read that is kept.
    ///
    /// # Safety
    ///
    /// `display` must be live.
    pub(crate) unsafe fn get(&self, display: *mut Display) -> Option<DesktopFrame> {
        cached_frame(&self.frame, || {
            if self.atom.get() == 0 {
                // SAFETY: live display per the contract.
                self.atom.set(unsafe { intern_desktop_frame_atom(display) });
            }
            let atom = self.atom.get();
            // SAFETY: live display per the contract; `atom` is interned on it.
            (atom != 0).then(|| {
                desktop_frame_from_words(&unsafe { root_cardinals_by_atom(display, atom, 6) })
            })
        })
    }
}

/// The value in `slot` when known, else the result of `read`, which is stored. `read` returns
/// `None` when it could not resolve the property; that result is not stored.
fn cached_frame(
    slot: &Cell<Option<Option<DesktopFrame>>>,
    read: impl FnOnce() -> Option<Option<DesktopFrame>>,
) -> Option<DesktopFrame> {
    if let Some(frame) = slot.get() {
        return frame;
    }
    let frame = read()?;
    slot.set(Some(frame));
    frame
}

/// Root property on which the WM publishes the wallpaper layout the desktop draws:
/// `CARDINAL[4n]` = `x`, `y` (two's complement), `width`, `height` per output in root coordinates.
/// Empty or absent means one wallpaper over the whole root (a single output or `shareWallpaper`).
pub const WALLPAPER_OUTPUTS_PROPERTY: &str = "_FLAMEWM_WALLPAPER_OUTPUTS";

/// Most outputs read from [`WALLPAPER_OUTPUTS_PROPERTY`].
pub(super) const WALLPAPER_OUTPUTS_MAX: usize = 16;

/// Parses [`WALLPAPER_OUTPUTS_PROPERTY`] words; empty rects and a trailing partial rect are
/// dropped.
pub(super) fn wallpaper_outputs_from_words(words: &[u32]) -> Vec<(i32, i32, u32, u32)> {
    words
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|rect| rect[2] > 0 && rect[3] > 0)
        .map(|rect| (rect[0] as i32, rect[1] as i32, rect[2], rect[3]))
        .collect()
}

/// The wallpaper layout the WM published on the root of `display`; empty means one wallpaper
/// over the root.
///
/// # Safety
///
/// `display` must be live.
pub(crate) unsafe fn published_wallpaper_outputs(
    display: *mut Display,
) -> Vec<(i32, i32, u32, u32)> {
    // SAFETY: live display per the contract.
    wallpaper_outputs_from_words(&unsafe {
        root_cardinals(
            display,
            WALLPAPER_OUTPUTS_PROPERTY,
            WALLPAPER_OUTPUTS_MAX * 4,
        )
    })
}

/// Up to `max_words` format-32 `CARDINAL` words of the root property `name`; empty when absent.
///
/// # Safety
///
/// `display` must be live.
pub(super) unsafe fn root_cardinals(
    display: *mut Display,
    name: &str,
    max_words: usize,
) -> Vec<u32> {
    let Ok(name) = std::ffi::CString::new(name) else {
        return Vec::new();
    };
    // SAFETY: live display per the contract; `only_if_exists` keeps the lookup from creating it.
    let atom = unsafe { XInternAtom(display, name.as_ptr(), 1) };
    if atom == 0 {
        return Vec::new();
    }
    // SAFETY: live display per the contract; `atom` was just interned on it.
    unsafe { root_cardinals_by_atom(display, atom, max_words) }
}

/// [`root_cardinals`] for an atom already interned on `display`.
///
/// # Safety
///
/// `display` must be live and `atom` must be interned on it.
unsafe fn root_cardinals_by_atom(display: *mut Display, atom: Atom, max_words: usize) -> Vec<u32> {
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    let (mut actual_type, mut actual_format, mut items, mut after) = (0, 0, 0, 0);
    let mut data: *mut u8 = std::ptr::null_mut();
    // SAFETY: all out-pointers reference live locals; Xlib allocates `data`, freed below.
    let status = unsafe {
        crate::xlib_ext::XGetWindowProperty(
            display,
            root,
            atom,
            0,
            max_words as _,
            0,
            XA_CARDINAL,
            &mut actual_type,
            &mut actual_format,
            &mut items,
            &mut after,
            &mut data,
        )
    };
    if status != 0 || data.is_null() {
        // A failed request can still hand back an allocated buffer; free it like the
        // success path so an X error never leaks server-side property storage.
        if !data.is_null() {
            unsafe { XFree(data.cast()) };
        }
        return Vec::new();
    }
    let words: Vec<u32> = if actual_format == 32 {
        // SAFETY: format-32 properties come back as `items` C longs at `data`.
        unsafe {
            std::slice::from_raw_parts(data.cast::<std::os::raw::c_long>(), items as usize)
                .iter()
                .map(|&word| word as u32)
                .collect()
        }
    } else {
        Vec::new()
    };
    unsafe { XFree(data.cast()) };
    words
}

/// Flat colour of the layer when the wallpaper cannot be decoded (the desktop's solid default).
pub(super) const DESKTOP_FALLBACK_RGB: [u8; 3] = [0x23, 0x26, 0x29];

/// Idle time after which [`DesktopLayer::release_idle_source`] drops the composed wallpaper.
pub const DESKTOP_SOURCE_IDLE: std::time::Duration = std::time::Duration::from_secs(30);

/// Identity of a wallpaper file: byte length, modification time and the device, inode and change
/// time the decode cache keys on, read from one metadata call.
type FileStamp = (u64, u128, (u64, u64, i128));

/// What a [`ComposedSource`] was composed from.
#[derive(Debug)]
struct ComposedKey {
    file: FileStamp,
    fit: flamewm_image_core::wallpaper::WallpaperFit,
    root: (u32, u32),
    outputs: Vec<(i32, i32, u32, u32)>,
}

impl ComposedKey {
    /// Whether the same file, fit, root and output layout produced this composition.
    fn matches(&self, other: &Self) -> bool {
        self.file == other.file
            && self.fit == other.fit
            && self.root == other.root
            && self.outputs == other.outputs
    }
}

/// The wallpaper composed over the whole root as the desktop lays it out: the single source every
/// small-blur crop cuts from. Released when the key changes or it sits unused for
/// [`DESKTOP_SOURCE_IDLE`].
#[derive(Debug)]
struct ComposedSource {
    key: ComposedKey,
    image: flamewm_image_core::RgbaImage,
    used: std::time::Instant,
}

/// One process's handle on the desktop layer that popups and panels blend over. Blurs that the
/// canvas stores downscaled share [`desktop_canvas`] (one small canvas, cached on disk). Smaller
/// blurs and unblurred crops cut their pixels from one root-sized [`ComposedSource`], held so that
/// popups and docks do not reread the wallpaper on every request; it is dropped when the wallpaper
/// or layout changes and after an idle period (see [`DesktopLayer::release_idle_source`]).
#[derive(Debug)]
pub struct DesktopLayer {
    source: DesktopSource,
    canvas: Option<(CanvasLayout, Option<BlurredCanvas>)>,
    composed: Option<ComposedSource>,
    /// Crop buffers reused by every repaint that samples the canvas.
    scratch: CropScratch,
}

/// Root size, output layout and blur a [`DesktopLayer`] canvas was built for.
pub(super) type CanvasLayout = ((u32, u32), Vec<(i32, i32, u32, u32)>, u8);

impl DesktopLayer {
    #[must_use]
    pub fn new(source: DesktopSource) -> Self {
        Self {
            source,
            canvas: None,
            composed: None,
            scratch: CropScratch::default(),
        }
    }

    /// Drops the composed wallpaper once it has gone unused for `idle` as of `now`; returns whether
    /// it did. The next small-blur crop composes it again from the same file.
    pub fn release_idle_source(
        &mut self,
        now: std::time::Instant,
        idle: std::time::Duration,
    ) -> bool {
        let idle_long_enough = self
            .composed
            .as_ref()
            .is_some_and(|held| now.saturating_duration_since(held.used) >= idle);
        if idle_long_enough {
            self.composed = None;
        }
        idle_long_enough
    }

    /// When [`Self::release_idle_source`] with `idle` will next drop the composed wallpaper; `None`
    /// while none is held, so an idle layer asks the loop for no wake-up.
    #[must_use]
    pub fn idle_release_deadline(&self, idle: std::time::Duration) -> Option<std::time::Instant> {
        self.composed
            .as_ref()
            .and_then(|held| held.used.checked_add(idle))
    }

    #[must_use]
    pub fn source(&self) -> &DesktopSource {
        &self.source
    }

    /// Opaque ARGB32 words of the layer under the root-space `rect`, blurred as a surface at
    /// `opacity_percent` and `blur_percent` would be, with the wallpaper laid out over `outputs`
    /// like the desktop draws it. A solid or undecodable wallpaper is flat.
    pub fn crop(
        &mut self,
        root: (u32, u32),
        outputs: &[(i32, i32, u32, u32)],
        rect: (i32, i32, u32, u32),
        opacity_percent: u8,
        blur_percent: u8,
    ) -> Vec<u32> {
        let (x, y, width, height) = rect;
        let flat = |rgb: [u8; 3]| vec![opaque_word(rgb); width as usize * height as usize];
        let (path, fit) = match &self.source {
            DesktopSource::Solid(rgb) => return flat(*rgb),
            DesktopSource::Image { path, fit } => (path, *fit),
        };
        let radius = blur_radius_px(opacity_percent, blur_percent);
        if radius < 2.0 * BLUR_DOWNSCALE as f32 {
            let region = if outputs_within_root(root, outputs) {
                match file_stamp(path) {
                    Some(file) => {
                        let key = ComposedKey {
                            file,
                            fit,
                            root,
                            outputs: outputs.to_vec(),
                        };
                        composed_slot(&mut self.composed, key, std::time::Instant::now(), || {
                            load_composition(path, root, outputs, fit)
                        })
                        .and_then(|composed| {
                            region_from_composition(composed, outputs.is_empty(), rect)
                        })
                    }
                    None => {
                        self.composed = None;
                        None
                    }
                }
            } else {
                // An output reaching past the root paints pixels the root composition lacks, so
                // those layouts compose the request directly.
                flamewm_image_core::wallpaper::decode_file(path)
                    .ok()
                    .and_then(|natural| {
                        flamewm_image_core::wallpaper::compose_outputs_region(
                            &natural, root, outputs, fit, rect,
                        )
                    })
                    .map(|region| region.pixels)
            };
            return region.map_or_else(
                || flat(DESKTOP_FALLBACK_RGB),
                |region| blurred_argb_words(width, height, region, opacity_percent, blur_percent),
            );
        }
        if self
            .canvas
            .as_ref()
            .is_none_or(|((size, layout, blur), _)| {
                (*size, layout.as_slice(), *blur) != (root, outputs, blur_percent)
            })
        {
            let canvas = desktop_canvas(path, fit, outputs, root, blur_percent)
                .map_err(|error| eprintln!("flamewm-render-x11: desktop layer: {error}"))
                .ok();
            self.canvas = Some(((root, outputs.to_vec(), blur_percent), canvas));
        }
        match self.canvas.as_ref().and_then(|(_, canvas)| canvas.as_ref()) {
            Some(canvas) => canvas.crop((x, y), (width, height)),
            None => flat(DESKTOP_FALLBACK_RGB),
        }
    }

    /// [`Self::crop`] written into `out`, which keeps its allocation across repaints; the canvas
    /// path also reuses this layer's crop scratch. The result is identical to [`Self::crop`].
    pub fn crop_into(
        &mut self,
        root: (u32, u32),
        outputs: &[(i32, i32, u32, u32)],
        rect: (i32, i32, u32, u32),
        opacity_percent: u8,
        blur_percent: u8,
        out: &mut Vec<u32>,
    ) {
        let (x, y, width, height) = rect;
        if let DesktopSource::Solid(rgb) = &self.source {
            fill_flat(out, *rgb, width, height);
            return;
        }
        let radius = blur_radius_px(opacity_percent, blur_percent);
        if radius < 2.0 * BLUR_DOWNSCALE as f32 {
            *out = self.crop(root, outputs, rect, opacity_percent, blur_percent);
            return;
        }
        if self
            .canvas
            .as_ref()
            .is_none_or(|((size, layout, blur), _)| {
                (*size, layout.as_slice(), *blur) != (root, outputs, blur_percent)
            })
        {
            let DesktopSource::Image { path, fit } = &self.source else {
                return;
            };
            let canvas = desktop_canvas(path, *fit, outputs, root, blur_percent)
                .map_err(|error| eprintln!("flamewm-render-x11: desktop layer: {error}"))
                .ok();
            self.canvas = Some(((root, outputs.to_vec(), blur_percent), canvas));
        }
        match self.canvas.as_ref().and_then(|(_, canvas)| canvas.as_ref()) {
            Some(canvas) => {
                canvas.crop_into_with((x, y), (width, height), out, &mut self.scratch);
            }
            None => fill_flat(out, DESKTOP_FALLBACK_RGB, width, height),
        }
    }
}

/// Fills `out` with `width` x `height` pixels of `rgb`, keeping its allocation when it is large
/// enough.
fn fill_flat(out: &mut Vec<u32>, rgb: [u8; 3], width: u32, height: u32) {
    out.clear();
    out.resize(width as usize * height as usize, opaque_word(rgb));
}

/// Stamp of the wallpaper file at `path`; `None` when its metadata cannot be read.
fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), mtime_ns, source_identity(&meta)))
}

/// The wallpaper decoded and composed over the whole root with the same layout a direct request
/// would use. `None` when the file cannot be decoded or composed.
fn load_composition(
    path: &std::path::Path,
    root: (u32, u32),
    outputs: &[(i32, i32, u32, u32)],
    fit: flamewm_image_core::wallpaper::WallpaperFit,
) -> Option<flamewm_image_core::RgbaImage> {
    let natural = flamewm_image_core::wallpaper::decode_file(path).ok()?;
    flamewm_image_core::wallpaper::compose_outputs_region(
        &natural,
        root,
        outputs,
        fit,
        (0, 0, root.0, root.1),
    )
}

/// The composition held for `key`, composed with `load` first when the slot holds a different one
/// or none. The previous composition is released before `load` runs, so two never coexist.
fn composed_slot(
    slot: &mut Option<ComposedSource>,
    key: ComposedKey,
    now: std::time::Instant,
    load: impl FnOnce() -> Option<flamewm_image_core::RgbaImage>,
) -> Option<&flamewm_image_core::RgbaImage> {
    if slot.as_ref().is_none_or(|held| !held.key.matches(&key)) {
        *slot = None;
        let image = load()?;
        *slot = Some(ComposedSource {
            key,
            image,
            used: now,
        });
    }
    let held = slot.as_mut()?;
    held.used = now;
    Some(&held.image)
}

/// Whether every output lies inside the root, so the root composition holds every pixel an output
/// paints.
fn outputs_within_root(root: (u32, u32), outputs: &[(i32, i32, u32, u32)]) -> bool {
    outputs.iter().all(|&(x, y, w, h)| {
        x >= 0
            && y >= 0
            && i64::from(x) + i64::from(w) <= i64::from(root.0)
            && i64::from(y) + i64::from(h) <= i64::from(root.1)
    })
}

/// The RGBA8 pixels of `rect` cut from the root composition, with the wallpaper background wherever
/// `rect` extends past the root.
fn cut_root_region(
    composed: &flamewm_image_core::RgbaImage,
    rect: (i32, i32, u32, u32),
) -> Vec<u8> {
    let (rx, ry, width, height) = rect;
    let background = flamewm_image_core::wallpaper::BACKGROUND;
    let stride = composed.width as usize * 4;
    // Leading columns of `rect` left of the root, and the end of the columns inside the root.
    let left = (-i64::from(rx)).clamp(0, i64::from(width)) as usize;
    let right =
        (i64::from(composed.width) - i64::from(rx)).clamp(left as i64, i64::from(width)) as usize;
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..i64::from(height) {
        let y = i64::from(ry) + row;
        let (inside_from, inside_to) = if (0..i64::from(composed.height)).contains(&y) {
            (left, right)
        } else {
            (0, 0)
        };
        for _ in 0..inside_from {
            out.extend_from_slice(&background);
        }
        if inside_to > inside_from {
            let line = y as usize * stride;
            let first = (i64::from(rx) + inside_from as i64) as usize;
            let last = (i64::from(rx) + inside_to as i64) as usize;
            out.extend_from_slice(&composed.pixels[line + first * 4..line + last * 4]);
        }
        for _ in inside_to..width as usize {
            out.extend_from_slice(&background);
        }
    }
    out
}

/// The pixels [`DesktopLayer::crop`] blurs for `rect`, cut from the root composition exactly as
/// composing `rect` directly gives them. `None` where that composition yields no pixels: an empty
/// rect, or, with no outputs, a rect that extends past the root.
fn region_from_composition(
    composed: &flamewm_image_core::RgbaImage,
    outputs_empty: bool,
    rect: (i32, i32, u32, u32),
) -> Option<Vec<u8>> {
    let (x, y, width, height) = rect;
    if width == 0 || height == 0 {
        return None;
    }
    let inside_root = x >= 0
        && y >= 0
        && i64::from(x) + i64::from(width) <= i64::from(composed.width)
        && i64::from(y) + i64::from(height) <= i64::from(composed.height);
    (!outputs_empty || inside_root).then(|| cut_root_region(composed, rect))
}

/// [`desktop_canvas`] for a window backdrop spec, laid out over `outputs`. A solid layer needs no
/// layout: it is one flat root-sized canvas.
pub(crate) fn wallpaper_canvas(
    spec: &WindowBackdrop,
    root: (u32, u32),
    outputs: &[(i32, i32, u32, u32)],
) -> Result<BlurredCanvas, String> {
    match &spec.wallpaper {
        DesktopSource::Solid(rgb) => Ok(solid_canvas(*rgb, root)),
        DesktopSource::Image { path, fit } => {
            desktop_canvas(path, *fit, outputs, root, spec.blur_percent)
        }
    }
}

/// Opaque, unblurred canvas of one colour over the whole root. Blur of a uniform colour is that
/// colour, so the blur is skipped.
pub(super) fn solid_canvas(rgb: [u8; 3], root: (u32, u32)) -> BlurredCanvas {
    BlurredCanvas::solid(root.0, root.1, rgb)
}

#[cfg(test)]
mod frame_cache_tests {
    use super::*;

    fn frame() -> DesktopFrame {
        desktop_frame_from_words(&[7, 0, 0, 1920, 1080, 3]).expect("well-formed frame")
    }

    #[test]
    fn a_known_value_is_returned_without_a_read() {
        let slot = Cell::new(Some(Some(frame())));
        let reads = Cell::new(0);
        let got = cached_frame(&slot, || {
            reads.set(reads.get() + 1);
            Some(None)
        });
        assert_eq!(got, Some(frame()));
        assert_eq!(reads.get(), 0);
    }

    #[test]
    fn an_unknown_slot_reads_once_and_keeps_the_value() {
        let slot = Cell::new(None);
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            Some(Some(frame()))
        };
        assert_eq!(cached_frame(&slot, read), Some(frame()));
        assert_eq!(cached_frame(&slot, read), Some(frame()));
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn an_unresolved_atom_is_never_cached() {
        let slot = Cell::new(None);
        let reads = Cell::new(0);
        for _ in 0..2 {
            let got = cached_frame(&slot, || {
                reads.set(reads.get() + 1);
                None
            });
            assert_eq!(got, None);
        }
        assert_eq!(reads.get(), 2);
        assert_eq!(slot.get(), None);
    }

    #[test]
    fn an_absent_property_is_cached() {
        let slot = Cell::new(None);
        let reads = Cell::new(0);
        for _ in 0..2 {
            let got = cached_frame(&slot, || {
                reads.set(reads.get() + 1);
                Some(None)
            });
            assert_eq!(got, None);
        }
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn invalidate_forces_a_fresh_read_and_keeps_the_atom() {
        let cache = DesktopFrameCache::default();
        cache.atom.set(42);
        cache.frame.set(Some(Some(frame())));
        cache.invalidate();
        assert_eq!(cache.frame.get(), None);
        assert_eq!(cache.atom.get(), 42);
    }

    #[test]
    fn only_the_resolved_nonzero_atom_matches() {
        let cache = DesktopFrameCache::default();
        assert!(!cache.is_desktop_atom(0));
        assert!(!cache.is_desktop_atom(42));
        cache.atom.set(42);
        assert!(cache.is_desktop_atom(42));
        assert!(!cache.is_desktop_atom(0));
        assert!(!cache.is_desktop_atom(41));
    }
}

#[cfg(test)]
mod composed_source_tests {
    use super::*;
    use flamewm_image_core::RgbaImage;
    use flamewm_image_core::wallpaper::{WallpaperFit, compose_outputs_region};
    use std::time::{Duration, Instant};

    fn natural(width: u32, height: u32) -> RgbaImage {
        RgbaImage {
            width,
            height,
            pixels: (0..width * height * 4)
                .map(|i| (i * 29 % 251) as u8)
                .collect(),
        }
    }

    fn key(len: u64) -> ComposedKey {
        ComposedKey {
            file: (len, 1, (2, 3, 4)),
            fit: WallpaperFit::Fill,
            root: (64, 48),
            outputs: Vec::new(),
        }
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fw-desktop-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// Every rect, layout and fit must cut the same pixels that composing the rect directly gives,
    /// including rects that reach past the root and outputs that leave root pixels uncovered.
    #[test]
    fn cut_matches_composing_each_rect_directly() {
        let root = (64u32, 48u32);
        let source = natural(37, 23);
        let layouts: [&[(i32, i32, u32, u32)]; 3] =
            [&[], &[(0, 0, 30, 48), (30, 0, 34, 20)], &[(0, 0, 64, 48)]];
        let fits = [
            WallpaperFit::Fill,
            WallpaperFit::Fit,
            WallpaperFit::Stretch,
            WallpaperFit::Center,
            WallpaperFit::Tile,
        ];
        let rects = [
            (0, 0, 64, 48),
            (-5, -3, 20, 15),
            (50, 40, 30, 20),
            (10, 10, 1, 1),
            (63, 47, 1, 1),
            (-70, 0, 10, 10),
            (0, 0, 0, 5),
            (20, 5, 17, 30),
            (-3, 20, 70, 5),
            (60, -10, 9, 60),
        ];
        for outputs in layouts {
            for fit in fits {
                let composed =
                    compose_outputs_region(&source, root, outputs, fit, (0, 0, root.0, root.1))
                        .expect("root composition");
                for rect in rects {
                    let direct = compose_outputs_region(&source, root, outputs, fit, rect)
                        .map(|image| image.pixels);
                    let cut = region_from_composition(&composed, outputs.is_empty(), rect);
                    assert_eq!(cut, direct, "outputs {outputs:?} fit {fit:?} rect {rect:?}");
                }
            }
        }
    }

    #[test]
    fn outputs_must_lie_inside_the_root() {
        assert!(outputs_within_root((64, 48), &[]));
        assert!(outputs_within_root((64, 48), &[(0, 0, 64, 48)]));
        assert!(!outputs_within_root((64, 48), &[(1, 0, 64, 48)]));
        assert!(!outputs_within_root((64, 48), &[(-1, 0, 10, 10)]));
        assert!(!outputs_within_root((64, 48), &[(0, 0, 64, 49)]));
    }

    #[test]
    fn same_key_reuses_the_held_composition() {
        let mut slot = None;
        let now = Instant::now();
        let loads = std::cell::Cell::new(0);
        let load = || {
            loads.set(loads.get() + 1);
            Some(natural(64, 48))
        };
        let first = composed_slot(&mut slot, key(10), now, &load).map(|i| i.pixels.as_ptr());
        let again = composed_slot(&mut slot, key(10), now, load).map(|i| i.pixels.as_ptr());
        assert_eq!(loads.get(), 1);
        assert_eq!(first, again);
    }

    #[test]
    fn a_changed_key_releases_the_old_composition_and_composes_again() {
        let mut slot = None;
        let now = Instant::now();
        let loads = std::cell::Cell::new(0);
        let load = || {
            loads.set(loads.get() + 1);
            Some(natural(64, 48))
        };
        assert!(composed_slot(&mut slot, key(10), now, &load).is_some());
        assert!(composed_slot(&mut slot, key(11), now, load).is_some());
        assert_eq!(loads.get(), 2);
        assert_eq!(slot.as_ref().map(|held| held.key.file.0), Some(11));
    }

    #[test]
    fn a_failed_load_holds_nothing() {
        let mut slot = None;
        let now = Instant::now();
        assert!(composed_slot(&mut slot, key(10), now, || Some(natural(64, 48))).is_some());
        assert!(composed_slot(&mut slot, key(11), now, || None).is_none());
        assert!(slot.is_none());
    }

    #[test]
    fn idle_release_waits_for_the_full_idle_period() {
        let mut layer = DesktopLayer::new(DesktopSource::Solid([0; 3]));
        let start = Instant::now();
        let idle = Duration::from_secs(30);
        layer.composed = Some(ComposedSource {
            key: key(10),
            image: natural(64, 48),
            used: start,
        });
        assert!(!layer.release_idle_source(start + Duration::from_secs(29), idle));
        assert!(layer.composed.is_some());
        assert!(layer.release_idle_source(start + idle, idle));
        assert!(layer.composed.is_none());
        assert!(!layer.release_idle_source(start + idle, idle));
    }

    #[test]
    fn idle_deadline_follows_the_last_use_and_is_absent_once_released() {
        let mut layer = DesktopLayer::new(DesktopSource::Solid([0; 3]));
        let idle = Duration::from_secs(30);
        assert_eq!(layer.idle_release_deadline(idle), None);
        let start = Instant::now();
        layer.composed = Some(ComposedSource {
            key: key(10),
            image: natural(64, 48),
            used: start,
        });
        assert_eq!(layer.idle_release_deadline(idle), Some(start + idle));
        assert!(layer.release_idle_source(start + idle, idle));
        assert_eq!(layer.idle_release_deadline(idle), None);
    }

    /// A solid layer's `crop_into` fills the caller's buffer with the flat colour, keeps its
    /// allocation, and equals `crop`.
    #[test]
    fn solid_crop_into_fills_the_callers_buffer_as_crop_does() {
        let mut layer = DesktopLayer::new(DesktopSource::Solid([0x12, 0x34, 0x56]));
        let root = (64u32, 48u32);
        let rect = (-5, -3, 20, 15);
        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(&[1, 2, 3]);
        let ptr = out.as_ptr();
        layer.crop_into(root, &[], rect, 100, 0, &mut out);
        assert_eq!(out, layer.crop(root, &[], rect, 100, 0));
        assert_eq!(out.len(), 300);
        assert!(out.iter().all(|&word| word == 0xff12_3456));
        assert_eq!(out.as_ptr(), ptr);
    }

    #[test]
    fn a_rewritten_file_gets_a_new_stamp() {
        let dir = scratch_dir("stamp");
        let file = dir.join("wall.ppm");
        std::fs::write(&file, b"P6 1 1 255 AAA").expect("first write");
        let first = file_stamp(&file).expect("stamp");
        std::fs::write(&file, b"P6 1 1 255 AAAAAA").expect("longer write");
        assert_ne!(file_stamp(&file), Some(first));
        assert_eq!(file_stamp(&dir.join("missing.ppm")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A held composition for the file's current stamp answers a crop without reading the file:
    /// the file here is not an image, so any reload would fall back to the flat colour.
    #[test]
    fn crop_cuts_from_the_held_composition_without_reading_the_wallpaper() {
        let dir = scratch_dir("crop");
        let file = dir.join("wall.ppm");
        std::fs::write(&file, b"not an image").expect("wallpaper");
        let root = (64u32, 48u32);
        let outputs = vec![(0, 0, 40, 48), (40, 0, 24, 48)];
        let fit = WallpaperFit::Fill;
        let source = natural(37, 23);
        let image = compose_outputs_region(&source, root, &outputs, fit, (0, 0, root.0, root.1))
            .expect("composition");
        let mut layer = DesktopLayer::new(DesktopSource::Image {
            path: file.clone(),
            fit,
        });
        layer.composed = Some(ComposedSource {
            key: ComposedKey {
                file: file_stamp(&file).expect("stamp"),
                fit,
                root,
                outputs: outputs.clone(),
            },
            image,
            used: Instant::now(),
        });
        // Blur 0 keeps the crop on the unblurred path this cache serves.
        let rect = (-4, 6, 30, 20);
        let got = layer.crop(root, &outputs, rect, 0, 0);
        let direct =
            compose_outputs_region(&source, root, &outputs, fit, rect).expect("direct composition");
        assert_eq!(got, blurred_argb_words(30, 20, direct.pixels, 0, 0));
        assert!(layer.composed.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
