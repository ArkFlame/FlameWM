//! `NetworkManager`'s system-bus source adapter.

mod actions;
mod reply;
mod rules;
pub mod vpn;

use actions::*;
use reply::*;
use rules::*;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use std::ffi::CString;
use std::time::{Duration, Instant};

use dbus::arg::messageitem::MessageItem;
use dbus::strings::ErrorName;
use dbus::{Message, MessageType};
use flamewm_api::system::WifiProfileSnapshot;
use flamewm_api::system::{NetworkKind, NetworkSecurity, NetworkSnapshot, SystemAction};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use flamewm_dbus_reactor::{BusKind, BusPump, BusWatch, MessageDisposition};
use flamewm_integrations_core::network::{
    AccessPoint, NetworkController, NetworkIntent, NetworkStatus, security_compatible,
};

pub const NETWORK_MANAGER_SERVICE: &str = "org.freedesktop.NetworkManager";
pub const NETWORK_MANAGER_ROOT: &str = "/org/freedesktop/NetworkManager";
pub const NETWORK_MANAGER_INTERFACE: &str = "org.freedesktop.NetworkManager";
pub const DBUS_SERVICE: &str = "org.freedesktop.DBus";
pub const DBUS_ROOT: &str = "/org/freedesktop/DBus";
pub const DBUS_INTERFACE: &str = "org.freedesktop.DBus";
pub const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

/// A reply lost in transit must not leave its pending entry wedged forever.
const PENDING_TIMEOUT: Duration = Duration::from_secs(10);
/// Most unsaved access points one snapshot carries (saved and connected ones are always kept).
const MAX_VISIBLE_ACCESS_POINTS: usize = 256;
// The cap is owned by `flamewm_api::system`, shared with the shell's secret buffer.
pub use flamewm_api::system::MAX_WIFI_SECRET_BYTES;
const NAME_OWNER_CHANGED: &str = "NameOwnerChanged";
const PROPERTIES_CHANGED: &str = "PropertiesChanged";
const GET_ALL: &str = "GetAll";
const SET: &str = "Set";
const DEACTIVATE_CONNECTION: &str = "DeactivateConnection";
const ACTIVATE_CONNECTION: &str = "ActivateConnection";
const ADD_AND_ACTIVATE_CONNECTION: &str = "AddAndActivateConnection";
const GET_DEVICES: &str = "GetDevices";
const GET_ACCESS_POINTS: &str = "GetAccessPoints";
const REQUEST_SCAN: &str = "RequestScan";
const LIST_CONNECTIONS: &str = "ListConnections";
const ADD_MATCH: &str = "AddMatch";
const SECRET_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const SECRET_AGENT_INTERFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";
const SECRET_AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const SECRET_AGENT_MANAGER_INTERFACE: &str = "org.freedesktop.NetworkManager.AgentManager";
const SECRET_AGENT_IDENTIFIER: &str = "com.arkflame.FlameWM";
const REGISTER_WITH_CAPABILITIES: &str = "RegisterWithCapabilities";
const GET_SECRETS: &str = "GetSecrets";
const CANCEL_GET_SECRETS: &str = "CancelGetSecrets";
// libnm names each NMSecretAgentError nick under the SecretAgent interface, with no "Error"
// segment: "%s.%s" in src/libnm-core-impl/nm-errors.c, interface from nm-dbus-interface.h.
const USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
// NMSecretAgentGetSecretsFlags bits (src/libnm-core-public/nm-dbus-interface.h). With none of
// the interaction bits the request is a background one (no prompt): the agent answers NoSecrets.
const GET_SECRETS_FLAG_ALLOW_INTERACTION: u32 = 0x1;
const GET_SECRETS_FLAG_REQUEST_NEW: u32 = 0x2;
const GET_SECRETS_FLAG_USER_REQUESTED: u32 = 0x4;
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const UNKNOWN_INTERFACE: &str = "org.freedesktop.DBus.Error.UnknownInterface";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const SAVE_SECRETS: &str = "SaveSecrets";
const DELETE_SECRETS: &str = "DeleteSecrets";
const DELETE: &str = "Delete";
const GET_SETTINGS: &str = "GetSettings";
const UPDATE: &str = "Update";
const SETTINGS_CONNECTION_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVICE_INTERFACE: &str = "org.freedesktop.NetworkManager.Device";
const DEVICE_STATE_CHANGED: &str = "StateChanged";
// NMDeviceState values (nm-dbus-interface.h); the attempt tracker needs only these.
const DEVICE_STATE_DISCONNECTED: u32 = 30;
const DEVICE_STATE_PREPARE: u32 = 40;
const DEVICE_STATE_SECONDARIES: u32 = 90;
const DEVICE_STATE_ACTIVATED: u32 = 100;
const DEVICE_STATE_FAILED: u32 = 120;
// NMDeviceStateReason values meaning the Wi-Fi credentials were missing or rejected.
const DEVICE_REASON_NO_SECRETS: u32 = 7;
const DEVICE_REASON_SUPPLICANT_DISCONNECT: u32 = 8;
const DEVICE_REASON_SUPPLICANT_CONFIG_FAILED: u32 = 9;
const DEVICE_REASON_SUPPLICANT_FAILED: u32 = 10;
const DEVICE_REASON_SUPPLICANT_TIMEOUT: u32 = 11;
/// Minimum interval between `RequestScan` calls on one adapter. `NetworkManager` rate-limits
/// scans, so a request inside this window only earns a daemon error; the cached scan is reused.
const MIN_SCAN_INTERVAL: Duration = Duration::from_secs(10);

