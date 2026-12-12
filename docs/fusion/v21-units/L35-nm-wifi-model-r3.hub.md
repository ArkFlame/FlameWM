# L35 shared hub request

## `flamewm-control-wire`: carry the new network identity fields

L35 changed `flamewm_api::system::NetworkAccessPointSnapshot` (added `device_path`,
`ssid_bytes`, `security`) and `NetworkSnapshot` (added `wifi_hardware_enabled`,
`wifi_pending`). `flamewm-control-wire` is owned by L46, so its constructor literals
no longer compile until the wire codec below carries the fields. Applying this keeps
the raw SSID identity end to end from the platform process to the shell instead of
silently decoding to defaults.

### 1. `crates/flamewm-control-wire/src/system.rs`

Import the new type where the other `flamewm_api::system` types are imported
(`use super::*` re-exports them through `flamewm-control-wire/src/lib.rs`; add
`NetworkSecurity` to that list if it is not re-exported).

After the `NetworkKind` `wire_enum_codec!` invocation, add:

```rust
wire_enum_codec!(NetworkSecurity, network_security_name, parse_network_security, "network security is invalid", {
    Unknown => "unknown",
    Open => "open",
    WpaPsk => "wpa-psk",
    WpaEap => "wpa-eap",
    Sae => "sae",
    Owe => "owe",
    Enterprise192 => "enterprise-192",
});
```

Replace `access_point_wire_value` with:

```rust
pub(crate) fn access_point_wire_value(point: &NetworkAccessPointSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert("path".to_owned(), WireValue::String(point.path.clone()));
    item.insert(
        "devicePath".to_owned(),
        WireValue::String(point.device_path.clone()),
    );
    item.insert("ssid".to_owned(), WireValue::String(point.ssid.clone()));
    item.insert(
        "ssidBytes".to_owned(),
        WireValue::Bytes(std::sync::Arc::new(point.ssid_bytes.clone())),
    );
    item.insert(
        "strength".to_owned(),
        WireValue::U32(u32::from(point.strength_percent)),
    );
    item.insert("secured".to_owned(), WireValue::Bool(point.secured));
    item.insert(
        "security".to_owned(),
        WireValue::String(network_security_name(point.security).to_owned()),
    );
    item.insert("known".to_owned(), WireValue::Bool(point.known));
    WireValue::Dict(item)
}
```

Replace `access_point_snapshot` with:

```rust
pub(crate) fn access_point_snapshot(
    value: &WireValue,
) -> Result<NetworkAccessPointSnapshot, ControlError> {
    let dict = required_dict(value, "accessPoint")?;
    let strength = dict_u32(dict, "strength")?;
    Ok(NetworkAccessPointSnapshot {
        path: dict_string(dict, "path")?.to_owned(),
        // Optional for older peers: an empty adapter path degrades to "unknown adapter".
        device_path: match dict.get("devicePath") {
            Some(value) => required_string(value, "devicePath")?.to_owned(),
            None => String::new(),
        },
        ssid: dict_string(dict, "ssid")?.to_owned(),
        // Optional for older peers: empty bytes mean "fall back to the display SSID".
        ssid_bytes: match dict.get("ssidBytes") {
            Some(WireValue::Bytes(bytes)) => bytes.as_ref().clone(),
            Some(_) => return Err(invalid("ssidBytes must be a byte array")),
            None => Vec::new(),
        },
        strength_percent: u8::try_from(strength)
            .map_err(|_| invalid("access point strength exceeds u8"))?,
        secured: dict_bool(dict, "secured")?,
        security: match dict.get("security") {
            Some(value) => parse_network_security(required_string(value, "security")?)?,
            None => NetworkSecurity::Unknown,
        },
        known: dict_bool(dict, "known")?,
    })
}
```

In `system_dict`, after the `"wifiEnabled"` entry, add:

```rust
    out.insert(
        "wifiHardwareEnabled".to_owned(),
        WireValue::Bool(snapshot.network.wifi_hardware_enabled),
    );
    if let Some(pending) = snapshot.network.wifi_pending {
        out.insert("wifiPending".to_owned(), WireValue::Bool(pending));
    }
```

In `system_snapshot`, inside the `NetworkSnapshot` literal after `wifi_enabled`, add:

```rust
            // Optional for older peers: unknown hardware state is not a fabricated block.
            wifi_hardware_enabled: match dict.get("wifiHardwareEnabled") {
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| invalid("wifiHardwareEnabled must be bool"))?,
                None => true,
            },
            wifi_pending: match dict.get("wifiPending") {
                Some(value) => Some(
                    value
                        .as_bool()
                        .ok_or_else(|| invalid("wifiPending must be bool"))?,
                ),
                None => None,
            },
```

### 2. `crates/flamewm-control-wire/src/tests.rs`

The `NetworkAccessPointSnapshot` literal (around line 517) and the enclosing
`NetworkSnapshot` literal need the new fields. Add
`..NetworkAccessPointSnapshot::default()` to the access-point literal and
`wifi_hardware_enabled: true, wifi_pending: None,` (or `..NetworkSnapshot::default()`
only if no other field is set after it) to the snapshot literal, so the round-trip
test still compiles and exercises the defaults.
