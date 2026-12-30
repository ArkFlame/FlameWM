//! XDND to `wl_data_device` bridge: an X11 file drag (`XWayland`) dropped on a native Wayland window.
//!
//! Smithay's X11 WM bridges the clipboard and primary selections, not XDND. `XdndSelection` is
//! watched here; its URI list is read as soon as a drag starts. When the held pointer reaches a
//! native surface, a compositor drag offers those bytes, and returning to an X surface cancels it
//! so plain XDND carries on. Precedent: `.vendor/kwin/src/xwayland/drag_x.cpp`.

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay::input::Seat;
use smithay::input::pointer::GrabStartData;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode as CalloopMode, PostAction};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::DndAction;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::x11rb::CURRENT_TIME;
use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::protocol::Event;
use smithay::reexports::x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::selection::data_device::{ServerDndGrabHandler, SourceMetadata, start_dnd};

use crate::clipboard::{Payload, write_off_loop};
use crate::state::State;

const URI_LIST: &str = "text/uri-list";
const BTN_LEFT: u32 = 0x110;
/// Matches the gap the `FlameWM` X11 drag icon keeps from the pointer.
const ICON_OFFSET: f64 = 14.0;

pub struct XdndBridge {
    conn: RustConnection,
    /// Our `InputOnly` window: conversion requestor, and owner of `XdndSelection` to end a drag.
    window: u32,
    selection: u32,
    uri_list: u32,
    property: u32,
    window_type: u32,
    type_dnd: u32,
    root: u32,
    hover_atom: u32,
    /// Root property value: the held pointer is over a native surface, which X cannot see.
    native_hover: bool,
    /// An X client owns `XdndSelection` for a drag that may still be running.
    dragging: bool,
    /// The compositor drag holds the pointer.
    grabbed: bool,
    data: Option<Arc<Payload>>,
    /// X drag-icon windows, moved along while the X server sees no pointer.
    icons: Vec<u32>,
}