/// Values from a `NetworkManager` root `PropertiesChanged` signal or `GetAll` reply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkManagerProperties {
    pub networking_enabled: Option<bool>,
    pub wireless_enabled: Option<bool>,
    /// Hardware (rfkill) switch state for Wi-Fi; false means hard blocked.
    pub wireless_hardware_enabled: Option<bool>,
    pub primary_connection: Option<String>,
    pub state: Option<u32>,
    pub last_scan: Option<i64>,
    /// Root `ActiveConnections`: every active-connection path. The reconcile `GetAll` already
    /// carries it, so the VPN row flags need only the per-path `Uuid` probes.
    pub active_connections: Option<Vec<String>>,
    /// Device-level `ActiveConnection` (present on wireless device signals).
    pub active_connection: Option<String>,
    /// Device-level `ActiveAccessPoint` (present on wireless device signals).
    pub active_access_point: Option<String>,
    /// Device `Interface` name (for example `wlan0`); snapshot-visible, so a
    /// change must reach `WifiDevice`, the AP rows and the snapshot header.
    pub interface: Option<String>,
    /// Root `Connectivity` (`NMConnectivityState`); a captive portal is reported as 2.
    pub connectivity: Option<u32>,
    /// Root `ConnectivityCheckUri`: the probe URL that reaches a portal's login page.
    pub connectivity_check_uri: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkManagerProviderState {
    Disconnected,
    Started,
}

enum PendingRequest {
    AddMatch,
    ServiceOwner,
    RootProperties {
        generation: u64,
    },
    Devices {
        generation: u64,
    },
    DeviceProperties {
        generation: u64,
        device: String,
    },
    /// Resolve an active connection object to its settings profile object.
    WifiActiveProfile {
        generation: u64,
        device: String,
        active: String,
        probe: u64,
    },
    WirelessProperties {
        generation: u64,
        device: String,
    },
    AccessPoints {
        generation: u64,
        device: String,
    },
    AccessPointProperties {
        generation: u64,
        access_point: String,
        device: String,
    },
    Profiles {
        generation: u64,
        refresh_id: u64,
    },
    ProfileSettings {
        generation: u64,
        refresh_id: u64,
        profile: String,
    },
    ForgetProfile {
        generation: u64,
        profile: String,
        active: Vec<(String, String)>,
    },
    ForgetDeactivate {
        generation: u64,
    },
    ReadAutoconnect {
        generation: u64,
        profile: String,
        enabled: bool,
    },
    UpdateAutoconnect {
        generation: u64,
    },
    RegisterSecretAgent {
        generation: u64,
    },
    Scan {
        generation: u64,
    },
    /// `WirelessEnabled` property write. The target clears on the confirmed property or an error.
    SetWifiEnabled {
        target: bool,
        generation: u64,
    },
    Action,
    /// `GetConnectionByUuid` for a VPN activation; its reply queues the `ActivateConnection`.
    VpnLookup,
    /// VPN `ActivateConnection` or `DeactivateConnection`; error replies are logged, not dropped.
    VpnAction,
    /// Root `ActiveConnections` for a VPN deactivation; its reply starts the per-path UUID probe.
    VpnActiveList {
        uuid: String,
    },
    /// `Connection.Active.Uuid` of candidate `path`; `remaining` holds the paths not yet probed.
    VpnActiveUuid {
        uuid: String,
        path: String,
        remaining: Vec<String>,
    },
    /// `Connection.Active.Uuid` of one active connection, for the VPN row active flags.
    VpnRowsActiveUuid {
        generation: u64,
    },
    ActivateConnection {
        attempt: u64,
    },
    AddAndActivateSecure {
        attempt: u64,
    },
    /// Read a saved profile before its psk is replaced. Holds the password in memory only; the
    /// guard wipes it on every exit (reply, expiry, teardown or a stale-attempt drop).
    SavedSettings {
        attempt: u64,
        profile: String,
        device: String,
        access_point: String,
        secret: SecretGuard,
    },
    UpdateSavedProfile {
        attempt: u64,
        profile: String,
        device: String,
        access_point: String,
    },
}

enum Incoming {
    Reply {
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    },
    OwnerChanged {
        name: String,
        old_owner: String,
        new_owner: String,
    },
    PropertiesChanged {
        path: String,
        properties: NetworkManagerProperties,
        /// A tracked property was named in the signal's invalidated array, so its cached value is
        /// stale even when the changed dict is empty; the caller must re-read the object.
        invalidated: bool,
    },
    SecretAgent(SecretAgentCall),
    DeviceStateChanged {
        path: String,
        new_state: u32,
        reason: u32,
    },
    ProfileRemoved {
        path: String,
    },
}

struct ProfileRefresh {
    generation: u64,
    id: u64,
    remaining: usize,
    wireless: BTreeMap<String, WirelessProfile>,
    metadata: BTreeMap<String, (String, bool)>,
}

type ProfileEntry = (Option<WirelessProfile>, Option<(String, bool)>);

