//! Present Windows overview (`hotCorner` Overview): the open state, the highlighted window and what
//! a pick does.
//!
//! The grid comes from `flamewm_window_core::overview_layout`, which is pure. This module decides
//! which windows the overview shows (the current desktop, topmost first, the same list the Alt+Tab
//! switcher starts from), the highlight, and the pick. The render path draws it
//! (`render::overview_paint`), the keyboard and pointer paths route to it, and a session lock or an
//! Alt+Tab closes it.

use flamewm_api::{Point, Size};
use flamewm_window_core::keyboard_tile::Direction;
use flamewm_window_core::overview_layout::{grid_layout, neighbor, thumb_at};

use crate::model::WindowId;
use crate::state::State;

/// The keys the overview reads. Keyboard routing maps arrows, Enter and Escape onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewKey {
    Arrow(Direction),
    Confirm,
    Cancel,
}

/// Maps a keysym of a key press to the overview key it means: the arrows, Return or keypad Enter,
/// and Escape. Other keysyms return `None` and reach the normal routing.
pub(crate) const fn overview_key_for_keysym(keysym: u32) -> Option<OverviewKey> {
    // The same keysyms the Alt+F7/F8 grab reads (`keyboard_move_resize::key_for_keysym`).
    Some(match keysym {
        0xff51 => OverviewKey::Arrow(Direction::Left),
        0xff52 => OverviewKey::Arrow(Direction::Up),
        0xff53 => OverviewKey::Arrow(Direction::Right),
        0xff54 => OverviewKey::Arrow(Direction::Down),
        0xff0d | 0xff8d => OverviewKey::Confirm,
        0xff1b => OverviewKey::Cancel,
        _ => return None,
    })
}

/// Whether the overview is on screen: it is open and the session is not locked. A lock hides it
/// at once, and nothing opens it while the lock holds.
pub(crate) const fn overview_shown(open: bool, session_locked: bool) -> bool {
    open && !session_locked
}

/// The open overview: the windows in grid order, their thumbnail rectangles in screen coordinates,
/// and the highlight. `entries[i]` is drawn in `thumbs[i]`, and the two lists have the same length
/// while the overview is open.
#[derive(Debug, Default)]
pub(crate) struct OverviewState {
    open: bool,
    entries: Vec<WindowId>,
    thumbs: Vec<flamewm_api::Rect>,
    selected: usize,
}

impl OverviewState {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Windows in grid order.
    pub(crate) fn entries(&self) -> &[WindowId] {
        &self.entries
    }

    /// The thumbnail rectangle of each entry, in the same order.
    pub(crate) fn thumbs(&self) -> &[flamewm_api::Rect] {
        &self.thumbs
    }

    /// Index of the highlighted entry.
    pub(crate) fn selected(&self) -> usize {
        self.selected
    }
}

impl State {
    /// Whether the overview is on screen. Keyboard, pointer and paint read this, so a locked
    /// session never routes input to it or draws it.
    pub(crate) fn overview_visible(&self) -> bool {
        overview_shown(self.overview.is_open(), self.session_locked)
    }

    /// Whether the overview replaces the windows on `output`: it is shown on the primary output only.
    /// The scene walk (pointer hits, scanout gate) and the render path both ask this.
    pub(crate) fn overview_covers(&self, output: &smithay::output::Output) -> bool {
        self.overview_visible() && output.name() == self.output.name()
    }

    /// Opens the overview, or closes it when it is open. Hot-corner Overview calls this, and so
    /// would the Meta+W binding once it is routed.
    pub(crate) fn overview_toggle(&mut self) {
        if self.overview.open {
            self.overview_close();
        } else {
            self.overview_open();
        }
    }

    /// Opens the overview on the current desktop. With no visible window there is nothing to
    /// present, so it stays closed, and a locked session never opens it.
    pub(crate) fn overview_open(&mut self) {
        if self.overview.open || self.session_locked {
            return;
        }
        let windows: Vec<(WindowId, Size)> = self
            .model
            .visible_top_first_iter()
            .filter_map(|id| {
                let window = self.model.get(id)?;
                Some((id, Size::new(window.rect.w, window.rect.h)))
            })
            .collect();
        if windows.is_empty() {
            return;
        }
        let (entries, sizes): (Vec<WindowId>, Vec<Size>) = windows.into_iter().unzip();
        let screen = self.output_rect();
        let thumbs = grid_layout(
            &sizes,
            flamewm_api::Rect::new(screen.x, screen.y, screen.w, screen.h),
        );
        if thumbs.len() != entries.len() {
            return;
        }
        // The highlight starts on the focused window when the grid shows it, else on the topmost.
        let selected = self
            .focused
            .and_then(|focused| entries.iter().position(|id| *id == focused))
            .unwrap_or(0);
        self.overview = OverviewState {
            open: true,
            entries,
            thumbs,
            selected,
        };
        self.request_redraw();
    }

