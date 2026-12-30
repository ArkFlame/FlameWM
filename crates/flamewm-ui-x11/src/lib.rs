//! Typed product-facing boundary between `FlameWM` UI and the X11 renderer.

pub mod backdrop;
mod event_source;
mod fallback_repaint;
mod input;
mod keyboard_focus;
mod startup_protocol;
pub use startup_protocol::{StartupX11Event, StartupX11Observer};
mod popup;
mod surface_runtime;
mod work_area;
pub use flamewm_ui_document::surface_style;
pub use work_area::pointer_work_area;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

use keyboard_focus::KeyboardRouter;
#[cfg(any(test, feature = "test-support"))]
pub use keyboard_focus::{FocusProbe, tab_to_action_for_test};

pub use event_source::{
    pump_events, run_surface_runtime_until, run_surface_runtime_with_reactor_access,
};
pub use flamewm_render_x11::SharedDisplay;
pub use flamewm_render_x11::current_normal_window_xid;
pub use flamewm_render_x11::install_default_layout_measure;
pub use flamewm_render_x11::set_live_backdrop_paused;
pub use flamewm_render_x11::{
    DockEdge, GeometryTrace, RawPress, RawPressWatch, WindowGeometry, WindowGeometrySlot,
    X11WindowIdentity, apply_cursor_appearance, apply_cursor_theme, release_free_heap,
    return_large_frees_to_system, safe_file_name, valid_bus_name, valid_object_path,
};
pub use flamewm_render_x11::{
    device_scale, from_x, from_x_u, pointer_over_foreign_window, to_x, to_x_u,
};
pub use flamewm_ui_document::appearance_tokens::{
    on_accent_color, project_appearance_tokens, project_nav_row_tokens, project_on_accent_token,
};
pub use flamewm_ui_document::{
    RuntimeImage, UiColor, UiDocument, UiDocumentAccess, UiDocumentView, UiProgress, UiTemplate,
    decode_document,
};
pub use input::{SurfaceEvent, WHEEL_SCROLL_STEP, pointer_button_from_raw, wheel_scroll_delta};
pub use popup::{PopupHost, PopupState};
pub use surface_runtime::{
    SlideConfig, SlideEdge, SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole,
    SurfaceRuntime, UiBackendError,
};

use std::cell::RefCell;
use std::os::fd::RawFd;
use std::rc::Rc;

use flamewm_ui_document::KeyboardCapture;

pub use flamewm_render_x11::{
    AccelerationStatus, RenderAcceleration, probe_gpu_renderer, render_acceleration,
    render_acceleration_status,
};

pub fn apply_render_acceleration(snapshot: &flamewm_api::settings::SettingsSnapshot) {
    flamewm_render_x11::apply_render_backend_setting(snapshot);
}

use flamewm_reactor::{FdAction, Interest, Reactor};
use flamewm_render_core::layout::Viewport;

pub use flamewm_render_core::{ActionPhase, Overflow, PointerButton};
pub use flamewm_render_x11::{
    ExternalDrawableSession, ExternalDrawableTarget, SurfaceInputMode as RenderSurfaceInputMode,
    SurfaceRole as RenderSurfaceRole,
};

/// Char index of the caret nearest `x` for `text` at `size` px (software measure, run-relative).
pub use flamewm_render_core::glyphs::char_index_at as text_char_index_at;

pub use flamewm_ui::{UiAction, UiEvent};

// Neutral event and window types live in `flamewm-ui-backend`; re-exported so app code is unchanged.
pub use flamewm_ui_backend::{
    DropPayload, UiActionEvent, UiActionPhase, UiControllerEvent, UiDragAction, UiDragEvent,
    UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowRole,
};
// The trait and its neutral inputs, so backend-generic callers can name them through this crate.
pub use flamewm_ui_backend::{UiBackend, WakeSource, WindowConfig, WindowIdentity, WindowSession};

mod backend;
pub use backend::X11Backend;

const TYPED_KEY_ACTION: &str = "__flamewm.ui.key";
const KEY_PAYLOAD_SEPARATOR: char = '\u{1f}';

