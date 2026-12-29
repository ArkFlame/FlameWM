//! The taskbar popup state machine: the single owner of the dismiss latch and of the repeat-press
//! decision for click-opened menus.
//!
//! Every event that closes a popup group, opens a menu, or releases an opener goes through
//! [`PopupMachine::handle`]. The shell still owns which popup is on screen; this owns the decisions
//! that span events, so that a release which is the same click as a dismissal cannot reopen the
//! popup, and a repeat press on a menu's trigger closes it instead of reopening it.

use std::time::{Duration, Instant};

use crate::quick_controls::QuickControlKind;
use crate::{ContextMenuKind, ContextMenuState};

/// Window in which the opener release that follows an outside-press dismissal is still the same
/// click. Stamped at the press, so it must outlast a tap or a short hold of the opener, but not a
/// later deliberate click: a second click after this window opens the popup.
pub const DISMISS_LATCH_TTL: Duration = Duration::from_millis(500);

/// Tray volume source node; its release toggles the audio popup.
pub const TRAY_VOLUME_ACTION: &str = "volume.open";

/// Popup group closed by the latest dismissal, and when it closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DismissLatch {
    pub group: &'static str,
    pub at: Instant,
}

/// Popup group an opener action toggles; `None` for non-opener actions.
#[must_use]
pub fn opener_group(action: &str) -> Option<&'static str> {
    match action {
        "start.toggle" => Some("start"),
        TRAY_VOLUME_ACTION => Some("audio"),
        "network.open" => Some("network"),
        "bluetooth.open" => Some("bluetooth"),
        "battery.open" => Some("battery"),
        "weather.open" => Some("weather"),
        "clock.open" => Some("calendar"),
        "media.open" | "media.toggle" => Some("media"),
        "usage.open" => Some("usage"),
        _ => None,
    }
}

/// Popup group a quick-control kind occupies; matches its opener's `opener_group`.
#[must_use]
pub fn quick_popup_group(kind: QuickControlKind) -> &'static str {
    match kind {
        QuickControlKind::Audio => "audio",
        QuickControlKind::Network => "network",
        QuickControlKind::Bluetooth => "bluetooth",
        QuickControlKind::Calendar => "calendar",
        QuickControlKind::Battery => "battery",
        QuickControlKind::Weather => "weather",
    }
}

/// Menus that a second press on their trigger closes. Overflow and the confirmation prompts always
/// open: their triggers do not own a press cycle that could toggle them.
fn toggles_on_repeat(kind: &ContextMenuKind) -> bool {
    matches!(
        kind,
        ContextMenuKind::Task(_)
            | ContextMenuKind::TrayItem { .. }
            | ContextMenuKind::Taskbar
            | ContextMenuKind::Workspace { .. }
            | ContextMenuKind::StatusIndicator { .. }
    )
}

