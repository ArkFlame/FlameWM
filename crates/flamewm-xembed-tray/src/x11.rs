//! X11 owner of `_NET_SYSTEM_TRAY_S<n>`. It docks legacy tray clients into a container window,
//! redirects them through `XComposite`, watches their pixels with `XDamage`, and forwards tray clicks.
//!
//! Follows KDE's `xembed-sni-proxy` (`fdoselectionmanager.cpp`, `sniproxy.cpp`). A docked container
//! waits off-screen with no input region. A click moves it under the pointer with the icon's centre
//! on the pointer, takes input and stacks above, then delivers the press and release as KDE does:
//! synthetic `SendEvent` when the client selected `ButtonPress` (or a descendant did), `XTest` otherwise.
//! The container is then hidden again at once, or after 300 ms under Wayland for `XTest` clicks.
//!
//! Deliberate differences: the selection is claimed with `CurrentTime` (ICCCM-permitted, and it
//! avoids a blocking timestamp round trip at login); the off-screen placement stands in for KDE's
//! zero-opacity container, so the owner does not depend on compositor opacity support; the container
//! does not select `SubstructureRedirect`, so the owner never has to answer map or configure requests.
//!
//! Raw event bytes are decoded by offset (the X11 wire layout) rather than through the parsed
//! `Event` enum, because the DAMAGE event code is only known after `extension_information`.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, RawFd};
use std::time::Duration;

use flamewm_api::{FlameError, FlameResult};
use flamewm_x11_desktop::atoms::intern_array;
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::damage::{self, ConnectionExt as _, ReportLevel};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, CLIENT_MESSAGE_EVENT, ClientMessageEvent, ClipOrdering, ColormapAlloc,
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, DESTROY_NOTIFY_EVENT, EventMask,
    ImageFormat, MapState, PropMode, Rectangle, SELECTION_CLEAR_EVENT, Screen, SetMode, StackMode,
    UNMAP_NOTIFY_EVENT, VisualClass, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::bus::Click;
use crate::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, CapturedIcon, MAX_ICON_EDGE, button_event,
    click_point, dock_request_window, sni_pixels_from_zpixmap, wire_coordinate,
};

const SELECTION_PREFIX: &str = "_NET_SYSTEM_TRAY_S";
const OPCODE_ATOM: &str = "_NET_SYSTEM_TRAY_OPCODE";
/// Tells clients which visual to create their icon with. Without it GTK uses the 24-bit root visual
/// with a `ParentRelative` background, and the server refuses (`BadMatch`) to reparent that window
/// into a 32-bit container, so the icon never docks.
const VISUAL_ATOM: &str = "_NET_SYSTEM_TRAY_VISUAL";
const MANAGER_ATOM: &str = "MANAGER";
const XEMBED_ATOM: &str = "_XEMBED";
/// `XEMBED_EMBEDDED_NOTIFY`, the message that tells a client it now has a container.
const XEMBED_EMBEDDED_NOTIFY: u32 = 0;
const XEMBED_VERSION: u32 = 0;
const COMPOSITE_VERSION: (u32, u32) = (0, 4);
const DAMAGE_VERSION: (u32, u32) = (1, 1);
/// Bounds one drain so a flood of events cannot starve the shell's other sources. The socket
/// stays readable, so the reactor calls again on its next turn.
const MAX_EVENTS_PER_TURN: usize = 256;
/// Longest title read, in 32-bit units (`_NET_WM_NAME` is UTF-8, so 2 KiB of text at most).
const TITLE_UNITS: u32 = 512;
/// Where a docked container waits between clicks: one pixel past the widest icon to the left and
/// above the screen, so the whole container is off every screen and cannot be hit.
const HIDDEN_POSITION: i16 = -257;
/// How long an `XTest` click keeps its container under the pointer on Wayland, where the event must
/// pass through `XWayland` and the compositor before it reaches the client (KDE uses the same delay).
pub const WAYLAND_RELEASE_DELAY: Duration = Duration::from_millis(300);
/// Deepest window tree the `ButtonPress` check descends. Real icon trees are two or three levels deep.
const BUTTON_CHECK_DEPTH: u8 = 8;