fn drag_event(event: &flamewm_render_core::ActionEvent) -> Option<UiDragEvent> {
    let (x, y) = (event.x, event.y);
    Some(match event.action.as_str() {
        flamewm_render_x11::FILE_DRAG_ENTER_ACTION => UiDragEvent::Enter { x, y },
        flamewm_render_x11::FILE_DRAG_OVER_ACTION => UiDragEvent::Over { x, y },
        flamewm_render_x11::FILE_DRAG_LEAVE_ACTION => UiDragEvent::Leave,
        flamewm_render_x11::FILE_DRAG_DROP_ACTION => UiDragEvent::Drop {
            x,
            y,
            paths: flamewm_render_x11::parse_uri_list(
                event.text.as_deref().unwrap_or("").as_bytes(),
            ),
            action: UiDragAction::Copy,
            payload: DropPayload::Uris,
        },
        flamewm_render_x11::FILE_DRAG_DROP_MOVE_ACTION => UiDragEvent::Drop {
            x,
            y,
            paths: flamewm_render_x11::parse_uri_list(
                event.text.as_deref().unwrap_or("").as_bytes(),
            ),
            action: UiDragAction::Move,
            payload: DropPayload::Uris,
        },
        flamewm_render_x11::FILE_DRAG_TEXT_ACTION => UiDragEvent::Drop {
            x,
            y,
            paths: Vec::new(),
            action: UiDragAction::Copy,
            payload: DropPayload::Text(event.text.as_deref().unwrap_or_default().to_owned()),
        },
        flamewm_render_x11::FILE_DRAG_EXTRACT_ACTION => {
            let (service, path) = event
                .text
                .as_deref()
                .and_then(|text| text.split_once('\u{1f}'))
                .unwrap_or_default();
            UiDragEvent::Drop {
                x,
                y,
                paths: Vec::new(),
                action: UiDragAction::Copy,
                payload: DropPayload::ArkExtract {
                    service: service.to_string(),
                    path: path.to_string(),
                },
            }
        }
        _ => return None,
    })
}