impl ProfileRefresh {
    /// Settles one listed profile of pass `(generation, id)` whatever its reply held: a readable
    /// identity or metadata is kept, a missing one contributes nothing to the pass.
    /// Returns true once no listed profile is left, so the pass can commit.
    fn settle(
        &mut self,
        generation: u64,
        id: u64,
        profile: String,
        (identity, metadata): (Option<WirelessProfile>, Option<(String, bool)>),
    ) -> bool {
        if self.generation != generation || self.id != id {
            return false;
        }
        if let Some(identity) = identity {
            self.wireless.insert(profile.clone(), identity);
        }
        if let Some(metadata) = metadata {
            self.metadata.insert(profile, metadata);
        }
        self.remaining = self.remaining.saturating_sub(1);
        self.remaining == 0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WifiDevice {
    interface: String,
    active_connection: String,
    /// Settings.Connection path reported by Connection.Active.Connection.
    active_profile: Option<String>,
    active_profile_probe: Option<u64>,
    active_access_point: String,
    last_scan: Option<i64>,
    /// `NMDeviceState`; scans are only requested from `DISCONNECTED` (30) or later.
    state: u32,
}

impl WifiDevice {
    fn accepts_active_profile_reply(&self, active: &str, probe: u64) -> bool {
        self.active_connection == active && self.active_profile_probe == Some(probe)
    }
}

/// Event-driven `NetworkManager` provider. Native replies and signals are sole state authority.
pub struct NetworkManagerProvider {
    pump: BusPump,
    controller: NetworkController,
    status: NetworkStatus,
    pending: BTreeMap<u32, PendingRequest>,
    /// Send time per pending serial; entries older than `PENDING_TIMEOUT` are swept in `on_ready`.
    pending_sent_at: BTreeMap<u32, Instant>,
    state: NetworkManagerProviderState,
    reconcile_pending: bool,
    wifi_devices: BTreeMap<String, WifiDevice>,
    /// Device paths in the latest `Devices` reply. Property replies for paths outside it are stale.
    listed_devices: BTreeSet<String>,
    /// Last `RequestScan` sent per wireless device path; bounds repeated scans per adapter.
    scan_requested: BTreeMap<String, Instant>,
    access_points: BTreeMap<String, AccessPointProperties>,
    /// Saved wireless profiles by settings path: raw SSID bytes plus security identity.
    wireless_profiles: BTreeMap<String, WirelessProfile>,
    wifi_profile_metadata: BTreeMap<String, (String, bool)>,
    profile_refresh: Option<ProfileRefresh>,
    next_profile_refresh: u64,
    next_active_profile_probe: u64,
    /// Requested `WirelessEnabled` target while its property write is unconfirmed.
    wifi_pending: Option<bool>,
    secret_prompt: Option<SecretPrompt>,
    secret_context: Option<SecretContext>,
    attempts: ConnectAttempts,
    /// `VPN` and `WireGuard` profiles by settings path, filled from `GetSettings` replies.
    vpn_profiles: BTreeMap<String, vpn::VpnProfile>,
    /// UUIDs of active connections, filled from the root `ActiveConnections` probe.
    vpn_active: BTreeSet<String>,
    /// The `NetworkManager` daemon's unique name. Only it may call the `SecretAgent` object.
    secret_agent_owner: crate::sender_pin::OwnerPin,
    /// Generation for which a secret-agent registration is in flight or has
    /// succeeded. `ServiceOwner` replies and `NameOwnerChanged` signals can
    /// both race to register on one appearance; this suppresses the second
    /// `RegisterWithCapabilities` call. Cleared on daemon teardown and on a
    /// registration error reply so a later appearance can retry.
    secret_agent_registration: Option<u64>,
    /// Generation and un-normalised status of the last successful controller injection. Equal
    /// state re-injected by a reply that changed nothing is skipped (see `publish_status`).
    last_injected: Option<(u64, NetworkStatus)>,
    /// Last built controller snapshot. Rebuilt only after a native event or action (see
    /// `refresh_snapshot_cache`), never on a reactor turn that saw no change.
    snapshot_cache: NetworkSnapshot,
    /// Bumped only when `snapshot_cache` content changes. Read via [`Self::revision`].
    revision: u64,
    /// Bumped whenever a wireless device reports a new `LastScan`. Strengths only move with scans.
    scan_epoch: u64,
    /// `scan_epoch` at which every access point's properties were last read. `None` forces a full read.
    ap_props_epoch: Option<u64>,
    /// An access-point row changed while handling this reactor turn. `on_ready` publishes the
    /// list once at the end of the turn, instead of once per property reply of a scan burst.
    access_points_dirty: bool,
    /// Root `Connectivity` of the current daemon instance; reset with the other daemon state.
    connectivity: u32,
    /// Root `ConnectivityCheckUri` of the current daemon instance; empty when none was reported.
    connectivity_check_uri: String,
}

impl NetworkManagerProvider {
    pub fn connect() -> FlameResult<Self> {
        Ok(Self::with_pump(BusPump::connect(BusKind::System)?))
    }

    fn with_pump(pump: BusPump) -> Self {
        let mut provider = Self {
            pump,
            controller: NetworkController::default(),
            status: NetworkStatus::default(),
            pending: BTreeMap::new(),
            pending_sent_at: BTreeMap::new(),
            state: NetworkManagerProviderState::Disconnected,
            reconcile_pending: false,
            wifi_devices: BTreeMap::new(),
            listed_devices: BTreeSet::new(),
            scan_requested: BTreeMap::new(),
            access_points: BTreeMap::new(),
            wireless_profiles: BTreeMap::new(),
            wifi_profile_metadata: BTreeMap::new(),
            profile_refresh: None,
            next_profile_refresh: 0,
            next_active_profile_probe: 0,
            wifi_pending: None,
            secret_prompt: None,
            secret_context: None,
            attempts: ConnectAttempts::default(),
            vpn_profiles: BTreeMap::new(),
            vpn_active: BTreeSet::new(),
            secret_agent_owner: crate::sender_pin::OwnerPin::default(),
            secret_agent_registration: None,
            last_injected: None,
            snapshot_cache: NetworkSnapshot::default(),
            revision: 0,
            scan_epoch: 0,
            ap_props_epoch: None,
            access_points_dirty: false,
            connectivity: 0,
            connectivity_check_uri: String::new(),
        };
        provider.snapshot_cache = provider.controller.snapshot();
        provider
    }

    /// Rebuilds the controller snapshot and bumps the revision only when its content differs
    /// from the cached one. Called after every native event batch, action and lifecycle change.
    fn refresh_snapshot_cache(&mut self) {
        let next = self.controller.snapshot();
        if next != self.snapshot_cache {
            self.snapshot_cache = next;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn start(&mut self) -> FlameResult<()> {
        if self.state == NetworkManagerProviderState::Started {
            return Ok(());
        }
        self.add_match(
            "type='signal',sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.NetworkManager'",
        )?;
        for interface in NM_PROPERTY_INTERFACES {
            self.add_match(&properties_changed_rule(interface))?;
        }
        self.add_match(
            "type='signal',sender='org.freedesktop.NetworkManager',interface='org.freedesktop.NetworkManager.Device',member='StateChanged',path_namespace='/org/freedesktop/NetworkManager'",
        )?;
        self.add_match(
            "type='signal',sender='org.freedesktop.NetworkManager',interface='org.freedesktop.NetworkManager.Settings.Connection',member='Removed',path_namespace='/org/freedesktop/NetworkManager'",
        )?;
        self.queue_service_owner_request()?;
        self.state = NetworkManagerProviderState::Started;
        self.reconcile_pending = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.state == NetworkManagerProviderState::Disconnected {
            return;
        }
        self.state = NetworkManagerProviderState::Disconnected;
        self.reconcile_pending = false;
        let _ = self.cancel_secret_context();
        self.teardown_daemon_state();
        self.secret_context = None;
        self.controller.service_vanished();
        self.status = NetworkStatus::default();
        self.refresh_snapshot_cache();
    }

    /// Drops every piece of state tied to the current `NetworkManager` daemon
    /// instance: in-flight replies, devices, cached profiles (wireless and
    /// VPN), the secret prompt, connect attempts and the last injected
    /// status. Clearing `pending` here means a late reply from the old
    /// instance finds no request in `apply_reply` and is discarded;
    /// handlers that also carry a generation re-check it against the
    /// generation bumped by `service_vanished`/`service_appeared`.
    /// Callers keep their distinct lifecycle handling (secret-context
    /// cancellation, availability, status and reconcile flags) around this.
    fn teardown_daemon_state(&mut self) {
        self.pending.clear();
        self.pending_sent_at.clear();
        self.wifi_devices.clear();
        self.listed_devices.clear();
        self.scan_requested.clear();
        self.access_points.clear();
        self.wireless_profiles.clear();
        self.wifi_profile_metadata.clear();
        self.vpn_profiles.clear();
        self.vpn_active.clear();
        self.profile_refresh = None;
        self.wifi_pending = None;
        self.secret_prompt = None;
        self.attempts.clear();
        self.last_injected = None;
        self.ap_props_epoch = None;
        self.secret_agent_registration = None;
        self.connectivity = 0;
        self.connectivity_check_uri.clear();
    }

    #[must_use]
    pub const fn state(&self) -> NetworkManagerProviderState {
        self.state
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.pump.watch_or_quiet()
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.controller.generation()
    }

    /// The cached controller snapshot. Equal [`Self::revision`] values mean the content is unchanged.
    #[must_use]
    pub fn snapshot(&self) -> NetworkSnapshot {
        self.snapshot_cache.clone()
    }

    /// Counter of published network-state changes; see [`Self::snapshot`].
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }
}

impl NetworkManagerProvider {
    /// The instant the oldest live request, or the secret-agent prompt, expires; `None` when nothing
    /// is pending. The owner wakes at it so a lost reply is swept without waiting for a bus event.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let oldest_request = self
            .pending_sent_at
            .iter()
            .filter(|(serial, _)| self.pending.contains_key(*serial))
            .map(|(_, sent)| *sent)
            .min();
        let secret_prompt = self.secret_context.as_ref().map(|context| context.sent_at);
        oldest_request
            .into_iter()
            .chain(secret_prompt)
            .min()
            .map(|sent| sent + PENDING_TIMEOUT)
    }

    /// Reissue one event-triggered root reconciliation. This is not a timer or poll operation.
    pub fn reconcile(&mut self) -> FlameResult<bool> {
        // Expiry is time-driven, so it runs on every turn, including the deadline wake that
        // `next_deadline` arms; it is not gated on a pending root reconciliation.
        self.sweep_expired_pending()?;
        if !self.reconcile_pending {
            return Ok(false);
        }
        if !self.controller.is_available() {
            return Ok(false);
        }
        self.reconcile_pending = false;
        let generation = self.controller.generation();
        let message = get_all_message(
            NETWORK_MANAGER_SERVICE,
            NETWORK_MANAGER_ROOT,
            NETWORK_MANAGER_INTERFACE,
        )?;
        self.queue(message, PendingRequest::RootProperties { generation })?;
        self.queue_devices(generation)?;
        self.queue_profiles(generation)?;
        Ok(true)
    }

    /// Rebuild the VPN rows in the status snapshot and hand them to the controller.
    pub(super) fn publish_vpn(&mut self) {
        let mut profiles = self
            .vpn_profiles
            .values()
            .map(|profile| flamewm_api::system::VpnProfileSnapshot {
                uuid: profile.uuid.clone(),
                id: profile.id.clone(),
                active: self.vpn_active.contains(&profile.uuid),
            })
            .collect::<Vec<_>>();
        profiles.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.uuid.cmp(&right.uuid))
        });
        self.status.snapshot.vpn_profiles = profiles;
        self.publish_status();
    }

    /// Apply only the reply for the current device, active object and probe.
    fn settle_wifi_active_profile(
        &mut self,
        generation: u64,
        device: &str,
        active: &str,
        probe: u64,
        profile: Option<String>,
    ) {
        if generation != self.controller.generation() {
            return;
        }
        let Some(wifi) = self.wifi_devices.get_mut(device) else {
            return;
        };
        if !wifi.accepts_active_profile_reply(active, probe) {
            return;
        }
        wifi.active_profile_probe = None;
        wifi.active_profile = profile;
        self.publish_wifi_profiles();
        self.publish_access_points();
    }

    /// Capture exact active objects before deletion. An unresolved active device
    /// could be using this profile, so wait for its identity before proceeding.
    fn wifi_active_for_forget(&self, path: &str) -> FlameResult<Vec<(String, String)>> {
        wifi_active_for_forget(&self.wifi_devices, path)
    }

    /// Only disconnect objects still associated with the confirmed profile.
    /// Deletion must have succeeded before this is called.
    fn finish_wifi_forget(
        &mut self,
        generation: u64,
        profile: &str,
        active: Vec<(String, String)>,
    ) -> FlameResult<()> {
        if generation != self.controller.generation() {
            return Ok(());
        }
        let mut disconnected = BTreeSet::new();
        for (device, connection) in active {
            if wifi_active_still_matches(&self.wifi_devices, &device, &connection, profile)
                && disconnected.insert(connection.clone())
            {
                // NetworkManager's DeactivateConnection takes the active object,
                // whereas Delete takes the settings object.
                match vpn::deactivate_connection_message(&connection).and_then(|message| {
                    self.queue(message, PendingRequest::ForgetDeactivate { generation })
                }) {
                    Ok(()) => {}
                    Err(error) => {
                        eprintln!("flamewm: Wi-Fi disconnect after forgetting failed: {error}");
                    }
                }
            }
        }
        self.queue_profiles(generation)
    }

    pub(super) fn publish_wifi_profiles(&mut self) {
        self.status.snapshot.wifi_profiles = self
            .wifi_profile_metadata
            .iter()
            .map(|(path, (id, autoconnect))| WifiProfileSnapshot {
                path: path.clone(),
                id: id.clone(),
                autoconnect: *autoconnect,
                active: self
                    .wifi_devices
                    .values()
                    .any(|device| device.active_profile.as_ref() == Some(path)),
            })
            .collect();
        self.status
            .snapshot
            .wifi_profiles
            .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.path.cmp(&b.path)));
        self.publish_status();
    }

    /// Hands `self.status` to the controller unless it is exactly what the last accepted injection
    /// carried at the same generation. A controller injection replaces its status and rebuilds the
    /// known-profile set, so skipping an identical one changes nothing it holds, while it avoids the
    /// clone, the normalisation pass and the downstream republish for a reply that changed nothing.
    /// A generation change (service appeared or vanished) always injects.
    fn publish_status(&mut self) {
        let generation = self.controller.generation();
        if self
            .last_injected
            .as_ref()
            .is_some_and(|(injected, status)| *injected == generation && *status == self.status)
        {
            return;
        }
        self.last_injected = Some((generation, self.status.clone()));
        let _ = self
            .controller
            .inject_status(self.status.clone(), generation);
    }

    /// Settles one `ProfileSettings` request of the current refresh. `None` marks an error,
    /// timeout or unreadable reply: the profile keeps its committed entry instead of dropping out
    /// of the saved list. The pass commits its saved-profile list and metadata when its last
    /// listed profile settles.
    fn settle_profile_refresh(
        &mut self,
        generation: u64,
        refresh_id: u64,
        profile: String,
        entry: Option<ProfileEntry>,
    ) {
        let entry = entry.unwrap_or_else(|| {
            (
                self.wireless_profiles.get(&profile).cloned(),
                self.wifi_profile_metadata.get(&profile).cloned(),
            )
        });
        let completed = self
            .profile_refresh
            .as_mut()
            .is_some_and(|refresh| refresh.settle(generation, refresh_id, profile, entry));
        if completed && let Some(refresh) = self.profile_refresh.take() {
            self.wireless_profiles = refresh.wireless;
            self.wifi_profile_metadata = refresh.metadata;
            self.publish_wifi_profiles();
            self.publish_access_points();
        }
    }

    /// Drops pending entries whose reply never arrived within `PENDING_TIMEOUT`
    /// and completes each expired request exactly as an error reply would in
    /// `apply_reply`: connect attempts are failed (not left busy forever),
    /// scans and Wi-Fi toggles are settled, a secret-agent registration mark
    /// is cleared for retry, and generation reads degrade the status. A late
    /// reply for a swept serial finds no entry in `apply_reply` and is
    /// discarded, so no stale generation can apply afterwards. Variants whose
    /// error reply only logs (`Action`, `ReadAutoconnect`, `UpdateAutoconnect`)
    /// hold no completion state and simply expire; a timed-out forget or
    /// disconnect queues the profile or device refresh it was waiting for.
    fn sweep_expired_pending(&mut self) -> FlameResult<()> {
        let now = Instant::now();
        if self.secret_context.as_ref().is_some_and(|context| {
            now.saturating_duration_since(context.sent_at) >= PENDING_TIMEOUT
        }) {
            self.cancel_secret_context()?;
            // The agent request is gone, so a saved-profile prompt it opened can no longer
            // be submitted; a new-network prompt is user-opened and stays.
            self.clear_saved_prompt();
        }
        let expired: Vec<u32> = self
            .pending_sent_at
            .iter()
            .filter(|(serial, sent)| {
                self.pending.contains_key(*serial)
                    && now.saturating_duration_since(**sent) >= PENDING_TIMEOUT
            })
            .map(|(serial, _)| *serial)
            .collect();
        let mut degraded = false;
        for serial in expired {
            let Some(request) = self.pending.remove(&serial) else {
                continue;
            };
            self.pending_sent_at.remove(&serial);
            match request {
                PendingRequest::AddMatch => {
                    return Err(FlameError::unavailable(
                        "NetworkManager D-Bus match subscription failed",
                    ));
                }
                PendingRequest::ActivateConnection { attempt }
                | PendingRequest::AddAndActivateSecure { attempt }
                | PendingRequest::SavedSettings { attempt, .. }
                | PendingRequest::UpdateSavedProfile { attempt, .. } => {
                    let effect = self.attempts.on_request_failed(attempt);
                    if let Err(error) = self.apply_attempt_effect(effect) {
                        eprintln!("flamewm: NetworkManager connect attempt timed out: {error}");
                    }
                }
                PendingRequest::Scan { generation } => {
                    let _ = self.controller.complete_scan(generation);
                }
                PendingRequest::SetWifiEnabled { target, generation } => {
                    // An expired older request must not clear the marker of a newer toggle in flight.
                    if generation == self.controller.generation()
                        && self.wifi_pending == Some(target)
                    {
                        self.settle_wifi_pending();
                        self.publish_status();
                    }
                }
                PendingRequest::RegisterSecretAgent { generation } => {
                    // Same guard as the error reply arm: clear the mark
                    // only when it still names this request's generation,
                    // so a late expiry cannot erase a newer mark.
                    if self.secret_agent_registration == Some(generation) {
                        self.secret_agent_registration = None;
                    }
                }
                PendingRequest::ServiceOwner => degraded = true,
                PendingRequest::RootProperties { generation }
                | PendingRequest::Devices { generation }
                | PendingRequest::DeviceProperties { generation, .. }
                | PendingRequest::WirelessProperties { generation, .. }
                | PendingRequest::AccessPoints { generation, .. }
                | PendingRequest::AccessPointProperties { generation, .. }
                | PendingRequest::Profiles { generation, .. } => {
                    degraded |= generation == self.controller.generation();
                }
                PendingRequest::WifiActiveProfile {
                    generation,
                    device,
                    active,
                    probe,
                } => {
                    self.settle_wifi_active_profile(generation, &device, &active, probe, None);
                }
                PendingRequest::ProfileSettings {
                    generation,
                    refresh_id,
                    profile,
                } => {
                    degraded |= generation == self.controller.generation();
                    self.settle_profile_refresh(generation, refresh_id, profile, None);
                }
                PendingRequest::VpnActiveUuid {
                    uuid, remaining, ..
                } => {
                    eprintln!("flamewm: NetworkManager VPN request timed out");
                    // Same continuation as the error reply. A failure must not abort the sweep.
                    if let Err(error) = self.probe_vpn_active(uuid, remaining) {
                        eprintln!("flamewm: NetworkManager VPN deactivation failed: {error}");
                    }
                }
                PendingRequest::VpnLookup
                | PendingRequest::VpnAction
                | PendingRequest::VpnActiveList { .. }
                | PendingRequest::VpnRowsActiveUuid { .. } => {
                    eprintln!("flamewm: NetworkManager VPN request timed out");
                }
                PendingRequest::ForgetProfile { generation, .. } => {
                    eprintln!("flamewm: NetworkManager Wi-Fi forget request timed out");
                    if generation == self.controller.generation() {
                        self.queue_profiles(generation)?;
                    }
                }
                PendingRequest::ForgetDeactivate { generation } => {
                    eprintln!("flamewm: NetworkManager Wi-Fi disconnect request timed out");
                    if generation == self.controller.generation() {
                        self.queue_devices(generation)?;
                    }
                }
                PendingRequest::Action
                | PendingRequest::ReadAutoconnect { .. }
                | PendingRequest::UpdateAutoconnect { .. } => {}
            }
        }
        if degraded {
            self.mark_degraded();
        }
        self.pending_sent_at
            .retain(|serial, _| self.pending.contains_key(serial));
        Ok(())
    }

    /// Drain one reactor turn and apply only native owner/property events and their replies.
    pub fn on_ready(&mut self) -> FlameResult<usize> {
        self.sweep_expired_pending()?;
        let incoming = RefCell::new(Vec::new());
        let parse_error = RefCell::new(None);
        let owner = &mut self.secret_agent_owner;
        let bus: &BusPump = &self.pump;
        let count = bus.on_ready_with_object_path(
            SECRET_AGENT_PATH,
            |message| {
                let sender = message.sender().map(|value| value.to_string());
                if !owner.allows(sender.as_deref(), std::time::Instant::now(), || {
                    crate::sender_pin::name_owner(bus, NETWORK_MANAGER_SERVICE)
                }) {
                    return MessageDisposition::Reply(crate::sender_pin::access_denied(message));
                }
                match parse_secret_agent_call(message) {
                    Ok(call) => {
                        incoming.borrow_mut().push(Incoming::SecretAgent(call));
                        MessageDisposition::Handled
                    }
                    Err(error) => {
                        *parse_error.borrow_mut() = Some(error);
                        MessageDisposition::Handled
                    }
                }
            },
            |message| {
                if let Some(event) = parse_message(message) {
                    match event {
                        Ok(event) => incoming.borrow_mut().push(event),
                        Err(error) => *parse_error.borrow_mut() = Some(error),
                    }
                    return MessageDisposition::Handled;
                }
                MessageDisposition::Unhandled
            },
        )?;
        if let Some(error) = parse_error.into_inner() {
            eprintln!(
                "flamewm-integrations-linux: NetworkManager message failed to parse; collected events still dispatched: {error}"
            );
        }
        // The snapshot can only change through a decoded event; a turn that decoded none skips the rebuild.
        let events = incoming.into_inner();
        let changed = !events.is_empty();
        dispatch_incoming(events, |event| self.apply(event));
        if std::mem::take(&mut self.access_points_dirty) {
            self.publish_access_points();
        }
        if changed {
            self.refresh_snapshot_cache();
        }
        let _ = self.reconcile()?;
        Ok(count)
    }
}

