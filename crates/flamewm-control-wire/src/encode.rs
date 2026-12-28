use super::*;
use flamewm_api::clipboard::ClipboardHistoryEntry;
use std::cell::RefCell;
use std::sync::Arc;

/// Last encoded `SettingsSnapshotChanged` dict. The key is the full snapshot content: derived keys
/// can change without a revision bump, so `revision` alone is not a valid cache key. One entry
/// keeps the hot path bounded to consecutive applies of the same content. The dict is shared, so
/// a hit hands out an `Arc` clone instead of a deep copy of the map.
struct SettingsDictCache {
    entry: Option<(SettingsSnapshot, Arc<WireDict>)>,
    misses: usize,
}

thread_local! {
    static SETTINGS_DICT_CACHE: RefCell<SettingsDictCache> =
        const { RefCell::new(SettingsDictCache { entry: None, misses: 0 }) };
}

fn build_settings_dict(snapshot: &SettingsSnapshot) -> WireDict {
    let mut out = WireDict::new();
    out.insert("revision".to_owned(), WireValue::U64(snapshot.revision));
    for (key, value) in &snapshot.values {
        out.insert(key.clone(), setting_wire_value(value));
    }
    out
}

/// Shared form of the settings dict. A cache hit is an `Arc` clone (no map copy). Use this for
/// read-only consumers.
#[must_use]
pub fn settings_dict_shared(snapshot: &SettingsSnapshot) -> Arc<WireDict> {
    SETTINGS_DICT_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        if let Some((cached, dict)) = cache.entry.as_ref()
            && cached == snapshot
        {
            return Arc::clone(dict);
        }
        let dict = Arc::new(build_settings_dict(snapshot));
        cache.entry = Some((snapshot.clone(), Arc::clone(&dict)));
        cache.misses += 1;
        dict
    })
}

/// Owned form for callers that need a plain `WireDict`. Production encoders use
/// `settings_dict_shared` with `WireValue::SharedDict`. The cache always keeps a handle, so the
/// map is always copied here.
#[must_use]
pub fn settings_dict(snapshot: &SettingsSnapshot) -> WireDict {
    (*settings_dict_shared(snapshot)).clone()
}

#[cfg(test)]
pub(crate) fn settings_dict_cache_misses() -> usize {
    SETTINGS_DICT_CACHE.with(|slot| slot.borrow().misses)
}

#[cfg(test)]
pub(crate) fn reset_settings_dict_cache() {
    SETTINGS_DICT_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        cache.entry = None;
        cache.misses = 0;
    });
}

#[must_use]
pub fn workspace_dict(snapshot: &WorkspaceSnapshot) -> WireDict {
    dict_of([
        ("revision", WireValue::U64(snapshot.revision)),
        ("count", WireValue::U32(u32_saturating(snapshot.count))),
        (
            "activeIndex",
            WireValue::I32(i32_saturating(snapshot.active_index)),
        ),
        (
            "lastIndex",
            WireValue::I32(snapshot.last_index.map_or(-1, i32_saturating)),
        ),
        ("names", WireValue::StringArray(snapshot.names.clone())),
        (
            "occupancy",
            WireValue::Array(
                snapshot
                    .occupancy
                    .iter()
                    .map(|count| WireValue::U32(u32_saturating(*count)))
                    .collect(),
            ),
        ),
    ])
}

#[must_use]
pub fn shell_bootstrap_dict(snapshot: &ShellBootstrapSnapshot) -> WireDict {
    dict_of([
        (
            "windows",
            WireValue::Array(snapshot.windows.iter().map(window_wire_value).collect()),
        ),
        (
            "workspaces",
            WireValue::Dict(workspace_dict(&snapshot.workspaces)),
        ),
        ("panels", WireValue::Dict(panels_dict(&snapshot.panels))),
        (
            "applications",
            WireValue::Array(
                snapshot
                    .applications
                    .iter()
                    .map(application_wire_value)
                    .collect(),
            ),
        ),
        (
            "sessionCapabilities",
            WireValue::StringArray(session_capability_names(snapshot.session)),
        ),
        (
            "displays",
            WireValue::Dict(display_dict(&snapshot.displays)),
        ),
        ("system", WireValue::Dict(system_dict(&snapshot.system))),
    ])
}

