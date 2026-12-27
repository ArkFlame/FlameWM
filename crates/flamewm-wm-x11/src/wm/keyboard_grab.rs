//! Keyboard move (`Alt+F7`) and resize (`Alt+F8`) for the X11 WM. The geometry is the pure
//! `flamewm_window_core::keyboard_move_resize` grab; this owns the keyboard grab, the pointer warp
//! and applying each step to the floating client.

use flamewm_window_core::keyboard_move_resize::{KeyboardGrab, Mode, Step, key_for_keysym};

use super::*;

/// Smallest size a keyboard resize reaches, matching the `Super+Alt`/resize-shortcut floor.
const MIN_SIZE: flamewm_api::Size = flamewm_api::Size::new(160, 96);

pub(super) struct ActiveKeyboardGrab {
    client: Window,
    grab: KeyboardGrab,
}

/// The server's keysym table, fetched once for the whole keycode range.
#[derive(Default)]
pub(super) struct KeymapCache {
    table: Option<KeysymTable>,
}

struct KeysymTable {
    min_keycode: u8,
    keysyms_per_keycode: u8,
    keysyms: Vec<u32>,
}

/// First keysym of `keycode`'s row in a table starting at `min_keycode`; `None` when the row
/// lies outside the table or the table holds no entry for it.
fn table_first_keysym(
    min_keycode: u8,
    per_keycode: u8,
    keysyms: &[u32],
    keycode: u8,
) -> Option<u32> {
    let row = usize::from(keycode.checked_sub(min_keycode)?);
    keysyms
        .get(row.checked_mul(usize::from(per_keycode))?)
        .copied()
}

impl KeymapCache {
    /// Drops the table; the next key press refetches it. Called on every `MappingNotify`.
    pub(super) fn invalidate(&mut self) {
        self.table = None;
    }

    /// Returns the first keysym of `keycode`, as `get_keyboard_mapping(keycode, 1)` did. The
    /// whole range is fetched with one request on first use.
    pub(super) fn first_keysym<C: Connection>(
        &mut self,
        conn: &C,
        keycode: u8,
    ) -> Result<u32, ReplyError> {
        if self.table.is_none() {
            let setup = conn.setup();
            let (min, max) = (setup.min_keycode, setup.max_keycode);
            let count = max.saturating_sub(min).saturating_add(1);
            let reply = conn.get_keyboard_mapping(min, count)?.reply()?;
            self.table = Some(KeysymTable {
                min_keycode: min,
                keysyms_per_keycode: reply.keysyms_per_keycode,
                keysyms: reply.keysyms,
            });
        }
        let cached = self.table.as_ref().and_then(|table| {
            table_first_keysym(
                table.min_keycode,
                table.keysyms_per_keycode,
                &table.keysyms,
                keycode,
            )
        });
        if let Some(keysym) = cached {
            return Ok(keysym);
        }
        // Outside the fetched range: ask the server for this single keycode, as before.
        let reply = conn.get_keyboard_mapping(keycode, 1)?.reply()?;
        Ok(reply.keysyms.first().copied().unwrap_or(0))
    }
}

fn core_rect(rect: Rect) -> flamewm_api::Rect {
    flamewm_api::Rect::new(rect.x, rect.y, rect.width as i32, rect.height as i32)
}

fn legacy_rect(rect: flamewm_api::Rect) -> Rect {
    Rect::new(
        rect.x,
        rect.y,
        rect.width.max(1) as u32,
        rect.height.max(1) as u32,
    )
}

