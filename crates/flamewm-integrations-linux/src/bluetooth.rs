//! `BlueZ` device-control facade on the system bus (`org.bluez`).
//!
//! Typed write operations: `Pair`, `Connect`, `Disconnect` and the `Trusted` property on
//! `org.bluez.Device1`, and `RemoveDevice` on `org.bluez.Adapter1`. Requests go out through the reactor-owned `BusPump`;
//! this module adds no event source and no polling. Message builders are pure and unit-tested
//! without a bus. Reply tracking is in `on_ready`; the device list and adapter `Powered` state
//! come from one `GetManagedObjects` call plus `PropertiesChanged` and `InterfacesAdded` /
//! `InterfacesRemoved` signals. Agent prompts and the quick-controls row are not implemented
//! (see `docs/backlog/bluetooth.md`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::strings::Path;
use dbus::{Message, MessageType};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, DormantWatch, MessageDisposition};

use crate::bluetooth_power::{self, PowerIntent, StartupPowerRestore};
use crate::desktop_notice;
use crate::mpris::retry_delay;
use crate::sender_pin::name_owner_change;

pub use flamewm_api::system::BluetoothDeviceOp as DeviceOp;

pub const BLUEZ_SERVICE: &str = "org.bluez";
pub const ADAPTER_INTERFACE: &str = "org.bluez.Adapter1";
pub const DEVICE_INTERFACE: &str = "org.bluez.Device1";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER_INTERFACE: &str = "org.freedesktop.DBus.ObjectManager";
const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const SET: &str = "Set";
const TRUSTED: &str = "Trusted";
const RFKILL_BLOCKED: &str = "Bluetooth is blocked by a radio switch (rfkill)";
pub const DEFAULT_ADAPTER: &str = "hci0";
/// Match rules for the list. Sender filtering is done by the bus, not by this module.
const MATCH_PROPERTIES: &str = "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path_namespace='/org/bluez'";
const MATCH_OBJECTS: &str =
    "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.ObjectManager',path='/'";
/// Owner changes of the `BlueZ` service: a restart drops the object tree and agent registration.
pub(crate) const MATCH_OWNER: &str = "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.bluez'";

/// Address of a device object path (`.../dev_AA_BB_CC_DD_EE_FF`), or empty when absent.
pub(crate) fn address_from_path(path: &str) -> String {
    path.rsplit("/dev_")
        .next()
        .filter(|segment| segment.len() == 17 && segment.contains('_'))
        .map(|segment| segment.replace('_', ":"))
        .unwrap_or_default()
}

/// Validates an adapter name (`hciN`) so it cannot inject path segments.
fn is_adapter_name(adapter: &str) -> bool {
    adapter
        .strip_prefix("hci")
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

/// Pure presence classification for the Bluetooth tray/popup. No bus, no clock, no IO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluetoothPresence {
    /// `BlueZ` missing from D-Bus, no adapter object, or an rfkill switch blocks the radio.
    Absent,
    /// Adapter present and powered off.
    Off,
    /// Adapter present and powered on.
    On,
}

impl BluetoothPresence {
    /// The tray/popup row is shown only when an adapter is usable.
    #[must_use]
    pub fn tray_visible(self) -> bool {
        !matches!(self, Self::Absent)
    }

    /// `Absent` hides the row, `Off` reads "Off", `On` lets the caller show device details.
    #[must_use]
    pub fn status_text(self) -> &'static str {
        match self {
            Self::Absent => "",
            Self::Off => "Off",
            Self::On => "",
        }
    }

    /// Presence is event-driven: no timer or poll is armed in any state, least of all absent.
    #[must_use]
    pub fn timer_armed(self) -> bool {
        false
    }
}

/// Maps the observable Bluetooth inputs to one tray/popup state. Pure: no D-Bus, no sysfs, no timers.
/// Precedent: `.vendor/cosmic-epoch` applet hides when no default adapter exists;
/// `.vendor/vela-main/bluetooth/src/rfkill.c` treats either rfkill switch as blocked.
#[must_use]
pub fn classify_bluetooth(
    service_present: bool,
    adapter_present: bool,
    rfkill_blocked: bool,
    powered: bool,
) -> BluetoothPresence {
    if !service_present || !adapter_present || rfkill_blocked {
        BluetoothPresence::Absent
    } else if powered {
        BluetoothPresence::On
    } else {
        BluetoothPresence::Off
    }
}

/// True when either rfkill switch is asserted (soft or hard block). Pure.
#[must_use]
pub fn rfkill_is_blocked(soft: bool, hard: bool) -> bool {
    soft || hard
}

/// `class/bluetooth` under sysfs: one directory per adapter, each holding its rfkill switches.
const SYSFS_BLUETOOTH: &str = "/sys/class/bluetooth";

/// Reads the adapter rfkill switches from sysfs; unreadable switches mean "not blocked".
/// Mirrors `vela_bt_adapter_switch` in `.vendor/vela-main/bluetooth/src/rfkill.c`. Read on demand
/// only: the caller re-reads on a kernel `rfkill` uevent or an adapter change, never on a timer.
fn adapter_rfkill_blocked(adapter: &str) -> bool {
    adapter_rfkill_blocked_in(std::path::Path::new(SYSFS_BLUETOOTH), adapter)
}

/// [`adapter_rfkill_blocked`] under an explicit sysfs root, so tests can use a fake tree.
fn adapter_rfkill_blocked_in(root: &std::path::Path, adapter: &str) -> bool {
    if !is_adapter_name(adapter) {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(root.join(adapter)) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(index) = name.strip_prefix("rfkill") else {
            continue;
        };
        if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let switch = entry.path();
        let blocked = ["soft", "hard"].iter().any(|key| {
            std::fs::read_to_string(switch.join(key)).is_ok_and(|value| value.trim() == "1")
        });
        if blocked {
            return true;
        }
    }
    false
}

/// Validates a `AA:BB:CC:DD:EE:FF` address and returns its upper-case `BlueZ` path form.
fn address_segment(address: &str) -> Option<String> {
    let bytes = address.as_bytes();
    if bytes.len() != 17 {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = if index % 3 == 2 {
            *byte == b':'
        } else {
            byte.is_ascii_hexdigit()
        };
        if !ok {
            return None;
        }
    }
    Some(address.to_ascii_uppercase().replace(':', "_"))
}

/// Builds `/org/bluez/<adapter>/dev_<AA_BB_CC_DD_EE_FF>`. Malformed input is rejected.
pub fn device_object_path(adapter: &str, address: &str) -> FlameResult<String> {
    if !is_adapter_name(adapter) {
        return Err(FlameError::invalid("bluetooth adapter name"));
    }
    let segment =
        address_segment(address).ok_or_else(|| FlameError::invalid("bluetooth device address"))?;
    Ok(format!("/org/bluez/{adapter}/dev_{segment}"))
}

fn adapter_object(adapter: &str) -> String {
    format!("/org/bluez/{adapter}")
}

fn method_call(path: &str, interface: &str, member: &str) -> FlameResult<Message> {
    Message::new_method_call(BLUEZ_SERVICE, path, interface, member)
        .map_err(|error| FlameError::invalid(format!("bluez message: {error}")))
}

/// Serialises one device operation into a method call. Pure: no bus required.
pub fn device_op_message(op: DeviceOp, adapter: &str, address: &str) -> FlameResult<Message> {
    let device = device_object_path(adapter, address)?;
    match op {
        DeviceOp::Pair => method_call(&device, DEVICE_INTERFACE, "Pair"),
        DeviceOp::Connect => method_call(&device, DEVICE_INTERFACE, "Connect"),
        DeviceOp::Disconnect => method_call(&device, DEVICE_INTERFACE, "Disconnect"),
        DeviceOp::SetTrusted(trusted) => {
            let mut message = method_call(&device, PROPERTIES_INTERFACE, SET)?;
            message.append_items(&[
                MessageItem::Str(DEVICE_INTERFACE.to_owned()),
                MessageItem::Str(TRUSTED.to_owned()),
                MessageItem::Variant(Box::new(MessageItem::Bool(trusted))),
            ]);
            Ok(message)
        }
        DeviceOp::Remove => {
            let adapter_path = adapter_object(adapter);
            let mut message = method_call(&adapter_path, ADAPTER_INTERFACE, "RemoveDevice")?;
            let object = Path::new(device)
                .map_err(|error| FlameError::invalid(format!("bluez object path: {error}")))?;
            message.append_items(&[MessageItem::ObjectPath(object)]);
            Ok(message)
        }
    }
}

/// `StartDiscovery` / `StopDiscovery` on an adapter. Pure: no bus required.
/// Precedent: `.vendor/vela-main/bluetooth/src/search.c` calls both with no arguments on
/// `org.bluez.Adapter1`, and only marks its session running on the success reply.
pub fn discovery_message(adapter: &str, start: bool) -> FlameResult<Message> {
    if !is_adapter_name(adapter) {
        return Err(FlameError::invalid("bluetooth adapter name"));
    }
    method_call(
        &adapter_object(adapter),
        ADAPTER_INTERFACE,
        if start {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        },
    )
}

/// `GetManagedObjects` on the `BlueZ` object manager root. Pure: no bus required.
pub fn managed_objects_message() -> FlameResult<Message> {
    method_call("/", OBJECT_MANAGER_INTERFACE, "GetManagedObjects")
}

/// `org.freedesktop.DBus.AddMatch` with one signal rule. Pure: no bus required.
pub fn add_match_message(rule: &str) -> FlameResult<Message> {
    let mut message = Message::new_method_call(DBUS_SERVICE, DBUS_PATH, DBUS_SERVICE, "AddMatch")
        .map_err(|error| FlameError::invalid(format!("dbus message: {error}")))?;
    message.append_items(&[MessageItem::Str(rule.to_owned())]);
    Ok(message)
}

/// Interprets a `NameOwnerChanged` for `BlueZ`: `Some(true)` when it lost the bus name,
/// `Some(false)` when it (re)appeared, `None` for any other message. Pure. Only the bus daemon may
/// report this: a peer can unicast a signal carrying the same interface and member, and the agent
/// would drop its cached names for a daemon that never left.
pub(crate) fn bluez_owner_change(message: &Message) -> Option<bool> {
    name_owner_change(message, BLUEZ_SERVICE)
}

/// `GetAll("org.bluez.Device1")` on a device object, sent on the agent's connection. Pure.
pub(crate) fn device_props_message(path: &str) -> FlameResult<Message> {
    let mut message = Message::new_method_call(BLUEZ_SERVICE, path, PROPERTIES_INTERFACE, "GetAll")
        .map_err(|error| FlameError::invalid(format!("dbus message: {error}")))?;
    message.append_items(&[MessageItem::Str(DEVICE_INTERFACE.to_owned())]);
    Ok(message)
}

const DEVICE_NAME_MAX_CHARS: usize = 64;

/// Display name sanitized once at ingest: control characters and Unicode bidi
/// controls become U+FFFD and the result is bounded to `DEVICE_NAME_MAX_CHARS`
/// characters. A name with no displayable character yields an empty string so
/// the existing empty-name fallback still applies. Object paths and addresses
/// are never passed through here.
pub(crate) fn sanitize_device_name(raw: &str) -> String {
    let mut sanitized = String::with_capacity(raw.len().min(DEVICE_NAME_MAX_CHARS * 4));
    let mut displayable = false;
    for character in raw.chars().take(DEVICE_NAME_MAX_CHARS) {
        if character.is_control()
            || matches!(
                character,
                '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        {
            sanitized.push('\u{FFFD}');
        } else {
            displayable = true;
            sanitized.push(character);
        }
    }
    if displayable {
        sanitized
    } else {
        String::new()
    }
}