/// Applies every drained event in order. A failing event is logged by error text only (the
/// event payload can carry secrets, so it is never printed) and does not stop the batch.
fn dispatch_incoming(events: Vec<Incoming>, mut apply: impl FnMut(Incoming) -> FlameResult<()>) {
    for event in events {
        if let Err(error) = apply(event) {
            eprintln!(
                "flamewm-integrations-linux: NetworkManager event failed; remaining events still dispatched: {error}"
            );
        }
    }
}

impl NetworkManagerProvider {
    /// Derive the connected AP object path from the wireless device whose
    /// `ActiveConnection` matches the primary connection. Keyed by path, never SSID.
    fn refresh_active_access_point(&mut self) {
        let active_connection = self.status.active_path.as_str();
        let active_wifi = if active_connection.is_empty() {
            None
        } else {
            self.wifi_devices
                .values()
                .find(|wifi| wifi.active_connection == active_connection)
        };
        self.status.snapshot.active_access_point_path =
            active_wifi.map_or_else(String::new, |wifi| wifi.active_access_point.clone());
        self.status.snapshot.interface =
            active_wifi.map_or_else(String::new, |wifi| wifi.interface.clone());
        // Signal strength is the connected AP's own `Strength` property, read from the cached
        // AP properties. No connected AP (or its properties not read yet) reports 0; the
        // strongest scanned AP must never pose as the connection's strength.
        self.status.snapshot.strength_percent = active_wifi
            .and_then(|wifi| self.access_points.get(&wifi.active_access_point))
            .map_or(0, |ap| ap.strength_percent.min(100));
        // The header depends on the connected AP, so it must follow every change to the active
        // path. Recomputing it only when access points publish left "Not connected" stuck when the
        // primary connection arrived after the last AP reply.
        self.refresh_header_label();
    }

