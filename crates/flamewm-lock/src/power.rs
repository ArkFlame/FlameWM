//! Power buttons on the lock screen: a capability-gated reducer plus the
//! control-plane port that performs the session actions.

use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::ControlClient;
use flamewm_dbus_reactor::BusKind;

use crate::wake::Waker;

const CAPABILITIES_TIMEOUT: Duration = Duration::from_secs(2);
/// Gap before the first retry while every answer so far was all-false; each later retry doubles it.
const CAPABILITIES_RETRY: Duration = Duration::from_secs(2);
/// Longest gap between capability queries while every answer so far was all-false.
const CAPABILITIES_RETRY_MAX: Duration = Duration::from_secs(30);

/// Wait after `fetches` capability queries have been requested: 2 s, 4 s, 8 s, 16 s, then the cap.
/// A lock whose control bus never answers therefore stops waking the reactor every few seconds.
fn capability_retry_delay(fetches: u32) -> Duration {
    let factor = 1u32 << fetches.min(4);
    (CAPABILITIES_RETRY * factor).min(CAPABILITIES_RETRY_MAX)
}
const PERFORM_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a failure message stays visible.
const ERROR_TTL: Duration = Duration::from_secs(4);

/// Performs session actions. Implementations must not panic.
pub trait PowerPort {
    fn capabilities(&self) -> SessionCapabilities;
    fn perform(&mut self, action: SessionAction) -> Result<(), String>;
}

/// [`PowerPort`] backed by the control client. A missing bus or failed query yields
/// all-false capabilities (fail closed); the lock loop asks again later.
pub struct ControlPower {
    client: Option<ControlClient>,
    capabilities: SessionCapabilities,
}

impl ControlPower {
    #[must_use]
    pub fn connect(kind: BusKind) -> Self {
        Self::from_connect(|| ControlClient::connect(kind))
    }

    /// Connects for one action: the capabilities round trip is skipped, since `perform`
    /// needs only the bus.
    #[must_use]
    pub fn connect_for_action(kind: BusKind) -> Self {
        Self {
            client: ControlClient::connect(kind).ok(),
            capabilities: SessionCapabilities::default(),
        }
    }

    /// Builds the port from a fallible connect; a failed connect fails closed.
    #[must_use]
    pub fn from_connect<E>(connect: impl FnOnce() -> Result<ControlClient, E>) -> Self {
        let client = connect().ok();
        let capabilities = client
            .as_ref()
            .and_then(|client| {
                client
                    .call_with_timeout(
                        &ControlRequest::GetSessionCapabilities,
                        CAPABILITIES_TIMEOUT,
                    )
                    .ok()
            })
            .and_then(|reply| match reply {
                ControlResponse::SessionCapabilities(caps) => Some(caps),
                _ => None,
            })
            .unwrap_or_default();
        Self {
            client,
            capabilities,
        }
    }
}

impl PowerPort for ControlPower {
    fn capabilities(&self) -> SessionCapabilities {
        self.capabilities
    }

    fn perform(&mut self, action: SessionAction) -> Result<(), String> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| "control bus unavailable".to_string())?;
        match client.call_with_timeout(&ControlRequest::SessionAction(action), PERFORM_TIMEOUT) {
            Ok(ControlResponse::Unit) => Ok(()),
            Ok(_) => Err("unexpected control reply".to_string()),
            Err(_) => Err("control call failed".to_string()),
        }
    }
}

/// Runs `action` on a fresh worker thread and reports the outcome as
/// [`PowerEvent::Result`]. The UI thread never waits on the control bus. A failed
/// action or a thread that cannot start is reported as an error; the lock stays up.
/// `wake` nudges the lock loop so the result is applied before its next idle tick.
pub fn perform_on_worker(action: SessionAction, events: Sender<PowerEvent>, wake: Waker) {
    let fallback_events = events.clone();
    let fallback_wake = wake.clone();
    let spawned = thread::Builder::new()
        .name("flamewm-lock-power".to_string())
        .spawn(move || {
            let outcome = ControlPower::connect_for_action(BusKind::Session).perform(action);
            // The receiver lives as long as the lock loop; a send error means it is gone.
            let _ = events.send(PowerEvent::Result(outcome));
            let _ = wake.wake();
        });
    if spawned.is_err() {
        let _ = fallback_events.send(PowerEvent::Result(Err(
            "cannot start power action".to_string()
        )));
        let _ = fallback_wake.wake();
    }
}