fn controller_event(event: &flamewm_render_core::ActionEvent) -> UiControllerEvent {
    if let Some(drag) = drag_event(event) {
        return UiControllerEvent::Drag(drag);
    }
    if event.action == flamewm_render_x11::WINDOW_RESIZE_ACTION {
        return UiControllerEvent::Resized {
            width: event.x.round().max(1.0) as u32,
            height: event.y.round().max(1.0) as u32,
        };
    }
    if event.action == flamewm_render_x11::WINDOW_VISIBILITY_ACTION {
        return UiControllerEvent::Visibility {
            obscured: event.x > 0.5,
        };
    }
    if event.action == flamewm_render_x11::WINDOW_FOCUS_LOST_ACTION {
        return UiControllerEvent::FocusLost;
    }
    if event.action == flamewm_render_x11::WINDOW_FOCUS_GAINED_ACTION {
        return UiControllerEvent::FocusGained;
    }
    if event.action == TYPED_KEY_ACTION
        && let Some(payload) = event.text.as_deref()
    {
        let mut fields = payload.splitn(3, KEY_PAYLOAD_SEPARATOR);
        let modifiers = fields
            .next()
            .unwrap_or_default()
            .split('+')
            .filter(|modifier| !modifier.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let Some(key) = fields.next().filter(|key| !key.is_empty()) else {
            return UiControllerEvent::Action(action_event(event));
        };
        let text = fields
            .next()
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let phase = match event.phase {
            flamewm_render_core::ActionPhase::Press => UiKeyPhase::Press,
            flamewm_render_core::ActionPhase::Release => UiKeyPhase::Release,
            _ => return UiControllerEvent::Action(action_event(event)),
        };
        return UiControllerEvent::Key(UiKeyEvent {
            phase,
            modifiers,
            key: key.to_owned(),
            text,
        });
    }
    UiControllerEvent::Action(action_event(event))
}

/// Drag event carried by a surface's action stream (file drag over a hover-only surface), or `None`
/// for ordinary actions. Coordinates are surface-window px, so the strip offset is already applied.
#[must_use]
pub fn surface_drag_event(event: &SurfaceEvent) -> Option<UiDragEvent> {
    drag_event(&event.action)
}

/// Name of the entry node under the pointer, carried by a drag enter/over event of a hover-only
/// surface (for example `task.slot.2`). `None` over no entry and for every other event.
#[must_use]
pub fn surface_drag_target(event: &SurfaceEvent) -> Option<&str> {
    drag_hover_target(&event.action)
}

/// Visibility change carried by a surface's action stream: `Some(true)` when the window became
/// fully obscured, `Some(false)` when it was uncovered, and `None` for every other event.
#[must_use]
pub fn surface_visibility(event: &SurfaceEvent) -> Option<bool> {
    (event.action.action == flamewm_render_x11::WINDOW_VISIBILITY_ACTION)
        .then_some(event.action.x > 0.5)
}

fn drag_hover_target(action: &flamewm_render_core::ActionEvent) -> Option<&str> {
    match action.action.as_str() {
        flamewm_render_x11::FILE_DRAG_ENTER_ACTION | flamewm_render_x11::FILE_DRAG_OVER_ACTION => {
            action.text.as_deref().filter(|text| !text.is_empty())
        }
        _ => None,
    }
}

/// Action from a popup surface hosted beside the desktop window. Coordinates are popup-local;
/// `origin` is the popup's root position, added so the host sees desktop-space coordinates.
#[must_use]
pub fn surface_action_event(event: &SurfaceEvent, origin: (f32, f32)) -> UiActionEvent {
    let mut action = action_event(&event.action);
    action.x += origin.0;
    action.y += origin.1;
    action
}

fn action_event(action: &flamewm_render_core::ActionEvent) -> UiActionEvent {
    UiActionEvent {
        action: action.action.clone(),
        phase: match action.phase {
            flamewm_render_core::ActionPhase::Press => UiActionPhase::Press,
            flamewm_render_core::ActionPhase::Hover => UiActionPhase::Hover,
            flamewm_render_core::ActionPhase::Motion => UiActionPhase::Motion,
            flamewm_render_core::ActionPhase::Release => UiActionPhase::Release,
        },
        inside: action.inside,
        button: action.button,
        modifiers: action.modifiers,
        x: action.x,
        y: action.y,
        text: action.text.clone(),
    }
}

#[derive(Clone, Debug)]
pub struct UiWindowConfig {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub title: String,
    pub identity: Option<X11WindowIdentity>,
}

fn x11_config(config: UiWindowConfig, role: UiWindowRole) -> flamewm_render_x11::X11Config {
    flamewm_render_x11::X11Config {
        width: config.width,
        height: config.height,
        x: config.x,
        y: config.y,
        title: config.title,
        identity: config.identity,
        backdrop: None,
        file_drag: None,
        file_drag_hover_only: false,
        // Logical windows re-lay out when the compositor changes the device scale (see
        // `run_on_display_with_presses_and_reactor_geometry`); the desktop stays in device px.
        follow_device_scale: !matches!(role, UiWindowRole::Desktop),
        role: match role {
            UiWindowRole::Normal => flamewm_render_x11::X11WindowRole::Normal,
            UiWindowRole::Desktop => flamewm_render_x11::X11WindowRole::Desktop,
            UiWindowRole::Dock => flamewm_render_x11::X11WindowRole::Dock,
            UiWindowRole::PopupMenu => flamewm_render_x11::X11WindowRole::PopupMenu,
        },
    }
}

pub fn root_geometry() -> Result<(u32, u32), String> {
    flamewm_render_x11::root_geometry()
}

/// Whether an action is a pointer motion one X batch may coalesce. `XDnD` drag samples are motions
/// too, but each is a protocol step the owner must see in order, so they bypass the slot. Wheel
/// ticks are motions too, but their `dx,dy` payload is a relative delta: merging two ticks would
/// drop a scroll step, so every tick is delivered.
fn coalescible_motion(action: &flamewm_render_core::ActionEvent) -> bool {
    action.phase == flamewm_render_core::ActionPhase::Motion
        && drag_event(action).is_none()
        && !matches!(
            pointer_button_from_raw(action.button),
            PointerButton::WheelUp | PointerButton::WheelDown
        )
}

/// Two motions form one stream when they come from the same action on the same button. Only a
/// newer motion of the same stream replaces a held one.
fn same_motion_stream(
    held: &flamewm_render_core::ActionEvent,
    next: &flamewm_render_core::ActionEvent,
) -> bool {
    held.action == next.action && held.button == next.button
}

/// Ordering for one X batch. A pure motion is held in `pending`: a newer motion of the same stream
/// replaces it, and any other action first delivers the held one. `deliver` receives actions in
/// the order the owner must see them.
fn sequence_action<D>(
    pending: &mut Option<flamewm_render_core::ActionEvent>,
    action: &flamewm_render_core::ActionEvent,
    mut deliver: D,
) -> Result<(), String>
where
    D: FnMut(&flamewm_render_core::ActionEvent) -> Result<(), String>,
{
    if coalescible_motion(action)
        && let Some(held) = pending.as_mut()
        && same_motion_stream(held, action)
    {
        held.clone_from(action);
        return Ok(());
    }
    if let Some(held) = pending.take() {
        deliver(&held)?;
    }
    if coalescible_motion(action) {
        *pending = Some(action.clone());
        return Ok(());
    }
    deliver(action)
}

/// Owner-side state shared by the window's action, press, reactor and batch-end hooks.
struct ActionRoute<F> {
    on_event: F,
    keyboard: KeyboardRouter,
    keyboard_focus: bool,
    keyboard_capture: Option<KeyboardCapture>,
    file_drag: Option<flamewm_render_x11::FileDragSlot>,
    /// Retained surface viewport, when a caller has one. The reactor loop in
    /// this module only receives a `WindowGeometrySlot` (the pending geometry
    /// *request*, not the retained rect), so it cannot populate this; delivery
    /// falls back to `surface_runtime::document_viewport`.
    viewport: Option<Viewport>,
    /// The newest pure motion of the current X batch, not yet delivered to the owner.
    pending_motion: Option<flamewm_render_core::ActionEvent>,
}

impl<F> ActionRoute<F>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
{
    /// Routes one action from the X loop, holding a pure motion back for the rest of the batch.
    fn action(
        &mut self,
        action: &flamewm_render_core::ActionEvent,
        document: &mut flamewm_render_core::RuntimeDocument,
    ) -> Result<(), String> {
        let mut pending = self.pending_motion.take();
        let result = sequence_action(&mut pending, action, |ready| self.deliver(ready, document));
        self.pending_motion = pending;
        result
    }

    /// Delivers the held motion. Called at batch end and before any press, reactor tick or key.
    fn flush(&mut self, document: &mut flamewm_render_core::RuntimeDocument) -> Result<(), String> {
        match self.pending_motion.take() {
            Some(held) => self.deliver(&held, document),
            None => Ok(()),
        }
    }

    fn deliver(
        &mut self,
        action: &flamewm_render_core::ActionEvent,
        document: &mut flamewm_render_core::RuntimeDocument,
    ) -> Result<(), String> {
        let event = controller_event(action);
        if !self.keyboard_focus {
            // Single-event path: deliver directly instead of allocating a one-element Vec per action.
            return (self.on_event)(
                &event,
                &mut UiDocumentView::from_runtime(document, self.file_drag.clone()),
            );
        }
        // `captured` only changes how a key press routes: every other event passes through
        // `route_events` unchanged either way, so the capture closure runs for key presses alone.
        let key_press =
            matches!(&event, UiControllerEvent::Key(key) if key.phase == UiKeyPhase::Press);
        let captured = key_press
            && self
                .keyboard_capture
                .as_ref()
                .is_some_and(|capture| capture());
        let viewport = self
            .viewport
            .unwrap_or_else(|| surface_runtime::document_viewport(document));
        let events = self
            .keyboard
            .route_events(document, event, captured, viewport);
        for event in events {
            (self.on_event)(
                &event,
                &mut UiDocumentView::from_runtime(document, self.file_drag.clone()),
            )?;
        }
        Ok(())
    }
}

/// Reactor-backed window loop with a root press observer: while `press_watch` is armed, each root press is delivered to
/// `on_press` (logical px, observed only, never consumed).
#[allow(clippy::too_many_arguments)]
pub fn run_with_controller_events_role_with_presses_and_reactor_geometry<F, P, R>(
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    reactor: &mut Reactor,
    geometry: WindowGeometrySlot,
    press_watch: RawPressWatch,
    on_press: P,
    on_event: F,
    on_reactor: R,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    P: for<'a> FnMut(&RawPress, &mut UiDocumentView<'a>) -> Result<(), String>,
    R: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
{
    let display = SharedDisplay::open()?;
    run_on_display_with_presses_and_reactor_geometry(
        display,
        document,
        config,
        role,
        reactor,
        geometry,
        press_watch,
        on_press,
        on_event,
        on_reactor,
    )
}

/// [`run_with_controller_events_role_with_presses_and_reactor_geometry`] on a connection the caller
/// already opened (see [`SharedDisplay`]); the window is created on that connection.
#[allow(clippy::too_many_arguments)]
pub fn run_on_display_with_presses_and_reactor_geometry<F, P, R>(
    display: SharedDisplay,
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    reactor: &mut Reactor,
    geometry: WindowGeometrySlot,
    press_watch: RawPressWatch,
    mut on_press: P,
    on_event: F,
    mut on_reactor: R,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    P: for<'a> FnMut(&RawPress, &mut UiDocumentView<'a>) -> Result<(), String>,
    R: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
{
    install_default_layout_measure();
    display.refresh_device_scale();
    let (mut runtime, backdrop, drop_target, keyboard_focus, keyboard_capture) =
        document.into_parts();
    // Window geometry crosses the Xlib boundary in device pixels while this document lays out in
    // logical pixels (issue #501): rasterise at the XWayland device scale so the logical viewport
    // and pointer coordinates match the window size. The desktop document works in device pixels
    // itself and keeps scale 1.0.
    if !matches!(role, UiWindowRole::Desktop) {
        runtime.set_ui_scale(flamewm_render_x11::device_scale() as f32)?;
    }
    let file_drag = drop_target.then(flamewm_render_x11::FileDragSlot::default);
    let mut x11 = x11_config(config, role);
    x11.backdrop = backdrop;
    x11.file_drag.clone_from(&file_drag);
    let press_drag = file_drag.clone();
    let reactor_drag = file_drag.clone();
    let route = Rc::new(RefCell::new(ActionRoute {
        on_event,
        keyboard: KeyboardRouter::default(),
        keyboard_focus,
        keyboard_capture,
        file_drag,
        viewport: None,
        pending_motion: None,
    }));
    let press_route = Rc::clone(&route);
    let reactor_route = Rc::clone(&route);
    let batch_route = Rc::clone(&route);
    fallback_repaint::while_registered(reactor, |reactor, repaint| {
        flamewm_render_x11::run_on_shared_display_with_reactor_geometry_batched(
            display,
            runtime,
            x11,
            reactor,
            geometry,
            press_watch,
            move |event, document| {
                let flamewm_render_core::ControllerEvent::Action(action) = event;
                route.borrow_mut().action(action, document)
            },
            move |press, document| {
                press_route.borrow_mut().flush(document)?;
                on_press(
                    press,
                    &mut UiDocumentView::from_runtime(document, press_drag.clone()),
                )
            },
            move |document| {
                // A fallback face arrived after the last paint: repaint the whole window this turn.
                if repaint.take() {
                    document.mark_full();
                }
                reactor_route.borrow_mut().flush(document)?;
                on_reactor(&mut UiDocumentView::from_runtime(
                    document,
                    reactor_drag.clone(),
                ))
            },
            move |document| batch_route.borrow_mut().flush(document),
        )
    })
    .and_then(std::convert::identity)
}

#[cfg(test)]
mod motion_batch_tests {
    use super::*;
    use flamewm_render_core::ActionPhase;

    fn action(
        name: &str,
        phase: ActionPhase,
        button: u32,
        x: f32,
    ) -> flamewm_render_core::ActionEvent {
        flamewm_render_core::ActionEvent {
            action: name.to_string(),
            phase,
            button,
            modifiers: 0,
            x,
            y: 0.0,
            inside: true,
            time_ms: 0,
            text: None,
        }
    }

    /// Feeds `steps` through the sequencer and returns what the owner saw, in order. `end_batch`
    /// models the batch-end flush that follows the last step.
    fn owner_sees(
        steps: &[flamewm_render_core::ActionEvent],
        end_batch: bool,
    ) -> Vec<(String, f32)> {
        let mut pending = None;
        let mut seen = Vec::new();
        for step in steps {
            sequence_action(&mut pending, step, |ready| {
                seen.push((ready.action.clone(), ready.x));
                Ok(())
            })
            .unwrap();
        }
        if end_batch && let Some(held) = pending.take() {
            seen.push((held.action, held.x));
        }
        seen
    }

    #[test]
    fn motions_of_one_stream_coalesce_to_the_newest_until_batch_end() {
        let steps = [
            action("pointer", ActionPhase::Motion, 1, 1.0),
            action("pointer", ActionPhase::Motion, 1, 2.0),
            action("pointer", ActionPhase::Motion, 1, 3.0),
        ];
        assert_eq!(owner_sees(&steps, false), Vec::<(String, f32)>::new());
        assert_eq!(owner_sees(&steps, true), vec![("pointer".to_string(), 3.0)]);
    }

    #[test]
    fn a_non_motion_action_delivers_the_held_motion_first() {
        let steps = [
            action("pointer", ActionPhase::Motion, 1, 5.0),
            action("button", ActionPhase::Press, 1, 6.0),
        ];
        assert_eq!(
            owner_sees(&steps, false),
            vec![("pointer".to_string(), 5.0), ("button".to_string(), 6.0)]
        );
    }

    #[test]
    fn a_motion_of_another_stream_delivers_the_held_one_first() {
        let steps = [
            action("slider", ActionPhase::Motion, 1, 1.0),
            action("pointer", ActionPhase::Motion, 1, 2.0),
        ];
        assert_eq!(
            owner_sees(&steps, true),
            vec![("slider".to_string(), 1.0), ("pointer".to_string(), 2.0)]
        );
    }

    #[test]
    fn a_button_change_starts_a_new_stream() {
        let steps = [
            action("pointer", ActionPhase::Motion, 0, 1.0),
            action("pointer", ActionPhase::Motion, 1, 2.0),
        ];
        assert_eq!(
            owner_sees(&steps, true),
            vec![("pointer".to_string(), 1.0), ("pointer".to_string(), 2.0)]
        );
    }

    #[test]
    fn xdnd_drag_samples_bypass_the_slot_in_order() {
        let steps = [
            action("pointer", ActionPhase::Motion, 1, 1.0),
            action(
                flamewm_render_x11::FILE_DRAG_OVER_ACTION,
                ActionPhase::Motion,
                0,
                9.0,
            ),
        ];
        assert_eq!(
            owner_sees(&steps, false),
            vec![
                ("pointer".to_string(), 1.0),
                (flamewm_render_x11::FILE_DRAG_OVER_ACTION.to_string(), 9.0),
            ]
        );
    }

    #[test]
    fn wheel_ticks_of_one_batch_are_all_delivered() {
        let steps = [
            action("scroll", ActionPhase::Motion, 4, 1.0),
            action("scroll", ActionPhase::Motion, 4, 1.0),
            action("scroll", ActionPhase::Motion, 4, 1.0),
        ];
        assert_eq!(
            owner_sees(&steps, true),
            vec![
                ("scroll".to_string(), 1.0),
                ("scroll".to_string(), 1.0),
                ("scroll".to_string(), 1.0),
            ]
        );
    }

    #[test]
    fn an_empty_batch_delivers_nothing() {
        assert_eq!(owner_sees(&[], true), Vec::<(String, f32)>::new());
    }
}

/// Empties a non-blocking wake pipe. Its bytes only say "something changed", so they are discarded.
/// End of file or a real error retires the source.
pub fn drain_wake_pipe(reader: &mut impl std::io::Read) -> UiWakeDrain {
    let mut buffer = [0_u8; 64];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return UiWakeDrain::Retire,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return UiWakeDrain::Keep;
            }
            Err(_) => return UiWakeDrain::Retire,
        }
    }
}

