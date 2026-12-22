//! X11 `ThumbSource`: `GetWindowAttributes` for state, pixels from the client's redirected frame
//! when it has one, otherwise from root-visible readback.
//!
//! Redirected frames (`XCompositeRedirectWindow`, see `manage.rs`) keep their own off-screen
//! contents, so `NameWindowPixmap` + `GetImage` returns what the client drew even when another
//! window covers it. Root readback is the fallback and returns cover pixels for occluded windows.

use std::cell::RefCell;

use x11rb::connection::Connection;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::render::{
    ConnectionExt as _, CreatePictureAux, Fixed, PictOp, PictType, Pictformat, Pictforminfo,
    Transform,
};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, GetImageReply, ImageFormat, MapState,
};

use super::switcher_thumb_provider::{Capture, ThumbSource, WindowState};
use super::switcher_thumbs::thumb_size;

/// Server-side scratch objects of the RENDER path, freed on every exit.
enum Scratch {
    Pixmap(u32),
    Picture(u32),
}

/// Render transform entries `[m11, m13, m22, m23]` (16.16 fixed point, destination to source)
/// that map a `dst_w` x `dst_h` picture onto the `w` x `h` window at `(x, y)` of the frame pixmap.
/// `None` for any zero size or when a scale does not fit a fixed-point entry.
fn scale_matrix(x: i16, y: i16, w: u16, h: u16, dst_w: u16, dst_h: u16) -> Option<[Fixed; 4]> {
    if w == 0 || h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let ratio = |src: u16, dst: u16| -> Option<Fixed> {
        let (src, dst) = (u64::from(src), u64::from(dst));
        Fixed::try_from((src * 65536 + dst / 2) / dst).ok()
    };
    Some([
        ratio(w, dst_w)?,
        i32::from(x) * 65536,
        ratio(h, dst_h)?,
        i32::from(y) * 65536,
    ])
}

/// First direct picture format at `depth`, which matches the frame's pixmap.
fn direct_format(formats: &[Pictforminfo], depth: u8) -> Option<Pictformat> {
    formats
        .iter()
        .find(|f| f.type_ == PictType::DIRECT && f.depth == depth)
        .map(|f| f.id)
}

/// Only an explicit `1` locks; unset, zero or any other value means unlocked.
fn locked_value(value: u32) -> bool {
    value == 1
}

/// RENDER picture formats of one X connection. They do not change while the connection lives,
/// so the owner keeps one `RenderCache` per connection and the query is paid once, not per turn.
/// Only the owner of the connection may share it: a cache must never serve another server.
#[derive(Default)]
pub(crate) struct RenderCache {
    /// `None` until the first successful query (RENDER 0.11 negotiated and formats listed).
    formats: RefCell<Option<Vec<Pictforminfo>>>,
}

pub(crate) struct X11ThumbSource<'a, C: Connection> {
    pub(crate) conn: &'a C,
    /// Per-connection RENDER facts, borrowed from the owner that outlives each capture turn.
    pub(crate) render: &'a RenderCache,
    /// Pre-interned by `Atoms`; no `InternAtom` round trip per lock observation.
    pub(crate) lock_atom: Atom,
    /// DISPLAY-selected screen's root, where the supervisor publishes the lock property.
    pub(crate) root: u32,
    /// WM-owned iconic state, which X does not expose directly.
    pub(crate) iconic: &'a dyn Fn(u32) -> bool,
    /// The redirected frame that contains this client, if the WM redirected it.
    pub(crate) redirected_frame: &'a dyn Fn(u32) -> Option<u32>,
    /// Clears the DAMAGE region of a window's watch (`ThumbSource::arm`). Owned by the WM, which
    /// holds the watch ids; `false` when the window has no watch or the request could not be sent.
    pub(crate) arm_damage: &'a dyn Fn(u32) -> bool,
}

