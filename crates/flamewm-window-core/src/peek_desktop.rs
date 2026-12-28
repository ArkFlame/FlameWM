//! Peek at desktop: while the peek input is held, ordinary windows fade out so the desktop shows
//! through; releasing the input fades them back in. Pure state: the caller reports press and
//! release with a monotonic millisecond clock and reads the window opacity to paint with. Nothing
//! here owns a timer; the opacity is a function of time, so a backend redraws while
//! [`PeekDesktop::is_animating`] is true and otherwise sleeps.

/// Length of the fade between fully shown and fully peeked, in milliseconds.
pub const FADE_MS: u64 = 180;

/// Fully opaque window opacity.
pub const OPAQUE: u8 = u8::MAX;

/// Hold-to-peek state. A press or release that does not change the state is a no-op, so
/// key-repeat and duplicate releases cannot restart the fade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeekDesktop {
    peeking: bool,
    /// Opacity at the moment of the last change, so a reversed fade starts where it is.
    from: u8,
    changed_at_ms: u64,
}

impl Default for PeekDesktop {
    fn default() -> Self {
        Self {
            peeking: false,
            from: OPAQUE,
            changed_at_ms: 0,
        }
    }
}

impl PeekDesktop {
    /// Whether the peek input is currently held (the target state, not the fade position).
    #[must_use]
    pub const fn is_peeking(&self) -> bool {
        self.peeking
    }

    /// Starts peeking. Returns whether the state changed.
    pub fn press(&mut self, now_ms: u64) -> bool {
        self.set_peeking(true, now_ms)
    }

    /// Stops peeking. Returns whether the state changed.
    pub fn release(&mut self, now_ms: u64) -> bool {
        self.set_peeking(false, now_ms)
    }

    /// Opacity ordinary windows should be painted with at `now_ms`.
    #[must_use]
    pub fn opacity_at(&self, now_ms: u64) -> u8 {
        let target = self.target_opacity();
        let elapsed = now_ms.saturating_sub(self.changed_at_ms);
        if elapsed >= FADE_MS {
            return target;
        }
        let from = i64::from(self.from);
        let to = i64::from(target);
        let elapsed = i64::try_from(elapsed).unwrap_or(0);
        let length = i64::try_from(FADE_MS).unwrap_or(1);
        // `elapsed < length` and both ends lie in 0..=255, so the interpolated value does too.
        let value = from + (to - from) * elapsed / length;
        u8::try_from(value).unwrap_or(target)
    }

    /// True while the opacity is still moving, so the caller keeps scheduling frames.
    #[must_use]
    pub fn is_animating(&self, now_ms: u64) -> bool {
        self.from != self.target_opacity() && now_ms.saturating_sub(self.changed_at_ms) < FADE_MS
    }

    const fn target_opacity(&self) -> u8 {
        if self.peeking { 0 } else { OPAQUE }
    }

    fn set_peeking(&mut self, peeking: bool, now_ms: u64) -> bool {
        if self.peeking == peeking {
            return false;
        }
        self.from = self.opacity_at(now_ms);
        self.peeking = peeking;
        self.changed_at_ms = now_ms;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_press_is_a_no_op_and_does_not_restart_the_fade() {
        let mut peek = PeekDesktop::default();
        assert!(peek.press(100));
        assert!(!peek.press(120), "key repeat must not restart the fade");
        assert_eq!(peek.opacity_at(100 + FADE_MS), 0);
    }

    #[test]
    fn press_fades_windows_to_transparent_over_the_fade_length() {
        let mut peek = PeekDesktop::default();
        assert_eq!(peek.opacity_at(0), OPAQUE);
        peek.press(1_000);
        assert_eq!(peek.opacity_at(1_000), OPAQUE);
        let mid = peek.opacity_at(1_000 + FADE_MS / 2);
        assert!((126..=129).contains(&mid), "midpoint was {mid}");
        assert_eq!(peek.opacity_at(1_000 + FADE_MS), 0);
        assert!(!peek.is_animating(1_000 + FADE_MS));
    }

    #[test]
    fn release_restores_opacity_from_the_point_it_was_reached() {
        let mut peek = PeekDesktop::default();
        peek.press(0);
        // Release halfway through the fade out: it must rise from that level, not jump to opaque.
        let halfway = peek.opacity_at(FADE_MS / 2);
        assert!(peek.release(FADE_MS / 2));
        assert_eq!(peek.opacity_at(FADE_MS / 2), halfway);
        assert_eq!(peek.opacity_at(FADE_MS / 2 + FADE_MS), OPAQUE);
        assert!(!peek.is_peeking());
    }

    #[test]
    fn releasing_while_not_peeking_is_ignored() {
        let mut peek = PeekDesktop::default();
        assert!(!peek.release(10));
        assert_eq!(peek.opacity_at(10), OPAQUE);
        assert!(!peek.is_animating(10));
    }

    #[test]
    fn clock_going_backwards_holds_the_starting_opacity() {
        let mut peek = PeekDesktop::default();
        peek.press(500);
        assert_eq!(peek.opacity_at(100), OPAQUE);
        assert!(peek.is_animating(100));
    }
}
