use std::sync::Arc;

use x11rb::protocol::xproto::{Atom, Rectangle, Window};

use crate::chrome::IconImage;
use crate::classifier::WindowKind;
use crate::decoration::policy::Decoration;
use crate::frame::coords::RootRect;
use crate::frame::model::{FrameControl, PlacementMode, PlacementState};
use crate::geometry::Rect;
use crate::size_hints::ClientSizeHints;
use flamewm_integrations_linux::icons::IconKey;

/// Authoritative server-side frame map state: what the WM last requested from
/// the X server. Transitions go through `wm::window_ops::set_frame_mapped`, which
/// pairs them with the expected-unmap count; workspace and minimize state lag
/// mid-flight and are never a substitute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameMap {
    #[default]
    Unmapped,
    Mapped,
}

impl FrameMap {
    #[must_use]
    pub fn is_mapped(self) -> bool {
        matches!(self, Self::Mapped)
    }
}

#[derive(Debug, Clone)]
pub struct ManagedClient {
    pub client: Window,
    pub frame: Window,
    /// Authoritative geometry + mode. Single source of truth for placement.
    pub placement: PlacementState,
    /// Parsed `WM_NORMAL_HINTS` for this client (client-pixel domain).
    pub hints: ClientSizeHints,
    /// Legacy `Rect` mirror of `placement.current`, projected on every
    /// placement write. `wm.rs` hot paths read this; `placement` stays
    /// authoritative.
    pub outer: Rect,
    pub workspace: usize,
    pub title: Arc<str>,
    pub title_text_width: i32,
    /// Cached `_NET_WM_ICON` selection (largest valid image), alpha preserved.
    /// Falls back to the catalog `Icon=` raster (converted to `IconImage`)
    /// resolved from the cached `WM_CLASS` identity; `None` is an empty
    /// slot, never brand artwork.
    pub icon: Option<IconImage>,
    /// Debug reason when the icon slot falls back to `WM_CLASS` identity.
    pub icon_fallback: Option<String>,
    /// Monotonic lifetime/request fence for asynchronous catalog icons.
    pub icon_request_token: u64,
    /// Catalog request currently expected for this client, if any.
    pub catalog_icon_key: Option<IconKey>,
    /// Parsed `WM_CLASS` identity cached at manage time: instance (first
    /// NUL-separated token) and class (second token). Paint never performs
    /// an X round-trip for these; the `_NET_WM_ICON` property path refreshes
    /// them alongside the icon.
    pub wm_instance: Arc<str>,
    pub wm_class: Arc<str>,
    pub transient_for: Option<Window>,
    pub minimized: bool,
    pub sticky: bool,
    /// The demands-attention state was raised by an ICCCM urgency hint. Clearing the hint drops
    /// only that state; a demand from any other source stays until its own writer clears it.
    pub urgency_attention: bool,
    /// Edge-tile resize result for a snapped client; valid only while the placement still matches.
    pub snap_resize: Option<SnapResize>,
    pub ignore_unmap: u8,
    /// Whether the WM last sent the frame a map or an unmap request. This is the
    /// real server-side state, not the workspace or minimize state, which lags mid-flight.
    pub frame_map: FrameMap,
    pub kind: WindowKind,
    /// All-control hover target: `Some` when the pointer is inside the
    /// titlebar over a control button, else `None`. Motion feeds it;
    /// the frame redraws only on change.
    pub hover_control: Option<FrameControl>,
    /// Who draws the frame; `Server` unless the client draws its own (CSD)
    /// or requested no decorations. Non-`Server` clients have no Flame frame.
    pub decoration: Decoration,
    /// Inputs of the last frame shape applied; `None` until first shaped.
    /// Skips the shape requests while the inputs are unchanged.
    pub shaped: Option<ShapeKey>,
    /// Bounding region the WM last installed on the *client* window, as the server normalised it.
    /// The client owns its own `XShape` too, so this is what tells a `ShapeNotify` caused by the
    /// WM's write apart from one where the client replaced the corner mask.
    pub client_shape: Option<Vec<Rectangle>>,
    /// Input-child placements last configured; `None` until first laid out.
    pub input_layout: Option<[crate::wm::lifecycle::ChildPlacement; 12]>,
    /// Last synthetic `ConfigureNotify` payload sent to the client. A repeat with the
    /// same geometry is dropped, so an unchanged configure is not re-sent.
    pub notified: std::cell::Cell<Option<(i16, i16, u16, u16)>>,
    /// `WM_PROTOCOLS` cached on first use; `PropertyNotify` invalidates it. Focus
    /// and close decisions otherwise pay a synchronous `GetProperty` each time.
    pub protocols: std::cell::RefCell<Option<Vec<Atom>>>,
    /// `WM_HINTS` input flag cached on first focus; `None` until read, `Some(None)` when the
    /// hint is absent or unreadable. `PropertyNotify(WM_HINTS)` resets it to `None`.
    #[allow(clippy::option_option)]
    // None unread, Some(None) absent or unreadable; both matter
    pub input_hint: std::cell::Cell<Option<Option<bool>>>,
    /// Frame and client configure payloads last sent by `apply_frame_geometry`; an
    /// unchanged pair skips both `ConfigureWindow` requests.
    #[allow(clippy::type_complexity)] // frame and client configure payloads, read in place
    pub frame_configured: Option<((i32, i32, u32, u32, u32), (i32, i32, u32, u32))>,
    /// The frame is unredirected (`FLAMEWM_UNREDIRECT_FULLSCREEN`), so the server draws it straight
    /// to the screen. Always `false` unless that gate is on and the frame qualifies.
    pub unredirected: bool,
    /// Cached opacity verdict for the opt-in unredirect; cleared on `_NET_WM_WINDOW_OPACITY` change.
    pub opaque_verdict: Option<bool>,
    /// The output the window last sat on while that output was live, so an unplug that moves the
    /// window away is undone when the output returns. `None` until the first output change records it.
    pub home: Option<OutputHome>,
}