#[must_use]
pub fn display_dict(snapshot: &DisplaySnapshot) -> WireDict {
    let mut out = WireDict::new();
    out.insert("generation".to_owned(), WireValue::U64(snapshot.generation));
    out.insert(
        "outputCount".to_owned(),
        WireValue::U32(u32_saturating(snapshot.outputs.len())),
    );
    out.insert(
        "hasPending".to_owned(),
        WireValue::Bool(snapshot.pending.is_some()),
    );
    if let Some(pending) = &snapshot.pending {
        out.insert(
            "pendingTx".to_owned(),
            WireValue::U64(pending.transaction.0),
        );
        out.insert(
            "pendingDeadlineMs".to_owned(),
            WireValue::U64(pending.deadline_ms),
        );
        out.insert(
            "pendingOutput".to_owned(),
            WireValue::String(pending.output.as_str().to_owned()),
        );
        out.insert("pendingMode".to_owned(), WireValue::U64(pending.mode.0));
    }
    out.insert(
        "outputs".to_owned(),
        WireValue::Array(snapshot.outputs.iter().map(output_wire_value).collect()),
    );
    out
}

#[must_use]
pub fn shortcut_dict(snapshot: &ShortcutSnapshot) -> WireDict {
    let mut out = WireDict::new();
    out.insert("revision".to_owned(), WireValue::U64(snapshot.revision));
    for (action, binding) in &snapshot.bindings {
        out.insert(
            action.clone(),
            WireValue::String(binding.0.clone().unwrap_or_default()),
        );
    }
    out
}

/// Free text for a D-Bus string argument. libdbus-rs appends a `&str` as a C string, so the bytes
/// after an interior NUL are dropped without an error: a title `"Mail\0x"` would reach the client
/// as `"Mail"`. NUL becomes `?`, the same placeholder the D-Bus error text uses.
pub(crate) fn wire_text(text: &str) -> String {
    text.replace('\0', "?")
}

/// Appends `text` with tab and newline (the record separators) replaced by a space, and NUL
/// replaced by `?` (see [`wire_text`]: a NUL would cut the whole record blob on the wire).
fn push_record_text(out: &mut String, text: &str) {
    out.extend(text.chars().map(|ch| match ch {
        '\t' | '\n' => ' ',
        '\0' => '?',
        other => other,
    }));
}

/// Appends a Bluetooth boolean flag as the digit `1` or `0`, the same text as `u8::from(flag)`.
fn push_record_flag(out: &mut String, flag: bool) {
    out.push(if flag { '1' } else { '0' });
}

