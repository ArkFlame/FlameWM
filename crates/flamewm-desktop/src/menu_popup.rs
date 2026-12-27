//! Desktop menus hosted in their own popup window.
//!
//! The desktop window is one full-output window that the WM keeps below every normal window, so
//! menus projected into it can never appear over a window. This host owns a second X connection
//! (`SurfaceRuntime`) with one `DropdownMenu` surface, which the WM maps above normal windows. Its
//! fd is registered in the desktop reactor; actions produced by the popup are queued here and
//! handled on the desktop flush turn, which owns the desktop document.

use std::os::fd::RawFd;

use flamewm_ui_x11::{
    SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiActionEvent,
    UiDocumentView, UiTemplate, decode_document,
};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_ui_core::context_menu::surface_fill;
use flamewm_ui_core::glass::window_backdrop_material;

use super::ui_contract;

/// `(opacity, blur)` percent for the popup window's translucent backdrop, resolved the same way
/// the dock's popup surfaces resolve theirs (`window_backdrop_material`, reduce-transparency aware).
pub(crate) fn popup_backdrop(snapshot: &SettingsSnapshot) -> (u8, u8) {
    let opacity = (u32::from(surface_fill(snapshot).alpha) * 100 + 127) / 255;
    window_backdrop_material(
        snapshot,
        opacity as u8,
        super::projection::surface_blur_percent(snapshot),
    )
}

