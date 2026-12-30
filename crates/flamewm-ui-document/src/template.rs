use std::borrow::Cow;
use std::sync::Arc;

use flamewm_render_core::{Color, RuntimeDocument, WindowBackdropRequest};
use flamewm_ui_core::style::UiLayer;

/// Answers whether the window currently owns typed keys (a text field or a shortcut recorder).
/// While it answers `true`, keyboard focus passes every key through unchanged.
pub type KeyboardCapture = Box<dyn Fn() -> bool>;

pub struct UiDocument {
    document: RuntimeDocument,
    /// Whole-window pseudo-transparency, consumed when the window is created.
    window_backdrop: Option<flamewm_render_core::backdrop::WindowBackdrop>,
    /// Opt-in XDND (drop target + drag source) for the window created from this document.
    file_drop_target: bool,
    /// Opt-in keyboard focus (Tab traversal, Enter/Space activation) for the window.
    keyboard_focus: bool,
    /// Optional owner-state gate consulted per key while keyboard focus is on.
    keyboard_capture: Option<KeyboardCapture>,
}

pub struct UiDocumentView<'a> {
    pub(crate) document: &'a mut RuntimeDocument,
    /// Outgoing-drag request slot; `None` for windows without XDND.
    pub(crate) file_drag: Option<flamewm_render_core::backdrop::FileDragSlot>,
}

impl UiDocument {
    /// The compiled document a renderer paints. Consumed once when the window is created.
    #[must_use]
    pub fn into_parts(
        self,
    ) -> (
        RuntimeDocument,
        Option<flamewm_render_core::backdrop::WindowBackdrop>,
        bool,
        bool,
        Option<KeyboardCapture>,
    ) {
        (
            self.document,
            self.window_backdrop,
            self.file_drop_target,
            self.keyboard_focus,
            self.keyboard_capture,
        )
    }
}

impl<'a> UiDocumentView<'a> {
    /// The current client viewport in logical pixels, once the host has laid it out.
    #[must_use]
    pub fn live_viewport(&self) -> Option<(f32, f32)> {
        self.document.live_viewport()
    }

    /// Requests a window backdrop change after the window exists (`None` removes it). The X11 loop
    /// applies it in the same reactor turn, and an unchanged spec repaints nothing.
    pub fn request_window_backdrop(
        &mut self,
        backdrop: Option<flamewm_render_core::backdrop::WindowBackdrop>,
    ) {
        self.document.request_window_backdrop(backdrop);
    }

    /// Sets the window title shown by the WM and taskbar (`_NET_WM_NAME` and `WM_NAME`). The X11 loop
    /// writes it after this callback returns, and only when the text differs from the title already set.
    pub fn window_title(&mut self, title: &str) {
        self.document.request_window_title(title);
    }

    /// Builds a view over `document` for a backend that owns the drag slot.
    #[must_use]
    pub fn from_runtime(
        document: &'a mut RuntimeDocument,
        file_drag: Option<flamewm_render_core::backdrop::FileDragSlot>,
    ) -> Self {
        Self {
            document,
            file_drag,
        }
    }
}

impl UiDocumentView<'_> {
    /// Replaces the window's document with `next` (for example a larger pool). The caller must rewrite every
    /// node it owns afterwards. Window-level state survives the swap: the pending backdrop, close and title
    /// requests, the output scale, text scale, global font size offset and bold, text shadow, UI font
    /// family, last layout extent and the colour variables the window overrode. Keyboard focus restarts
    /// (the node indices belong to the old tree). `next`'s window flags are ignored: they were consumed
    /// when the window was created from the first document.
    pub fn replace_document(&mut self, next: UiDocument) {
        let carried = CarriedWindowState::capture(self.document);
        self.document
            .replace_compiled_document(next.document.document);
        carried.restore(self.document);
    }

    /// The document a backend paints for this event.
    #[must_use]
    pub fn runtime_document(&mut self) -> &mut RuntimeDocument {
        self.document
    }

    /// Starts a modal XDND drag of `paths` (absolute local files) from this window. The drag
    /// runs after the current event is handled and blocks the window until it ends.
    /// Requires a window opted in with `UiDocument::with_file_drop_target`.
    pub fn begin_file_drag(&mut self, paths: Vec<std::path::PathBuf>) -> Result<(), String> {
        let Some(slot) = self.file_drag.as_ref() else {
            return Err("window was not opened with file drop support".into());
        };
        if paths.is_empty() || !paths.iter().all(|path| path.is_absolute()) {
            return Err("file drag needs a non-empty list of absolute paths".into());
        }
        *slot.borrow_mut() = Some(paths);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// A determinate progress bar: `fraction` of the node width (`0.0..=1.0`) painted in `color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiProgress {
    pub fraction: f32,
    pub color: UiColor,
}

