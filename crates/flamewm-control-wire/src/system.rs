use super::*;

pub(crate) fn vpn_profile_wire_value(profile: &VpnProfileSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert("uuid".to_owned(), WireValue::String(profile.uuid.clone()));
    item.insert("id".to_owned(), WireValue::String(profile.id.clone()));
    item.insert("active".to_owned(), WireValue::Bool(profile.active));
    WireValue::Dict(item)
}

pub(crate) fn vpn_profile_snapshot(value: &WireValue) -> Result<VpnProfileSnapshot, ControlError> {
    let dict = required_dict(value, "vpnProfile")?;
    Ok(VpnProfileSnapshot {
        uuid: dict_string(dict, "uuid")?.to_owned(),
        id: dict_string(dict, "id")?.to_owned(),
        active: dict_bool(dict, "active")?,
    })
}

pub(crate) fn wifi_profile_wire_value(profile: &WifiProfileSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert("path".to_owned(), WireValue::String(profile.path.clone()));
    item.insert("id".to_owned(), WireValue::String(profile.id.clone()));
    item.insert(
        "autoconnect".to_owned(),
        WireValue::Bool(profile.autoconnect),
    );
    item.insert("active".to_owned(), WireValue::Bool(profile.active));
    WireValue::Dict(item)
}

pub(crate) fn wifi_profile_snapshot(
    value: &WireValue,
) -> Result<WifiProfileSnapshot, ControlError> {
    let dict = required_dict(value, "wifiProfile")?;
    Ok(WifiProfileSnapshot {
        path: dict_string(dict, "path")?.to_owned(),
        id: dict_string(dict, "id")?.to_owned(),
        autoconnect: dict_bool(dict, "autoconnect")?,
        active: dict_bool(dict, "active")?,
    })
}

pub(crate) fn access_point_wire_value(point: &NetworkAccessPointSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert("path".to_owned(), WireValue::String(point.path.clone()));
    item.insert(
        "devicePath".to_owned(),
        WireValue::String(point.device_path.clone()),
    );
    item.insert(
        "interface".to_owned(),
        WireValue::String(point.interface.clone()),
    );
    item.insert("ssid".to_owned(), WireValue::String(point.ssid.clone()));
    item.insert(
        "strength".to_owned(),
        WireValue::U32(u32::from(point.strength_percent)),
    );
    item.insert("secured".to_owned(), WireValue::Bool(point.secured));
    item.insert("known".to_owned(), WireValue::Bool(point.known));
    item.insert(
        "profilePath".to_owned(),
        WireValue::String(point.profile_path.clone()),
    );
    WireValue::Dict(item)
}

/// Generates a wire-name encoder (exhaustive) and a strict wire-name decoder.
macro_rules! wire_enum_codec {
    ($ty:ident, $name_fn:ident, $parse_fn:ident, $err:literal, { $($variant:ident => $wire:literal),+ $(,)? }) => {
        pub(crate) const fn $name_fn(value: $ty) -> &'static str {
            match value {
                $($ty::$variant => $wire,)+
            }
        }

        pub(crate) fn $parse_fn(value: &str) -> Result<$ty, ControlError> {
            match value {
                $($wire => Ok($ty::$variant),)+
                _ => Err(invalid($err)),
            }
        }
    };
}

wire_enum_codec!(ServiceAvailability, availability_name, parse_availability, "availability is invalid", {
    Unknown => "unknown",
    Available => "available",
    Unavailable => "unavailable",
});

wire_enum_codec!(NetworkKind, network_kind_name, parse_network_kind, "network kind is invalid", {
    Unavailable => "unavailable",
    Disconnected => "disconnected",
    Connecting => "connecting",
    Wired => "wired",
    Wireless => "wireless",
});

wire_enum_codec!(PowerState, power_state_name, parse_power_state, "power state is invalid", {
    Charging => "charging",
    Discharging => "discharging",
    Full => "full",
    Empty => "empty",
    Unknown => "unknown",
});

wire_enum_codec!(PlaybackState, playback_name, parse_playback, "playback state is invalid", {
    Playing => "playing",
    Paused => "paused",
    Stopped => "stopped",
    Unavailable => "unavailable",
});

wire_enum_codec!(AudioEndpointKind, audio_endpoint_kind_name, parse_audio_endpoint_kind, "audio endpoint kind must be sink or source", {
    Sink => "sink",
    Source => "source",
});

