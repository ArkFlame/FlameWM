//! Sticky keys: a modifier tapped once latches for the next key press; tapped twice it locks.
//!
//! Pure state machine. It holds no I/O, timers or allocation. Callers feed every key event through
//! [`StickyKeys::on_key`] and forward the returned event. With the feature disabled the input passes
//! through unchanged.

/// Modifier bit flags carried on a [`KeyEvent`].
pub const SHIFT: u8 = 1 << 0;
pub const CTRL: u8 = 1 << 1;
pub const ALT: u8 = 1 << 2;
pub const SUPER: u8 = 1 << 3;

/// A latchable modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Shift,
    Ctrl,
    Alt,
    Super,
}

impl Modifier {
    /// The modifier bit this key contributes to [`KeyEvent::mods`].
    #[must_use]
    pub const fn bit(self) -> u8 {
        match self {
            Self::Shift => SHIFT,
            Self::Ctrl => CTRL,
            Self::Alt => ALT,
            Self::Super => SUPER,
        }
    }
}

/// What a key is for latching purposes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Modifier(Modifier),
    Other,
}

/// One key event, reduced to what sticky keys needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub pressed: bool,
    /// Modifier bits held by the real keyboard (`SHIFT | CTRL | ALT | SUPER`).
    pub mods: u8,
}

/// Sticky-keys state. Default is idle and disabled.
///
/// Each modifier latches on its own, as XKB's `latched_mods` mask does, so Shift and Ctrl can both
/// apply to one key (tap Shift, tap Ctrl, press Z for Ctrl+Shift+Z).
/// Invariant: `armed & locked == 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StickyKeys {
    /// Modifier bits that apply to the next non-modifier key press, then clear.
    armed: u8,
    /// Modifier bits that apply to every non-modifier key press until tapped again.
    locked: u8,
    enabled: bool,
}

impl Default for StickyKeys {
    fn default() -> Self {
        Self::new(false)
    }
}

impl StickyKeys {
    #[must_use]
    pub const fn new(enabled: bool) -> Self {
        Self {
            armed: 0,
            locked: 0,
            enabled,
        }
    }

    /// Enables or disables the feature. Disabling clears any latch.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }

    /// Drops any armed or locked latch but keeps the feature enabled. Used when the session locks:
    /// keys typed on the lock screen never pass the filter, so a latch must not survive into the
    /// first shortcut after unlock.
    pub fn clear(&mut self) {
        self.armed = 0;
        self.locked = 0;
    }

    /// Modifier bits currently latched, armed or locked.
    #[must_use]
    pub const fn latched(&self) -> u8 {
        self.armed | self.locked
    }