/// What the owner did with one X event. The caller mirrors these into the `StatusNotifierItem` export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// A client docked: its container exists, and the client is redirected, damaged and mapped.
    Docked(u32),
    /// A docked client painted. Its damage is already acknowledged; capture it again.
    Damaged(u32),
    /// A docked client went away: unmapped, or destroyed. Its container is gone.
    Undocked(u32),
    /// Another client took the selection. Every docked client went back to the root.
    Lost,
}

/// How a click reaches a docked client, chosen once at dock time as KDE does: synthetic events when
/// the client (or a descendant) selected `ButtonPress`, `XTest` for the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickMode {
    Direct,
    XTest,
}

/// Per-client resources, created at dock time and released at undock time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Docked {
    container: u32,
    damage: u32,
    mode: ClickMode,
}

/// The visual the containers are created with. A 32-bit ARGB visual keeps icon alpha; the root
/// visual is the fallback when the server offers none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContainerVisual {
    id: u32,
    depth: u8,
    colormap: u32,
}

/// Owns the tray selection and every docked client on one X connection.
pub struct XEmbedTray {
    conn: RustConnection,
    root: u32,
    owner: u32,
    selection: u32,
    opcode: u32,
    xembed: u32,
    damage_event: u8,
    visual: ContainerVisual,
    black_pixel: u32,
    docked: BTreeMap<u32, Docked>,
    /// True in a Wayland session, where KDE warps the pointer and delays the `XTest` release.
    wayland: bool,
    net_wm_name: u32,
    utf8_string: u32,
    wm_name: u32,
    string: u32,
    /// Set when the last drain stopped at [`MAX_EVENTS_PER_TURN`] with events possibly still queued.
    capped: bool,
}

impl XEmbedTray {
    /// Connects, checks the Composite and Damage extensions, and claims `_NET_SYSTEM_TRAY_S<n>`.
    ///
    /// Returns an error without side effects that outlive the connection (the owner window and the
    /// selection die with it), so the caller can log it and keep the session running.
    pub fn claim() -> FlameResult<Self> {
        let (conn, screen_num) = x11rb::connect(None).map_err(x11_error)?;
        let (root, black_pixel, default_colormap, pick) = {
            let screen = conn
                .setup()
                .roots
                .get(screen_num)
                .ok_or_else(|| FlameError::unavailable("X11 screen missing from setup"))?;
            (
                screen.root,
                screen.black_pixel,
                screen.default_colormap,
                pick_visual(screen),
            )
        };

        conn.composite_query_version(COMPOSITE_VERSION.0, COMPOSITE_VERSION.1)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?;
        conn.damage_query_version(DAMAGE_VERSION.0, DAMAGE_VERSION.1)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?;
        let damage_event = conn
            .extension_information(damage::X11_EXTENSION_NAME)
            .map_err(x11_error)?
            .ok_or_else(|| FlameError::unavailable("X11 DAMAGE extension is missing"))?
            .first_event;

        let colormap = if pick.argb {
            let colormap = conn.generate_id().map_err(x11_error)?;
            conn.create_colormap(ColormapAlloc::NONE, colormap, root, pick.id)
                .map_err(x11_error)?
                .check()
                .map_err(x11_error)?;
            colormap
        } else {
            default_colormap
        };

        let selection_name = format!("{SELECTION_PREFIX}{screen_num}");
        let [
            selection,
            opcode,
            manager,
            xembed,
            net_wm_name,
            utf8_string,
            wm_name,
            string,
            visual_atom,
        ] = intern_array(
            &conn,
            false,
            [
                selection_name.as_str(),
                OPCODE_ATOM,
                MANAGER_ATOM,
                XEMBED_ATOM,
                "_NET_WM_NAME",
                "UTF8_STRING",
                "WM_NAME",
                "STRING",
                VISUAL_ATOM,
            ],
        )
        .map_err(x11_error)?;

        // An input-only 1x1 window that exists to own the selection. It never maps.
        let owner = conn.generate_id().map_err(x11_error)?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            owner,
            root,
            -100,
            -100,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )
        .map_err(x11_error)?
        .check()
        .map_err(x11_error)?;

