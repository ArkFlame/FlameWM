//! X11 side of XDND (protocol v5): atom and message I/O, the drop-target handlers, and the
//! modal file-drag source loop. Protocol decisions live in `crate::xdnd`.
//!
//! Only windows created with `X11Config::file_drag` take part. Drag-source selection
//! requests are answered inside the modal loop; drop-target data arrives as `SelectionNotify`
//! on the normal event loop.

mod incr;
mod source;
pub use source::pointer_over_foreign_window;
use source::{DragAction, DragIcon, action_for_mask};

use std::mem::MaybeUninit;
use std::os::raw::{c_int, c_long, c_uint};
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, Instant};

use flamewm_render_core::{ActionEvent, ActionPhase, RuntimeDocument};

use super::*;
use crate::config::{
    FILE_DRAG_DROP_ACTION, FILE_DRAG_DROP_MOVE_ACTION, FILE_DRAG_ENTER_ACTION,
    FILE_DRAG_EXTRACT_ACTION, FILE_DRAG_LEAVE_ACTION, FILE_DRAG_OVER_ACTION, FILE_DRAG_TEXT_ACTION,
    FileDragSlot,
};
use crate::xdnd::{self as protocol, DropEvent, DropTarget, FormatAtoms, Reply, XdndRequest};
use crate::xlib_ext::{
    XConvertSelection, XGetSelectionOwner, XGetWindowProperty, XSendEvent, XSetSelectionOwner,
    XTranslateCoordinates,
};

use incr::PropertyNote;

const SELECTION_CLEAR: c_int = 29;
const SELECTION_REQUEST: c_int = 30;
pub(crate) const SELECTION_NOTIFY: c_int = 31;
const QUEUED_AFTER_FLUSH: c_int = 2;
const GRAB_SUCCESS: c_int = 0;
const FINISH_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_WINDOW_DEPTH: usize = 64;
/// Units for a generic property read (type list, XdndAware): one past 256 KiB, so a larger value
/// shows as `bytes_after != 0`. A foreign client controls these values, so a read must never
/// materialise tens of MiB.
const MAX_PROPERTY_UNITS: c_long = (256 * 1024 / 4 + 1) as c_long;
const DATA_PROPERTY: &str = "FLAMEWM_XDND_DATA";

#[derive(Clone, Copy)]
pub(crate) struct XdndAtoms {
    aware: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop_: Atom,
    finished: Atom,
    pub(crate) selection: Atom,
    action_copy: Atom,
    action_move: Atom,
    action_link: Atom,
    action_ask: Atom,
    type_list: Atom,
    action_list: Atom,
    incr: Atom,
    uri_list: Atom,
    text_plain: Atom,
    ark_service: Atom,
    ark_path: Atom,
    targets: Atom,
    data: Atom,
}

impl XdndAtoms {
    fn intern(display: *mut Display) -> Self {
        let get = |name: &str| intern_atom(display, name);
        Self {
            aware: get("XdndAware"),
            enter: get("XdndEnter"),
            position: get("XdndPosition"),
            status: get("XdndStatus"),
            leave: get("XdndLeave"),
            drop_: get("XdndDrop"),
            finished: get("XdndFinished"),
            selection: get("XdndSelection"),
            action_copy: get("XdndActionCopy"),
            action_move: get("XdndActionMove"),
            action_link: get("XdndActionLink"),
            action_ask: get("XdndActionAsk"),
            type_list: get("XdndTypeList"),
            action_list: get("XdndActionList"),
            incr: get("INCR"),
            uri_list: get(protocol::URI_LIST),
            text_plain: get(protocol::TEXT_PLAIN),
            ark_service: get(protocol::ARK_SERVICE_TYPE),
            ark_path: get(protocol::ARK_PATH_TYPE),
            targets: get("TARGETS"),
            data: get(DATA_PROPERTY),
        }
    }
}

/// Per-window XDND state. Created only when the window opts in.
pub(crate) struct XdndState {
    pub(crate) atoms: XdndAtoms,
    pub(crate) file_drag: FileDragSlot,
    target: DropTarget,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SelectionEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: Time,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SelectionRequestEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    owner: Window,
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: Time,
}

impl XdndState {
    /// Advertises `XdndAware` (protocol v5) on `window` and returns the window's XDND state.
    ///
    /// # Safety
    ///
    /// `display` and `window` must be live and owned by the caller.
    pub(crate) unsafe fn setup(
        display: *mut Display,
        window: Window,
        file_drag: FileDragSlot,
    ) -> Self {
        let atoms = XdndAtoms::intern(display);
        let version: [c_long; 1] = [protocol::XDND_VERSION as c_long];
        // SAFETY: the buffer holds one 32-bit property unit, matching format 32 (c_long items).
        unsafe {
            XChangeProperty(
                display,
                window,
                atoms.aware,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                version.as_ptr().cast(),
                1,
            );
        }
        Self {
            atoms,
            file_drag,
            target: DropTarget::default(),
        }
    }

