use super::actions::*;
use super::rules::*;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConnectAttempt {
    pub(super) id: u64,
    pub(super) access_point: String,
    pub(super) device: String,
    pub(super) created: bool,
    pub(super) profile: Option<String>,
    /// Set once the device enters an activation state. Earlier DISCONNECTED signals belong to
    /// the connection that was active before this attempt.
    pub(super) activating: bool,
    /// Credentials were rejected before the add reply named the created profile.
    pub(super) auth_failed: bool,
    /// The device reported a reason consistent with rejected credentials.
    pub(super) authentication_retry: bool,
}

/// Follow-up the provider must perform for an attempt signal. The tracker only decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AttemptEffect {
    None,
    /// Delete `profile` when this attempt created it, then reopen the new-network prompt.
    RetryNewNetwork {
        access_point: String,
        profile: Option<String>,
        authentication_retry: bool,
    },
    /// Keep the saved profile and reopen the prompt for its access point.
    RetrySavedNetwork {
        access_point: String,
        authentication_retry: bool,
    },
}

#[derive(Debug, Default)]
pub(super) struct ConnectAttempts {
    pub(super) current: Option<ConnectAttempt>,
    pub(super) next_id: u64,
}

impl ConnectAttempts {
    pub(super) fn begin(&mut self, access_point: String, device: String, created: bool) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.current = Some(ConnectAttempt {
            id: self.next_id,
            access_point,
            device,
            created,
            profile: None,
            activating: false,
            auth_failed: false,
            authentication_retry: false,
        });
        self.next_id
    }

    pub(super) fn is_busy(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn clear(&mut self) {
        self.current = None;
    }

    pub(super) fn is_current(&self, id: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|attempt| attempt.id == id)
    }

    pub(super) fn saved_access_point(&self) -> Option<&str> {
        self.current
            .as_ref()
            .filter(|attempt| !attempt.created)
            .map(|attempt| attempt.access_point.as_str())
    }

    pub(super) fn saved_profile(&self) -> Option<&str> {
        self.current
            .as_ref()
            .filter(|attempt| !attempt.created)
            .and_then(|attempt| attempt.profile.as_deref())
    }

    /// The add reply names the profile this attempt created.
    pub(super) fn on_profile_created(&mut self, id: u64, profile: String) -> AttemptEffect {
        let Some(attempt) = self.current.as_mut().filter(|attempt| attempt.id == id) else {
            return AttemptEffect::None;
        };
        attempt.profile = Some(profile);
        if attempt.auth_failed {
            self.current
                .take()
                .map_or(AttemptEffect::None, retry_effect)
        } else {
            AttemptEffect::None
        }
    }

    /// A rejected add creates nothing to delete; a rejected saved activation needs no prompt.
    pub(super) fn on_request_failed(&mut self, id: u64) -> AttemptEffect {
        match self.current.take() {
            Some(attempt) if attempt.id == id => {
                if attempt.created {
                    retry_effect(attempt)
                } else {
                    AttemptEffect::None
                }
            }
            other => {
                self.current = other;
                AttemptEffect::None
            }
        }
    }

    pub(super) fn on_device_state(
        &mut self,
        device: &str,
        state: u32,
        reason: u32,
    ) -> AttemptEffect {
        let activating = match self
            .current
            .as_mut()
            .filter(|attempt| attempt.device == device)
        {
            None => return AttemptEffect::None,
            Some(attempt) => {
                if (DEVICE_STATE_PREPARE..=DEVICE_STATE_SECONDARIES).contains(&state) {
                    attempt.activating = true;
                    return AttemptEffect::None;
                }
                attempt.activating
            }
        };
        match state {
            DEVICE_STATE_DISCONNECTED if !activating => AttemptEffect::None,
            DEVICE_STATE_FAILED if is_credential_reason(reason) => {
                self.on_credentials_rejected(matches!(
                    reason,
                    DEVICE_REASON_NO_SECRETS | DEVICE_REASON_SUPPLICANT_DISCONNECT
                ))
            }
            DEVICE_STATE_DISCONNECTED | DEVICE_STATE_ACTIVATED | DEVICE_STATE_FAILED => {
                self.current = None;
                AttemptEffect::None
            }
            _ => AttemptEffect::None,
        }
    }

    pub(super) fn on_credentials_rejected(&mut self, authentication_retry: bool) -> AttemptEffect {
        let Some(attempt) = self.current.as_mut() else {
            return AttemptEffect::None;
        };
        attempt.auth_failed = true;
        attempt.authentication_retry = authentication_retry;
        if attempt.created && attempt.profile.is_none() {
            return AttemptEffect::None;
        }
        self.current
            .take()
            .map_or(AttemptEffect::None, retry_effect)
    }
}

pub(super) fn retry_effect(attempt: ConnectAttempt) -> AttemptEffect {
    if attempt.created {
        AttemptEffect::RetryNewNetwork {
            access_point: attempt.access_point,
            profile: attempt.profile,
            authentication_retry: attempt.authentication_retry,
        }
    } else {
        AttemptEffect::RetrySavedNetwork {
            access_point: attempt.access_point,
            authentication_retry: attempt.authentication_retry,
        }
    }
}