#[must_use]
pub fn system_dict(snapshot: &SystemSnapshot) -> WireDict {
    let mut out = WireDict::new();
    out.insert("revision".to_owned(), WireValue::U64(snapshot.revision));
    out.insert(
        "networkAvailability".to_owned(),
        WireValue::String(availability_name(snapshot.network.availability).to_owned()),
    );
    out.insert(
        "networkGeneration".to_owned(),
        WireValue::U64(snapshot.network.generation),
    );
    out.insert(
        "networkKind".to_owned(),
        WireValue::String(network_kind_name(snapshot.network.kind).to_owned()),
    );
    out.insert(
        "networkLabel".to_owned(),
        WireValue::String(snapshot.network.label.clone()),
    );
    out.insert(
        "networkStrength".to_owned(),
        WireValue::U32(u32::from(snapshot.network.strength_percent)),
    );
    out.insert(
        "wifiEnabled".to_owned(),
        WireValue::Bool(snapshot.network.wifi_enabled),
    );
    out.insert(
        "wifiHardwareEnabled".to_owned(),
        WireValue::Bool(snapshot.network.wifi_hardware_enabled),
    );
    if let Some(pending) = snapshot.network.wifi_pending {
        out.insert("wifiPending".to_owned(), WireValue::Bool(pending));
    }
    out.insert(
        "networkingEnabled".to_owned(),
        WireValue::Bool(snapshot.network.networking_enabled),
    );
    out.insert(
        "networkActivePath".to_owned(),
        WireValue::String(snapshot.network.active_path.clone()),
    );
    out.insert(
        "networkActiveAccessPointPath".to_owned(),
        WireValue::String(snapshot.network.active_access_point_path.clone()),
    );
    out.insert(
        "networkInterface".to_owned(),
        WireValue::String(snapshot.network.interface.clone()),
    );
    out.insert(
        "accessPoints".to_owned(),
        WireValue::Array(
            snapshot
                .network
                .access_points
                .iter()
                .map(access_point_wire_value)
                .collect(),
        ),
    );
    out.insert(
        "vpnProfiles".to_owned(),
        WireValue::Array(
            snapshot
                .network
                .vpn_profiles
                .iter()
                .map(vpn_profile_wire_value)
                .collect(),
        ),
    );
    out.insert(
        "wifiProfiles".to_owned(),
        WireValue::Array(
            snapshot
                .network
                .wifi_profiles
                .iter()
                .map(wifi_profile_wire_value)
                .collect(),
        ),
    );
    // Present only while a captive portal is reported. The URL key is always written with it, empty
    // when no safe URL exists.
    if let Some(url) = &snapshot.network.captive_portal {
        out.insert("captivePortal".to_owned(), WireValue::Bool(true));
        out.insert(
            "captivePortalUrl".to_owned(),
            WireValue::String(url.clone()),
        );
    }
    out.insert(
        "hasPendingNetworkSecret".to_owned(),
        WireValue::Bool(snapshot.network.pending_secret.is_some()),
    );
    if let Some(pending) = &snapshot.network.pending_secret {
        out.insert(
            "pendingNetworkSecretAuthenticationRetry".to_owned(),
            WireValue::Bool(pending.authentication_retry),
        );
        out.insert(
            "pendingNetworkSecretRequestId".to_owned(),
            WireValue::U64(pending.request_id),
        );
        out.insert(
            "pendingNetworkSecretAccessPointPath".to_owned(),
            WireValue::String(pending.access_point_path.clone()),
        );
    }
    out.insert(
        "mediaAvailability".to_owned(),
        WireValue::String(availability_name(snapshot.media.availability).to_owned()),
    );
    out.insert(
        "mediaGeneration".to_owned(),
        WireValue::U64(snapshot.media.generation),
    );
    out.insert(
        "mediaBusName".to_owned(),
        WireValue::String(snapshot.media.active_bus_name.clone()),
    );
    out.insert(
        "mediaIdentity".to_owned(),
        WireValue::String(snapshot.media.identity.clone()),
    );
    out.insert(
        "mediaTitle".to_owned(),
        WireValue::String(snapshot.media.title.clone()),
    );
    out.insert(
        "mediaArtist".to_owned(),
        WireValue::String(snapshot.media.artist.clone()),
    );
    out.insert(
        "mediaPlayback".to_owned(),
        WireValue::String(playback_name(snapshot.media.playback).to_owned()),
    );
    out.insert(
        "mediaCanPlay".to_owned(),
        WireValue::Bool(snapshot.media.can_play),
    );
    out.insert(
        "mediaCanPause".to_owned(),
        WireValue::Bool(snapshot.media.can_pause),
    );
    out.insert(
        "mediaCanNext".to_owned(),
        WireValue::Bool(snapshot.media.can_next),
    );
    out.insert(
        "mediaCanPrevious".to_owned(),
        WireValue::Bool(snapshot.media.can_previous),
    );
    out.insert(
        "powerAvailability".to_owned(),
        WireValue::String(availability_name(snapshot.power.available).to_owned()),
    );
    out.insert(
        "powerPresent".to_owned(),
        WireValue::Bool(snapshot.power.present),
    );
    out.insert(
        "powerPercent".to_owned(),
        WireValue::U32(u32::from(snapshot.power.percent)),
    );
    out.insert(
        "powerState".to_owned(),
        WireValue::String(power_state_name(snapshot.power.state).to_owned()),
    );
    // Optional: absent while the battery menu is closed; older peers ignore the whole group.
    if let Some(cpu) = snapshot.power.cpu_percent {
        out.insert("powerCpuPercent".to_owned(), WireValue::U32(u32::from(cpu)));
    }
    if let Some(milliwatts) = snapshot.power.power_rate_mw {
        out.insert("powerRateMilliwatts".to_owned(), WireValue::U32(milliwatts));
    }
    if let Some(secs) = snapshot.power.time_to_empty_secs {
        out.insert("powerTimeToEmptySecs".to_owned(), WireValue::U32(secs));
    }
    if let Some(secs) = snapshot.power.time_to_full_secs {
        out.insert("powerTimeToFullSecs".to_owned(), WireValue::U32(secs));
    }
    out.insert(
        "powerProfilesAvailable".to_owned(),
        WireValue::Bool(snapshot.power_profiles.available),
    );
    out.insert(
        "powerProfilesActive".to_owned(),
        WireValue::String(
            snapshot
                .power_profiles
                .active
                .map_or("", flamewm_api::system::PowerProfile::wire)
                .to_owned(),
        ),
    );
    out.insert(
        "powerProfiles".to_owned(),
        WireValue::String(
            snapshot
                .power_profiles
                .profiles
                .iter()
                .map(|profile| profile.wire())
                .collect::<Vec<_>>()
                .join(","),
        ),
    );
    out.insert(
        "bluetoothAdapterPath".to_owned(),
        WireValue::String(snapshot.bluetooth.adapter_path.clone()),
    );
    out.insert(
        "bluetoothAvailable".to_owned(),
        WireValue::Bool(snapshot.bluetooth.available),
    );
    out.insert(
        "bluetoothPowered".to_owned(),
        WireValue::Bool(snapshot.bluetooth.powered),
    );
    out.insert(
        "bluetoothBlocked".to_owned(),
        WireValue::Bool(snapshot.bluetooth.blocked),
    );
    out.insert(
        "bluetoothDiscovering".to_owned(),
        WireValue::Bool(snapshot.bluetooth.discovering),
    );
    // Both lists are written in one pass into two buffers: no per-record `String`, no per-field
    // `replace` copy, no `join`. Every text field goes through `push_record_text`: a tab, newline
    // or NUL in any of them would break the record or cut the blob on the wire.
    let mut device_records = String::new();
    let mut device_icons = String::new();
    for (index, device) in snapshot.bluetooth.devices.iter().enumerate() {
        if index > 0 {
            device_records.push('\n');
            device_icons.push('\n');
        }
        push_record_text(&mut device_records, &device.path);
        device_records.push('\t');
        push_record_text(&mut device_records, &device.address);
        device_records.push('\t');
        push_record_text(&mut device_records, &device.name);
        device_records.push('\t');
        push_record_flag(&mut device_records, device.paired);
        device_records.push('\t');
        push_record_flag(&mut device_records, device.trusted);
        device_records.push('\t');
        push_record_flag(&mut device_records, device.connected);
        device_records.push('\t');
        push_record_text(&mut device_records, &device.adapter);
        push_record_text(&mut device_icons, &device.icon);
    }
    out.insert(
        "bluetoothDevices".to_owned(),
        WireValue::String(device_records),
    );
    out.insert(
        "bluetoothDeviceIcons".to_owned(),
        WireValue::String(device_icons),
    );
    out.insert(
        "brightnessAvailability".to_owned(),
        WireValue::String(availability_name(snapshot.brightness.availability).to_owned()),
    );
    out.insert(
        "brightnessGeneration".to_owned(),
        WireValue::U64(snapshot.brightness.generation),
    );
    out.insert(
        "brightnessPercent".to_owned(),
        WireValue::U32(u32::from(snapshot.brightness.percent)),
    );
    if let Some(connector) = &snapshot.output_brightness.pointer_connector {
        out.insert(
            "outputBrightnessPointer".to_owned(),
            WireValue::String(connector.clone()),
        );
    }
    out.insert(
        "outputBrightnessLevels".to_owned(),
        WireValue::Array(
            snapshot
                .output_brightness
                .levels
                .iter()
                .map(|level| {
                    WireValue::Dict(dict_of([
                        ("connector", WireValue::String(level.connector.clone())),
                        ("percent", WireValue::U32(u32::from(level.percent))),
                    ]))
                })
                .collect(),
        ),
    );
    out.insert(
        "audioAvailability".to_owned(),
        WireValue::String(availability_name(snapshot.audio.availability).to_owned()),
    );
    out.insert(
        "audioGeneration".to_owned(),
        WireValue::U64(snapshot.audio.generation),
    );
    out.insert(
        "audioServerGeneration".to_owned(),
        WireValue::U64(snapshot.audio.server_generation),
    );
    out.insert(
        "audioSinkName".to_owned(),
        WireValue::String(snapshot.audio.sink_name.clone()),
    );
    out.insert(
        "audioVolume".to_owned(),
        WireValue::U32(u32::from(snapshot.audio.volume_percent)),
    );
    out.insert(
        "audioMuted".to_owned(),
        WireValue::Bool(snapshot.audio.muted),
    );
    out.insert(
        "audioEndpoints".to_owned(),
        WireValue::Array(
            snapshot
                .audio
                .endpoints()
                .iter()
                .map(audio_endpoint_wire_value)
                .collect(),
        ),
    );
    out.insert(
        "audioStreams".to_owned(),
        WireValue::Array(
            snapshot
                .audio
                .streams()
                .iter()
                .map(audio_stream_wire_value)
                .collect(),
        ),
    );
    out
}

