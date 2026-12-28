//! `net.hadess.PowerProfiles` facade on the system bus, with `org.freedesktop.UPower.PowerProfiles`
//! as the fallback service name.
//!
//! Event-driven: `PropertiesChanged` drives updates and `refresh` performs one `GetAll` (on open).
//! There is no polling timer. When neither service answers the snapshot stays unavailable and the
//! tile must stay hidden.

use std::time::{Duration, Instant};

use dbus::arg::messageitem::{MessageItem, MessageItemDict};
use dbus::{Message, MessageType};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, DormantWatch, MessageDisposition};

use crate::mpris::retry_delay;

/// Service names probed in order; the first that answers `GetAll` owns the profile state.
pub const PROFILE_SERVICES: [&str; 2] = [
    "net.hadess.PowerProfiles",
    "org.freedesktop.UPower.PowerProfiles",
];
pub const PROFILE_PATH: &str = "/net/hadess/PowerProfiles";
pub const PROFILE_INTERFACE: &str = "net.hadess.PowerProfiles";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";
const GET_ALL: &str = "GetAll";
const SET: &str = "Set";
const ACTIVE_PROFILE: &str = "ActiveProfile";
const PROFILES: &str = "Profiles";
const PROFILE_KEY: &str = "Profile";
/// A `GetAll` reply that takes longer than this is treated as lost: the pending
/// serial is dropped so the next refresh burst can re-read instead of wedging.
const GET_ALL_TIMEOUT: Duration = Duration::from_secs(5);
/// A `Set` reply that takes longer than this is treated as lost: the in-flight
/// write is released so a queued set can proceed and a later set is not blocked.
const SET_TIMEOUT: Duration = Duration::from_secs(5);

pub use flamewm_api::system::{PowerProfile, PowerProfilesSnapshot};

/// Unwraps nested `v` variants so payloads parse regardless of how a service wrapped them.
fn unwrap_variant(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(value) => unwrap_variant(value),
        item => item,
    }
}

/// Reads one `{sv}` value by key, unwrapping variants.
fn dict_value<'a>(dict: &'a MessageItemDict, key: &str) -> Option<&'a MessageItem> {
    dict.iter().find_map(|(k, v)| match k {
        MessageItem::Str(name) if name == key => Some(unwrap_variant(v)),
        _ => None,
    })
}

/// Parses the `ActiveProfile` string. Unknown or non-string values yield `None`.
#[must_use]
pub fn parse_active_profile(item: &MessageItem) -> Option<PowerProfile> {
    match unwrap_variant(item) {
        MessageItem::Str(name) => PowerProfile::from_wire(name),
        _ => None,
    }
}

/// Parses the `Profiles` property (`aa{sv}`; each entry carries a `Profile` string). Malformed
/// entries and unknown names are skipped; duplicates keep their first position.
#[must_use]
pub fn parse_profiles(item: &MessageItem) -> Vec<PowerProfile> {
    let Ok(entries) = <&Vec<MessageItem>>::try_from(unwrap_variant(item)) else {
        return Vec::new();
    };
    let mut profiles = Vec::new();
    for entry in entries {
        let MessageItem::Dict(dict) = unwrap_variant(entry) else {
            continue;
        };
        let Some(MessageItem::Str(name)) = dict_value(dict, PROFILE_KEY) else {
            continue;
        };
        if let Some(profile) = PowerProfile::from_wire(name)
            && !profiles.contains(&profile)
        {
            profiles.push(profile);
        }
    }
    profiles
}

/// Serialises the `Set(interface, property, variant)` arguments for `ActiveProfile`.
#[must_use]
pub fn set_active_profile_items(profile: PowerProfile) -> [MessageItem; 3] {
    [
        MessageItem::Str(PROFILE_INTERFACE.to_owned()),
        MessageItem::Str(ACTIVE_PROFILE.to_owned()),
        MessageItem::Variant(Box::new(MessageItem::Str(profile.wire().to_owned()))),
    ]
}

/// Applies one `{sv}` property dict (from `GetAll` or `PropertiesChanged`) to the snapshot.
/// Returns whether any recognised property was present.
pub fn apply_property_dict(snapshot: &mut PowerProfilesSnapshot, dict: &MessageItemDict) -> bool {
    let mut recognised = false;
    if let Some(item) = dict_value(dict, ACTIVE_PROFILE) {
        snapshot.active = parse_active_profile(item);
        recognised = true;
    }
    if let Some(item) = dict_value(dict, PROFILES) {
        snapshot.profiles = parse_profiles(item);
        recognised = true;
    }
    recognised
}

