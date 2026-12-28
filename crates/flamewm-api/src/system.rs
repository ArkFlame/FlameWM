//! Typed shell-facing state for optional host integrations.

/// Highest volume any audio path accepts: the shell, the platform media keys, the helper
/// protocol and the `PulseAudio` backend all clamp to this one bound.
pub const MAX_VOLUME_PERCENT: u8 = 150;
/// Volume cap without "raise maximum volume" (over-amplification).
pub const BASE_VOLUME_PERCENT: u8 = 100;
/// Longest Wi-Fi secret in bytes accepted for submission and typed in the prompt. A WPA-PSK
/// passphrase is at most 63 octets, a 64-digit hex key 64, and an SAE password 255.
pub const MAX_WIFI_SECRET_BYTES: usize = 256;

/// Volume cap for the shared "raise maximum volume" value: 150 when raised, else 100.
#[must_use]
pub fn volume_cap_percent(raise_maximum: bool) -> u8 {
    if raise_maximum {
        MAX_VOLUME_PERCENT
    } else {
        BASE_VOLUME_PERCENT
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServiceAvailability {
    #[default]
    Unknown,
    Available,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NetworkKind {
    #[default]
    Unavailable,
    Disconnected,
    Connecting,
    Wired,
    Wireless,
}

/// Wi-Fi security identity of an access point or saved profile.
///
/// Derived from the `NetworkManager` access-point flags and the saved profile key management.
/// Distinct networks can share an SSID with different security, so identity and saved-profile
/// matching compare this value, never the rendered SSID alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NetworkSecurity {
    /// No usable security information: treat as secured for matching.
    #[default]
    Unknown,
    Open,
    WpaPsk,
    WpaEap,
    Sae,
    Owe,
    Enterprise192,
}

impl NetworkSecurity {
    /// True unless the network is open. Unknown is treated as secured, never as open.
    #[must_use]
    pub const fn is_secured(self) -> bool {
        !matches!(self, Self::Open)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkAccessPointSnapshot {
    pub path: String,
    /// Object path of the wireless device that reported this access point.
    pub device_path: String,
    /// Interface name (`wlan0`) of that device; empty when NM did not report it.
    pub interface: String,
    /// Display form of the SSID. Invalid UTF-8 is replaced for display only.
    pub ssid: String,
    /// Raw SSID bytes from `NetworkManager`: the identity used for selection and profile matching.
    pub ssid_bytes: Vec<u8>,
    pub strength_percent: u8,
    pub secured: bool,
    /// Security identity for compatibility decisions; `secured` stays the display lock.
    pub security: NetworkSecurity,
    pub known: bool,
    /// Saved profile object path matched by raw SSID and security, empty when unknown.
    pub profile_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSecretRequestSnapshot {
    pub request_id: u64,
    pub access_point_path: String,
    /// `NetworkManager` requested another credential after an authentication failure.
    pub authentication_retry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkSnapshot {
    pub availability: ServiceAvailability,
    pub generation: u64,
    pub kind: NetworkKind,
    pub label: String,
    pub strength_percent: u8,
    pub wifi_enabled: bool,
    /// `NetworkManager` `WirelessHardwareEnabled`: false when an rfkill hardware switch blocks
    /// Wi-Fi. Unknown defaults to enabled, never to a fabricated block.
    pub wifi_hardware_enabled: bool,
    /// Requested `WirelessEnabled` target while the asynchronous toggle is unconfirmed.
    pub wifi_pending: Option<bool>,
    pub networking_enabled: bool,
    pub active_path: String,
    /// Object path of the access point the wireless device is connected to (empty when none).
    /// Additive: defaults to empty; compare against `NetworkAccessPointSnapshot::path`.
    pub active_access_point_path: String,
    /// `NetworkManager` `Device.Interface` name of the wireless device owning the scan
    /// (for example `wlan0`); empty when unknown. Additive: defaults to empty.
    pub interface: String,
    pub access_points: Vec<NetworkAccessPointSnapshot>,
    pub pending_secret: Option<NetworkSecretRequestSnapshot>,
    /// `VPN` and `WireGuard` profiles, sorted by id. Additive: defaults to empty.
    pub vpn_profiles: Vec<VpnProfileSnapshot>,
    /// Saved wireless profiles, sorted by id then settings object path. Additive: defaults to empty.
    pub wifi_profiles: Vec<WifiProfileSnapshot>,
    /// `Some` while `NetworkManager` reports a captive portal (connectivity PORTAL). The string is
    /// the `http`/`https` URL to open, validated by the producer; empty when none is safe to offer.
    /// Additive: defaults to `None`.
    pub captive_portal: Option<String>,
}

/// One saved wireless connection. `path` is its stable `NetworkManager` settings identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiProfileSnapshot {
    pub path: String,
    pub id: String,
    pub autoconnect: bool,
    pub active: bool,
}

/// One `VPN` or `WireGuard` profile. `uuid` is the canonical 36-character form; `active` is true when
/// `NetworkManager` reports an active connection with that UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfileSnapshot {
    pub uuid: String,
    pub id: String,
    pub active: bool,
}

impl Default for NetworkSnapshot {
    fn default() -> Self {
        Self {
            availability: ServiceAvailability::Unknown,
            generation: 0,
            kind: NetworkKind::Unavailable,
            label: String::new(),
            strength_percent: 0,
            wifi_enabled: false,
            wifi_hardware_enabled: true,
            wifi_pending: None,
            networking_enabled: false,
            active_path: String::new(),
            active_access_point_path: String::new(),
            interface: String::new(),
            access_points: Vec::new(),
            pending_secret: None,
            vpn_profiles: Vec::new(),
            wifi_profiles: Vec::new(),
            captive_portal: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
    #[default]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSnapshot {
    pub availability: ServiceAvailability,
    pub generation: u64,
    pub active_bus_name: String,
    pub identity: String,
    pub title: String,
    pub artist: String,
    pub playback: PlaybackState,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

impl Default for MediaSnapshot {
    fn default() -> Self {
        Self {
            availability: ServiceAvailability::Unknown,
            generation: 0,
            active_bus_name: String::new(),
            identity: String::new(),
            title: String::new(),
            artist: String::new(),
            playback: PlaybackState::Unavailable,
            can_play: false,
            can_pause: false,
            can_next: false,
            can_previous: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AudioEndpointKind {
    #[default]
    Sink,
    Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpointSnapshot {
    pub id: u32,
    pub kind: AudioEndpointKind,
    pub name: String,
    pub description: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioStreamSnapshot {
    pub id: u32,
    pub endpoint_id: u32,
    pub name: String,
    pub volume_percent: u8,
    pub muted: bool,
    /// Sanitized `application.name` from the stream proplist, when the producer knows it.
    pub app_name: Option<String>,
    /// Sanitized `application.id` from the stream proplist.
    pub app_id: Option<String>,
    /// Sanitized `application.icon_name` from the stream proplist.
    pub icon_name: Option<String>,
    /// Sanitized `application.process.binary` from the stream proplist.
    pub process_binary: Option<String>,
    /// Sanitized `media.name` from the stream proplist.
    pub media_name: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PowerState {
    Charging,
    Discharging,
    Full,
    Empty,
    #[default]
    Unknown,
}

/// Aggregate `UPower` `DisplayDevice` state. `cpu_percent` is sampled only while the battery menu is open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerSnapshot {
    pub available: ServiceAvailability,
    pub present: bool,
    pub percent: u8,
    pub state: PowerState,
    pub cpu_percent: Option<u8>,
    /// Battery energy flow in integer milliwatts; `None` unless charging or discharging with a positive rate.
    pub power_rate_mw: Option<u32>,
    /// Seconds until empty while discharging, when reported by `UPower`.
    pub time_to_empty_secs: Option<u32>,
    /// Seconds until full while charging, when reported by `UPower`.
    pub time_to_full_secs: Option<u32>,
}

/// Power profile names from `net.hadess.PowerProfiles`. Unknown names are never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerProfile {
    PowerSaver,
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const ALL: [Self; 3] = [Self::PowerSaver, Self::Balanced, Self::Performance];

    /// Wire name used by both `net.hadess.PowerProfiles` and `org.freedesktop.UPower.PowerProfiles`.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|profile| profile.wire() == name)
    }
}

/// Published profile state. `profiles` keeps service order with unknown and duplicate names removed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PowerProfilesSnapshot {
    pub available: bool,
    pub active: Option<PowerProfile>,
    pub profiles: Vec<PowerProfile>,
}

impl PowerProfilesSnapshot {
    /// The control is shown only when a service answered and advertised at least one profile.
    #[must_use]
    pub fn tile_visible(&self) -> bool {
        self.available && !self.profiles.is_empty()
    }
}

/// One `BlueZ` write on a device: `Pair`, `Connect`, `Disconnect`, `Trusted` property, or
/// `Adapter1.RemoveDevice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluetoothDeviceOp {
    Pair,
    Connect,
    Disconnect,
    SetTrusted(bool),
    Remove,
}

/// Device write. `address` is a validated `AA:BB:CC:DD:EE:FF` string; build with [`Self::new`].
/// `adapter` names the adapter the device was seen on (for example `hci0`); empty means
/// legacy address-only lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothDeviceAction {
    pub op: BluetoothDeviceOp,
    pub address: String,
    pub adapter: String,
}

impl BluetoothDeviceAction {
    /// Returns `None` unless `address` is six colon-separated hex octets.
    #[must_use]
    pub fn new(op: BluetoothDeviceOp, address: &str) -> Option<Self> {
        Self::new_on_adapter(op, address, "")
    }

    /// Like [`Self::new`], but pins the write to `adapter` when non-empty.
    #[must_use]
    pub fn new_on_adapter(op: BluetoothDeviceOp, address: &str, adapter: &str) -> Option<Self> {
        let bytes = address.as_bytes();
        let ok = bytes.len() == 17
            && bytes.iter().enumerate().all(|(index, byte)| {
                if index % 3 == 2 {
                    *byte == b':'
                } else {
                    byte.is_ascii_hexdigit()
                }
            });
        ok.then(|| Self {
            op,
            address: address.to_owned(),
            adapter: adapter.to_owned(),
        })
    }
}

/// Backlight state of the panel device. `percent` is `0..=100`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BrightnessSnapshot {
    pub availability: ServiceAvailability,
    pub generation: u64,
    pub percent: u8,
}

/// Brightness of the outputs the WM dims in software or over DDC/CI (panels stay on
/// `BrightnessSnapshot`), plus the connector under the pointer. The OSD shows the pointer output's
/// level; Settings draws one slider per entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputBrightnessSnapshot {
    pub pointer_connector: Option<String>,
    pub levels: Vec<OutputBrightnessLevel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputBrightnessLevel {
    pub connector: String,
    pub percent: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrightnessAction {
    pub percent: u8,
    pub generation: u64,
}

/// Brightness of one external output, by connector. Absolute, so it carries no generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputBrightnessAction {
    pub connector: String,
    pub percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSnapshot {
    pub availability: ServiceAvailability,
    pub revision: u64,
    pub generation: u64,
    pub server_generation: u64,
    pub sink_name: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub endpoints: Vec<AudioEndpointSnapshot>,
    pub streams: Vec<AudioStreamSnapshot>,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            availability: ServiceAvailability::Unknown,
            revision: 0,
            generation: 0,
            server_generation: 0,
            sink_name: String::new(),
            volume_percent: 0,
            muted: false,
            endpoints: Vec::new(),
            streams: Vec::new(),
        }
    }
}

impl AudioSnapshot {
    #[must_use]
    pub fn with_items(
        mut self,
        endpoints: Vec<AudioEndpointSnapshot>,
        streams: Vec<AudioStreamSnapshot>,
    ) -> Self {
        self.endpoints = endpoints;
        self.streams = streams;
        self
    }

    #[must_use]
    pub fn endpoints(&self) -> &[AudioEndpointSnapshot] {
        &self.endpoints
    }

    #[must_use]
    pub fn streams(&self) -> &[AudioStreamSnapshot] {
        &self.streams
    }

    /// The endpoint of `kind` that the server reports as default. Index-free: the producer sets
    /// `is_default` on the endpoint whose name matches the server default, so the flag and kind
    /// are the only key available.
    #[must_use]
    pub fn default_endpoint(&self, kind: AudioEndpointKind) -> Option<&AudioEndpointSnapshot> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.is_default && endpoint.kind == kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTarget {
    Endpoint { id: u32, kind: AudioEndpointKind },
    Stream { id: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioDefaultOutputAction {
    pub endpoint_id: u32,
    pub generation: u64,
    pub server_generation: u64,
}

/// Makes a capture endpoint the server default source (`endpoint:source:<id>` rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioDefaultInputAction {
    pub endpoint_id: u32,
    pub generation: u64,
    pub server_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioVolumeAction {
    pub target: AudioTarget,
    pub percent: u8,
    pub generation: u64,
    pub server_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioMuteAction {
    pub target: AudioTarget,
    pub muted: bool,
    pub generation: u64,
    pub server_generation: u64,
}

/// One `org.bluez.Device1` object on the adapter. `address` is the `AA:BB:CC:DD:EE:FF` form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub path: String,
    /// Adapter name owning this device object (the `hciN` segment of `path`, for example
    /// `hci0`); empty when unknown. Additive: defaults to empty.
    pub adapter: String,
    pub address: String,
    /// `Alias`, falling back to `Name`; empty when `BlueZ` sent neither.
    pub name: String,
    /// Icon theme name from `BlueZ`'s optional `Icon` property; empty when absent.
    pub icon: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
}

/// Adapter presence, power state and devices, as last reported by `BlueZ`. `available` is false
/// when no adapter object exists, in which case the UI hides Bluetooth controls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BluetoothSnapshot {
    /// Adapter object path as last reported by `BlueZ` (for example `/org/bluez/hci0`);
    /// empty when no adapter object exists. Additive: defaults to empty.
    pub adapter_path: String,
    pub available: bool,
    pub powered: bool,
    /// The adapter radio is disabled by an rfkill soft or hard block.
    pub blocked: bool,
    /// Whether the selected adapter is discovering, as last reported by `BlueZ`.
    pub discovering: bool,
    pub devices: Vec<BluetoothDevice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemSnapshot {
    pub revision: u64,
    pub network: NetworkSnapshot,
    pub media: MediaSnapshot,
    pub audio: AudioSnapshot,
    pub power: PowerSnapshot,
    pub power_profiles: PowerProfilesSnapshot,
    pub brightness: BrightnessSnapshot,
    pub output_brightness: OutputBrightnessSnapshot,
    pub bluetooth: BluetoothSnapshot,
}

#[derive(Clone, PartialEq, Eq)]
pub enum SystemAction {
    SetWifiEnabled(bool),
    SetBluetoothPowered {
        powered: bool,
    },
    SetBluetoothDiscovering {
        discovering: bool,
    },
    SetAirplaneMode(bool),
    ConnectKnown {
        access_point_path: String,
    },
    ConnectWifi {
        access_point_path: String,
        generation: u64,
    },
    /// Joins a Wi-Fi network that does not broadcast its SSID. `secret` is a WPA-PSK passphrase or
    /// 64-digit hex key; `None` joins an open network. The integration validates both.
    JoinHiddenWifi {
        ssid: String,
        secret: Option<String>,
        generation: u64,
    },
    SubmitNetworkSecret {
        request_id: u64,
        generation: u64,
        secret: String,
    },
    CancelNetworkSecret {
        request_id: u64,
        generation: u64,
    },
    Disconnect,
    Scan,
    Play {
        bus_name: String,
    },
    Pause {
        bus_name: String,
    },
    PlayPause {
        bus_name: String,
    },
    Next {
        bus_name: String,
    },
    Previous {
        bus_name: String,
    },
    SetVolume(AudioVolumeAction),
    SetMute(AudioMuteAction),
    SetDefaultOutput(AudioDefaultOutputAction),
    SetDefaultInput(AudioDefaultInputAction),
    SetBrightness(BrightnessAction),
    /// Absolute level of one external output that dims in software or on its own controls.
    SetOutputBrightness(OutputBrightnessAction),
    SetPowerProfile(PowerProfile),
    BluetoothDevice(BluetoothDeviceAction),
    VpnConnection(VpnConnectionAction),
    ForgetWifiProfile {
        profile_path: String,
        generation: u64,
    },
    SetWifiProfileAutoconnect {
        profile_path: String,
        autoconnect: bool,
        generation: u64,
    },
    BatteryMenuOpened,
    BatteryMenuClosed,
}

/// Overwrites a transient Wi-Fi password with zeros across its live bytes and spare capacity, then
/// empties it. Copies made on the way to `NetworkManager` are wiped by the holder that owns them.
pub fn wipe_secret_string(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    let capacity = bytes.capacity();
    bytes.fill(0);
    // Zeroes the spare capacity too; `resize` never reallocates here because len <= capacity.
    bytes.resize(capacity, 0);
    std::hint::black_box(&bytes);
    bytes.clear();
}

/// Profile UUID of a `NetworkManager` connection, canonical `8-4-4-4-12` hex. Build with [`Self::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnConnectionUuid(String);

impl VpnConnectionUuid {
    /// Returns `None` unless `text` is the canonical 36-character hex UUID form.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let ok = bytes.len() == 36
            && bytes.iter().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => *byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            });
        ok.then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One VPN operation: activate the profile, or deactivate its active connection, both selected by UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VpnConnectionOp {
    Activate,
    Deactivate,
}

/// VPN profile write, selected by the profile's UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnConnectionAction {
    pub op: VpnConnectionOp,
    pub uuid: VpnConnectionUuid,
}

impl core::fmt::Debug for SystemAction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::SetWifiEnabled(enabled) => {
                f.debug_tuple("SetWifiEnabled").field(enabled).finish()
            }
            Self::SetBluetoothPowered { powered } => f
                .debug_struct("SetBluetoothPowered")
                .field("powered", powered)
                .finish(),
            Self::SetBluetoothDiscovering { discovering } => f
                .debug_struct("SetBluetoothDiscovering")
                .field("discovering", discovering)
                .finish(),
            Self::SetAirplaneMode(enabled) => {
                f.debug_tuple("SetAirplaneMode").field(enabled).finish()
            }
            Self::ConnectKnown { access_point_path } => f
                .debug_struct("ConnectKnown")
                .field("access_point_path", access_point_path)
                .finish(),
            Self::ConnectWifi {
                access_point_path,
                generation,
            } => f
                .debug_struct("ConnectWifi")
                .field("access_point_path", access_point_path)
                .field("generation", generation)
                .finish(),
            Self::JoinHiddenWifi {
                ssid,
                secret,
                generation,
            } => f
                .debug_struct("JoinHiddenWifi")
                .field("ssid", ssid)
                .field("generation", generation)
                .field("secret", &secret.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::SubmitNetworkSecret {
                request_id,
                generation,
                ..
            } => f
                .debug_struct("SubmitNetworkSecret")
                .field("request_id", request_id)
                .field("generation", generation)
                .field("secret", &"<redacted>")
                .finish(),
            Self::CancelNetworkSecret {
                request_id,
                generation,
            } => f
                .debug_struct("CancelNetworkSecret")
                .field("request_id", request_id)
                .field("generation", generation)
                .finish(),
            Self::Disconnect => f.write_str("Disconnect"),
            Self::Scan => f.write_str("Scan"),
            Self::Play { bus_name } => f.debug_struct("Play").field("bus_name", bus_name).finish(),
            Self::Pause { bus_name } => {
                f.debug_struct("Pause").field("bus_name", bus_name).finish()
            }
            Self::PlayPause { bus_name } => f
                .debug_struct("PlayPause")
                .field("bus_name", bus_name)
                .finish(),
            Self::Next { bus_name } => f.debug_struct("Next").field("bus_name", bus_name).finish(),
            Self::Previous { bus_name } => f
                .debug_struct("Previous")
                .field("bus_name", bus_name)
                .finish(),
            Self::SetVolume(action) => f.debug_tuple("SetVolume").field(action).finish(),
            Self::SetMute(action) => f.debug_tuple("SetMute").field(action).finish(),
            Self::SetDefaultOutput(action) => {
                f.debug_tuple("SetDefaultOutput").field(action).finish()
            }
            Self::SetDefaultInput(action) => {
                f.debug_tuple("SetDefaultInput").field(action).finish()
            }
            Self::SetBrightness(action) => f.debug_tuple("SetBrightness").field(action).finish(),
            Self::SetOutputBrightness(action) => {
                f.debug_tuple("SetOutputBrightness").field(action).finish()
            }
            Self::SetPowerProfile(profile) => {
                f.debug_tuple("SetPowerProfile").field(profile).finish()
            }
            Self::BluetoothDevice(action) => {
                f.debug_tuple("BluetoothDevice").field(action).finish()
            }
            Self::VpnConnection(action) => f.debug_tuple("VpnConnection").field(action).finish(),
            Self::ForgetWifiProfile {
                profile_path,
                generation,
            } => f
                .debug_struct("ForgetWifiProfile")
                .field("profile_path", profile_path)
                .field("generation", generation)
                .finish(),
            Self::SetWifiProfileAutoconnect {
                profile_path,
                autoconnect,
                generation,
            } => f
                .debug_struct("SetWifiProfileAutoconnect")
                .field("profile_path", profile_path)
                .field("autoconnect", autoconnect)
                .field("generation", generation)
                .finish(),
            Self::BatteryMenuOpened => f.write_str("BatteryMenuOpened"),
            Self::BatteryMenuClosed => f.write_str("BatteryMenuClosed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_network_action_debug_redacts_secret() {
        let action = SystemAction::SubmitNetworkSecret {
            request_id: 7,
            generation: 3,
            secret: "not-for-logs".to_owned(),
        };
        let debug = format!("{action:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("not-for-logs"));
    }
}