#[must_use]
pub fn panels_dict(snapshot: &PanelsSnapshot) -> WireDict {
    let mut out = WireDict::new();
    out.insert("revision".to_owned(), WireValue::U64(snapshot.revision));
    out.insert(
        "panelCount".to_owned(),
        WireValue::U32(u32_saturating(snapshot.panels.len())),
    );
    out.insert(
        "taskCount".to_owned(),
        WireValue::U32(u32_saturating(snapshot.tasks.len())),
    );
    out.insert(
        "pinnedCount".to_owned(),
        WireValue::U32(u32_saturating(snapshot.pinned_apps.len())),
    );
    out.insert(
        "panels".to_owned(),
        WireValue::Array(snapshot.panels.iter().map(panel_wire_value).collect()),
    );
    out.insert(
        "tasks".to_owned(),
        WireValue::Array(
            snapshot
                .tasks
                .iter()
                .map(|entry| {
                    let mut item = WireDict::new();
                    item.insert(
                        "id".to_owned(),
                        WireValue::String(entry.id.as_str().to_owned()),
                    );
                    item.insert(
                        "appId".to_owned(),
                        WireValue::String(entry.app_id.as_str().to_owned()),
                    );
                    item.insert(
                        "order".to_owned(),
                        WireValue::U32(u32_saturating(entry.order_index)),
                    );
                    match &entry.kind {
                        TaskEntryKind::PinnedSlot { window } => {
                            item.insert("kind".to_owned(), WireValue::String("pin".to_owned()));
                            if let Some(window) = window {
                                item.insert("windowId".to_owned(), WireValue::U64(window.id));
                                item.insert(
                                    "windowGeneration".to_owned(),
                                    WireValue::U64(window.generation),
                                );
                            }
                        }
                        TaskEntryKind::Window { window } => {
                            item.insert("kind".to_owned(), WireValue::String("window".to_owned()));
                            item.insert("windowId".to_owned(), WireValue::U64(window.id));
                            item.insert(
                                "windowGeneration".to_owned(),
                                WireValue::U64(window.generation),
                            );
                        }
                    }
                    WireValue::Dict(item)
                })
                .collect(),
        ),
    );
    out.insert(
        "pinnedApps".to_owned(),
        WireValue::StringArray(
            snapshot
                .pinned_apps
                .iter()
                .map(|app| app.as_str().to_owned())
                .collect(),
        ),
    );
    out
}

