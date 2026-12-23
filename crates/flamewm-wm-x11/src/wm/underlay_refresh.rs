//! Repaint the client regions uncovered by an opt-in transient surface.

use super::*;
use x11rb::protocol::xproto::{EXPOSE_EVENT, ExposeEvent};

/// Bound the work requested by a transient surface's client message.
fn transient_damage(format: u8, data: [u32; 5]) -> Option<Rect> {
    if format != 32 || data[2] == 0 || data[3] == 0 || data[2] > 4096 || data[3] > 4096 {
        return None;
    }
    Some(Rect::new(data[0] as i32, data[1] as i32, data[2], data[3]))
}

/// Intersect root-space damage with a client and return the client-local Expose rectangle.
fn exposed_client_region(client: Rect, damage: Rect) -> Option<(u16, u16, u16, u16)> {
    let left = i64::from(client.x).max(i64::from(damage.x));
    let top = i64::from(client.y).max(i64::from(damage.y));
    let right = (i64::from(client.x) + i64::from(client.width))
        .min(i64::from(damage.x) + i64::from(damage.width));
    let bottom = (i64::from(client.y) + i64::from(client.height))
        .min(i64::from(damage.y) + i64::from(damage.height));
    if right <= left || bottom <= top {
        return None;
    }
    Some((
        u16::try_from(left - i64::from(client.x)).ok()?,
        u16::try_from(top - i64::from(client.y)).ok()?,
        u16::try_from(right - left).ok()?,
        u16::try_from(bottom - top).ok()?,
    ))
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn refresh_transient_underlay(
        &mut self,
        event: ClientMessageEvent,
    ) -> Result<(), ReplyError> {
        let Some(damage) = transient_damage(event.format, event.data.as_data32()) else {
            return Ok(());
        };
        let candidates: Vec<_> = self
            .clients
            .values()
            .filter(|client| client.frame_map.is_mapped())
            .filter(|client| exposed_client_region(client.outer, damage).is_some())
            .map(|client| client.client)
            .collect();
        for client in candidates {
            // The client can disappear after the candidate list is built. A race on
            // one window must not abort the refresh of the remaining windows.
            super::ignore_destroyed_window_race(self.refresh_transient_client(client, damage))?;
        }
        Ok(())
    }

    fn refresh_transient_client(&mut self, client: Window, damage: Rect) -> Result<(), ReplyError> {
        // Use the server's client origin and size so decorations and borders cannot shift
        // the requested rectangle into a different part of the client.
        let geometry = self.conn.get_geometry(client)?.reply()?;
        let origin = self
            .conn
            .translate_coordinates(client, self.screen().root, 0, 0)?
            .reply()?;
        let client_rect = Rect::new(
            i32::from(origin.dst_x),
            i32::from(origin.dst_y),
            u32::from(geometry.width),
            u32::from(geometry.height),
        );
        if let Some((x, y, width, height)) = exposed_client_region(client_rect, damage) {
            // Do not clear the client. A synthetic Expose asks it to redraw the region
            // while preserving its existing pixels until it responds.
            let expose = ExposeEvent {
                response_type: EXPOSE_EVENT,
                sequence: 0,
                window: client,
                x,
                y,
                width,
                height,
                count: 0,
            };
            self.conn
                .send_event(false, client, EventMask::EXPOSURE, expose)?
                .check()?;
        }
        // Candidates intersect the outer frame. Damage may touch only its titlebar
        // or border, so repaint chrome even when it misses the client rectangle.
        self.paint_chrome(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_or_oversized_transient_messages() {
        for (format, width, height) in [
            (8, 1, 1),
            (16, 1, 1),
            (32, 0, 1),
            (32, 1, 0),
            (32, 4097, 1),
            (32, 1, 4097),
            (32, u32::MAX, u32::MAX),
        ] {
            assert_eq!(transient_damage(format, [0, 0, width, height, 0]), None);
        }
        assert_eq!(
            transient_damage(32, [(-10_i32) as u32, 20, 4096, 4096, 0]),
            Some(Rect::new(-10, 20, 4096, 4096)),
        );
    }

    #[test]
    fn clips_root_damage_to_client_coordinates() {
        let client = Rect::new(-100, 40, 300, 200);
        assert_eq!(
            exposed_client_region(client, Rect::new(-120, 50, 50, 20)),
            Some((0, 10, 30, 20))
        );
        assert_eq!(
            exposed_client_region(client, Rect::new(190, 230, 30, 40)),
            Some((290, 190, 10, 10))
        );
    }

    #[test]
    fn ignores_touching_empty_and_unrelated_regions() {
        let client = Rect::new(100, 100, 50, 50);
        for damage in [
            Rect::new(150, 100, 10, 10),
            Rect::new(100, 100, 0, 10),
            Rect::new(-100, -100, 10, 10),
        ] {
            assert_eq!(exposed_client_region(client, damage), None);
        }
    }

    #[test]
    fn titlebar_damage_does_not_send_a_client_expose() {
        let client = Rect::new(100, 130, 300, 200);
        let titlebar = Rect::new(100, 100, 300, 30);
        assert_eq!(exposed_client_region(client, titlebar), None);
    }
}