    /// Header label from the connected AP in the last published scan.
    fn refresh_header_label(&mut self) {
        self.status.snapshot.label = header_label_for_active(
            &self.status.snapshot.active_access_point_path,
            &self.status.visible_access_points,
        );
    }

    /// Report a degraded (not absent) `NetworkManager` state: the shell treats
    /// `Unknown` as visible but not enabled.
    fn mark_degraded(&mut self) {
        self.reconcile_pending = false;
        self.settle_wifi_pending();
        self.status.snapshot.availability = flamewm_api::system::ServiceAvailability::Unknown;
        self.publish_status();
    }

    fn publish_access_points(&mut self) {
        self.refresh_active_access_point();
        let mut access_points = self
            .access_points
            .iter()
            .map(|(path, properties)| AccessPoint {
                path: path.clone(),
                device_path: properties.device.clone(),
                interface: self
                    .wifi_devices
                    .get(&properties.device)
                    .map_or_else(String::new, |wifi| wifi.interface.clone()),
                ssid: properties.ssid.clone(),
                ssid_bytes: properties.ssid_bytes.clone(),
                strength_percent: properties.strength_percent,
                secured: properties.secured,
                security: properties.security,
                known: self
                    .profile_for(&properties.ssid_bytes, properties.security)
                    .is_some(),
                profile_path: self
                    .profile_for_row(path, properties)
                    .unwrap_or_default()
                    .to_owned(),
            })
            .collect::<Vec<_>>();
        access_points.sort_by(|left, right| {
            right
                .strength_percent
                .cmp(&left.strength_percent)
                .then_with(|| left.ssid.cmp(&right.ssid))
                .then_with(|| left.device_path.cmp(&right.device_path))
                .then_with(|| left.path.cmp(&right.path))
        });
        // A crowded area lists hundreds of APs and every change re-sends them all: keep the
        // strongest unknown ones, but never drop the connected one or a saved network (the connect
        // requests resolve their target in this list, and saved profiles are few).
        if access_points.len() > MAX_VISIBLE_ACCESS_POINTS {
            let active = self.status.snapshot.active_access_point_path.as_str();
            let mut unknown_kept = 0;
            access_points.retain(|ap| {
                if ap.known || (!active.is_empty() && ap.path == active) {
                    return true;
                }
                unknown_kept += 1;
                unknown_kept <= MAX_VISIBLE_ACCESS_POINTS
            });
        }
        self.status.visible_access_points = access_points;
        self.refresh_header_label();
        // `refresh_active_access_point` above already set `strength_percent` from the
        // connected AP's cached properties (0 when nothing is connected).
        self.publish_status();
    }

