//! Pointer image, as the X11 session shows it: the cursor surface a client (or `XWayland`, for every
//! X11 client) set with `wl_pointer.set_cursor`, else a named cursor from the session's xcursor theme.
//!
//! The theme follows the X11 session: `flamewm-session-core` resolves `XCURSOR_THEME`,
//! `XCURSOR_SIZE` and `XCURSOR_PATH` (the saved `cursorTheme` wins), and [`export_session_theme`]
//! puts them in this process's environment before `XWayland` and the session clients start, so
//! compositor-drawn and client-drawn cursors come from one theme. Elements are `Kind::Cursor`, which
//! lets the DRM compositor scan them out on the hardware cursor plane.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::surface::render_elements_from_surface_tree;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData};
use smithay::utils::{IsAlive, Logical, Physical, Point, Transform};
use smithay::wayland::compositor::with_states;

use crate::render::Elem;

/// Env switch for the one-run cursor diagnostic (`FLAMEWM_DEBUG_CURSOR=1`). Default off.
pub(crate) const DEBUG_CURSOR_ENV: &str = "FLAMEWM_DEBUG_CURSOR";

/// Whether the cursor diagnostic is on. Read once from the environment. Every log site tests this
/// first, so with the flag off nothing is formatted and only one cached bool is read.
pub(crate) fn debug_cursor_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var(DEBUG_CURSOR_ENV).is_ok_and(|v| v == "1"))
}

/// One rate-limited diagnostic stream. Each call site owns its own `static` slot, so streams do not
/// suppress each other. A line prints only when its text differs from the last line this slot printed
/// and at least one second has passed since that print. A change inside that second is dropped, so
/// the last value of a fast motion burst may be missing until the next change.
pub(crate) struct DebugSlot(Mutex<Option<(Instant, String)>>);

/// Minimum gap between two prints of one slot.
const MIN_GAP: Duration = Duration::from_secs(1);

impl DebugSlot {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Pre-check for callers whose line is expensive to build: true when this slot has not printed
    /// within the last second, so a line that differs from the last one would print now. Text
    /// equality is still checked in `emit`, so skipping the build when this is false never changes
    /// the output.
    pub(crate) fn wants(&self) -> bool {
        let Ok(last) = self.0.lock() else {
            return false;
        };
        last.as_ref()
            .is_none_or(|(printed_at, _)| Instant::now().duration_since(*printed_at) >= MIN_GAP)
    }

    /// Prints `line` to stderr under the `flamewm-cursor-debug:` prefix, subject to the rules above.
    pub(crate) fn emit(&self, line: String) {
        let Ok(mut last) = self.0.lock() else {
            return;
        };
        let now = Instant::now();
        if let Some((printed_at, previous)) = last.as_ref()
            && (*previous == line || now.duration_since(*printed_at) < MIN_GAP)
        {
            return;
        }
        flamewm_api::diag_eprintln!("flamewm-cursor-debug: {line}");
        *last = Some((now, line));
    }
}

/// Scale of the client that owns a cursor surface; 1.0 for a surface without one.
pub(crate) fn cursor_client_scale(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> f64 {
    use smithay::reexports::wayland_server::Resource;
    surface.client().map_or(1.0, |client| {
        crate::state::State::client_compositor_state(&client).client_scale()
    })
}

/// Physical top-left of a cursor image whose hotspot sits at `pointer`. The pointer keeps its
/// sub-logical fraction and is scaled once, so at a fractional scale (1.25, 1.5) the image lands on
/// the physical pixel the pointer maps to. Rounding the pointer to whole logical pixels first, as
/// this path did before, moved the image by up to half a logical pixel at such scales. The hotspot
/// is in surface-local logical units, so it is scaled with the same single rounding.
pub(crate) fn cursor_origin(
    pointer: Point<f64, Logical>,
    hotspot: Point<i32, Logical>,
    scale: f64,
) -> Point<i32, Physical> {
    let x = ((pointer.x - f64::from(hotspot.x)) * scale).round() as i32;
    let y = ((pointer.y - f64::from(hotspot.y)) * scale).round() as i32;
    if debug_cursor_enabled() {
        static ORIGIN: DebugSlot = DebugSlot::new();
        ORIGIN.emit(format!(
            "origin in pointer_logical=({:.3},{:.3}) hotspot_logical=({},{}) scale={:.4} \
             out physical_origin=({x},{y})",
            pointer.x, pointer.y, hotspot.x, hotspot.y, scale
        ));
    }
    (x, y).into()
}

/// Physical top-left of a named cursor image whose hotspot sits at `pointer`. The image is decoded at
/// device size and drawn 1:1, so `hotspot` is already in device pixels and is not scaled again.
fn named_origin(
    pointer: Point<f64, Logical>,
    hotspot: Point<i32, Physical>,
    scale: f64,
) -> Point<f64, Physical> {
    let x = (pointer.x * scale - f64::from(hotspot.x)).round();
    let y = (pointer.y * scale - f64::from(hotspot.y)).round();
    (x, y).into()
}

/// Nominal size when `XCURSOR_SIZE` is unset or invalid; the session default.
const DEFAULT_SIZE: u32 = 24;

/// Sizes the decoder accepts. A huge value makes `decode_frame` keep a 4096x4096 image (67 MB) for
/// each of 36 shapes.
const SIZE_RANGE: std::ops::RangeInclusive<u32> = 8..=256;

/// Device pixel size of a nominal cursor size at an output scale: `round(nominal * scale)`, kept in
/// [`SIZE_RANGE`]. A non-finite or non-positive scale counts as unscaled. At 1.25 a 24 nominal is 30.
pub(crate) fn device_cursor_size(nominal: u32, scale: f64) -> u32 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    // `as` saturates on a NaN or huge value, and the clamp keeps the result decodable.
    ((f64::from(nominal) * scale).round() as u32).clamp(*SIZE_RANGE.start(), *SIZE_RANGE.end())
}