#[must_use]
pub fn session_capability_names(capabilities: SessionCapabilities) -> Vec<String> {
    [
        (capabilities.lock, "lock"),
        (capabilities.logout, "logout"),
        (capabilities.suspend, "suspend"),
        (capabilities.hibernate, "hibernate"),
        (capabilities.reboot, "reboot"),
        (capabilities.shutdown, "shutdown"),
    ]
    .into_iter()
    .filter(|(enabled, _)| *enabled)
    .map(|(_, name)| name.to_owned())
    .collect()
}

pub(crate) fn output_wire_value(output: &OutputSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert(
        "id".to_owned(),
        WireValue::String(output.id.as_str().to_owned()),
    );
    item.insert(
        "connector".to_owned(),
        WireValue::String(output.connector.clone()),
    );
    item.insert(
        "edid".to_owned(),
        WireValue::String(output.edid_identity.clone()),
    );
    item.insert("connected".to_owned(), WireValue::Bool(output.connected));
    item.insert("primary".to_owned(), WireValue::Bool(output.primary));
    item.insert("x".to_owned(), WireValue::I32(output.geometry.x));
    item.insert("y".to_owned(), WireValue::I32(output.geometry.y));
    item.insert("width".to_owned(), WireValue::I32(output.geometry.width));
    item.insert("height".to_owned(), WireValue::I32(output.geometry.height));
    item.insert("mode".to_owned(), WireValue::U64(output.current_mode.0));
    item.insert(
        "scale".to_owned(),
        WireValue::U32(u32::from(output.shell_scale_percent)),
    );
    item.insert(
        "rotation".to_owned(),
        WireValue::U32(crate::call::rotation_to_wire(output.rotation)),
    );
    item.insert(
        "modes".to_owned(),
        WireValue::Array(
            output
                .modes
                .iter()
                .map(|mode| {
                    let mut value = WireDict::new();
                    value.insert("id".to_owned(), WireValue::U64(mode.id.0));
                    value.insert("width".to_owned(), WireValue::I32(mode.resolution.width));
                    value.insert("height".to_owned(), WireValue::I32(mode.resolution.height));
                    value.insert(
                        "refreshMillihz".to_owned(),
                        WireValue::I32(mode.refresh_millihz),
                    );
                    value.insert("preferred".to_owned(), WireValue::Bool(mode.preferred));
                    WireValue::Dict(value)
                })
                .collect(),
        ),
    );
    WireValue::Dict(item)
}

