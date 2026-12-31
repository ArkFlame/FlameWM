//! Hover tooltips for task buttons: the show delay, the hide linger and the card placement.
//! Pure timing and geometry. The shell owns the surface; nothing here touches a compositor.

use std::time::{Duration, Instant};

use flamewm_api::{PanelEdge, Rect};

/// Pointer rest on a task button before its tooltip appears.
pub const SHOW_DELAY: Duration = Duration::from_millis(500);
/// How long a shown card survives after the pointer leaves its button. A move onto a neighbour
/// reports leave, then enter; the linger keeps that one continuous hover.
pub const HIDE_LINGER: Duration = Duration::from_millis(150);
/// Gap between the card and the panel strip, in CSS px (scaled by the output's UI scale).
pub const CARD_GAP: i32 = 8;
/// Card width in CSS px (scaled by the output's UI scale).
pub const CARD_WIDTH: i32 = 300;
/// Title-only card height in CSS px (scaled by the output's UI scale).
pub const CARD_HEIGHT: i32 = 32;
/// What the card adds around the window picture: title row, gap, bottom inset and rims.
pub const CARD_PREVIEW_CHROME: i32 = 43;

/// What the shell must do on this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipStep {
    Idle,
    /// Show the card for this 0-based task slot.
    Show(usize),
    /// The linger ran out: hide the card.
    Hide,
}

/// Which task button the pointer rests on, and what the card shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TipHover {
    slot: Option<usize>,
    deadline: Option<Instant>,
    shown: Option<usize>,
    linger: Option<Instant>,
}

impl TipHover {
    /// The button under the pointer, if any.
    #[must_use]
    pub fn hovered(&self) -> Option<usize> {
        self.slot
    }

    /// The button whose card is up, if any.
    #[must_use]
    pub fn shown(&self) -> Option<usize> {
        self.shown
    }

    /// Pointer entered `slot`. A card already up moves to the new button at once; otherwise the
    /// show delay starts. Entering the button already hovered changes nothing.
    pub fn enter(&mut self, slot: usize, now: Instant) {
        if self.slot == Some(slot) {
            return;
        }
        self.slot = Some(slot);
        self.linger = None;
        self.deadline = Some(if self.shown.is_some() {
            now
        } else {
            now + SHOW_DELAY
        });
    }

    /// Pointer left `slot`. A pending show is dropped; a shown card lingers briefly. A leave for a
    /// button that is not the hovered one is stale and changes nothing.
    pub fn leave(&mut self, slot: usize, now: Instant) {
        if self.slot != Some(slot) {
            return;
        }
        self.slot = None;
        self.deadline = None;
        if self.shown.is_some() {
            self.linger = Some(now + HIDE_LINGER);
        }
    }

    /// Cancels any pending show and forgets the shown card at once. The pointer may still rest on
    /// its button, so no show follows until it re-enters. Returns true when a card was up.
    pub fn dismiss(&mut self) -> bool {
        self.deadline = None;
        self.linger = None;
        self.shown.take().is_some()
    }

    /// Advances the timers. Call on every shell tick; a due deadline is consumed here.
    pub fn poll(&mut self, now: Instant) -> TipStep {
        if self.linger.is_some_and(|at| now >= at) {
            self.linger = None;
            self.shown = None;
            return TipStep::Hide;
        }
        if self.deadline.is_some_and(|at| now >= at) {
            self.deadline = None;
            if let Some(slot) = self.slot {
                self.shown = Some(slot);
                return TipStep::Show(slot);
            }
        }
        TipStep::Idle
    }

    /// The next instant `poll` must run for, if any.
    #[must_use]
    pub fn wake_at(&self) -> Option<Instant> {
        match (self.deadline, self.linger) {
            (Some(show), Some(hide)) => Some(show.min(hide)),
            (show, hide) => show.or(hide),
        }
    }
}