impl<C: Connection> ThumbSource for X11ThumbSource<'_, C> {
    fn arm(&mut self, window: u32) -> bool {
        (self.arm_damage)(window)
    }

    fn state(&mut self, window: u32) -> Option<WindowState> {
        let attrs = self.conn.get_window_attributes(window).ok()?.reply().ok()?;
        Some(WindowState {
            mapped: attrs.map_state != MapState::UNMAPPED,
            viewable: attrs.map_state == MapState::VIEWABLE,
            iconic: (self.iconic)(window),
        })
    }

    fn session_locked(&mut self) -> bool {
        self.conn
            .get_property(false, self.root, self.lock_atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                if reply.type_ != u32::from(AtomEnum::CARDINAL) {
                    return None;
                }
                reply.value32().and_then(|mut values| values.next())
            })
            .is_some_and(locked_value)
    }

    fn capture(&mut self, window: u32) -> Option<Capture> {
        let frame = (self.redirected_frame)(window);
        // Both geometry requests leave before either reply is read. The frame's depth is what the
        // RENDER path needs, so it costs no extra round trip.
        let geom_cookie = self.conn.get_geometry(window).ok()?;
        let frame_cookie = frame.and_then(|frame| self.conn.get_geometry(frame).ok());
        let geom = geom_cookie.reply().ok()?;
        if geom.width == 0 || geom.height == 0 {
            return None;
        }
        match frame {
            // The client's geometry is relative to its frame, so the frame's pixmap is cropped to it.
            Some(frame) => {
                let depth = frame_cookie
                    .and_then(|cookie| cookie.reply().ok())
                    .map(|frame_geom| frame_geom.depth);
                depth
                    .and_then(|depth| {
                        self.capture_redirected_scaled(
                            frame,
                            depth,
                            geom.x,
                            geom.y,
                            geom.width,
                            geom.height,
                        )
                    })
                    .or_else(|| {
                        self.capture_redirected(frame, geom.x, geom.y, geom.width, geom.height)
                    })
            }
            None => self.capture_drawable(window, 0, 0, geom.width, geom.height),
        }
    }
}