pub(crate) fn window_wire_value(window: &WindowSnapshot) -> WireValue {
    WireValue::Dict(dict_of([
        ("windowId", WireValue::U64(window.reference.id)),
        ("generation", WireValue::U64(window.reference.generation)),
        ("title", WireValue::String(wire_text(&window.title))),
        (
            "appId",
            WireValue::String(wire_text(window.app_id.as_str())),
        ),
        ("outerX", WireValue::I32(window.outer_geometry.x)),
        ("outerY", WireValue::I32(window.outer_geometry.y)),
        ("outerWidth", WireValue::I32(window.outer_geometry.width)),
        ("outerHeight", WireValue::I32(window.outer_geometry.height)),
        ("restoreX", WireValue::I32(window.restore_geometry.x)),
        ("restoreY", WireValue::I32(window.restore_geometry.y)),
        (
            "restoreWidth",
            WireValue::I32(window.restore_geometry.width),
        ),
        (
            "restoreHeight",
            WireValue::I32(window.restore_geometry.height),
        ),
        (
            "state",
            WireValue::String(window_state_name(window.state).to_owned()),
        ),
        ("sticky", WireValue::Bool(window.sticky)),
        ("focused", WireValue::Bool(window.focused)),
        ("workspaceIndex", WireValue::I32(window.workspace.index)),
        (
            "workspaceRevision",
            WireValue::U64(window.workspace.revision),
        ),
        (
            "output",
            WireValue::String(window.output.as_str().to_owned()),
        ),
        ("stateGeneration", WireValue::U64(window.state_generation)),
        ("unresponsive", WireValue::Bool(window.unresponsive)),
        ("skipTaskbar", WireValue::Bool(window.skip_taskbar)),
        ("attention", WireValue::Bool(window.attention)),
    ]))
}