/// Where a managed window last sat on a live output. `rect` is its frame rect there and `work_area`
/// that output's work area, so the window keeps its offset when it returns. `away` is the frame rect
/// an output change gave it while `output` was absent; a window the user moved since no longer has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputHome {
    pub output: flamewm_api::OutputId,
    pub rect: Rect,
    pub work_area: Rect,
    pub away: Option<Rect>,
}

/// Everything the frame shape depends on besides the window itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeKey {
    pub frame: Window,
    pub width: u32,
    pub height: u32,
    pub floating: bool,
    pub tokens: flamewm_skin::recipes::decoration::ChromeTokens,
}

/// Convert a legacy frame `Rect` (u32 size) to a placement `RootRect`.
#[must_use]
pub fn rect_to_root(rect: Rect) -> RootRect {
    RootRect::from_legacy(rect)
}

/// Convert a placement `RootRect` back to a legacy frame `Rect`.
#[must_use]
pub fn root_to_rect(root: RootRect) -> Rect {
    root.to_legacy()
}

/// Floating placement with current == `floating_restore` and no resume.
#[must_use]
pub fn placement_floating(current: RootRect) -> PlacementState {
    PlacementState {
        mode: PlacementMode::Floating,
        current,
        floating_restore: current,
        resume: None,
    }
}

/// Un-margined tile of an edge-tile resize, with the placement rect it produced. It is honoured
/// only while the client still sits in `target` at exactly `rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapResize {
    pub target: crate::frame::model::SnapTarget,
    pub tile: RootRect,
    pub rect: RootRect,
}

impl ManagedClient {
    pub fn visible_on(&self, workspace: usize) -> bool {
        !self.minimized && (self.sticky || self.workspace == workspace)
    }

    /// Only a floating window keeps the rounded frame mask and glass.
    #[must_use]
    pub fn is_floating(&self) -> bool {
        self.placement.mode == PlacementMode::Floating
    }

    /// Corner radius eligibility: only a floating window keeps the rounded frame mask and glass.
    /// Layout states are square (see [`PlacementMode::rounded_frame`]).
    #[must_use]
    pub fn has_rounded_frame(&self) -> bool {
        self.placement.mode.rounded_frame()
    }

