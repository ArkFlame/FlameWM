//! On-screen keyboard: key layout, typing state, hit-testing and the Backspace auto-repeat timer.
//!
//! Pure and presenter-free: no toolkit, no I/O, no text storage. The caller supplies the panel
//! rectangle in whatever coordinate space it draws in (reference-canvas units or output pixels),
//! and every rectangle returned is in that same space.
//!
//! Presenter contract:
//! - Draw: while [`Osk::is_visible`] is true, paint each key from [`Osk::keys`].
//! - Click or touch down at a point: [`Osk::hit`] gives the action under it. Feed it to
//!   [`Osk::press`] and act on the returned [`Effect`]. A typed character goes to the owner's
//!   password path; nothing is stored here.
//! - Auto-repeat: after a press whose action [`Repeat::repeats`] accepts, call [`Repeat::start`].
//!   Call [`Repeat::stop`] on release or when the pointer leaves. On each wake-up, [`Repeat::due`]
//!   returns how many repeats to apply, and the owner sleeps until [`Repeat::next_at`].

use std::iter::once;
use std::time::{Duration, Instant};

/// Gap between keys, as a share of the smaller key dimension.
const GAP_SHARE: f64 = 0.12;
/// Inset of the key grid from the panel edge, as a share of the panel height.
const PAD_SHARE: f64 = 0.04;
/// Key units in every row. Each row's keys fill this many units, from its start.
const COLUMNS: f64 = 10.0;
/// Rows on every page.
const ROWS: f64 = 4.0;
/// Delay between the first Backspace and its first repeat.
pub const REPEAT_DELAY: Duration = Duration::from_millis(500);
/// Interval between repeats once they start: 20 per second.
pub const REPEAT_INTERVAL: Duration = Duration::from_millis(50);
/// Most repeats one [`Repeat::due`] call reports, so a stalled loop does not clear the field at once.
pub const MAX_REPEATS_PER_CALL: u32 = 8;

/// An axis-aligned rectangle in the caller's coordinate space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// Whether `(x, y)` lies inside, with the left and top edges included.
    #[must_use]
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// A key page. Letters is the default; the others are reached from its `?123` key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Letters,
    Symbols,
    MoreSymbols,
}

/// What a key does when pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Types one character, as its face shows it (upper case while Shift is on).
    Char(char),
    /// Shift for the next letter. It turns itself off after one character.
    Shift,
    Backspace,
    Enter,
    /// Shows another key page.
    Page(Page),
    /// Hides the keyboard.
    Hide,
}

/// One drawn key: its action, its rectangle, and the text on its face (empty for a blank key).
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub action: Action,
    pub rect: Rect,
    pub label: String,
}

/// What the owner does after [`Osk::press`]. The keyboard itself changes only its own state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Char(char),
    Backspace,
    Enter,
}

/// Keyboard state: whether it is shown, the page, and the one-shot Shift.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Osk {
    visible: bool,
    page: Page,
    shift: bool,
}

/// One key slot in a row: action, face text, and width in key units.
type Slot = (Action, String, f64);

impl Osk {
    /// A hidden keyboard on the letters page.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Shows the keyboard when hidden, hides it when shown.
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    #[must_use]
    pub fn page(&self) -> Page {
        self.page
    }

    /// Whether Shift is on for the next letter.
    #[must_use]
    pub fn shifted(&self) -> bool {
        self.shift
    }

    /// Applies one key press and says what the owner should do with it.
    #[must_use]
    pub fn press(&mut self, action: Action) -> Effect {
        match action {
            Action::Char(c) => {
                self.shift = false;
                Effect::Char(c)
            }
            Action::Shift => {
                self.shift = !self.shift;
                Effect::None
            }
            Action::Backspace => Effect::Backspace,
            Action::Enter => Effect::Enter,
            Action::Page(page) => {
                self.page = page;
                self.shift = false;
                Effect::None
            }
            Action::Hide => {
                self.visible = false;
                self.shift = false;
                Effect::None
            }
        }
    }