/// Last-resort arrow when the theme has no usable default cursor: `B` outline, `W` fill, `.` clear.
const FALLBACK_ARROW: [&str; 19] = [
    "B...........",
    "BB..........",
    "BWB.........",
    "BWWB........",
    "BWWWB.......",
    "BWWWWB......",
    "BWWWWWB.....",
    "BWWWWWWB....",
    "BWWWWWWWB...",
    "BWWWWWWWWB..",
    "BWWWWWWWWWB.",
    "BWWWWWWBBBBB",
    "BWWWBWWB....",
    "BWWBBWWB....",
    "BWB..BWWB...",
    "BB...BWWB...",
    "B.....BWWB..",
    "......BWWB..",
    ".......BB...",
];

/// Environment override for the pointer path: `hardware` or `software`. Unset or any other value
/// lets the output decide (see [`choose_cursor_path`]).
#[cfg(feature = "drm")]
pub const CURSOR_ENV: &str = "FLAMEWM_CURSOR";

/// Which compositor path draws the pointer on an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorPath {
    /// Pointer elements are `Kind::Cursor`: the DRM compositor scans them out on the hardware cursor
    /// plane when the plane accepts the image, and composes them into the primary plane otherwise.
    Hardware,
    /// Pointer elements are plain elements (`Kind::Unspecified`) and the hardware plane is not
    /// offered to them. The cursor is damage-tracked with the scene, so a motion repaints only the old
    /// and new cursor rectangles.
    Software,
}

/// Picks the pointer path for an output, with the reason for the startup log.
///
/// `FLAMEWM_CURSOR=software|hardware` wins. Otherwise hardware is the default whenever the output
/// has a cursor plane (the most responsive path), and software is the fallback for outputs without one.
pub fn choose_cursor_path(
    override_value: Option<&str>,
    cursor_plane: bool,
) -> (CursorPath, &'static str) {
    let forced = override_value.map(str::trim);
    // Case-insensitive without the per-call lowercase `String` the match used to allocate.
    let is = |word: &str| forced.is_some_and(|value| value.eq_ignore_ascii_case(word));
    match (is("software"), is("hardware"), cursor_plane) {
        (true, _, _) => (CursorPath::Software, "env-override"),
        (_, true, true) => (CursorPath::Hardware, "env-override"),
        (_, true, false) => (CursorPath::Hardware, "env-override-no-cursor-plane"),
        (_, _, true) => (CursorPath::Hardware, "cursor-plane"),
        (_, _, false) => (CursorPath::Software, "no-cursor-plane"),
    }
}

/// Opt-in (`FLAMEWM_PREFER_HW_CURSOR=1|true|on|yes`). Default off, so the path is unchanged.
/// Not wired yet: no production caller reads it. Test-only so the parser's doc link stays valid.
#[cfg(test)]
#[cfg_attr(test, allow(dead_code))]
pub const PREFER_HW_CURSOR_ENV: &str = "FLAMEWM_PREFER_HW_CURSOR";

/// Parses [`PREFER_HW_CURSOR_ENV`]. Anything other than an affirmative word keeps the default.
/// Test-only until `drm/outputs.rs` wires the opt-in.
#[cfg(test)]
pub fn prefer_hw_cursor_enabled(value: Option<&str>) -> bool {
    value.map(str::trim).is_some_and(|word| {
        ["1", "true", "on", "yes"]
            .iter()
            .any(|accepted| word.eq_ignore_ascii_case(accepted))
    })
}

/// Opt-in decision: treat a probe refusal as hardware when the cursor plane exists but cannot take the
/// image (`no-argb8888`, `no-cursor-size`). `Kind::Cursor` elements are still composed into the primary
/// plane by the DRM compositor when they do not fit, so this only changes where a fitting image lands.
/// `no-cursor-plane` (no plane at all) and every other reason stay software.
#[cfg(test)]
pub fn prefer_hw_override(enabled: bool, probe_reason: &str) -> bool {
    enabled && matches!(probe_reason, "no-argb8888" | "no-cursor-size")
}

impl CursorPath {
    /// The name the startup log and the profiler print.
    pub fn label(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }
}

/// The element kind a path gives the pointer. `Kind::Cursor` is the only kind the DRM compositor
/// will place on a cursor plane.
pub fn scanout_kind(path: CursorPath) -> Kind {
    match path {
        CursorPath::Hardware => Kind::Cursor,
        CursorPath::Software => Kind::Unspecified,
    }
}

/// Every standard shape `CursorIcon` names. Decoded at startup by [`Cursors::prewarm`], so a shape
/// change (entering or leaving a game, a resize border, a text field) never reads or decodes a theme
/// file on the frame path. `CursorIcon` is non-exhaustive: a shape missing here still loads lazily.
const PREWARM_SHAPES: &[CursorIcon] = &[
    CursorIcon::Default,
    CursorIcon::ContextMenu,
    CursorIcon::Help,
    CursorIcon::Pointer,
    CursorIcon::Progress,
    CursorIcon::Wait,
    CursorIcon::Cell,
    CursorIcon::Crosshair,
    CursorIcon::Text,
    CursorIcon::VerticalText,
    CursorIcon::Alias,
    CursorIcon::Copy,
    CursorIcon::Move,
    CursorIcon::NoDrop,
    CursorIcon::NotAllowed,
    CursorIcon::Grab,
    CursorIcon::Grabbing,
    CursorIcon::EResize,
    CursorIcon::NResize,
    CursorIcon::NeResize,
    CursorIcon::NwResize,
    CursorIcon::SResize,
    CursorIcon::SeResize,
    CursorIcon::SwResize,
    CursorIcon::WResize,
    CursorIcon::EwResize,
    CursorIcon::NsResize,
    CursorIcon::NeswResize,
    CursorIcon::NwseResize,
    CursorIcon::ColResize,
    CursorIcon::RowResize,
    CursorIcon::AllScroll,
    CursorIcon::ZoomIn,
    CursorIcon::ZoomOut,
    CursorIcon::DndAsk,
    CursorIcon::AllResize,
];