    /// Hover-only targets preview drags without accepting them (see `DropTarget::set_hover_only`).
    pub(crate) fn set_hover_only(&mut self, on: bool) {
        self.target.set_hover_only(on);
    }

    pub(crate) fn hover_only(&self) -> bool {
        self.target.hover_only()
    }
}

fn longs(bytes: &[u8]) -> Vec<u64> {
    const WIDTH: usize = std::mem::size_of::<c_long>();
    bytes
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .map(|chunk| {
            let mut raw = [0u8; WIDTH];
            raw.copy_from_slice(chunk);
            c_long::from_ne_bytes(raw) as u64
        })
        .collect()
}

/// First `c_long` of a format-32 property, read in place. Callers that only need the
/// leading word (XdndAware version) avoid `longs`' whole-list allocation.
fn first_long(bytes: &[u8]) -> Option<u64> {
    const WIDTH: usize = std::mem::size_of::<c_long>();
    let mut raw = [0u8; WIDTH];
    raw.copy_from_slice(bytes.get(..WIDTH)?);
    Some(c_long::from_ne_bytes(raw) as u64)
}

/// One property read: the reply's type and format, the bytes returned, and the bytes the server
/// still held past the requested length (non-zero when the value was longer than requested).
struct PropertyValue {
    type_: Atom,
    format: c_int,
    bytes: Vec<u8>,
    bytes_after: c_ulong,
}

/// Reads up to `length` 32-bit units of a property, optionally deleting it. Deletion happens only
/// when the whole value was returned. `None` when the property is absent or the request fails.
///
/// # Safety
///
/// `display` must be live and `window` must be a valid window id.
unsafe fn get_property(
    display: *mut Display,
    window: Window,
    property: Atom,
    length: c_long,
    delete: bool,
) -> Option<PropertyValue> {
    let mut actual_type: Atom = 0;
    let mut actual_format: c_int = 0;
    let mut items: c_ulong = 0;
    let mut after: c_ulong = 0;
    let mut data: *mut u8 = ptr::null_mut();
    // SAFETY: all out-pointers reference live locals; Xlib allocates `data`, freed below.
    unsafe {
        let status = XGetWindowProperty(
            display,
            window,
            property,
            0,
            length,
            delete as Bool,
            0,
            &mut actual_type,
            &mut actual_format,
            &mut items,
            &mut after,
            &mut data,
        );
        // Type None is an absent property; a present but empty value may still have no data pointer.
        if status != 0 || actual_type == 0 {
            if !data.is_null() {
                XFree(data.cast());
            }
            return None;
        }
        let unit = match actual_format {
            8 => 1,
            16 => 2,
            32 => std::mem::size_of::<c_long>(),
            _ => 0,
        };
        let bytes = if data.is_null() || unit == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data, items as usize * unit).to_vec()
        };
        if !data.is_null() {
            XFree(data.cast());
        }
        Some(PropertyValue {
            type_: actual_type,
            format: actual_format,
            bytes,
            bytes_after: after,
        })
    }
}

/// Reads a property of up to `MAX_PROPERTY_UNITS`, optionally deleting it. Returns
/// `(type, format, bytes)`.
///
/// # Safety
///
/// `display` must be live and `window` must be a valid window id.
unsafe fn read_property(
    display: *mut Display,
    window: Window,
    property: Atom,
    delete: bool,
) -> Option<(Atom, c_int, Vec<u8>)> {
    // SAFETY: forwarded from the caller.
    unsafe { get_property(display, window, property, MAX_PROPERTY_UNITS, delete) }
        .map(|value| (value.type_, value.format, value.bytes))
}

/// # Safety
///
/// `display` must be live and `window` a valid window id.
unsafe fn read_atoms(display: *mut Display, window: Window, property: Atom) -> Vec<u64> {
    // SAFETY: forwarded from the caller.
    match unsafe { read_property(display, window, property, false) } {
        Some((_, 32, bytes)) => longs(&bytes),
        _ => Vec::new(),
    }
}

/// Sends a ClientMessage (format 32) with `window` in data[0] and four payload longs after it.
///
/// # Safety
///
/// `display` must be live; `to` and `window` must be valid window ids.
unsafe fn send_client_unflushed(
    display: *mut Display,
    to: Window,
    message: Atom,
    window: Window,
    payload: [c_long; 4],
) {
    // SAFETY: a zeroed XEvent is a valid all-zero union; the client-message arm is then written.
    unsafe {
        let mut event: XEvent = std::mem::zeroed();
        event.xclient = XClientMessageEvent {
            type_: CLIENT_MESSAGE,
            serial: 0,
            send_event: 1,
            display,
            window: to,
            message_type: message,
            format: 32,
            data: ClientMessageData {
                l: [
                    window as c_long,
                    payload[0],
                    payload[1],
                    payload[2],
                    payload[3],
                ],
            },
        };
        XSendEvent(display, to, 0, 0, &mut event);
    }
}

