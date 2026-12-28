//! Event-driven, conservative observation of external resource policy owners.

use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::{Message, MessageType};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, MessageDisposition};
use flamewm_integrations_core::dispatcher::MAX_DISPATCH_PER_TURN;

use crate::power_profiles::{PROFILE_INTERFACE, PROFILE_PATH, PROFILE_SERVICES};
use crate::sender_pin::{name_owner_change, owner_match_rule};

const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const UNIT: &str = "ananicy-cpp.service";
const NAMES: [&str; 5] = [
    "com.feralinteractive.GameMode",
    "com.system76.Scheduler",
    SYSTEMD,
    PROFILE_SERVICES[0],
    PROFILE_SERVICES[1],
];

/// The bus on which an observation or message originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictBus {
    /// The session bus.
    Session,
    /// The system bus.
    System,
}

/// The external policy provider or an unavailable observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictOwner {
    /// Feral `GameMode` is running.
    Feral,
    /// System76 Scheduler is running.
    System76,
    /// The Ananicy-cpp system unit is active.
    Ananicy,
    /// A power-profiles-daemon hold exists.
    PowerProfiles,
}

/// Stable, data-independent explanation of a conflict decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    /// The relevant observations are clear.
    Clear,
    /// A daemon is present, but its target-specific policy is not known.
    DaemonPresent,
    /// An active profile hold prevents competing profile changes.
    ProfileHeld,
    /// The relevant observation is unavailable or incomplete.
    Unknown,
}

/// A policy decision; coexistence permits only independently verified separate properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictStatus {
    /// No observed conflict.
    None(ConflictReason),
    /// An external owner exists; do not write its property class.
    Coexist(ConflictOwner, ConflictReason),
    /// The requested property must not be written.
    Yield(ConflictOwner, ConflictReason),
}

/// The property class being considered for a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyClass {
    /// Cgroup weights.
    Weight,
    /// Scheduler properties such as priority, affinity or cgroup placement.
    Scheduler,
    /// The system power profile.
    PowerProfile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observation {
    Unknown,
    Absent,
    Present,
}

#[derive(Clone, Copy)]
enum Stage {
    Owner,
    Unit,
    Property,
}

#[derive(Clone, Copy)]
struct Probe {
    observation: Observation,
    pending: Option<(u32, Stage)>,
    dirty: bool,
}

impl Probe {
    const fn new() -> Self {
        Self {
            observation: Observation::Unknown,
            pending: None,
            dirty: false,
        }
    }
}

/// Bounded per-provider observations; the caller owns both bus pumps and event subscriptions.
pub struct ResourceConflicts {
    probes: [Probe; 5],
}

impl Default for ResourceConflicts {
    fn default() -> Self {
        Self {
            probes: [Probe::new(); 5],
        }
    }
}

impl ResourceConflicts {
    /// Re-probes every owner on `bus`: at startup and on each backstop tick. Pass `None` on disconnection.
    pub fn refresh(&mut self, bus: ConflictBus, pump: Option<&BusPump>) {
        for (index, probe) in self.probes.iter_mut().enumerate() {
            if probe_bus(index) != bus {
                continue;
            }
            probe.observation = Observation::Unknown;
            if pump.is_none() {
                probe.pending = None;
                probe.dirty = false;
                continue;
            }
            if probe.pending.is_some() {
                probe.dirty = true;
            } else if let Some(pump) = pump {
                probe.pending = send_owner(pump, NAMES[index]).map(|serial| (serial, Stage::Owner));
            }
        }
    }