        // Published before the selection is claimed, so no client reads the tray without it.
        conn.change_property32(
            PropMode::REPLACE,
            owner,
            visual_atom,
            AtomEnum::VISUALID,
            &[pick.id],
        )
        .map_err(x11_error)?
        .check()
        .map_err(x11_error)?;

        conn.set_selection_owner(owner, selection, x11rb::CURRENT_TIME)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        let current = conn
            .get_selection_owner(selection)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?
            .owner;
        if current != owner {
            return Err(FlameError::unavailable(
                "X server did not grant the system tray selection",
            ));
        }

        // ClientMessage MANAGER on the root tells every interested client the tray is ready.
        let announce = ClientMessageEvent::new(
            32,
            root,
            manager,
            [x11rb::CURRENT_TIME, selection, owner, 0, 0],
        );
        conn.send_event(false, root, EventMask::STRUCTURE_NOTIFY, announce)
            .map_err(x11_error)?;
        conn.flush().map_err(x11_error)?;

        Ok(Self {
            conn,
            root,
            owner,
            selection,
            opcode,
            xembed,
            damage_event,
            visual: ContainerVisual {
                id: pick.id,
                depth: pick.depth,
                colormap,
            },
            black_pixel,
            docked: BTreeMap::new(),
            wayland: std::env::var_os("XDG_SESSION_TYPE").is_some_and(|value| value == "wayland"),
            net_wm_name,
            utf8_string,
            wm_name,
            string,
            capped: false,
        })
    }

    /// The socket fd the shell's reactor watches. The owner does not own the fd.
    #[must_use]
    pub fn wake_fd(&self) -> RawFd {
        self.conn.stream().as_raw_fd()
    }

    /// Handles up to [`MAX_EVENTS_PER_TURN`] pending events and reports what changed. When
    /// [`Self::needs_turn`] is true, the caller drains again before it waits for the socket: events
    /// the connection already read may be queued with the socket quiet.
    pub fn drain_events(&mut self) -> FlameResult<Vec<TrayEvent>> {
        let mut events = Vec::new();
        self.capped = false;
        for _ in 0..MAX_EVENTS_PER_TURN {
            let Some(raw) = self.conn.poll_for_raw_event().map_err(x11_error)? else {
                return Ok(events);
            };
            match self.handle(&raw)? {
                Some(TrayEvent::Lost) => {
                    events.push(TrayEvent::Lost);
                    return Ok(events);
                }
                Some(event) => events.push(event),
                None => {}
            }
        }
        self.capped = true;
        Ok(events)
    }

    /// True when the last [`Self::drain_events`] stopped at its bound with events possibly queued.
    #[must_use]
    pub fn needs_turn(&self) -> bool {
        self.capped
    }

    /// The title of a docked client: `_NET_WM_NAME` (UTF-8), else `WM_NAME`. `Ok(None)` when the
    /// window is not docked or names itself with neither property.
    pub fn window_title(&self, window: u32) -> FlameResult<Option<String>> {
        if !self.docked.contains_key(&window) {
            return Ok(None);
        }
        for (property, kind) in [
            (self.net_wm_name, self.utf8_string),
            (self.wm_name, self.string),
        ] {
            let Ok(reply) = self
                .conn
                .get_property(false, window, property, kind, 0, TITLE_UNITS)
                .map_err(x11_error)?
                .reply()
            else {
                continue;
            };
            if !reply.value.is_empty() {
                return Ok(Some(String::from_utf8_lossy(&reply.value).into_owned()));
            }
        }
        Ok(None)
    }

    /// Captures the current pixels of a docked client as an `IconPixmap` (ARGB32, network order).
    /// Returns `Ok(None)` when the window is not docked, is unmapped, or is larger than
    /// [`MAX_ICON_EDGE`]. Those are normal states, not errors.
    pub fn capture(&self, window: u32) -> FlameResult<Option<CapturedIcon>> {
        if !self.docked.contains_key(&window) {
            return Ok(None);
        }
        let conn = &self.conn;
        let Ok(geometry) = conn.get_geometry(window).map_err(x11_error)?.reply() else {
            return Ok(None);
        };
        let (width, height) = (u32::from(geometry.width), u32::from(geometry.height));
        if width == 0 || height == 0 || width > MAX_ICON_EDGE || height > MAX_ICON_EDGE {
            return Ok(None);
        }
        let pixmap = conn.generate_id().map_err(x11_error)?;
        // The named pixmap is the window's off-screen copy. It exists only if naming succeeded, so
        // it is freed only then.
        if conn
            .composite_name_window_pixmap(window, pixmap)
            .map_err(x11_error)?
            .check()
            .is_err()
        {
            return Ok(None);
        }
        let image = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                0,
                0,
                geometry.width,
                geometry.height,
                u32::MAX,
            )
            .map_err(x11_error)?
            .reply();
        let _ = conn.free_pixmap(pixmap);
        let Ok(image) = image else {
            return Ok(None);
        };
        Ok(
            sni_pixels_from_zpixmap(&image.data, width, height, image.depth).map(|argb| {
                CapturedIcon {
                    width,
                    height,
                    argb,
                }
            }),
        )
    }

    /// Injects a tray click into a docked client, as KDE's proxy does. The container moves so the
    /// icon's centre is under the reported pointer position, takes input and stacks above; the press
    /// and release follow; then the container is hidden again. Returns `Ok(true)` when the hide is
    /// left to the caller: an `XTest` click under Wayland, which must wait [`WAYLAND_RELEASE_DELAY`]
    /// before [`Self::release_click`]. Returns `Ok(false)` for a window that is not docked.
    pub fn forward_click(&self, click: Click) -> FlameResult<bool> {
        let Some(docked) = self.docked.get(&click.window).copied() else {
            return Ok(false);
        };
        let conn = &self.conn;
        let Ok(geometry) = conn.get_geometry(click.window).map_err(x11_error)?.reply() else {
            return Ok(false);
        };
        let centre = click_point(u32::from(geometry.width), u32::from(geometry.height));
        let (root_x, root_y) = click.root;
        let origin = (
            root_x.saturating_sub(i32::from(centre.0)),
            root_y.saturating_sub(i32::from(centre.1)),
        );
        conn.configure_window(
            docked.container,
            &ConfigureWindowAux::new()
                .x(origin.0)
                .y(origin.1)
                // The container was sized when the client docked, which can be before the client sized
                // itself (GTK docks at 1x1). A smaller container lets the XTest click miss it.
                .width(u32::from(geometry.width))
                .height(u32::from(geometry.height))
                .stack_mode(StackMode::ABOVE),
        )
        .map_err(x11_error)?;
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            docked.container,
            0,
            0,
            &[Rectangle {
                x: 0,
                y: 0,
                width: u16::MAX,
                height: u16::MAX,
            }],
        )
        .map_err(x11_error)?;
        if self.wayland {
            conn.warp_pointer(x11rb::NONE, click.window, 0, 0, 0, 0, centre.0, centre.1)
                .map_err(x11_error)?;
        }

        let button = click.kind.x_button();
        let root_point = (wire_coordinate(root_x), wire_coordinate(root_y));
        match docked.mode {
            ClickMode::Direct => {
                let press = button_event(
                    BUTTON_PRESS_EVENT,
                    click.window,
                    self.root,
                    button,
                    root_point,
                    centre,
                    x11rb::CURRENT_TIME,
                );
                let release = button_event(
                    BUTTON_RELEASE_EVENT,
                    click.window,
                    self.root,
                    button,
                    root_point,
                    centre,
                    x11rb::CURRENT_TIME,
                );
                conn.send_event(false, click.window, EventMask::BUTTON_PRESS, press)
                    .map_err(x11_error)?;
                conn.send_event(false, click.window, EventMask::BUTTON_RELEASE, release)
                    .map_err(x11_error)?;
            }
            // XTest hits whatever is under the pointer. If that is not this container (the pointer
            // moved on), a click would land on another window, possibly the tray icon itself.
            ClickMode::XTest
                if !self.wayland
                    && conn
                        .query_pointer(self.root)
                        .map_err(x11_error)?
                        .reply()
                        .map_err(x11_error)?
                        .child
                        != docked.container => {}
            ClickMode::XTest => {
                conn.xtest_fake_input(
                    BUTTON_PRESS_EVENT,
                    button,
                    x11rb::CURRENT_TIME,
                    self.root,
                    0,
                    0,
                    0,
                )
                .map_err(x11_error)?;
                conn.xtest_fake_input(
                    BUTTON_RELEASE_EVENT,
                    button,
                    x11rb::CURRENT_TIME,
                    self.root,
                    0,
                    0,
                    0,
                )
                .map_err(x11_error)?;
            }
        }

        // KDE hides the container at once, except for XTest on Wayland, where the event is still
        // travelling through XWayland and the compositor.
        let delayed = self.wayland && docked.mode == ClickMode::XTest;
        if !delayed {
            self.hide_container(docked.container)?;
        }
        conn.flush().map_err(x11_error)?;
        Ok(delayed)
    }

    /// Hides a docked client's container again after a click that [`Self::forward_click`] left
    /// open. A window that is no longer docked has nothing to hide.
    pub fn release_click(&self, window: u32) -> FlameResult<()> {
        let Some(docked) = self.docked.get(&window) else {
            return Ok(());
        };
        self.hide_container(docked.container)?;
        self.conn.flush().map_err(x11_error)?;
        Ok(())
    }

    /// Empties a container's input region and sends it below its siblings, as KDE does. It stays
    /// where the click put it: the client opens its menu later, at the position of its icon.
    fn hide_container(&self, container: u32) -> FlameResult<()> {
        let conn = &self.conn;
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            container,
            0,
            0,
            &[],
        )
        .map_err(x11_error)?;
        conn.configure_window(
            container,
            &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
        )
        .map_err(x11_error)?;
        Ok(())
    }

    /// Decodes one raw event (32 bytes, the connection's byte order) and acts on it.
    fn handle(&mut self, raw: &[u8]) -> FlameResult<Option<TrayEvent>> {
        let Some(&first) = raw.first() else {
            return Ok(None);
        };
        // Bit 7 marks an event that arrived through SendEvent. The code is the low seven bits.
        let code = first & 0x7f;
        if code == CLIENT_MESSAGE_EVENT {
            // ClientMessage: window at 4, type at 8, data.l at 12..32.
            if word(raw, 4) != Some(self.owner) || word(raw, 8) != Some(self.opcode) {
                return Ok(None);
            }
            let Some(data) = words::<5>(raw, 12) else {
                return Ok(None);
            };
            let Some(window) = dock_request_window(data) else {
                return Ok(None);
            };
            return self.dock(window);
        }
        if code == SELECTION_CLEAR_EVENT {
            // SelectionClear: selection at 12.
            if word(raw, 12) != Some(self.selection) {
                return Ok(None);
            }
            self.release_all();
            return Ok(Some(TrayEvent::Lost));
        }
        if code == UNMAP_NOTIFY_EVENT || code == DESTROY_NOTIFY_EVENT {
            // Unmap and Destroy notify carry the child window at 8. The container also receives
            // them through SubstructureNotify.
            let Some(window) = word(raw, 8) else {
                return Ok(None);
            };
            if !self.docked.contains_key(&window) {
                return Ok(None);
            }
            let alive = code == UNMAP_NOTIFY_EVENT;
            // Reparenting an icon makes the server unmap and remap it, and that produces an
            // UnmapNotify for a window that is still viewable. Only a window that is no longer
            // viewable has really gone away.
            if alive && self.is_viewable(window)? {
                return Ok(None);
            }
            return Ok(self.undock(window, alive));
        }
        if code == self.damage_event.wrapping_add(damage::NOTIFY_EVENT) {
            // DamageNotify: drawable at 4.
            let Some(window) = word(raw, 4) else {
                return Ok(None);
            };
            return self.on_damage(window);
        }
        Ok(None)
    }

    /// Acknowledges the damage so the next paint raises another notify, then reports the window.
    fn on_damage(&self, window: u32) -> FlameResult<Option<TrayEvent>> {
        let Some(docked) = self.docked.get(&window) else {
            return Ok(None);
        };
        self.conn
            .damage_subtract(docked.damage, x11rb::NONE, x11rb::NONE)
            .map_err(x11_error)?;
        Ok(Some(TrayEvent::Damaged(window)))
    }

    fn is_viewable(&self, window: u32) -> FlameResult<bool> {
        let attributes = self
            .conn
            .get_window_attributes(window)
            .map_err(x11_error)?
            .reply();
        Ok(attributes.is_ok_and(|attributes| attributes.map_state == MapState::VIEWABLE))
    }

    /// Embeds a client that asked to dock. A window that vanished first is not an error.
    fn dock(&mut self, window: u32) -> FlameResult<Option<TrayEvent>> {
        if self.docked.contains_key(&window) {
            return Ok(None);
        }
        let Ok(geometry) = self.conn.get_geometry(window).map_err(x11_error)?.reply() else {
            return Ok(None);
        };
        let width = geometry.width.clamp(1, MAX_ICON_EDGE as u16);
        let height = geometry.height.clamp(1, MAX_ICON_EDGE as u16);
        // Decided before the client is reparented, while its own event masks are still its own.
        let mode = if wants_button_press(&self.conn, window, 0) {
            ClickMode::Direct
        } else {
            ClickMode::XTest
        };

        let container = self.conn.generate_id().map_err(x11_error)?;
        let damage = self.conn.generate_id().map_err(x11_error)?;
        // Override-redirect, so no window manager touches the container. The black background and
        // border pixels are required because the container's depth can differ from its parent's.
        let aux = CreateWindowAux::new()
            .background_pixel(self.black_pixel)
            .border_pixel(self.black_pixel)
            .override_redirect(1u32)
            .colormap(self.visual.colormap)
            .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_NOTIFY);
        self.conn
            .create_window(
                self.visual.depth,
                container,
                self.root,
                HIDDEN_POSITION,
                HIDDEN_POSITION,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual.id,
                &aux,
            )
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;

        let docked = Docked {
            container,
            damage,
            mode,
        };
        if self.embed(window, docked).is_err() {
            // A client that vanished mid-dock is an ordinary race, not a reason to stop the owner.
            // Unwind best-effort; a destroy aimed at a resource the failed step never created yields
            // an async X error, which `handle` ignores.
            self.teardown(window, docked, true);
            return Ok(None);
        }
        self.docked.insert(window, docked);
        Ok(Some(TrayEvent::Docked(window)))
    }

    fn embed(&self, window: u32, docked: Docked) -> FlameResult<()> {
        let conn = &self.conn;
        // No input region until a click opens one, so a hidden container takes no pointer events.
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            docked.container,
            0,
            0,
            &[],
        )
        .map_err(x11_error)?;
        conn.map_window(docked.container).map_err(x11_error)?;
        conn.reparent_window(window, docked.container, 0, 0)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        // Redirect only now: under Wayland the compositor already redirects every child of the root,
        // so redirecting the client before it moves into the container fails with BadAccess.
        conn.composite_redirect_window(window, Redirect::MANUAL)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        conn.damage_create(docked.damage, window, ReportLevel::NON_EMPTY)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        // Save-set: if this connection dies, the server returns the client to the root instead of
        // destroying it along with the container.
        conn.change_save_set(SetMode::INSERT, window)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        let notify = ClientMessageEvent::new(
            32,
            window,
            self.xembed,
            [
                x11rb::CURRENT_TIME,
                XEMBED_EMBEDDED_NOTIFY,
                0,
                docked.container,
                XEMBED_VERSION,
            ],
        );
        conn.send_event(false, window, EventMask::NO_EVENT, notify)
            .map_err(x11_error)?;
        conn.map_window(window)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        conn.flush().map_err(x11_error)?;
        Ok(())
    }

    fn undock(&mut self, window: u32, alive: bool) -> Option<TrayEvent> {
        let docked = self.docked.remove(&window)?;
        self.teardown(window, docked, alive);
        Some(TrayEvent::Undocked(window))
    }

    /// Releases one client's resources. `alive` says whether the client window still exists. When it
    /// does, it goes back to the root before its container is destroyed, because destroying a
    /// container destroys its children.
    fn teardown(&self, window: u32, docked: Docked, alive: bool) {
        let conn = &self.conn;
        if alive {
            let _ = conn.reparent_window(window, self.root, 0, 0);
            let _ = conn.composite_unredirect_window(window, Redirect::MANUAL);
            let _ = conn.change_save_set(SetMode::DELETE, window);
            let _ = conn.damage_destroy(docked.damage);
        }
        let _ = conn.destroy_window(docked.container);
        let _ = conn.flush();
    }

    /// Returns every docked client to the root and forgets them. Used when the selection is lost.
    fn release_all(&mut self) {
        for (window, docked) in std::mem::take(&mut self.docked) {
            self.teardown(window, docked, true);
        }
    }
}