fn wake_action(drain: UiWakeDrain) -> FdAction {
    match drain {
        UiWakeDrain::Keep => FdAction::Continue,
        UiWakeDrain::Retire => FdAction::Remove,
    }
}

/// Same reactor-backed window loop with a second independent readable wake source.
/// Both drains only queue data; document access stays in `on_wake`.
#[allow(clippy::too_many_arguments)]
pub fn run_with_controller_events_role_and_two_readable_fds<F, W, D>(
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    readable_fd: RawFd,
    drain: D,
    second_readable: Option<(RawFd, Box<dyn FnMut() -> UiWakeDrain>)>,
    on_event: F,
    on_wake: W,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    W: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
    D: FnMut() -> UiWakeDrain + 'static,
{
    install_default_layout_measure();
    run_with_controller_events_role_two_readable_and_presses(
        document,
        config,
        role,
        readable_fd,
        drain,
        second_readable,
        RawPressWatch::default(),
        |_, _| Ok(()),
        on_event,
        on_wake,
    )
}

/// Two-readable loop that also reports root presses while `press_watch` is armed. An `Err` from
/// `on_press` or `on_event` ends the loop with that error, which popovers use to dismiss themselves.
#[allow(clippy::too_many_arguments)]
pub fn run_with_controller_events_role_two_readable_and_presses<F, W, D, P>(
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    readable_fd: RawFd,
    drain: D,
    second_readable: Option<(RawFd, Box<dyn FnMut() -> UiWakeDrain>)>,
    press_watch: RawPressWatch,
    on_press: P,
    on_event: F,
    on_wake: W,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    P: for<'a> FnMut(&RawPress, &mut UiDocumentView<'a>) -> Result<(), String>,
    W: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
    D: FnMut() -> UiWakeDrain + 'static,
{
    let display = SharedDisplay::open()?;
    two_readable_on_display(
        display,
        document,
        config,
        role,
        readable_fd,
        drain,
        second_readable,
        press_watch,
        on_press,
        on_event,
        on_wake,
    )
}

/// The same loop as [`run_with_controller_events_role_and_two_readable_fds`], on a connection the
/// caller already opened (see [`SharedDisplay`]). The window is created on that connection.
#[allow(clippy::too_many_arguments)]
pub fn run_on_display_role_and_readable_fd<F, W, D>(
    display: SharedDisplay,
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    readable_fd: RawFd,
    drain: D,
    on_event: F,
    on_wake: W,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    W: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
    D: FnMut() -> UiWakeDrain + 'static,
{
    two_readable_on_display(
        display,
        document,
        config,
        role,
        readable_fd,
        drain,
        None,
        RawPressWatch::default(),
        |_, _| Ok(()),
        on_event,
        on_wake,
    )
}

/// Registers the readable sources on a new reactor, then runs the window loop on `display`.
#[allow(clippy::too_many_arguments)]
fn two_readable_on_display<F, W, D, P>(
    display: SharedDisplay,
    document: UiDocument,
    config: UiWindowConfig,
    role: UiWindowRole,
    readable_fd: RawFd,
    mut drain: D,
    second_readable: Option<(RawFd, Box<dyn FnMut() -> UiWakeDrain>)>,
    press_watch: RawPressWatch,
    on_press: P,
    on_event: F,
    on_wake: W,
) -> Result<(), String>
where
    F: for<'a> FnMut(&UiControllerEvent, &mut UiDocumentView<'a>) -> Result<(), String>,
    P: for<'a> FnMut(&RawPress, &mut UiDocumentView<'a>) -> Result<(), String>,
    W: for<'a> FnMut(&mut UiDocumentView<'a>) -> Result<(), String>,
    D: FnMut() -> UiWakeDrain + 'static,
{
    install_default_layout_measure();
    let mut reactor = Reactor::new().map_err(|error| error.to_string())?;
    // Level-triggered registration: a retired source is removed by the reactor, and the reactor
    // itself is dropped when this function returns, so no explicit removal is needed.
    let _registration =
        reactor
            .register_raw_fd_with_action(readable_fd, Interest::READ, move |_, _| {
                wake_action(drain())
            })
            .map_err(|error| error.to_string())?;
    let _second_registration = second_readable
        .map(|(fd, mut second_drain)| {
            reactor
                .register_raw_fd_with_action(fd, Interest::READ, move |_, _| {
                    wake_action(second_drain())
                })
                .map_err(|error| error.to_string())
        })
        .transpose()?;
    run_on_display_with_presses_and_reactor_geometry(
        display,
        document,
        config,
        role,
        &mut reactor,
        WindowGeometrySlot::default(),
        press_watch,
        on_press,
        on_event,
        on_wake,
    )
}