impl UiColor {
    /// Colour from `0xRRGGBB` with the given alpha.
    #[must_use]
    pub const fn from_rgb(rgb: u32, alpha: u8) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as u8,
            g: ((rgb >> 8) & 0xff) as u8,
            b: (rgb & 0xff) as u8,
            a: alpha,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeImage {
    pub source: String,
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) RGBA8 in row-major order. Dynamic/app
    /// icons carry real alpha here; no magenta color-key is consulted.
    pub pixels: Vec<u8>,
}

impl RuntimeImage {
    /// The one constructor every raster source maps through (straight RGBA8 pixels).
    #[must_use]
    pub fn new(source: String, width: u32, height: u32, pixels: Vec<u8>) -> Self {
        Self {
            source,
            width,
            height,
            pixels,
        }
    }

    #[must_use]
    pub fn from_rgba(source: String, image: flamewm_image_core::RgbaImage) -> Self {
        Self::new(source, image.width, image.height, image.pixels)
    }

    #[must_use]
    pub fn is_fully_opaque(&self) -> bool {
        flamewm_image_core::rgba8_fully_opaque(&self.pixels)
    }
}

pub trait UiDocumentAccess {
    fn text(&mut self, id: &str, text: String) -> Result<(), String>;
    /// Starts a modal XDND drag of `paths`; only windows opened with file drop support can.
    fn begin_file_drag(&mut self, _paths: Vec<std::path::PathBuf>) -> Result<(), String> {
        Err("window was not opened with file drop support".into())
    }
    /// Asks the window to close itself, as its close button does. The window loop applies it after
    /// the event, so a key handler never tears the window down mid-dispatch.
    fn request_close(&mut self) {}
    /// Action of the focused control (`None` when nothing focused or it has no action). Lets a
    /// handler route arrow keys to the slider that has keyboard focus, as WAI-ARIA requires.
    fn focused_action(&self) -> Option<&str> {
        None
    }
    /// Gives the node `id` the keyboard focus ring (`None` clears it, and so does a node that cannot take
    /// focus). Windows that route Tab themselves (no keyboard-focus owner) use this to paint the focused
    /// control's `:focus-visible` style.
    fn set_focus_node(&mut self, _id: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    /// Like `text`, but borrows: unchanged text costs no allocation. The default forwards to `text`.
    fn text_ref(&mut self, id: &str, text: &str) -> Result<(), String> {
        self.text(id, text.to_owned())
    }
    fn image_rgb8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String>;
    fn image_rgba8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String>;
    /// Like `image_rgba8`, but the document keeps `pixels` by shared handle instead of copying them.
    /// The default hands `image_rgba8` an owned `Vec`: it moves the buffer out when the handle is the
    /// only one, and copies it only while the caller still holds another clone.
    fn image_rgba8_shared(
        &mut self,
        id: &str,
        source: String,
        width: u32,
        height: u32,
        pixels: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        let pixels = Arc::try_unwrap(pixels).unwrap_or_else(|shared| Vec::clone(&shared));
        self.image_rgba8(
            id,
            RuntimeImage {
                source,
                width,
                height,
                pixels,
            },
        )
    }
    /// Slice-backed twin of `image_rgba8_shared`: keeps an `Arc<[u8]>` without copying it when
    /// the document supports the slice path. The default copies into a `Vec` and forwards; it is
    /// only the fallback for implementors that accept owned `Vec`s. Every implementor that keeps
    /// images overrides this method (`UiDocument`, `UiDocumentView`, and the forwarding wrappers),
    /// so production uploads share the caller's buffer from the icon cache to the render document.
    fn image_rgba8_shared_slice(
        &mut self,
        id: &str,
        source: String,
        width: u32,
        height: u32,
        pixels: Arc<[u8]>,
    ) -> Result<(), String> {
        self.image_rgba8_shared(id, source, width, height, Arc::new(pixels.to_vec()))
    }
    /// Like `image_rgba8_shared`, for a fresh `Arc` each frame: the document treats a new handle as
    /// a change without comparing pixels. The default forwards to `image_rgba8_shared`.
    fn image_rgba8_fresh_shared(
        &mut self,
        id: &str,
        source: String,
        width: u32,
        height: u32,
        pixels: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        self.image_rgba8_shared(id, source, width, height, pixels)
    }
    /// Restores the node's compiled (packaged) image. Documents without image overrides ignore it.
    fn image_reset(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Revision of the node's own image override: `None` when the node shows no override (compiled
    /// image or none). A projection records it after painting and compares it before skipping a
    /// paint, so a node whose paint was lost (rebuilt or cleared document) is repainted. Documents
    /// that cannot tell return `None`, which callers treat as "repaint".
    fn image_revision_of(&self, _id: &str) -> Option<u64> {
        None
    }
    fn visible(&mut self, id: &str, visible: bool) -> Result<(), String>;
    fn toggle(&mut self, track_id: &str, knob_id: &str, checked: bool) -> Result<(), String>;
    fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String>;
    fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String>;
    /// Layout box `(x, y, width, height)` of node `id` at CSS `viewport`, after every edit so far.
    /// `None` when the id is absent or the backend cannot lay out.
    fn layout_box(&self, _id: &str, _viewport: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
        None
    }
    fn background(&mut self, id: &str, color: UiColor) -> Result<(), String>;
    /// Set a node's hover fill while retaining its projected normal fill.
    fn hover_background(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn border(&mut self, id: &str, color: UiColor) -> Result<(), String>;
    /// Select the visible surface node used for native window shaping.
    fn surface_root(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Corner radius in px for a surface root. Documents without shape support ignore it.
    fn corner_radius(&mut self, _id: &str, _radius_px: f32) -> Result<(), String> {
        Ok(())
    }
    /// Inner padding in px on all edges of a surface root; `None` restores the style padding.
    /// Documents without padding support ignore it.
    fn surface_padding(&mut self, _id: &str, _padding_px: Option<f32>) -> Result<(), String> {
        Ok(())
    }
    /// Font family for one element's text, for example a Fonts preview in the chosen family. `None`
    /// keeps the document family. Documents without per-node families ignore it.
    fn text_family(&mut self, _id: &str, _family: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    /// Blurred root backdrop under a translucent node (`Some(0)` or `None` clears). Documents
    /// without node backdrop support ignore it.
    fn node_backdrop(&mut self, _id: &str, _blur_percent: Option<u8>) -> Result<(), String> {
        Ok(())
    }
    /// Determinate progress bar painted over node `id`'s own background, left to right, clipped to
    /// its corner radius. `None` removes it. Documents without progress support ignore it.
    fn progress_fill(&mut self, _id: &str, _fill: Option<UiProgress>) -> Result<(), String> {
        Ok(())
    }
    fn foreground(&mut self, id: &str, color: UiColor) -> Result<(), String>;
    fn background_clear(&mut self, id: &str) -> Result<(), String>;
    fn border_clear(&mut self, id: &str) -> Result<(), String>;
    fn foreground_clear(&mut self, id: &str) -> Result<(), String>;
    fn font_size(&mut self, id: &str, size_px: f32) -> Result<(), String>;
    fn font_weight(&mut self, id: &str, weight: u16) -> Result<(), String>;
    /// Fades `id` and its descendants to `opacity` (0..=1). Documents without support ignore it.
    fn opacity(&mut self, _id: &str, _opacity: f32) -> Result<(), String> {
        Ok(())
    }
    /// Sets global UI typography after authored and per-node style declarations.
    fn ui_font_defaults(&mut self, _size_offset: f32, _bold: bool) -> Result<(), String> {
        Ok(())
    }
    /// Scales every font size by `scale` (1.0 = unchanged). Documents without support ignore it.
    fn ui_text_scale(&mut self, _scale: f32) -> Result<(), String> {
        Ok(())
    }
    /// Global on/off for the shared text shadow. Documents without support ignore it.
    fn ui_text_shadow(&mut self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    fn font_family(&mut self, _family: String) -> Result<(), String> {
        Err("font family projection is unsupported by this document access".to_string())
    }
    fn color_variable(&mut self, _name: &str, _color: UiColor) -> Result<(), String> {
        Err("color variable projection is unsupported by this document access".to_string())
    }
    /// Foreground read from colour custom property `name` (e.g. `--weather-sun`), so the value
    /// follows the stylesheet `:root` and `color_variable`.
    fn foreground_variable(&mut self, _id: &str, _name: &str) -> Result<(), String> {
        Err("foreground variable projection is unsupported by this document access".to_string())
    }
    fn overflow(
        &mut self,
        id: &str,
        x: flamewm_render_core::Overflow,
        y: flamewm_render_core::Overflow,
    ) -> Result<(), String>;
    fn layer(&mut self, id: &str, layer: UiLayer) -> Result<(), String>;
    /// Sets accessibility attribute `name` (for example `aria-label`) on node `id`. Backends with a
    /// node attribute store override it; the default refuses so a caller never assumes a silent drop.
    fn attribute(&mut self, _id: &str, _name: &str, _value: &str) -> Result<(), String> {
        Err("attribute projection is unsupported by this document access".to_string())
    }
}

impl UiDocument {
    fn new(document: RuntimeDocument) -> Self {
        Self {
            document,
            window_backdrop: None,
            file_drop_target: false,
            keyboard_focus: false,
            keyboard_capture: None,
        }
    }

    /// Opts the window into XDND: it advertises `XdndAware`, reports files dropped from other
    /// applications as `UiControllerEvent::Drag`, and can start outgoing file drags with
    /// `UiDocumentView::begin_file_drag`. Windows without this are unaffected.
    #[must_use]
    pub fn with_file_drop_target(mut self) -> Self {
        self.file_drop_target = true;
        self
    }

    /// Opts the window into keyboard focus: Tab / Shift+Tab move focus over elements with a
    /// `data-action`, and Enter / Space dispatch the focused element's action. The focus ring
    /// paints through `:focus-visible`. Windows without this keep every key unchanged.
    #[must_use]
    pub fn with_keyboard_focus(mut self) -> Self {
        self.keyboard_focus = true;
        self
    }

    /// Installs the capture gate for keyboard focus. Return `true` while the window's own state
    /// takes typed keys (an open text field, an armed shortcut recorder): focus then leaves Tab,
    /// Enter and Space to that state. Without a gate, focus never yields.
    #[must_use]
    pub fn with_keyboard_capture(mut self, capture: impl Fn() -> bool + 'static) -> Self {
        self.keyboard_capture = Some(Box::new(capture));
        self
    }

    /// Lays the wallpaper under the whole window (blurred per `blur_percent`) so translucent
    /// fills (`surfaceOpacity` < 100) show the desktop behind a Normal window. Opaque specs
    /// install nothing. Capture failure keeps the straight-colour fallback.
    #[must_use]
    pub fn with_window_backdrop(
        mut self,
        backdrop: flamewm_render_core::backdrop::WindowBackdrop,
    ) -> Self {
        self.window_backdrop = backdrop.is_translucent().then_some(backdrop);
        self
    }

    /// Whether an ID exists in the decoded retained UI scene (no layout or mutation).
    #[must_use]
    pub fn has_node(&self, id: &str) -> bool {
        self.document.node_by_id(id).is_some()
    }

    /// Layout box `(x, y, width, height)` of a node by id, laid out in a CSS
    /// viewport of `viewport` (the same viewport the render path lays out at).
    /// Read-only: owned by `flamewm_render_core::LayoutEngine`. `None` when the
    /// id is absent from the template.
    pub fn layout_box_by_id(&self, id: &str, viewport: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
        layout_box_in(&self.document, id, viewport)
    }

    pub fn text(&mut self, id: &str, text: String) -> Result<(), String> {
        self.document.set_text(id, text)
    }

    pub fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
        self.document.set_visible(id, visible)
    }

    pub fn image_rgb8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
        self.image_rgba8(id, image)
    }

    pub fn image_rgba8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
        replace_rgba8(&mut self.document, id, image)
    }

    pub fn toggle(&mut self, track_id: &str, knob_id: &str, checked: bool) -> Result<(), String> {
        set_toggle(&mut self.document, track_id, knob_id, checked)
    }

    pub fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String> {
        self.document.set_position_px(id, left, top)
    }

    pub fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String> {
        self.document.set_size_px(id, width, height)
    }

    pub fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.document.set_background_color(id, color.into())
    }

    pub fn hover_background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.document.set_hover_background_color(id, color.into())
    }

    pub fn border(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.document.set_border_color(id, color.into())
    }

    pub fn foreground(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.document
            .set_foreground_color(id, flamewm_render_core::ColorValue::Literal(color.into()))
    }

    pub fn foreground_variable(&mut self, id: &str, name: &str) -> Result<(), String> {
        self.document.set_foreground_variable(id, name)
    }

    pub fn background_clear(&mut self, id: &str) -> Result<(), String> {
        self.document.clear_background_color(id)
    }

    pub fn border_clear(&mut self, id: &str) -> Result<(), String> {
        self.document.clear_border_color(id)
    }

    pub fn foreground_clear(&mut self, id: &str) -> Result<(), String> {
        self.document.clear_foreground_color(id)
    }

    pub fn overflow(
        &mut self,
        id: &str,
        x: flamewm_render_core::Overflow,
        y: flamewm_render_core::Overflow,
    ) -> Result<(), String> {
        self.document.set_overflow(id, x, y)
    }

    pub fn font_size(&mut self, id: &str, size_px: f32) -> Result<(), String> {
        self.document.set_font_size_px(id, size_px)
    }

    pub fn font_weight(&mut self, id: &str, weight: u16) -> Result<(), String> {
        self.document.set_font_weight(id, weight)
    }

    pub fn ui_font_defaults(&mut self, size_offset: f32, bold: bool) -> Result<(), String> {
        self.document.set_ui_font_defaults(size_offset, bold)
    }

    pub fn ui_text_scale(&mut self, scale: f32) -> Result<(), String> {
        self.document.set_ui_text_scale(scale)
    }

    pub fn ui_text_shadow(&mut self, enabled: bool) -> Result<(), String> {
        self.document.set_ui_text_shadow(enabled);
        Ok(())
    }

    pub fn font_family(&mut self, family: String) -> Result<(), String> {
        self.document.set_ui_font_family(family)
    }

    pub fn layer(&mut self, id: &str, layer: UiLayer) -> Result<(), String> {
        self.document.set_z_index(id, layer.z_index())
    }
}

/// Shared `UiDocumentAccess` method bodies. `self.document` is either an owned
/// `RuntimeDocument` or a `&mut RuntimeDocument`; both auto-deref to the same calls.
macro_rules! document_access_methods {
    () => {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            self.document.set_text(id, text)
        }

        fn text_ref(&mut self, id: &str, text: &str) -> Result<(), String> {
            self.document.set_text_ref(id, text)
        }

        #[allow(clippy::mut_mut)]
        fn image_rgb8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
            replace_rgba8(&mut self.document, id, image)
        }