/// `Alias`, else `Name`, from a `Device1` `GetAll` reply. Empty values count as absent.
pub(crate) fn device_name(items: &[MessageItem]) -> Option<String> {
    let Some(MessageItem::Dict(dict)) = items.first() else {
        return None;
    };
    let text = |key: &str| {
        named_values(dict)
            .find(|(name, _)| *name == key)
            .and_then(|(_, value)| match value {
                MessageItem::Str(text) => {
                    let sanitized = sanitize_device_name(text);
                    (!sanitized.is_empty()).then_some(sanitized)
                }
                _ => None,
            })
    };
    text("Alias").or_else(|| text("Name"))
}

pub use flamewm_api::system::{BluetoothDevice as Device, BluetoothSnapshot};

type Dict = [(MessageItem, MessageItem)];

#[derive(Debug, Clone, Default, PartialEq)]
struct DeviceEntry {
    alias: Option<String>,
    name: Option<String>,
    icon: String,
    paired: bool,
    trusted: bool,
    connected: bool,
}

impl DeviceEntry {
    /// Applies one property and reports whether it actually changed the entry, so
    /// callers need no whole-entry clone to detect a change.
    fn apply(&mut self, key: &str, value: &MessageItem) -> bool {
        match (key, value) {
            // An empty string is a reset to the invalidated default (`None`),
            // matching `device_name`; storing `Some("")` would mask a real
            // `Name` behind an empty `Alias` in snapshots.
            ("Alias", MessageItem::Str(text)) => {
                let sanitized = sanitize_device_name(text);
                let next = (!sanitized.is_empty()).then_some(sanitized);
                let changed = self.alias != next;
                self.alias = next;
                changed
            }
            ("Name", MessageItem::Str(text)) => {
                let sanitized = sanitize_device_name(text);
                let next = (!sanitized.is_empty()).then_some(sanitized);
                let changed = self.name != next;
                self.name = next;
                changed
            }
            ("Icon", MessageItem::Str(text)) => {
                let icon = sanitize_device_name(text);
                let changed = self.icon != icon;
                self.icon = icon;
                changed
            }
            ("Paired", MessageItem::Bool(on)) => {
                let changed = self.paired != *on;
                self.paired = *on;
                changed
            }
            ("Trusted", MessageItem::Bool(on)) => {
                let changed = self.trusted != *on;
                self.trusted = *on;
                changed
            }
            ("Connected", MessageItem::Bool(on)) => {
                let changed = self.connected != *on;
                self.connected = *on;
                changed
            }
            _ => false,
        }
    }
}

/// Facade-side mirror of the adapter and its devices. Pure: fed by parsed messages only.
#[derive(Debug, Clone)]
struct BluetoothState {
    adapter_path: String,
    available: bool,
    powered: bool,
    devices: BTreeMap<String, DeviceEntry>,
    /// Serial and send time of the in-flight `GetManagedObjects`, if any.
    pending: Option<(u32, Instant)>,
    /// Set when the in-flight object list was abandoned unanswered; cleared by the next request.
    objects_stale: bool,
    /// Authoritative `Discovering` per adapter path, as last reported by `BlueZ`.
    discovering: BTreeMap<String, bool>,
    /// In-flight discovery calls: reply serial to (adapter path, wanted state, send time).
    discovery_pending: BTreeMap<u32, (String, bool, Instant)>,
    /// Adapter paths where a `StartDiscovery` this facade sent has succeeded. `BlueZ` counts
    /// discovery per client, so only these sessions are ours to stop.
    owned_discovery: BTreeSet<String>,
    /// Bumped only when adapter or device state visible in a snapshot changes.
    revision: u64,
    /// Last built snapshot and its revision. Rebuilt lazily when `revision` moves.
    cache: RefCell<Option<(u64, Arc<BluetoothSnapshot>)>>,
    owner_changed: bool,
}

/// Unwraps a `v` value. Non-variant items are returned unchanged.
fn unwrap_variant(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(inner) => inner,
        other => other,
    }
}

fn dict_slice(item: &MessageItem) -> Option<&Dict> {
    match item {
        MessageItem::Dict(dict) => {
            let slice: &Dict = dict;
            Some(slice)
        }
        _ => None,
    }
}

/// Property name / unwrapped value pairs of an `a{sv}` dict. Non-string keys are skipped.
fn named_values(dict: &Dict) -> impl Iterator<Item = (&str, &MessageItem)> {
    dict.iter().filter_map(|(key, value)| match key {
        MessageItem::Str(name) => Some((name.as_str(), unwrap_variant(value))),
        _ => None,
    })
}

fn device_visible(entry: &DeviceEntry) -> bool {
    entry.alias.is_some()
        || entry.name.is_some()
        || entry.paired
        || entry.trusted
        || entry.connected
}

/// A reply unanswered this long is abandoned: its expectation is dropped, so a lost reply cannot
/// hold the object-list slot or the discovery dedupe forever.
const PENDING_TIMEOUT: Duration = Duration::from_secs(10);
/// Most discovery calls awaiting a reply; past it the oldest expectation is dropped.
const MAX_DISCOVERY_PENDING: usize = 16;

/// Most devices a snapshot carries: `BlueZ` lists every device it ever saw, so a crowded place would
/// otherwise grow the snapshot, its wire encoding and the UI rows without bound.
const SNAPSHOT_DEVICE_CAP: usize = 256;

/// The visible devices in path order; past the cap, connected devices are kept first, then paired
/// ones, then the rest. The mirror itself stays whole so later property changes still apply.
fn capped_visible(
    devices: &BTreeMap<String, DeviceEntry>,
) -> impl Iterator<Item = (&String, &DeviceEntry)> {
    let visible = devices.iter().filter(|(_, entry)| device_visible(entry));
    let mut ranked: Vec<(u8, usize)> = Vec::new();
    let over_cap = visible.clone().count() > SNAPSHOT_DEVICE_CAP;
    if over_cap {
        ranked = visible
            .clone()
            .enumerate()
            .map(|(index, (_, entry))| {
                let rank = if entry.connected {
                    0
                } else if entry.paired {
                    1
                } else {
                    2
                };
                (rank, index)
            })
            .collect();
        ranked.sort_unstable();
        ranked.truncate(SNAPSHOT_DEVICE_CAP);
        ranked.sort_unstable_by_key(|&(_, index)| index);
    }
    let mut kept = ranked.into_iter().map(|(_, index)| index).peekable();
    visible.enumerate().filter_map(move |(index, item)| {
        if !over_cap {
            return Some(item);
        }
        if kept.peek() == Some(&index) {
            kept.next();
            return Some(item);
        }
        None
    })
}

impl BluetoothState {
    fn new(adapter_path: String) -> Self {
        Self {
            adapter_path,
            available: false,
            powered: false,
            devices: BTreeMap::new(),
            pending: None,
            objects_stale: false,
            discovering: BTreeMap::new(),
            discovery_pending: BTreeMap::new(),
            owned_discovery: BTreeSet::new(),
            revision: 0,
            cache: RefCell::new(None),
            owner_changed: false,
        }
    }

    /// True when `want` for `adapter` is already the reported state or an in-flight call
    /// will produce it, so a duplicate `StartDiscovery`/`StopDiscovery` would be wasted.
    fn discovery_settled(&self, adapter: &str, want: bool) -> bool {
        (self.discovering.get(adapter).copied().unwrap_or(false) == want
            && !self
                .discovery_pending
                .values()
                .any(|(path, wanted, _)| path == adapter && *wanted != want))
            || self
                .discovery_pending
                .values()
                .any(|(path, wanted, _)| path == adapter && *wanted == want)
    }

    /// True when a stop on `adapter` would end a session this facade owns or is starting. A stop
    /// for another client's session only earns a `BlueZ` error, so it is not sent.
    fn owns_discovery(&self, adapter: &str) -> bool {
        self.owned_discovery.contains(adapter)
            || self
                .discovery_pending
                .values()
                .any(|(path, wanted, _)| path == adapter && *wanted)
    }

    /// The adapter lost power, which ends any discovery session it had: the reported flag, our
    /// ownership of the session and any start/stop still in flight go with it. Every path that
    /// observes power-off (a `Powered` change or an invalidated `Powered`) runs this.
    fn power_lost(&mut self) {
        let adapter = self.adapter_path.as_str();
        self.discovering.remove(adapter);
        self.owned_discovery.remove(adapter);
        // A start/stop reply still in flight must not re-insert a stale flag.
        self.discovery_pending
            .retain(|_, (path, _, _)| path.as_str() != adapter);
    }

    /// Drops in-flight expectations sent at or before `now - PENDING_TIMEOUT`. A late reply for
    /// a dropped serial is then no longer matched and is ignored. An abandoned object list is
    /// flagged so the next turn requests it again instead of leaving the mirror without a base.
    fn expire_pending(&mut self, now: Instant) {
        let expired = |since: Instant| now.duration_since(since) >= PENDING_TIMEOUT;
        if self.pending.is_some_and(|(_, since)| expired(since)) {
            self.pending = None;
            self.objects_stale = true;
        }
        self.discovery_pending
            .retain(|_, (_, _, since)| !expired(*since));
    }

    /// Keeps `discovery_pending` within `MAX_DISCOVERY_PENDING` by dropping the oldest entry.
    /// Callers insert one entry at a time, so a single removal restores the bound.
    fn cap_discovery_pending(&mut self) {
        if self.discovery_pending.len() > MAX_DISCOVERY_PENDING {
            let oldest = self
                .discovery_pending
                .iter()
                .min_by_key(|(_, entry)| entry.2)
                .map(|(serial, _)| *serial);
            if let Some(serial) = oldest {
                self.discovery_pending.remove(&serial);
            }
        }
    }

    /// Records a change to snapshot-visible state.
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Adapter and device content only; `pending` and the revision are bookkeeping.
    fn same_view(&self, other: &Self) -> bool {
        self.available == other.available
            && self.powered == other.powered
            && self.adapter_path == other.adapter_path
            && self
                .devices
                .iter()
                .filter(|(_, entry)| device_visible(entry))
                .eq(other
                    .devices
                    .iter()
                    .filter(|(_, entry)| device_visible(entry)))
            // `snapshot()` publishes the selected adapter's discovering flag;
            // leaving it out here served a stale cached snapshot after a swap
            // that only changed discovery state.
            && self.discovering.get(&self.adapter_path)
                == other.discovering.get(&other.adapter_path)
    }

    fn is_device(&self, path: &str) -> bool {
        path.strip_prefix(self.adapter_path.as_str())
            .is_some_and(|rest| {
                rest.strip_prefix("/dev_")
                    .is_some_and(|address| address.len() == 17 && !address.contains('/'))
            })
    }