/// One decoded cursor image, uploaded once and reused for every frame.
struct Named {
    buffer: MemoryRenderBuffer,
    /// In device pixels: the image is drawn 1:1 at its decoded size.
    hotspot: Point<i32, Physical>,
    size: (i32, i32),
}

/// The session xcursor theme (then the system `default` theme) and the cursors decoded so far.
pub struct Cursors {
    theme_name: String,
    requested_theme: Option<String>,
    generation: u64,
    themes: Vec<xcursor::CursorTheme>,
    /// Nominal (1x) size; the device size of each output is derived from it per paint.
    size: u32,
    /// Decoded shapes keyed by device pixel size. `None` records a name the theme does not have, so
    /// it is not searched for again.
    named: HashMap<(CursorIcon, u32), Option<Named>>,
    /// Device sizes whose standard shapes are already in `named`.
    warmed: Vec<u32>,
    fallback: Named,
    /// The path chosen for the primary output, and the element kind it implies.
    path: CursorPath,
    kind: Kind,
    /// Set once the first output has decided the path; later outputs keep it.
    path_decided: bool,
}

impl Cursors {
    /// The theme named by `XCURSOR_THEME` (`default` when unset) at `XCURSOR_SIZE`.
    pub fn from_env() -> Self {
        let name = std::env::var("XCURSOR_THEME")
            .ok()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let size = std::env::var("XCURSOR_SIZE")
            .ok()
            .and_then(|size| size.trim().parse::<u32>().ok())
            .filter(|size| SIZE_RANGE.contains(size))
            .unwrap_or(DEFAULT_SIZE);
        let themes = load_themes(&name);
        let mut cursors = Self {
            theme_name: name,
            requested_theme: None,
            generation: 0,
            themes,
            size,
            named: HashMap::new(),
            warmed: Vec::new(),
            fallback: fallback_arrow(),
            path: CursorPath::Hardware,
            kind: scanout_kind(CursorPath::Hardware),
            path_decided: false,
        };
        cursors.prewarm();
        cursors
    }

    /// Current size of the compositor's named cursors, in pixels.
    pub fn size(&self) -> u32 {
        self.size
    }

    /// The resolved theme used by compositor-owned named pointers.
    pub fn theme_name(&self) -> &str {
        &self.theme_name
    }

    /// Changes whenever named cursor pixels can change, including same-size theme changes.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Reload named pointers only when the resolved session theme changes.
    pub fn set_theme(&mut self, name: &str) -> bool {
        if self.theme_name == name {
            return false;
        }
        self.themes = load_themes(name);
        name.clone_into(&mut self.theme_name);
        self.generation = self.generation.wrapping_add(1);
        self.named.clear();
        self.warmed.clear();
        self.prewarm();
        true
    }

    /// Apply a settings change without repeatedly probing the same theme. An
    /// empty initial setting leaves the login environment's theme intact.
    pub fn sync_theme(&mut self, requested: &str, search_path: &str) -> bool {
        if self.requested_theme.as_deref() == Some(requested) {
            return false;
        }
        let initial_empty = self.requested_theme.is_none() && requested.is_empty();
        self.requested_theme = Some(requested.to_owned());
        if initial_empty {
            return false;
        }
        let resolved = flamewm_session_core::resolve_cursor_theme(requested, search_path);
        self.set_theme(&resolved)
    }

    /// Sets the nominal named-cursor size. Decoded shapes are cached per device size, so nothing is
    /// dropped: a shake that enlarges and restores the cursor finds both sizes still decoded.
    pub fn set_size(&mut self, size: u32) {
        let size = size.clamp(*SIZE_RANGE.start(), *SIZE_RANGE.end());
        if size == self.size {
            return;
        }
        self.size = size;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Decodes every standard shape at the nominal size into the cache now, the common case the frame
    /// path should never miss. Work is bounded by `PREWARM_SHAPES` (a few dozen small theme files, once
    /// per theme and size).
    pub fn prewarm(&mut self) {
        self.warm(self.size);
    }

    /// Decodes every standard shape at device size `px` once. A shape the theme lacks is recorded as a
    /// miss, exactly as a lazy lookup would, and is not retried. A size already warm costs one scan of
    /// `warmed`.
    fn warm(&mut self, px: u32) {
        if self.warmed.contains(&px) {
            return;
        }
        self.warmed.push(px);
        let mut missing = 0usize;
        // Split borrows so one entry lookup both tests and fills the cache.
        let Self { named, themes, .. } = self;
        for &icon in PREWARM_SHAPES {
            if let std::collections::hash_map::Entry::Vacant(slot) = named.entry((icon, px)) {
                let loaded = themes.iter().find_map(|theme| load(theme, icon, px));
                missing += usize::from(loaded.is_none());
                slot.insert(loaded);
            }
        }
        if missing > 0 {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: {missing} of {} standard cursor shapes missing from the theme at {px}px; they fall back to the default arrow",
                PREWARM_SHAPES.len()
            );
        }
    }

    /// The path currently in use. Hardware until an output decides otherwise.
    pub fn path(&self) -> CursorPath {
        self.path
    }

    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    /// Decides the pointer path from the first output that asks. Returns the decision the first
    /// time only, so the caller logs it once; later outputs and reconfigurations keep it.
    pub fn decide_path(
        &mut self,
        override_value: Option<&str>,
        cursor_plane: bool,
    ) -> Option<(CursorPath, &'static str)> {
        if self.path_decided {
            return None;
        }
        self.path_decided = true;
        let (path, reason) = choose_cursor_path(override_value, cursor_plane);
        self.path = path;
        self.kind = scanout_kind(path);
        Some((path, reason))
    }