impl<C: Connection> Wm<'_, C> {
    /// The server's keyboard mapping changed (`setxkbmap`, `xmodmap`, a layout switch). Drops the
    /// keysym table, rebuilds the raw modifier map, and moves the passive hotkey grabs to the keycodes
    /// that now carry their keysyms.
    pub(super) fn keyboard_mapping_changed(&mut self) -> Result<(), ReplyError> {
        self.keymap.invalidate();
        self.reload_raw_modifiers()?;
        crate::ports::refresh_shortcut_keycodes(self.conn, self.screen().root);
        Ok(())
    }

    pub(super) fn begin_keyboard_move(&mut self, keycode: u8) -> Result<(), ReplyError> {
        self.begin_keyboard_grab(Mode::Move, keycode)
    }

    pub(super) fn begin_keyboard_resize(&mut self, keycode: u8) -> Result<(), ReplyError> {
        self.begin_keyboard_grab(Mode::Resize, keycode)
    }

    /// Grabs the keyboard for the active floating window; a refused grab leaves the window alone.
    fn begin_keyboard_grab(&mut self, mode: Mode, keycode: u8) -> Result<(), ReplyError> {
        self.kbd_pending = None;
        let Some(client) = self.active else {
            return Ok(());
        };
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if self.kbd_grab.is_some() || !state.is_floating() {
            return Ok(());
        }
        let outer = core_rect(state.outer);
        let work = core_rect(self.work_area_for_rect(state.outer));
        let root = self.screen().root;
        let reply = self
            .conn
            .grab_keyboard(false, root, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?
            .reply()?;
        if u8::from(reply.status) != u8::from(GrabStatus::SUCCESS) {
            // The Alt+F7/F8 passive grab still holds the keyboard until its key is released.
            self.kbd_pending = Some((mode, keycode));
            return Ok(());
        }
        let grab = KeyboardGrab::begin(mode, outer, work, MIN_SIZE);
        let centre = grab.pointer();
        // Record the grab before the warp so the error path below knows what to release;
        // a failed warp ungrabs instead of leaking the keyboard until WM exit.
        self.kbd_grab = Some(ActiveKeyboardGrab { client, grab });
        let warp = self
            .conn
            .warp_pointer(
                x11rb::NONE,
                root,
                0,
                0,
                0,
                0,
                clamp_i16(centre.x),
                clamp_i16(centre.y),
            )
            .map(|_| ());
        if let Err(error) = warp {
            // The warp failed after the grab was recorded: release it through the normal end
            // path so the keyboard cannot stay grabbed, keeping the original error even if the
            // ungrab also fails.
            let _ = self.end_keyboard_grab(Some(client));
            return Err(error.into());
        }
        Ok(())
    }

    /// Retries a grab refused on press, only when its activating key is released. The retry is
    /// final: a second refusal drops it, so a stale grab cannot start on a later, unrelated release.
    pub(super) fn retry_pending_keyboard_grab(&mut self, released: u8) -> Result<(), ReplyError> {
        let Some((mode, keycode)) = self.kbd_pending.filter(|&(_, key)| key == released) else {
            return Ok(());
        };
        let result = self.begin_keyboard_grab(mode, keycode);
        self.kbd_pending = None;
        result
    }

    /// Routes a `KeyPress` while the grab is open. Arrows step, Return commits, Escape cancels.
    pub(super) fn keyboard_grab_key(&mut self, keycode: u8) -> Result<(), ReplyError> {
        let keysym = self.keymap.first_keysym(self.conn, keycode)?;
        let Some(key) = key_for_keysym(keysym) else {
            return Ok(());
        };
        let Some(active) = self.kbd_grab.as_mut() else {
            return Ok(());
        };
        let client = active.client;
        let (rect, done) = match active.grab.step(key) {
            Step::Continue(rect) => (rect, false),
            Step::Commit(rect) | Step::Cancel(rect) => (rect, true),
        };
        if done {
            self.end_keyboard_grab(None)?;
        }
        self.apply_floating_rect(client, legacy_rect(rect))
    }

    /// Ends the grab and releases the keyboard. `window` limits it to that client; `None` ends any.
    /// Escape, Return, a pointer button, or the target being unmanaged all end it. The server also
    /// drops the grab when the WM connection closes, so no grab outlives the WM.
    pub(super) fn end_keyboard_grab(&mut self, window: Option<Window>) -> Result<(), ReplyError> {
        self.kbd_pending = None;
        let matches = self
            .kbd_grab
            .as_ref()
            .is_some_and(|active| window.is_none_or(|w| active.client == w));
        if matches {
            self.kbd_grab = None;
            self.conn.ungrab_keyboard(CURRENT_TIME)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::table_first_keysym;

    #[test]
    fn first_keysym_reads_each_row_start() {
        // Rows 8 and 9 hold two keysyms each; the first of each row is the answer.
        let keysyms = [0x61, 0x41, 0x62, 0x42];
        assert_eq!(table_first_keysym(8, 2, &keysyms, 8), Some(0x61));
        assert_eq!(table_first_keysym(8, 2, &keysyms, 9), Some(0x62));
    }

    #[test]
    fn first_keysym_is_none_outside_the_table() {
        let keysyms = [0x61, 0x41, 0x62, 0x42];
        assert_eq!(table_first_keysym(8, 2, &keysyms, 7), None);
        assert_eq!(table_first_keysym(8, 2, &keysyms, 10), None);
        assert_eq!(table_first_keysym(8, 2, &[], 8), None);
    }
}