/// Everything the machine is told. Callers never decide these themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupEvent<'a> {
    /// A dismissal closed the popup `group`. `None` means nothing was open, which clears any latch.
    Dismissed { group: Option<&'static str> },
    /// A press outside the Start surfaces. It latches Start only when Start was open.
    StartPressDismissed { start_open: bool },
    /// A release on an opener action inside its surface.
    OpenerRelease { action: &'a str },
    /// A request to open `requested`, with `open` the menu currently on screen.
    MenuRequest {
        open: Option<&'a ContextMenuState>,
        requested: &'a ContextMenuState,
    },
    /// An outside release closed the context menu `closed` (`None` when no menu was open). The
    /// press that closed it is the same click as a repeat request on its trigger, which arrives
    /// after the menu is already gone.
    MenuDismissed { closed: Option<&'a ContextMenuKind> },
}

/// What the caller must do with the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupOutcome {
    /// Nothing to undo; the normal routing continues.
    Pass,
    /// The release is the same click as a dismissal: it must do nothing.
    Consumed,
    /// Close the menu on screen; the request is consumed.
    CloseMenu,
    /// Open the requested menu, replacing any menu on screen.
    OpenMenu,
}

/// The one owner of popup transition state. Pure: callers pass `now`.
#[derive(Debug, Default)]
pub struct PopupMachine {
    latch: Option<DismissLatch>,
    /// Trigger of the context menu an outside release closed, and when it closed.
    menu_latch: Option<(ContextMenuKind, Instant)>,
}

impl PopupMachine {
    #[must_use]
    pub fn latch(&self) -> Option<DismissLatch> {
        self.latch
    }

    pub fn handle(&mut self, event: PopupEvent<'_>, now: Instant) -> PopupOutcome {
        match event {
            PopupEvent::Dismissed { group } => {
                self.latch = group.map(|group| DismissLatch { group, at: now });
                PopupOutcome::Pass
            }
            PopupEvent::StartPressDismissed { start_open } => {
                if start_open {
                    self.latch = Some(DismissLatch {
                        group: "start",
                        at: now,
                    });
                }
                PopupOutcome::Pass
            }
            PopupEvent::OpenerRelease { action } => {
                if self.consume_opener(action, now) {
                    PopupOutcome::Consumed
                } else {
                    PopupOutcome::Pass
                }
            }
            PopupEvent::MenuDismissed { closed } => {
                self.menu_latch = closed
                    .filter(|kind| toggles_on_repeat(kind))
                    .map(|kind| (kind.clone(), now));
                PopupOutcome::Pass
            }
            PopupEvent::MenuRequest { open, requested } => {
                let repeat = open.is_some_and(|open| {
                    toggles_on_repeat(&requested.kind)
                        && open.kind == requested.kind
                        && open.output == requested.output
                });
                if repeat {
                    return PopupOutcome::CloseMenu;
                }
                if open.is_none() && self.consume_menu_latch(&requested.kind, now) {
                    return PopupOutcome::Consumed;
                }
                PopupOutcome::OpenMenu
            }
        }
    }

    /// Consumes the menu latch when `requested` is the trigger the outside release just closed,
    /// within the TTL: that release and this request are one click, so it closes and does not reopen.
    fn consume_menu_latch(&mut self, requested: &ContextMenuKind, now: Instant) -> bool {
        let Some((closed, at)) = self.menu_latch.as_ref() else {
            return false;
        };
        if now.saturating_duration_since(*at) > DISMISS_LATCH_TTL {
            self.menu_latch = None;
            return false;
        }
        if closed != requested {
            return false;
        }
        self.menu_latch = None;
        true
    }

    /// Consumes the latch when `action` reopens the latched group within the TTL. An expired latch
    /// is dropped; an opener of another group leaves it for its own release.
    fn consume_opener(&mut self, action: &str, now: Instant) -> bool {
        let Some(pending) = self.latch else {
            return false;
        };
        if now.saturating_duration_since(pending.at) > DISMISS_LATCH_TTL {
            self.latch = None;
            return false;
        }
        if opener_group(action) == Some(pending.group) {
            self.latch = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::{OutputId, TaskEntryId, WindowRef};

    /// Every click-opened popup as (group, opener action). Start and quick popups share one table.
    const POPUPS: [(&str, &str); 10] = [
        ("start", "start.toggle"),
        ("audio", TRAY_VOLUME_ACTION),
        ("network", "network.open"),
        ("bluetooth", "bluetooth.open"),
        ("battery", "battery.open"),
        ("weather", "weather.open"),
        ("calendar", "clock.open"),
        ("media", "media.open"),
        ("media", "media.toggle"),
        ("usage", "usage.open"),
    ];

    const NON_OPENER: [&str; 3] = ["keyboard.input", "launcher.open", "surface.outside.release"];

    fn menu(kind: ContextMenuKind, output: Option<&str>) -> ContextMenuState {
        ContextMenuState {
            kind,
            revision: 1,
            output: output.map(OutputId::new),
            interaction: None,
            anchor: None,
        }
    }

    fn task(window: u64) -> ContextMenuKind {
        ContextMenuKind::Task(TaskEntryId::window(WindowRef::new(window, 1)))
    }

    #[test]
    fn quick_kinds_map_to_the_group_their_opener_toggles() {
        for kind in [
            QuickControlKind::Audio,
            QuickControlKind::Network,
            QuickControlKind::Bluetooth,
            QuickControlKind::Calendar,
            QuickControlKind::Battery,
            QuickControlKind::Weather,
        ] {
            let group = quick_popup_group(kind);
            let opener = POPUPS
                .iter()
                .find(|(g, _)| *g == group)
                .map_or_else(|| panic!("no opener for {group}"), |(_, action)| *action);
            assert_eq!(opener_group(opener), Some(group), "{opener}");
        }
    }

    #[test]
    fn every_popup_opener_maps_to_its_group() {
        for (group, action) in POPUPS {
            assert_eq!(opener_group(action), Some(group), "{action}");
        }
        assert_eq!(opener_group("start.category.apps"), None);
    }

    #[test]
    fn dismiss_then_own_opener_is_consumed_once_then_opens() {
        let now = Instant::now();
        for (group, action) in POPUPS {
            let mut machine = PopupMachine::default();
            machine.handle(PopupEvent::Dismissed { group: Some(group) }, now);
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, now),
                PopupOutcome::Consumed,
                "{action} after its own dismiss"
            );
            assert_eq!(machine.latch(), None, "{action} clears the latch");
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, now),
                PopupOutcome::Pass,
                "{action} second release opens"
            );
        }
    }

    #[test]
    fn dismiss_of_one_popup_does_not_consume_another_popups_opener() {
        let now = Instant::now();
        for (group, _) in POPUPS {
            for (other_group, other_action) in POPUPS {
                if other_group == group {
                    continue;
                }
                let mut machine = PopupMachine::default();
                machine.handle(PopupEvent::Dismissed { group: Some(group) }, now);
                assert_eq!(
                    machine.handle(
                        PopupEvent::OpenerRelease {
                            action: other_action
                        },
                        now
                    ),
                    PopupOutcome::Pass,
                    "{other_action} must not consume the {group} latch"
                );
                assert_eq!(
                    machine.latch().map(|latch| latch.group),
                    Some(group),
                    "latch of {group} survives {other_action}"
                );
            }
        }
    }

    #[test]
    fn opener_without_a_dismiss_opens_for_every_popup() {
        let now = Instant::now();
        for (_, action) in POPUPS {
            let mut machine = PopupMachine::default();
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, now),
                PopupOutcome::Pass,
                "{action}"
            );
        }
    }

    #[test]
    fn an_empty_dismiss_clears_the_latch_before_the_opener() {
        let now = Instant::now();
        for (group, action) in POPUPS {
            let mut machine = PopupMachine::default();
            machine.handle(PopupEvent::Dismissed { group: Some(group) }, now);
            machine.handle(PopupEvent::Dismissed { group: None }, now);
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, now),
                PopupOutcome::Pass,
                "{action} after a dismiss with nothing open"
            );
        }
    }

    #[test]
    fn a_latch_expires_after_the_ttl_for_every_popup() {
        let now = Instant::now();
        let late = now + DISMISS_LATCH_TTL + Duration::from_millis(1);
        for (group, action) in POPUPS {
            let mut machine = PopupMachine::default();
            machine.handle(PopupEvent::Dismissed { group: Some(group) }, now);
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, late),
                PopupOutcome::Pass,
                "{action} after the TTL"
            );
            assert_eq!(machine.latch(), None, "{group} latch expired");
        }
    }

    #[test]
    fn a_held_opener_inside_the_ttl_is_still_the_same_click() {
        let now = Instant::now();
        let inside = (now + DISMISS_LATCH_TTL)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        let mut machine = PopupMachine::default();
        machine.handle(
            PopupEvent::Dismissed {
                group: Some("start"),
            },
            now,
        );
        assert_eq!(
            machine.handle(
                PopupEvent::OpenerRelease {
                    action: "start.toggle"
                },
                inside
            ),
            PopupOutcome::Consumed
        );
        assert_eq!(machine.latch(), None);
    }

    #[test]
    fn unrelated_events_keep_the_latch_until_its_opener() {
        let now = Instant::now();
        for (group, action) in POPUPS {
            let mut machine = PopupMachine::default();
            machine.handle(PopupEvent::Dismissed { group: Some(group) }, now);
            for other in NON_OPENER {
                assert_eq!(
                    machine.handle(PopupEvent::OpenerRelease { action: other }, now),
                    PopupOutcome::Pass,
                    "{other}"
                );
            }
            assert_eq!(
                machine.handle(PopupEvent::OpenerRelease { action }, now),
                PopupOutcome::Consumed,
                "{action} still consumes after unrelated events"
            );
        }
    }

    #[test]
    fn a_later_dismiss_replaces_the_latch() {
        let now = Instant::now();
        let mut machine = PopupMachine::default();
        machine.handle(
            PopupEvent::Dismissed {
                group: Some("audio"),
            },
            now,
        );
        machine.handle(
            PopupEvent::Dismissed {
                group: Some("network"),
            },
            now,
        );
        assert_eq!(
            machine.handle(
                PopupEvent::OpenerRelease {
                    action: TRAY_VOLUME_ACTION
                },
                now
            ),
            PopupOutcome::Pass
        );
        assert_eq!(
            machine.handle(
                PopupEvent::OpenerRelease {
                    action: "network.open"
                },
                now
            ),
            PopupOutcome::Consumed
        );
    }

    #[test]
    fn start_press_latches_start_only_when_start_was_open() {
        let now = Instant::now();
        let mut closed = PopupMachine::default();
        closed.handle(PopupEvent::StartPressDismissed { start_open: false }, now);
        assert_eq!(closed.latch(), None);
        assert_eq!(
            closed.handle(
                PopupEvent::OpenerRelease {
                    action: "start.toggle"
                },
                now
            ),
            PopupOutcome::Pass,
            "a press with Start closed must not swallow the next opener"
        );

        let mut open = PopupMachine::default();
        open.handle(PopupEvent::StartPressDismissed { start_open: true }, now);
        assert_eq!(open.latch().map(|latch| latch.group), Some("start"));
        assert_eq!(
            open.handle(
                PopupEvent::OpenerRelease {
                    action: "start.toggle"
                },
                now
            ),
            PopupOutcome::Consumed
        );
    }

    #[test]
    fn start_press_on_a_quick_latch_leaves_a_start_latch_only_when_start_is_open() {
        let now = Instant::now();
        let mut machine = PopupMachine::default();
        machine.handle(
            PopupEvent::Dismissed {
                group: Some("audio"),
            },
            now,
        );
        machine.handle(PopupEvent::StartPressDismissed { start_open: false }, now);
        assert_eq!(machine.latch().map(|latch| latch.group), Some("audio"));
    }

    #[test]
    fn repeat_press_closes_each_toggling_menu_on_its_own_trigger() {
        for kind in [
            task(4),
            ContextMenuKind::Taskbar,
            ContextMenuKind::Workspace { index: 2 },
            ContextMenuKind::StatusIndicator {
                indicator: "audio".to_owned(),
            },
        ] {
            let open = menu(kind.clone(), Some("A"));
            let again = menu(kind.clone(), Some("A"));
            assert_eq!(
                PopupMachine::default().handle(
                    PopupEvent::MenuRequest {
                        open: Some(&open),
                        requested: &again,
                    },
                    Instant::now(),
                ),
                PopupOutcome::CloseMenu,
                "repeat press must close {kind:?}"
            );
        }
    }

    #[test]
    fn non_toggling_menus_open_again_on_repeat() {
        let overflow = ContextMenuKind::TaskOverflow {
            entries: Vec::new(),
        };
        let confirm = ContextMenuKind::StatusDisableConfirm {
            indicator: "audio".to_owned(),
        };
        for kind in [overflow, confirm] {
            let open = menu(kind.clone(), Some("A"));
            let again = menu(kind.clone(), Some("A"));
            assert_eq!(
                PopupMachine::default().handle(
                    PopupEvent::MenuRequest {
                        open: Some(&open),
                        requested: &again,
                    },
                    Instant::now(),
                ),
                PopupOutcome::OpenMenu,
                "{kind:?} must open again, not toggle"
            );
        }
    }

    #[test]
    fn a_different_trigger_or_output_replaces_instead_of_closing() {
        let cases = [
            (
                menu(ContextMenuKind::Taskbar, Some("A")),
                menu(task(4), Some("A")),
            ),
            (
                menu(ContextMenuKind::Taskbar, Some("A")),
                menu(ContextMenuKind::Taskbar, Some("B")),
            ),
            (menu(task(4), Some("A")), menu(task(5), Some("A"))),
            (
                menu(ContextMenuKind::Workspace { index: 1 }, Some("A")),
                menu(ContextMenuKind::Workspace { index: 2 }, Some("A")),
            ),
        ];
        for (open, requested) in cases {
            assert_eq!(
                PopupMachine::default().handle(
                    PopupEvent::MenuRequest {
                        open: Some(&open),
                        requested: &requested,
                    },
                    Instant::now(),
                ),
                PopupOutcome::OpenMenu,
                "{:?} over {:?}",
                requested.kind,
                open.kind
            );
        }
    }

    #[test]
    fn press_sequence_opens_closes_then_opens_again() {
        let request = menu(ContextMenuKind::Taskbar, Some("A"));
        let mut machine = PopupMachine::default();
        let mut open: Option<ContextMenuState> = None;
        let mut events = Vec::new();
        for _ in 0..3 {
            match machine.handle(
                PopupEvent::MenuRequest {
                    open: open.as_ref(),
                    requested: &request,
                },
                Instant::now(),
            ) {
                PopupOutcome::CloseMenu => {
                    events.push("close");
                    open = None;
                }
                PopupOutcome::OpenMenu => {
                    events.push("open");
                    open = Some(request.clone());
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(events, ["open", "close", "open"]);
    }

    #[test]
    fn outside_release_that_closed_a_trigger_menu_consumes_its_repeat_request() {
        let now = Instant::now();
        for kind in [task(4), ContextMenuKind::Taskbar] {
            let mut machine = PopupMachine::default();
            machine.handle(
                PopupEvent::MenuDismissed {
                    closed: Some(&kind),
                },
                now,
            );
            let requested = menu(kind.clone(), Some("A"));
            assert_eq!(
                machine.handle(
                    PopupEvent::MenuRequest {
                        open: None,
                        requested: &requested,
                    },
                    now,
                ),
                PopupOutcome::Consumed,
                "the click that closed {kind:?} must not reopen it"
            );
            assert_eq!(
                machine.handle(
                    PopupEvent::MenuRequest {
                        open: None,
                        requested: &requested,
                    },
                    now + DISMISS_LATCH_TTL + Duration::from_millis(1),
                ),
                PopupOutcome::OpenMenu,
                "a deliberate click after the latch window opens {kind:?} again"
            );
        }
    }

    #[test]
    fn outside_release_closing_another_trigger_does_not_swallow_the_request() {
        let now = Instant::now();
        let closed = task(4);
        let mut machine = PopupMachine::default();
        machine.handle(
            PopupEvent::MenuDismissed {
                closed: Some(&closed),
            },
            now,
        );
        let requested = menu(task(5), Some("A"));
        assert_eq!(
            machine.handle(
                PopupEvent::MenuRequest {
                    open: None,
                    requested: &requested,
                },
                now,
            ),
            PopupOutcome::OpenMenu
        );
    }

    #[test]
    fn tray_item_repeat_press_closes_its_menu() {
        let tray = ContextMenuKind::TrayItem {
            key: flamewm_tray::ItemKey::new("org.example.Item", "/StatusNotifierItem")
                .expect("valid item key"),
            menu_path: "/MenuBar".to_owned(),
            rows: Vec::new(),
            trail: Vec::new(),
        };
        let open = menu(tray.clone(), Some("A"));
        let again = menu(tray, Some("A"));
        assert_eq!(
            PopupMachine::default().handle(
                PopupEvent::MenuRequest {
                    open: Some(&open),
                    requested: &again,
                },
                Instant::now(),
            ),
            PopupOutcome::CloseMenu
        );
    }
}