        #[allow(clippy::mut_mut)]
        fn image_rgba8(&mut self, id: &str, image: RuntimeImage) -> Result<(), String> {
            replace_rgba8(&mut self.document, id, image)
        }

        #[allow(clippy::mut_mut)]
        fn image_rgba8_shared(
            &mut self,
            id: &str,
            source: String,
            width: u32,
            height: u32,
            pixels: Arc<Vec<u8>>,
        ) -> Result<(), String> {
            replace_rgba8_shared(&mut self.document, id, source, width, height, pixels)
        }

        #[allow(clippy::mut_mut)]
        fn image_rgba8_shared_slice(
            &mut self,
            id: &str,
            source: String,
            width: u32,
            height: u32,
            pixels: Arc<[u8]>,
        ) -> Result<(), String> {
            replace_rgba8_shared_slice(&mut self.document, id, source, width, height, pixels)
        }

        #[allow(clippy::mut_mut)]
        fn image_rgba8_fresh_shared(
            &mut self,
            id: &str,
            source: String,
            width: u32,
            height: u32,
            pixels: Arc<Vec<u8>>,
        ) -> Result<(), String> {
            replace_rgba8_fresh_shared(&mut self.document, id, source, width, height, pixels)
        }

        fn image_reset(&mut self, id: &str) -> Result<(), String> {
            self.document.clear_image_for_node(id)
        }