impl XdndBridge {
    /// Blocking round trips: run on the X11 setup thread.
    pub fn connect(display: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let (conn, screen) = RustConnection::connect(Some(&format!(":{display}")))?;
        let root = conn.setup().roots[screen].root;
        let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let selection = atom("XdndSelection")?;
        let uri_list = atom(URI_LIST)?;
        let property = atom("_FLAMEWM_XDND_BRIDGE")?;
        let window_type = atom("_NET_WM_WINDOW_TYPE")?;
        let type_dnd = atom("_NET_WM_WINDOW_TYPE_DND")?;
        let hover_atom = atom("_FLAMEWM_NATIVE_HOVER")?;
        let window = conn.generate_id()?;
        conn.create_window(
            0,
            window,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.xfixes_select_selection_input(
            window,
            selection,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?;
        conn.flush()?;
        Ok(Self {
            conn,
            window,
            selection,
            uri_list,
            property,
            window_type,
            type_dnd,
            root,
            hover_atom,
            native_hover: false,
            dragging: false,
            grabbed: false,
            data: None,
            icons: Vec::new(),
        })
    }

    pub fn socket(&self) -> std::io::Result<UnixStream> {
        Ok(UnixStream::from(
            self.conn.stream().as_fd().try_clone_to_owned()?,
        ))
    }

    /// Whether pointer motion has to consult the bridge.
    pub const fn active(&self) -> bool {
        self.dragging || self.grabbed || self.native_hover
    }

    /// Tells the `FlameWM` desktop that its icon drag left for a native window.
    fn set_native_hover(&mut self, native: bool) {
        if native == self.native_hover {
            return;
        }
        self.native_hover = native;
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            self.root,
            self.hover_atom,
            AtomEnum::CARDINAL,
            &[u32::from(native)],
        );
        let _ = self.conn.flush();
    }

    fn drain(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::XfixesSelectionNotify(note) if note.selection == self.selection => {
                    if note.owner == self.window {
                        continue;
                    }
                    if note.owner == 0 {
                        // A running compositor drag already holds the bytes and outlives the source.
                        self.dragging = false;
                        continue;
                    }
                    self.dragging = true;
                    self.data = None;
                    self.conn.convert_selection(
                        self.window,
                        self.selection,
                        self.uri_list,
                        self.property,
                        note.selection_timestamp,
                    )?;
                }
                Event::SelectionNotify(note)
                    if note.selection == self.selection && note.property != 0 =>
                {
                    let reply = self
                        .conn
                        .get_property(true, self.window, note.property, AtomEnum::ANY, 0, 1 << 18)?
                        .reply()?;
                    // Only a whole URI list: an INCR transfer (over ~256 KiB) is not bridged.
                    if reply.type_ == self.uri_list && reply.bytes_after == 0 {
                        self.data = Some(Arc::new(reply.value.into()));
                    }
                }
                _ => {}
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    fn find_icons(&mut self, candidates: impl Iterator<Item = u32>) {
        self.icons = candidates
            .filter(|&window| {
                self.conn
                    .get_property(false, window, self.window_type, AtomEnum::ATOM, 0, 8)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .and_then(|reply| reply.value32().map(|mut v| v.any(|a| a == self.type_dnd)))
                    .unwrap_or(false)
            })
            .collect();
    }

    fn move_icons(&self, x: i32, y: i32) {
        if self.icons.is_empty() {
            return;
        }
        for &window in &self.icons {
            let _ = self
                .conn
                .configure_window(window, &ConfigureWindowAux::new().x(x).y(y));
        }
        let _ = self.conn.flush();
    }

    /// Taking the selection ends the X source's modal drag, which never sees the release.
    fn end_source(&mut self) {
        self.grabbed = false;
        self.dragging = false;
        let _ = self
            .conn
            .set_selection_owner(self.window, self.selection, CURRENT_TIME);
        let _ = self.conn.flush();
    }
}

impl State {
    /// Keeps the bridge of a freshly started `XWayland` and registers its events.
    pub fn attach_xdnd_bridge(&mut self, bridge: XdndBridge) {
        let source = bridge
            .conn
            .stream()
            .as_fd()
            .try_clone_to_owned()
            .map(|fd: OwnedFd| Generic::new(fd, Interest::READ, CalloopMode::Level));
        self.xdnd = Some(bridge);
        let inserted = source.map_err(|e| e.to_string()).and_then(|source| {
            self.loop_handle
                .insert_source(source, |_, _, state: &mut State| {
                    match state.xdnd.as_mut().map(XdndBridge::drain) {
                        Some(Ok(())) => Ok::<_, std::io::Error>(PostAction::Continue),
                        Some(Err(error)) => {
                            flamewm_api::diag_eprintln!("flamewm-wayland: XDND bridge: {error}");
                            state.xdnd = None;
                            Ok(PostAction::Remove)
                        }
                        None => Ok(PostAction::Remove),
                    }
                })
                .map(drop)
                .map_err(|e| e.to_string())
        });
        if let Err(error) = inserted {
            flamewm_api::diag_eprintln!("flamewm-wayland: XDND bridge unavailable: {error}");
            self.xdnd = None;
        }
    }

    /// Pointer motion during an X drag. `held` is whether a button is down, `hover` the surface
    /// under the pointer. True when the compositor drag owns the pointer, so `hover` gets focus.
    pub(crate) fn xdnd_motion(
        &mut self,
        held: bool,
        hover: Option<&WlSurface>,
        location: Point<f64, Logical>,
        time: u32,
    ) -> bool {
        let x_client = self
            .xwayland_client
            .as_ref()
            .map(smithay::reexports::wayland_server::Client::id);
        let over_x = hover.map(|s| s.client().map(|c| c.id()) == x_client);
        let scale = self.xwayland_client_scale();
        let Some(bridge) = self.xdnd.as_mut() else {
            return false;
        };
        bridge.set_native_hover(held && over_x == Some(false));
        if !held {
            // Release without a compositor drag: the X source handles it, and a source that keeps
            // the selection must not turn a later press into a drag.
            if !bridge.grabbed {
                bridge.dragging = false;
            }
            return bridge.grabbed;
        }
        let at = |v: f64| (v * scale + ICON_OFFSET).round() as i32;
        if bridge.grabbed {
            if over_x != Some(true) {
                bridge.move_icons(at(location.x), at(location.y));
                return true;
            }
            // Cleared first: the cancel callbacks below must not end the X source.
            bridge.grabbed = false;
            if let Some(pointer) = self.seat.get_pointer() {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
            }
            return false;
        }
        if over_x != Some(false) || !bridge.dragging || bridge.data.is_none() || self.session_locked
        {
            return false;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let button = pointer.grab_start_data().map_or(BTN_LEFT, |s| s.button);
        bridge.grabbed = true;
        bridge.find_icons(self.unmanaged.iter().map(|u| u.surface.window_id()));
        bridge.move_icons(at(location.x), at(location.y));
        let start = GrabStartData {
            focus: None,
            button,
            location,
        };
        let seat = self.seat.clone();
        let dh = self.display.clone();
        start_dnd(
            &dh,
            &seat,
            self,
            SERIAL_COUNTER.next_serial(),
            Some(start),
            None,
            SourceMetadata {
                mime_types: [URI_LIST, "text/plain;charset=utf-8", "text/plain"]
                    .map(String::from)
                    .to_vec(),
                dnd_action: DndAction::Copy | DndAction::Move,
            },
        );
        true
    }
}

impl ServerDndGrabHandler for State {
    fn send(&mut self, _mime_type: String, fd: OwnedFd, _seat: Seat<Self>) {
        let Some(data) = self.xdnd.as_ref().and_then(|b| b.data.clone()) else {
            return;
        };
        write_off_loop(data, fd);
    }

    fn dropped(&mut self, _seat: Seat<Self>) {
        if let Some(bridge) = self.xdnd.as_mut().filter(|b| b.grabbed) {
            bridge.end_source();
        }
    }
}