    /// Resolve a row to its actual active profile, or to the sole compatible saved
    /// profile. Multiple matching saved profiles must never be deleted by guessing.
    fn profile_for_row(&self, path: &str, ap: &AccessPointProperties) -> Option<&str> {
        wifi_profile_for_row(&self.wifi_devices, &self.wireless_profiles, path, ap)
    }

    /// Saved profile path whose SSID bytes and security can authenticate this access point.
    fn profile_for(&self, ssid: &[u8], security: NetworkSecurity) -> Option<&str> {
        self.wireless_profiles.iter().find_map(|(path, profile)| {
            (profile.ssid == ssid && security_compatible(profile.security, security))
                .then_some(path.as_str())
        })
    }

    /// Records the requested Wi-Fi target while its property write is unconfirmed.
    fn mark_wifi_pending(&mut self, target: bool) {
        self.wifi_pending = Some(target);
        self.status.snapshot.wifi_pending = Some(target);
    }

    /// Clears the pending Wi-Fi target: a confirmed property change or a failed write settled it.
    fn settle_wifi_pending(&mut self) {
        self.wifi_pending = None;
        self.status.snapshot.wifi_pending = None;
    }
}

/// Select an exact active profile, or a unique compatible saved profile for an
/// inactive access point. SSID collisions must never select an arbitrary profile.
fn wifi_profile_for_row<'a>(
    devices: &BTreeMap<String, WifiDevice>,
    profiles: &'a BTreeMap<String, WirelessProfile>,
    path: &str,
    ap: &AccessPointProperties,
) -> Option<&'a str> {
    let matches = |profile: &WirelessProfile| {
        profile.ssid == ap.ssid_bytes && security_compatible(profile.security, ap.security)
    };
    if let Some(device) = devices.get(&ap.device)
        && device.active_access_point == path
    {
        return profiles
            .get_key_value(device.active_profile.as_deref()?)
            .filter(|(_, profile)| matches(profile))
            .map(|(path, _)| path.as_str());
    }
    let mut matching = profiles.iter().filter(|(_, profile)| matches(profile));
    let (path, _) = matching.next()?;
    matching.next().is_none().then_some(path.as_str())
}