        fn image_revision_of(&self, id: &str) -> Option<u64> {
            self.document.node_override_revision(id)
        }

        fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
            self.document.set_visible(id, visible)
        }

        #[allow(clippy::mut_mut)]
        fn toggle(&mut self, track_id: &str, knob_id: &str, checked: bool) -> Result<(), String> {
            set_toggle(&mut self.document, track_id, knob_id, checked)
        }

        fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String> {
            self.document.set_position_px(id, left, top)
        }

        fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String> {
            self.document.set_size_px(id, width, height)
        }

        fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.document.set_background_color(id, color.into())
        }

        fn hover_background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.document.set_hover_background_color(id, color.into())
        }

        fn border(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.document.set_border_color(id, color.into())
        }

        fn corner_radius(&mut self, id: &str, radius_px: f32) -> Result<(), String> {
            self.document.set_border_radius(id, radius_px)
        }

        fn surface_root(&mut self, id: &str) -> Result<(), String> {
            self.document.set_surface_root(id)
        }

        fn surface_padding(&mut self, id: &str, padding_px: Option<f32>) -> Result<(), String> {
            self.document.set_padding_px(id, padding_px)
        }

        fn text_family(&mut self, id: &str, family: Option<&str>) -> Result<(), String> {
            self.document.set_text_family(id, family)
        }

        fn node_backdrop(&mut self, id: &str, blur_percent: Option<u8>) -> Result<(), String> {
            self.document.set_node_backdrop(id, blur_percent)
        }

        fn progress_fill(&mut self, id: &str, fill: Option<UiProgress>) -> Result<(), String> {
            // The document setter already rejects a non-finite fraction with the
            // exact same error, clamps the fraction, and skips the dirty touch
            // when the value is unchanged. Resolving the id here first only made
            // it resolve twice, so hand the raw request straight to the setter.
            self.document.set_progress_fill(
                id,
                fill.map(|fill| flamewm_render_core::ProgressFill {
                    fraction: fill.fraction,
                    color: fill.color.into(),
                }),
            )
        }

        fn foreground(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.document
                .set_foreground_color(id, flamewm_render_core::ColorValue::Literal(color.into()))
        }

        fn foreground_variable(&mut self, id: &str, name: &str) -> Result<(), String> {
            self.document.set_foreground_variable(id, name)
        }

        fn background_clear(&mut self, id: &str) -> Result<(), String> {
            self.document.clear_background_color(id)
        }

        fn border_clear(&mut self, id: &str) -> Result<(), String> {
            self.document.clear_border_color(id)
        }

        fn foreground_clear(&mut self, id: &str) -> Result<(), String> {
            self.document.clear_foreground_color(id)
        }

        fn overflow(
            &mut self,
            id: &str,
            x: flamewm_render_core::Overflow,
            y: flamewm_render_core::Overflow,
        ) -> Result<(), String> {
            self.document.set_overflow(id, x, y)
        }

        fn font_size(&mut self, id: &str, size_px: f32) -> Result<(), String> {
            self.document.set_font_size_px(id, size_px)
        }

        fn font_weight(&mut self, id: &str, weight: u16) -> Result<(), String> {
            self.document.set_font_weight(id, weight)
        }

        fn opacity(&mut self, id: &str, opacity: f32) -> Result<(), String> {
            self.document.set_group_opacity(id, opacity)
        }

        fn ui_font_defaults(&mut self, size_offset: f32, bold: bool) -> Result<(), String> {
            self.document.set_ui_font_defaults(size_offset, bold)
        }

        fn ui_text_scale(&mut self, scale: f32) -> Result<(), String> {
            self.document.set_ui_text_scale(scale)
        }

        fn ui_text_shadow(&mut self, enabled: bool) -> Result<(), String> {
            self.document.set_ui_text_shadow(enabled);
            Ok(())
        }

        fn font_family(&mut self, family: String) -> Result<(), String> {
            self.document.set_ui_font_family(family)
        }

        fn color_variable(&mut self, name: &str, color: UiColor) -> Result<(), String> {
            self.document.set_color_variable(name, color.into())
        }

        fn layer(&mut self, id: &str, layer: UiLayer) -> Result<(), String> {
            self.document.set_z_index(id, layer.z_index())
        }

        fn attribute(&mut self, id: &str, name: &str, value: &str) -> Result<(), String> {
            self.document.set_attribute(id, name, value)
        }
    };
}