    /// `create_default` is true when the caller proves the object exists
    /// (`InterfacesAdded` / `GetManagedObjects`); a `PropertiesChanged`
    /// carrying only reset or untracked values must not conjure a device.
    fn apply_interface(
        &mut self,
        path: &str,
        interface: &str,
        changed: &Dict,
        create_default: bool,
    ) {
        if interface == ADAPTER_INTERFACE && path == self.adapter_path {
            let before = (
                self.available,
                self.powered,
                self.discovering.get(path).copied(),
            );
            self.available = true;
            for (key, value) in named_values(changed) {
                if let ("Powered", MessageItem::Bool(on)) = (key, value) {
                    self.powered = *on;
                    if !*on {
                        self.power_lost();
                    }
                } else if let ("Discovering", MessageItem::Bool(on)) = (key, value) {
                    self.discovering.insert(self.adapter_path.clone(), *on);
                    if !*on {
                        // BlueZ ended the session, ours or not: nothing is left to stop.
                        self.owned_discovery.remove(self.adapter_path.as_str());
                    }
                }
            }
            if (
                self.available,
                self.powered,
                self.discovering.get(path).copied(),
            ) != before
            {
                self.bump();
            }
        } else if interface == DEVICE_INTERFACE && self.is_device(path) {
            let existed = self.devices.contains_key(path);
            let entry = self.devices.entry(path.to_owned()).or_default();
            let was_visible = existed && device_visible(entry);
            let mut dirty = false;
            for (key, value) in named_values(changed) {
                dirty |= entry.apply(key, value);
            }
            let visible = device_visible(entry);
            if !existed && !create_default && !dirty {
                self.devices.remove(path);
                return;
            }
            if (!existed && visible) || visible != was_visible || (visible && dirty) {
                self.bump();
            }
        }
    }

    fn apply_interfaces(&mut self, path: &str, interfaces: &Dict) {
        for (interface, props) in interfaces {
            if let (MessageItem::Str(interface), Some(props)) = (interface, dict_slice(props)) {
                self.apply_interface(path, interface, props, true);
            }
        }
    }

    fn remove_interfaces(&mut self, path: &str, removed: &[MessageItem]) {
        for item in removed {
            if let MessageItem::Str(interface) = item {
                if interface == DEVICE_INTERFACE {
                    if self.devices.remove(path).is_some() {
                        self.bump();
                    }
                } else if interface == ADAPTER_INTERFACE && path == self.adapter_path {
                    self.forget_adapter(path);
                }
            }
        }
    }

    /// Drops everything the snapshot advertises for `path`: the adapter is gone, so its powered
    /// and discovery state and its devices must not outlive it.
    fn forget_adapter(&mut self, path: &str) {
        // Removed before the `||` chain: a short-circuit would leave a stale `Discovering`
        // flag behind whenever the adapter was still powered or available, and the snapshot
        // publishes that flag regardless of `available`.
        let discovery_cleared = self.discovering.remove(path).is_some();
        let changed = self.available
            || self.powered
            || discovery_cleared
            || self.devices.values().any(device_visible);
        self.available = false;
        self.powered = false;
        self.devices.clear();
        self.owned_discovery.remove(path);
        self.discovery_pending
            .retain(|_, (adapter, _, _)| adapter.as_str() != path);
        if changed {
            self.bump();
        }
    }

    /// The system bus is gone, so no reply or signal can arrive: drop the mirror and every
    /// in-flight expectation instead of advertising a dead adapter until the next object list.
    fn mark_unavailable(&mut self) {
        self.pending = None;
        self.discovery_pending.clear();
        self.owned_discovery.clear();
        let adapter_path = self.adapter_path.clone();
        self.forget_adapter(&adapter_path);
        self.discovering.clear();
    }