/// Extracts the changed-properties dict from `PropertiesChanged(iface, changed{sv}, invalidated)`.
/// Only this interface's changes count.
#[must_use]
pub fn changed_properties(items: &[MessageItem]) -> Option<&MessageItemDict> {
    match items {
        [MessageItem::Str(interface), MessageItem::Dict(dict), ..]
            if interface == PROFILE_INTERFACE =>
        {
            Some(dict)
        }
        _ => None,
    }
}

/// Decides the next service to try after a failed `GetAll`. `None` means every name was absent.
#[must_use]
pub const fn next_service(index: usize) -> Option<usize> {
    if index + 1 < PROFILE_SERVICES.len() {
        Some(index + 1)
    } else {
        None
    }
}

enum Event {
    Reply {
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    },
    Changed {
        items: Vec<MessageItem>,
    },
    /// `NameOwnerChanged` for a profile service: `new_owner` empty means the
    /// daemon went away, non-empty means it (re)appeared on the bus.
    OwnerChanged {
        name: String,
        new_owner: String,
    },
}

/// Single owner of the `GetAll` request lifecycle.
///
/// Replaces `pending_get_all` with explicit states. `Ready` means a read is
/// wanted but not sent; `Pending` also records a refresh that arrived while the
/// read was outstanding, so a reply can never swallow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestState {
    /// Nothing in flight and nothing wanted.
    Idle,
    /// A read is wanted; the next `flush_refresh` sends it.
    Ready,
    /// A `GetAll` is in flight.
    Pending {
        serial: u32,
        generation: u64,
        since: Instant,
        /// A refresh request arrived while this read was outstanding.
        refresh_after: bool,
    },
}

impl RequestState {
    /// Records a refresh request without dropping an in-flight read.
    fn request_refresh(&mut self) {
        *self = match *self {
            Self::Idle | Self::Ready => Self::Ready,
            Self::Pending {
                serial,
                generation,
                since,
                ..
            } => Self::Pending {
                serial,
                generation,
                since,
                refresh_after: true,
            },
        };
    }

    /// Releases the in-flight slot, keeping any queued refresh intent.
    fn settle(&mut self) {
        *self = match *self {
            Self::Pending {
                refresh_after: true,
                ..
            } => Self::Ready,
            Self::Pending { .. } => Self::Idle,
            state => state,
        };
    }

    /// Whether `serial` is the reply the in-flight read waits for.
    fn is_pending_for(self, serial: u32) -> bool {
        matches!(self, Self::Pending { serial: pending, .. } if pending == serial)
    }

    /// Generation captured when the in-flight read was sent.
    fn pending_generation(self) -> Option<u64> {
        match self {
            Self::Pending { generation, .. } => Some(generation),
            Self::Idle | Self::Ready => None,
        }
    }
}

/// Single owner of the `Set(ActiveProfile)` write lifecycle.
///
/// Kept separate from [`RequestState`]: a read and a write may be in flight at
/// the same time and settle independently. `queued` keeps only the last profile
/// requested while a write is outstanding (last-wins), so a burst never grows
/// the in-flight set beyond one write plus one queued intent. The published
/// active profile is never updated from here; only a reply or signal changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteState {
    /// Nothing in flight.
    Idle,
    /// A `Set` is in flight.
    Pending {
        serial: u32,
        generation: u64,
        since: Instant,
        /// The last profile requested while this write was outstanding.
        queued: Option<PowerProfile>,
    },
}

impl WriteState {
    /// Records a requested profile. Returns it when nothing is in flight, so the
    /// caller sends it now; otherwise it replaces the queued intent (last-wins).
    fn request(&mut self, profile: PowerProfile) -> Option<PowerProfile> {
        match self {
            Self::Idle => Some(profile),
            Self::Pending { queued, .. } => {
                *queued = Some(profile);
                None
            }
        }
    }

    /// Releases the in-flight slot and returns the queued profile, if any.
    fn settle(&mut self) -> Option<PowerProfile> {
        let queued = match *self {
            Self::Pending { queued, .. } => queued,
            Self::Idle => None,
        };
        *self = Self::Idle;
        queued
    }

    /// Whether `serial` is the reply the in-flight write waits for.
    fn is_pending_for(self, serial: u32) -> bool {
        matches!(self, Self::Pending { serial: pending, .. } if pending == serial)
    }

    /// Generation captured when the in-flight write was sent.
    fn pending_generation(self) -> Option<u64> {
        match self {
            Self::Pending { generation, .. } => Some(generation),
            Self::Idle => None,
        }
    }
}