    /// Applies one owner signal or reactor reply and queues a bounded follow-up when needed.
    pub fn on_message(&mut self, bus: ConflictBus, pump: &BusPump, message: &Message) -> bool {
        if message.msg_type() == MessageType::Signal {
            return self.on_owner_signal(bus, pump, message);
        }
        if !matches!(
            message.msg_type(),
            MessageType::MethodReturn | MessageType::Error
        ) {
            return false;
        }
        let Some(serial) = message.get_reply_serial() else {
            return false;
        };
        let Some(index) = self.probes.iter().enumerate().find_map(|(index, probe)| {
            (probe_bus(index) == bus && probe.pending.is_some_and(|(id, _)| id == serial))
                .then_some(index)
        }) else {
            return false;
        };
        let probe = &mut self.probes[index];
        let Some((_, stage)) = probe.pending.take() else {
            return false;
        };
        if probe.dirty {
            probe.dirty = false;
            probe.pending = send_owner(pump, NAMES[index]).map(|id| (id, Stage::Owner));
            return true;
        }
        if message.msg_type() == MessageType::Error {
            probe.observation = Observation::Unknown;
            return true;
        }
        let items = message.get_items();
        match stage {
            Stage::Owner => match items.as_slice() {
                [MessageItem::Bool(false)] if index != 2 => probe.observation = Observation::Absent,
                [MessageItem::Bool(true)] if index < 2 => probe.observation = Observation::Present,
                [MessageItem::Bool(true)] if index == 2 => {
                    probe.pending = send_call(
                        pump,
                        SYSTEMD,
                        SYSTEMD_PATH,
                        "org.freedesktop.systemd1.Manager",
                        "GetUnit",
                        &[UNIT],
                    )
                    .map(|id| (id, Stage::Unit));
                }
                [MessageItem::Bool(true)] => {
                    probe.pending = send_call(
                        pump,
                        NAMES[index],
                        PROFILE_PATH,
                        PROPERTIES,
                        "Get",
                        &[PROFILE_INTERFACE, "ActiveProfileHolds"],
                    )
                    .map(|id| (id, Stage::Property));
                }
                _ => {}
            },
            Stage::Unit => {
                if let [MessageItem::ObjectPath(path)] = items.as_slice() {
                    probe.pending = send_call(
                        pump,
                        SYSTEMD,
                        path,
                        PROPERTIES,
                        "Get",
                        &["org.freedesktop.systemd1.Unit", "ActiveState"],
                    )
                    .map(|id| (id, Stage::Property));
                }
            }
            Stage::Property => {
                if let [MessageItem::Variant(value)] = items.as_slice() {
                    probe.observation = if index == 2 {
                        match value.as_ref() {
                            MessageItem::Str(state) if state == "active" => Observation::Present,
                            MessageItem::Str(state) if state == "inactive" || state == "failed" => {
                                Observation::Absent
                            }
                            _ => Observation::Unknown,
                        }
                    } else {
                        match value.as_ref() {
                            MessageItem::Array(holds) if holds.signature() == "aa{sv}" => {
                                if holds.is_empty() {
                                    Observation::Absent
                                } else {
                                    Observation::Present
                                }
                            }
                            _ => Observation::Unknown,
                        }
                    };
                }
            }
        }
        true
    }

    /// Applies a daemon `NameOwnerChanged` for a watched owner on `bus`. Returns `false` when the
    /// signal names no owner on that bus.
    fn on_owner_signal(&mut self, bus: ConflictBus, pump: &BusPump, message: &Message) -> bool {
        for (index, name) in NAMES.iter().enumerate() {
            if probe_bus(index) != bus {
                continue;
            }
            let Some(lost) = name_owner_change(message, name) else {
                continue;
            };
            if self.apply_owner_change(index, lost) {
                self.probes[index].pending =
                    send_owner(pump, name).map(|serial| (serial, Stage::Owner));
            }
            return true;
        }
        false
    }

    /// Records one owner change. The probe in flight described the owner before the change, so its
    /// answer is discarded. Returns whether the owner must be probed again.
    fn apply_owner_change(&mut self, index: usize, lost: bool) -> bool {
        let probe = &mut self.probes[index];
        probe.pending = None;
        probe.dirty = false;
        probe.observation = owner_change_observation(index, lost);
        !lost
    }

    /// Returns a conservative decision for the requested property class.
    #[must_use]
    pub fn status(&self, class: PropertyClass) -> ConflictStatus {
        let range = if class == PropertyClass::PowerProfile {
            3..5
        } else {
            0..3
        };
        for index in range.clone() {
            if self.probes[index].observation == Observation::Present {
                let owner = owner(index);
                return ConflictStatus::Yield(
                    owner,
                    if class == PropertyClass::PowerProfile {
                        ConflictReason::ProfileHeld
                    } else {
                        ConflictReason::DaemonPresent
                    },
                );
            }
        }
        for index in range {
            if self.probes[index].observation == Observation::Unknown {
                return ConflictStatus::Yield(owner(index), ConflictReason::Unknown);
            }
        }
        ConflictStatus::None(ConflictReason::Clear)
    }
}