pub(crate) fn audio_target(
    kind: &str,
    endpoint_kind: &str,
    id: u32,
) -> Result<AudioTarget, ControlError> {
    match kind {
        "endpoint" => Ok(AudioTarget::Endpoint {
            id,
            kind: parse_audio_endpoint_kind(endpoint_kind)?,
        }),
        "stream" if endpoint_kind.is_empty() => Ok(AudioTarget::Stream { id }),
        "stream" => Err(invalid("audio stream endpointKind must be empty")),
        _ => Err(invalid("audio target kind must be endpoint or stream")),
    }
}

pub(crate) fn access_point_snapshot(
    value: &WireValue,
) -> Result<NetworkAccessPointSnapshot, ControlError> {
    let dict = required_dict(value, "accessPoint")?;
    let strength = dict_u32(dict, "strength")?;
    let ssid = dict_string(dict, "ssid")?.to_owned();
    let ssid_bytes = ssid.as_bytes().to_vec();
    Ok(NetworkAccessPointSnapshot {
        path: dict_string(dict, "path")?.to_owned(),
        device_path: optional_string(dict, "devicePath")?.unwrap_or_default(),
        interface: optional_string(dict, "interface")?.unwrap_or_default(),
        ssid,
        ssid_bytes,
        strength_percent: u8::try_from(strength)
            .map_err(|_| invalid("access point strength exceeds u8"))?,
        secured: dict_bool(dict, "secured")?,
        security: flamewm_api::system::NetworkSecurity::default(),
        known: dict_bool(dict, "known")?,
        profile_path: optional_string(dict, "profilePath")?.unwrap_or_default(),
    })
}

/// Absent output-brightness keys (older peers) decode to the default snapshot.
pub(crate) fn output_brightness_snapshot(
    dict: &WireDict,
) -> Result<OutputBrightnessSnapshot, ControlError> {
    let pointer_connector = match dict.get("outputBrightnessPointer") {
        Some(WireValue::String(connector)) => Some(connector.clone()),
        _ => None,
    };
    let levels = match dict.get("outputBrightnessLevels") {
        Some(value) => required_array(value, "outputBrightnessLevels")?
            .iter()
            .map(|item| {
                let level = required_dict(item, "outputBrightnessLevel")?;
                let percent = dict_u32(level, "percent")?;
                Ok(OutputBrightnessLevel {
                    connector: dict_string(level, "connector")?.to_owned(),
                    percent: u8::try_from(percent)
                        .map_err(|_| invalid("output brightness exceeds u8"))?,
                })
            })
            .collect::<Result<Vec<_>, ControlError>>()?,
        None => Vec::new(),
    };
    Ok(OutputBrightnessSnapshot {
        pointer_connector,
        levels,
    })
}

/// Absent brightness keys (older peers) decode to the default snapshot.
pub(crate) fn brightness_snapshot(dict: &WireDict) -> Result<BrightnessSnapshot, ControlError> {
    if dict.get("brightnessAvailability").is_none() {
        return Ok(BrightnessSnapshot::default());
    }
    let percent = dict_u32(dict, "brightnessPercent")?;
    Ok(BrightnessSnapshot {
        availability: parse_availability(dict_string(dict, "brightnessAvailability")?)?,
        generation: dict_u64(dict, "brightnessGeneration")?,
        percent: u8::try_from(percent).map_err(|_| invalid("brightness percent exceeds u8"))?,
    })
}

/// Absent power keys (older peers) decode to the default snapshot.
pub(crate) fn power_snapshot(dict: &WireDict) -> Result<PowerSnapshot, ControlError> {
    if dict.get("powerAvailability").is_none() {
        return Ok(PowerSnapshot::default());
    }
    let percent = dict_u32(dict, "powerPercent")?;
    let cpu_percent = dict
        .get("powerCpuPercent")
        .map(|_| {
            u8::try_from(dict_u32(dict, "powerCpuPercent")?)
                .map_err(|_| invalid("power cpu percent exceeds u8"))
        })
        .transpose()?;
    let power_rate_mw = dict
        .get("powerRateMilliwatts")
        .map(|_| dict_u32(dict, "powerRateMilliwatts"))
        .transpose()?;
    let time_to_empty_secs = dict
        .get("powerTimeToEmptySecs")
        .map(|_| dict_u32(dict, "powerTimeToEmptySecs"))
        .transpose()?;
    let time_to_full_secs = dict
        .get("powerTimeToFullSecs")
        .map(|_| dict_u32(dict, "powerTimeToFullSecs"))
        .transpose()?;
    Ok(PowerSnapshot {
        available: parse_availability(dict_string(dict, "powerAvailability")?)?,
        present: dict_bool(dict, "powerPresent")?,
        percent: u8::try_from(percent).map_err(|_| invalid("power percent exceeds u8"))?,
        state: parse_power_state(dict_string(dict, "powerState")?)?,
        cpu_percent,
        power_rate_mw,
        time_to_empty_secs,
        time_to_full_secs,
    })
}