    /// Closes the overview without picking anything.
    pub(crate) fn overview_close(&mut self) {
        if !self.overview.open {
            return;
        }
        self.overview = OverviewState::default();
        self.request_redraw();
    }

    /// Handles a key press by its keysym. Returns `true` when the overview took it; `false` while
    /// the overview is not shown, or for a keysym it does not read, so the caller routes it as usual.
    pub(crate) fn overview_keysym(&mut self, keysym: u32) -> bool {
        overview_key_for_keysym(keysym).is_some_and(|key| self.overview_key(key))
    }

    /// Handles one key. Returns `false` while the overview is closed, so the caller routes the key
    /// as usual.
    pub(crate) fn overview_key(&mut self, key: OverviewKey) -> bool {
        if !self.overview_visible() {
            return false;
        }
        match key {
            OverviewKey::Arrow(dir) => {
                if let Some(next) = neighbor(&self.overview.thumbs, self.overview.selected, dir) {
                    self.overview.selected = next;
                    self.request_redraw();
                }
            }
            OverviewKey::Confirm => {
                match self.overview.entries.get(self.overview.selected).copied() {
                    Some(id) => self.overview_pick(id),
                    None => self.overview_close(),
                }
            }
            OverviewKey::Cancel => self.overview_close(),
        }
        true
    }

    /// Handles a pointer press at `point`, in screen coordinates, while the overview is open. A
    /// press on a thumbnail picks it; a press anywhere else closes the overview. Returns `false`
    /// while the overview is closed.
    pub(crate) fn overview_click(&mut self, point: Point) -> bool {
        if !self.overview_visible() {
            return false;
        }
        match thumb_at(&self.overview.thumbs, point)
            .and_then(|index| self.overview.entries.get(index).copied())
        {
            Some(id) => self.overview_pick(id),
            None => self.overview_close(),
        }
        true
    }

    /// Closes the overview and focuses `id` as an Alt+Tab pick does: reveal it, then focus it. A
    /// window that closed while the overview was open is skipped, and the overview just closes.
    fn overview_pick(&mut self, id: WindowId) {
        self.overview = OverviewState::default();
        if self.model.get(id).is_some() {
            self.model.reveal(id);
            self.set_focus(Some(id));
        }
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_return_and_escape_map_to_overview_keys() {
        assert_eq!(
            overview_key_for_keysym(0xff51),
            Some(OverviewKey::Arrow(Direction::Left))
        );
        assert_eq!(
            overview_key_for_keysym(0xff52),
            Some(OverviewKey::Arrow(Direction::Up))
        );
        assert_eq!(
            overview_key_for_keysym(0xff53),
            Some(OverviewKey::Arrow(Direction::Right))
        );
        assert_eq!(
            overview_key_for_keysym(0xff54),
            Some(OverviewKey::Arrow(Direction::Down))
        );
        assert_eq!(overview_key_for_keysym(0xff0d), Some(OverviewKey::Confirm));
        assert_eq!(overview_key_for_keysym(0xff8d), Some(OverviewKey::Confirm));
        assert_eq!(overview_key_for_keysym(0xff1b), Some(OverviewKey::Cancel));
    }

    #[test]
    fn other_keysyms_pass_through() {
        assert_eq!(overview_key_for_keysym(u32::from(b'a')), None);
        assert_eq!(
            overview_key_for_keysym(0xff09),
            None,
            "Tab is not an overview key"
        );
    }

    #[test]
    fn a_locked_session_never_shows_the_overview() {
        assert!(overview_shown(true, false));
        assert!(!overview_shown(true, true), "open but locked stays hidden");
        assert!(!overview_shown(false, false));
        assert!(!overview_shown(false, true));
    }
}