/// Card rect in logical px for a button inside a panel strip. `button`, `strip` and `screen` are
/// logical px. The card sits on the screen side of the strip, centred on the button along the
/// strip, and stays inside `screen`. The authored CSS size and gap are multiplied by `scale`, the
/// logical px per CSS px of the card (callers pass the document scale over the device scale).
#[must_use]
pub fn card_rect(
    button: Rect,
    strip: Rect,
    edge: PanelEdge,
    screen: Rect,
    scale: f32,
    css_height: i32,
) -> Rect {
    let width = scaled(CARD_WIDTH, scale);
    let height = scaled(css_height, scale);
    let gap = scaled(CARD_GAP, scale);
    let (x, y) = match edge {
        PanelEdge::Bottom => (
            centred(button.x, button.width, width),
            strip.y.saturating_sub(gap + height),
        ),
        PanelEdge::Top => (
            centred(button.x, button.width, width),
            strip.bottom().saturating_add(gap),
        ),
        PanelEdge::Left => (
            strip.right().saturating_add(gap),
            centred(button.y, button.height, height),
        ),
        PanelEdge::Right => (
            strip.x.saturating_sub(gap + width),
            centred(button.y, button.height, height),
        ),
    };
    Rect::new(x, y, width, height).clamp_inside(screen)
}

/// An authored CSS-px length in device px at `scale`, rounded to the nearest device px.
fn scaled(px: i32, scale: f32) -> i32 {
    (px as f32 * scale).round() as i32
}