/// Sends one client message and flushes it to the server immediately.
///
/// # Safety
///
/// `display` must be live; `to` and `window` must be valid window ids.
unsafe fn send_client(
    display: *mut Display,
    to: Window,
    message: Atom,
    window: Window,
    payload: [c_long; 4],
) {
    // SAFETY: forwarded contract; the flush follows the queued send on the same live display.
    unsafe {
        send_client_unflushed(display, to, message, window, payload);
        XFlush(display);
    }
}

/// # Safety
///
/// `display` must be live; `requestor` must be a valid window id.
unsafe fn send_selection_notify(
    display: *mut Display,
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: Time,
) {
    // SAFETY: XEvent is at least as large as SelectionEvent and both are plain-old-data.
    unsafe {
        let mut event: XEvent = std::mem::zeroed();
        ptr::write(
            &mut event as *mut XEvent as *mut SelectionEvent,
            SelectionEvent {
                type_: SELECTION_NOTIFY,
                serial: 0,
                send_event: 1,
                display,
                requestor,
                selection,
                target,
                property,
                time,
            },
        );
        XSendEvent(display, requestor, 0, 0, &mut event);
        XFlush(display);
    }
}

/// Maps the action atom of an `XdndPosition` to the requested drop action. Zero (no action) and
/// `XdndActionAsk` count as a move: the desktop confirms before it touches anything.
fn request_for_action(action: u64, atoms: &XdndAtoms) -> XdndRequest {
    if action == 0 || action == atoms.action_move as u64 || action == atoms.action_ask as u64 {
        XdndRequest::Move
    } else if action == atoms.action_link as u64 {
        XdndRequest::Link
    } else {
        XdndRequest::Copy
    }
}

/// `hover` is the action name of the node under the pointer, carried in the text of enter/over
/// events for hover-only targets (the taskbar's drag hover); other events never carry text here.
fn drag_action_event(event: DropEvent, hover: Option<&str>) -> ActionEvent {
    let (action, x, y, text) = match event {
        DropEvent::Enter { x, y } => (FILE_DRAG_ENTER_ACTION, x, y, hover.map(str::to_string)),
        DropEvent::Over { x, y } => (FILE_DRAG_OVER_ACTION, x, y, hover.map(str::to_string)),
        DropEvent::Leave => (FILE_DRAG_LEAVE_ACTION, 0, 0, None),
        DropEvent::Extract {
            x,
            y,
            service,
            path,
        } => (
            FILE_DRAG_EXTRACT_ACTION,
            x,
            y,
            Some(format!("{service}\u{1f}{path}")),
        ),
        DropEvent::Text { x, y, text } => (FILE_DRAG_TEXT_ACTION, x, y, Some(text)),
        DropEvent::Drop {
            x,
            y,
            paths,
            request,
        } => (
            match request {
                XdndRequest::Move => FILE_DRAG_DROP_MOVE_ACTION,
                XdndRequest::Copy | XdndRequest::Link => FILE_DRAG_DROP_ACTION,
            },
            x,
            y,
            Some(String::from_utf8_lossy(&protocol::encode_uri_list(&paths)).into_owned()),
        ),
    };
    ActionEvent {
        action: action.to_string(),
        phase: ActionPhase::Release,
        button: 0,
        modifiers: 0,
        x: x as f32,
        y: y as f32,
        inside: true,
        time_ms: 0,
        text,
    }
}

fn emit_drag_events<F>(
    app: &mut X11App,
    events: Vec<DropEvent>,
    document: &mut RuntimeDocument,
    on_action: &mut F,
    hover: Option<&str>,
) -> Result<(), String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    let scale = document.ui_scale();
    app.with_callback_text(scale, || -> Result<(), String> {
        for event in events {
            on_action(&drag_action_event(event, hover), document)?;
        }
        Ok(())
    })
}

impl X11App {
    /// Ends the drag highlight of a hover-only target when the drag leaves, drops or stops.
    fn clear_drag_hover(&mut self) {
        if self.xdnd.as_ref().is_some_and(|state| state.hover_only())
            && self.interaction.hover.is_some()
        {
            self.interaction.hover = None;
            self.mark_input_repaint();
        }
    }

    /// Takes an outgoing file-drag request left by the UI. Errors are logged, never fatal.
    ///
    /// # Safety
    ///
    /// Must run on the thread that owns the live display.
    pub(crate) unsafe fn start_pending_file_drag(&mut self) {
        let Some(paths) = self
            .xdnd
            .as_ref()
            .and_then(|state| state.file_drag.borrow_mut().take())
        else {
            return;
        };
        // SAFETY: forwarded from the caller.
        if let Err(error) = unsafe { self.run_file_drag(&paths) } {
            eprintln!("FLAMEWM_XDND_DRAG_FAILED reason={error}");
        }
    }