    /// Processes one key event and returns the event to forward.
    ///
    /// - A modifier press arms it. A second press of the same modifier locks it. Another press of a
    ///   locked modifier releases the lock. Other modifiers keep their own latches.
    /// - A non-modifier key press gets every latched modifier bit. Armed bits then clear; locked
    ///   bits stay.
    /// - Releases and disabled state pass the event through unchanged.
    pub fn on_key(&mut self, event: KeyEvent) -> KeyEvent {
        if !self.enabled || !event.pressed {
            return event;
        }
        match event.key {
            Key::Modifier(modifier) => {
                let bit = modifier.bit();
                if self.locked & bit != 0 {
                    self.locked &= !bit;
                } else if self.armed & bit != 0 {
                    self.armed &= !bit;
                    self.locked |= bit;
                } else {
                    self.armed |= bit;
                }
                event
            }
            Key::Other => {
                let latched = self.latched();
                self.armed = 0;
                KeyEvent {
                    mods: event.mods | latched,
                    ..event
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            pressed: true,
            mods: 0,
        }
    }

    fn other() -> KeyEvent {
        press(Key::Other)
    }

    fn ctrl() -> KeyEvent {
        press(Key::Modifier(Modifier::Ctrl))
    }

    #[test]
    fn clear_drops_armed_and_locked_latches_but_keeps_the_feature_on() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(ctrl());
        sticky.on_key(ctrl());
        sticky.on_key(press(Key::Modifier(Modifier::Shift)));
        assert_eq!(sticky.latched(), CTRL | SHIFT);

        sticky.clear();
        assert_eq!(sticky.latched(), 0, "both latches are gone");
        assert_eq!(sticky.on_key(other()).mods, 0, "the next key is plain");

        sticky.on_key(ctrl());
        assert_eq!(
            sticky.latched(),
            CTRL,
            "the feature still latches after clear"
        );
    }

    #[test]
    fn default_is_disabled_and_idle() {
        let sticky = StickyKeys::default();
        assert_eq!(sticky.latched(), 0);
        assert_eq!(sticky, StickyKeys::new(false));
    }

    #[test]
    fn sticky_keys_shift_latches_for_one_key() {
        let mut sticky = StickyKeys::new(true);
        let shift = press(Key::Modifier(Modifier::Shift));
        assert_eq!(sticky.on_key(shift), shift);
        assert_eq!(sticky.latched(), SHIFT);

        let out = sticky.on_key(other());
        assert_eq!(out.mods, SHIFT, "the next key carries Shift");
        assert_eq!(sticky.latched(), 0, "Shift is released after one key");

        assert_eq!(sticky.on_key(other()).mods, 0, "following key is plain");
    }

    #[test]
    fn sticky_keys_double_tap_ctrl_locks_until_tapped_again() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(ctrl());
        sticky.on_key(ctrl());
        assert_eq!(sticky.latched(), CTRL);

        assert_eq!(sticky.on_key(other()).mods, CTRL, "c carries Ctrl");
        assert_eq!(sticky.on_key(other()).mods, CTRL, "v still carries Ctrl");
        assert_eq!(sticky.latched(), CTRL);

        sticky.on_key(ctrl());
        assert_eq!(sticky.latched(), 0, "third Ctrl tap releases");
        assert_eq!(sticky.on_key(other()).mods, 0);
    }

    #[test]
    fn sticky_keys_shift_and_ctrl_latch_together_for_one_key() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(press(Key::Modifier(Modifier::Shift)));
        sticky.on_key(ctrl());
        assert_eq!(sticky.latched(), SHIFT | CTRL, "both taps stay armed");

        assert_eq!(sticky.on_key(other()).mods, SHIFT | CTRL, "Ctrl+Shift+z");
        assert_eq!(sticky.latched(), 0);
    }

    #[test]
    fn sticky_keys_locked_modifier_stays_while_another_arms() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(ctrl());
        sticky.on_key(ctrl());
        sticky.on_key(press(Key::Modifier(Modifier::Shift)));
        assert_eq!(sticky.latched(), CTRL | SHIFT);

        assert_eq!(sticky.on_key(other()).mods, CTRL | SHIFT);
        assert_eq!(sticky.on_key(other()).mods, CTRL, "the lock survives");
    }

    #[test]
    fn sticky_keys_releases_and_non_modifiers_do_not_change_latch() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(ctrl());
        let release = KeyEvent {
            key: Key::Modifier(Modifier::Ctrl),
            pressed: false,
            mods: 0,
        };
        assert_eq!(sticky.on_key(release), release);
        assert_eq!(sticky.latched(), CTRL);
    }

    #[test]
    fn sticky_keys_disabled_is_a_no_op() {
        let mut sticky = StickyKeys::new(false);
        let shift = press(Key::Modifier(Modifier::Shift));
        assert_eq!(sticky.on_key(shift), shift);
        assert_eq!(sticky.on_key(shift), shift);
        assert_eq!(sticky.latched(), 0);
        assert_eq!(sticky.on_key(other()), other());
    }

    #[test]
    fn sticky_keys_disabling_clears_latch() {
        let mut sticky = StickyKeys::new(true);
        sticky.on_key(ctrl());
        sticky.set_enabled(false);
        assert_eq!(sticky.latched(), 0);
        assert_eq!(sticky.on_key(other()).mods, 0);
    }
}