/// Absent profile keys (older peers) decode to the default snapshot. Unknown names in the list are
/// dropped rather than failing the whole snapshot.
pub(crate) fn power_profiles_snapshot(
    dict: &WireDict,
) -> Result<flamewm_api::system::PowerProfilesSnapshot, ControlError> {
    use flamewm_api::system::PowerProfile;
    if dict.get("powerProfilesAvailable").is_none() {
        return Ok(flamewm_api::system::PowerProfilesSnapshot::default());
    }
    let active = match dict_string(dict, "powerProfilesActive")? {
        "" => None,
        name => Some(
            PowerProfile::from_wire(name).ok_or_else(|| invalid("unknown active power profile"))?,
        ),
    };
    let profiles = dict_string(dict, "powerProfiles")?
        .split(',')
        .filter_map(PowerProfile::from_wire)
        .collect();
    Ok(flamewm_api::system::PowerProfilesSnapshot {
        available: dict_bool(dict, "powerProfilesAvailable")?,
        active,
        profiles,
    })
}

/// Absent Bluetooth keys (older peers) decode to the default snapshot. Device records are
/// tab-separated fields, one device per line.
pub(crate) fn bluetooth_snapshot(
    dict: &WireDict,
) -> Result<flamewm_api::system::BluetoothSnapshot, ControlError> {
    use flamewm_api::system::BluetoothDevice;
    if dict.get("bluetoothAvailable").is_none() {
        return Ok(flamewm_api::system::BluetoothSnapshot::default());
    }
    // Keep icons parallel to the legacy device records so older clients can still decode them.
    let mut icons = match dict.get("bluetoothDeviceIcons") {
        Some(value) => required_string(value, "bluetoothDeviceIcons")?,
        None => "",
    }
    .split('\n');
    let devices = dict_string(dict, "bluetoothDevices")?
        .split('\n')
        .filter(|record| !record.is_empty())
        .map(|record| {
            let fields: Vec<&str> = record.split('\t').collect();
            let (path, address, name, paired, trusted, connected, adapter) = match fields.as_slice()
            {
                [path, address, name, paired, trusted, connected] => {
                    (*path, *address, *name, *paired, *trusted, *connected, "")
                }
                [path, address, name, paired, trusted, connected, adapter] => (
                    *path, *address, *name, *paired, *trusted, *connected, *adapter,
                ),
                _ => return Err(invalid("bluetooth device record")),
            };
            Ok(BluetoothDevice {
                path: path.to_owned(),
                adapter: adapter.to_owned(),
                address: address.to_owned(),
                name: name.to_owned(),
                icon: icons.next().unwrap_or_default().to_owned(),
                paired: paired == "1",
                trusted: trusted == "1",
                connected: connected == "1",
            })
        })
        .collect::<Result<Vec<_>, ControlError>>()?;
    Ok(flamewm_api::system::BluetoothSnapshot {
        adapter_path: match dict.get("bluetoothAdapterPath") {
            Some(value) => required_string(value, "bluetoothAdapterPath")?.to_owned(),
            None => String::new(),
        },
        available: dict_bool(dict, "bluetoothAvailable")?,
        powered: dict_bool(dict, "bluetoothPowered")?,
        blocked: match dict.get("bluetoothBlocked") {
            Some(value) => required_bool(value, "bluetoothBlocked")?,
            None => false,
        },
        discovering: match dict.get("bluetoothDiscovering") {
            Some(value) => required_bool(value, "bluetoothDiscovering")?,
            None => false,
        },
        devices,
    })
}