    #[must_use]
    pub fn is_maximized(&self) -> bool {
        self.placement.mode == PlacementMode::Maximized
    }

    #[must_use]
    pub fn is_fullscreen(&self) -> bool {
        self.placement.mode == PlacementMode::Fullscreen
    }

    /// Pointer left the frame: drop the control hover highlight.
    /// Returns whether the painted state changed.
    pub fn clear_hover(&mut self) -> bool {
        self.hover_control.take().is_some()
    }

    /// Set the authoritative frame rect (floating-restore follows when
    /// floating; resume snapshot is left for explicit transitions).
    pub fn set_outer(&mut self, outer: Rect) {
        let root = rect_to_root(outer);
        self.placement.current = root;
        if self.placement.mode == PlacementMode::Floating {
            self.placement.floating_restore = root;
        }
        self.outer = outer;
    }

    /// Adopt an externally computed placement (e.g. geometry planner output).
    pub fn apply_placement(&mut self, placement: PlacementState) {
        self.placement = placement;
        self.outer = root_to_rect(self.placement.current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_is_authoritative_over_legacy_mirrors() {
        let outer = Rect::new(100, 100, 400, 300);
        let root = rect_to_root(outer);
        assert_eq!(root_to_rect(root), outer);
        let floating = placement_floating(root);
        assert_eq!(floating.mode, PlacementMode::Floating);
        assert_eq!(floating.floating_restore, root);
        assert_eq!(floating.resume, None);
    }

    #[test]
    fn transition_maximize_and_restore_roundtrip() {
        let start = RootRect::new(100, 100, 400, 300);
        let max_rect = RootRect::new(0, 0, 1920, 1080);
        let floating = placement_floating(start);
        let mut client = ManagedClient {
            client: 1,
            frame: 2,
            placement: floating,
            snap_resize: None,
            hints: ClientSizeHints::default(),
            outer: root_to_rect(start),
            workspace: 0,
            title: Arc::from(""),
            title_text_width: 0,
            icon: None,
            icon_fallback: None,
            icon_request_token: 0,
            catalog_icon_key: None,
            wm_instance: Arc::from(""),
            wm_class: Arc::from(""),
            transient_for: None,
            minimized: false,
            sticky: false,
            urgency_attention: false,
            ignore_unmap: 0,
            frame_map: FrameMap::Unmapped,
            kind: WindowKind::Normal,
            hover_control: None,
            decoration: Decoration::Server,
            shaped: None,
            client_shape: None,
            input_layout: None,
            notified: std::cell::Cell::new(None),
            protocols: std::cell::RefCell::new(None),
            input_hint: std::cell::Cell::new(None),
            frame_configured: None,
            unredirected: false,
            opaque_verdict: None,
            home: None,
        };
        assert!(!client.is_maximized());
        assert!(!client.is_fullscreen());
        client.hover_control = Some(FrameControl::Close);
        assert!(client.clear_hover());
        assert_eq!(client.hover_control, None);
        assert!(!client.clear_hover());
        client.set_outer(root_to_rect(max_rect));
        assert_eq!(client.placement.current, max_rect);
        assert_eq!(client.outer, root_to_rect(max_rect));
        // Focus/close cache: filled once, cleared by a WM_PROTOCOLS PropertyNotify.
        assert!(client.protocols.borrow().is_none());
        *client.protocols.borrow_mut() = Some(vec![42]);
        assert_eq!(client.protocols.borrow().as_deref(), Some(&[42u32][..]));
        client.protocols.borrow_mut().take();
        assert!(client.protocols.borrow().is_none());
        // WM_HINTS input cache: None = unread, Some(None) = read and absent. A
        // PropertyNotify(WM_HINTS) resets to None, so a toggled hint is re-read.
        assert_eq!(client.input_hint.get(), None);
        client.input_hint.set(Some(None));
        assert_eq!(client.input_hint.get(), Some(None));
        client.input_hint.set(Some(Some(true)));
        assert_eq!(client.input_hint.get(), Some(Some(true)));
        client.input_hint.set(None);
        assert_eq!(client.input_hint.get(), None);
    }
}
