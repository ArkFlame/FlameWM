# L21 shared hub request: control-wire network identity

`crates/flamewm-control-wire` is the last consumer that has not followed the
`flamewm-api::system::NetworkSnapshot` / `NetworkAccessPointSnapshot` extension. It is a shared hub
outside this unit's owned paths, so the exact change is requested here.

## Source-confirmed problems

1. `crates/flamewm-control-wire/src/system.rs` (`access_point_snapshot`, around line 101)
   constructs `NetworkAccessPointSnapshot` with only `path`, `ssid`, `strength_percent`,
   `secured`, `known`. The struct now also has `device_path`, `ssid_bytes` and `security`, so this
   file does not compile.
2. `crates/flamewm-control-wire/src/system.rs` (`system_snapshot`, around line 216) constructs
   `NetworkSnapshot` without `wifi_hardware_enabled` or `wifi_pending`, so it does not compile and
   the shell would otherwise never see a hardware block or a pending Wi-Fi write.
3. `crates/flamewm-control-wire/src/tests.rs` (`system_fixture`, around line 507) has the same two
   incomplete literals.
4. Even once it compiles, `access_point_wire_value` (system.rs line 20) and the `system_dict`
   encoder in `encode.rs` (around lines 180-228) drop `device_path`, `ssid_bytes`, `security`,
   `wifi_hardware_enabled` and `wifi_pending`, so AP identity is lost across the WM-to-shell
   control boundary.

## Requested exact change

### 1. `crates/flamewm-control-wire/src/system.rs`: security codec

Place next to the other `wire_enum_codec!` invocations (after `NetworkKind`):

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

Add `NetworkSecurity` to the `flamewm_api::system` import list in
`crates/flamewm-control-wire/src/lib.rs` (lines 19-25), next to `NetworkAccessPointSnapshot`;
`system.rs` sees it through `use super::*`.

### 2. `crates/flamewm-control-wire/src/system.rs`: access-point encode

In `access_point_wire_value`, after the `path` entry:

```rust
    item.insert(
        "devicePath".to_owned(),
        WireValue::String(point.device_path.clone()),
    );
    item.insert(
        "ssidBytes".to_owned(),
        WireValue::Bytes(std::sync::Arc::new(point.ssid_bytes.clone())),
    );
    item.insert(
        "security".to_owned(),
        WireValue::String(network_security_name(point.security).to_owned()),
    );
```

`ssid` stays the rendered display label; raw bytes are never rendered.

### 3. `crates/flamewm-control-wire/src/system.rs`: access-point decode

In `access_point_snapshot`, bind the display label first and add the three fields:

```rust
    let ssid = dict_string(dict, "ssid")?.to_owned();
    Ok(NetworkAccessPointSnapshot {
        path: dict_string(dict, "path")?.to_owned(),
        // Optional for older peers: no adapter identity before this key existed.
        device_path: dict.get("devicePath").map_or(Ok(String::new()), |value| {
            required_string(value, "devicePath").map(str::to_owned)
        })?,
        // Optional for older peers: the rendered SSID's bytes are the best identity they offer.
        ssid_bytes: match dict.get("ssidBytes") {
            Some(WireValue::Bytes(bytes)) => bytes.as_ref().clone(),
            Some(_) => return Err(invalid("access point ssidBytes must be a byte array")),
            None => ssid.as_bytes().to_vec(),
        },
        ssid,
        strength_percent: u8::try_from(strength)
            .map_err(|_| invalid("access point strength exceeds u8"))?,
        secured: dict_bool(dict, "secured")?,
        // Optional for older peers: unknown security is never treated as open.
        security: match dict.get("security") {
            Some(value) => parse_network_security(required_string(value, "security")?)?,
            None => NetworkSecurity::Unknown,
        },
        known: dict_bool(dict, "known")?,
    })
```

### 4. `crates/flamewm-control-wire/src/encode.rs`: snapshot encode

In `system_dict`, after `wifiEnabled`:

```rust
    out.insert(
        "wifiHardwareEnabled".to_owned(),
        WireValue::Bool(snapshot.network.wifi_hardware_enabled),
    );
    if let Some(pending) = snapshot.network.wifi_pending {
        out.insert("wifiPending".to_owned(), WireValue::Bool(pending));
    }
```

### 5. `crates/flamewm-control-wire/src/system.rs`: snapshot decode

In `system_snapshot`, after `wifi_enabled`:

```rust
            // Optional for older peers: absent means no hardware block is known.
            wifi_hardware_enabled: match dict.get("wifiHardwareEnabled") {
                Some(value) => required_bool(value, "wifiHardwareEnabled")?,
                None => true,
            },
            // Optional for older peers: absent means no unconfirmed Wi-Fi write.
            wifi_pending: match dict.get("wifiPending") {
                Some(value) => Some(required_bool(value, "wifiPending")?),
                None => None,
            },
```

### 6. `crates/flamewm-control-wire/src/tests.rs`: fixture

In `system_fixture` add the missing fields so the literal compiles and the round-trip test covers
them:

```rust
            wifi_hardware_enabled: true,
            wifi_pending: None,
```

and on the access point:

```rust
            access_points: vec![NetworkAccessPointSnapshot {
                path: "/nm/ap/1".to_owned(),
                device_path: "/nm/dev/0".to_owned(),
                ssid: "ArkNet 5G".to_owned(),
                ssid_bytes: b"ArkNet 5G".to_vec(),
                strength_percent: 82,
                secured: true,
                security: NetworkSecurity::WpaPsk,
                known: true,
            }],
```

## Compatibility

- Older peers keep decoding: every new key is optional on read with the same defaults as
  `NetworkSnapshot::default()` (`wifi_hardware_enabled: true`, `wifi_pending: None`) and
  `NetworkAccessPointSnapshot::default()` (`device_path` empty, `security` unknown,
  `ssid_bytes` from the rendered SSID).
- Existing tests that strip keys by prefix (`brightness*`, `power*`) still pass because the new
  keys are only read when present.
- Adding `wifiPending` only when `Some` keeps `None` and absent identical on the wire, matching
  the `powerCpuPercent` precedent.

## Evidence

- `crates/flamewm-control-wire/src/system.rs:20`, `:101`, `:216`
- `crates/flamewm-control-wire/src/encode.rs:180-228`
- `crates/flamewm-control-wire/src/tests.rs:507-530`
- `crates/flamewm-api/src/system.rs:63-107` (the extended DTO)