/// Reads the session capabilities on a worker thread. Until the answer arrives the
/// lock assumes none, so every power action stays disabled (fail closed).
pub fn fetch_capabilities_on_worker(events: Sender<PowerEvent>, wake: Waker) {
    let _ = thread::Builder::new()
        .name("flamewm-lock-caps".to_string())
        .spawn(move || {
            let capabilities = ControlPower::connect(BusKind::Session).capabilities();
            let _ = events.send(PowerEvent::Capabilities(capabilities));
            let _ = wake.wake();
        });
}

/// Power button on the lock screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerButton {
    Sleep,
    Restart,
    Shutdown,
    Other,
}

impl PowerButton {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Sleep => "Sleep",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut Down",
            Self::Other => "Other…",
        }
    }

    /// `Other` is enabled only when it has an entry to show (log out).
    #[must_use]
    pub fn enabled(self, caps: SessionCapabilities) -> bool {
        match self {
            Self::Sleep => caps.suspend,
            Self::Restart => caps.reboot,
            Self::Shutdown => caps.shutdown,
            Self::Other => caps.logout,
        }
    }
}

/// Actions that need a confirmation click first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmable {
    Restart,
    Shutdown,
}

impl Confirmable {
    /// Label of the confirm button.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Restart => "Restart",
            Self::Shutdown => "Shut Down",
        }
    }
}