    /// Handles one XDND ClientMessage addressed to this window. Returns `false` for other messages.
    ///
    /// # Safety
    ///
    /// Must run on the thread that owns the live display.
    pub(crate) unsafe fn handle_xdnd_message<F>(
        &mut self,
        client: &XClientMessageEvent,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<bool, String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        let Some(atoms) = self.xdnd.as_ref().map(|state| state.atoms) else {
            return Ok(false);
        };
        // SAFETY: the client message was produced with format 32, so `l` is the live union arm.
        let data = unsafe { client.data.l };
        let source = data[0] as u64;
        let kind = client.message_type;
        if kind == atoms.enter {
            let enter = protocol::decode_enter(data.map(i64::from));
            // SAFETY: the source window is named by the message; reads are guarded by Xlib errors.
            let offered = if enter.more_types {
                unsafe { read_atoms(self.display, enter.source as Window, atoms.type_list) }
            } else {
                enter.types.clone()
            };
            let formats = FormatAtoms {
                uri_list: atoms.uri_list as u64,
                ark_service: atoms.ark_service as u64,
                ark_path: atoms.ark_path as u64,
                text_plain: atoms.text_plain as u64,
            };
            let offer = protocol::choose_offer(&offered, &formats);
            if let Some(state) = self.xdnd.as_mut() {
                state.target.enter_offer(&enter, offer);
            }
            Ok(true)
        } else if kind == atoms.position {
            let (root_x, root_y) = protocol::unpack_position(i64::from(data[2]));
            // SAFETY: display and window are this app's live resources.
            let (x, y) = unsafe { self.root_to_window(root_x, root_y) };
            let Some(state) = self.xdnd.as_mut() else {
                return Ok(true);
            };
            state
                .target
                .set_request(source, request_for_action(data[4] as u64, &atoms));
            let (events, replies) = state.target.position(source, x, y);
            let hover_only = state.hover_only();
            // SAFETY: replies reference this window's live display.
            unsafe { self.send_replies(&replies, atoms) };
            if hover_only {
                // Hover-only target: the entry under the pointer (strip included) is highlighted
                // and named in the enter/over event, so the owner can activate it after a hold.
                // A position with no session re-enters it (see `DropTarget::position`), which
                // refreshes the deadline, so a late position still cannot leave a stuck highlight
                // without one; a position that yields no event changes nothing.
                if !events.is_empty() {
                    let hit = self.hit_test(document, x as f32, y as f32);
                    let target = hit
                        .and_then(|index| document.compiled().nodes.get(index as usize))
                        .map(|node| node.action.to_string())
                        .filter(|action| !action.is_empty());
                    self.interaction.hover = hit;
                    self.mark_input_repaint();
                    emit_drag_events(self, events, document, on_action, target.as_deref())?;
                }
            } else {
                emit_drag_events(self, events, document, on_action, None)?;
            }
            Ok(true)
        } else if kind == atoms.leave {
            let events = self
                .xdnd
                .as_mut()
                .map(|state| state.target.leave(source))
                .unwrap_or_default();
            self.clear_drag_hover();
            emit_drag_events(self, events, document, on_action, None)?;
            Ok(true)
        } else if kind == atoms.drop_ {
            let time = data[2] as u64;
            let replies = match self.xdnd.as_mut() {
                Some(state) => state.target.drop_requested(source, time),
                None => return Ok(true),
            };
            // SAFETY: replies reference this window's live display.
            unsafe { self.send_replies(&replies, atoms) };
            if self.xdnd.as_ref().is_some_and(|state| state.hover_only()) {
                // A hover-only target never converts, so no drop event follows: end the hover here.
                self.clear_drag_hover();
                emit_drag_events(self, vec![DropEvent::Leave], document, on_action, None)?;
            }
            Ok(true)
        } else {
            // Stray status/finished replies belong to a drag this window is not sourcing.
            Ok(kind == atoms.status || kind == atoms.finished)
        }
    }