    /// Every key on the current page, laid out inside `panel`. Empty when the keyboard is hidden.
    #[must_use]
    pub fn keys(&self, panel: Rect) -> Vec<Key> {
        if !self.visible {
            return Vec::new();
        }
        let grid = Grid::new(panel);
        let mut keys = Vec::new();
        for (row, (start, slots)) in self.rows().into_iter().enumerate() {
            let mut cursor = start;
            for (action, label, units) in slots {
                keys.push(Key {
                    action,
                    rect: grid.cell(row, cursor, units),
                    label,
                });
                cursor += units;
            }
        }
        keys
    }

    /// The action of the key under `(x, y)` inside `panel`, or `None` when the keyboard is hidden or
    /// the point is in a gap or outside the keys.
    #[must_use]
    pub fn hit(&self, panel: Rect, x: f64, y: f64) -> Option<Action> {
        self.keys(panel)
            .into_iter()
            .find(|key| key.rect.contains(x, y))
            .map(|key| key.action)
    }

    /// The four rows of the current page as `(start in units, slots)`.
    fn rows(self) -> [(f64, Vec<Slot>); 4] {
        let upper = self.shift;
        match self.page {
            Page::Letters => [
                (0.0, chars("qwertyuiop", upper)),
                (0.5, chars("asdfghjkl", upper)),
                (
                    0.0,
                    framed(
                        word(Action::Shift, "Shift", 1.5),
                        chars("zxcvbnm", upper),
                        word(Action::Backspace, "Backspace", 1.5),
                    ),
                ),
                (0.0, bottom_row(Page::Symbols, "?123")),
            ],
            Page::Symbols => [
                (0.0, chars("1234567890", false)),
                (0.0, chars("@#$_&-+()/", false)),
                (
                    0.0,
                    framed(
                        word(Action::Page(Page::MoreSymbols), "#+=", 1.5),
                        chars("*\"':;!?", false),
                        word(Action::Backspace, "Backspace", 1.5),
                    ),
                ),
                (0.0, bottom_row(Page::Letters, "ABC")),
            ],
            Page::MoreSymbols => [
                (0.0, chars("[]{}<>=~^\\", false)),
                (0.0, spread("|%`")),
                (
                    0.0,
                    framed(
                        word(Action::Page(Page::Symbols), "123", 1.5),
                        chars(".,?!'\";", false),
                        word(Action::Backspace, "Backspace", 1.5),
                    ),
                ),
                (0.0, bottom_row(Page::Letters, "ABC")),
            ],
        }
    }
}

/// Keys whose faces are single characters, one unit wide each.
fn chars(text: &str, upper: bool) -> Vec<Slot> {
    text.chars()
        .map(|c| {
            let c = if upper { c.to_ascii_uppercase() } else { c };
            (Action::Char(c), c.to_string(), 1.0)
        })
        .collect()
}

/// Character keys that share the row's full width evenly, for a row with fewer keys than columns.
fn spread(text: &str) -> Vec<Slot> {
    let width = COLUMNS / text.chars().count() as f64;
    text.chars()
        .map(|c| (Action::Char(c), c.to_string(), width))
        .collect()
}

fn word(action: Action, label: &str, units: f64) -> Slot {
    (action, label.to_string(), units)
}

/// A row that starts with `head` and ends with `tail`, with `body` between them.
fn framed(head: Slot, body: Vec<Slot>, tail: Slot) -> Vec<Slot> {
    once(head).chain(body).chain(once(tail)).collect()
}

/// The bottom row, the same on every page but for the page key: page switch, comma, space, full
/// stop, Enter and Hide. It fills ten units.
fn bottom_row(page: Page, page_label: &str) -> Vec<Slot> {
    vec![
        word(Action::Page(page), page_label, 2.0),
        (Action::Char(','), ",".to_string(), 1.0),
        (Action::Char(' '), String::new(), 3.0),
        (Action::Char('.'), ".".to_string(), 1.0),
        word(Action::Enter, "Enter", 2.0),
        word(Action::Hide, "Hide", 1.0),
    ]
}