pub(super) fn is_credential_reason(reason: u32) -> bool {
    matches!(
        reason,
        DEVICE_REASON_NO_SECRETS
            | DEVICE_REASON_SUPPLICANT_DISCONNECT
            | DEVICE_REASON_SUPPLICANT_CONFIG_FAILED
            | DEVICE_REASON_SUPPLICANT_FAILED
            | DEVICE_REASON_SUPPLICANT_TIMEOUT
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AccessPointProperties {
    /// Wireless device that reported this access point.
    pub(super) device: String,
    /// Display form of the SSID; invalid UTF-8 is replaced here only.
    pub(super) ssid: String,
    /// Raw SSID bytes: identity, never rendered directly.
    pub(super) ssid_bytes: Vec<u8>,
    pub(super) strength_percent: u8,
    pub(super) secured: bool,
    pub(super) security: NetworkSecurity,
}

/// `NM_802_11_AP_SEC_KEY_MGMT_*` bits of `WpaFlags`/`RsnFlags` (`nm-dbus-interface.h`).
const AP_SEC_KEY_MGMT_PSK: u32 = 0x100;
const AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;
const AP_SEC_KEY_MGMT_SAE: u32 = 0x400;
const AP_SEC_KEY_MGMT_OWE: u32 = 0x800;
const AP_SEC_KEY_MGMT_OWE_TM: u32 = 0x1000;
const AP_SEC_KEY_MGMT_EAP_SUITE_B_192: u32 = 0x2000;

/// Security identity from the access-point `Flags`/`WpaFlags`/`RsnFlags`.
fn access_point_security(flags: u32, wpa_flags: u32, rsn_flags: u32) -> NetworkSecurity {
    let key_mgmt = wpa_flags | rsn_flags;
    if key_mgmt & AP_SEC_KEY_MGMT_EAP_SUITE_B_192 != 0 {
        NetworkSecurity::Enterprise192
    } else if key_mgmt & AP_SEC_KEY_MGMT_802_1X != 0 {
        NetworkSecurity::WpaEap
    } else if key_mgmt & AP_SEC_KEY_MGMT_SAE != 0 {
        NetworkSecurity::Sae
    } else if key_mgmt & (AP_SEC_KEY_MGMT_OWE | AP_SEC_KEY_MGMT_OWE_TM) != 0 {
        NetworkSecurity::Owe
    } else if key_mgmt & AP_SEC_KEY_MGMT_PSK != 0 {
        NetworkSecurity::WpaPsk
    } else if flags & 1 != 0 || key_mgmt != 0 {
        // WEP or an unknown key-management suite: secured, but not a known identity.
        NetworkSecurity::Unknown
    } else {
        NetworkSecurity::Open
    }
}

/// One saved wireless profile's identity: raw SSID bytes plus security family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WirelessProfile {
    pub(super) ssid: Vec<u8>,
    pub(super) security: NetworkSecurity,
}

/// Saved-profile security from the `802-11-wireless-security.key-mgmt` value.
fn profile_security(key_mgmt: &str) -> NetworkSecurity {
    match key_mgmt {
        "" | "none" => NetworkSecurity::Open,
        "wpa-psk" => NetworkSecurity::WpaPsk,
        "wpa-eap" | "ieee8021x" => NetworkSecurity::WpaEap,
        "sae" => NetworkSecurity::Sae,
        "owe" => NetworkSecurity::Owe,
        "wpa-eap-suite-b-192" => NetworkSecurity::Enterprise192,
        _ => NetworkSecurity::Unknown,
    }
}

/// Strength change (percentage points) below which an access-point reply does not republish.
const STRENGTH_PUBLISH_DELTA: u8 = 5;

/// Wifi icon band of a strength value. Mirrors `wifi_icon` in `flamewm-shell-core`: a move between
/// bands changes the rendered icon, so it must always publish.
const fn strength_band(strength: u8) -> u8 {
    match strength {
        0..=10 => 0,
        11..=35 => 1,
        36..=60 => 2,
        61..=85 => 3,
        _ => 4,
    }
}

/// True when `next` differs from `cached` only by a strength move under `STRENGTH_PUBLISH_DELTA`
/// that stays inside one icon band.
fn strength_only_change(cached: &AccessPointProperties, next: &AccessPointProperties) -> bool {
    cached.device == next.device
        && cached.ssid_bytes == next.ssid_bytes
        && cached.security == next.security
        && cached.strength_percent.abs_diff(next.strength_percent) < STRENGTH_PUBLISH_DELTA
        && strength_band(cached.strength_percent) == strength_band(next.strength_percent)
}

pub(super) fn parse_message(message: &Message) -> Option<Result<Incoming, FlameError>> {
    if message.msg_type() == MessageType::MethodReturn || message.msg_type() == MessageType::Error {
        return message.get_reply_serial().map(|serial| {
            Ok(Incoming::Reply {
                serial,
                is_error: message.msg_type() == MessageType::Error,
                items: message.get_items(),
            })
        });
    }
    if message.msg_type() != MessageType::Signal {
        return None;
    }
    let interface = message.interface().map(|value| value.to_string());
    let member = message.member().map(|value| value.to_string());
    let path = message.path().map(|value| value.to_string());
    // A match rule filters broadcasts only: a peer can unicast a signal carrying the daemon's
    // interface and member, and the bus stamps the peer's name in `sender`. Reporting Network
    // Manager gone for such a signal would blank the network UI on demand.
    if flamewm_dbus_reactor::sent_by_bus_daemon(message)
        && interface.as_deref() == Some(DBUS_INTERFACE)
        && member.as_deref() == Some(NAME_OWNER_CHANGED)
        && path.as_deref() == Some(DBUS_ROOT)
    {
        return Some(parse_owner_changed(message.get_items()));
    }
    if interface.as_deref() == Some(PROPERTIES_INTERFACE)
        && member.as_deref() == Some(PROPERTIES_CHANGED)
    {
        let items = message.get_items();
        return Some(parse_properties_changed(items, path.unwrap_or_default()));
    }
    if interface.as_deref() == Some(DEVICE_INTERFACE)
        && member.as_deref() == Some(DEVICE_STATE_CHANGED)
    {
        let items = message.get_items();
        return Some(parse_device_state_changed(items, path.unwrap_or_default()));
    }
    if interface.as_deref() == Some(SETTINGS_CONNECTION_INTERFACE)
        && member.as_deref() == Some("Removed")
    {
        return Some(Ok(Incoming::ProfileRemoved {
            path: path.unwrap_or_default(),
        }));
    }
    None
}

/// `StateChanged(new_state, old_state, reason)` from a `NetworkManager` device.
pub(super) fn parse_device_state_changed(
    items: Vec<MessageItem>,
    path: String,
) -> Result<Incoming, FlameError> {
    let [new_state, _old_state, reason] = items.as_slice() else {
        return Err(FlameError::invalid(
            "NetworkManager device StateChanged arguments are invalid",
        ));
    };
    Ok(Incoming::DeviceStateChanged {
        path,
        new_state: item_u32(new_state, "NetworkManager device new state")?,
        reason: item_u32(reason, "NetworkManager device state reason")?,
    })
}

/// Answers a `SecretAgent` call with a D-Bus error so `NetworkManager` gets a reply and the reactor
/// keeps running. Nothing secret-bearing is echoed: only the fixed error name and text.
fn secret_agent_error(message: &Message, name: &str, text: &str) -> FlameResult<SecretAgentCall> {
    let name =
        ErrorName::new(name).map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    let text =
        CString::new(text).map_err(|_| FlameError::invalid("SecretAgent error text is invalid"))?;
    Ok(SecretAgentCall::SendReply {
        reply: (!message.get_no_reply()).then(|| message.error(&name, &text)),
    })
}

fn parse_get_secrets_args(
    items: &[MessageItem],
) -> FlameResult<(String, String, Vec<String>, u32)> {
    if items.len() != 5 || !matches!(items[0], MessageItem::Dict(_)) {
        return Err(FlameError::invalid(
            "NetworkManager SecretAgent GetSecrets arguments are invalid",
        ));
    }
    let profile = item_object_path(&items[1], "NetworkManager SecretAgent connection path")?;
    let setting_name = item_string(&items[2], "NetworkManager SecretAgent setting name")?;
    let hints = item_strings(&items[3], "NetworkManager SecretAgent hints")?;
    let flags = item_u32(&items[4], "NetworkManager SecretAgent flags")?;
    Ok((profile, setting_name, hints, flags))
}

fn parse_cancel_secrets_args(items: &[MessageItem]) -> FlameResult<(String, String)> {
    let [profile, setting] = items else {
        return Err(FlameError::invalid(
            "NetworkManager SecretAgent cancellation arguments",
        ));
    };
    Ok((
        item_object_path(profile, "NetworkManager SecretAgent connection path")?,
        item_string(setting, "NetworkManager SecretAgent setting name")?,
    ))
}

/// `NetworkManager` may omit hints when requesting all secrets for a setting.
/// Only a known PSK/SAE profile can safely infer the `psk` key in that case.
pub(super) fn matches_wifi_psk_request(
    expected_profile: Option<&str>,
    requested_profile: &str,
    security: Option<NetworkSecurity>,
    setting: &str,
    hint: &str,
) -> bool {
    expected_profile == Some(requested_profile)
        && matches!(
            security,
            Some(NetworkSecurity::WpaPsk | NetworkSecurity::Sae)
        )
        && setting == "802-11-wireless-security"
        && (hint.is_empty() || hint == "psk")
}

pub(super) fn parse_secret_agent_call(message: &Message) -> FlameResult<SecretAgentCall> {
    if message
        .interface()
        .map(|value| value.to_string())
        .as_deref()
        != Some(SECRET_AGENT_INTERFACE)
    {
        return secret_agent_error(
            message,
            UNKNOWN_INTERFACE,
            "NetworkManager SecretAgent interface is unsupported",
        );
    }
    match message.member().map(|value| value.to_string()).as_deref() {
        Some(GET_SECRETS) => {
            let Ok((profile, setting_name, hints, flags)) =
                parse_get_secrets_args(&message.get_items())
            else {
                return secret_agent_error(
                    message,
                    INVALID_ARGS,
                    "NetworkManager SecretAgent GetSecrets arguments are invalid",
                );
            };
            // REQUEST_NEW implies interaction (NMSecretAgentGetSecretsFlags). USER_REQUESTED stays
            // so a user-initiated request without ALLOW_INTERACTION still prompts.
            let interactive = GET_SECRETS_FLAG_ALLOW_INTERACTION
                | GET_SECRETS_FLAG_REQUEST_NEW
                | GET_SECRETS_FLAG_USER_REQUESTED;
            // An empty key means NetworkManager sent no hints. The handler
            // resolves it only for a matching supported Wi-Fi profile.
            Ok(SecretAgentCall::GetSecrets {
                profile,
                setting_name,
                secret_key: hints.into_iter().next().unwrap_or_default(),
                may_interact: (flags & interactive) != 0,
                request_new: (flags & GET_SECRETS_FLAG_REQUEST_NEW) != 0,
                reply: (!message.get_no_reply()).then(|| message.method_return()),
            })
        }
        Some(CANCEL_GET_SECRETS) => {
            let Ok((profile, setting_name)) = parse_cancel_secrets_args(&message.get_items())
            else {
                return secret_agent_error(
                    message,
                    INVALID_ARGS,
                    "NetworkManager SecretAgent CancelGetSecrets arguments are invalid",
                );
            };
            Ok(SecretAgentCall::CancelGetSecrets {
                profile,
                setting_name,
                reply: (!message.get_no_reply()).then(|| message.method_return()),
            })
        }
        Some(SAVE_SECRETS | DELETE_SECRETS) => Ok(SecretAgentCall::SendReply {
            reply: (!message.get_no_reply()).then(|| message.method_return()),
        }),
        _ => secret_agent_error(
            message,
            UNKNOWN_METHOD,
            "NetworkManager SecretAgent method is unsupported",
        ),
    }
}

pub(super) fn parse_owner_changed(items: Vec<MessageItem>) -> Result<Incoming, FlameError> {
    if items.len() != 3 {
        return Err(FlameError::invalid(
            "NetworkManager owner event has invalid arguments",
        ));
    }
    Ok(Incoming::OwnerChanged {
        name: item_string(&items[0], "owner event name")?,
        old_owner: item_string(&items[1], "owner event old owner")?,
        new_owner: item_string(&items[2], "owner event new owner")?,
    })
}

/// Property names [`parse_property_dict`] caches. An invalidation of one of them makes the cached
/// value stale, so the caller must re-read the object instead of trusting the changed dict.
const TRACKED_PROPERTIES: [&str; 11] = [
    "NetworkingEnabled",
    "WirelessEnabled",
    "WirelessHardwareEnabled",
    "PrimaryConnection",
    "State",
    "ActiveConnection",
    "ActiveAccessPoint",
    "LastScan",
    "Interface",
    "ActiveConnections",
    "Connectivity",
];

/// `NMConnectivityState` PORTAL: the host is behind a captive portal.
const CONNECTIVITY_PORTAL: u32 = 2;

pub(super) fn parse_properties_changed(
    items: Vec<MessageItem>,
    path: String,
) -> Result<Incoming, FlameError> {
    if items.len() < 2 {
        return Err(FlameError::invalid(
            "NetworkManager property event has invalid arguments",
        ));
    }
    let _ = item_string(&items[0], "property interface")?;
    // The invalidated array names properties whose new values the signal does not carry. Only a
    // tracked name stales a cached value; the changed dict remains authoritative for the rest.
    let invalidated = match items.get(2) {
        Some(MessageItem::Array(names)) => names.iter().any(|name| {
            matches!(
                name,
                MessageItem::Str(name) if TRACKED_PROPERTIES.contains(&name.as_str())
            )
        }),
        _ => false,
    };
    Ok(Incoming::PropertiesChanged {
        path,
        properties: parse_property_dict(Some(&items[1]))?,
        invalidated,
    })
}

/// Entries of a dictionary reply item; `what` names it in the not-a-dictionary error.
fn dict_entries(
    item: Option<&MessageItem>,
    what: &str,
) -> FlameResult<Vec<(MessageItem, MessageItem)>> {
    let Some(MessageItem::Dict(dict)) = item else {
        return Err(FlameError::invalid(format!("{what} are not a dictionary")));
    };
    Ok(dict.clone().into_vec())
}

pub(super) fn parse_property_dict(
    item: Option<&MessageItem>,
) -> FlameResult<NetworkManagerProperties> {
    let mut properties = NetworkManagerProperties::default();
    for (key, value) in dict_entries(item, "NetworkManager properties")? {
        let key = item_string(&key, "NetworkManager property name")?;
        let value = unwrap_variant(value);
        match key.as_str() {
            "NetworkingEnabled" => properties.networking_enabled = Some(item_bool(&value, &key)?),
            "WirelessEnabled" => properties.wireless_enabled = Some(item_bool(&value, &key)?),
            "WirelessHardwareEnabled" => {
                properties.wireless_hardware_enabled = Some(item_bool(&value, &key)?);
            }
            "PrimaryConnection" => {
                properties.primary_connection = Some(item_object_path(&value, &key)?);
            }
            "State" => properties.state = Some(item_u32(&value, &key)?),
            "ActiveConnection" => {
                properties.active_connection = Some(item_object_path(&value, &key)?);
            }
            "ActiveAccessPoint" => {
                properties.active_access_point = Some(item_object_path(&value, &key)?);
            }
            "LastScan" => properties.last_scan = Some(item_i64(&value, &key)?),
            "Interface" => properties.interface = Some(item_string(&value, &key)?),
            "Connectivity" => properties.connectivity = Some(item_u32(&value, &key)?),
            "ConnectivityCheckUri" => {
                properties.connectivity_check_uri = Some(item_string(&value, &key)?);
            }
            "ActiveConnections" => {
                properties.active_connections = Some(object_paths(
                    std::slice::from_ref(&value),
                    "NetworkManager active connections",
                )?);
            }
            _ => {}
        }
    }
    Ok(properties)
}

pub(super) struct DeviceProperties {
    pub(super) is_wifi: bool,
    /// `Interface` (e.g. `wlan0`); empty when NM did not report it.
    pub(super) interface: String,
    pub(super) active_connection: String,
    /// `NMDeviceState`; scans are only legal from `DISCONNECTED` (30) or later.
    pub(super) state: u32,
}

/// Parses the `org.freedesktop.NetworkManager.Device` `GetAll` dict. `ActiveAccessPoint` is not on
/// this interface; see [`parse_wireless_active_access_point`].
pub(super) fn parse_device_properties(item: Option<&MessageItem>) -> FlameResult<DeviceProperties> {
    let mut is_wifi = false;
    let mut interface = String::new();
    let mut active_connection = String::new();
    let mut state = 0;
    for (key, value) in dict_entries(item, "NetworkManager device properties")? {
        let key = item_string(&key, "NetworkManager device property name")?;
        let value = unwrap_variant(value);
        match key.as_str() {
            "DeviceType" => is_wifi = item_u32(&value, &key)? == 2,
            "Interface" => interface = item_string(&value, &key)?,
            "ActiveConnection" => active_connection = item_object_path(&value, &key)?,
            "State" => state = item_u32(&value, &key)?,
            _ => {}
        }
    }
    Ok(DeviceProperties {
        is_wifi,
        interface,
        active_connection,
        state,
    })
}

/// Parses `ActiveAccessPoint` from the `org.freedesktop.NetworkManager.Device.Wireless` `GetAll`
/// dict. `NetworkManager` reports "/" when no access point is active, mapped to empty.
pub(super) fn parse_wireless_active_access_point(
    item: Option<&MessageItem>,
) -> FlameResult<String> {
    let mut active_access_point = String::new();
    for (key, value) in dict_entries(item, "NetworkManager wireless device properties")? {
        let key = item_string(&key, "NetworkManager wireless device property name")?;
        if key == "ActiveAccessPoint" {
            active_access_point = item_object_path(&unwrap_variant(value), &key)?;
        }
    }
    if active_access_point == "/" {
        active_access_point.clear();
    }
    Ok(active_access_point)
}

pub(super) fn parse_access_point_properties(
    item: Option<&MessageItem>,
) -> FlameResult<AccessPointProperties> {
    let mut properties = AccessPointProperties::default();
    let mut flags = 0_u32;
    let mut wpa_flags = 0_u32;
    let mut rsn_flags = 0_u32;
    for (key, value) in dict_entries(item, "NetworkManager access point properties")? {
        let key = item_string(&key, "NetworkManager access point property name")?;
        let value = unwrap_variant(value);
        match key.as_str() {
            "Ssid" => {
                properties.ssid_bytes = item_bytes(&value, &key)?;
                // Display text only: control and bidi-override characters from a hostile AP are
                // replaced. Identity and matching keep using the raw `ssid_bytes`.
                properties.ssid = crate::bluetooth::sanitize_device_name(&String::from_utf8_lossy(
                    &properties.ssid_bytes,
                ));
            }
            "Strength" => properties.strength_percent = item_byte(&value, &key)?,
            "Flags" => flags = item_u32(&value, &key)?,
            "WpaFlags" => wpa_flags = item_u32(&value, &key)?,
            "RsnFlags" => rsn_flags = item_u32(&value, &key)?,
            _ => {}
        }
    }
    properties.security = access_point_security(flags, wpa_flags, rsn_flags);
    properties.secured = properties.security.is_secured();
    Ok(properties)
}

/// Identity of one saved wireless profile: raw SSID bytes plus security family.
///
/// The SSID is compared as bytes, never as its rendered form, so invalid UTF-8 and byte-distinct
/// SSIDs that render identically stay distinct.
pub(super) fn parse_profile_identity(
    item: Option<&MessageItem>,
) -> FlameResult<Option<WirelessProfile>> {
    let mut ssid = None;
    let mut security = NetworkSecurity::Open;
    for (section, value) in dict_entries(item, "NetworkManager profile settings")? {
        let section = item_string(&section, "NetworkManager profile section")?;
        let MessageItem::Dict(properties) = unwrap_variant(value) else {
            continue;
        };
        match section.as_str() {
            "802-11-wireless" => {
                for (key, value) in properties.into_vec() {
                    if item_string(&key, "NetworkManager profile property")? == "ssid" {
                        ssid = Some(item_bytes(
                            &unwrap_variant(value),
                            "NetworkManager profile ssid",
                        )?);
                    }
                }
            }
            "802-11-wireless-security" => {
                // A security section without a recognized key-mgmt is still secured.
                let mut key_mgmt = None;
                let mut wep = false;
                for (key, value) in properties.into_vec() {
                    let name = item_string(&key, "NetworkManager profile property")?;
                    if name == "key-mgmt" {
                        key_mgmt = Some(item_string(
                            &unwrap_variant(value),
                            "NetworkManager profile key management",
                        )?);
                    } else if name.starts_with("wep-key") {
                        wep = true;
                    }
                }
                security = if wep {
                    // WEP key material: the AP identity is a privacy bit, not a known suite.
                    NetworkSecurity::Unknown
                } else {
                    key_mgmt
                        .as_deref()
                        .map_or(NetworkSecurity::Unknown, profile_security)
                };
            }
            _ => {}
        }
    }
    Ok(ssid.map(|ssid| WirelessProfile { ssid, security }))
}

pub(super) fn parse_wifi_profile_metadata(
    item: Option<&MessageItem>,
) -> FlameResult<Option<(String, bool)>> {
    let Some(MessageItem::Dict(sections)) = item else {
        return Ok(None);
    };
    let mut wireless = false;
    let mut id = None;
    let mut autoconnect = false;
    for (section, value) in sections.clone().into_vec() {
        let section = item_string(&section, "NetworkManager profile section")?;
        let MessageItem::Dict(properties) = unwrap_variant(value) else {
            continue;
        };
        match section.as_str() {
            "802-11-wireless" => wireless = true,
            "connection" => {
                for (key, value) in properties.into_vec() {
                    match item_string(&key, "NetworkManager connection property")?.as_str() {
                        "id" => {
                            id = Some(item_string(
                                &unwrap_variant(value),
                                "NetworkManager profile id",
                            )?);
                        }
                        "autoconnect" => {
                            autoconnect =
                                item_bool(&unwrap_variant(value), "NetworkManager autoconnect")?;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(if wireless {
        id.map(|id| (id, autoconnect))
    } else {
        None
    })
}

impl NetworkManagerProvider {
    pub(super) fn apply(&mut self, incoming: Incoming) -> FlameResult<()> {
        match incoming {
            Incoming::Reply {
                serial,
                is_error,
                items,
            } => self.apply_reply(serial, is_error, items),
            Incoming::OwnerChanged {
                name,
                old_owner,
                new_owner,
            } => {
                if name != NETWORK_MANAGER_SERVICE {
                    return Ok(());
                }
                if new_owner.is_empty() {
                    // The daemon is gone, so the cancel reply cannot be delivered. Teardown must
                    // still run: an early `?` here left the stale connect attempt and status behind.
                    let _ = self.cancel_secret_context();
                    self.controller.service_vanished();
                    self.teardown_daemon_state();
                    self.status = NetworkStatus::default();
                    self.reconcile_pending = false;
                } else if old_owner != new_owner {
                    // A direct replacement (old and new owners both set) means the previous
                    // daemon instance is gone without a vanish signal. Its in-flight replies,
                    // secret prompt and connect attempt can never complete against the new
                    // instance, so drop that state exactly as on vanish; otherwise the stuck
                    // attempt blocks every later connect as busy.
                    let _ = self.cancel_secret_context();
                    if self.secret_prompt.is_some() {
                        self.controller.cancel_secret_from_agent();
                    }
                    self.teardown_daemon_state();
                    self.controller.service_appeared();
                    self.status = NetworkStatus {
                        snapshot: NetworkSnapshot {
                            availability: flamewm_api::system::ServiceAvailability::Available,
                            ..NetworkSnapshot::default()
                        },
                        ..NetworkStatus::default()
                    };
                    self.reconcile_pending = true;
                    self.queue_register_secret_agent()?;
                }
                Ok(())
            }
            Incoming::PropertiesChanged {
                path,
                properties,
                invalidated,
            } => {
                if !self.controller.is_available() {
                    // A matched root signal proves its sender owns the
                    // NetworkManager name, so confirm appearance exactly as
                    // the owner reply does instead of losing the update when
                    // the signal wins the race against that reply or the
                    // `NameOwnerChanged` appear signal. The reconcile below
                    // re-reads the full root state with `GetAll`, superseding
                    // this partial signal. Device/AP/profile signals stay
                    // dropped: their registries are rebuilt by that reconcile.
                    if path != NETWORK_MANAGER_ROOT {
                        return Ok(());
                    }
                    self.controller.service_appeared();
                    self.reconcile_pending = true;
                    self.apply_properties(properties)?;
                    return Ok(());
                }
                if path == NETWORK_MANAGER_ROOT {
                    // An invalidated root property has no new value in this signal, so the cached
                    // value is stale: reconcile re-reads the root with `GetAll`. Armed before
                    // `apply_properties` so a bus error there cannot skip the re-read.
                    if invalidated {
                        self.reconcile_pending = true;
                    }
                    self.apply_properties(properties)?;
                } else if self.wifi_devices.contains_key(&path)
                    || path.starts_with("/org/freedesktop/NetworkManager/Devices/")
                {
                    let generation = self.controller.generation();
                    let mut refresh =
                        device_signal_refresh(self.wifi_devices.get(&path), &properties);
                    // An invalidated device property carries no new value; the device `GetAll`
                    // reply re-reads the device and re-queues its wireless properties and AP list.
                    if invalidated {
                        refresh.device = true;
                    }
                    let mut scan_advanced = false;
                    let mut interface_changed = false;
                    if let Some(device) = self.wifi_devices.get_mut(&path) {
                        if let Some(state) = properties.state {
                            device.state = state;
                        }
                        if let Some(scan) = properties.last_scan
                            && device.last_scan != Some(scan)
                        {
                            device.last_scan = Some(scan);
                            scan_advanced = true;
                        }
                        // An empty `Interface` in a signal must not erase the
                        // learned name, mirroring the `GetAll` preserve logic.
                        if let Some(interface) = &properties.interface
                            && !interface.is_empty()
                            && device.interface != *interface
                        {
                            device.interface.clone_from(interface);
                            interface_changed = true;
                        }
                    }
                    if interface_changed {
                        // Rebuild AP rows and the header `interface` now, then
                        // publish: the status differs, so `publish_status`
                        // injects and `refresh_snapshot_cache` bumps revision.
                        // The queued device read below re-confirms it.
                        self.publish_access_points();
                    }
                    if scan_advanced {
                        self.scan_epoch = self.scan_epoch.wrapping_add(1);
                    }
                    if properties.last_scan.is_some() {
                        let _ = self.controller.complete_scan(generation);
                    }
                    if refresh.device {
                        // The device reply queues the AP list for wireless devices.
                        self.queue_device_properties(generation, path)?;
                    } else if refresh.access_points {
                        self.queue_access_points(generation, path)?;
                    }
                } else if let Some(device) = self
                    .access_points
                    .get(&path)
                    .map(|properties| properties.device.clone())
                {
                    self.queue_access_point_properties(self.controller.generation(), path, device)?;
                } else if path.starts_with("/org/freedesktop/NetworkManager/Settings") {
                    self.queue_profiles(self.controller.generation())?;
                }
                Ok(())
            }
            Incoming::SecretAgent(call) => self.apply_secret_agent_call(call),
            Incoming::DeviceStateChanged {
                path,
                new_state,
                reason,
            } => {
                if !self.controller.is_available() {
                    // Appearance reconciliation rebuilds the device registry
                    // from GetAll, so retain a pending rebuild rather than
                    // silently losing this signal if it precedes the owner
                    // reply.
                    self.reconcile_pending = true;
                    return Ok(());
                }
                if let Some(wifi) = self.wifi_devices.get_mut(&path) {
                    wifi.state = new_state;
                }
                if new_state == DEVICE_STATE_ACTIVATED {
                    // The activated profile must appear in the saved-profile list.
                    self.reconcile_pending = true;
                }
                let effect = self.attempts.on_device_state(&path, new_state, reason);
                self.apply_attempt_effect(effect)
            }
            Incoming::ProfileRemoved { path } => {
                if !self.controller.is_available()
                    || !path.starts_with("/org/freedesktop/NetworkManager/Settings/")
                {
                    return Ok(());
                }
                self.wifi_profile_metadata.remove(&path);
                self.wireless_profiles.remove(&path);
                self.vpn_profiles.remove(&path);
                self.publish_wifi_profiles();
                self.publish_vpn();
                self.publish_access_points();
                self.queue_profiles(self.controller.generation())
            }
        }
    }

    pub(super) fn apply_reply(
        &mut self,
        serial: u32,
        is_error: bool,
        items: Vec<MessageItem>,
    ) -> FlameResult<()> {
        let Some(request) = self.pending.remove(&serial) else {
            return Ok(());
        };
        self.pending_sent_at.remove(&serial);
        if is_error {
            match request {
                // Only a NameOwnerChanged-to-empty signal means NetworkManager is absent.
                PendingRequest::ServiceOwner | PendingRequest::RootProperties { .. } => {
                    self.mark_degraded();
                    return Ok(());
                }
                PendingRequest::AddMatch => {
                    return Err(FlameError::unavailable(
                        "NetworkManager D-Bus match subscription failed",
                    ));
                }
                PendingRequest::Scan { generation } => {
                    // Clear ap_refresh_pending so the next Scan request is not blocked.
                    let _ = self.controller.complete_scan(generation);
                    return Ok(());
                }
                PendingRequest::VpnLookup
                | PendingRequest::VpnAction
                | PendingRequest::VpnActiveList { .. }
                | PendingRequest::VpnRowsActiveUuid { .. } => {
                    // The reply items are not logged: VPN request payloads can carry secret material.
                    eprintln!("flamewm: NetworkManager VPN request failed");
                    return Ok(());
                }
                PendingRequest::VpnActiveUuid {
                    uuid, remaining, ..
                } => {
                    // A candidate that vanished must not end the deactivation: probe the rest.
                    eprintln!("flamewm: NetworkManager VPN request failed");
                    return self.probe_vpn_active(uuid, remaining);
                }
                PendingRequest::RegisterSecretAgent { generation } => {
                    // Registration did not take effect; clear the mark only
                    // when it still names this request's generation, so a
                    // late error cannot erase a newer generation's mark and
                    // provoke a duplicate registration. The next appearance
                    // of this generation retries instead of being suppressed.
                    if self.secret_agent_registration == Some(generation) {
                        self.secret_agent_registration = None;
                    }
                    return Ok(());
                }
                PendingRequest::ForgetProfile { .. } => {
                    eprintln!("flamewm: NetworkManager could not forget the Wi-Fi profile");
                    return Ok(());
                }
                PendingRequest::ForgetDeactivate { generation } => {
                    eprintln!(
                        "flamewm: NetworkManager could not disconnect the forgotten Wi-Fi profile"
                    );
                    if generation == self.controller.generation() {
                        self.queue_devices(generation)?;
                    }
                    return Ok(());
                }
                PendingRequest::Action => {
                    eprintln!("flamewm: NetworkManager rejected a connection action");
                    return Ok(());
                }
                PendingRequest::UpdateAutoconnect { .. } => {
                    eprintln!(
                        "flamewm: NetworkManager could not update the Wi-Fi autoconnect setting"
                    );
                    return Ok(());
                }
                PendingRequest::ReadAutoconnect { .. } => {
                    eprintln!("flamewm: NetworkManager could not read the Wi-Fi profile settings");
                    return Ok(());
                }
                PendingRequest::SetWifiEnabled { target, generation } => {
                    // A failed older request must not clear the marker of a newer toggle in flight.
                    if generation == self.controller.generation()
                        && self.wifi_pending == Some(target)
                    {
                        self.settle_wifi_pending();
                        // The failed write must leave the controller snapshot too, or the UI
                        // keeps showing a pending toggle that no property change will settle.
                        self.publish_status();
                    }
                    return Ok(());
                }
                PendingRequest::ActivateConnection { attempt }
                | PendingRequest::AddAndActivateSecure { attempt }
                | PendingRequest::SavedSettings { attempt, .. }
                | PendingRequest::UpdateSavedProfile { attempt, .. } => {
                    let effect = self.attempts.on_request_failed(attempt);
                    return self.apply_attempt_effect(effect);
                }
                PendingRequest::WifiActiveProfile {
                    generation,
                    device,
                    active,
                    probe,
                } => {
                    self.settle_wifi_active_profile(generation, &device, &active, probe, None);
                    return Ok(());
                }
                PendingRequest::Devices { generation }
                | PendingRequest::DeviceProperties { generation, .. }
                | PendingRequest::WirelessProperties { generation, .. }
                | PendingRequest::AccessPoints { generation, .. }
                | PendingRequest::AccessPointProperties { generation, .. }
                | PendingRequest::Profiles { generation, .. } => {
                    if generation == self.controller.generation() {
                        self.mark_degraded();
                    }
                    return Ok(());
                }
                PendingRequest::ProfileSettings {
                    generation,
                    refresh_id,
                    profile,
                } => {
                    if generation == self.controller.generation() {
                        self.mark_degraded();
                    }
                    self.settle_profile_refresh(generation, refresh_id, profile, None);
                    return Ok(());
                }
            }
        }
        match request {
            PendingRequest::VpnLookup => {
                let profile =
                    vpn::single_object_path(&items, "network manager connection lookup reply")?;
                let message = vpn::activate_vpn_message(&profile)?;
                self.queue(message, PendingRequest::VpnAction)
            }
            PendingRequest::VpnAction => Ok(()),
            PendingRequest::VpnRowsActiveUuid { generation } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let uuid =
                    vpn::active_uuid_from_items(&items, "network manager active uuid reply")?;
                self.vpn_active.insert(uuid);
                self.publish_vpn();
                Ok(())
            }
            PendingRequest::VpnActiveList { uuid } => {
                let paths = vpn::active_paths_from_items(
                    &items,
                    "network manager active connections reply",
                )?;
                self.probe_vpn_active(uuid, paths)
            }
            PendingRequest::VpnActiveUuid {
                uuid,
                path,
                remaining,
            } => {
                let found =
                    vpn::active_uuid_from_items(&items, "network manager active uuid reply")?;
                if found == uuid {
                    let message = vpn::deactivate_connection_message(&path)?;
                    self.queue(message, PendingRequest::VpnAction)
                } else {
                    self.probe_vpn_active(uuid, remaining)
                }
            }
            PendingRequest::AddMatch
            | PendingRequest::Action
            | PendingRequest::ActivateConnection { .. }
            | PendingRequest::RegisterSecretAgent { .. } => Ok(()),
            PendingRequest::ForgetProfile {
                generation,
                profile,
                active,
            } => self.finish_wifi_forget(generation, &profile, active),
            PendingRequest::ForgetDeactivate { generation } => {
                if generation == self.controller.generation() {
                    self.queue_devices(generation)?;
                }
                Ok(())
            }
            PendingRequest::ReadAutoconnect {
                generation,
                profile,
                enabled,
            } => {
                if generation != self.controller.generation()
                    || !self.wifi_profile_metadata.contains_key(&profile)
                {
                    return Ok(());
                }
                let settings = items.first().cloned().ok_or_else(|| {
                    FlameError::invalid("NetworkManager profile settings reply is invalid")
                })?;
                let updated = super::actions::profile_autoconnect_settings(settings, enabled)?;
                self.queue(
                    super::actions::update_connection_message(&profile, updated)?,
                    PendingRequest::UpdateAutoconnect { generation },
                )
            }
            PendingRequest::UpdateAutoconnect { generation } => {
                if generation == self.controller.generation() {
                    self.queue_profiles(generation)?;
                }
                Ok(())
            }
            PendingRequest::SetWifiEnabled { target, generation } => {
                // The property signal normally settles the pending target. A confirmed value
                // that already equals it settles here, so a missed signal cannot leave the UI
                // pending forever.
                if generation == self.controller.generation()
                    && self.status.snapshot.wifi_enabled == target
                {
                    self.settle_wifi_pending();
                    self.publish_status();
                }
                Ok(())
            }
            PendingRequest::SavedSettings {
                attempt,
                profile,
                device,
                access_point,
                secret,
            } => {
                if !self.attempts.is_current(attempt) {
                    return Ok(());
                }
                let settings = items
                    .first()
                    .ok_or_else(|| {
                        FlameError::invalid("NetworkManager profile settings reply is invalid")
                    })
                    .and_then(|item| saved_profile_update_settings(item.clone(), secret.as_str()));
                let settings = self.clear_attempt_on_error(settings)?;
                let queued = self.queue_update_saved_profile(
                    attempt,
                    profile,
                    device,
                    access_point,
                    settings,
                );
                self.clear_attempt_on_error(queued)
            }
            PendingRequest::UpdateSavedProfile {
                attempt,
                profile,
                device,
                access_point,
            } => {
                if !self.attempts.is_current(attempt) {
                    return Ok(());
                }
                let queued = self.queue_activate_connection(attempt, profile, device, access_point);
                self.clear_attempt_on_error(queued)
            }
            PendingRequest::AddAndActivateSecure { attempt } => {
                let Some(item) = items.first() else {
                    return Err(FlameError::invalid(
                        "NetworkManager connection reply is invalid",
                    ));
                };
                let profile = item_object_path(item, "NetworkManager connection reply")?;
                let effect = self.attempts.on_profile_created(attempt, profile);
                self.apply_attempt_effect(effect)
            }
            PendingRequest::Scan { generation } => {
                let _ = self.controller.complete_scan(generation);
                Ok(())
            }
            PendingRequest::ServiceOwner => {
                let owner = one_string(&items, "NetworkManager owner reply")?;
                if !owner.is_empty() {
                    if !self.controller.is_available() {
                        self.controller.service_appeared();
                        self.settle_wifi_pending();
                        self.status.snapshot.availability =
                            flamewm_api::system::ServiceAvailability::Available;
                        self.publish_status();
                        self.reconcile_pending = true;
                    }
                    // Already available: a root signal or NameOwnerChanged
                    // already confirmed this generation and armed (or, in an
                    // earlier turn, issued) its reconcile burst. Re-arming
                    // here would queue a second identical burst, so only the
                    // secret-agent registration the signal path lacks remains.
                    self.queue_register_secret_agent()?;
                }
                Ok(())
            }
            PendingRequest::RootProperties { generation } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let properties = parse_property_dict(items.first())?;
                self.apply_properties(properties)
            }
            PendingRequest::Devices { generation } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let devices = object_paths(&items, "NetworkManager device reply")?;
                let current = devices.iter().cloned().collect::<BTreeSet<_>>();
                self.listed_devices.clone_from(&current);
                // A removed adapter must not stay addressable: drop it and every AP it reported.
                let before = (self.wifi_devices.len(), self.access_points.len());
                self.wifi_devices.retain(|path, _| current.contains(path));
                // A removed adapter's scan throttle entry would otherwise leak and reappear
                // if the path is reused.
                self.scan_requested.retain(|path, _| current.contains(path));
                let live_devices = self.wifi_devices.keys().cloned().collect::<BTreeSet<_>>();
                self.access_points
                    .retain(|_, properties| live_devices.contains(&properties.device));
                if (self.wifi_devices.len(), self.access_points.len()) != before {
                    self.publish_access_points();
                    self.publish_wifi_profiles();
                }
                for device in devices {
                    self.queue_device_properties(generation, device)?;
                }
                Ok(())
            }
            PendingRequest::WifiActiveProfile {
                generation,
                device,
                active,
                probe,
            } => {
                let profile = vpn::active_profile_from_items(&items).ok();
                self.settle_wifi_active_profile(generation, &device, &active, probe, profile);
                Ok(())
            }
            PendingRequest::DeviceProperties { generation, device } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                // A Devices reply that dropped this path after the request was queued wins.
                if !self.listed_devices.contains(&device) {
                    return Ok(());
                }
                let properties = parse_device_properties(items.first())?;
                if properties.is_wifi {
                    let (
                        last_scan,
                        active_access_point,
                        existing_interface,
                        active_profile,
                        active_profile_probe,
                    ) = self
                        .wifi_devices
                        .get(&device)
                        .map(|wifi| {
                            let same_active =
                                wifi.active_connection == properties.active_connection;
                            (
                                wifi.last_scan,
                                wifi.active_access_point.clone(),
                                wifi.interface.clone(),
                                same_active.then(|| wifi.active_profile.clone()).flatten(),
                                same_active.then_some(wifi.active_profile_probe).flatten(),
                            )
                        })
                        .unwrap_or_default();
                    self.wifi_devices.insert(
                        device.clone(),
                        WifiDevice {
                            // A GetAll reply that omits Interface must not erase
                            // the name a signal already taught us.
                            interface: if properties.interface.is_empty() {
                                existing_interface
                            } else {
                                properties.interface
                            },
                            active_connection: properties.active_connection,
                            active_access_point,
                            active_profile,
                            active_profile_probe,
                            last_scan,
                            state: properties.state,
                        },
                    );
                    self.queue_wifi_active_profile(generation, &device)?;
                    self.publish_wifi_profiles();
                    self.publish_access_points();
                    self.refresh_active_access_point();
                    if self
                        .wifi_devices
                        .values()
                        .any(|wifi| wifi.active_connection == self.status.active_path)
                    {
                        self.status.snapshot.kind = NetworkKind::Wireless;
                    }
                    self.queue_wireless_properties(generation, device.clone())?;
                    self.queue_access_points(generation, device)?;
                }
                Ok(())
            }
            PendingRequest::WirelessProperties { generation, device } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let active_access_point = parse_wireless_active_access_point(items.first())?;
                if let Some(wifi) = self.wifi_devices.get_mut(&device) {
                    wifi.active_access_point = active_access_point;
                }
                self.publish_access_points();
                Ok(())
            }
            PendingRequest::AccessPoints { generation, device } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let current = object_paths(&items, "NetworkManager access point reply")?
                    .into_iter()
                    .collect::<BTreeSet<_>>();
                // Only this adapter's stale paths drop: another adapter's list must not erase
                // access points it never reported.
                self.access_points.retain(|path, properties| {
                    properties.device != device || current.contains(path)
                });
                // Strengths only move with scans, so every AP is re-read once per scan epoch. Other
                // list replies (ActiveAccessPoint changes) read only unseen APs and the connected one.
                let full = self.ap_props_epoch != Some(self.scan_epoch);
                self.ap_props_epoch = Some(self.scan_epoch);
                for access_point in current {
                    let connected = self
                        .wifi_devices
                        .values()
                        .any(|wifi| wifi.active_access_point == access_point);
                    if full || connected || !self.access_points.contains_key(&access_point) {
                        self.queue_access_point_properties(
                            generation,
                            access_point,
                            device.clone(),
                        )?;
                    }
                }
                self.access_points_dirty = true;
                Ok(())
            }
            PendingRequest::AccessPointProperties {
                generation,
                access_point,
                device,
            } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let mut properties = parse_access_point_properties(items.first())?;
                properties.device = device;
                // A small in-band strength move is stored but not published. The connected AP always
                // publishes: its percentage is shown in the status row, not only as an icon band.
                let connected = self
                    .wifi_devices
                    .values()
                    .any(|wifi| wifi.active_access_point == access_point);
                let quiet = !connected
                    && self
                        .access_points
                        .get(&access_point)
                        .is_some_and(|cached| strength_only_change(cached, &properties));
                self.access_points.insert(access_point, properties);
                if !quiet {
                    self.access_points_dirty = true;
                }
                Ok(())
            }
            PendingRequest::Profiles {
                generation,
                refresh_id,
            } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                let listed = object_paths(&items, "NetworkManager profile reply")?;
                // A profile deleted since the last listing drops out of the VPN rows and the
                // saved-network matching set.
                let before = self.vpn_profiles.len();
                self.vpn_profiles.retain(|path, _| listed.contains(path));
                self.profile_refresh = Some(ProfileRefresh {
                    generation,
                    id: refresh_id,
                    remaining: listed.len(),
                    wireless: BTreeMap::new(),
                    metadata: BTreeMap::new(),
                });
                if self.vpn_profiles.len() != before {
                    self.publish_vpn();
                }
                if listed.is_empty() {
                    self.wireless_profiles.clear();
                    self.wifi_profile_metadata.clear();
                    self.publish_wifi_profiles();
                    self.publish_access_points();
                }
                let mut queue_error = None;
                for profile in listed {
                    // A profile that never queues gets no pending reply, so it settles here instead
                    // of holding the pass open; the rest of the listing still queues.
                    if let Err(error) =
                        self.queue_profile_settings(generation, refresh_id, profile.clone())
                    {
                        self.settle_profile_refresh(generation, refresh_id, profile, None);
                        queue_error = queue_error.or(Some(error));
                    }
                }
                queue_error.map_or(Ok(()), Err)
            }
            PendingRequest::ProfileSettings {
                generation,
                refresh_id,
                profile,
            } => {
                if generation != self.controller.generation() {
                    return Ok(());
                }
                if let Some(vpn_profile) = vpn::parse_vpn_profile(items.first()) {
                    self.vpn_profiles.insert(profile.clone(), vpn_profile);
                    self.publish_vpn();
                }
                // Every listed profile settles exactly once, even when its reply is unreadable,
                // so one bad profile cannot hold the pass open or discard the others.
                let parsed = parse_profile_identity(items.first()).and_then(|identity| {
                    parse_wifi_profile_metadata(items.first()).map(|metadata| (identity, metadata))
                });
                match parsed {
                    Ok(entry) => {
                        self.settle_profile_refresh(generation, refresh_id, profile, Some(entry));
                        Ok(())
                    }
                    Err(error) => {
                        self.settle_profile_refresh(generation, refresh_id, profile, None);
                        Err(error)
                    }
                }
            }
        }
    }

    pub(super) fn apply_properties(
        &mut self,
        properties: NetworkManagerProperties,
    ) -> FlameResult<()> {
        if let Some(value) = properties.networking_enabled {
            self.status.networking_enabled = value;
            self.status.snapshot.networking_enabled = value;
        }
        if let Some(value) = properties.wireless_enabled {
            self.status.snapshot.wifi_enabled = value;
            // A confirmed property value settles the pending toggle, whether it matches the
            // request or an external change superseded it.
            self.settle_wifi_pending();
        }
        if let Some(value) = properties.wireless_hardware_enabled {
            self.status.snapshot.wifi_hardware_enabled = value;
        }
        if let Some(value) = properties.connectivity {
            self.connectivity = value;
        }
        if let Some(uri) = properties.connectivity_check_uri {
            self.connectivity_check_uri = uri;
        }
        // Only a reported portal sets the marker. The URL is validated at this boundary, so an
        // unsafe value leaves the marker present with no URL to open.
        self.status.snapshot.captive_portal = if self.connectivity == CONNECTIVITY_PORTAL {
            let url = flamewm_integrations_core::network::captive_portal_open_url(
                &self.connectivity_check_uri,
            );
            Some(url.unwrap_or_default())
        } else {
            None
        };
        if let Some(value) = properties.primary_connection {
            self.status.active_path = if value == "/" { String::new() } else { value };
            self.refresh_active_access_point();
        }
        if let Some(state) = properties.state {
            self.status.snapshot.kind = match state {
                10 | 20 | 30 => NetworkKind::Disconnected,
                40 => NetworkKind::Connecting,
                // 50 (local) and 60 (site) are connected without full internet: a captive portal
                // must not stay "Connecting".
                50 | 60 | 70 => {
                    if self
                        .wifi_devices
                        .values()
                        .any(|wifi| wifi.active_connection == self.status.active_path)
                    {
                        NetworkKind::Wireless
                    } else {
                        NetworkKind::Wired
                    }
                }
                _ => self.status.snapshot.kind,
            };
        }
        self.status.snapshot.availability = flamewm_api::system::ServiceAvailability::Available;
        self.publish_status();
        // The root `GetAll` reply carries `ActiveConnections` already, so the VPN row flags only
        // need the per-path `Uuid` probes here instead of a second request for that list.
        if let Some(paths) = properties.active_connections {
            let generation = self.controller.generation();
            self.queue_vpn_row_probes(generation, paths)?;
        }
        Ok(())
    }

    pub(super) fn apply_secret_agent_call(&mut self, call: SecretAgentCall) -> FlameResult<()> {
        match call {
            SecretAgentCall::GetSecrets {
                profile,
                setting_name,
                secret_key,
                may_interact,
                request_new,
                reply,
            } => {
                // A secret is scoped to the exact saved profile and supported
                // setting. NetworkManager can request other credentials while
                // a Wi-Fi activation is in progress.
                let access_point_path = self.saved_secret_access_point();
                let expected_profile =
                    self.attempts
                        .saved_profile()
                        .map(str::to_owned)
                        .or_else(|| {
                            access_point_path
                                .as_deref()
                                .and_then(|ap| self.profile_for_access_point(ap).ok())
                        });
                let security = self.wireless_profiles.get(&profile).map(|p| p.security);
                if !matches_wifi_psk_request(
                    expected_profile.as_deref(),
                    &profile,
                    security,
                    &setting_name,
                    &secret_key,
                ) {
                    return self.send_user_canceled(reply);
                }
                // A background activation (autoconnect) must not open a prompt: NetworkManager
                // forbids interaction, so answer NoSecrets and leave any open request alone.
                if !may_interact {
                    return self.send_no_secrets(reply);
                }
                // Preserve the retry reason when NetworkManager asks for the same
                // credential again after a rejected attempt.
                let previous_retry = self
                    .controller
                    .snapshot()
                    .pending_secret
                    .filter(|request| request.authentication_retry)
                    .map(|request| request.access_point_path);
                // A failed cancel of the previous context must not drop this reply: log it and
                // continue, so the new request is still stored or answered below.
                if let Err(error) = self.cancel_secret_context() {
                    eprintln!(
                        "flamewm-integrations-linux: NetworkManager previous secret request cancel failed: {error}"
                    );
                }
                let Some(access_point_path) = access_point_path else {
                    eprintln!(
                        "flamewm-integrations-linux: NetworkManager secret request for {setting_name} has no saved access point; cancelled"
                    );
                    self.send_user_canceled(reply)?;
                    return Err(FlameError::new(
                        ErrorCode::NotFound,
                        "NetworkManager secret request has no saved access point",
                    ));
                };
                let retry = request_new || previous_retry.as_ref() == Some(&access_point_path);
                let request = match self
                    .controller
                    .request_secret_from_agent_with_retry(access_point_path, retry)
                {
                    Ok(request) => request,
                    Err(error) => {
                        // NetworkManager waits on this call until its own timeout unless it
                        // is answered: a failed prompt must cancel it, not drop it.
                        self.send_user_canceled(reply)?;
                        return Err(error);
                    }
                };
                self.secret_context = Some(SecretContext {
                    request_id: request.request_id,
                    profile,
                    sent_at: Instant::now(),
                    setting_name,
                    secret_key: "psk".to_owned(),
                    reply,
                });
                Ok(())
            }
            SecretAgentCall::CancelGetSecrets {
                profile,
                setting_name,
                reply,
            } => {
                if self.secret_context.as_ref().is_some_and(|context| {
                    context.profile == profile && context.setting_name == setting_name
                }) {
                    self.clear_saved_prompt();
                    self.cancel_secret_context()?;
                }
                if let Some(reply) = reply {
                    self.pump.send(reply)?;
                }
                Ok(())
            }
            SecretAgentCall::SendReply { reply } => {
                if let Some(reply) = reply {
                    self.pump.send(reply)?;
                }
                Ok(())
            }
        }
    }

    /// Clears the controller's pending request only when it belongs to the agent context, so an
    /// unrelated open new-network prompt is left intact.
    pub(super) fn cancel_secret_context(&mut self) -> FlameResult<()> {
        if let Some(context) = self.secret_context.take() {
            self.controller.cancel_secret_from_agent();
            self.send_user_canceled(context.reply)?;
        }
        Ok(())
    }

    pub(super) fn send_user_canceled(&self, reply: Option<Message>) -> FlameResult<()> {
        if let Some(reply) = reply {
            self.pump.send(user_canceled_reply(reply)?)?;
        }
        Ok(())
    }

    pub(super) fn send_no_secrets(&self, reply: Option<Message>) -> FlameResult<()> {
        if let Some(reply) = reply {
            self.pump.send(no_secrets_reply(reply)?)?;
        }
        Ok(())
    }
}