impl<C: Connection> X11ThumbSource<'_, C> {
    /// RENDER path: the server scales the frame's composite pixmap into a thumbnail-sized pixmap,
    /// so only the thumbnail crosses the wire. Returns the thumbnail-sized capture, which
    /// `capture_to_thumb` keeps as is. `None` on any failure, and the caller falls back to
    /// `capture_redirected`. Every scratch object is freed on every exit.
    fn capture_redirected_scaled(
        &self,
        frame: u32,
        depth: u8,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
    ) -> Option<Capture> {
        let (dw, dh) = thumb_size(u32::from(w), u32::from(h))?;
        let (dw, dh) = (u16::try_from(dw).ok()?, u16::try_from(dh).ok()?);
        let matrix = scale_matrix(x, y, w, h, dw, dh)?;
        let format = self.render_format(depth)?;
        let conn = self.conn;
        let mut scratch = Vec::with_capacity(4);
        let capture = self.scaled_into(frame, format, depth, matrix, (dw, dh), &mut scratch);
        for object in scratch.into_iter().rev() {
            // Unchecked: a failed free only leaves an error event that x11rb discards.
            match object {
                Scratch::Picture(id) => drop(conn.render_free_picture(id)),
                Scratch::Pixmap(id) => drop(conn.free_pixmap(id)),
            }
        }
        capture
    }

    /// Direct picture format for `depth`. The first call on a connection sends the RENDER version
    /// query and the format list together and reads both replies; later calls read the cache and
    /// send nothing.
    fn render_format(&self, depth: u8) -> Option<Pictformat> {
        if self.render.formats.borrow().is_none() {
            let version = self.conn.render_query_version(0, 11).ok()?;
            let formats = self.conn.render_query_pict_formats().ok()?;
            version.reply().ok()?;
            let formats = formats.reply().ok()?;
            *self.render.formats.borrow_mut() = Some(formats.formats);
        }
        let cache = self.render.formats.borrow();
        direct_format(cache.as_ref()?, depth)
    }

    /// Body of `capture_redirected_scaled`: every object it creates is recorded in `scratch`
    /// before its request goes out, so the caller can free it whatever happens here.
    ///
    /// Every request is sent before the first reply is read, and the only blocking wait is the
    /// `GetImage` reply. X executes requests in order, so that reply proves the earlier requests
    /// ran. Their errors are then read from the stream that reply completed, so each `check` is
    /// local. A failure anywhere (for example a window unmapped between the geometry read and this
    /// batch) fails the capture and the caller falls back to `capture_redirected`.
    fn scaled_into(
        &self,
        frame: u32,
        format: Pictformat,
        depth: u8,
        matrix: [Fixed; 4],
        (dw, dh): (u16, u16),
        scratch: &mut Vec<Scratch>,
    ) -> Option<Capture> {
        let conn = self.conn;
        let named = conn.generate_id().ok()?;
        scratch.push(Scratch::Pixmap(named));
        let name = conn.composite_name_window_pixmap(frame, named).ok()?;
        let src = conn.generate_id().ok()?;
        scratch.push(Scratch::Picture(src));
        let create_src = conn
            .render_create_picture(src, named, format, &CreatePictureAux::new())
            .ok()?;
        let dst_pixmap = conn.generate_id().ok()?;
        scratch.push(Scratch::Pixmap(dst_pixmap));
        let create_dst_pixmap = conn
            .create_pixmap(depth, dst_pixmap, self.root, dw, dh)
            .ok()?;
        let dst = conn.generate_id().ok()?;
        scratch.push(Scratch::Picture(dst));
        let create_dst = conn
            .render_create_picture(dst, dst_pixmap, format, &CreatePictureAux::new())
            .ok()?;
        // Destination pixel (dx, dy) samples the source at matrix * (dx, dy, 1); the source
        // offset is folded into the transform, so the composite starts at zero.
        let transform = Transform {
            matrix11: matrix[0],
            matrix12: 0,
            matrix13: matrix[1],
            matrix21: 0,
            matrix22: matrix[2],
            matrix23: matrix[3],
            matrix31: 0,
            matrix32: 0,
            matrix33: 1 << 16,
        };
        let set_transform = conn.render_set_picture_transform(src, transform).ok()?;
        let set_filter = conn.render_set_picture_filter(src, b"good", &[]).ok()?;
        let composite = conn
            .render_composite(PictOp::SRC, src, x11rb::NONE, dst, 0, 0, 0, 0, 0, 0, dw, dh)
            .ok()?;
        let get = conn
            .get_image(ImageFormat::Z_PIXMAP, dst_pixmap, 0, 0, dw, dh, !0)
            .ok()?;
        let image = get.reply().ok()?;
        // Attribution: each request's error is read back now, after the reply. A failed name or
        // picture makes the composite fail, and the `GetImage` of a never-drawn destination must not
        // be returned as a thumbnail.
        for request in [
            name,
            create_src,
            create_dst_pixmap,
            create_dst,
            set_transform,
            set_filter,
            composite,
        ] {
            request.check().ok()?;
        }
        capture_from_image(image, dw, dh)
    }

    /// Reads the frame's composite pixmap. `None` while the frame is unmapped (no pixmap exists).
    fn capture_redirected(&self, frame: u32, x: i16, y: i16, w: u16, h: u16) -> Option<Capture> {
        let pixmap = self.conn.generate_id().ok()?;
        // X executes requests in order, so name, read and free go out back to back and the
        // pixmap is freed after the read. One round trip instead of three.
        let name = self.conn.composite_name_window_pixmap(frame, pixmap).ok();
        let image = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, pixmap, x, y, w, h, !0)
            .ok();
        let free = self.conn.free_pixmap(pixmap).ok();
        let image = image.and_then(|cookie| cookie.reply().ok());
        let named = name.and_then(|cookie| cookie.check().ok()).is_some();
        free.and_then(|cookie| cookie.check().ok());
        if !named {
            return None;
        }
        capture_from_image(image?, w, h)
    }

    fn capture_drawable(&self, drawable: u32, x: i16, y: i16, w: u16, h: u16) -> Option<Capture> {
        let image = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, w, h, !0)
            .ok()?
            .reply()
            .ok()?;
        capture_from_image(image, w, h)
    }
}