#[cfg(test)]
mod drag_hover_tests {
    use super::*;

    fn drag(action: &str, x: f32, y: f32, text: Option<&str>) -> flamewm_render_core::ActionEvent {
        flamewm_render_core::ActionEvent {
            action: action.to_string(),
            phase: flamewm_render_core::ActionPhase::Release,
            button: 0,
            modifiers: 0,
            x,
            y,
            inside: true,
            time_ms: 0,
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn enter_and_over_carry_the_entry_under_the_pointer() {
        let over = drag(
            flamewm_render_x11::FILE_DRAG_OVER_ACTION,
            12.0,
            30.0,
            Some("task.slot.2"),
        );
        assert_eq!(drag_hover_target(&over), Some("task.slot.2"));
        assert_eq!(
            drag_event(&over),
            Some(UiDragEvent::Over { x: 12.0, y: 30.0 })
        );
        let enter = drag(
            flamewm_render_x11::FILE_DRAG_ENTER_ACTION,
            1.0,
            2.0,
            Some("task.slot.0"),
        );
        assert_eq!(drag_hover_target(&enter), Some("task.slot.0"));
        assert_eq!(
            drag_event(&enter),
            Some(UiDragEvent::Enter { x: 1.0, y: 2.0 })
        );
    }

    #[test]
    fn strip_gap_and_other_events_have_no_target() {
        let gap = drag(flamewm_render_x11::FILE_DRAG_OVER_ACTION, 5.0, 5.0, None);
        assert_eq!(drag_hover_target(&gap), None);
        let empty = drag(
            flamewm_render_x11::FILE_DRAG_OVER_ACTION,
            5.0,
            5.0,
            Some(""),
        );
        assert_eq!(drag_hover_target(&empty), None);
        let leave = drag(flamewm_render_x11::FILE_DRAG_LEAVE_ACTION, 0.0, 0.0, None);
        assert_eq!(drag_hover_target(&leave), None);
        assert_eq!(drag_event(&leave), Some(UiDragEvent::Leave));
    }

    #[test]
    fn ordinary_actions_are_not_drag_events() {
        let click = drag("task.slot.1", 3.0, 3.0, None);
        assert_eq!(drag_event(&click), None);
        assert_eq!(drag_hover_target(&click), None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ctrl_a_arrives_as_key_a_with_ctrl_and_no_text() {
        let typed = flamewm_render_core::ActionEvent {
            action: super::TYPED_KEY_ACTION.into(),
            phase: flamewm_render_core::ActionPhase::Press,
            button: 0,
            modifiers: 0,
            x: 0.0,
            y: 0.0,
            inside: true,
            time_ms: 0,
            text: Some("Ctrl\u{1f}a\u{1f}".into()),
        };
        assert_eq!(
            super::controller_event(&typed),
            super::UiControllerEvent::Key(super::UiKeyEvent {
                phase: super::UiKeyPhase::Press,
                modifiers: vec!["Ctrl".into()],
                key: "a".into(),
                text: None,
            })
        );
    }

    #[test]
    fn settled_window_size_maps_to_resized_event_not_action() {
        let resize = flamewm_render_core::ActionEvent {
            action: flamewm_render_x11::WINDOW_RESIZE_ACTION.into(),
            phase: flamewm_render_core::ActionPhase::Release,
            button: 0,
            modifiers: 0,
            x: 1024.0,
            y: 0.0,
            inside: true,
            time_ms: 0,
            text: None,
        };
        assert_eq!(
            super::controller_event(&resize),
            super::UiControllerEvent::Resized {
                width: 1024,
                height: 1
            },
            "a zero height clamps to 1 so the window never reports an empty size"
        );
    }

    #[test]
    fn focus_lost_action_translates_to_focus_lost_event() {
        let focus_lost = flamewm_render_core::ActionEvent {
            action: flamewm_render_x11::WINDOW_FOCUS_LOST_ACTION.into(),
            phase: flamewm_render_core::ActionPhase::Release,
            button: 0,
            modifiers: 0,
            x: 0.0,
            y: 0.0,
            inside: true,
            time_ms: 0,
            text: None,
        };
        assert_eq!(
            super::controller_event(&focus_lost),
            super::UiControllerEvent::FocusLost
        );
    }

    #[test]
    fn ui_action_modifiers_copy_event_state_through() {
        let core = flamewm_render_core::ActionEvent {
            action: "explorer.row.0".into(),
            phase: flamewm_render_core::ActionPhase::Release,
            button: 1,
            modifiers: (1 << 0) | (1 << 2),
            x: 10.0,
            y: 25.0,
            inside: true,
            time_ms: 0,
            text: None,
        };
        let action = super::action_event(&core);
        assert!(action.ctrl_down());
        assert!(action.shift_down());
        assert!(
            !super::UiActionEvent {
                modifiers: 0,
                ..action.clone()
            }
            .ctrl_down()
        );
    }

    #[test]
    fn readable_fd_seam_is_a_reactor_source_not_a_timer() {
        let source = include_str!("lib.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("ui production source");
        assert!(
            production.contains("register_raw_fd_with_action(readable_fd"),
            "external wake descriptors must enter through the reactor"
        );
        assert!(
            !production.contains("register_timer"),
            "external wake delivery must not use timers"
        );
    }
}

#[cfg(test)]
mod wake_pipe_tests {
    use std::io::Write as _;
    use std::os::unix::net::UnixStream;

    use super::{UiWakeDrain, drain_wake_pipe};

    #[test]
    fn keeps_an_emptied_pipe_and_retires_a_closed_one() {
        let (mut reader, mut writer) = UnixStream::pair().expect("socket pair");
        reader.set_nonblocking(true).expect("nonblocking");
        writer.write_all(&[1; 200]).expect("write");
        assert!(matches!(drain_wake_pipe(&mut reader), UiWakeDrain::Keep));
        drop(writer);
        assert!(matches!(drain_wake_pipe(&mut reader), UiWakeDrain::Retire));
    }
}