/// Cell geometry of the key grid inside one panel.
struct Grid {
    x0: f64,
    y0: f64,
    unit: f64,
    row: f64,
    gap: f64,
}

impl Grid {
    fn new(panel: Rect) -> Self {
        let pad = panel.h * PAD_SHARE;
        let unit = (panel.w - 2.0 * pad) / COLUMNS;
        let row = (panel.h - 2.0 * pad) / ROWS;
        Self {
            x0: panel.x + pad,
            y0: panel.y + pad,
            unit,
            row,
            gap: GAP_SHARE * unit.min(row),
        }
    }

    /// The rectangle of a key that starts `start` units into `row` and spans `units`, with the gap
    /// taken off each side so neighbours never touch.
    fn cell(&self, row: usize, start: f64, units: f64) -> Rect {
        Rect {
            x: self.x0 + start * self.unit + self.gap / 2.0,
            y: self.y0 + row as f64 * self.row + self.gap / 2.0,
            w: units * self.unit - self.gap,
            h: self.row - self.gap,
        }
    }
}

/// Backspace auto-repeat. Holds the next repeat time; the presenter drives it from its own loop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Repeat {
    next: Option<Instant>,
}

impl Repeat {
    /// Whether a press of `action` repeats while held. Only Backspace does.
    #[must_use]
    pub fn repeats(action: Action) -> bool {
        matches!(action, Action::Backspace)
    }

    /// Arms the repeat: the first repeat is due [`REPEAT_DELAY`] after `now`. Call it after the
    /// press itself has been applied, so the press counts once.
    pub fn start(&mut self, now: Instant) {
        self.next = Some(now + REPEAT_DELAY);
    }

    /// Disarms the repeat on release.
    pub fn stop(&mut self) {
        self.next = None;
    }

    /// When the presenter must wake to call [`Repeat::due`] again, or `None` when not repeating.
    #[must_use]
    pub fn next_at(&self) -> Option<Instant> {
        self.next
    }