fn wifi_active_for_forget(
    devices: &BTreeMap<String, WifiDevice>,
    path: &str,
) -> FlameResult<Vec<(String, String)>> {
    let mut active = Vec::new();
    for (device_path, device) in devices {
        if device.active_connection.is_empty() || device.active_connection == "/" {
            continue;
        }
        let Some(profile) = device.active_profile.as_deref() else {
            return Err(FlameError::unavailable(
                "wait for the active Wi-Fi profile to be identified before forgetting",
            ));
        };
        if profile == path {
            active.push((device_path.clone(), device.active_connection.clone()));
        }
    }
    Ok(active)
}

fn wifi_active_still_matches(
    devices: &BTreeMap<String, WifiDevice>,
    device: &str,
    active: &str,
    profile: &str,
) -> bool {
    devices.get(device).is_some_and(|current| {
        current.active_connection == active && current.active_profile.as_deref() == Some(profile)
    })
}

fn object_paths(items: &[MessageItem], context: &str) -> FlameResult<Vec<String>> {
    let Some(MessageItem::Array(paths)) = items.first() else {
        return Err(FlameError::invalid(context));
    };
    paths
        .iter()
        .map(|path| item_object_path(path, context))
        .collect()
}

fn empty_dict() -> MessageItem {
    MessageItem::from_dict(std::iter::empty::<Result<(String, MessageItem), FlameError>>())
        .unwrap_or_else(|_| unreachable!())
}