pub(crate) fn system_snapshot(dict: &WireDict) -> Result<SystemSnapshot, ControlError> {
    let strength = dict_u32(dict, "networkStrength")?;
    let volume = dict_u32(dict, "audioVolume")?;
    Ok(SystemSnapshot {
        revision: dict_u64(dict, "revision")?,
        network: NetworkSnapshot {
            availability: parse_availability(dict_string(dict, "networkAvailability")?)?,
            generation: dict_u64(dict, "networkGeneration")?,
            kind: parse_network_kind(dict_string(dict, "networkKind")?)?,
            label: dict_string(dict, "networkLabel")?.to_owned(),
            strength_percent: u8::try_from(strength)
                .map_err(|_| invalid("network strength exceeds u8"))?,
            wifi_enabled: dict_bool(dict, "wifiEnabled")?,
            // Optional for older peers: unknown hardware state is not a fabricated block.
            wifi_hardware_enabled: match dict.get("wifiHardwareEnabled") {
                Some(value) => required_bool(value, "wifiHardwareEnabled")?,
                None => true,
            },
            // Optional for older peers: absent means no unconfirmed Wi-Fi write.
            wifi_pending: match dict.get("wifiPending") {
                Some(value) => Some(required_bool(value, "wifiPending")?),
                None => None,
            },
            networking_enabled: dict_bool(dict, "networkingEnabled")?,
            active_path: dict_string(dict, "networkActivePath")?.to_owned(),
            // Optional for older peers that predate this key: absent means no connected AP.
            active_access_point_path: match dict.get("networkActiveAccessPointPath") {
                Some(value) => required_string(value, "networkActiveAccessPointPath")?.to_owned(),
                None => String::new(),
            },
            // Optional for older peers: absent means the wireless interface is unknown.
            interface: match dict.get("networkInterface") {
                Some(value) => required_string(value, "networkInterface")?.to_owned(),
                None => String::new(),
            },
            access_points: dict_value(dict, "accessPoints").and_then(|value| {
                required_array(value, "accessPoints")?
                    .iter()
                    .map(access_point_snapshot)
                    .collect::<Result<Vec<_>, _>>()
            })?,
            // Optional for older peers: absent means no VPN profiles.
            vpn_profiles: match dict.get("vpnProfiles") {
                Some(value) => required_array(value, "vpnProfiles")?
                    .iter()
                    .map(vpn_profile_snapshot)
                    .collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
            },
            // Optional for older peers: absent means no saved Wi-Fi profiles.
            wifi_profiles: match dict.get("wifiProfiles") {
                Some(value) => required_array(value, "wifiProfiles")?
                    .iter()
                    .map(wifi_profile_snapshot)
                    .collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
            },
            // Optional for older peers: absent means no captive portal is reported.
            captive_portal: if let Some(value) = dict.get("captivePortal") {
                if required_bool(value, "captivePortal")? {
                    Some(optional_string(dict, "captivePortalUrl")?.unwrap_or_default())
                } else {
                    None
                }
            } else {
                None
            },
            pending_secret: if dict_bool(dict, "hasPendingNetworkSecret")? {
                Some(NetworkSecretRequestSnapshot {
                    request_id: dict_u64(dict, "pendingNetworkSecretRequestId")?,
                    access_point_path: dict_string(dict, "pendingNetworkSecretAccessPointPath")?
                        .to_owned(),
                    authentication_retry: matches!(
                        dict.get("pendingNetworkSecretAuthenticationRetry"),
                        Some(WireValue::Bool(true))
                    ),
                })
            } else {
                None
            },
        },
        media: MediaSnapshot {
            availability: parse_availability(dict_string(dict, "mediaAvailability")?)?,
            generation: dict_u64(dict, "mediaGeneration")?,
            active_bus_name: dict_string(dict, "mediaBusName")?.to_owned(),
            identity: dict_string(dict, "mediaIdentity")?.to_owned(),
            title: dict_string(dict, "mediaTitle")?.to_owned(),
            artist: dict_string(dict, "mediaArtist")?.to_owned(),
            playback: parse_playback(dict_string(dict, "mediaPlayback")?)?,
            can_play: dict_bool(dict, "mediaCanPlay")?,
            can_pause: dict_bool(dict, "mediaCanPause")?,
            can_next: dict_bool(dict, "mediaCanNext")?,
            can_previous: dict_bool(dict, "mediaCanPrevious")?,
        },
        power: power_snapshot(dict)?,
        power_profiles: power_profiles_snapshot(dict)?,
        bluetooth: bluetooth_snapshot(dict)?,
        brightness: brightness_snapshot(dict)?,
        output_brightness: output_brightness_snapshot(dict)?,
        audio: AudioSnapshot {
            availability: parse_availability(dict_string(dict, "audioAvailability")?)?,
            generation: dict_u64(dict, "audioGeneration")?,
            server_generation: dict_u64(dict, "audioServerGeneration")?,
            sink_name: dict_string(dict, "audioSinkName")?.to_owned(),
            volume_percent: u8::try_from(volume).map_err(|_| invalid("audio volume exceeds u8"))?,
            muted: dict_bool(dict, "audioMuted")?,
            ..AudioSnapshot::default()
        }
        .with_items(
            dict_value(dict, "audioEndpoints")
                .and_then(|value| required_array(value, "audioEndpoints"))?
                .iter()
                .map(audio_endpoint_snapshot)
                .collect::<Result<Vec<_>, _>>()?,
            dict_value(dict, "audioStreams")
                .and_then(|value| required_array(value, "audioStreams"))?
                .iter()
                .map(audio_stream_snapshot)
                .collect::<Result<Vec<_>, _>>()?,
        ),
    })
}