    /// Render elements for `status` with the hotspot at `pointer`. The client's cursor surface is
    /// drawn while it is alive; a named cursor the theme lacks falls back to its default arrow.
    pub fn elements(
        &mut self,
        renderer: &mut GlowRenderer,
        status: &CursorImageStatus,
        pointer: Point<f64, Logical>,
        scale: f64,
    ) -> Vec<Elem> {
        let icon = match status {
            CursorImageStatus::Hidden => return Vec::new(),
            CursorImageStatus::Surface(surface) if surface.alive() => {
                let hotspot = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .and_then(|data| data.lock().ok().map(|attributes| attributes.hotspot))
                        .unwrap_or_default()
                });
                let origin = cursor_origin(pointer, hotspot, scale);
                if debug_cursor_enabled() {
                    static SURFACE: DebugSlot = DebugSlot::new();
                    let size = with_renderer_surface_state(surface, |state| state.surface_size())
                        .flatten();
                    SURFACE.emit(format!(
                        "image kind=client-surface size_logical={:?} hotspot_logical=({},{}) \
                         theme_size={}",
                        size.map(|s| (s.w, s.h)),
                        hotspot.x,
                        hotspot.y,
                        self.size
                    ));
                }
                // A scaled client (sharp XWayland) commits its cursor in device pixels and
                // the hotspot arrives already divided by that scale: divide the image too,
                // or it is drawn too large and its tip lands below-right of the pointer.
                let draw_scale = scale / cursor_client_scale(surface);
                return render_elements_from_surface_tree(
                    renderer, surface, origin, draw_scale, 1.0, self.kind,
                )
                .into_iter()
                .map(Elem::Surface)
                .collect();
            }
            CursorImageStatus::Surface(_) => CursorIcon::Default,
            CursorImageStatus::Named(icon) => *icon,
        };
        let kind = self.kind;
        let theme_size = self.size;
        // The image is decoded at this output's device size, so a 1.25 output gets 30px for a 24 nominal.
        let device = device_cursor_size(self.size, scale);
        self.warm(device);
        let named = self.named(icon, device);
        let origin = named_origin(pointer, named.hotspot, scale);
        if debug_cursor_enabled() {
            static NAMED: DebugSlot = DebugSlot::new();
            let image = named.size;
            NAMED.emit(format!(
                "image kind=named:{} size_px=({},{}) hotspot_px=({},{}) theme_size={theme_size} device_size={device}",
                icon.name(),
                image.0,
                image.1,
                named.hotspot.x,
                named.hotspot.y
            ));
        }
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            origin,
            &named.buffer,
            None,
            None,
            None,
            kind,
        )
        .map(|element| vec![Elem::Memory(element)])
        .unwrap_or_default()
    }

    /// The decoded cursor for `icon` at device size `px`, then the theme's default arrow, then the
    /// built-in arrow.
    fn named(&mut self, icon: CursorIcon, px: u32) -> &Named {
        let mut found = None;
        for wanted in [icon, CursorIcon::Default] {
            // A recorded miss (None) is not loaded again.
            match self.named.get(&(wanted, px)) {
                Some(Some(_)) => {
                    found = Some(wanted);
                    break;
                }
                Some(None) => continue,
                None => {}
            }
            let loaded = self.themes.iter().find_map(|theme| load(theme, wanted, px));
            if loaded.is_none() {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: cursor '{}' not in the cursor themes; using a fallback",
                    wanted.name()
                );
            }
            let hit = loaded.is_some();
            self.named.insert((wanted, px), loaded);
            if !hit {
                // Report the degraded outcome once, when the load actually missed; a cached
                // miss used to repeat this stderr format and write on every frame and output.
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: cursor '{}' fell through to the builtin arrow",
                    wanted.name()
                );
                continue;
            }
            found = Some(wanted);
            break;
        }
        found
            .and_then(|key| self.named.get(&(key, px)).and_then(Option::as_ref))
            .unwrap_or(&self.fallback)
    }
}

fn load_themes(name: &str) -> Vec<xcursor::CursorTheme> {
    let mut themes = vec![xcursor::CursorTheme::load(name)];
    if name != "default" {
        themes.push(xcursor::CursorTheme::load("default"));
    }
    themes
}

/// First frame of the image nearest `size` in the theme file for `icon` or one of its aliases.
fn load(theme: &xcursor::CursorTheme, icon: CursorIcon, size: u32) -> Option<Named> {
    let path = std::iter::once(icon.name())
        .chain(icon.alt_names().iter().copied())
        .find_map(|name| theme.load_icon(name))?;
    let frame = decode_frame(&std::fs::read(path).ok()?, size)?;
    Some(Named {
        buffer: MemoryRenderBuffer::from_slice(
            &frame.pixels,
            Fourcc::Argb8888,
            (frame.width, frame.height),
            1,
            Transform::Normal,
            None,
        ),
        hotspot: frame.hotspot,
        size: (frame.width, frame.height),
    })
}

/// One decoded xcursor frame: `pixels` are the file's little-endian ARGB words, premultiplied, in
/// memory order B, G, R, A (`Argb8888`).
struct Frame {
    width: i32,
    height: i32,
    /// In the frame's own pixels, which are device pixels: the frame is drawn at its decoded size.
    hotspot: Point<i32, Physical>,
    pixels: Vec<u8>,
}