fn method_call(service: &str, path: &str, interface: &str, member: &str) -> FlameResult<Message> {
    Message::new_method_call(service, path, interface, member)
        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))
}

/// `org.freedesktop.DBus.Properties.GetAll(s interface)` on one `NetworkManager` object.
fn get_all_message(service: &str, path: &str, interface: &str) -> FlameResult<Message> {
    Ok(method_call(service, path, PROPERTIES_INTERFACE, GET_ALL)?.append1(interface.to_owned()))
}

fn object_path(value: String) -> FlameResult<dbus::Path<'static>> {
    dbus::Path::new(value).map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))
}

pub(crate) fn one_string(items: &[MessageItem], context: &str) -> FlameResult<String> {
    items
        .first()
        .ok_or_else(|| FlameError::invalid(context))
        .and_then(|item| item_string(item, context))
}

pub(crate) fn item_string(item: &MessageItem, context: &str) -> FlameResult<String> {
    match item {
        MessageItem::Str(value) => Ok(value.clone()),
        _ => Err(FlameError::invalid(context)),
    }
}

fn item_object_path(item: &MessageItem, context: &str) -> FlameResult<String> {
    match item {
        MessageItem::ObjectPath(value) => Ok(value.to_string()),
        _ => Err(FlameError::invalid(context)),
    }
}

pub(crate) fn item_strings(item: &MessageItem, context: &str) -> FlameResult<Vec<String>> {
    let MessageItem::Array(values) = item else {
        return Err(FlameError::invalid(context));
    };
    values
        .iter()
        .map(|value| item_string(value, context))
        .collect()
}

pub(crate) fn item_bool(item: &MessageItem, context: &str) -> FlameResult<bool> {
    match item {
        MessageItem::Bool(value) => Ok(*value),
        _ => Err(FlameError::invalid(context)),
    }
}

pub(crate) fn item_u32(item: &MessageItem, context: &str) -> FlameResult<u32> {
    match item {
        MessageItem::UInt32(value) => Ok(*value),
        _ => Err(FlameError::invalid(context)),
    }
}

fn item_i64(item: &MessageItem, context: &str) -> FlameResult<i64> {
    match item {
        MessageItem::Int64(value) => Ok(*value),
        _ => Err(FlameError::invalid(context)),
    }
}

fn item_byte(item: &MessageItem, context: &str) -> FlameResult<u8> {
    match item {
        MessageItem::Byte(value) => Ok(*value),
        _ => Err(FlameError::invalid(context)),
    }
}

fn item_bytes(item: &MessageItem, context: &str) -> FlameResult<Vec<u8>> {
    let MessageItem::Array(values) = item else {
        return Err(FlameError::invalid(context));
    };
    values
        .iter()
        .map(|value| item_byte(value, context))
        .collect()
}

pub(crate) fn unwrap_variant(item: MessageItem) -> MessageItem {
    match item {
        MessageItem::Variant(value) => unwrap_variant(*value),
        item => item,
    }
}

/// Header label for the active AP path against the published scan. Empty path means nothing is
/// connected; a path absent from the scan keeps the header free of a made-up name.
pub(crate) fn header_label_for_active(active: &str, visible: &[AccessPoint]) -> String {
    let connected = (!active.is_empty())
        .then(|| visible.iter().find(|ap| ap.path == active))
        .flatten();
    header_label_for(connected, !active.is_empty())
}

/// Header label for the network snapshot: the connected SSID, or a neutral label when no AP is connected.
///
/// An active AP missing from the scan has no name in this source, so the label stays empty
/// (the shell shows "Hidden network") rather than claiming "Not connected".
fn header_label_for(connected: Option<&AccessPoint>, active_path_set: bool) -> String {
    connected.map_or_else(
        || {
            if active_path_set {
                String::new()
            } else {
                "Not connected".to_owned()
            }
        },
        |ap| ap.ssid.clone(),
    )
}

#[cfg(test)]
mod e2e_tests;

#[cfg(test)]
mod tests;