/// Fail-soft profile facade on the system bus. Read via `refresh`; write via `set_active`.
pub struct PowerProfilesProvider {
    pump: Option<BusPump>,
    dormant: DormantWatch,
    service: usize,
    request: RequestState,
    generation: u64,
    write: WriteState,
    snapshot: PowerProfilesSnapshot,
    /// Bumped only when the published snapshot content changes. Read via [`Self::revision`].
    revision: u64,
    started: bool,
    /// Failed system-bus connects since the last success; drives the backoff.
    failures: u32,
    /// Next reconnect attempt, armed only while `started` and the bus is absent.
    retry_at: Option<Instant>,
}

impl PowerProfilesProvider {
    /// An unreachable system bus degrades to an unavailable snapshot; only socketpair failure errors.
    /// A missing bus is retried from `start()` on the bounded backoff in [`Self::retry_if_due`].
    pub fn connect() -> FlameResult<Self> {
        let dormant = DormantWatch::new()?;
        let pump = BusPump::connect(BusKind::System).ok();
        let failures = u32::from(pump.is_none());
        Ok(Self {
            pump,
            dormant,
            service: 0,
            request: RequestState::Idle,
            generation: 0,
            write: WriteState::Idle,
            snapshot: PowerProfilesSnapshot::default(),
            revision: 0,
            started: false,
            failures,
            retry_at: None,
        })
    }