fn owner(index: usize) -> ConflictOwner {
    match index {
        0 => ConflictOwner::Feral,
        1 => ConflictOwner::System76,
        2 => ConflictOwner::Ananicy,
        _ => ConflictOwner::PowerProfiles,
    }
}

fn probe_bus(index: usize) -> ConflictBus {
    if index == 0 {
        ConflictBus::Session
    } else {
        ConflictBus::System
    }
}

/// Observation that follows an owner change. A gained owner is unknown until probed again. A lost
/// owner means its daemon is gone, except for the system manager: its absence leaves the unit state
/// unknown, so that stays conservative.
#[must_use]
fn owner_change_observation(index: usize, lost: bool) -> Observation {
    match (lost, index) {
        (false, _) | (true, 2) => Observation::Unknown,
        (true, _) => Observation::Absent,
    }
}

/// Whether the backstop tick is due. An unarmed tick is due at once.
#[must_use]
fn backstop_due(next: Option<Instant>, now: Instant) -> bool {
    next.is_none_or(|at| now >= at)
}

/// Asks the bus daemon to report `NameOwnerChanged` for each owner carried by `bus`. The replies are
/// not tracked: when a request fails, the backstop tick still finds the owner.
fn subscribe(bus: ConflictBus, pump: &BusPump) {
    for (index, name) in NAMES.iter().enumerate() {
        if probe_bus(index) == bus {
            let rule = owner_match_rule(name);
            let _ = send_call(pump, DBUS, DBUS_PATH, DBUS, "AddMatch", &[rule.as_str()]);
        }
    }
}

fn send_owner(pump: &BusPump, name: &str) -> Option<u32> {
    send_call(pump, DBUS, DBUS_PATH, DBUS, "NameHasOwner", &[name])
}

fn send_call(
    pump: &BusPump,
    service: &str,
    path: &str,
    interface: &str,
    member: &str,
    args: &[&str],
) -> Option<u32> {
    let mut call = Message::new_method_call(service, path, interface, member).ok()?;
    call.set_auto_start(false);
    let items: Vec<_> = args
        .iter()
        .map(|arg| MessageItem::Str((*arg).to_owned()))
        .collect();
    call.append_items(&items);
    pump.send(call).ok()
}

/// Re-probes every owner at this interval. Owner appearance and loss arrive as `NameOwnerChanged`;
/// this backstop covers only what no signal reports: unit state and power-profile holds.
const BACKSTOP_PERIOD: Duration = Duration::from_secs(30);

/// Runner-thread owner of the session and system pumps that feed [`ResourceConflicts`].
/// `BusPump` is confined to the thread that connects it, so it sits beside the runner rather than
/// inside the `Send` facts source.
pub struct ConflictFeed {
    session: Option<BusPump>,
    system: Option<BusPump>,
    next_backstop: Option<Instant>,
    /// Set when the last drain stopped at its dispatch bound with messages possibly still queued.
    backlog: bool,
}

impl ConflictFeed {
    /// Connects both buses once and subscribes to owner changes on each. An absent bus leaves its
    /// probes `Unknown`, which fails closed.
    #[must_use]
    pub fn connect() -> Self {
        let session = BusPump::connect(BusKind::Session).ok();
        let system = BusPump::connect(BusKind::System).ok();
        if let Some(pump) = session.as_ref() {
            subscribe(ConflictBus::Session, pump);
        }
        if let Some(pump) = system.as_ref() {
            subscribe(ConflictBus::System, pump);
        }
        Self {
            session,
            system,
            next_backstop: None,
            backlog: false,
        }
    }

    /// Drains pending replies and owner signals from both buses. Re-probes every owner on the
    /// backstop tick.
    pub fn turn(&mut self, conflicts: &mut ResourceConflicts, now: Instant) {
        if backstop_due(self.next_backstop, now) {
            conflicts.refresh(ConflictBus::Session, self.session.as_ref());
            conflicts.refresh(ConflictBus::System, self.system.as_ref());
            self.next_backstop = Some(now + BACKSTOP_PERIOD);
        }
        let session = drain(ConflictBus::Session, &mut self.session, conflicts);
        let system = drain(ConflictBus::System, &mut self.system, conflicts);
        self.backlog = session || system;
    }