    /// How many repeats are due at `now`, at most [`MAX_REPEATS_PER_CALL`]. Moves the schedule past
    /// `now`, so a late wake-up does not owe the missed repeats later.
    #[must_use]
    pub fn due(&mut self, now: Instant) -> u32 {
        let Some(next) = self.next else {
            return 0;
        };
        if now < next {
            return 0;
        }
        let steps = now.duration_since(next).as_nanos() / REPEAT_INTERVAL.as_nanos() + 1;
        let steps = u32::try_from(steps).unwrap_or(u32::MAX);
        self.next = Some(next + REPEAT_INTERVAL * steps);
        steps.min(MAX_REPEATS_PER_CALL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: Rect = Rect {
        x: 320.0,
        y: 584.0,
        w: 960.0,
        h: 248.0,
    };

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    fn shown() -> Osk {
        let mut osk = Osk::new();
        osk.toggle();
        osk
    }

    #[test]
    fn hidden_keyboard_has_no_keys_and_no_hits() {
        let osk = Osk::new();
        assert!(!osk.is_visible());
        assert_eq!(osk.keys(PANEL).len(), 0);
        let key = shown().keys(PANEL)[0].rect;
        assert_eq!(osk.hit(PANEL, key.x + 1.0, key.y + 1.0), None);
    }

    #[test]
    fn every_page_fits_its_panel_without_overlap() {
        for page in [Page::Letters, Page::Symbols, Page::MoreSymbols] {
            let mut osk = shown();
            // Reach the page through its own key, as a user would.
            let _ = osk.press(Action::Page(page));
            let keys = osk.keys(PANEL);
            // MoreSymbols has 28 keys: its second row holds only the three ASCII faces `|`, `%` and `` ` ``.
            assert!(
                keys.len() >= 26 && keys.len() <= 36,
                "{page:?}: {}",
                keys.len()
            );
            for key in &keys {
                let r = key.rect;
                assert!(
                    r.x >= PANEL.x && r.y >= PANEL.y,
                    "{page:?} key left the panel"
                );
                assert!(
                    r.x + r.w <= PANEL.x + PANEL.w + 1e-9,
                    "{page:?} key past the right edge"
                );
                assert!(
                    r.y + r.h <= PANEL.y + PANEL.h + 1e-9,
                    "{page:?} key below the panel"
                );
            }
            for (i, a) in keys.iter().enumerate() {
                for b in &keys[i + 1..] {
                    assert!(!overlaps(a.rect, b.rect), "{page:?}: keys overlap");
                }
            }
        }
    }

    #[test]
    fn shift_is_one_shot_and_uppercases_the_face() {
        let mut osk = shown();
        assert!(osk.keys(PANEL).iter().any(|k| k.label == "q"));
        assert_eq!(osk.press(Action::Shift), Effect::None);
        assert!(osk.shifted());
        assert!(osk.keys(PANEL).iter().any(|k| k.label == "Q"));
        assert_eq!(osk.press(Action::Char('Q')), Effect::Char('Q'));
        assert!(!osk.shifted(), "Shift turns off after one character");
    }

    #[test]
    fn hit_returns_the_key_under_the_point_and_hide_closes_it() {
        let mut osk = shown();
        let first = osk.keys(PANEL)[0].clone();
        let (cx, cy) = (
            first.rect.x + first.rect.w / 2.0,
            first.rect.y + first.rect.h / 2.0,
        );
        assert_eq!(osk.hit(PANEL, cx, cy), Some(first.action));
        assert_eq!(osk.press(Action::Hide), Effect::None);
        assert!(!osk.is_visible());
        assert_eq!(osk.hit(PANEL, cx, cy), None);
    }

    #[test]
    fn typing_and_enter_map_to_effects() {
        let mut osk = shown();
        assert_eq!(osk.press(Action::Char('a')), Effect::Char('a'));
        assert_eq!(osk.press(Action::Backspace), Effect::Backspace);
        assert_eq!(osk.press(Action::Enter), Effect::Enter);
        assert!(osk.is_visible(), "Enter leaves the keyboard up");
    }

    #[test]
    fn only_backspace_repeats() {
        assert!(Repeat::repeats(Action::Backspace));
        assert!(!Repeat::repeats(Action::Enter));
        assert!(!Repeat::repeats(Action::Char('a')));
    }

    #[test]
    fn repeat_counts_due_repeats_and_moves_the_schedule() {
        let base = Instant::now();
        let mut repeat = Repeat::default();
        repeat.start(base);
        assert_eq!(repeat.next_at(), Some(base + REPEAT_DELAY));
        assert_eq!(
            repeat.due(
                (base + REPEAT_DELAY)
                    .checked_sub(Duration::from_millis(1))
                    .unwrap()
            ),
            0
        );
        assert_eq!(repeat.due(base + REPEAT_DELAY), 1);
        assert_eq!(
            repeat.next_at(),
            Some(base + REPEAT_DELAY + REPEAT_INTERVAL)
        );
        // Three intervals have passed since the last due repeat: three are owed, none later.
        assert_eq!(repeat.due(base + REPEAT_DELAY + REPEAT_INTERVAL * 3), 3);
        assert_eq!(
            repeat.next_at(),
            Some(base + REPEAT_DELAY + REPEAT_INTERVAL * 4)
        );
        repeat.stop();
        assert_eq!(repeat.next_at(), None);
        assert_eq!(repeat.due(base + Duration::from_secs(60)), 0);
    }

    #[test]
    fn a_long_stall_is_capped() {
        let base = Instant::now();
        let mut repeat = Repeat::default();
        repeat.start(base);
        let late = base + REPEAT_DELAY + REPEAT_INTERVAL * 100;
        assert_eq!(repeat.due(late), MAX_REPEATS_PER_CALL);
        assert!(repeat.next_at().is_some_and(|next| next > late));
    }
}