/// Origin that centres a `size` span on the middle of `origin..origin + span`.
fn centred(origin: i32, span: i32, size: i32) -> i32 {
    origin.saturating_add(span / 2).saturating_sub(size / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);
    /// Bottom panel strip: 1040 px tall bar with the task row inside it.
    const STRIP: Rect = Rect::new(400, 1036, 600, 40);

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn enter_waits_for_the_show_delay() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(2, now);
        assert_eq!(
            hover.poll(
                (now + SHOW_DELAY)
                    .checked_sub(Duration::from_millis(1))
                    .unwrap()
            ),
            TipStep::Idle
        );
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(2));
        assert_eq!(hover.shown(), Some(2));
        assert_eq!(hover.poll(now + SHOW_DELAY * 2), TipStep::Idle);
    }

    #[test]
    fn leaving_before_the_delay_cancels_the_show() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(0, now);
        hover.leave(0, now + Duration::from_millis(100));
        assert_eq!(hover.poll(now + SHOW_DELAY * 3), TipStep::Idle);
        assert_eq!(hover.shown(), None);
    }

    #[test]
    fn a_shown_card_lingers_then_hides() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(1, now);
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(1));
        let left = now + SHOW_DELAY + Duration::from_millis(10);
        hover.leave(1, left);
        assert_eq!(hover.poll(left + HIDE_LINGER / 2), TipStep::Idle);
        assert_eq!(hover.poll(left + HIDE_LINGER), TipStep::Hide);
        assert_eq!(hover.shown(), None);
    }

    #[test]
    fn a_neighbour_while_shown_switches_at_once() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(0, now);
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(0));
        let moved = now + SHOW_DELAY + Duration::from_millis(5);
        hover.leave(0, moved);
        hover.enter(1, moved);
        assert_eq!(hover.poll(moved), TipStep::Show(1));
        assert_eq!(hover.shown(), Some(1));
    }

    #[test]
    fn leave_then_enter_of_the_same_shown_button_keeps_it() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(3, now);
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(3));
        let moved = now + SHOW_DELAY + Duration::from_millis(5);
        hover.leave(3, moved);
        hover.enter(3, moved + Duration::from_millis(20));
        assert_eq!(
            hover.poll(moved + Duration::from_millis(20)),
            TipStep::Show(3)
        );
        assert_eq!(hover.poll(moved + HIDE_LINGER * 2), TipStep::Idle);
        assert_eq!(hover.shown(), Some(3));
    }

    #[test]
    fn dismiss_hides_and_no_show_follows_until_reenter() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(0, now);
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(0));
        assert!(hover.dismiss());
        assert_eq!(hover.poll(now + SHOW_DELAY * 4), TipStep::Idle);
        assert!(!hover.dismiss());
        hover.leave(0, now + SHOW_DELAY * 4);
        hover.enter(0, now + SHOW_DELAY * 4);
        assert_eq!(hover.poll(now + SHOW_DELAY * 5), TipStep::Show(0));
    }

    #[test]
    fn dismiss_during_the_delay_cancels_it() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(0, now);
        assert!(!hover.dismiss());
        assert_eq!(hover.poll(now + SHOW_DELAY * 2), TipStep::Idle);
    }

    #[test]
    fn stale_leave_for_another_button_is_ignored() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(4, now);
        hover.leave(2, now);
        assert_eq!(hover.hovered(), Some(4));
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(4));
    }

    #[test]
    fn reentering_the_hovered_button_keeps_its_deadline() {
        let now = t0();
        let mut hover = TipHover::default();
        hover.enter(0, now);
        hover.enter(0, now + Duration::from_millis(300));
        assert_eq!(hover.poll(now + SHOW_DELAY), TipStep::Show(0));
    }

    #[test]
    fn wake_reports_the_earliest_pending_deadline() {
        let now = t0();
        let mut hover = TipHover::default();
        assert_eq!(hover.wake_at(), None);
        hover.enter(0, now);
        assert_eq!(hover.wake_at(), Some(now + SHOW_DELAY));
        hover.poll(now + SHOW_DELAY);
        assert_eq!(hover.wake_at(), None);
        let left = now + SHOW_DELAY;
        hover.leave(0, left);
        assert_eq!(hover.wake_at(), Some(left + HIDE_LINGER));
    }

    #[test]
    fn bottom_panel_card_sits_above_the_strip_centred_on_the_button() {
        let button = Rect::new(500, 1040, 120, 36);
        let card = card_rect(button, STRIP, PanelEdge::Bottom, SCREEN, 1.0, CARD_HEIGHT);
        assert_eq!(card.width, CARD_WIDTH);
        assert_eq!(card.height, CARD_HEIGHT);
        assert_eq!(card.y, STRIP.y - CARD_GAP - CARD_HEIGHT);
        assert_eq!(card.x + card.width / 2, button.x + button.width / 2);
    }

    #[test]
    fn card_scales_with_the_output_at_125_percent() {
        let button = Rect::new(500, 1040, 120, 36);
        let card = card_rect(button, STRIP, PanelEdge::Bottom, SCREEN, 1.25, CARD_HEIGHT);
        assert_eq!(card.width, 375);
        assert_eq!(card.height, 40);
        assert_eq!(card.y, STRIP.y - 10 - 40);
        assert_eq!(card.x + card.width / 2, button.x + button.width / 2);
    }

    #[test]
    fn card_keeps_fractional_125_percent_extent_inside_the_screen() {
        let button = Rect::new(1880, 1040, 40, 36);
        let card = card_rect(button, STRIP, PanelEdge::Bottom, SCREEN, 1.25, CARD_HEIGHT);
        assert_eq!((card.width, card.height), (375, 40));
        assert_eq!(card.right(), SCREEN.right());
    }

    #[test]
    fn top_panel_card_sits_below_the_strip() {
        let button = Rect::new(500, 4, 120, 36);
        let strip = Rect::new(400, 0, 600, 44);
        let card = card_rect(button, strip, PanelEdge::Top, SCREEN, 1.0, CARD_HEIGHT);
        assert_eq!(card.y, strip.bottom() + CARD_GAP);
    }

    #[test]
    fn side_panels_place_the_card_beside_the_strip() {
        let button = Rect::new(0, 300, 48, 60);
        let strip = Rect::new(0, 280, 48, 500);
        let left = card_rect(button, strip, PanelEdge::Left, SCREEN, 1.0, CARD_HEIGHT);
        assert_eq!(left.x, strip.right() + CARD_GAP);
        assert_eq!(left.y + left.height / 2, button.y + button.height / 2);
        let right_strip = Rect::new(1872, 280, 48, 500);
        let right_button = Rect::new(1872, 300, 48, 60);
        let right = card_rect(
            right_button,
            right_strip,
            PanelEdge::Right,
            SCREEN,
            1.0,
            CARD_HEIGHT,
        );
        assert_eq!(right.x, right_strip.x - CARD_GAP - CARD_WIDTH);
    }

    #[test]
    fn card_is_clamped_inside_the_screen_at_both_ends() {
        let left_button = Rect::new(0, 1040, 40, 36);
        let card = card_rect(
            left_button,
            STRIP,
            PanelEdge::Bottom,
            SCREEN,
            1.0,
            CARD_HEIGHT,
        );
        assert_eq!(card.x, 0);
        let right_button = Rect::new(1900, 1040, 20, 36);
        let card = card_rect(
            right_button,
            STRIP,
            PanelEdge::Bottom,
            SCREEN,
            1.0,
            CARD_HEIGHT,
        );
        assert_eq!(card.right(), SCREEN.right());
    }
}
