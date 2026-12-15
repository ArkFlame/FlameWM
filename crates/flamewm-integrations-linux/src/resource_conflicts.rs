//! Event-driven, conservative observation of external resource policy owners.

use dbus::arg::messageitem::MessageItem;
use dbus::{Message, MessageType};
use flamewm_dbus_reactor::BusPump;

use crate::power_profiles::{PROFILE_INTERFACE, PROFILE_PATH, PROFILE_SERVICES};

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

#[derive(Clone, Copy, PartialEq, Eq)]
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
    /// Refresh at startup and on owner, unit or hold changes; pass `None` on disconnection.
    pub fn refresh(&mut self, bus: ConflictBus, pump: Option<&BusPump>) {
        for index in 0..self.probes.len() {
            if probe_bus(index) != bus {
                continue;
            }
            let probe = &mut self.probes[index];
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

    /// Applies one reactor reply and queues a bounded follow-up when needed.
    pub fn on_message(&mut self, bus: ConflictBus, pump: &BusPump, message: &Message) -> bool {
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