pub(crate) fn application_wire_value(application: &DesktopApplication) -> WireValue {
    WireValue::Dict(dict_of([
        ("id", WireValue::String(application.id.as_str().to_owned())),
        ("name", WireValue::String(application.name.clone())),
        (
            "genericName",
            WireValue::String(application.generic_name.clone()),
        ),
        ("comment", WireValue::String(application.comment.clone())),
        (
            "startupWmClass",
            WireValue::String(application.startup_wm_class.clone()),
        ),
        ("argv", WireValue::StringArray(application.argv.clone())),
        (
            "keywords",
            WireValue::StringArray(application.keywords.clone()),
        ),
        ("iconName", WireValue::String(application.icon_name.clone())),
        (
            "categories",
            WireValue::StringArray(application.categories.clone()),
        ),
    ]))
}

pub(crate) const fn window_state_name(state: WindowState) -> &'static str {
    match state {
        WindowState::Normal => "normal",
        WindowState::Minimized => "minimized",
        WindowState::Maximized => "maximized",
        WindowState::Fullscreen => "fullscreen",
        WindowState::Hidden => "hidden",
    }
}

pub(crate) fn panel_wire_value(panel: &PanelSnapshot) -> WireValue {
    let mut item = WireDict::new();
    item.insert(
        "output".to_owned(),
        WireValue::String(panel.output.as_str().to_owned()),
    );
    item.insert(
        "edge".to_owned(),
        WireValue::String(panel.edge.as_str().to_owned()),
    );
    item.insert(
        "size".to_owned(),
        WireValue::U32(u32::from(panel.logical_size)),
    );
    item.insert("visible".to_owned(), WireValue::Bool(panel.visible));
    item.insert("x".to_owned(), WireValue::I32(panel.geometry.x));
    item.insert("y".to_owned(), WireValue::I32(panel.geometry.y));
    item.insert("width".to_owned(), WireValue::I32(panel.geometry.width));
    item.insert("height".to_owned(), WireValue::I32(panel.geometry.height));
    item.insert("windowX".to_owned(), WireValue::I32(panel.window.x));
    item.insert("windowY".to_owned(), WireValue::I32(panel.window.y));
    item.insert("windowWidth".to_owned(), WireValue::I32(panel.window.width));
    item.insert(
        "windowHeight".to_owned(),
        WireValue::I32(panel.window.height),
    );
    WireValue::Dict(item)
}

pub(crate) fn setting_wire_value(value: &SettingValue) -> WireValue {
    match value {
        SettingValue::Boolean(value) => WireValue::Bool(*value),
        SettingValue::Integer(value) => WireValue::I64(*value),
        SettingValue::Percent(value) => WireValue::U32(u32::from(*value)),
        SettingValue::Rgb(value) => WireValue::U32(*value),
        SettingValue::Text(value) => WireValue::String(value.clone()),
    }
}

pub(crate) fn setting_value(value: &WireValue) -> Result<SettingValue, ControlError> {
    let invalid = || ControlError {
        name: flamewm_control_core::error_name(ErrorCode::InvalidArgument),
        code: ErrorCode::InvalidArgument,
        message: "settings change contains unsupported variant type".to_owned(),
    };
    match value {
        WireValue::Bool(value) => Ok(SettingValue::Boolean(*value)),
        WireValue::I64(value) => Ok(SettingValue::Integer(*value)),
        WireValue::I32(value) => Ok(SettingValue::Integer(i64::from(*value))),
        WireValue::U32(value) => Ok(SettingValue::Integer(i64::from(*value))),
        WireValue::String(value) => Ok(SettingValue::Text(value.clone())),
        _ => Err(invalid()),
    }
}