pub(crate) fn audio_endpoint_wire_value(endpoint: &AudioEndpointSnapshot) -> WireValue {
    WireValue::Dict(dict_of([
        ("id", WireValue::U32(endpoint.id)),
        (
            "kind",
            WireValue::String(audio_endpoint_kind_name(endpoint.kind).to_owned()),
        ),
        ("name", WireValue::String(endpoint.name.clone())),
        (
            "description",
            WireValue::String(endpoint.description.clone()),
        ),
        ("volume", WireValue::U32(u32::from(endpoint.volume_percent))),
        ("muted", WireValue::Bool(endpoint.muted)),
        ("default", WireValue::Bool(endpoint.is_default)),
    ]))
}

pub(crate) fn audio_stream_wire_value(stream: &AudioStreamSnapshot) -> WireValue {
    let mut out = WireDict::new();
    out.insert("id".to_owned(), WireValue::U32(stream.id));
    out.insert("endpointId".to_owned(), WireValue::U32(stream.endpoint_id));
    out.insert("name".to_owned(), WireValue::String(stream.name.clone()));
    out.insert(
        "volume".to_owned(),
        WireValue::U32(u32::from(stream.volume_percent)),
    );
    out.insert("muted".to_owned(), WireValue::Bool(stream.muted));
    // Optional identity keys are omitted when unknown so older peers see the original shape.
    for (key, value) in [
        ("appName", &stream.app_name),
        ("appId", &stream.app_id),
        ("iconName", &stream.icon_name),
        ("processBinary", &stream.process_binary),
        ("mediaName", &stream.media_name),
    ] {
        if let Some(value) = value {
            out.insert(key.to_owned(), WireValue::String(value.clone()));
        }
    }
    WireValue::Dict(out)
}

pub(crate) fn audio_endpoint_snapshot(
    value: &WireValue,
) -> Result<AudioEndpointSnapshot, ControlError> {
    let dict = required_dict(value, "audio endpoint")?;
    Ok(AudioEndpointSnapshot {
        id: dict_u32(dict, "id")?,
        kind: parse_audio_endpoint_kind(dict_string(dict, "kind")?)?,
        name: dict_string(dict, "name")?.to_owned(),
        description: dict_string(dict, "description")?.to_owned(),
        volume_percent: u8::try_from(dict_u32(dict, "volume")?)
            .map_err(|_| invalid("audio endpoint volume exceeds u8"))?,
        muted: dict_bool(dict, "muted")?,
        is_default: dict_bool(dict, "default")?,
    })
}

pub(crate) fn audio_stream_snapshot(
    value: &WireValue,
) -> Result<AudioStreamSnapshot, ControlError> {
    let dict = required_dict(value, "audio stream")?;
    Ok(AudioStreamSnapshot {
        id: dict_u32(dict, "id")?,
        endpoint_id: dict_u32(dict, "endpointId")?,
        name: dict_string(dict, "name")?.to_owned(),
        volume_percent: u8::try_from(dict_u32(dict, "volume")?)
            .map_err(|_| invalid("audio stream volume exceeds u8"))?,
        muted: dict_bool(dict, "muted")?,
        app_name: optional_string(dict, "appName")?,
        app_id: optional_string(dict, "appId")?,
        icon_name: optional_string(dict, "iconName")?,
        process_binary: optional_string(dict, "processBinary")?,
        media_name: optional_string(dict, "mediaName")?,
    })
}

/// Absent key means `None`; a present key must be a string.
pub(crate) fn optional_string(dict: &WireDict, key: &str) -> Result<Option<String>, ControlError> {
    dict.get(key)
        .map(|value| required_string(value, key).map(str::to_owned))
        .transpose()
}