    /// Subscribes to `PropertiesChanged` for both service names and requests one read. Offline,
    /// it arms the first reconnect instead of giving up for the rest of the session.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        if self.pump.is_none() {
            // `connect()` already counted the failed attempt; the first retry waits one floor.
            self.retry_at = Some(Instant::now() + retry_delay(self.failures.max(1)));
            return;
        }
        if self.subscribe() {
            self.refresh();
        } else {
            // A bus that refuses the match rules delivers no signals: drop it and retry on the
            // backoff, as `try_connect` does, instead of watching a dead connection forever.
            self.pump = None;
            self.write = WriteState::Idle;
            self.schedule_retry(Instant::now());
        }
    }

    /// Stops publication: the profile list is withdrawn so the tile hides and writes are refused,
    /// and the generation moves on so no in-flight reply can repopulate it. The bus connection is
    /// kept for a later `start`.
    pub fn stop(&mut self) {
        self.started = false;
        self.request = RequestState::Idle;
        self.write = WriteState::Idle;
        self.retry_at = None;
        self.failures = 0;
        self.generation = self.generation.wrapping_add(1);
        self.replace_snapshot(PowerProfilesSnapshot::default());
    }

    /// Adds the `PropertiesChanged` match for every service name. `false` when the bus refused it.
    fn subscribe(&mut self) -> bool {
        let Some(pump) = self.pump.as_ref() else {
            return false;
        };
        for service in PROFILE_SERVICES {
            let rule = format!(
                "type='signal',sender='{service}',interface='{PROPERTIES_INTERFACE}',path='{PROFILE_PATH}',member='{PROPERTIES_CHANGED}'"
            );
            let Ok(add_match) = Message::new_method_call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "AddMatch",
            )
            .map(|message| message.append1(rule)) else {
                self.mark_unavailable();
                return false;
            };
            if pump.send(add_match).is_err() {
                self.replace_snapshot(PowerProfilesSnapshot::default());
                return false;
            }
            // Owner changes drive restart recovery; best effort like `power.rs`.
            let owner_rule = format!(
                "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{service}'"
            );
            if let Ok(owner_match) = Message::new_method_call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "AddMatch",
            ) {
                let _ = pump.send(owner_match.append1(owner_rule));
            }
        }
        true
    }

    /// Arms the next reconnect after a failed connect or a failed subscribe. Only while started.
    fn schedule_retry(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at = self.started.then(|| now + retry_delay(self.failures));
    }

    /// One reconnect attempt. A connection that cannot subscribe is dropped and retried later, so
    /// the watch fd never sits on a bus that delivers no signals.
    fn try_connect(&mut self, now: Instant) {
        self.retry_at = None;
        match BusPump::connect(BusKind::System) {
            Ok(pump) => {
                self.pump = Some(pump);
                if self.subscribe() {
                    // Reset only once the rules are accepted, so a refusing bus keeps backing off.
                    self.failures = 0;
                    self.refresh();
                } else {
                    self.pump = None;
                    // No bus means no reply can arrive: release the write slot
                    // so a post-reconnect set is sent instead of queued forever.
                    self.write = WriteState::Idle;
                    self.schedule_retry(now);
                }
            }
            Err(_) => self.schedule_retry(now),
        }
    }

    /// Reconnects when the armed retry is due and the bus is still absent. Returns `true` only when
    /// this call established a connection, so the caller re-registers the reactor watch on the new fd.
    pub fn retry_if_due(&mut self, now: Instant) -> bool {
        let due = self.pump.is_none() && self.retry_at.is_some_and(|at| now >= at);
        if !due {
            return false;
        }
        self.try_connect(now);
        self.pump.is_some()
    }

    /// Time until the next reconnect attempt; `None` while connected or when not started.
    #[must_use]
    pub fn next_retry_in(&self, now: Instant) -> Option<Duration> {
        if self.pump.is_some() {
            return None;
        }
        self.retry_at.map(|at| at.saturating_duration_since(now))
    }

    /// Requests one `GetAll` from the current service. Called on start and when the menu opens.
    /// A second call while a read is in flight is queued, not dropped: the reply settles to
    /// `Ready` and the next turn sends it, so a menu open can never swallow a refresh.
    pub fn refresh(&mut self) {
        self.request.request_refresh();
        self.flush_refresh();
    }

    /// Sends the one queued read, if any. Send/construct failures degrade to unavailable.
    fn flush_refresh(&mut self) {
        if !matches!(self.request, RequestState::Ready) {
            return;
        }
        let Some(pump) = self.pump.as_ref() else {
            return;
        };
        let Ok(get_all) = Message::new_method_call(
            PROFILE_SERVICES[self.service],
            PROFILE_PATH,
            PROPERTIES_INTERFACE,
            GET_ALL,
        )
        .map(|message| message.append1(PROFILE_INTERFACE.to_owned())) else {
            self.mark_unavailable();
            return;
        };
        let sent = pump.send(get_all);
        match sent {
            Ok(serial) => {
                self.request = RequestState::Pending {
                    serial,
                    generation: self.generation,
                    since: Instant::now(),
                    refresh_after: false,
                };
            }
            Err(_) => self.mark_unavailable(),
        }
    }

    /// Sets `ActiveProfile` when the service is present and advertises `profile`. The published
    /// state changes only when the service confirms it through `PropertiesChanged`.
    ///
    /// One write is in flight at a time; a second request while pending replaces the queued
    /// intent (last-wins) instead of sending another message. A lost reply is abandoned after
    /// [`SET_TIMEOUT`] so the queued write still runs.
    pub fn set_active(&mut self, profile: PowerProfile) -> FlameResult<()> {
        if !self.snapshot.tile_visible() || !self.snapshot.profiles.contains(&profile) {
            return Err(FlameError::unavailable("power profile not offered"));
        }
        if self.pump.is_none() {
            return Err(FlameError::unavailable("system bus unavailable"));
        }
        match self.write.request(profile) {
            Some(profile) => self.send_set(profile),
            None => Ok(()),
        }
    }

    /// Sends one `Set` and records its reply lifecycle. Send/construct failures degrade to
    /// unavailable, matching `flush_refresh`.
    fn send_set(&mut self, profile: PowerProfile) -> FlameResult<()> {
        let pump = self
            .pump
            .as_ref()
            .ok_or_else(|| FlameError::unavailable("system bus unavailable"))?;
        let [interface, property, value] = set_active_profile_items(profile);
        let mut set = Message::new_method_call(
            PROFILE_SERVICES[self.service],
            PROFILE_PATH,
            PROPERTIES_INTERFACE,
            SET,
        )
        .map_err(|error| FlameError::invalid(format!("Set message: {error}")))?;
        set.append_items(&[interface, property, value]);
        let serial = pump.send(set)?;
        self.write = WriteState::Pending {
            serial,
            generation: self.generation,
            since: Instant::now(),
            queued: None,
        };
        Ok(())
    }

    /// Sends the queued write after a settle, if the service still offers it.
    fn send_queued(&mut self, queued: Option<PowerProfile>) {
        let Some(profile) = queued else {
            return;
        };
        if !self.snapshot.tile_visible() || !self.snapshot.profiles.contains(&profile) {
            return;
        }
        if self.send_set(profile).is_err() {
            self.mark_unavailable();
        }
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.dormant.watch(self.pump.as_ref())
    }

    /// Counter of published-state changes. Equal values mean `snapshot()` would return the same
    /// content, so callers can skip it.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn snapshot(&self) -> PowerProfilesSnapshot {
        self.snapshot.clone()
    }

    /// Drains one bounded reactor turn and applies replies and property changes.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        if self.pump.is_none() {
            return Ok(0);
        }
        self.expire_timeouts(Instant::now());
        let Some(pump) = self.pump.as_ref() else {
            return Ok(0);
        };
        let mut events = Vec::new();
        let count = match pump.on_ready(|message| {
            if let Some(event) = parse_message(message) {
                events.push(event);
                return MessageDisposition::Handled;
            }
            MessageDisposition::Unhandled
        }) {
            Ok(count) => count,
            Err(error) => {
                // A dead bus stays readable forever and an Err would end the WM turn: drop the pump
                // (the watch falls back to the dormant fd), publish unavailable and retry with backoff.
                self.pump = None;
                // Neither a read nor a write reply can arrive on the dead connection; release both
                // slots so the next bus's refresh is sent at once instead of waiting out a timeout.
                self.request = RequestState::Idle;
                self.write = WriteState::Idle;
                self.mark_unavailable();
                self.schedule_retry(Instant::now());
                eprintln!("flamewm: PowerProfiles bus read failed, retrying later: {error}");
                return Ok(0);
            }
        };
        for event in events {
            match event {
                Event::Reply {
                    serial,
                    is_error,
                    items,
                } if self.request.is_pending_for(serial) => {
                    let Some(pending_generation) = self.request.pending_generation() else {
                        continue;
                    };
                    self.request.settle();
                    // A reply addressed to a previous service owner cannot
                    // satisfy this read; the slot is already released above.
                    if pending_generation != self.generation {
                        continue;
                    }
                    if is_error {
                        self.fall_back_or_absent();
                    } else {
                        self.apply_get_all(&items);
                    }
                }
                Event::Reply {
                    serial, is_error, ..
                } if self.write.is_pending_for(serial) => {
                    let Some(pending_generation) = self.write.pending_generation() else {
                        continue;
                    };
                    let queued = self.write.settle();
                    // A reply addressed to a previous service owner cannot
                    // confirm this write; the slot is already released above.
                    if pending_generation == self.generation && is_error {
                        self.refresh();
                    }
                    self.send_queued(queued);
                }
                Event::Reply { .. } => {}
                Event::Changed { items } if self.started => {
                    if let Some(dict) = changed_properties(&items) {
                        let mut next = self.snapshot.clone();
                        if apply_property_dict(&mut next, dict) {
                            next.available = true;
                            self.replace_snapshot(next);
                        }
                    }
                }
                Event::Changed { .. } => {}
                Event::OwnerChanged { name, new_owner } if self.started => {
                    let current = PROFILE_SERVICES
                        .get(self.service)
                        .is_some_and(|service| *service == name.as_str());
                    // A profile name appearing again may be the preferred one after a fallback.
                    let appeared =
                        !new_owner.is_empty() && PROFILE_SERVICES.contains(&name.as_str());
                    if current || appeared {
                        if new_owner.is_empty() {
                            self.request = RequestState::Idle;
                            // The owner is gone: its pending write and queued
                            // intent cannot be delivered, and a late reply must
                            // not be mistaken for a write to a new owner.
                            self.write = WriteState::Idle;
                            self.mark_unavailable();
                        } else {
                            self.generation = self.generation.wrapping_add(1);
                            // Probe the preferred name first again: a fallback index would
                            // otherwise outlive the service it replaced.
                            self.service = 0;
                            // A reply addressed to the previous owner cannot
                            // satisfy this refresh; release its single-flight slot.
                            self.request = RequestState::Ready;
                            // Same for the write slot: the new owner's offered
                            // profiles are unknown until the refresh replies, so
                            // the queued intent is dropped rather than guessed.
                            self.write = WriteState::Idle;
                        }
                    }
                }
                Event::OwnerChanged { .. } => {}
            }
        }
        self.flush_refresh();
        Ok(count)
    }

    /// Abandons a read or a write whose reply never came within its timeout, so a lost reply
    /// cannot wedge later refreshes or block a queued write. Runs from `on_ready` and `tick`.
    fn expire_timeouts(&mut self, now: Instant) {
        // A GetAll reply that never arrives must not wedge later refreshes:
        // abandon the stale attempt and let flush_refresh re-read.
        if let RequestState::Pending { since, .. } = self.request
            && now.saturating_duration_since(since) >= GET_ALL_TIMEOUT
        {
            self.request = RequestState::Ready;
        }
        // A Set reply that never arrives must not block the queued write forever.
        if let WriteState::Pending { since, .. } = self.write
            && now.saturating_duration_since(since) >= SET_TIMEOUT
        {
            // The service never confirmed the write: say so and re-read the real profile
            // rather than leaving the published state to guess.
            eprintln!("flamewm: PowerProfiles set request timed out; re-reading the profile");
            let queued = self.write.settle();
            self.refresh();
            self.send_queued(queued);
        }
    }

    /// Time-driven work, run on every reactor turn and on every deadline wake: abandons lost
    /// replies, reconnects when the backoff is due, and sends any read that became due. Returns
    /// `true` when a new connection was established, so the caller re-registers its watch.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.expire_timeouts(now);
        let connected = self.retry_if_due(now);
        self.flush_refresh();
        connected
    }

    /// The soonest of a reconnect, a read timeout and a write timeout, as a wait. `None` when none
    /// is armed. The session wait sleeps exactly this long, so nothing wakes on a fixed tick.
    #[must_use]
    pub fn next_deadline_in(&self, now: Instant) -> Option<Duration> {
        let read = match self.request {
            RequestState::Pending { since, .. } => Some(since + GET_ALL_TIMEOUT),
            RequestState::Idle | RequestState::Ready => None,
        };
        let write = match self.write {
            WriteState::Pending { since, .. } => Some(since + SET_TIMEOUT),
            WriteState::Idle => None,
        };
        let reconnect = self.retry_at.filter(|_| self.pump.is_none());
        [read, write, reconnect]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    fn apply_get_all(&mut self, items: &[MessageItem]) {
        let Some(MessageItem::Dict(dict)) = items.first() else {
            self.mark_unavailable();
            return;
        };
        let mut snapshot = PowerProfilesSnapshot::default();
        apply_property_dict(&mut snapshot, dict);
        snapshot.available = true;
        self.replace_snapshot(snapshot);
    }

    fn fall_back_or_absent(&mut self) {
        match next_service(self.service) {
            Some(next) => {
                self.service = next;
                // The fallback service is a new owner of the profile state.
                self.generation = self.generation.wrapping_add(1);
                self.request = RequestState::Ready;
                self.flush_refresh();
            }
            None => self.mark_unavailable(),
        }
    }

    fn mark_unavailable(&mut self) {
        if self.snapshot.available {
            self.generation = self.generation.wrapping_add(1);
        }
        self.request = RequestState::Idle;
        self.replace_snapshot(PowerProfilesSnapshot::default());
    }

    /// Publishes `next` and bumps the revision only when its content differs from the current one.
    fn replace_snapshot(&mut self, next: PowerProfilesSnapshot) {
        if self.snapshot != next {
            self.snapshot = next;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

fn parse_message(message: &Message) -> Option<Event> {
    if message.msg_type() == MessageType::MethodReturn || message.msg_type() == MessageType::Error {
        return message.get_reply_serial().map(|serial| Event::Reply {
            serial,
            is_error: message.msg_type() == MessageType::Error,
            items: message.get_items(),
        });
    }
    // Only the bus daemon may report the service leaving; a peer can unicast the same header.
    if message.msg_type() == MessageType::Signal
        && flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && message.interface().as_deref() == Some("org.freedesktop.DBus")
        && message.member().as_deref() == Some("NameOwnerChanged")
    {
        let items = message.get_items();
        let name = match items.first() {
            Some(MessageItem::Str(name)) => name.clone(),
            _ => return None,
        };
        let new_owner = match items.get(2) {
            Some(MessageItem::Str(owner)) => owner.clone(),
            _ => return None,
        };
        return Some(Event::OwnerChanged { name, new_owner });
    }
    if message.msg_type() != MessageType::Signal
        || message.interface().as_deref() != Some(PROPERTIES_INTERFACE)
        || message.member().as_deref() != Some(PROPERTIES_CHANGED)
        || message.path().as_deref() != Some(PROFILE_PATH)
    {
        return None;
    }
    Some(Event::Changed {
        items: message.get_items(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(value: &str) -> MessageItem {
        MessageItem::Str(value.to_owned())
    }

    fn variant(item: MessageItem) -> MessageItem {
        MessageItem::Variant(Box::new(item))
    }

    fn dict(pairs: Vec<(&str, MessageItem)>) -> MessageItem {
        let pairs = pairs
            .into_iter()
            .map(|(key, value)| (s(key), variant(value)))
            .collect();
        MessageItem::new_dict(pairs).expect("dict")
    }

    fn profile_entry(name: &str) -> MessageItem {
        dict(vec![("Profile", s(name))])
    }

    fn profiles_property(names: &[&str]) -> MessageItem {
        let entries = names.iter().map(|name| profile_entry(name)).collect();
        variant(MessageItem::new_array(entries).expect("array"))
    }

    fn get_all_dict(active: &str, names: &[&str]) -> MessageItem {
        dict(vec![
            ("ActiveProfile", s(active)),
            ("Profiles", profiles_property(names)),
        ])
    }

    #[test]
    fn wire_names_round_trip_and_unknown_names_are_rejected() {
        for profile in PowerProfile::ALL {
            assert_eq!(PowerProfile::from_wire(profile.wire()), Some(profile));
        }
        assert_eq!(PowerProfile::from_wire("ultra"), None);
        assert_eq!(PowerProfile::from_wire(""), None);
    }

    #[test]
    fn active_profile_parses_string_and_ignores_other_types() {
        assert_eq!(
            parse_active_profile(&variant(s("balanced"))),
            Some(PowerProfile::Balanced)
        );
        assert_eq!(parse_active_profile(&variant(s("bogus"))), None);
        assert_eq!(parse_active_profile(&variant(MessageItem::UInt32(1))), None);
    }

    #[test]
    fn profiles_skip_unknown_malformed_and_duplicate_entries() {
        let entries = vec![
            profile_entry("performance"),
            profile_entry("nope"),
            dict(vec![("Other", s("balanced"))]),
            profile_entry("power-saver"),
            profile_entry("performance"),
        ];
        let property = variant(MessageItem::new_array(entries).expect("array"));
        assert_eq!(
            parse_profiles(&property),
            vec![PowerProfile::Performance, PowerProfile::PowerSaver]
        );
    }

    #[test]
    fn profiles_of_wrong_shape_are_empty() {
        assert_eq!(parse_profiles(&variant(s("balanced"))).len(), 0);
    }

    #[test]
    fn get_all_dict_populates_snapshot_and_tile_visibility() {
        let mut snapshot = PowerProfilesSnapshot::default();
        let MessageItem::Dict(payload) =
            get_all_dict("balanced", &["power-saver", "balanced", "performance"])
        else {
            panic!("dict");
        };
        assert!(apply_property_dict(&mut snapshot, &payload));
        snapshot.available = true;
        assert_eq!(snapshot.active, Some(PowerProfile::Balanced));
        assert_eq!(snapshot.profiles.len(), 3);
        assert!(snapshot.tile_visible());
    }

    #[test]
    fn tile_hidden_when_service_absent_or_no_profiles() {
        let absent = PowerProfilesSnapshot::default();
        assert!(!absent.tile_visible());
        let empty = PowerProfilesSnapshot {
            available: true,
            active: None,
            profiles: Vec::new(),
        };
        assert!(!empty.tile_visible());
    }

    #[test]
    fn property_changed_applies_only_this_interface_and_active_key() {
        let changed = dict(vec![("ActiveProfile", s("performance"))]);
        let items = [s(PROFILE_INTERFACE), changed];
        let payload = changed_properties(&items).expect("interface matches");
        let mut snapshot = PowerProfilesSnapshot {
            available: true,
            active: Some(PowerProfile::Balanced),
            profiles: PowerProfile::ALL.to_vec(),
        };
        assert!(apply_property_dict(&mut snapshot, payload));
        assert_eq!(snapshot.active, Some(PowerProfile::Performance));

        let other = [
            s("org.example.Other"),
            dict(vec![("ActiveProfile", s("balanced"))]),
        ];
        assert!(changed_properties(&other).is_none());
    }

    #[test]
    fn set_arguments_serialise_as_interface_property_and_string_variant() {
        let [interface, property, value] = set_active_profile_items(PowerProfile::PowerSaver);
        assert_eq!(interface, s(PROFILE_INTERFACE));
        assert_eq!(property, s("ActiveProfile"));
        assert_eq!(value, variant(s("power-saver")));
    }

    #[test]
    fn fallback_walks_to_second_name_then_reports_absent() {
        assert_eq!(next_service(0), Some(1));
        assert_eq!(next_service(1), None);
        assert_eq!(PROFILE_SERVICES[0], "net.hadess.PowerProfiles");
        assert_eq!(PROFILE_SERVICES[1], "org.freedesktop.UPower.PowerProfiles");
    }

    /// The backoff ceiling, read through the shared schedule rather than a second constant.
    fn cap() -> Duration {
        retry_delay(u32::MAX)
    }

    fn absent_provider() -> PowerProfilesProvider {
        PowerProfilesProvider {
            pump: None,
            dormant: DormantWatch::new().expect("pair"),
            service: 0,
            request: RequestState::Idle,
            generation: 0,
            write: WriteState::Idle,
            snapshot: PowerProfilesSnapshot::default(),
            revision: 0,
            started: false,
            failures: 1,
            retry_at: None,
        }
    }

    #[test]
    fn absent_service_provider_stays_unavailable_without_a_bus() {
        let mut provider = absent_provider();
        provider.start();
        assert!(!provider.snapshot().tile_visible());
        assert!(provider.set_active(PowerProfile::Balanced).is_err());
    }

    #[test]
    fn stop_withdraws_the_published_profiles() {
        let mut provider = absent_provider();
        let MessageItem::Dict(payload) = get_all_dict("balanced", &["power-saver", "balanced"])
        else {
            panic!("dict");
        };
        let mut snapshot = PowerProfilesSnapshot::default();
        assert!(apply_property_dict(&mut snapshot, &payload));
        snapshot.available = true;
        provider.replace_snapshot(snapshot);
        assert!(provider.snapshot().tile_visible());
        let revision = provider.revision();
        provider.stop();
        assert!(!provider.snapshot().tile_visible());
        assert_ne!(provider.revision(), revision);
        assert!(provider.set_active(PowerProfile::Balanced).is_err());
    }

    #[test]
    fn absent_bus_at_start_arms_the_first_floor_retry() {
        let mut provider = absent_provider();
        assert_eq!(provider.next_retry_in(Instant::now()), None, "not started");
        provider.start();
        let wait = provider.next_retry_in(Instant::now()).expect("armed");
        assert!(
            wait <= retry_delay(1),
            "first retry within one floor: {wait:?}"
        );
        assert!(wait > Duration::ZERO);
    }

    #[test]
    fn failed_reconnects_double_the_wait_up_to_the_cap() {
        let mut provider = absent_provider();
        provider.start();
        let mut previous = Duration::ZERO;
        // One fixed instant for arming and measuring: the wait is exactly the schedule, no slack.
        let now = Instant::now();
        for failures in 2..=12_u32 {
            provider.schedule_retry(now);
            let wait = provider.next_retry_in(now).expect("armed");
            let expected = retry_delay(failures);
            assert_eq!(wait, expected, "{failures}");
            assert!(wait >= previous, "never shrinks");
            previous = wait;
        }
        assert_eq!(previous, cap(), "settles at the cap");
    }

    #[test]
    fn retry_before_due_does_not_touch_the_bus() {
        let mut provider = absent_provider();
        provider.start();
        let early = Instant::now();
        assert!(!provider.retry_if_due(early));
        assert!(provider.pump.is_none());
        assert!(provider.next_retry_in(early).is_some());
    }

    #[test]
    fn stop_clears_the_armed_retry_and_backoff() {
        let mut provider = absent_provider();
        provider.start();
        provider.stop();
        assert_eq!(provider.next_retry_in(Instant::now()), None);
        assert_eq!(provider.failures, 0);
        assert!(!provider.retry_if_due(Instant::now() + cap()));
    }

    #[test]
    fn due_retry_reports_only_a_new_connection() {
        let mut provider = absent_provider();
        provider.start();
        let due = Instant::now() + cap();
        let connected = provider.retry_if_due(due);
        assert_eq!(connected, provider.pump.is_some());
        if !connected {
            assert!(provider.next_retry_in(due).is_some(), "still armed");
        }
    }

    #[test]
    fn lost_get_all_reply_expires_at_its_deadline_without_a_reactor_turn() {
        let mut provider = absent_provider();
        let sent = Instant::now();
        provider.request = RequestState::Pending {
            serial: 1,
            generation: 0,
            since: sent,
            refresh_after: false,
        };
        assert_eq!(provider.next_deadline_in(sent), Some(GET_ALL_TIMEOUT));
        provider.tick(sent + GET_ALL_TIMEOUT);
        assert_eq!(provider.request, RequestState::Ready);
    }

    #[test]
    fn lost_set_reply_releases_the_write_slot_at_its_deadline() {
        let mut provider = absent_provider();
        let sent = Instant::now();
        provider.write = WriteState::Pending {
            serial: 2,
            generation: 0,
            since: sent,
            queued: None,
        };
        assert_eq!(provider.next_deadline_in(sent), Some(SET_TIMEOUT));
        provider.tick(sent + SET_TIMEOUT);
        assert_eq!(provider.write, WriteState::Idle);
    }

    #[test]
    fn armed_reconnect_is_the_deadline_only_while_the_bus_is_absent() {
        let mut provider = absent_provider();
        provider.start();
        let now = Instant::now();
        assert_eq!(provider.next_deadline_in(now), provider.next_retry_in(now));
        assert!(provider.next_deadline_in(now).is_some());
        provider.stop();
        assert_eq!(provider.next_deadline_in(now), None);
    }
}