pub(crate) fn setting_value_for_key(
    key: &str,
    value: &WireValue,
) -> Result<SettingValue, ControlError> {
    match key {
        "DesktopSelectionFillOpacity"
        | "WindowSnapPreviewFillOpacity"
        | "surfaceOpacity"
        | "surfaceBlurPercent"
        | "surfaceSaturationPercent"
        | "surfaceOutlineOpacity"
        | "dock.surfaceOpacity"
        | "dock.surfaceBlurPercent"
        | "dock.surfaceOutlineOpacity"
        | "windowOutlineOpacity"
        | "blueLightFilter"
        | "glassOpacityPercent"
        | "glassBlurPx"
        | "taskbarOpacityPercent"
        | "accentOpacity" => {
            let percent = required_u32(value, key)?;
            Ok(SettingValue::Percent(
                u8::try_from(percent).map_err(|_| invalid("percentage exceeds u8"))?,
            ))
        }
        _ => setting_value(value),
    }
}

pub(crate) fn clipboard_entry_value(entry: &ClipboardHistoryEntry) -> WireValue {
    WireValue::Dict(dict_of([
        ("id", WireValue::U64(entry.id)),
        ("preview", WireValue::String(entry.preview.clone())),
        (
            "len",
            WireValue::U64(u64::try_from(entry.len).unwrap_or(u64::MAX)),
        ),
    ]))
}

#[cfg(test)]
mod settings_dict_cache_tests {
    use super::*;
    use flamewm_api::settings::SettingValue;

    fn ordered(dict: &WireDict) -> Vec<(&str, WireValue)> {
        dict.iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect()
    }

    #[test]
    fn unchanged_settings_content_reuses_cached_wire_items() {
        reset_settings_dict_cache();
        let mut snapshot = SettingsSnapshot::new(11);
        snapshot
            .values
            .insert("Dark".to_owned(), SettingValue::Boolean(true));
        let first = settings_dict_shared(&snapshot);
        assert_eq!(settings_dict_cache_misses(), 1);
        let second = settings_dict_shared(&snapshot);
        assert_eq!(
            settings_dict_cache_misses(),
            1,
            "identical content must be a cache hit"
        );
        assert!(
            Arc::ptr_eq(&first, &second),
            "a cache hit must hand out the shared map, not a copy"
        );
        assert_eq!(first, second);
        assert_eq!(
            ordered(&second),
            vec![
                ("Dark", WireValue::Bool(true)),
                ("revision", WireValue::U64(11)),
            ],
            "D-Bus wire order, types and values must be unchanged on reuse"
        );
        assert_eq!(
            settings_dict(&snapshot),
            *second,
            "owned wrapper must match the shared map"
        );
        assert_eq!(settings_dict_cache_misses(), 1);
    }

    #[test]
    fn derived_key_change_without_revision_bump_reencodes() {
        reset_settings_dict_cache();
        let mut snapshot = SettingsSnapshot::new(7);
        snapshot
            .values
            .insert("Dark".to_owned(), SettingValue::Boolean(false));
        let before = settings_dict(&snapshot);
        snapshot.values.insert(
            "accentDerived".to_owned(),
            SettingValue::Text("#D32F2F".to_owned()),
        );
        let after = settings_dict(&snapshot);
        assert_eq!(
            settings_dict_cache_misses(),
            2,
            "same revision but new derived key must miss the content cache"
        );
        assert_ne!(before, after);
        assert_eq!(
            ordered(&after),
            vec![
                ("Dark", WireValue::Bool(false)),
                ("accentDerived", WireValue::String("#D32F2F".to_owned())),
                ("revision", WireValue::U64(7)),
            ],
            "derived key must keep its exact wire type, value and ordering"
        );
        let again = settings_dict(&snapshot);
        assert_eq!(settings_dict_cache_misses(), 2);
        assert_eq!(again, after);
    }
}