/// Wraps a `GetImage` reply as a capture of `w` x `h`. `None` when the pixel buffer is empty or
/// does not divide into rows.
fn capture_from_image(image: GetImageReply, w: u16, h: u16) -> Option<Capture> {
    let stride = image.data.len().checked_div(usize::from(h))?;
    Some(Capture {
        width: u32::from(w),
        height: u32::from(h),
        stride,
        data: image.data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atoms::SESSION_LOCKED_PROPERTY;
    use x11rb::COPY_FROM_PARENT;

    fn lock_atom<C: Connection>(conn: &C) -> Atom {
        conn.intern_atom(false, SESSION_LOCKED_PROPERTY.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    #[test]
    fn only_explicit_one_locks() {
        assert!(!locked_value(0));
        assert!(locked_value(1));
        assert!(!locked_value(2));
    }

    #[test]
    fn scale_matrix_maps_destination_to_source_window() {
        // 200x120 window at (40, 30) fitted into 160x96: scale 1.25, offset in 16.16 fixed point.
        assert_eq!(
            scale_matrix(40, 30, 200, 120, 160, 96),
            Some([81920, 40 * 65536, 81920, 30 * 65536])
        );
        // Same size: identity scale, no offset.
        assert_eq!(
            scale_matrix(0, 0, 80, 60, 80, 60),
            Some([65536, 0, 65536, 0])
        );
        assert_eq!(scale_matrix(0, 0, 0, 60, 80, 60), None);
        assert_eq!(scale_matrix(0, 0, 80, 60, 0, 60), None);
    }

    use x11rb::protocol::composite::Redirect;
    use x11rb::protocol::xproto::{CreateWindowAux, EventMask, WindowClass};

    /// Occluded-window proof on a private Xvfb with the Composite extension:
    /// `DISPLAY=:N cargo test -p flamewm-wm-x11 occluded_window -- --ignored --nocapture`.
    /// A green client inside a redirected frame is fully covered by a blue override-redirect
    /// window. The capture must be green (the drawn colour), not blue (what is on screen).
    #[test]
    #[ignore = "needs DISPLAY with the Composite extension (Xvfb +extension Composite)"]
    fn occluded_window_captures_its_drawn_colour() {
        let (conn, screen_num) = x11rb::connect(None).expect("DISPLAY");
        let screen = conn.setup().roots[screen_num].clone();
        let create = |parent, x, y, w, h, bg: u32, aux: CreateWindowAux| {
            let id = conn.generate_id().unwrap();
            conn.create_window(
                screen.root_depth,
                id,
                parent,
                x,
                y,
                w,
                h,
                0,
                WindowClass::INPUT_OUTPUT,
                COPY_FROM_PARENT,
                &aux.background_pixel(bg),
            )
            .unwrap();
            id
        };
        let frame = create(
            screen.root,
            100,
            100,
            300,
            200,
            0x0000_0000,
            CreateWindowAux::new(),
        );
        let client = create(frame, 40, 30, 200, 120, 0x0000_ff00, CreateWindowAux::new());
        conn.composite_redirect_window(frame, Redirect::AUTOMATIC)
            .unwrap();
        conn.map_window(client).unwrap();
        conn.map_window(frame).unwrap();
        let cover = create(
            screen.root,
            0,
            0,
            600,
            400,
            0x0000_00ff,
            CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(EventMask::EXPOSURE),
        );
        conn.map_window(cover).unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();

        let iconic = |_: u32| false;
        let redirected = |w: u32| (w == client).then_some(frame);
        let arm_damage = |_: u32| false;
        let render = RenderCache::default();
        let mut source = X11ThumbSource {
            conn: &conn,
            render: &render,
            lock_atom: lock_atom(&conn),
            root: screen.root,
            iconic: &iconic,
            redirected_frame: &redirected,
            arm_damage: &arm_damage,
        };
        let cap = source.capture(client).expect("composite capture");
        assert_eq!((cap.width, cap.height), (200, 120));
        // 32-bit ZPixmap, little-endian BGRX: green is [B=0, G=255, R=0].
        for row in cap.data.chunks_exact(cap.stride).take(cap.height as usize) {
            for px in row[..cap.width as usize * 4].as_chunks::<4>().0 {
                assert_eq!(
                    &px[..3],
                    &[0x00, 0xff, 0x00],
                    "covered pixel must be the drawn colour"
                );
            }
        }
        let thumb = crate::wm::switcher_thumbs::capture_to_thumb(
            &cap.data, cap.width, cap.height, cap.stride,
        );
        assert!(thumb.is_some_and(|(_, _, px)| px.iter().any(|&b| b != 0)));
    }

    /// Scaled RENDER capture on a private Xvfb with Composite and RENDER:
    /// `DISPLAY=:N cargo test -p flamewm-wm-x11 occluded_window_scaled -- --ignored --nocapture`.
    /// Same scene as `occluded_window_captures_its_drawn_colour`, but the thumbnail comes from the
    /// server-side scale. It must be the `thumb_size` box, and its interior must be the drawn green.
    #[test]
    #[ignore = "needs DISPLAY with Composite and RENDER (Xvfb +extension Composite)"]
    fn occluded_window_scaled_captures_its_drawn_colour() {
        let (conn, screen_num) = x11rb::connect(None).expect("DISPLAY");
        let screen = conn.setup().roots[screen_num].clone();
        let frame = conn.generate_id().unwrap();
        conn.create_window(
            screen.root_depth,
            frame,
            screen.root,
            100,
            100,
            300,
            200,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().background_pixel(0),
        )
        .unwrap();
        let client = conn.generate_id().unwrap();
        conn.create_window(
            screen.root_depth,
            client,
            frame,
            40,
            30,
            200,
            120,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().background_pixel(0x0000_ff00),
        )
        .unwrap();
        conn.composite_redirect_window(frame, Redirect::AUTOMATIC)
            .unwrap();
        conn.map_window(client).unwrap();
        conn.map_window(frame).unwrap();
        let cover = conn.generate_id().unwrap();
        conn.create_window(
            screen.root_depth,
            cover,
            screen.root,
            0,
            0,
            600,
            400,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(0x0000_00ff),
        )
        .unwrap();
        conn.map_window(cover).unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();

        let iconic = |_: u32| false;
        let redirected = |w: u32| (w == client).then_some(frame);
        let arm_damage = |_: u32| false;
        let render = RenderCache::default();
        let source = X11ThumbSource {
            conn: &conn,
            render: &render,
            lock_atom: lock_atom(&conn),
            root: screen.root,
            iconic: &iconic,
            redirected_frame: &redirected,
            arm_damage: &arm_damage,
        };
        let cap = source
            .capture_redirected_scaled(frame, screen.root_depth, 40, 30, 200, 120)
            .expect("RENDER scaled capture");
        assert_eq!((cap.width, cap.height), (160, 96));
        // Inner pixels, away from the one-pixel filter fringe at the client edge.
        for row in cap
            .data
            .chunks_exact(cap.stride)
            .take(cap.height as usize)
            .skip(2)
            .take(92)
        {
            for px in row[8..(cap.width as usize - 2) * 4].as_chunks::<4>().0 {
                assert_eq!(
                    &px[..3],
                    &[0x00, 0xff, 0x00],
                    "scaled pixel must be the drawn colour"
                );
            }
        }
        let thumb = crate::wm::switcher_thumbs::capture_to_thumb(
            &cap.data, cap.width, cap.height, cap.stride,
        );
        assert!(thumb.is_some_and(|(w, h, _)| (w, h) == (160, 96)));
    }

    /// Live refresh and last-frame proof on a private Xvfb with Composite and DAMAGE:
    /// `DISPLAY=:N cargo test -p flamewm-wm-x11 damaged_window -- --ignored --nocapture`.
    /// Production `ThumbProvider` over `X11ThumbSource`, with a real DAMAGE object on the client.
    /// The client repaints green to red; its `DamageNotify` drives `provider.damage` (the
    /// `switcher_damaged` path) and the next pump captures red. Once minimised, the client is
    /// never read again and its request serves the last red frame.
    #[test]
    #[ignore = "needs DISPLAY with Composite (Xvfb +extension Composite)"]
    fn damaged_window_recaptures_and_minimised_window_keeps_last_frame() {
        use crate::wm::switcher_thumb_provider::{CaptureBudget, ThumbProvider, monotonic_ms};
        use crate::wm::switcher_thumbs::ThumbKey;
        use std::cell::Cell;
        use std::time::Duration;
        use x11rb::protocol::Event;
        use x11rb::protocol::damage::{self, ReportLevel};
        use x11rb::protocol::xproto::{CreateGCAux, Rectangle};

        const GREEN: [u8; 3] = [0x00, 0xff, 0x00];
        const RED: [u8; 3] = [0x00, 0x00, 0xff];
        let (conn, screen_num) = x11rb::connect(None).expect("DISPLAY");
        let screen = conn.setup().roots[screen_num].clone();
        let frame = conn.generate_id().unwrap();
        conn.create_window(
            screen.root_depth,
            frame,
            screen.root,
            100,
            100,
            300,
            200,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().background_pixel(0),
        )
        .unwrap();
        let client = conn.generate_id().unwrap();
        conn.create_window(
            screen.root_depth,
            client,
            frame,
            40,
            30,
            200,
            120,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().background_pixel(0x0000_ff00),
        )
        .unwrap();
        conn.composite_redirect_window(frame, Redirect::AUTOMATIC)
            .unwrap();
        conn.map_window(client).unwrap();
        conn.map_window(frame).unwrap();
        damage::query_version(&conn, 1, 1)
            .unwrap()
            .reply()
            .expect("DAMAGE extension");
        let damage_id = conn.generate_id().unwrap();
        damage::create(&conn, damage_id, client, ReportLevel::NON_EMPTY)
            .unwrap()
            .check()
            .unwrap();
        // Same reset as `watch_switcher_damage`: clear the paints from the map before watching.
        damage::subtract(&conn, damage_id, 0u32, 0u32)
            .unwrap()
            .check()
            .unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();
        while conn.poll_for_event().unwrap().is_some() {}

        let minimised = Cell::new(false);
        let iconic = |_: u32| minimised.get();
        let redirected = |window: u32| (window == client).then_some(frame);
        // Production arm: clear the client's DAMAGE region right before its capture.
        let arm_damage = |window: u32| {
            window == client && damage::subtract(&conn, damage_id, 0u32, 0u32).is_ok()
        };
        let key = ThumbKey {
            window: client,
            src_w: 200,
            src_h: 120,
        };
        let mut provider = ThumbProvider::default();
        let mut budget = CaptureBudget::new(4);
        let render = RenderCache::default();
        let pump = |provider: &mut ThumbProvider, budget: &mut CaptureBudget| {
            budget.begin_turn();
            let mut source = X11ThumbSource {
                conn: &conn,
                render: &render,
                lock_atom: lock_atom(&conn),
                root: screen.root,
                iconic: &iconic,
                redirected_frame: &redirected,
                arm_damage: &arm_damage,
            };
            provider.pump(&mut source, budget)
        };
        let solid = |px: &[u8]| -> Option<[u8; 3]> {
            let first = [px[0], px[1], px[2]];
            px.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == first)
                .then_some(first)
        };

        provider.request(key, monotonic_ms());
        assert_eq!(pump(&mut provider, &mut budget), 1, "first capture");
        let first = provider
            .request(key, monotonic_ms())
            .expect("cached")
            .pixels
            .clone();
        assert_eq!(
            solid(&first),
            Some(GREEN),
            "first capture shows the drawn colour"
        );

        // The client repaints by drawing into itself, which is what reports DAMAGE.
        let gc = conn.generate_id().unwrap();
        conn.create_gc(gc, client, &CreateGCAux::new().foreground(0x00ff_0000))
            .unwrap()
            .check()
            .unwrap();
        conn.poly_fill_rectangle(
            client,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: 200,
                height: 120,
            }],
        )
        .unwrap()
        .check()
        .unwrap();
        let mut damaged = false;
        for _ in 0..300 {
            while let Some(event) = conn.poll_for_event().unwrap() {
                damaged |= matches!(event, Event::DamageNotify(e) if e.damage == damage_id);
            }
            if damaged {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(damaged, "DamageNotify after the client repainted");
        // Production path: handle_damage_notify -> switcher_damaged -> provider.damage.
        provider.damage(client);
        assert!(
            provider.request(key, monotonic_ms()).is_some(),
            "a damaged preview keeps its last frame on screen"
        );
        assert_eq!(
            pump(&mut provider, &mut budget),
            1,
            "recapture after damage"
        );
        let repainted = provider
            .request(key, monotonic_ms())
            .expect("recaptured")
            .pixels
            .clone();
        assert_eq!(
            solid(&repainted),
            Some(RED),
            "thumbnail follows the repaint"
        );

        minimised.set(true);
        provider.end_session();
        provider.begin_session(|window| window == client);
        let kept = provider
            .request(key, monotonic_ms())
            .expect("minimised window keeps its last frame")
            .pixels
            .clone();
        assert_eq!(solid(&kept), Some(RED), "last frame is the red repaint");
        assert_eq!(
            pump(&mut provider, &mut budget),
            0,
            "minimised window is never read"
        );
    }
}
