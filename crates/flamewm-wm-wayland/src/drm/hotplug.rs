//! Debounce for udev events on the primary GPU.
//!
//! One connector hotplug makes the kernel send several `change` uevents in a burst. The first event
//! of a burst arms one settle timer; the rest are absorbed until it fires, and that single timer
//! rescans the connectors once. A later event (after the timer fired) starts a new burst.
//!
//! A primary card that is removed marks the burst as lost. A re-add inside the same burst clears the
//! mark; a card still gone when the timer fires stops the session instead of being rescanned.

use std::time::Duration;

/// How long a hotplug burst must stay quiet before the connectors are rescanned.
pub const HOTPLUG_SETTLE: Duration = Duration::from_millis(250);

/// The udev event kinds the primary-GPU policy distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdevKind {
    Added,
    Changed,
    Removed,
}

/// What a udev event on a device means for the scanout GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryAction {
    /// Not the scanout card: no effect on the outputs.
    Ignore,
    /// The scanout card changed or came back: rescan the connectors once the burst settles.
    Rescan,
    /// The scanout card is gone: stop once the burst settles, unless it comes back first.
    Lost,
}

/// The primary-GPU hotplug policy as a pure function. `Added` and `Changed` on the primary card rescan
/// (an `Added` also clears a pending loss), `Removed` marks it lost, and any other device is ignored.
pub fn primary_action(kind: UdevKind, is_primary: bool) -> PrimaryAction {
    match (is_primary, kind) {
        (false, _) => PrimaryAction::Ignore,
        (true, UdevKind::Added | UdevKind::Changed) => PrimaryAction::Rescan,
        (true, UdevKind::Removed) => PrimaryAction::Lost,
    }
}

/// The burst state: `true` while a settle timer is armed, and whether the primary card is lost.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HotplugDebounce {
    armed: bool,
    lost: bool,
}

impl HotplugDebounce {
    /// Records one change event. Returns true only for the first event of a burst, which is the
    /// one that must arm the settle timer.
    pub fn event(&mut self) -> bool {
        !std::mem::replace(&mut self.armed, true)
    }

    /// The settle timer fired: the burst is over and the next event starts a new one.
    pub fn fire(&mut self) {
        self.armed = false;
    }

    /// The primary card was removed during this burst.
    pub fn lost(&mut self) {
        self.lost = true;
    }

    /// The primary card was added back: a loss that has not settled yet is withdrawn.
    pub fn restored(&mut self) {
        self.lost = false;
    }

    /// Whether the primary card is still lost, read once when the settle timer fires.
    pub fn take_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost)
    }

    /// Whether a settle timer is armed.
    #[cfg(test)]
    pub fn is_armed(&self) -> bool {
        self.armed
    }
}

#[cfg(test)]
mod tests {
    use super::{HotplugDebounce, PrimaryAction, UdevKind, primary_action};

    #[test]
    fn a_burst_arms_exactly_one_timer() {
        let mut burst = HotplugDebounce::default();
        assert!(burst.event(), "first event arms the timer");
        assert!(!burst.event(), "events inside the burst are absorbed");
        assert!(!burst.event());
        assert!(burst.is_armed());
    }

    #[test]
    fn a_fired_timer_starts_a_new_burst() {
        let mut burst = HotplugDebounce::default();
        assert!(burst.event());
        burst.fire();
        assert!(!burst.is_armed());
        assert!(
            burst.event(),
            "an event after the settle starts a new burst"
        );
    }

    #[test]
    fn a_quiet_device_stays_unarmed() {
        let burst = HotplugDebounce::default();
        assert!(!burst.is_armed());
    }

    /// #9: only the scanout card is ours. Changes and additions rescan it, a removal marks it lost,
    /// and every other device is ignored whatever the event.
    #[test]
    fn primary_policy_covers_add_change_and_remove() {
        assert_eq!(
            primary_action(UdevKind::Changed, true),
            PrimaryAction::Rescan
        );
        assert_eq!(primary_action(UdevKind::Added, true), PrimaryAction::Rescan);
        assert_eq!(primary_action(UdevKind::Removed, true), PrimaryAction::Lost);
        for kind in [UdevKind::Added, UdevKind::Changed, UdevKind::Removed] {
            assert_eq!(
                primary_action(kind, false),
                PrimaryAction::Ignore,
                "{kind:?}"
            );
        }
    }

    /// #9: a removal that is still unresolved when the burst settles stops the session.
    #[test]
    fn a_removed_primary_stays_lost_until_the_settle() {
        let mut burst = HotplugDebounce::default();
        assert!(burst.event());
        burst.lost();
        assert!(burst.take_lost(), "a removal that never came back is lost");
        assert!(!burst.take_lost(), "the mark is read once");
        burst.fire();
    }

    /// #9: an add inside the same burst withdraws the loss, so a card that bounces is not a stop.
    #[test]
    fn a_re_added_primary_inside_the_burst_is_not_lost() {
        let mut burst = HotplugDebounce::default();
        assert!(burst.event());
        burst.lost();
        burst.restored();
        assert!(!burst.take_lost());
    }
}