/// Maps a lock UI action name to the power event it means. Only the power row,
/// the confirm strip, and the Other list use these names; unknown names map to `None`.
#[must_use]
pub fn ui_action(name: &str) -> Option<PowerEvent> {
    match name {
        "lock.power.0" => Some(PowerEvent::Click(POWER_ORDER[0])),
        "lock.power.1" => Some(PowerEvent::Click(POWER_ORDER[1])),
        "lock.power.2" => Some(PowerEvent::Click(POWER_ORDER[2])),
        "lock.power.3" => Some(PowerEvent::Click(POWER_ORDER[3])),
        "lock.confirm" => Some(PowerEvent::Confirm),
        "lock.cancel" => Some(PowerEvent::Cancel),
        "lock.logout" => Some(PowerEvent::ClickLogout),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerState {
    Idle,
    Confirm(Confirmable),
    OtherOpen,
    Busy,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerEvent {
    Capabilities(SessionCapabilities),
    Click(PowerButton),
    Confirm,
    Cancel,
    Escape,
    ClickLogout,
    Tick(Duration),
    Result(Result<(), String>),
}

/// Side effect requested by the reducer. There is deliberately no variant that unlocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Perform(SessionAction),
    /// Query the session capabilities again on a worker thread.
    FetchCapabilities,
}

/// Pure reducer for the power buttons.
#[derive(Debug, Clone)]
pub struct PowerUi {
    capabilities: SessionCapabilities,
    state: PowerState,
    error_age: Duration,
    /// Time since the last capability query was requested or answered.
    capabilities_age: Duration,
    /// Capability queries requested so far; sets the wait before the next one.
    capability_fetches: u32,
}

impl PowerUi {
    #[must_use]
    pub fn new(capabilities: SessionCapabilities) -> Self {
        Self {
            capabilities,
            state: PowerState::Idle,
            error_age: Duration::ZERO,
            capabilities_age: Duration::ZERO,
            capability_fetches: 0,
        }
    }

    #[must_use]
    pub fn state(&self) -> &PowerState {
        &self.state
    }

    pub fn handle(&mut self, event: PowerEvent) -> Effect {
        match event {
            PowerEvent::Capabilities(capabilities) => {
                self.capabilities = capabilities;
                self.capabilities_age = Duration::ZERO;
                Effect::None
            }
            PowerEvent::Click(button) => self.click(button),
            PowerEvent::Confirm => self.confirm(),
            PowerEvent::Cancel | PowerEvent::Escape => {
                if matches!(
                    self.state,
                    PowerState::Confirm(_) | PowerState::OtherOpen | PowerState::Error(_)
                ) {
                    self.set(PowerState::Idle);
                }
                Effect::None
            }
            PowerEvent::ClickLogout => {
                if self.state == PowerState::OtherOpen && self.capabilities.logout {
                    self.set(PowerState::Busy);
                    Effect::Perform(SessionAction::Logout)
                } else {
                    Effect::None
                }
            }
            PowerEvent::Tick(elapsed) => {
                if matches!(self.state, PowerState::Error(_)) {
                    self.error_age += elapsed;
                    if self.error_age >= ERROR_TTL {
                        self.set(PowerState::Idle);
                    }
                }
                self.capabilities_age += elapsed;
                self.retry_capabilities()
            }
            PowerEvent::Result(outcome) => {
                if self.state == PowerState::Busy {
                    self.set(match outcome {
                        Ok(()) => PowerState::Idle,
                        Err(message) => PowerState::Error(message),
                    });
                }
                Effect::None
            }
        }
    }

    fn click(&mut self, button: PowerButton) -> Effect {
        if !matches!(self.state, PowerState::Idle | PowerState::Error(_)) {
            return Effect::None;
        }
        if !button.enabled(self.capabilities) {
            return Effect::None;
        }
        match button {
            PowerButton::Sleep => {
                self.set(PowerState::Busy);
                Effect::Perform(SessionAction::Suspend)
            }
            PowerButton::Restart => {
                self.set(PowerState::Confirm(Confirmable::Restart));
                Effect::None
            }
            PowerButton::Shutdown => {
                self.set(PowerState::Confirm(Confirmable::Shutdown));
                Effect::None
            }
            PowerButton::Other => {
                self.set(PowerState::OtherOpen);
                Effect::None
            }
        }
    }

    fn confirm(&mut self) -> Effect {
        let PowerState::Confirm(action) = self.state else {
            return Effect::None;
        };
        let (action, enabled) = match action {
            Confirmable::Restart => (SessionAction::Reboot, self.capabilities.reboot),
            Confirmable::Shutdown => (SessionAction::Shutdown, self.capabilities.shutdown),
        };
        if enabled {
            self.set(PowerState::Busy);
            Effect::Perform(action)
        } else {
            self.set(PowerState::Idle);
            Effect::None
        }
    }

    /// Asks again while every answer so far was the fail-closed default, once per
    /// [`capability_retry_delay`] of accumulated tick time. Ticks reach the loop only on non-idle
    /// turns, so an idle lock sees the safety-net tick (about every 10 s) and asks then. A session
    /// that really has no capabilities costs one bus call per retry, and the retries back off to
    /// [`CAPABILITIES_RETRY_MAX`]; a transient failure no longer disables the power row for the
    /// whole lock.
    fn retry_capabilities(&mut self) -> Effect {
        if self.capabilities != SessionCapabilities::default()
            || self.capabilities_age < capability_retry_delay(self.capability_fetches)
        {
            return Effect::None;
        }
        self.capabilities_age = Duration::ZERO;
        self.capability_fetches = self.capability_fetches.saturating_add(1);
        Effect::FetchCapabilities
    }

    fn set(&mut self, state: PowerState) {
        self.state = state;
        self.error_age = Duration::ZERO;
    }

    /// What the power row shows: enabled icons, the open confirm strip or list, and any error.
    #[must_use]
    pub fn view(&self) -> PowerView {
        PowerView {
            enabled: POWER_ORDER.map(|button| button.enabled(self.capabilities)),
            confirm: match self.state {
                PowerState::Confirm(action) => Some(action),
                _ => None,
            },
            other_open: self.state == PowerState::OtherOpen,
            message: match &self.state {
                PowerState::Error(m) => m.clone(),
                _ => String::new(),
            },
        }
    }
}

/// Button order of the power row, left to right.
pub const POWER_ORDER: [PowerButton; 4] = [
    PowerButton::Sleep,
    PowerButton::Restart,
    PowerButton::Shutdown,
    PowerButton::Other,
];

/// Projection of [`PowerUi`] for the document layer; compared to skip redundant repaints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerView {
    pub enabled: [bool; 4],
    pub confirm: Option<Confirmable>,
    pub other_open: bool,
    pub message: String,
}

#[cfg(test)]
pub struct FakePower {
    pub capabilities: SessionCapabilities,
    pub calls: Vec<SessionAction>,
    pub result: Result<(), String>,
}

#[cfg(test)]
impl PowerPort for FakePower {
    fn capabilities(&self) -> SessionCapabilities {
        self.capabilities
    }

    fn perform(&mut self, action: SessionAction) -> Result<(), String> {
        self.calls.push(action);
        self.result.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_caps() -> SessionCapabilities {
        SessionCapabilities {
            lock: true,
            logout: true,
            suspend: true,
            hibernate: true,
            reboot: true,
            shutdown: true,
        }
    }

    fn ui(caps: SessionCapabilities) -> PowerUi {
        PowerUi::new(caps)
    }

    #[test]
    fn labels_and_enablement_follow_capabilities() {
        assert_eq!(PowerButton::Sleep.label(), "Sleep");
        assert_eq!(PowerButton::Restart.label(), "Restart");
        assert_eq!(PowerButton::Shutdown.label(), "Shut Down");
        assert_eq!(PowerButton::Other.label(), "Other…");
        let none = SessionCapabilities::default();
        for b in POWER_ORDER {
            assert!(!b.enabled(none));
            assert!(b.enabled(all_caps()));
        }
        let only_logout = SessionCapabilities {
            logout: true,
            ..Default::default()
        };
        assert!(PowerButton::Other.enabled(only_logout));
        assert!(!PowerButton::Sleep.enabled(only_logout));
        assert_eq!(Confirmable::Restart.label(), "Restart");
        assert_eq!(Confirmable::Shutdown.label(), "Shut Down");
    }

    #[test]
    fn sleep_performs_suspend_immediately() {
        let mut p = ui(all_caps());
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::Perform(SessionAction::Suspend)
        );
        assert_eq!(p.state(), &PowerState::Busy);
    }

    #[test]
    fn restart_requires_confirm_then_reboots() {
        let mut p = ui(all_caps());
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Restart)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::Confirm(Confirmable::Restart));
        assert_eq!(
            p.handle(PowerEvent::Confirm),
            Effect::Perform(SessionAction::Reboot)
        );
        assert_eq!(p.state(), &PowerState::Busy);
    }

    #[test]
    fn shutdown_requires_confirm_then_shuts_down() {
        let mut p = ui(all_caps());
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Shutdown)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::Confirm(Confirmable::Shutdown));
        assert_eq!(
            p.handle(PowerEvent::Confirm),
            Effect::Perform(SessionAction::Shutdown)
        );
    }

    #[test]
    fn cancel_and_escape_return_to_idle_without_a_call() {
        for ev in [PowerEvent::Cancel, PowerEvent::Escape] {
            let mut p = ui(all_caps());
            p.handle(PowerEvent::Click(PowerButton::Shutdown));
            assert_eq!(p.handle(ev.clone()), Effect::None);
            assert_eq!(p.state(), &PowerState::Idle);
            assert_eq!(p.handle(PowerEvent::Confirm), Effect::None);
        }
    }

    #[test]
    fn other_opens_list_and_logout_performs_logout() {
        let mut p = ui(all_caps());
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Other)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::OtherOpen);
        assert_eq!(
            p.handle(PowerEvent::ClickLogout),
            Effect::Perform(SessionAction::Logout)
        );
        assert_eq!(p.state(), &PowerState::Busy);
    }

    #[test]
    fn escape_closes_other_list_without_effect() {
        let mut p = ui(all_caps());
        p.handle(PowerEvent::Click(PowerButton::Other));
        assert_eq!(p.handle(PowerEvent::Escape), Effect::None);
        assert_eq!(p.state(), &PowerState::Idle);
        assert_eq!(p.handle(PowerEvent::ClickLogout), Effect::None);
    }

    #[test]
    fn disabled_actions_are_inert() {
        let mut p = ui(SessionCapabilities::default());
        for b in POWER_ORDER {
            assert_eq!(p.handle(PowerEvent::Click(b)), Effect::None);
            assert_eq!(p.state(), &PowerState::Idle);
        }
        let mut no_logout = ui(SessionCapabilities {
            suspend: true,
            ..Default::default()
        });
        no_logout.handle(PowerEvent::Click(PowerButton::Other));
        assert_eq!(no_logout.state(), &PowerState::Idle);
        assert_eq!(no_logout.handle(PowerEvent::ClickLogout), Effect::None);
    }

    #[test]
    fn restart_without_capability_never_confirms() {
        let mut p = ui(SessionCapabilities {
            shutdown: true,
            ..Default::default()
        });
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Restart)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::Idle);
    }

    #[test]
    fn busy_ignores_further_clicks_and_confirms() {
        let mut p = ui(all_caps());
        p.handle(PowerEvent::Click(PowerButton::Sleep));
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Other)),
            Effect::None
        );
        assert_eq!(p.handle(PowerEvent::ClickLogout), Effect::None);
        assert_eq!(p.handle(PowerEvent::Escape), Effect::None);
        assert_eq!(p.state(), &PowerState::Busy);
    }

    #[test]
    fn result_ok_idle_err_message_and_stale_result_ignored() {
        let mut ok = ui(all_caps());
        ok.handle(PowerEvent::Click(PowerButton::Sleep));
        assert_eq!(ok.handle(PowerEvent::Result(Ok(()))), Effect::None);
        assert_eq!(ok.state(), &PowerState::Idle);

        let mut err = ui(all_caps());
        err.handle(PowerEvent::Click(PowerButton::Sleep));
        err.handle(PowerEvent::Result(Err("nope".into())));
        assert_eq!(err.state(), &PowerState::Error("nope".into()));

        let mut late = ui(all_caps());
        late.handle(PowerEvent::Result(Err("late".into())));
        assert_eq!(late.state(), &PowerState::Idle);
    }

    #[test]
    fn error_auto_clears_after_four_seconds_of_ticks() {
        let mut p = ui(all_caps());
        p.handle(PowerEvent::Click(PowerButton::Sleep));
        p.handle(PowerEvent::Result(Err("boom".into())));
        p.handle(PowerEvent::Tick(Duration::from_secs(3)));
        assert_eq!(p.state(), &PowerState::Error("boom".into()));
        p.handle(PowerEvent::Tick(Duration::from_millis(999)));
        assert_eq!(p.state(), &PowerState::Error("boom".into()));
        p.handle(PowerEvent::Tick(Duration::from_millis(1)));
        assert_eq!(p.state(), &PowerState::Idle);
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(10))),
            Effect::None
        );
    }

    #[test]
    fn error_can_be_dismissed_and_new_click_starts_fresh() {
        let mut p = ui(all_caps());
        p.handle(PowerEvent::Click(PowerButton::Sleep));
        p.handle(PowerEvent::Result(Err("boom".into())));
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::Perform(SessionAction::Suspend)
        );
        assert_eq!(p.state(), &PowerState::Busy);
    }

    #[test]
    fn fake_power_records_calls_through_port() {
        let mut fake = FakePower {
            capabilities: all_caps(),
            calls: Vec::new(),
            result: Ok(()),
        };
        assert_eq!(fake.capabilities(), all_caps());
        assert_eq!(fake.perform(SessionAction::Reboot), Ok(()));
        assert_eq!(fake.calls, vec![SessionAction::Reboot]);
    }

    #[test]
    fn capabilities_event_replaces_the_fail_closed_default() {
        let mut p = PowerUi::new(SessionCapabilities::default());
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::None
        );
        assert_eq!(p.handle(PowerEvent::Capabilities(all_caps())), Effect::None);
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::Perform(SessionAction::Suspend)
        );
    }

    #[test]
    fn view_marks_disabled_buttons_and_open_strips() {
        let mut p = ui(SessionCapabilities {
            reboot: true,
            ..Default::default()
        });
        let idle = p.view();
        assert_eq!(idle.enabled, [false, true, false, false]);
        assert_eq!(idle.confirm, None);
        assert!(!idle.other_open && idle.message.is_empty());
        p.handle(PowerEvent::Click(PowerButton::Restart));
        assert_eq!(p.view().confirm, Some(Confirmable::Restart));
        p.handle(PowerEvent::Cancel);
        p.handle(PowerEvent::Result(Err("bus down".into())));
        assert_eq!(p.view().message, "");
        p.handle(PowerEvent::Click(PowerButton::Restart));
        p.handle(PowerEvent::Confirm);
        p.handle(PowerEvent::Result(Err("bus down".into())));
        assert_eq!(p.view().message, "bus down");
    }

    #[test]
    fn ui_actions_map_to_power_events_and_unknown_names_do_nothing() {
        assert_eq!(
            ui_action("lock.power.2"),
            Some(PowerEvent::Click(PowerButton::Shutdown))
        );
        assert_eq!(ui_action("lock.confirm"), Some(PowerEvent::Confirm));
        assert_eq!(ui_action("lock.cancel"), Some(PowerEvent::Cancel));
        assert_eq!(ui_action("lock.logout"), Some(PowerEvent::ClickLogout));
        assert_eq!(ui_action("lock.switch-user"), None);
        assert_eq!(ui_action("lock.power.4"), None);
    }

    #[test]
    fn control_power_fails_closed_when_bus_cannot_connect() {
        let mut port = ControlPower::from_connect(|| Err::<ControlClient, _>("no bus"));
        assert_eq!(port.capabilities(), SessionCapabilities::default());
        assert_eq!(
            port.perform(SessionAction::Suspend),
            Err("control bus unavailable".into())
        );
    }

    #[test]
    fn later_capabilities_answer_enables_sleep_after_all_false_start() {
        let mut p = PowerUi::new(SessionCapabilities::default());
        assert_eq!(
            p.handle(PowerEvent::Capabilities(SessionCapabilities::default())),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::None
        );
        let suspend_only = SessionCapabilities {
            suspend: true,
            ..Default::default()
        };
        assert_eq!(
            p.handle(PowerEvent::Capabilities(suspend_only)),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::Perform(SessionAction::Suspend)
        );
    }

    #[test]
    fn all_false_capabilities_are_requested_again_on_a_bounded_interval() {
        let mut p = PowerUi::new(SessionCapabilities::default());
        // The startup query is still in flight: no second query before the interval.
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(1))),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(1))),
            Effect::FetchCapabilities
        );
        // A click inside the same interval does not query again.
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Sleep)),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(1))),
            Effect::None
        );
        // A still-false answer restarts the interval, which has doubled since the first query.
        assert_eq!(
            p.handle(PowerEvent::Capabilities(SessionCapabilities::default())),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(2))),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(2))),
            Effect::FetchCapabilities
        );
    }

    #[test]
    fn capability_retries_back_off_to_a_cap() {
        assert_eq!(capability_retry_delay(0), Duration::from_secs(2));
        assert_eq!(capability_retry_delay(1), Duration::from_secs(4));
        assert_eq!(capability_retry_delay(3), Duration::from_secs(16));
        assert_eq!(capability_retry_delay(4), CAPABILITIES_RETRY_MAX);
        assert_eq!(capability_retry_delay(u32::MAX), CAPABILITIES_RETRY_MAX);
    }

    #[test]
    fn tick_queries_capabilities_and_a_disabled_click_does_not() {
        let mut p = PowerUi::new(SessionCapabilities::default());
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(5))),
            Effect::FetchCapabilities
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Shutdown)),
            Effect::None
        );
        // The second query waits twice as long as the first.
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(2))),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(2))),
            Effect::FetchCapabilities
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Shutdown)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::Idle);
    }

    #[test]
    fn known_capabilities_are_never_requested_again() {
        let mut p = ui(SessionCapabilities {
            suspend: true,
            ..Default::default()
        });
        assert_eq!(
            p.handle(PowerEvent::Tick(Duration::from_secs(60))),
            Effect::None
        );
        assert_eq!(
            p.handle(PowerEvent::Click(PowerButton::Restart)),
            Effect::None
        );
        assert_eq!(p.state(), &PowerState::Idle);
    }
}