    /// Instant at which the feed needs a turn even without bus readiness: now while a drain left
    /// messages queued, otherwise the next backstop tick.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if self.backlog {
            Some(now)
        } else {
            self.next_backstop
        }
    }

    /// Descriptors whose readiness means a bus has replies or signals to drain. A pump the bus has
    /// closed yields no watch; the next drain drops it.
    #[must_use]
    pub fn watches(&self) -> Vec<BusWatch> {
        self.session
            .iter()
            .chain(self.system.iter())
            .filter_map(|pump| pump.watch().ok())
            .collect()
    }
}

/// Feeds one bus's replies and signals into the observations. Returns whether the dispatch bound
/// stopped the drain. A failed or disconnected pump is dropped and its probes return to `Unknown`, so
/// a lost bus can only make the decision more conservative.
fn drain(bus: ConflictBus, slot: &mut Option<BusPump>, conflicts: &mut ResourceConflicts) -> bool {
    let Some(pump) = slot.as_ref() else {
        return false;
    };
    let outcome = pump.on_ready(|message| {
        if conflicts.on_message(bus, pump, message) {
            MessageDisposition::Handled
        } else {
            MessageDisposition::Unhandled
        }
    });
    let saturated = matches!(outcome, Ok(visited) if visited >= MAX_DISPATCH_PER_TURN);
    if outcome.is_err() || !pump.is_connected() {
        *slot = None;
        conflicts.refresh(bus, None);
        return false;
    }
    saturated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_buses_leave_every_probe_unknown() {
        let mut feed = ConflictFeed {
            session: None,
            system: None,
            next_backstop: None,
            backlog: false,
        };
        let mut conflicts = ResourceConflicts::default();
        feed.turn(&mut conflicts, Instant::now());
        assert_eq!(
            conflicts.status(PropertyClass::Weight),
            ConflictStatus::Yield(ConflictOwner::Feral, ConflictReason::Unknown)
        );
        assert_eq!(
            conflicts.status(PropertyClass::PowerProfile),
            ConflictStatus::Yield(ConflictOwner::PowerProfiles, ConflictReason::Unknown)
        );
    }

    #[test]
    fn owner_loss_is_absent_except_for_the_system_manager() {
        assert_eq!(owner_change_observation(0, true), Observation::Absent);
        assert_eq!(owner_change_observation(1, true), Observation::Absent);
        assert_eq!(owner_change_observation(3, true), Observation::Absent);
        assert_eq!(owner_change_observation(4, true), Observation::Absent);
        assert_eq!(owner_change_observation(2, true), Observation::Unknown);
    }

    #[test]
    fn owner_gain_is_unknown_and_must_be_probed() {
        for index in 0..NAMES.len() {
            assert_eq!(owner_change_observation(index, false), Observation::Unknown);
        }
        let mut conflicts = ResourceConflicts::default();
        assert!(conflicts.apply_owner_change(3, false));
        assert_eq!(conflicts.probes[3].observation, Observation::Unknown);
    }

    #[test]
    fn owner_loss_needs_no_probe_and_cancels_the_probe_in_flight() {
        let mut conflicts = ResourceConflicts::default();
        conflicts.probes[0].observation = Observation::Present;
        conflicts.probes[0].pending = Some((7, Stage::Property));
        conflicts.probes[0].dirty = true;
        assert!(!conflicts.apply_owner_change(0, true));
        assert_eq!(conflicts.probes[0].observation, Observation::Absent);
        assert!(conflicts.probes[0].pending.is_none());
        assert!(!conflicts.probes[0].dirty);
        assert_eq!(
            conflicts.status(PropertyClass::Weight),
            ConflictStatus::Yield(ConflictOwner::System76, ConflictReason::Unknown)
        );
    }

    #[test]
    fn backstop_is_due_when_unarmed_and_at_its_instant() {
        let now = Instant::now();
        assert!(backstop_due(None, now));
        assert!(!backstop_due(Some(now + Duration::from_secs(1)), now));
        assert!(backstop_due(Some(now), now));
        assert!(backstop_due(Some(now), now + Duration::from_secs(1)));
    }

    #[test]
    fn owner_rules_cover_every_watched_name_once() {
        let rules: Vec<String> = NAMES.iter().map(|name| owner_match_rule(name)).collect();
        for (index, rule) in rules.iter().enumerate() {
            assert!(rule.contains(&format!("arg0='{}'", NAMES[index])));
            assert_eq!(rules.iter().filter(|other| *other == rule).count(), 1);
        }
    }
}