impl UiDocumentAccess for UiDocument {
    document_access_methods!();

    fn request_close(&mut self) {
        self.document.request_close();
    }

    // Without this override the trait default answers `Ok(())` and drops the request, so focus set on a
    // template before its window exists would never reach that window.
    fn set_focus_node(&mut self, id: Option<&str>) -> Result<(), String> {
        set_focus_in(&mut self.document, id)
    }

    fn focused_action(&self) -> Option<&str> {
        crate::focus::action_for(self.document.compiled(), self.document.focus()?)
    }

    fn layout_box(&self, id: &str, viewport: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
        self.layout_box_by_id(id, viewport)
    }
}

/// Puts keyboard focus on node `id` (`None` clears it) for either document owner. The id must name a
/// node of the document. A node that cannot take focus clears it instead, the same rule as
/// `FocusOwner::set`, so the ring never sits on a node Enter cannot activate.
fn set_focus_in(document: &mut RuntimeDocument, id: Option<&str>) -> Result<(), String> {
    let node = id
        .map(|id| {
            document
                .node_by_id(id)
                .ok_or_else(|| format!("no node `{id}` to focus"))
        })
        .transpose()?
        .filter(|&index| {
            document
                .compiled()
                .nodes
                .get(index as usize)
                .is_some_and(crate::focus::is_focusable)
        });
    document.set_focus(node);
    Ok(())
}