    /// Abandons a drop whose source never answered its conversion, or an idle hover-only target
    /// whose source vanished, within the stage timeout, and clears the hover highlight. Runs from
    /// the reactor wake that [`Self::xdnd_stall_wait`] armed.
    ///
    /// # Safety
    ///
    /// Must run on the thread that owns the live display.
    pub(crate) unsafe fn expire_stalled_drop<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        let Some(atoms) = self.xdnd.as_ref().map(|state| state.atoms) else {
            return Ok(());
        };
        let Some(state) = self.xdnd.as_mut() else {
            return Ok(());
        };
        let (events, replies) = state.target.expire_stalled(std::time::Instant::now());
        // SAFETY: replies and events reference this window's live display.
        unsafe { self.send_replies(&replies, atoms) };
        // An expired hover ends locally exactly like a `Leave`; no wire message is sent because
        // the target cannot send `XdndLeave` and no `XdndDrop` happened.
        self.clear_drag_hover();
        emit_drag_events(self, events, document, on_action, None)
    }

    /// Time left before a drop waiting on its source, or an idle hover-only target, must be
    /// abandoned, or `None` when nothing waits. The reactor wake uses it as a timeout, so neither a
    /// silent source nor a vanished hover source can hold the session open.
    pub(crate) fn xdnd_stall_wait(&self) -> Option<std::time::Duration> {
        let deadline = self.xdnd.as_ref()?.target.stall_deadline()?;
        Some(deadline.saturating_duration_since(std::time::Instant::now()))
    }

    /// Completes a pending drop when the converted `XdndSelection` arrives.
    ///
    /// # Safety
    ///
    /// `event` must be a SelectionNotify XEvent read from this app's display.
    pub(crate) unsafe fn handle_xdnd_selection_notify<F>(
        &mut self,
        event: &XEvent,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<bool, String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        let Some(atoms) = self.xdnd.as_ref().map(|state| state.atoms) else {
            return Ok(false);
        };
        // SAFETY: SelectionNotify shares SelectionEvent's layout; XEvent is at least that large.
        let note = unsafe { ptr::read(event as *const XEvent as *const SelectionEvent) };
        if note.requestor != self.window || note.selection != atoms.selection {
            return Ok(false);
        }
        // SAFETY: the window is this app's; the value is consumed (deleted) once read.
        let bytes = if note.property == 0 {
            None
        } else {
            unsafe { incr::take_drop_value(self.display, self.window, atoms) }
        };
        let Some(state) = self.xdnd.as_mut() else {
            return Ok(false);
        };
        let (events, replies) = state.target.selection_bytes(bytes);
        // SAFETY: replies reference this window's live display.
        unsafe { self.send_replies(&replies, atoms) };
        emit_drag_events(self, events, document, on_action, None)?;
        Ok(true)
    }

    /// # Safety
    ///
    /// Display and window must be this app's live resources.
    unsafe fn send_replies(&self, replies: &[Reply], atoms: XdndAtoms) {
        for reply in replies {
            match *reply {
                Reply::Status { source, accepted } => unsafe {
                    send_client_unflushed(
                        self.display,
                        source as Window,
                        atoms.status,
                        self.window,
                        [
                            protocol::status_flags(accepted) as c_long,
                            0,
                            0,
                            if accepted {
                                atoms.action_copy as c_long
                            } else {
                                0
                            },
                        ],
                    );
                },
                Reply::Finished { source, accepted } => unsafe {
                    send_client_unflushed(
                        self.display,
                        source as Window,
                        atoms.finished,
                        self.window,
                        [
                            protocol::status_flags(accepted) as c_long,
                            if accepted {
                                atoms.action_copy as c_long
                            } else {
                                0
                            },
                            0,
                            0,
                        ],
                    );
                },
                Reply::Convert { format, time } => unsafe {
                    XConvertSelection(
                        self.display,
                        atoms.selection,
                        format as Atom,
                        atoms.data,
                        self.window,
                        time as Time,
                    );
                },
            }
        }
        // One flush for the whole reply batch: the messages are queued in order with no blocking
        // call between them, so a single flush delivers the same sequence as a flush per message.
        if !replies.is_empty() {
            // SAFETY: display is this app's live connection.
            unsafe { XFlush(self.display) };
        }
    }

    /// Maps a root-relative pointer position into this window's coordinates.
    ///
    /// # Safety
    ///
    /// Display and window must be this app's live resources.
    unsafe fn root_to_window(&self, root_x: i32, root_y: i32) -> (i32, i32) {
        // SAFETY: display is live; out-pointers reference locals.
        unsafe {
            let root = XRootWindow(self.display, self.screen);
            let (mut x, mut y, mut child) = (0, 0, 0 as Window);
            XTranslateCoordinates(
                self.display,
                root,
                self.window,
                root_x,
                root_y,
                &mut x,
                &mut y,
                &mut child,
            );
            (x, y)
        }
    }

    /// Finds the deepest XdndAware window under a root point (excluding this window).
    ///
    /// # Safety
    ///
    /// Display must be live.
    unsafe fn xdnd_target_at(
        &self,
        x_root: i32,
        y_root: i32,
        aware: Atom,
    ) -> Option<(Window, u64)> {
        // SAFETY: display is live; out-pointers reference locals.
        unsafe {
            let root = XRootWindow(self.display, self.screen);
            let mut chain: Vec<Window> = Vec::new();
            let mut parent = root;
            while chain.len() < MAX_WINDOW_DEPTH {
                let (mut x, mut y, mut child) = (0, 0, 0 as Window);
                XTranslateCoordinates(
                    self.display,
                    root,
                    parent,
                    x_root,
                    y_root,
                    &mut x,
                    &mut y,
                    &mut child,
                );
                if child == 0 {
                    break;
                }
                chain.push(child);
                parent = child;
            }
            chain
                .iter()
                .rev()
                .filter(|window| **window != self.window)
                .find_map(|&window| {
                    read_property(self.display, window, aware, false)
                        .and_then(|(_, format, bytes)| {
                            (format == 32).then(|| first_long(&bytes)).flatten()
                        })
                        .map(|version| (window, version))
                })
        }
    }

    /// Runs a modal XDND drag of `paths` from this window. Blocks until the drop finishes,
    /// the drag is cancelled, or the pointer is released over nothing.
    ///
    /// # Safety
    ///
    /// Must run on the thread that owns the live display.
    pub(crate) unsafe fn run_file_drag(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let atoms = self
            .xdnd
            .as_ref()
            .map(|state| state.atoms)
            .ok_or("file drag requires an XDND-enabled window")?;
        if paths.is_empty() || !paths.iter().all(|path| path.is_absolute()) {
            return Err("file drag needs a non-empty list of absolute paths".into());
        }
        let mut outgoing = incr::Outgoing::new(protocol::encode_uri_list(paths));
        let (display, window) = (self.display, self.window);
        // SAFETY: display and window are live; every out-pointer is a local.
        unsafe {
            let root = XRootWindow(display, self.screen);
            let actions = [atoms.action_copy, atoms.action_move, atoms.action_link];
            XChangeProperty(
                display,
                window,
                atoms.action_list,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                actions.as_ptr().cast(),
                3,
            );
            XSetSelectionOwner(display, atoms.selection, window, CURRENT_TIME);
            if XGetSelectionOwner(display, atoms.selection) != window {
                return Err("could not own XdndSelection".into());
            }
            let grabbed = XGrabPointer(
                display,
                root,
                0,
                (POINTER_MOTION_MASK | BUTTON_RELEASE_MASK) as c_uint,
                GRAB_MODE_ASYNC,
                GRAB_MODE_ASYNC,
                0,
                0,
                CURRENT_TIME,
            );
            let mut deferred = Vec::new();
            let result = if grabbed == GRAB_SUCCESS {
                self.drag_loop(atoms, &mut outgoing, &mut deferred, paths)
            } else {
                Err(format!("pointer grab failed status={grabbed}"))
            };
            // INCR transfers still running when the drag ends are aborted here.
            incr::abort_all(display, &mut outgoing);
            XUngrabPointer(display, CURRENT_TIME);
            if XGetSelectionOwner(display, atoms.selection) == window {
                XSetSelectionOwner(display, atoms.selection, 0, CURRENT_TIME);
            }
            // Events this loop does not own go back to the window loop in their original order.
            for event in deferred.iter_mut().rev() {
                XPutBackEvent(display, event);
            }
            XFlush(display);
            result
        }
    }

    /// Retargets the drag at the window under root point `(x, y)`: sends Leave/Enter when the target
    /// changes and Position when the point moved. Used for motion and for the pointer position at grab time.
    ///
    /// # Safety
    ///
    /// Must run while this app owns the display and XdndSelection.
    unsafe fn track_pointer(
        &self,
        atoms: XdndAtoms,
        (x, y): (c_int, c_int),
        time: Time,
        action: DragAction,
        target: &mut Option<(Window, bool)>,
        last_position: &mut Option<(c_int, c_int, DragAction)>,
    ) {
        let (display, window) = (self.display, self.window);
        let requested = match action {
            DragAction::Copy => atoms.action_copy,
            DragAction::Move => atoms.action_move,
            DragAction::Link => atoms.action_link,
        };
        let uri = atoms.uri_list as c_long;
        // SAFETY: display is live.
        let found = unsafe { self.xdnd_target_at(x, y, atoms.aware) };
        if found.map(|f| f.0) != target.map(|t| t.0) {
            if let Some((old, _)) = *target {
                // SAFETY: display is live; the message carries only longs.
                unsafe { send_client(display, old, atoms.leave, window, [0; 4]) };
            }
            *target = found.map(|(w, _)| (w, false));
            if let Some((w, aware)) = found {
                let version = protocol::source_version_for(aware);
                // SAFETY: display is live; the message carries only longs.
                unsafe {
                    send_client(
                        display,
                        w,
                        atoms.enter,
                        window,
                        [(version << 24) as c_long, uri, 0, 0],
                    )
                };
            }
            *last_position = None;
        }
        if let Some((w, _)) = *target
            && *last_position != Some((x, y, action))
        {
            let packed = protocol::pack_position(x, y) as c_long;
            // SAFETY: display is live; the message carries only longs.
            unsafe {
                send_client(
                    display,
                    w,
                    atoms.position,
                    window,
                    [0, packed, time as c_long, requested as c_long],
                )
            };
            *last_position = Some((x, y, action));
        }
    }

    /// # Safety
    ///
    /// Must run while this app owns the display and XdndSelection.
    unsafe fn drag_loop(
        &self,
        atoms: XdndAtoms,
        outgoing: &mut incr::Outgoing,
        deferred: &mut Vec<XEvent>,
        paths: &[PathBuf],
    ) -> Result<(), String> {
        let (display, window) = (self.display, self.window);
        // Target window and whether it last accepted the position.
        let mut target: Option<(Window, bool)> = None;
        let mut last_position: Option<(c_int, c_int, DragAction)> = None;
        // SAFETY: the display outlives the loop, which owns the icon.
        let icon = unsafe { DragIcon::new(display) };
        let mut time: Time;
        let mut dropped: Option<(Window, Instant)> = None;
        // The grab generates no motion for the pointer's current position: target it now, or a release
        // without further motion would drop on nothing.
        // SAFETY: display is live; out-pointers reference locals.
        unsafe {
            let root = XRootWindow(display, self.screen);
            let (mut r, mut c, mut rx, mut ry, mut wx, mut wy, mut mask) =
                (0 as Window, 0 as Window, 0, 0, 0, 0, 0 as c_uint);
            if crate::xinput::XQueryPointer(
                display, root, &mut r, &mut c, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask,
            ) != 0
            {
                self.track_pointer(
                    atoms,
                    (rx, ry),
                    CURRENT_TIME,
                    action_for_mask(mask),
                    &mut target,
                    &mut last_position,
                );
                if let Some(icon) = &icon {
                    icon.show((rx, ry), action_for_mask(mask), paths);
                }
            }
        }
        // The root pointer grab is released only by this loop. A release that never arrives (lost
        // while the grab was being set up, or delivered to another grab) would leave every client
        // without pointer input, so the button state is re-read periodically and the drag ends
        // when no button is down anymore.
        // SAFETY: display is live.
        let root_window = unsafe { XRootWindow(display, self.screen) };
        let mut next_button_check = Instant::now() + BUTTON_CHECK_INTERVAL;
        loop {
            if outgoing.busy() {
                // SAFETY: display is live.
                unsafe { incr::reap_expired(display, outgoing) };
            }
            // A drop ends once its target has finished, or at the deadline when no INCR transfer
            // is still being read: a transfer ends by its own idle or absolute timeout instead.
            if let Some((_, deadline)) = dropped
                && Instant::now() >= deadline
                && !outgoing.busy()
            {
                return Ok(());
            }
            // SAFETY: display is live; QUEUED_AFTER_FLUSH reads the socket without blocking.
            if unsafe { XEventsQueued(display, QUEUED_AFTER_FLUSH) } == 0 {
                if dropped.is_none() && Instant::now() >= next_button_check {
                    next_button_check = Instant::now() + BUTTON_CHECK_INTERVAL;
                    // SAFETY: display and root are live; out-pointers reference locals.
                    if !unsafe { buttons_still_down(display, root_window) } {
                        if let Some((w, _)) = target {
                            // SAFETY: display is live; the message carries only longs.
                            unsafe { send_client(display, w, atoms.leave, window, [0; 4]) };
                        }
                        return Ok(());
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let mut raw = MaybeUninit::<XEvent>::uninit();
            // SAFETY: events are queued, so XNextEvent returns without blocking.
            let event = unsafe {
                XNextEvent(display, raw.as_mut_ptr());
                raw.assume_init()
            };
            // SAFETY: type_ is the discriminator common to every XEvent arm.
            match unsafe { event.type_ } {
                MOTION_NOTIFY => {
                    if dropped.is_some() {
                        continue;
                    }
                    // SAFETY: the discriminator selects XMotionEvent.
                    let motion = unsafe { event.xmotion };
                    unsafe {
                        self.track_pointer(
                            atoms,
                            (motion.x_root, motion.y_root),
                            motion.time,
                            action_for_mask(motion.state),
                            &mut target,
                            &mut last_position,
                        )
                    };
                    if let Some(icon) = &icon {
                        icon.show(
                            (motion.x_root, motion.y_root),
                            action_for_mask(motion.state),
                            paths,
                        );
                    }
                }
                BUTTON_RELEASE => {
                    // SAFETY: the discriminator selects XButtonEvent.
                    time = unsafe { event.xbutton.time };
                    if dropped.is_some() {
                        continue;
                    }
                    match target {
                        Some((w, true)) => {
                            unsafe {
                                send_client(
                                    display,
                                    w,
                                    atoms.drop_,
                                    window,
                                    [0, time as c_long, 0, 0],
                                )
                            };
                            dropped = Some((w, Instant::now() + FINISH_TIMEOUT));
                        }
                        Some((w, false)) => {
                            unsafe { send_client(display, w, atoms.leave, window, [0; 4]) };
                            return Ok(());
                        }
                        None => return Ok(()),
                    }
                }
                KEY_PRESS => {
                    // SAFETY: the discriminator selects XKeyEvent.
                    let mut key = unsafe { event.xkey };
                    if u64::from(unsafe { XLookupKeysym(&mut key, 0) }) == XK_ESCAPE {
                        if let Some((w, _)) = target {
                            unsafe { send_client(display, w, atoms.leave, window, [0; 4]) };
                        }
                        return Ok(());
                    }
                    deferred.push(event);
                }
                CLIENT_MESSAGE => {
                    // SAFETY: the discriminator selects XClientMessageEvent.
                    let client = unsafe { event.xclient };
                    // SAFETY: format-32 client messages carry longs in `l`.
                    let from = unsafe { client.data.l[0] } as Window;
                    if client.message_type == atoms.status
                        && target.map(|t| t.0) == Some(from)
                        && let Some(state) = target.as_mut()
                    {
                        // SAFETY: format-32 client message; `l` is the live arm.
                        state.1 =
                            unsafe { client.data.l[1] } & (protocol::STATUS_ACCEPT as c_long) != 0;
                    } else if client.message_type == atoms.finished
                        && dropped.map(|d| d.0) == Some(from)
                    {
                        return Ok(());
                    }
                }
                SELECTION_REQUEST => {
                    // SAFETY: SelectionRequest shares SelectionRequestEvent's layout.
                    let request = unsafe {
                        ptr::read(&event as *const XEvent as *const SelectionRequestEvent)
                    };
                    if request.selection == atoms.selection {
                        // SAFETY: requestor is a live window named by the server.
                        unsafe { answer_selection_request(display, atoms, outgoing, &request) };
                    }
                }
                incr::PROPERTY_NOTIFY => {
                    // SAFETY: the discriminator selects the PropertyNotify layout.
                    let note = unsafe { ptr::read(&event as *const XEvent as *const PropertyNote) };
                    // A requestor's delete of an INCR property asks for the next chunk. Any other
                    // property event belongs to the window loop.
                    // SAFETY: display is live; a window no transfer serves is simply not matched.
                    let served = note.state == incr::PROPERTY_DELETE
                        && unsafe {
                            incr::serve_next_chunk(display, atoms, outgoing, note.window, note.atom)
                        };
                    if !served {
                        deferred.push(event);
                    }
                }
                SELECTION_CLEAR => return Ok(()),
                _ => deferred.push(event),
            }
        }
    }
}

/// How often a file drag re-reads the pointer's button state while no X event is queued.
const BUTTON_CHECK_INTERVAL: Duration = Duration::from_millis(100);
/// X11 `Button1Mask | Button2Mask | Button3Mask`: a drag may start with any of the three buttons.
const DRAG_BUTTON_MASK: c_uint = (1 << 8) | (1 << 9) | (1 << 10);

/// Whether a pointer modifier-state mask still reports a drag button held.
pub(crate) const fn mask_has_drag_button(mask: c_uint) -> bool {
    mask & DRAG_BUTTON_MASK != 0
}

/// Reads the server's pointer state. A failed query counts as held, so an unanswered query never
/// ends a drag by itself; only a reply showing every button up does.
///
/// # Safety
///
/// `display` must be live and `root` a window of its screen.
unsafe fn buttons_still_down(display: *mut Display, root: Window) -> bool {
    let (mut r, mut c, mut rx, mut ry, mut wx, mut wy, mut mask) =
        (0 as Window, 0 as Window, 0, 0, 0, 0, 0 as c_uint);
    // SAFETY: out-pointers reference locals; the display is live per the caller.
    let same_screen = unsafe {
        crate::xinput::XQueryPointer(
            display, root, &mut r, &mut c, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask,
        )
    };
    same_screen == 0 || mask_has_drag_button(mask)
}

/// Serves `XdndSelection` as `TARGETS` or `text/uri-list`, refusing anything else. A URI list too
/// large for one write goes out by INCR (see `incr::serve_uri_list`).
///
/// # Safety
///
/// `display` must be live and `request.requestor` a valid window id.
unsafe fn answer_selection_request(
    display: *mut Display,
    atoms: XdndAtoms,
    outgoing: &mut incr::Outgoing,
    request: &SelectionRequestEvent,
) {
    let property = if request.property == 0 {
        request.target
    } else {
        request.property
    };
    let mut served = 0;
    // SAFETY: data buffers outlive the XChangeProperty calls that reference them.
    unsafe {
        if request.target == atoms.targets {
            let list: [c_long; 2] = [atoms.targets as c_long, atoms.uri_list as c_long];
            XChangeProperty(
                display,
                request.requestor,
                property,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                list.as_ptr().cast(),
                2,
            );
            served = property;
        } else if request.target == atoms.uri_list
            && incr::serve_uri_list(display, atoms, outgoing, request.requestor, property)
        {
            served = property;
        }
        send_selection_notify(
            display,
            request.requestor,
            request.selection,
            request.target,
            served,
            request.time,
        );
    }
}

#[cfg(test)]
mod button_watchdog_tests {
    use super::mask_has_drag_button;

    #[test]
    fn any_drag_button_keeps_the_drag_alive() {
        assert!(mask_has_drag_button(1 << 8), "button 1");
        assert!(mask_has_drag_button(1 << 9), "button 2");
        assert!(mask_has_drag_button(1 << 10), "button 3");
        assert!(
            mask_has_drag_button((1 << 8) | (1 << 0)),
            "shift held with button 1"
        );
    }

    #[test]
    fn no_drag_button_releases_the_grab() {
        assert!(!mask_has_drag_button(0));
        assert!(!mask_has_drag_button(1 << 0), "modifier without a button");
        assert!(
            !mask_has_drag_button((1 << 11) | (1 << 12)),
            "wheel and extra buttons only"
        );
    }
}