/// Frame 0 of the image nearest `size` in an xcursor file.
fn decode_frame(data: &[u8], size: u32) -> Option<Frame> {
    let mut images = xcursor::parser::parse_xcursor(data)?;
    // Frames of one size are contiguous and in playback order: the first nearest image is frame 0.
    let index = images
        .iter()
        .enumerate()
        .min_by_key(|(_, image)| image.size.abs_diff(size))
        .map(|(index, _)| index)?;
    // Take the chosen image's pixel buffer instead of copying it: the parser already allocated
    // exactly the Vec this frame needs.
    let image = images.swap_remove(index);
    let nominal = image.size;
    let (width, height) = (
        i32::try_from(image.width).ok()?,
        i32::try_from(image.height).ok()?,
    );
    // Width and height come from the cursor file: an overflowing pixel count must be a
    // rejected frame, not a wrapped length that lets a tiny buffer pass as a huge image.
    let bytes = (image.width as usize)
        .checked_mul(image.height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || image.pixels_rgba.len() < bytes {
        return None;
    }
    let hotspot = Point::from((
        i32::try_from(image.xhot).unwrap_or(0),
        i32::try_from(image.yhot).unwrap_or(0),
    ));
    let mut pixels = image.pixels_rgba;
    pixels.truncate(bytes);
    Some(fit_frame(
        Frame {
            width,
            height,
            hotspot,
            pixels,
        },
        nominal,
        size,
    ))
}

/// Scales a frame drawn at its theme size `nominal` to `device` pixels, the way `KWin` does. The nearest
/// theme size is often not the device size: Breeze ships 36 and 42 but a 30 nominal at 1.25 asks for
/// 38, so an unscaled 36 px image would show 28.8 logical px instead of 30. Bilinear sampling on
/// premultiplied pixels keeps alpha correct; the hotspot scales with the image. Exact sizes pass through.
fn fit_frame(frame: Frame, nominal: u32, device: u32) -> Frame {
    if nominal == 0 || nominal == device || frame.width <= 0 || frame.height <= 0 {
        return frame;
    }
    let factor = f64::from(device) / f64::from(nominal);
    let width = ((f64::from(frame.width) * factor).round() as i32).max(1);
    let height = ((f64::from(frame.height) * factor).round() as i32).max(1);
    let hotspot = Point::from((
        (f64::from(frame.hotspot.x) * factor).round() as i32,
        (f64::from(frame.hotspot.y) * factor).round() as i32,
    ));
    let pixels = resample_bgra(
        &frame.pixels,
        (frame.width as usize, frame.height as usize),
        (width as usize, height as usize),
    );
    Frame {
        width,
        height,
        hotspot,
        pixels,
    }
}

/// Bilinear resample of 4-byte pixels from `src` (`(w, h)`) to `dst` (`(w, h)`). Each channel is
/// interpolated on its own, so premultiplied values stay premultiplied.
fn resample_bgra(src: &[u8], (sw, sh): (usize, usize), (dw, dh): (usize, usize)) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    let (xs, ys) = (sw as f64 / dw as f64, sh as f64 / dh as f64);
    for dy in 0..dh {
        let fy = ((dy as f64 + 0.5) * ys - 0.5).max(0.0);
        let (y0, wy) = (fy.floor() as usize, fy.fract());
        let (y0, y1) = (y0.min(sh - 1), (y0 + 1).min(sh - 1));
        for dx in 0..dw {
            let fx = ((dx as f64 + 0.5) * xs - 0.5).max(0.0);
            let (x0, wx) = (fx.floor() as usize, fx.fract());
            let (x0, x1) = (x0.min(sw - 1), (x0 + 1).min(sw - 1));
            for channel in 0..4 {
                let at = |x: usize, y: usize| f64::from(src[(y * sw + x) * 4 + channel]);
                let top = at(x0, y0) * (1.0 - wx) + at(x1, y0) * wx;
                let bottom = at(x0, y1) * (1.0 - wx) + at(x1, y1) * wx;
                out[(dy * dw + dx) * 4 + channel] =
                    (top * (1.0 - wy) + bottom * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Width and height of [`FALLBACK_ARROW`].
const FALLBACK_SIZE: (i32, i32) = (12, 19);

/// Premultiplied little-endian ARGB pixels of [`FALLBACK_ARROW`].
fn fallback_pixels() -> (Vec<u8>, i32, i32) {
    let mut pixels = Vec::with_capacity(FALLBACK_ARROW[0].len() * FALLBACK_ARROW.len() * 4);
    for row in FALLBACK_ARROW {
        for cell in row.bytes() {
            pixels.extend_from_slice(match cell {
                b'B' => &[0x00, 0x00, 0x00, 0xff],
                b'W' => &[0xff, 0xff, 0xff, 0xff],
                _ => &[0x00, 0x00, 0x00, 0x00],
            });
        }
    }
    (pixels, FALLBACK_SIZE.0, FALLBACK_SIZE.1)
}

fn fallback_arrow() -> Named {
    let (pixels, width, height) = fallback_pixels();
    Named {
        buffer: MemoryRenderBuffer::from_slice(
            &pixels,
            Fourcc::Argb8888,
            (width, height),
            1,
            Transform::Normal,
            None,
        ),
        hotspot: Point::from((0, 0)),
        size: (width, height),
    }
}

/// The `cursorTheme` and `cursorSize` saved in the `FlameWM` settings file, as the X11 session reads
/// them at login. `None` for the theme leaves `XCURSOR_THEME` alone; the size always resolves to a
/// supported value, so a saved profile and the X11 session agree on both.
pub fn saved_appearance() -> (Option<String>, u32) {
    let parsed = crate::control::startup_settings().map(|settings| settings.effective());
    let theme = parsed
        .as_ref()
        .map(|settings| settings.cursor_theme.clone());
    let size = parsed
        .as_ref()
        .map_or(DEFAULT_SIZE, |settings| u32::from(settings.cursor_size));
    (theme, size)
}

/// The directories the login screen searches for cursor themes. `xcursor` replaces its default list
/// (which starts with the user's `~/.icons` and `XDG_DATA_HOME/icons`) with `XCURSOR_PATH`, so setting
/// it keeps the login screen off the user's themes.
const GREETER_CURSOR_PATH: &str = "/usr/share/icons:/usr/share/pixmaps";

/// Greeter mode: points the cursor lookup at the system directories only. Must run before any thread or
/// child starts, as [`export_session_theme`] does.
pub fn restrict_to_system_themes() {
    flamewm_session_core::apply_current_process_env(&BTreeMap::from([(
        "XCURSOR_PATH".to_owned(),
        GREETER_CURSOR_PATH.to_owned(),
    )]));
}

/// Resolves the session cursor theme exactly as the X11 session does and exports it, so `XWayland`,
/// the X11 clients and this compositor share it. Must run before any thread or child starts.
pub fn export_session_theme(saved_theme: Option<&str>, saved_size: u32) {
    // `vars()` panics when any entry is not valid Unicode; a cursor theme lookup only needs
    // the UTF-8 entries, so a stray non-UTF-8 variable is skipped instead of aborting startup.
    let existing: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let home = existing
        .get("HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| PathBuf::from("/root"), PathBuf::from);
    let bindir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("/usr/bin"));
    let paths = flamewm_session_core::default_paths_from_home(bindir, home);
    let environment = cursor_env(&paths, &existing, saved_theme, saved_size);
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: cursor theme={} size={}",
        environment.get("XCURSOR_THEME").map_or("", String::as_str),
        environment.get("XCURSOR_SIZE").map_or("", String::as_str)
    );
    flamewm_session_core::apply_current_process_env(&environment);
    sync_fallback_theme(environment.get("XCURSOR_THEME").map_or("", String::as_str));
}

/// Keeps the runtime `default` cursor theme pointing at `theme` and, at startup only, puts its root
/// on the process `XCURSOR_PATH` when the session began without it. Startup runs before the
/// compositor spawns threads, the one place `apply_current_process_env` may change the environment.
/// Apps that fall back to `default` (Electron/Chromium, some Qt paths) then get the selected theme.
pub fn sync_fallback_theme(theme: &str) {
    if let Some(new_path) = write_fallback_theme(theme) {
        flamewm_session_core::apply_current_process_env(&BTreeMap::from([(
            "XCURSOR_PATH".to_owned(),
            new_path,
        )]));
    }
}

/// Live-change variant: rewrites the fallback file for `theme` and leaves the environment alone.
/// Later launches already see the root on `XCURSOR_PATH`, because startup put it there.
pub fn refresh_fallback_theme(theme: &str) {
    let _ = write_fallback_theme(theme);
}

fn write_fallback_theme(theme: &str) -> Option<String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let explicit = std::env::var_os("FLAMEWM_CURSOR_PATH").is_some_and(|value| !value.is_empty());
    let path = std::env::var("XCURSOR_PATH").unwrap_or_default();
    match flamewm_session_core::cursor_fallback::sync_session_fallback(
        runtime.as_deref(),
        explicit,
        theme,
        &path,
    ) {
        Ok(new_path) => new_path,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: cursor fallback theme not written: {error}"
            );
            None
        }
    }
}

/// The cursor environment this session exports, computed without touching the process env so it can
/// be asserted directly.
fn cursor_env(
    paths: &flamewm_session_core::SessionPaths,
    existing: &BTreeMap<String, String>,
    saved_theme: Option<&str>,
    saved_size: u32,
) -> BTreeMap<String, String> {
    let mut environment = flamewm_session_core::cursor_environment(paths, existing, None);
    if let Some(saved) = saved_theme.filter(|saved| !saved.trim().is_empty()) {
        let search_path = environment.get("XCURSOR_PATH").cloned().unwrap_or_default();
        environment.insert(
            "XCURSOR_THEME".to_owned(),
            flamewm_session_core::resolve_cursor_theme(saved, &search_path),
        );
    }
    // `XCURSOR_SIZE` is the one value the theme resolver, XWayland, every X11 client and this
    // compositor's own `Cursors` all read, so the saved `cursorSize` has to land here.
    environment.insert("XCURSOR_SIZE".to_owned(), saved_size.to_string());
    environment
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_theme_changes_invalidate_named_images_only_once() {
        let mut cursors = Cursors::from_env();
        let initial = cursors.generation();
        assert!(!cursors.sync_theme("", ""));
        assert_eq!(cursors.generation(), initial);
        assert!(cursors.set_theme("flamewm-test-missing-cursor-theme"));
        assert_ne!(cursors.generation(), initial);
        let changed = cursors.generation();
        assert!(!cursors.set_theme("flamewm-test-missing-cursor-theme"));
        assert_eq!(cursors.generation(), changed);
    }

    #[test]
    fn hardware_is_the_default_when_the_output_has_a_cursor_plane() {
        assert_eq!(
            choose_cursor_path(None, true),
            (CursorPath::Hardware, "cursor-plane")
        );
        assert_eq!(
            choose_cursor_path(Some("bogus"), true),
            (CursorPath::Hardware, "cursor-plane")
        );
    }

    #[test]
    fn software_is_the_fallback_without_a_cursor_plane() {
        assert_eq!(
            choose_cursor_path(None, false),
            (CursorPath::Software, "no-cursor-plane")
        );
    }

    #[test]
    fn env_override_wins_in_both_directions() {
        assert_eq!(
            choose_cursor_path(Some(" Software "), true),
            (CursorPath::Software, "env-override")
        );
        assert_eq!(
            choose_cursor_path(Some("hardware"), true),
            (CursorPath::Hardware, "env-override")
        );
        // Forcing hardware without a plane is reported, because the compositor then composes it.
        assert_eq!(
            choose_cursor_path(Some("hardware"), false),
            (CursorPath::Hardware, "env-override-no-cursor-plane")
        );
    }

    #[test]
    fn prefer_hw_cursor_is_opt_in_only() {
        assert!(!prefer_hw_cursor_enabled(None));
        assert!(!prefer_hw_cursor_enabled(Some("")));
        assert!(!prefer_hw_cursor_enabled(Some("0")));
        assert!(!prefer_hw_cursor_enabled(Some("maybe")));
        assert!(prefer_hw_cursor_enabled(Some(" 1 ")));
        assert!(prefer_hw_cursor_enabled(Some("TRUE")));
        assert!(prefer_hw_cursor_enabled(Some("on")));
        assert!(prefer_hw_cursor_enabled(Some("yes")));
    }

    #[test]
    fn prefer_hw_override_never_claims_a_missing_plane() {
        // Disabled: every refusal stays software, exactly as before.
        assert!(!prefer_hw_override(false, "no-argb8888"));
        assert!(!prefer_hw_override(false, "no-cursor-size"));
        // Enabled: only the format and size refusals flip to hardware.
        assert!(prefer_hw_override(true, "no-argb8888"));
        assert!(prefer_hw_override(true, "no-cursor-size"));
        assert!(!prefer_hw_override(true, "no-cursor-plane"));
        assert!(!prefer_hw_override(true, "env-override"));
        assert!(!prefer_hw_override(true, "cursor-plane"));
    }

    #[test]
    fn only_hardware_offers_the_cursor_plane_kind() {
        assert_eq!(scanout_kind(CursorPath::Hardware), Kind::Cursor);
        assert_eq!(scanout_kind(CursorPath::Software), Kind::Unspecified);
    }

    #[test]
    fn the_first_output_decides_the_path_once() {
        let mut cursors = Cursors::from_env();
        assert_eq!(cursors.path(), CursorPath::Hardware);
        assert_eq!(
            cursors.decide_path(None, false),
            Some((CursorPath::Software, "no-cursor-plane"))
        );
        // A later output with a plane does not flip the decision or log again.
        assert_eq!(cursors.decide_path(None, true), None);
        assert_eq!(cursors.path(), CursorPath::Software);
    }

    #[test]
    fn prewarm_shapes_are_distinct_and_bounded() {
        let mut seen = std::collections::HashSet::new();
        for icon in PREWARM_SHAPES {
            assert!(seen.insert(*icon), "{} listed twice", icon.name());
        }
        assert_eq!(PREWARM_SHAPES.len(), 36, "every CursorIcon standard shape");
    }

    #[test]
    fn prewarm_caches_every_shape_once_even_with_no_theme() {
        let mut cursors = Cursors {
            theme_name: "flamewm-no-such-theme".to_owned(),
            requested_theme: None,
            generation: 0,
            themes: vec![xcursor::CursorTheme::load("flamewm-no-such-theme")],
            size: DEFAULT_SIZE,
            named: HashMap::new(),
            warmed: Vec::new(),
            fallback: fallback_arrow(),
            path: CursorPath::Hardware,
            kind: scanout_kind(CursorPath::Hardware),
            path_decided: false,
        };
        cursors.prewarm();
        assert_eq!(cursors.named.len(), PREWARM_SHAPES.len());
        // A second pass finds everything cached and does not grow the cache.
        cursors.prewarm();
        assert_eq!(cursors.named.len(), PREWARM_SHAPES.len());
    }

    #[test]
    fn fallback_arrow_is_a_complete_premultiplied_image() {
        let (pixels, width, height) = fallback_pixels();
        assert_eq!(FALLBACK_ARROW.len(), height as usize);
        assert!(FALLBACK_ARROW.iter().all(|row| row.len() == width as usize));
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        for pixel in pixels.as_chunks::<4>().0 {
            assert!(pixel[..3].iter().all(|channel| *channel <= pixel[3]));
        }
        assert_eq!(
            &pixels[..4],
            &[0x00, 0x00, 0x00, 0xff],
            "hotspot pixel is the outline"
        );
    }

    #[test]
    fn greeter_cursor_path_names_only_system_directories() {
        assert!(
            GREETER_CURSOR_PATH
                .split(':')
                .all(|dir| dir.starts_with("/usr/")),
            "greeter cursor search reads a non-system directory: {GREETER_CURSOR_PATH}"
        );
    }

    #[test]
    fn saved_size_reaches_the_exported_environment() {
        // The compositor's own `Cursors` and every X11 client read `XCURSOR_SIZE`, so the saved
        // `cursorSize` must land there rather than only in the settings file.
        let paths = flamewm_session_core::default_paths_from_home(
            PathBuf::from("/usr/bin"),
            PathBuf::from("/home/u"),
        );
        for size in [24u32, 32, 48, 64] {
            let environment = cursor_env(&paths, &BTreeMap::new(), Some("Adwaita"), size);
            assert_eq!(
                environment.get("XCURSOR_SIZE").map(String::as_str),
                Some(size.to_string().as_str()),
                "saved size {size} must reach XCURSOR_SIZE"
            );
        }
        // No saved theme and the default size still produce a usable cursor environment.
        let environment = cursor_env(&paths, &BTreeMap::new(), None, DEFAULT_SIZE);
        assert_eq!(
            environment.get("XCURSOR_SIZE").map(String::as_str),
            Some("24")
        );
    }

    #[test]
    fn a_missing_theme_still_yields_a_cursor() {
        let mut cursors = Cursors {
            theme_name: "flamewm-no-such-theme".to_owned(),
            requested_theme: None,
            generation: 0,
            themes: vec![xcursor::CursorTheme::load("flamewm-no-such-theme")],
            size: DEFAULT_SIZE,
            named: HashMap::new(),
            warmed: Vec::new(),
            fallback: fallback_arrow(),
            path: CursorPath::Hardware,
            kind: scanout_kind(CursorPath::Hardware),
            path_decided: false,
        };
        let _ = cursors.named(CursorIcon::Pointer, DEFAULT_SIZE);
        assert!(
            cursors
                .named
                .contains_key(&(CursorIcon::Pointer, DEFAULT_SIZE)),
            "the lookup is remembered"
        );
    }

    #[test]
    fn fit_frame_reaches_the_device_size_and_keeps_premultiplied_pixels() {
        // A 2x2 opaque frame at theme size 2 drawn at device size 4: 4x4, hotspot doubled, still opaque.
        let frame = Frame {
            width: 2,
            height: 2,
            hotspot: Point::from((1, 1)),
            pixels: vec![255; 16],
        };
        let fitted = fit_frame(frame, 2, 4);
        assert_eq!((fitted.width, fitted.height), (4, 4));
        assert_eq!(fitted.hotspot, Point::from((2, 2)));
        assert_eq!(fitted.pixels.len(), 64);
        assert!(fitted.pixels.iter().all(|&byte| byte == 255));
        // The Breeze case: a 36 image asked for 38 device pixels is 38 wide, not 36.
        let breeze = Frame {
            width: 36,
            height: 36,
            hotspot: Point::from((0, 0)),
            pixels: vec![0; 36 * 36 * 4],
        };
        let fitted = fit_frame(breeze, 36, 38);
        assert_eq!((fitted.width, fitted.height), (38, 38));
        assert_eq!(fitted.pixels.len(), 38 * 38 * 4);
        // An exact size is passed through untouched.
        let exact = Frame {
            width: 4,
            height: 4,
            hotspot: Point::from((1, 2)),
            pixels: vec![7; 64],
        };
        let same = fit_frame(exact, 4, 4);
        assert_eq!((same.width, same.hotspot.x, same.hotspot.y), (4, 1, 2));
    }

    #[test]
    fn device_size_is_the_nominal_size_times_the_output_scale() {
        assert_eq!(device_cursor_size(24, 1.0), 24);
        assert_eq!(device_cursor_size(24, 1.25), 30);
        assert_eq!(device_cursor_size(24, 1.5), 36);
        assert_eq!(device_cursor_size(24, 2.0), 48);
        // A bad scale is unscaled, never zero or a panic.
        assert_eq!(device_cursor_size(24, 0.0), 24);
        assert_eq!(device_cursor_size(24, f64::NAN), 24);
        assert_eq!(device_cursor_size(24, -1.0), 24);
        // Kept in the decodable range.
        assert_eq!(device_cursor_size(24, 100.0), *SIZE_RANGE.end());
    }

    #[test]
    fn named_hotspot_is_device_pixels_and_is_not_scaled_again() {
        // Hotspot (2, 3) in the device image; pointer (10, 20) logical at 2x: (20 - 2, 40 - 3).
        let origin = named_origin(Point::from((10.0, 20.0)), Point::from((2, 3)), 2.0);
        assert_eq!(origin, Point::from((18.0, 37.0)));
    }

    #[test]
    fn real_progress_cursor_keeps_alpha_and_never_turns_clear_pixels_black() {
        // The shipped `progress` cursor: the busy pointer the user sees when a folder opens.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/cursors/cursors/progress"
        );
        let data = std::fs::read(path).expect("shipped progress cursor");
        for size in [24u32, 32, 48] {
            let frame = decode_frame(&data, size).expect("frame decodes");
            assert_eq!(
                frame.pixels.len(),
                (frame.width * frame.height * 4) as usize
            );
            let mut clear = 0usize;
            for pixel in frame.pixels.as_chunks::<4>().0 {
                // Argb8888 memory order is B, G, R, A.
                let (b, g, r, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
                assert!(
                    r <= a && g <= a && b <= a,
                    "premultiplied: channel above alpha"
                );
                if a == 0 {
                    clear += 1;
                    assert_eq!(
                        pixel,
                        &[0, 0, 0, 0],
                        "a clear pixel must stay fully transparent, not opaque black"
                    );
                }
            }
            assert!(clear > 0, "the busy cursor has transparent margin");
        }
    }

    #[test]
    fn decoded_pixels_are_the_file_words_unchanged() {
        // Identity: xcursor file words are B,G,R,A bytes, the same order as Argb8888 in memory.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/cursors/cursors/progress"
        );
        let data = std::fs::read(path).expect("shipped progress cursor");
        let frame = decode_frame(&data, 24).expect("frame decodes");
        let images = xcursor::parser::parse_xcursor(&data).expect("parses");
        let image = images
            .iter()
            .find(|image| image.size == 24)
            .expect("24px frame");
        assert_eq!(frame.pixels[..], image.pixels_rgba[..frame.pixels.len()]);
        assert_eq!(frame.hotspot, Point::from((4, 4)));
    }

    #[test]
    fn integer_scale_origin_is_pointer_minus_hotspot_times_scale() {
        let origin = cursor_origin(Point::from((10.0, 20.0)), Point::from((2, 3)), 2.0);
        assert_eq!(origin, Point::from((16, 34)));
    }

    #[test]
    fn fractional_scale_keeps_the_pointer_fraction_before_scaling() {
        // 10.6 * 1.25 = 13.25 -> 13. Rounding to logical 11 first would give 13.75 -> 14.
        let origin = cursor_origin(Point::from((10.6, 0.0)), Point::from((0, 0)), 1.25);
        assert_eq!(origin, Point::from((13, 0)));
    }

    #[test]
    fn hotspot_is_scaled_with_the_same_single_rounding() {
        // (5 - 1) * 1.5 = 6 on both axes.
        let origin = cursor_origin(Point::from((5.0, 5.0)), Point::from((1, 1)), 1.5);
        assert_eq!(origin, Point::from((6, 6)));
    }
}