/// KDE's test for whether a client takes button presses itself: its own event mask selects
/// `ButtonPress`, or a descendant's does. A window whose `do_not_propagate` mask blocks `ButtonPress`
/// stops the search there, as KDE does. Any X error counts as "no", which sends the click by `XTest`.
fn wants_button_press(conn: &RustConnection, window: u32, depth: u8) -> bool {
    let press = u32::from(EventMask::BUTTON_PRESS);
    let Ok(cookie) = conn.get_window_attributes(window) else {
        return false;
    };
    let Ok(attributes) = cookie.reply() else {
        return false;
    };
    if u32::from(attributes.all_event_masks) & press != 0 {
        return true;
    }
    if u32::from(attributes.do_not_propagate_mask) & press != 0 || depth >= BUTTON_CHECK_DEPTH {
        return false;
    }
    let Ok(cookie) = conn.query_tree(window) else {
        return false;
    };
    let Ok(tree) = cookie.reply() else {
        return false;
    };
    tree.children
        .into_iter()
        .any(|child| wants_button_press(conn, child, depth + 1))
}

/// The visual the containers use. `argb` is true when it is a 32-bit `TrueColor` visual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisualPick {
    id: u32,
    depth: u8,
    argb: bool,
}

fn pick_visual(screen: &Screen) -> VisualPick {
    screen
        .allowed_depths
        .iter()
        .filter(|depth| depth.depth == 32)
        .flat_map(|depth| {
            depth
                .visuals
                .iter()
                .map(move |visual| (depth.depth, visual))
        })
        .find(|(_, visual)| visual.class == VisualClass::TRUE_COLOR)
        .map_or(
            VisualPick {
                id: screen.root_visual,
                depth: screen.root_depth,
                argb: false,
            },
            |(depth, visual)| VisualPick {
                id: visual.visual_id,
                depth,
                argb: true,
            },
        )
}