/// Runs `apply` on the menu popup's document while also lending it the desktop state. The popup
/// is taken out of `state` for the call, so the closure can borrow both without aliasing.
pub(crate) fn with_popup_document<R>(
    state: &mut super::DesktopState,
    apply: impl FnOnce(&mut UiDocumentView<'_>, &mut super::DesktopState) -> Result<R, String>,
) -> Result<R, String> {
    let Some(mut popup) = state.menu_popup.take() else {
        return Err("desktop menu popup unavailable".to_owned());
    };
    let result = popup.with_document(|document| apply(document, state));
    state.menu_popup = Some(popup);
    result
}

/// Compiled `ui/desktop/menu-popup.html`, emitted by `build.rs`.
const MENU_POPUP_TEMPLATE: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-desktop-menu.rwr"));

pub(crate) struct MenuPopup {
    runtime: SurfaceRuntime,
    surface: SurfaceHandle,
    /// Desktop-space origin of the popup window while it is shown; `None` while hidden.
    origin: Option<(i32, i32)>,
    actions: Vec<UiActionEvent>,
    live_wake: Option<flamewm_reactor::WakeDeadline>,
}

impl MenuPopup {
    pub(crate) fn new() -> Result<Self, String> {
        let mut runtime =
            SurfaceRuntime::new().map_err(|error| format!("menu popup runtime: {error:?}"))?;
        let document = decode_document(MENU_POPUP_TEMPLATE)?;
        ui_contract::require_menu_popup_nodes(|id| document.has_node(id))?;
        let surface = runtime
            .create_surface(
                UiTemplate::new(document),
                SurfaceConfig {
                    width: 1,
                    height: 1,
                    title: "FlameWM desktop menu".to_owned(),
                    role: SurfaceRole::DropdownMenu,
                    input: SurfaceInputMode::Interactive,
                    initially_visible: false,
                    x: 0,
                    y: 0,
                    identity: None,
                },
            )
            .map_err(|error| format!("create menu popup: {error:?}"))?;
        Ok(Self {
            runtime,
            surface,
            origin: None,
            actions: Vec::new(),
            live_wake: None,
        })
    }

    /// Socket of the popup's own X connection, registered with the desktop reactor.
    pub(crate) fn fd(&self) -> RawFd {
        self.runtime.connection_fd()
    }

    pub(crate) fn attach_live_wake(&mut self, wake: flamewm_reactor::WakeDeadline) {
        wake.set(self.runtime.popup_live_deadline());
        self.live_wake = Some(wake);
    }

    pub(crate) fn pump_if_live_due(&mut self) -> Result<(), String> {
        let deadline = self.runtime.popup_live_deadline();
        if let Some(wake) = &self.live_wake {
            wake.set(deadline);
        }
        if deadline.is_some_and(|due| due <= std::time::Instant::now()) {
            self.pump()?;
        }
        Ok(())
    }

    /// Drains popup X events into queued actions, then paints any damage.
    pub(crate) fn pump(&mut self) -> Result<(), String> {
        let (ox, oy) = self.origin.unwrap_or((0, 0));
        let actions = &mut self.actions;
        flamewm_ui_x11::pump_events(&mut self.runtime, |event| {
            actions.push(flamewm_ui_x11::surface_action_event(
                &event,
                (ox as f32, oy as f32),
            ));
        })
        .map_err(|error| format!("menu popup events: {error:?}"))?;
        if let Some(wake) = &self.live_wake {
            wake.set(self.runtime.popup_live_deadline());
        }
        self.runtime
            .redraw_dirty()
            .map_err(|error| format!("menu popup paint: {error:?}"))
    }

    /// Actions queued since the last call, in arrival order.
    pub(crate) fn take_actions(&mut self) -> Vec<UiActionEvent> {
        std::mem::take(&mut self.actions)
    }

    /// Projects the popup document, then places and shows the window at `rect` (logical desktop px,
    /// the same units `move_resize` takes). `project` writes node state in popup-local coordinates
    /// (the popup root sits at 0,0). `scale` is the document's device px per css px (see
    /// `menus::menu_document_scale`); `backdrop` is the `(opacity, blur)` percent pair the
    /// dock menus install for their translucent material.
    pub(crate) fn show(
        &mut self,
        rect: (i32, i32, u32, u32),
        scale: f32,
        backdrop: (u8, u8),
        project: impl FnOnce(&mut UiDocumentView<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.runtime
            .apply_output_scale(self.surface, scale)
            .map_err(|error| format!("menu popup scale: {error:?}"))?;
        self.runtime
            .set_popup_backdrop(self.surface, Some(backdrop))
            .map_err(|error| format!("menu popup backdrop: {error:?}"))?;
        self.runtime
            .with_document(self.surface, project)
            .map_err(|error| format!("menu popup document: {error:?}"))?;
        self.runtime
            .move_resize(self.surface, rect.0, rect.1, rect.2.max(1), rect.3.max(1))
            .map_err(|error| format!("menu popup place: {error:?}"))?;
        self.runtime
            .show(self.surface)
            .map_err(|error| format!("menu popup show: {error:?}"))?;
        // Keyboard focus lets Escape reach the popup document as a `keyboard.input` action.
        self.runtime
            .take_keyboard_focus(self.surface)
            .map_err(|error| format!("menu popup focus: {error:?}"))?;
        self.origin = Some((rect.0, rect.1));
        // The focus round trip above reads the map's Expose into Xlib's internal queue. The desktop
        // wakes this connection only on socket readiness, which the queued Expose does not raise, so
        // the first frame waited for the next unrelated event. Drain the queue now and paint.
        self.pump()
    }

    /// Applies `apply` to the popup document (for example the wheel's hover and labels), which
    /// lives in the popup window rather than in the desktop document.
    pub(crate) fn with_document<R>(
        &mut self,
        apply: impl FnOnce(&mut UiDocumentView<'_>) -> Result<R, String>,
    ) -> Result<R, String> {
        self.runtime
            .with_document(self.surface, apply)
            .map_err(|error| format!("menu popup document: {error:?}"))
    }

    /// Hides the window; no-op when it is already hidden.
    ///
    /// `show` takes keyboard focus for the popup, so closing must hand it back while the popup
    /// still holds it: once the window is unmapped the X server reverts focus to `PointerRoot` and
    /// the saved focus can no longer be restored. `release_keyboard_focus` is the documented undo
    /// of `take_keyboard_focus` and leaves WM focus changes made meanwhile untouched.
    pub(crate) fn hide(&mut self) -> Result<(), String> {
        if self.origin.take().is_none() {
            return Ok(());
        }
        let result = self
            .runtime
            .release_keyboard_focus(self.surface)
            .map_err(|error| format!("menu popup focus restore: {error:?}"))
            .and_then(|()| {
                self.runtime
                    .hide(self.surface)
                    .map_err(|error| format!("menu popup hide: {error:?}"))
            });
        // Hiding releases the live scene, so a pending refresh deadline must leave the reactor too.
        if let Some(wake) = &self.live_wake {
            wake.set(self.runtime.popup_live_deadline());
        }
        result
    }
}