    /// Applies `PropertiesChanged`, `InterfacesAdded` or `InterfacesRemoved`. Returns `false`
    /// for any other signal, which is left for the default handler.
    fn apply_signal(&mut self, message: &Message) -> bool {
        if message.msg_type() != MessageType::Signal {
            return false;
        }
        let items = message.get_items();
        let object = message.path();
        let object = object.as_deref();
        let interface = message.interface();
        let member = message.member();
        // The owner-change arm below clears the whole BlueZ mirror, so it needs the daemon as the
        // real sender: a peer can unicast a signal carrying this interface and member.
        let from_daemon = flamewm_dbus_reactor::sent_by_bus_daemon(message);
        match (interface.as_deref(), member.as_deref()) {
            (Some(PROPERTIES_INTERFACE), Some("PropertiesChanged")) => {
                if let (
                    Some(path),
                    Some(MessageItem::Str(iface)),
                    Some(MessageItem::Dict(changed)),
                ) = (object, items.first(), items.get(1))
                {
                    // One bump per signal: if `apply_interface` already bumped,
                    // the invalidated-property handling below must not bump again.
                    let revision_before = self.revision;
                    self.apply_interface(path, iface, changed, false);
                    // Invalidated adapter properties revert to their BlueZ defaults.
                    if iface == ADAPTER_INTERFACE && path == self.adapter_path {
                        if let Some(MessageItem::Array(invalidated)) = items.get(2) {
                            let invalidated = invalidated.iter().filter_map(|item| {
                                if let MessageItem::Str(name) = item {
                                    Some(name.as_str())
                                } else {
                                    None
                                }
                            });
                            let mut changed = false;
                            for name in invalidated {
                                match name {
                                    "Powered" => {
                                        // Same power-off effects as a `Powered=false` change, so an
                                        // invalidated value cannot leave a stale discovering flag.
                                        let was_on = std::mem::replace(&mut self.powered, false);
                                        let was_discovering = self.discovering.contains_key(path);
                                        self.power_lost();
                                        changed |= was_on || was_discovering;
                                    }
                                    "Discovering" => {
                                        self.owned_discovery.remove(path);
                                        changed |= self.discovering.remove(path).is_some();
                                    }
                                    _ => {}
                                }
                            }
                            if changed && self.revision == revision_before {
                                self.bump();
                            }
                        }
                    } else if iface == DEVICE_INTERFACE
                        && self.is_device(path)
                        && let Some(MessageItem::Array(invalidated)) = items.get(2)
                    {
                        let Some(entry) = self.devices.get_mut(path) else {
                            return true;
                        };
                        let mut changed = false;
                        for item in invalidated.iter() {
                            let MessageItem::Str(name) = item else {
                                continue;
                            };
                            changed |= match name.as_str() {
                                "Alias" => entry.alias.take().is_some(),
                                "Name" => entry.name.take().is_some(),
                                "Icon" => !std::mem::take(&mut entry.icon).is_empty(),
                                "Paired" => std::mem::take(&mut entry.paired),
                                "Trusted" => std::mem::take(&mut entry.trusted),
                                "Connected" => std::mem::take(&mut entry.connected),
                                _ => false,
                            };
                        }
                        if changed && self.revision == revision_before {
                            self.bump();
                        }
                    }
                    return true;
                }
                false
            }
            (Some(OBJECT_MANAGER_INTERFACE), Some("InterfacesAdded")) => match items.as_slice() {
                [MessageItem::ObjectPath(path), MessageItem::Dict(interfaces)] => {
                    self.apply_interfaces(path, interfaces);
                    true
                }
                _ => false,
            },
            (Some(OBJECT_MANAGER_INTERFACE), Some("InterfacesRemoved")) => match items.as_slice() {
                [MessageItem::ObjectPath(path), MessageItem::Array(removed)] => {
                    let removed: &[MessageItem] = removed;
                    self.remove_interfaces(path, removed);
                    true
                }
                _ => false,
            },
            (Some(DBUS_SERVICE), Some("NameOwnerChanged")) => match items.as_slice() {
                [
                    MessageItem::Str(name),
                    MessageItem::Str(_),
                    MessageItem::Str(new),
                ] if name.as_str() == BLUEZ_SERVICE && from_daemon => {
                    // Any in-flight object list belongs to the previous owner.
                    self.pending = None;
                    self.discovery_pending.clear();
                    if new.is_empty() {
                        // The daemon is gone: its objects and discovery sessions are stale.
                        self.owned_discovery.clear();
                        let changed = self.available
                            || self.powered
                            || !self.discovering.is_empty()
                            || !self.devices.is_empty();
                        self.available = false;
                        self.powered = false;
                        self.discovering.clear();
                        self.devices.clear();
                        if changed {
                            self.bump();
                        }
                    }
                    // A (re)appeared daemon needs one fresh object list on the next turn.
                    self.owner_changed = !new.is_empty();
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Selects the powered adapter first, then the first adapter path. Device rows are scoped
    /// to that adapter because the public snapshot currently exposes one adapter.
    fn from_managed_objects(adapter_path: &str, body: &[MessageItem]) -> FlameResult<Self> {
        let malformed = || FlameError::invalid("bluez managed objects body");
        let [MessageItem::Dict(objects)] = body else {
            return Err(malformed());
        };
        let mut adapters = Vec::new();
        for (path, interfaces) in objects.iter() {
            let (MessageItem::ObjectPath(path), Some(interfaces)) = (path, dict_slice(interfaces))
            else {
                return Err(malformed());
            };
            for (interface, props) in interfaces {
                if let (MessageItem::Str(interface), Some(props)) = (interface, dict_slice(props))
                    && interface == ADAPTER_INTERFACE
                {
                    let powered = named_values(props).any(|(key, value)| {
                        key == "Powered" && matches!(value, MessageItem::Bool(true))
                    });
                    let path: &str = path;
                    adapters.push((path, powered));
                }
            }
        }
        adapters.sort_by_key(|(path, powered)| (!*powered, *path));
        let selected = adapters.first().map_or(adapter_path, |(path, _)| path);
        let mut state = Self::new(selected.to_owned());
        for (path, interfaces) in objects.iter() {
            let (MessageItem::ObjectPath(path), Some(interfaces)) = (path, dict_slice(interfaces))
            else {
                return Err(malformed());
            };
            state.apply_interfaces(path, interfaces);
        }
        Ok(state)
    }

    /// Consumes the reply to the pending `GetManagedObjects` (replacing the state) and applies
    /// signals. Returns `false` for messages this state does not own.
    fn absorb(&mut self, message: &Message) -> FlameResult<bool> {
        if message.msg_type() == MessageType::Signal {
            return Ok(self.apply_signal(message));
        }
        if let Some(serial) = message.get_reply_serial()
            && let Some((adapter, want, _)) = self.discovery_pending.remove(&serial)
        {
            // Only a success reply starts/stops a session; the `Discovering` property
            // signal remains the final authority. An error leaves state untouched.
            if message.msg_type() == MessageType::MethodReturn {
                if want {
                    self.owned_discovery.insert(adapter.clone());
                    if self.discovering.insert(adapter, true) != Some(true) {
                        self.bump();
                    }
                } else {
                    // Another client may still discover after our stop, and BlueZ then emits no
                    // signal, so the reported state is left as it is.
                    self.owned_discovery.remove(&adapter);
                }
            }
            return Ok(true);
        }
        let Some((pending_serial, _)) = self.pending else {
            return Ok(false);
        };
        if message.get_reply_serial() != Some(pending_serial) {
            return Ok(false);
        }
        self.pending = None;
        if message.msg_type() == MessageType::MethodReturn {
            // Replace content field by field so the revision and cache survive the swap.
            let next = Self::from_managed_objects(&self.adapter_path, &message.get_items())?;
            let same_view = self.same_view(&next);
            self.discovering = next.discovering;
            if !same_view {
                self.adapter_path = next.adapter_path;
                self.available = next.available;
                self.powered = next.powered;
                self.devices = next.devices;
                self.bump();
            }
        }
        Ok(true)
    }

    /// Shared snapshot of the current state. Reused until `revision` moves; otherwise rebuilt once.
    fn cached_snapshot(&self) -> Arc<BluetoothSnapshot> {
        let mut cache = self.cache.borrow_mut();
        if let Some((cached_revision, snapshot)) = cache.as_ref()
            && *cached_revision == self.revision
        {
            return Arc::clone(snapshot);
        }
        let snapshot = Arc::new(self.snapshot());
        *cache = Some((self.revision, Arc::clone(&snapshot)));
        snapshot
    }

    fn snapshot(&self) -> BluetoothSnapshot {
        BluetoothSnapshot {
            available: self.available,
            powered: self.powered,
            blocked: false,
            discovering: self
                .discovering
                .get(&self.adapter_path)
                .copied()
                .unwrap_or(false),
            adapter_path: if self.available {
                self.adapter_path.clone()
            } else {
                String::new()
            },
            devices: capped_visible(&self.devices)
                .map(|(path, entry)| Device {
                    path: path.clone(),
                    adapter: path
                        .strip_prefix("/org/bluez/")
                        .and_then(|rest| rest.split('/').next())
                        .unwrap_or_default()
                        .to_owned(),
                    address: address_from_path(path),
                    name: entry
                        .alias
                        .as_deref()
                        .or(entry.name.as_deref())
                        .unwrap_or_default()
                        .to_owned(),
                    icon: entry.icon.clone(),
                    paired: entry.paired,
                    trusted: entry.trusted,
                    connected: entry.connected,
                })
                .collect(),
        }
    }
}

/// Parses a `GetManagedObjects` reply for `adapter` (`hciN`) into a typed snapshot. Pure.
pub fn parse_managed_objects(reply: &Message, adapter: &str) -> FlameResult<BluetoothSnapshot> {
    if reply.msg_type() != MessageType::MethodReturn {
        return Err(FlameError::invalid("bluez managed objects reply"));
    }
    let state = BluetoothState::from_managed_objects(&adapter_object(adapter), &reply.get_items())?;
    Ok(state.snapshot())
}

/// Failure line for an error reply, `None` for anything else. Pure, so the consumer is testable.
#[must_use]
pub fn reply_log_line(message: &Message) -> Option<String> {
    if message.msg_type() != MessageType::Error {
        return None;
    }
    let detail = message.get1::<&str>().unwrap_or("no detail");
    Some(format!("bluetooth request failed: {detail}"))
}

fn is_reply(message: &Message) -> bool {
    matches!(
        message.msg_type(),
        MessageType::MethodReturn | MessageType::Error
    )
}

/// Most device writes remembered while their replies are outstanding. The oldest is dropped first,
/// so a bus that never replies cannot grow the list.
const PENDING_DEVICE_OPS_MAX: usize = 16;

/// A device write sent to `BlueZ`, waiting for its reply so a failure can name the device.
#[derive(Debug, PartialEq, Eq)]
struct PendingDeviceOp {
    serial: u32,
    op: DeviceOp,
    /// What the user knows the device by: alias, then name, then the address.
    device: String,
}

/// Device writes whose replies have not arrived, oldest first.
#[derive(Debug, Default)]
struct PendingDeviceOps(Vec<PendingDeviceOp>);

impl PendingDeviceOps {
    fn remember(&mut self, serial: u32, op: DeviceOp, device: String) {
        if self.0.len() >= PENDING_DEVICE_OPS_MAX {
            self.0.remove(0);
        }
        self.0.push(PendingDeviceOp { serial, op, device });
    }

    /// Removes and returns the write `serial` answers, if this facade still tracks it.
    fn take(&mut self, serial: u32) -> Option<PendingDeviceOp> {
        let index = self.0.iter().position(|pending| pending.serial == serial)?;
        Some(self.0.remove(index))
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

/// Notice title for a failed device write, for example "Could not connect to Speaker".
fn device_failure_summary(op: DeviceOp, device: &str) -> String {
    let verb = match op {
        DeviceOp::Pair => "pair with",
        DeviceOp::Connect => "connect to",
        DeviceOp::Disconnect => "disconnect from",
        DeviceOp::SetTrusted(true) => "trust",
        DeviceOp::SetTrusted(false) => "untrust",
        DeviceOp::Remove => "remove",
    };
    format!("Could not {verb} {device}")
}

/// The name the user knows the device by, falling back to the address when it is not cached.
fn device_label(state: &BluetoothState, address: &str) -> String {
    state
        .devices
        .iter()
        .find(|(path, _)| address_from_path(path).eq_ignore_ascii_case(address))
        .and_then(|(_, entry)| entry.alias.as_deref().or(entry.name.as_deref()))
        .unwrap_or(address)
        .to_owned()
}

/// Shows the failed write as a desktop notice, with the `BlueZ` error text as the body.
fn notify_device_failure(failed: &PendingDeviceOp, message: &Message) {
    let detail = message.get1::<&str>().unwrap_or("no detail");
    desktop_notice::send_detached(
        "bluetooth",
        &device_failure_summary(failed.op, &failed.device),
        detail,
    );
}

/// Live system-bus connection plus its reconnect backoff. Interior-mutable because `on_ready`
/// takes `&self` (the Wayland control shares the facade through a `RefCell`): a dead bus must be
/// dropped from the drain path so the watch stops reporting its permanently readable fd.
struct BusLink {
    pump: Option<BusPump>,
    /// Failed system-bus connects since the last success; drives the backoff.
    failures: u32,
    /// Next reconnect attempt while the system bus is absent. Armed from construction because this
    /// facade has no `start()`: an absent bus is retried for the whole session, not just once.
    retry_at: Option<Instant>,
}

/// Fail-soft device-control facade. An unreachable system bus yields `unavailable` per request.
pub struct BluetoothDeviceControl {
    link: RefCell<BusLink>,
    state: RefCell<BluetoothState>,
    dormant: DormantWatch,
    /// Adapter rfkill block, refreshed on kernel `rfkill` uevents and adapter changes (never on a timer).
    rfkill_blocked: Cell<bool>,
    /// Adapter path `rfkill_blocked` was last read for; a different observed adapter re-reads it.
    rfkill_adapter: RefCell<String>,
    /// sysfs `class/bluetooth` root the switches are read from (`SYSFS_BLUETOOTH` in production).
    rfkill_root: PathBuf,
    /// Persisted explicit user choice, read once at connect; `None` leaves the system default.
    power_intent: Option<PowerIntent>,
    power_store: Option<PathBuf>,
    power_restore: RefCell<StartupPowerRestore>,
    user_power_toggled: Cell<bool>,
    /// A user power choice made before the adapter was first seen; applied on first observation.
    pending_power: Cell<Option<bool>>,
    /// Device writes whose replies are outstanding; an error reply names its device in a notice.
    pending_device_ops: RefCell<PendingDeviceOps>,
}

impl BluetoothDeviceControl {
    pub fn connect() -> FlameResult<Self> {
        let dormant = DormantWatch::new()?;
        let power_store = bluetooth_power::state_path();
        let pump = BusPump::connect(BusKind::System).ok();
        let absent = pump.is_none();
        let control = Self {
            link: RefCell::new(BusLink {
                pump,
                failures: u32::from(absent),
                retry_at: absent.then(|| Instant::now() + retry_delay(1)),
            }),
            state: RefCell::new(BluetoothState::new(adapter_object(DEFAULT_ADAPTER))),
            dormant,
            rfkill_blocked: Cell::new(adapter_rfkill_blocked(DEFAULT_ADAPTER)),
            rfkill_adapter: RefCell::new(adapter_object(DEFAULT_ADAPTER)),
            rfkill_root: PathBuf::from(SYSFS_BLUETOOTH),
            power_intent: power_store.as_deref().and_then(bluetooth_power::load),
            power_store,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        };
        if let Err(error) = control.subscribe() {
            eprintln!("flamewm-integrations-linux: bluetooth subscribe failed: {error}");
        }
        Ok(control)
    }

    /// Reconnects when the armed retry is due and the bus is still absent. Returns `true` only when
    /// this call left a connection with its subscription sent. Both backends compare the watch
    /// identity every turn, so the caller re-registers the new fd whatever this returns. A failed
    /// attempt re-arms the backoff from `now`, the clock the caller reads, so each interval runs once.
    pub fn retry_if_due(&mut self, now: Instant) -> bool {
        let mut link = self.link.borrow_mut();
        let due = link.pump.is_none() && link.retry_at.is_some_and(|at| now >= at);
        if !due {
            return false;
        }
        link.retry_at = None;
        if let Ok(pump) = BusPump::connect(BusKind::System) {
            link.pump = Some(pump);
            link.failures = 0;
            drop(link);
            if let Err(error) = self.subscribe() {
                eprintln!("flamewm-integrations-linux: bluetooth subscribe failed: {error}");
                // A bus that accepts the connection but refuses the subscription is dropped and
                // backed off like any lost bus; otherwise it would stay connected and mute.
                self.lose_bus();
                return false;
            }
            true
        } else {
            link.failures = link.failures.saturating_add(1);
            link.retry_at = Some(now + retry_delay(link.failures));
            false
        }
    }

    /// Drops a dead pump and arms the bounded reconnect: the watch swaps to the dormant fd, the
    /// mirror stops advertising the lost adapter and the next attempt uses the shared backoff.
    fn lose_bus(&self) {
        {
            let mut link = self.link.borrow_mut();
            link.pump = None;
            link.failures = link.failures.saturating_add(1);
            link.retry_at = Some(Instant::now() + retry_delay(link.failures));
        }
        self.state.borrow_mut().mark_unavailable();
        // No reply can arrive on a dead bus, so the writes still waiting are abandoned.
        self.pending_device_ops.borrow_mut().clear();
    }

    /// Instant of the next reconnect attempt; `None` while the bus is connected. The wake lists arm
    /// this deadline, so a bus that returns is picked up without polling.
    #[must_use]
    pub fn next_reconnect_at(&self) -> Option<Instant> {
        let link = self.link.borrow();
        if link.pump.is_some() {
            return None;
        }
        link.retry_at
    }

    /// Time until the next reconnect attempt; `None` while the bus is connected.
    #[must_use]
    pub fn next_retry_in(&self, now: Instant) -> Option<Duration> {
        self.next_reconnect_at()
            .map(|at| at.saturating_duration_since(now))
    }

    /// The instant the in-flight `GetManagedObjects` expires, or `None` when none is in flight. A lost
    /// reply sends no bus event, so the loop wakes at this instant and calls `expire_objects` there.
    #[must_use]
    pub fn next_objects_deadline(&self) -> Option<Instant> {
        self.state
            .borrow()
            .pending
            .map(|(_, sent)| sent + PENDING_TIMEOUT)
    }

    /// Expires an overdue object list and asks for it again, so a lost reply is recovered without
    /// waiting for unrelated bus traffic. A request that fails on a live connection means that
    /// connection is unusable: it is dropped, and the bounded reconnect re-subscribes (which asks again).
    pub fn expire_objects(&self, now: Instant) {
        let stale = {
            let mut state = self.state.borrow_mut();
            state.expire_pending(now);
            state.objects_stale
        };
        if stale && let Err(error) = self.request_objects() {
            eprintln!("flamewm-integrations-linux: bluetooth object list request failed: {error}");
            self.lose_bus();
        }
    }

    /// Adds the signal rules and requests the object list. The replies arrive through `on_ready`.
    fn subscribe(&self) -> FlameResult<()> {
        let link = self.link.borrow();
        let Some(pump) = link.pump.as_ref() else {
            return Ok(());
        };
        pump.send(add_match_message(MATCH_PROPERTIES)?)?;
        pump.send(add_match_message(MATCH_OBJECTS)?)?;
        pump.send(add_match_message(MATCH_OWNER)?)?;
        self.request_objects()
    }

    /// Requests the object list and remembers its serial so only that reply replaces the state.
    fn request_objects(&self) -> FlameResult<()> {
        let link = self.link.borrow();
        let Some(pump) = link.pump.as_ref() else {
            return Ok(());
        };
        let serial = pump.send(managed_objects_message()?)?;
        let mut state = self.state.borrow_mut();
        state.pending = Some((serial, Instant::now()));
        state.objects_stale = false;
        Ok(())
    }

    /// Bus readiness; a dormant socket stands in while the system bus is absent.
    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.dormant.watch(self.link.borrow().pump.as_ref())
    }

    /// Counter of snapshot-visible state changes. Equal values mean `snapshot()` would return the
    /// same content, so callers can skip it. A changed rfkill block bumps it via `refresh_rfkill`.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.state.borrow().revision
    }

    /// Re-reads the rfkill switches of the adapter `BlueZ` reports. The caller runs it on each kernel
    /// `rfkill` uevent, and `on_ready` runs it when the observed adapter changes, so a block applied or
    /// lifted after startup is seen. The revision moves only when the flag changes.
    pub fn refresh_rfkill(&self) {
        let path = self.state.borrow().adapter_path.clone();
        let adapter = path.rsplit('/').next().unwrap_or(DEFAULT_ADAPTER);
        let blocked = adapter_rfkill_blocked_in(&self.rfkill_root, adapter);
        *self.rfkill_adapter.borrow_mut() = path;
        if self.rfkill_blocked.get() != blocked {
            self.rfkill_blocked.set(blocked);
            self.state.borrow_mut().bump();
        }
    }

    /// Re-reads rfkill only when the observed adapter differs from the one it was last read for.
    fn sync_rfkill_adapter(&self) {
        let changed = self.state.borrow().adapter_path != *self.rfkill_adapter.borrow();
        if changed {
            self.refresh_rfkill();
        }
    }

    /// Latest adapter and device state. Empty and unpowered until the first reply arrives.
    #[must_use]
    pub fn snapshot(&self) -> BluetoothSnapshot {
        let shared = self.state.borrow().cached_snapshot();
        let mut snapshot = (*shared).clone();
        let blocked = self.rfkill_blocked.get();
        if blocked {
            snapshot.available = false;
        }
        snapshot.blocked = blocked;
        snapshot
    }

    /// Consumes every queued reply in one bounded turn so none stays queued on the connection.
    /// Error replies are logged once each; the `GetManagedObjects` reply and signals update the
    /// snapshot; other successful replies are dropped as expected.
    ///
    /// A dead system bus stays readable (EOF/hangup) forever, so a read failure or a closed peer
    /// drops the pump here: the watch falls back to the dormant fd, the mirror is cleared and the
    /// in-file reconnect is armed. Returning `Ok` keeps the reactor from re-reporting the dead fd.
    pub fn on_ready(&self) -> FlameResult<usize> {
        self.state.borrow_mut().expire_pending(Instant::now());
        let (drained, connected) = {
            let link = self.link.borrow();
            let Some(pump) = link.pump.as_ref() else {
                return Ok(0);
            };
            let drained = pump.on_ready(|message| {
                if let Some(line) = reply_log_line(message) {
                    eprintln!("flamewm-integrations-linux: {line}");
                }
                if let Some(failed) = self.settle_device_op(message) {
                    notify_device_failure(&failed, message);
                }
                let consumed = match self.state.borrow_mut().absorb(message) {
                    Ok(consumed) => consumed,
                    Err(error) => {
                        eprintln!("flamewm-integrations-linux: bluetooth state: {error}");
                        true
                    }
                };
                if consumed || is_reply(message) {
                    MessageDisposition::Handled
                } else {
                    MessageDisposition::Unhandled
                }
            });
            (drained, pump.is_connected())
        };
        let count = match drained {
            Ok(count) => count,
            Err(error) => {
                self.lose_bus();
                eprintln!(
                    "flamewm-integrations-linux: bluetooth read failed, retrying later: {error}"
                );
                return Ok(0);
            }
        };
        if !connected {
            self.lose_bus();
            eprintln!("flamewm-integrations-linux: bluetooth bus closed, retrying later");
            return Ok(0);
        }
        let refresh_objects = {
            let mut state = self.state.borrow_mut();
            std::mem::take(&mut state.owner_changed) || state.objects_stale
        };
        if refresh_objects {
            // The match rules survive a daemon restart on the bus; only the object list is stale.
            // An abandoned list (no reply within `PENDING_TIMEOUT`) is asked for again here too.
            self.request_objects()?;
        }
        self.sync_rfkill_adapter();
        self.restore_startup_power();
        Ok(count)
    }

    /// Applies a persisted "off" once, on the first adapter observation. `BlueZ` `AutoEnable` powers
    /// the adapter on at boot; this undoes it only when the user chose off and has not toggled since.
    fn restore_startup_power(&self) {
        let (available, powered) = {
            let state = self.state.borrow();
            (state.available, state.powered)
        };
        if let Some(want) = self.pending_power.get().filter(|_| available) {
            self.pending_power.set(None);
            if want != powered
                && let Err(error) = self.request_power(want)
            {
                eprintln!(
                    "flamewm-integrations-linux: bluetooth deferred power request failed: {error}"
                );
            }
        }
        let due = self.power_restore.borrow_mut().power_off_due(
            self.power_intent,
            available,
            powered,
            self.user_power_toggled.get(),
        );
        if due && let Err(error) = self.request_power(false) {
            eprintln!("flamewm-integrations-linux: bluetooth restore power-off failed: {error}");
        }
    }

    /// Sends one operation and returns its serial. The reply is consumed by `on_ready`.
    pub fn request(&self, op: DeviceOp, adapter: &str, address: &str) -> FlameResult<u32> {
        let link = self.link.borrow();
        let pump = link
            .pump
            .as_ref()
            .ok_or_else(|| FlameError::unavailable("system bus unavailable"))?;
        pump.send(device_op_message(op, adapter, address)?)
    }

    /// Forgets the device write that `reply` answers. Returns it only when the reply is an error,
    /// so the caller can name the device; a successful reply just retires the entry.
    fn settle_device_op(&self, reply: &Message) -> Option<PendingDeviceOp> {
        let serial = reply.get_reply_serial()?;
        let settled = self.pending_device_ops.borrow_mut().take(serial)?;
        (reply.msg_type() == MessageType::Error).then_some(settled)
    }

    /// Shared `SystemAction::BluetoothDevice` seam for every compositor backend.
    pub fn perform_action(
        &self,
        action: &flamewm_api::system::BluetoothDeviceAction,
    ) -> FlameResult<()> {
        let state = self.state.borrow();
        // A named adapter wins when it resolves to a device path; otherwise fall back
        // to the legacy address-only search across every adapter.
        let adapter = if !action.adapter.is_empty()
            && device_object_path(&action.adapter, &action.address).is_ok()
        {
            action.adapter.clone()
        } else {
            state
                .devices
                .keys()
                .find(|path| address_from_path(path).eq_ignore_ascii_case(&action.address))
                .and_then(|path| path.strip_prefix("/org/bluez/")?.split('/').next())
                .unwrap_or_else(|| {
                    state
                        .adapter_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(DEFAULT_ADAPTER)
                })
                .to_owned()
        };
        let device = device_label(&state, &action.address);
        drop(state);
        let serial = self.request(action.op, &adapter, &action.address)?;
        // The reply is handled on this thread by `on_ready`, so the entry is in place before it.
        self.pending_device_ops
            .borrow_mut()
            .remember(serial, action.op, device);
        Ok(())
    }

    /// Whether the selected adapter is discovering, as last reported by `BlueZ`
    /// (a pending `StartDiscovery` reply does not count until it succeeds).
    #[must_use]
    pub fn discovering(&self) -> bool {
        let state = self.state.borrow();
        state
            .discovering
            .get(&state.adapter_path)
            .copied()
            .unwrap_or(false)
    }

    /// Starts or stops discovery on the selected adapter. Returns `true` only when a call
    /// was sent: repeats of the reported or already in-flight state are deduped per adapter,
    /// and a start against an unavailable, unpowered or rfkill-blocked adapter sends nothing.
    /// `BlueZ` reference-counts discovery sessions per client, so a stop is sent only when
    /// this facade owns the session it started.
    pub fn set_discovering(&self, want: bool) -> FlameResult<bool> {
        let adapter = {
            let mut state = self.state.borrow_mut();
            state.expire_pending(Instant::now());
            if want && (!state.available || !state.powered || self.rfkill_blocked.get()) {
                return Ok(false);
            }
            if state.discovery_settled(&state.adapter_path, want) {
                return Ok(false);
            }
            if !want && !state.owns_discovery(&state.adapter_path) {
                return Ok(false);
            }
            state.adapter_path.clone()
        };
        let name = adapter
            .rsplit('/')
            .next()
            .ok_or_else(|| FlameError::invalid("bluetooth adapter name"))?;
        let message = discovery_message(name, want)?;
        let link = self.link.borrow();
        let pump = link
            .pump
            .as_ref()
            .ok_or_else(|| FlameError::unavailable("system bus unavailable"))?;
        let serial = pump.send(message)?;
        let mut state = self.state.borrow_mut();
        state
            .discovery_pending
            .insert(serial, (adapter, want, Instant::now()));
        state.cap_discovery_pending();
        Ok(true)
    }

    /// Stops discovery owned by this facade, for orderly close. A daemon that already
    /// lost the bus name has cleared the session in `absorb`, so this sends nothing then.
    pub fn shutdown(&self) -> FlameResult<()> {
        self.set_discovering(false).map(|_| ())
    }

    /// User-explicit power request (quick controls, control protocol). Persists the choice so the
    /// next session restores it; observed `Powered` remains signal-authoritative.
    pub fn set_powered(&self, powered: bool) -> FlameResult<()> {
        self.user_power_toggled.set(true);
        if let Some(path) = &self.power_store
            && let Err(error) = bluetooth_power::save(path, PowerIntent::from_powered(powered))
        {
            eprintln!("flamewm-integrations-linux: bluetooth power choice not saved: {error}");
        }
        if !self.state.borrow().available {
            // Not seen yet: keep the choice for the first observation instead of dropping it.
            self.pending_power.set(Some(powered));
            return Ok(());
        }
        // A change the radio switch forbids must fail visibly, not return Ok as if it applied.
        if self.rfkill_blocked.get() && self.state.borrow().powered != powered {
            return Err(FlameError::unavailable(RFKILL_BLOCKED));
        }
        self.request_power(powered)
    }

    /// Non-persisted power request for airplane mode, which restores its own saved state.
    pub fn set_powered_transient(&self, powered: bool) -> FlameResult<()> {
        self.request_power(powered)
    }

    fn request_power(&self, powered: bool) -> FlameResult<()> {
        // Powering off ends any session this facade started; stop it explicitly first.
        if !powered {
            let _ = self.set_discovering(false);
        }
        let state = self.state.borrow();
        if !state.available || state.powered == powered {
            return Ok(());
        }
        if self.rfkill_blocked.get() {
            // A blocked radio cannot be powered on: report that instead of a silent success. A
            // power-off on a blocked radio needs no bus call, so it stays a quiet no-op.
            return if powered {
                Err(FlameError::unavailable(RFKILL_BLOCKED))
            } else {
                Ok(())
            };
        }
        let link = self.link.borrow();
        let Some(pump) = link.pump.as_ref() else {
            return Err(FlameError::unavailable("system bus unavailable"));
        };
        let mut message = method_call(&state.adapter_path, PROPERTIES_INTERFACE, SET)?;
        message.append_items(&[
            MessageItem::Str(ADAPTER_INTERFACE.to_owned()),
            MessageItem::Str("Powered".to_owned()),
            MessageItem::Variant(Box::new(MessageItem::Bool(powered))),
        ]);
        pump.send(message).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::MessageType;
    use dbus::arg::messageitem::MessageItemArray;
    use dbus::strings::{ErrorName, Signature};

    const MAC: &str = "aa:bb:cc:dd:ee:ff";
    const ADAPTER: &str = "/org/bluez/hci0";
    const DEV_KEYBOARD: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
    const DEV_SPEAKER: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_02";
    const DEV_NEW: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_03";

    fn strs(text: &str) -> MessageItem {
        MessageItem::Str(text.to_owned())
    }

    fn props(pairs: Vec<(&str, MessageItem)>) -> MessageItem {
        let items = pairs
            .into_iter()
            .map(|(key, value)| (strs(key), MessageItem::Variant(Box::new(value))))
            .collect();
        MessageItem::new_dict(items).expect("a{sv}")
    }

    #[test]
    fn device_failure_summary_names_the_action_and_the_device() {
        assert_eq!(
            device_failure_summary(DeviceOp::Connect, "Speaker"),
            "Could not connect to Speaker"
        );
        assert_eq!(
            device_failure_summary(DeviceOp::Pair, "Keyboard"),
            "Could not pair with Keyboard"
        );
        assert_eq!(
            device_failure_summary(DeviceOp::SetTrusted(false), "Mouse"),
            "Could not untrust Mouse"
        );
    }

    #[test]
    fn pending_device_ops_settle_only_their_serial_and_stay_bounded() {
        let mut pending = PendingDeviceOps::default();
        pending.remember(7, DeviceOp::Connect, "Speaker".to_owned());
        assert_eq!(pending.take(8), None);
        assert_eq!(
            pending.take(7).map(|op| op.device),
            Some("Speaker".to_owned())
        );
        assert_eq!(pending.take(7), None, "a reply settles its write once");

        for serial in 0..(PENDING_DEVICE_OPS_MAX as u32 + 4) {
            pending.remember(serial, DeviceOp::Pair, format!("dev{serial}"));
        }
        assert_eq!(pending.0.len(), PENDING_DEVICE_OPS_MAX);
        assert_eq!(pending.take(0), None, "the oldest write was dropped");
        assert!(pending.take(4).is_some());

        pending.clear();
        assert_eq!(pending.0.len(), 0);
    }

    #[test]
    fn device_name_prefers_alias_then_name_and_skips_empty() {
        let both = [props(vec![
            ("Name", strs("K")),
            ("Alias", strs("Keyboard")),
        ])];
        assert_eq!(device_name(&both).as_deref(), Some("Keyboard"));
        let empty_alias = [props(vec![("Name", strs("K")), ("Alias", strs(""))])];
        assert_eq!(device_name(&empty_alias).as_deref(), Some("K"));
        assert_eq!(device_name(&[MessageItem::Bool(true)]), None);
        assert_eq!(device_name(&[]), None);
    }

    fn object(path: &str, interfaces: Vec<(&str, MessageItem)>) -> (MessageItem, MessageItem) {
        let ifaces = interfaces
            .into_iter()
            .map(|(name, values)| (strs(name), values))
            .collect();
        (
            MessageItem::ObjectPath(Path::new(path.to_owned()).expect("path")),
            MessageItem::new_dict(ifaces).expect("a{sa{sv}}"),
        )
    }

    /// Adapter powered, two devices on hci0, one device on hci1 and one GATT child object.
    fn fixture() -> MessageItem {
        MessageItem::new_dict(vec![
            object(
                ADAPTER,
                vec![(
                    ADAPTER_INTERFACE,
                    props(vec![("Powered", MessageItem::Bool(true))]),
                )],
            ),
            object(
                DEV_KEYBOARD,
                vec![(
                    DEVICE_INTERFACE,
                    props(vec![
                        ("Alias", strs("Keyboard")),
                        ("Name", strs("K")),
                        ("Icon", strs("input-keyboard")),
                        ("Paired", MessageItem::Bool(true)),
                        ("Trusted", MessageItem::Bool(true)),
                        ("Connected", MessageItem::Bool(false)),
                    ]),
                )],
            ),
            object(
                DEV_SPEAKER,
                vec![(
                    DEVICE_INTERFACE,
                    props(vec![
                        ("Name", strs("Speaker")),
                        ("Paired", MessageItem::Bool(false)),
                        ("Trusted", MessageItem::Bool(false)),
                        ("Connected", MessageItem::Bool(false)),
                    ]),
                )],
            ),
            object(
                "/org/bluez/hci1/dev_AA_BB_CC_DD_EE_09",
                vec![(
                    DEVICE_INTERFACE,
                    props(vec![("Alias", strs("Other adapter"))]),
                )],
            ),
            object(
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01/service0001",
                vec![("org.bluez.GattService1", props(vec![("UUID", strs("x"))]))],
            ),
        ])
        .expect("a{oa{sa{sv}}}")
    }

    fn reply_with(body: MessageItem, serial: u32) -> Message {
        let mut call = managed_objects_message().expect("call");
        call.set_serial(serial);
        let mut reply = Message::new_method_return(&call).expect("return");
        reply.append_items(&[body]);
        reply
    }

    fn fixture_state() -> BluetoothState {
        BluetoothState::from_managed_objects(ADAPTER, &[fixture()]).expect("state")
    }

    fn changed_signal(path: &str, interface: &str, changed: MessageItem) -> Message {
        let mut signal =
            Message::new_signal(path, PROPERTIES_INTERFACE, "PropertiesChanged").expect("signal");
        let invalidated = MessageItem::Array(
            MessageItemArray::new(Vec::new(), Signature::new("as").expect("as")).expect("array"),
        );
        signal.append_items(&[strs(interface), changed, invalidated]);
        signal
    }

    #[test]
    fn device_path_normalises_address_and_adapter() {
        assert_eq!(
            device_object_path(DEFAULT_ADAPTER, MAC).expect("path"),
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"
        );
    }

    #[test]
    fn malformed_adapter_or_address_is_rejected() {
        for adapter in ["", "hci", "eth0", "hci0/../x", "../hci0"] {
            assert!(device_object_path(adapter, MAC).is_err(), "{adapter}");
        }
        for address in [
            "",
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:GG",
            "AA_BB_CC_DD_EE_FF",
            "AA:BB:CC:DD:EE:FF/..",
            "AA:BB:CC:DD:EE:FF:00",
        ] {
            assert!(
                device_object_path(DEFAULT_ADAPTER, address).is_err(),
                "{address}"
            );
        }
    }

    #[test]
    fn pair_is_a_device_method_call_without_arguments() {
        let message = device_op_message(DeviceOp::Pair, DEFAULT_ADAPTER, MAC).expect("pair");
        assert_eq!(
            message.path().as_deref(),
            Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF")
        );
        assert_eq!(message.interface().as_deref(), Some(DEVICE_INTERFACE));
        assert_eq!(message.member().as_deref(), Some("Pair"));
        assert_eq!(message.msg_type(), MessageType::MethodCall);
        assert_eq!(message.get_items().len(), 0);
    }

    #[test]
    fn connect_and_disconnect_are_device_method_calls_without_arguments() {
        let cases = [
            (DeviceOp::Connect, "Connect"),
            (DeviceOp::Disconnect, "Disconnect"),
        ];
        for (op, member) in cases {
            let message = device_op_message(op, DEFAULT_ADAPTER, MAC).expect("connect op");
            assert_eq!(
                message.path().as_deref(),
                Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF")
            );
            assert_eq!(message.interface().as_deref(), Some(DEVICE_INTERFACE));
            assert_eq!(message.member().as_deref(), Some(member));
            assert_eq!(message.msg_type(), MessageType::MethodCall);
            assert_eq!(message.get_items().len(), 0);
        }
    }

    #[test]
    fn trusted_is_set_through_properties_with_bool_variant() {
        let message =
            device_op_message(DeviceOp::SetTrusted(true), DEFAULT_ADAPTER, MAC).expect("trust");
        assert_eq!(message.interface().as_deref(), Some(PROPERTIES_INTERFACE));
        assert_eq!(message.member().as_deref(), Some(SET));
        let items = message.get_items();
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[0], MessageItem::Str(s) if s == DEVICE_INTERFACE));
        assert!(matches!(&items[1], MessageItem::Str(s) if s == TRUSTED));
        assert!(matches!(
            &items[2],
            MessageItem::Variant(inner) if matches!(**inner, MessageItem::Bool(true))
        ));
    }

    #[test]
    fn remove_targets_adapter_with_device_object_path() {
        let message = device_op_message(DeviceOp::Remove, DEFAULT_ADAPTER, MAC).expect("remove");
        assert_eq!(message.path().as_deref(), Some("/org/bluez/hci0"));
        assert_eq!(message.interface().as_deref(), Some(ADAPTER_INTERFACE));
        assert_eq!(message.member().as_deref(), Some("RemoveDevice"));
        assert!(matches!(
            message.get_items().as_slice(),
            [MessageItem::ObjectPath(p)] if &**p == "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"
        ));
    }

    #[test]
    fn list_requests_are_pure_method_calls() {
        let list = managed_objects_message().expect("list");
        assert_eq!(list.path().as_deref(), Some("/"));
        assert_eq!(list.interface().as_deref(), Some(OBJECT_MANAGER_INTERFACE));
        assert_eq!(list.member().as_deref(), Some("GetManagedObjects"));
        assert_eq!(list.msg_type(), MessageType::MethodCall);

        let rule = add_match_message(MATCH_OBJECTS).expect("match");
        assert_eq!(rule.path().as_deref(), Some(DBUS_PATH));
        assert_eq!(rule.interface().as_deref(), Some(DBUS_SERVICE));
        assert_eq!(rule.member().as_deref(), Some("AddMatch"));
        assert!(matches!(
            rule.get_items().as_slice(),
            [MessageItem::Str(s)] if s == MATCH_OBJECTS
        ));
    }

    #[test]
    fn managed_objects_reply_yields_powered_and_scoped_devices() {
        let snapshot =
            parse_managed_objects(&reply_with(fixture(), 1), DEFAULT_ADAPTER).expect("parse");
        assert!(snapshot.powered);
        assert_eq!(
            snapshot.devices,
            vec![
                Device {
                    path: DEV_KEYBOARD.to_owned(),
                    adapter: DEFAULT_ADAPTER.to_owned(),
                    address: "AA:BB:CC:DD:EE:01".to_owned(),
                    name: "Keyboard".to_owned(),
                    icon: "input-keyboard".to_owned(),
                    paired: true,
                    trusted: true,
                    connected: false,
                },
                Device {
                    path: DEV_SPEAKER.to_owned(),
                    adapter: DEFAULT_ADAPTER.to_owned(),
                    address: "AA:BB:CC:DD:EE:02".to_owned(),
                    name: "Speaker".to_owned(),
                    icon: String::new(),
                    paired: false,
                    trusted: false,
                    connected: false,
                },
            ]
        );
    }

    #[test]
    fn malformed_managed_objects_body_is_rejected() {
        let reply = reply_with(strs("not objects"), 1);
        assert!(parse_managed_objects(&reply, DEFAULT_ADAPTER).is_err());
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        state.pending = Some((4, Instant::now()));
        let reply = reply_with(strs("not objects"), 4);
        assert!(state.absorb(&reply).is_err());
        assert_eq!(state.pending, None);
        assert_eq!(state.devices.len(), 0);
    }

    #[test]
    fn abandoned_object_list_is_flagged_only_at_its_deadline() {
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        let sent = Instant::now();
        state.pending = Some((9, sent));
        state.expire_pending(
            (sent + PENDING_TIMEOUT)
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        assert_eq!(state.pending, Some((9, sent)));
        assert!(!state.objects_stale);
        state.expire_pending(sent + PENDING_TIMEOUT);
        assert_eq!(state.pending, None);
        assert!(state.objects_stale);
    }

    #[test]
    fn invalidated_powered_ends_discovery_like_a_power_off_change() {
        let mut state = fixture_state();
        state.discovering.insert(ADAPTER.to_owned(), true);
        state.owned_discovery.insert(ADAPTER.to_owned());
        let mut signal = Message::new_signal(ADAPTER, PROPERTIES_INTERFACE, "PropertiesChanged")
            .expect("signal");
        let invalidated = MessageItem::Array(
            MessageItemArray::new(vec![strs("Powered")], Signature::new("as").expect("as"))
                .expect("array"),
        );
        signal.append_items(&[
            strs(ADAPTER_INTERFACE),
            props(vec![("Class", MessageItem::UInt32(0))]),
            invalidated,
        ]);
        let revision = state.revision;
        assert!(state.apply_signal(&signal));
        assert!(!state.powered);
        assert!(!state.discovering.contains_key(ADAPTER));
        assert!(!state.owned_discovery.contains(ADAPTER));
        assert!(!state.snapshot().discovering);
        assert_ne!(state.revision, revision);
    }

    #[test]
    fn properties_changed_updates_device_flags_and_adapter_power() {
        let mut state = fixture_state();
        let connected = changed_signal(
            DEV_KEYBOARD,
            DEVICE_INTERFACE,
            props(vec![("Connected", MessageItem::Bool(true))]),
        );
        assert!(state.apply_signal(&connected));
        let powered_off = changed_signal(
            ADAPTER,
            ADAPTER_INTERFACE,
            props(vec![("Powered", MessageItem::Bool(false))]),
        );
        assert!(state.apply_signal(&powered_off));
        let snapshot = state.snapshot();
        assert!(!snapshot.powered);
        assert!(snapshot.devices[0].connected);
        assert!(!snapshot.devices[1].connected);
    }

    #[test]
    fn interfaces_added_and_removed_track_devices() {
        let mut state = fixture_state();
        let mut added =
            Message::new_signal("/", OBJECT_MANAGER_INTERFACE, "InterfacesAdded").expect("added");
        let (path, ifaces) = object(
            DEV_NEW,
            vec![(DEVICE_INTERFACE, props(vec![("Alias", strs("Mouse"))]))],
        );
        added.append_items(&[path, ifaces]);
        assert!(state.apply_signal(&added));
        assert_eq!(state.snapshot().devices.len(), 3);
        assert_eq!(state.snapshot().devices[2].name, "Mouse");

        let mut removed = Message::new_signal("/", OBJECT_MANAGER_INTERFACE, "InterfacesRemoved")
            .expect("removed");
        removed.append_items(&[
            MessageItem::ObjectPath(Path::new(DEV_NEW.to_owned()).expect("path")),
            MessageItem::new_array(vec![strs(DEVICE_INTERFACE)]).expect("array"),
        ]);
        assert!(state.apply_signal(&removed));
        assert_eq!(state.snapshot().devices.len(), 2);
    }

    #[test]
    fn adapter_removal_clears_discovery_while_it_was_powered() {
        let mut state = fixture_state();
        let discovering_on = changed_signal(
            ADAPTER,
            ADAPTER_INTERFACE,
            props(vec![("Discovering", MessageItem::Bool(true))]),
        );
        assert!(state.apply_signal(&discovering_on));
        assert!(state.snapshot().discovering);

        let mut removed = Message::new_signal("/", OBJECT_MANAGER_INTERFACE, "InterfacesRemoved")
            .expect("removed");
        removed.append_items(&[
            MessageItem::ObjectPath(Path::new(ADAPTER.to_owned()).expect("path")),
            MessageItem::new_array(vec![strs(ADAPTER_INTERFACE)]).expect("array"),
        ]);
        assert!(state.apply_signal(&removed));
        let snapshot = state.snapshot();
        assert!(!snapshot.available);
        assert!(!snapshot.discovering);
    }

    #[test]
    fn unrelated_signal_is_not_consumed() {
        let mut state = fixture_state();
        let signal = Message::new_signal("/", "org.example.Other", "Ping").expect("signal");
        assert!(!state.apply_signal(&signal));
    }

    #[test]
    fn only_the_pending_serial_replaces_the_list() {
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        state.pending = Some((2, Instant::now()));
        assert!(!state.absorb(&reply_with(fixture(), 1)).expect("stale"));
        assert_eq!(state.devices.len(), 0);
        assert!(state.absorb(&reply_with(fixture(), 2)).expect("fresh"));
        assert_eq!(state.pending, None);
        assert_eq!(state.snapshot().devices.len(), 2);
        assert!(state.snapshot().powered);
    }

    #[test]
    fn error_reply_to_pending_list_clears_pending_without_state_change() {
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        let mut call = managed_objects_message().expect("call");
        call.set_serial(3);
        state.pending = Some((3, Instant::now()));
        let name = ErrorName::new("org.freedesktop.DBus.Error.ServiceUnknown").expect("name");
        let err = call.error(&name, c"Service unknown");
        assert!(state.absorb(&err).expect("absorb"));
        assert_eq!(state.pending, None);
        assert_eq!(state.devices.len(), 0);
    }

    #[test]
    fn expired_expectations_drop_and_late_reply_is_ignored() {
        let now = Instant::now();
        let stale = now
            .checked_sub(PENDING_TIMEOUT + Duration::from_secs(1))
            .unwrap();
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        state.pending = Some((5, stale));
        state
            .discovery_pending
            .insert(6, (ADAPTER.to_owned(), true, stale));
        state
            .discovery_pending
            .insert(7, (ADAPTER.to_owned(), true, now));
        state.expire_pending(now);
        assert_eq!(state.pending, None);
        assert_eq!(
            state.discovery_pending.keys().copied().collect::<Vec<_>>(),
            [7]
        );
        // A late reply for the expired list serial no longer matches and changes nothing.
        assert!(!state.absorb(&reply_with(fixture(), 5)).expect("late"));
        assert_eq!(state.devices.len(), 0);
    }

    #[test]
    fn stop_is_only_for_a_discovery_session_this_facade_started() {
        let mut state = BluetoothState::new(ADAPTER.to_owned());
        // Another client's session: BlueZ reports it, but no start of ours is in flight.
        state.discovering.insert(ADAPTER.to_owned(), true);
        assert!(!state.owns_discovery(ADAPTER));

        // Our start is in flight, then its success reply makes the session ours.
        let mut start = discovery_message(DEFAULT_ADAPTER, true).expect("start");
        start.set_serial(9);
        state
            .discovery_pending
            .insert(9, (ADAPTER.to_owned(), true, Instant::now()));
        assert!(state.owns_discovery(ADAPTER));
        let reply = Message::new_method_return(&start).expect("return");
        assert!(state.absorb(&reply).expect("absorb"));
        assert!(state.owns_discovery(ADAPTER));

        // BlueZ ending the session clears ownership, so no later stop is sent for it.
        let ended = changed_signal(
            ADAPTER,
            ADAPTER_INTERFACE,
            props(vec![("Discovering", MessageItem::Bool(false))]),
        );
        assert!(state.apply_signal(&ended));
        assert!(!state.owns_discovery(ADAPTER));

        // Our stop succeeds while another client still discovers: ownership ends, but the
        // reported state waits for BlueZ's own signal instead of being forced to false.
        state.discovering.insert(ADAPTER.to_owned(), true);
        state.owned_discovery.insert(ADAPTER.to_owned());
        let mut stop = discovery_message(DEFAULT_ADAPTER, false).expect("stop");
        stop.set_serial(10);
        state
            .discovery_pending
            .insert(10, (ADAPTER.to_owned(), false, Instant::now()));
        let stop_reply = Message::new_method_return(&stop).expect("return");
        assert!(state.absorb(&stop_reply).expect("absorb"));
        assert!(!state.owns_discovery(ADAPTER));
        assert_eq!(state.discovering.get(ADAPTER), Some(&true));
    }

    /// Facade whose link has no pump, with the given backoff, so `on_ready`/`lose_bus` stay pure.
    fn absent_link(failures: u32, retry_at: Option<Instant>) -> RefCell<BusLink> {
        RefCell::new(BusLink {
            pump: None,
            failures,
            retry_at,
        })
    }

    /// A fresh fake `class/bluetooth` root under the temp dir; the caller removes it.
    fn fake_rfkill_root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("flamewm-rfkill-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn write_switch(root: &std::path::Path, adapter: &str, switch: &str, soft: &str) {
        let dir = root.join(adapter).join(switch);
        std::fs::create_dir_all(&dir).expect("switch dir");
        std::fs::write(dir.join("soft"), soft).expect("soft");
        std::fs::write(dir.join("hard"), "0\n").expect("hard");
    }

    #[test]
    fn rfkill_block_follows_the_sysfs_switch_between_snapshots() {
        let root = fake_rfkill_root("follow");
        write_switch(&root, "hci0", "rfkill0", "0\n");
        let control = BluetoothDeviceControl {
            link: absent_link(1, None),
            state: RefCell::new(BluetoothState::new(ADAPTER.to_owned())),
            dormant: DormantWatch::new().expect("pair"),
            rfkill_blocked: Cell::new(adapter_rfkill_blocked_in(&root, "hci0")),
            rfkill_adapter: RefCell::new(ADAPTER.to_owned()),
            rfkill_root: root.clone(),
            power_intent: None,
            power_store: None,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        };
        assert!(!control.snapshot().blocked);

        // A block applied after startup is seen by the next refresh and moves the revision.
        let unblocked = control.revision();
        write_switch(&root, "hci0", "rfkill0", "1\n");
        control.refresh_rfkill();
        assert!(control.snapshot().blocked);
        assert!(!control.snapshot().available);
        assert_ne!(control.revision(), unblocked);

        // A lifted block clears the flag without a restart.
        let blocked = control.revision();
        write_switch(&root, "hci0", "rfkill0", "0\n");
        control.refresh_rfkill();
        assert!(!control.snapshot().blocked);
        assert_ne!(control.revision(), blocked);

        // An unchanged switch leaves the revision alone, so no republish happens.
        let settled = control.revision();
        control.refresh_rfkill();
        assert_eq!(control.revision(), settled);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rfkill_reads_the_adapter_bluez_selected_not_a_fixed_hci0() {
        let root = fake_rfkill_root("hci1");
        write_switch(&root, "hci1", "rfkill2", "1\n");
        assert!(adapter_rfkill_blocked_in(&root, "hci1"));
        // hci0 has no switch here, so a hard-wired hci0 read would wrongly report "not blocked".
        assert!(!adapter_rfkill_blocked_in(&root, "hci0"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Available adapter with the given power state, blocked by rfkill, and no bus link.
    fn blocked_control(powered: bool) -> BluetoothDeviceControl {
        let control = BluetoothDeviceControl {
            link: absent_link(1, None),
            state: RefCell::new(BluetoothState::new(ADAPTER.to_owned())),
            dormant: DormantWatch::new().expect("pair"),
            rfkill_blocked: Cell::new(true),
            rfkill_adapter: RefCell::new(ADAPTER.to_owned()),
            rfkill_root: PathBuf::from(SYSFS_BLUETOOTH),
            power_intent: None,
            power_store: None,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        };
        {
            let mut state = control.state.borrow_mut();
            state.available = true;
            state.powered = powered;
        }
        control
    }

    #[test]
    fn power_on_while_rfkill_blocked_reports_unavailable() {
        let control = blocked_control(false);
        let error = control.request_power(true).expect_err("blocked radio");
        assert_eq!(error.code, flamewm_api::ErrorCode::Unavailable);
        assert!(!control.state.borrow().powered);
    }

    #[test]
    fn already_matching_power_while_rfkill_blocked_stays_ok() {
        let control = blocked_control(true);
        assert!(control.request_power(true).is_ok());
    }

    #[test]
    fn absent_bus_rejects_requests_without_panicking() {
        let dormant = DormantWatch::new().expect("pair");
        let control = BluetoothDeviceControl {
            link: absent_link(1, None),
            state: RefCell::new(BluetoothState::new(ADAPTER.to_owned())),
            dormant,
            rfkill_blocked: Cell::new(false),
            rfkill_adapter: RefCell::new(ADAPTER.to_owned()),
            rfkill_root: PathBuf::from(SYSFS_BLUETOOTH),
            power_intent: None,
            power_store: None,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        };
        assert!(
            control
                .request(DeviceOp::Pair, DEFAULT_ADAPTER, MAC)
                .is_err()
        );
        assert_eq!(control.on_ready().expect("drain"), 0);
        assert_eq!(control.snapshot(), BluetoothSnapshot::default());
    }

    #[test]
    fn shared_device_action_seam_fails_soft_without_bus() {
        let dormant = DormantWatch::new().expect("pair");
        let control = BluetoothDeviceControl {
            link: absent_link(1, None),
            state: RefCell::new(BluetoothState::new(ADAPTER.to_owned())),
            dormant,
            rfkill_blocked: Cell::new(false),
            rfkill_adapter: RefCell::new(ADAPTER.to_owned()),
            rfkill_root: PathBuf::from(SYSFS_BLUETOOTH),
            power_intent: None,
            power_store: None,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        };
        let action = flamewm_api::system::BluetoothDeviceAction::new(DeviceOp::Pair, MAC)
            .expect("valid address");
        let error = control.perform_action(&action).expect_err("no bus");
        assert_eq!(error.code, flamewm_api::ErrorCode::Unavailable);
    }

    /// Absent-bus facade with its first reconnect armed `wait` from now, as `connect()` leaves it.
    fn absent_control_armed(wait: Duration) -> BluetoothDeviceControl {
        BluetoothDeviceControl {
            link: absent_link(1, Some(Instant::now() + wait)),
            state: RefCell::new(BluetoothState::new(ADAPTER.to_owned())),
            dormant: DormantWatch::new().expect("pair"),
            rfkill_blocked: Cell::new(false),
            rfkill_adapter: RefCell::new(ADAPTER.to_owned()),
            rfkill_root: PathBuf::from(SYSFS_BLUETOOTH),
            power_intent: None,
            power_store: None,
            power_restore: RefCell::new(StartupPowerRestore::default()),
            user_power_toggled: Cell::new(false),
            pending_power: Cell::new(None),
            pending_device_ops: RefCell::new(PendingDeviceOps::default()),
        }
    }

    // REGRESSION: a dead system bus stays readable (EOF/hangup), so the facade must drop the pump
    // on a failed read and arm its own reconnect instead of letting the reactor re-report that fd.
    // MUTATION: propagating the error with `pump` kept spins a core and loses Bluetooth until
    // restart.
    #[test]
    fn lost_bus_drops_the_pump_and_arms_a_retry() {
        let control = absent_control_armed(retry_delay(1));
        {
            let mut link = control.link.borrow_mut();
            link.failures = 0;
            link.retry_at = None;
        }
        {
            let mut state = control.state.borrow_mut();
            state.available = true;
            state.powered = true;
        }
        control.lose_bus();
        assert!(control.link.borrow().pump.is_none(), "dead pump dropped");
        let snapshot = control.snapshot();
        assert!(!snapshot.available, "mirror marks the adapter unavailable");
        assert!(!snapshot.powered);
        assert_eq!(snapshot.devices, Vec::new());
        assert_eq!(control.revision(), 1, "the cleared view is visible once");
        assert_eq!(control.link.borrow().failures, 1);
        assert!(
            control.next_retry_in(Instant::now()).is_some(),
            "in-file reconnect armed"
        );
    }

    #[test]
    fn absent_bus_arms_a_bounded_retry_and_waits_for_it() {
        let mut control = absent_control_armed(retry_delay(1));
        let now = Instant::now();
        let wait = control.next_retry_in(now).expect("armed while absent");
        assert!(wait <= retry_delay(1) && wait > Duration::ZERO);
        assert!(!control.retry_if_due(now), "not due yet");
        assert!(
            control.link.borrow().pump.is_none(),
            "no connect before the deadline"
        );
    }

    // REGRESSION: a lost `GetManagedObjects` reply sends no bus event, so the object list used to be
    // re-requested only when unrelated traffic woke the loop. The deadline is now the send time plus
    // the timeout, and an overdue list is flagged and cleared exactly then.
    // MUTATION: returning `None` from `next_objects_deadline`, or flagging before the deadline, fails.
    #[test]
    fn overdue_object_list_is_flagged_at_its_deadline_without_traffic() {
        let control = absent_control_armed(Duration::ZERO);
        assert_eq!(control.next_objects_deadline(), None, "nothing in flight");
        let sent = Instant::now();
        control.state.borrow_mut().pending = Some((9, sent));
        assert_eq!(
            control.next_objects_deadline(),
            Some(sent + PENDING_TIMEOUT)
        );
        control.expire_objects(
            (sent + PENDING_TIMEOUT)
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        assert!(control.state.borrow().pending.is_some(), "not overdue yet");
        assert!(!control.state.borrow().objects_stale);
        control.expire_objects(sent + PENDING_TIMEOUT);
        assert_eq!(
            control.next_objects_deadline(),
            None,
            "expired, no deadline left"
        );
        assert!(
            control.state.borrow().objects_stale,
            "flagged so the next request is not skipped"
        );
    }

    #[test]
    fn due_retry_reports_only_a_new_connection_and_stays_armed_otherwise() {
        let mut control = absent_control_armed(Duration::ZERO);
        let later = Instant::now() + retry_delay(u32::MAX);
        let connected = control.retry_if_due(later);
        assert_eq!(connected, control.link.borrow().pump.is_some());
        if !connected {
            assert_eq!(
                control.link.borrow().failures,
                2,
                "one failed connect doubles the wait"
            );
            assert!(control.next_retry_in(later).is_some(), "still armed");
            assert_eq!(
                control.next_reconnect_at(),
                Some(later + retry_delay(2)),
                "re-armed from the caller's clock, not the wall clock"
            );
        }
    }

    // OBSERVABLE: the reconnect deadline is exactly what the wake lists arm; a dropped bus exposes it.
    // MUTATION: returning `None` from `next_reconnect_at` while absent leaves a dropped bus unwatched.
    #[test]
    fn absent_bus_exposes_its_reconnect_deadline_to_the_wake_lists() {
        let control = absent_control_armed(retry_delay(1));
        let armed = control.link.borrow().retry_at;
        assert!(armed.is_some(), "armed while absent");
        assert_eq!(control.next_reconnect_at(), armed);
    }

    #[test]
    fn replies_are_consumed_and_only_error_replies_are_logged() {
        let mut call = device_op_message(DeviceOp::Pair, DEFAULT_ADAPTER, MAC).expect("pair");
        call.set_serial(1);
        let ok = Message::new_method_return(&call).expect("return");
        assert!(is_reply(&ok));
        assert_eq!(reply_log_line(&ok), None);
        let name = ErrorName::new("org.bluez.Error.AlreadyExists").expect("name");
        let err = call.error(&name, c"Already Exists");
        assert!(is_reply(&err));
        assert_eq!(
            reply_log_line(&err).as_deref(),
            Some("bluetooth request failed: Already Exists")
        );
        assert!(!is_reply(&call));
    }

    // REGRESSION: absent inputs hide the row and arm no timer; present states keep the old
    // copy. MUTATION: treating an absent input as present shows a dead row on machines
    // without BlueZ, an adapter or with a hard-blocked radio.
    #[test]
    fn classify_no_service_hides_row_and_arms_no_timer() {
        let state = classify_bluetooth(false, true, false, true);
        assert_eq!(state, BluetoothPresence::Absent);
        assert!(!state.tray_visible());
        assert_eq!(state.status_text(), "");
        assert!(!state.timer_armed());
    }

    #[test]
    fn classify_no_adapter_hides_row_and_arms_no_timer() {
        let state = classify_bluetooth(true, false, false, false);
        assert_eq!(state, BluetoothPresence::Absent);
        assert!(!state.tray_visible());
        assert!(!state.timer_armed());
    }

    #[test]
    fn classify_rfkill_blocked_hides_row_and_arms_no_timer() {
        assert!(rfkill_is_blocked(true, false));
        assert!(rfkill_is_blocked(false, true));
        assert!(!rfkill_is_blocked(false, false));
        let state = classify_bluetooth(true, true, rfkill_is_blocked(false, true), true);
        assert_eq!(state, BluetoothPresence::Absent);
        assert!(!state.tray_visible());
        assert!(!state.timer_armed());
    }

    #[test]
    fn classify_present_powered_keeps_visible_state() {
        let on = classify_bluetooth(true, true, false, true);
        assert_eq!(on, BluetoothPresence::On);
        assert!(on.tray_visible());
        assert_eq!(on.status_text(), "");
        assert!(!on.timer_armed());
        let off = classify_bluetooth(true, true, false, false);
        assert_eq!(off, BluetoothPresence::Off);
        assert!(off.tray_visible());
        assert_eq!(off.status_text(), "Off");
        assert!(!off.timer_armed());
    }
}