/// Reads the 32-bit word at `at` in the connection's byte order. `None` if the event is short.
fn word(raw: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(raw.get(at..at + 4)?.try_into().ok()?))
}

fn words<const N: usize>(raw: &[u8], at: usize) -> Option<[u32; N]> {
    let mut out = [0u32; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = word(raw, at + index * 4)?;
    }
    Some(out)
}

fn x11_error(error: impl std::fmt::Display) -> FlameError {
    FlameError::unavailable(format!("X11 tray request failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_reads_native_order_and_rejects_short_events() {
        let raw = [0u8; 32];
        assert_eq!(word(&raw, 28), Some(0));
        assert_eq!(word(&raw, 29), None);
        let mut event = [0u8; 32];
        event[4..8].copy_from_slice(&0x0040_0007u32.to_ne_bytes());
        assert_eq!(word(&event, 4), Some(0x0040_0007));
        assert_eq!(words::<2>(&event, 4), Some([0x0040_0007, 0]));
        assert_eq!(words::<6>(&event, 28), None);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::TrayClick;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::ChangeWindowAttributesAux;

    /// Needs a private X server: `DISPLAY=:N cargo test -p flamewm-xembed-tray -- --ignored`.
    /// It claims the tray selection, so never point it at a live desktop.
    /// GTK docks at 1x1 and grows afterwards. A right-click must still reach the client, not the
    /// panel under the pointer, which forwards it back here and loops.
    #[test]
    #[ignore = "needs a private Xvfb"]
    fn xtest_click_lands_in_the_docked_client_not_the_panel_under_it() {
        let mut tray = XEmbedTray::claim().expect("claim the tray selection");
        let conn = RustConnection::connect(None).expect("connect").0;
        let root = conn.setup().roots[0].root;
        let window = |x: i16, size: u16, events: EventMask| {
            let id = conn.generate_id().expect("id");
            let aux = CreateWindowAux::new()
                .override_redirect(1u32)
                .event_mask(events);
            conn.create_window(
                0,
                id,
                root,
                x,
                0,
                size,
                size,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &aux,
            )
            .expect("create")
            .check()
            .expect("created");
            id
        };
        let panel = window(100, 16, EventMask::BUTTON_PRESS);
        conn.map_window(panel).expect("map");
        let client = window(0, 1, EventMask::NO_EVENT);
        conn.xtest_fake_input(6, 0, 0, root, 108, 8, 0)
            .expect("move pointer");
        conn.sync().expect("sync");
        tray.dock(client).expect("dock").expect("docked");
        conn.configure_window(client, &ConfigureWindowAux::new().width(16).height(16))
            .expect("grow");
        // Selected after docking, so the click still goes by XTest.
        conn.change_window_attributes(
            client,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::BUTTON_PRESS),
        )
        .expect("select");
        conn.sync().expect("sync");
        tray.forward_click(Click {
            window: client,
            kind: TrayClick::ContextMenu,
            root: (108, 8),
        })
        .expect("forward");
        tray.conn.sync().expect("sync");
        conn.sync().expect("sync");
        let mut pressed = Vec::new();
        while let Some(event) = conn.poll_for_event().expect("poll") {
            if let Event::ButtonPress(press) = event {
                pressed.push(press.event);
            }
        }
        assert_eq!(pressed, [client]);
    }

    #[test]
    #[ignore = "needs a private Xvfb"]
    fn selection_owner_publishes_the_container_visual() {
        let tray = XEmbedTray::claim().expect("claim the tray selection");
        let published = tray
            .conn
            .intern_atom(false, VISUAL_ATOM.as_bytes())
            .expect("intern")
            .reply()
            .expect("atom")
            .atom;
        let value = tray
            .conn
            .get_property(false, tray.owner, published, AtomEnum::VISUALID, 0, 1)
            .expect("get property")
            .reply()
            .expect("property");
        assert_eq!(
            value.value32().and_then(|mut v| v.next()),
            Some(tray.visual.id)
        );
    }
}