impl UiDocumentAccess for UiDocumentView<'_> {
    document_access_methods!();

    fn begin_file_drag(&mut self, paths: Vec<std::path::PathBuf>) -> Result<(), String> {
        // The inherent method wins over this trait method in path syntax.
        UiDocumentView::begin_file_drag(self, paths)
    }

    fn request_close(&mut self) {
        self.document.request_close();
    }

    fn set_focus_node(&mut self, id: Option<&str>) -> Result<(), String> {
        set_focus_in(self.document, id)
    }

    fn focused_action(&self) -> Option<&str> {
        let document: &RuntimeDocument = &*self.document;
        crate::focus::action_for(document.compiled(), document.focus()?)
    }

    fn layout_box(&self, id: &str, viewport: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
        layout_box_in(&*self.document, id, viewport)
    }
}

/// Window-level state that a document swap keeps. It belongs to the window, not to the compiled tree:
/// dropping it would lose requests the window has not taken yet, or leave the projection out of step
/// with what the window set.
struct CarriedWindowState {
    backdrop: Option<WindowBackdropRequest>,
    close: bool,
    title: Option<String>,
    live_viewport: Option<(f32, f32)>,
    scale: f32,
    text_scale: f32,
    font_size_offset: f32,
    font_bold: bool,
    text_shadow: bool,
    font_family: String,
    /// Colour variables whose value differs from the replaced document's default: the window's overrides.
    colors: Vec<(Cow<'static, str>, Color)>,
}

impl CarriedWindowState {
    /// Takes the pending requests out of `document` and copies its window-level projection.
    fn capture(document: &mut RuntimeDocument) -> Self {
        let colors: Vec<(Cow<'static, str>, Color)> = document
            .compiled()
            .variables
            .iter()
            .zip(&document.variable_values)
            .filter(|(variable, value)| **value != variable.default)
            .map(|(variable, value)| (variable.name.clone(), *value))
            .collect();
        Self {
            backdrop: document.take_window_backdrop(),
            close: document.take_close_request(),
            title: document.take_window_title(),
            live_viewport: document.live_viewport(),
            scale: document.ui_scale(),
            text_scale: document.ui_text_scale(),
            font_size_offset: document.ui_font_size_offset(),
            font_bold: document.ui_font_bold(),
            text_shadow: document.ui_text_shadow(),
            font_family: document.ui_font_family().to_owned(),
            colors,
        }
    }

    /// Re-applies the captured state to the replacement tree. Each value came from a valid document, so
    /// the setters accept it; a colour name the replacement does not declare is skipped.
    fn restore(self, document: &mut RuntimeDocument) {
        match self.backdrop {
            Some(WindowBackdropRequest::Install(spec)) => {
                document.request_window_backdrop(Some(spec));
            }
            Some(WindowBackdropRequest::Remove) => document.request_window_backdrop(None),
            None => {}
        }
        if let Some(title) = self.title {
            document.request_window_title(&title);
        }
        if self.close {
            document.request_close();
        }
        if let Some(extent) = self.live_viewport {
            document.set_live_viewport(extent);
        }
        document.set_ui_scale(self.scale).ok();
        document.set_ui_text_scale(self.text_scale).ok();
        document
            .set_ui_font_defaults(self.font_size_offset, self.font_bold)
            .ok();
        document.set_ui_text_shadow(self.text_shadow);
        if document.ui_font_family() != self.font_family {
            document.set_ui_font_family(self.font_family).ok();
        }
        for (name, color) in self.colors {
            document.set_color_variable(&name, color).ok();
        }
    }
}

/// Layout box `(x, y, width, height)` of node `id` in `document` at CSS `viewport`. Layout-keyed:
/// paint-only edits (colours) keep the retained boxes valid. Shared by both `UiDocumentAccess` owners.
fn layout_box_in(
    document: &RuntimeDocument,
    id: &str,
    viewport: (f32, f32),
) -> Option<(f32, f32, f32, f32)> {
    let index = document.node_by_id(id)?;
    let layout = document.cached_layout(viewport);
    let rect = layout.boxes.get(index as usize)?.rect;
    Some((rect.x, rect.y, rect.width, rect.height))
}

impl From<UiColor> for flamewm_render_core::Color {
    fn from(color: UiColor) -> Self {
        Self {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a,
        }
    }
}

fn rgb(value: u32) -> flamewm_render_core::Color {
    let color = UiColor::from_rgb(value, 0xff);
    flamewm_render_core::Color::rgb(color.r, color.g, color.b)
}

fn replace_rgba8(
    document: &mut RuntimeDocument,
    id: &str,
    image: RuntimeImage,
) -> Result<(), String> {
    validate_rgba8(&image)?;
    document.replace_image_for_node(id, image.source, image.width, image.height, image.pixels)
}

fn set_toggle(
    document: &mut RuntimeDocument,
    track_id: &str,
    knob_id: &str,
    checked: bool,
) -> Result<(), String> {
    let recipe = flamewm_skin::recipes::toggle::TOGGLE;
    let color = if checked { recipe.on } else { recipe.off };
    document.set_background_color(track_id, rgb(color.0))?;
    let left = if checked {
        recipe.width - recipe.knob - 2
    } else {
        2
    };
    document.set_position_px(knob_id, f32::from(left), 2.0)
}

fn replace_rgba8_shared(
    document: &mut RuntimeDocument,
    id: &str,
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
) -> Result<(), String> {
    validate_dimensions(width, height, pixels.len())?;
    document.replace_image_for_node_shared(id, source, width, height, pixels)
}

fn replace_rgba8_shared_slice(
    document: &mut RuntimeDocument,
    id: &str,
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
) -> Result<(), String> {
    validate_dimensions(width, height, pixels.len())?;
    document.replace_image_for_node_slice_shared(id, source, width, height, pixels)
}

fn replace_rgba8_fresh_shared(
    document: &mut RuntimeDocument,
    id: &str,
    source: String,
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
) -> Result<(), String> {
    validate_dimensions(width, height, pixels.len())?;
    document.replace_image_for_node_fresh_shared(id, source, width, height, pixels)
}

fn validate_rgba8(image: &RuntimeImage) -> Result<(), String> {
    validate_dimensions(image.width, image.height, image.pixels.len())
}

fn validate_dimensions(width: u32, height: u32, len: usize) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("runtime image dimensions must be non-zero".to_string());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "runtime image dimensions overflow".to_string())?;
    if len != expected {
        return Err(format!(
            "runtime image has {len} bytes; expected {expected} (straight RGBA8)"
        ));
    }
    Ok(())
}

/// Decodes an embedded `.rwr` document; image pixels stay borrowed from `bytes`.
pub fn decode_document(bytes: &'static [u8]) -> Result<UiDocument, String> {
    Ok(UiDocument::new(RuntimeDocument::new(
        flamewm_render_core::decode_static(bytes)?,
    )?))
}

/// A renderer document kept behind the UI/X11 boundary.
pub struct UiTemplate {
    document: RuntimeDocument,
}

impl UiTemplate {
    pub fn new(document: UiDocument) -> Self {
        Self {
            document: document.document,
        }
    }

    /// The compiled document a backend hands to its surface runtime.
    #[must_use]
    pub fn into_runtime_document(self) -> RuntimeDocument {
        self.document
    }
}

#[cfg(test)]
mod tests;
