use std::borrow::Cow;

use flamewm_api::system::{BluetoothDevice, BluetoothDeviceOp, BluetoothSnapshot};

use super::*;

/// The truthful connection sentence for the popup subtitle. The template carries no fixed prefix,
/// so every state reads as a full phrase ("Connected to X", "Not connected", ...). Static phrases
/// are borrowed so an unchanged subtitle costs no allocation.
#[must_use]
pub fn connection_sentence(system: &flamewm_api::system::SystemSnapshot) -> Cow<'static, str> {
    let network = &system.network;
    if let Some(target) = network.wifi_pending {
        return Cow::Borrowed(if target {
            "Turning Wi-Fi on"
        } else {
            "Turning Wi-Fi off"
        });
    }
    if !network.wifi_hardware_enabled && network.kind != flamewm_api::system::NetworkKind::Wired {
        return Cow::Borrowed("Wi-Fi is blocked by hardware");
    }
    if !network.wifi_enabled && network.kind != flamewm_api::system::NetworkKind::Wired {
        return Cow::Borrowed("Wi-Fi is off");
    }
    match network.kind {
        flamewm_api::system::NetworkKind::Connecting => Cow::Borrowed("Connecting"),
        flamewm_api::system::NetworkKind::Wired if !network.active_path.is_empty() => {
            Cow::Borrowed("Connected (wired)")
        }
        flamewm_api::system::NetworkKind::Disconnected
        | flamewm_api::system::NetworkKind::Unavailable => Cow::Borrowed("Not connected"),
        _ => crate::taskbar::status::network::connected_row(system)
            .map_or(Cow::Borrowed("Not connected"), |row| {
                Cow::Owned(format!("Connected to {}", row.label))
            }),
    }
}

/// True when the session-local airplane policy has a restore record and its radios are off.
#[must_use]
pub fn airplane_active(system: &flamewm_api::system::SystemSnapshot) -> bool {
    if system.network.wifi_enabled || system.bluetooth.powered {
        return false;
    }
    flamewm_api::paths::XdgDirs::from_env()
        .runtime_dir()
        .map(|path| path.join("flamewm-airplane-radios"))
        .is_some_and(|path| path.is_file())
}

/// Confirmed radio state shown by the switch; unavailable Bluetooth is not treated as enabled.
#[must_use]
pub fn airplane_radios_disabled(system: &flamewm_api::system::SystemSnapshot) -> bool {
    (!system.network.wifi_enabled || !system.network.wifi_hardware_enabled)
        && (!system.bluetooth.available || !system.bluetooth.powered)
}

/// The sign-in URL the popup may open, or `None`. Mirrors `captive_portal_open_url` in
/// `flamewm_integrations_core::network`: `http` or `https`, printable ASCII without spaces, at
/// most 2048 bytes. The producer validates first; this check runs again because the value
/// crosses a process boundary before it reaches the opener.
#[must_use]
pub fn captive_portal_url(network: &flamewm_api::system::NetworkSnapshot) -> Option<&str> {
    const MAX_URL_BYTES: usize = 2048;
    let url = network.captive_portal.as_deref()?;
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let usable = !rest.is_empty()
        && url.len() <= MAX_URL_BYTES
        && url.bytes().all(|byte| byte.is_ascii_graphic());
    usable.then_some(url)
}

/// Keyboard focus ring: the focused network row gets the live accent outline; the others clear it.
pub fn project_network_focus(
    document: &mut impl UiDocumentAccess,
    focus: Option<usize>,
) -> Result<(), String> {
    // One reused id buffer: the eight slot ids rebuild without a per-slot allocation.
    let mut row = String::with_capacity(16);
    for slot in 0..crate::taskbar::status::network::NETWORK_SLOT_COUNT {
        row.clear();
        let _ = write!(row, "network-slot-{}", slot + 1);
        paint_focus_ring(document, &row, focus == Some(slot))?;
    }
    Ok(())
}

/// Shows a failed or pending popup network action as one status line. `None` clears it.
pub fn project_network_status(
    document: &mut impl UiDocumentAccess,
    error: Option<&str>,
) -> Result<(), String> {
    document.visible("network-action-error", error.is_some())?;
    document.text_ref("network-action-error", error.unwrap_or_default())
}

/// The device label of one AP: its interface name, or the device object path tail when no
/// interface was reported.
fn adapter_device_label(ap: &flamewm_api::system::NetworkAccessPointSnapshot) -> &str {
    if ap.interface.is_empty() {
        ap.device_path.rsplit('/').next().unwrap_or_default()
    } else {
        ap.interface.as_str()
    }
}

/// True when the scan reports rows from more than one wireless device. Computed once per
/// projection: [`ap_adapter_label`] then needs no scan for the common single-device case.
fn multiple_adapter_devices(network: &flamewm_api::system::NetworkSnapshot) -> bool {
    // Two distinct non-empty device labels, found by borrowed comparison: the previous
    // BTreeSet allocated one String per access point on every call.
    let mut first: Option<&str> = None;
    for ap in &network.access_points {
        let current = adapter_device_label(ap);
        if current.is_empty() {
            continue;
        }
        match first {
            None => first = Some(current),
            Some(existing) if existing != current => return true,
            Some(_) => {}
        }
    }
    false
}

/// Adapter label for one AP row, shown only when the scan spans more than one wireless
/// device. The identity is the originating device's interface name
/// (`NetworkAccessPointSnapshot::interface`, from that device's `Device.Interface`) —
/// never the snapshot-global `interface`, which names only the scan-owning device and
/// would mislabel rows reported by another adapter. Falls back to the device object
/// path tail when an interface was not reported. `Bluetooth` rows set the precedent:
/// the real adapter path is appended to the status node when several adapters are present.
/// `multiple_devices` is [`multiple_adapter_devices`] for the same snapshot.
fn ap_adapter_label(
    network: &flamewm_api::system::NetworkSnapshot,
    ap_path: &str,
    multiple_devices: bool,
) -> Option<String> {
    if !multiple_devices {
        return None;
    }
    let label = network
        .access_points
        .iter()
        .find(|ap| ap.path == ap_path)
        .map(adapter_device_label)
        .unwrap_or_default();
    (!label.is_empty()).then(|| format!("device {label}"))
}

/// Expands the `>` details of the visible row whose AP path is `expanded`: its status line lists
/// the real model fields (signal, security, saved state, AP object). Rows not on this page are
/// left as projected. Only model values are shown; nothing is fabricated.
pub fn project_network_details(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    query: &flamewm_shell_core::status::NetworkQuery,
    scroll_offset: u32,
    expanded: Option<&str>,
) -> Result<(), String> {
    let Some(path) = expanded else {
        return Ok(());
    };
    let rows = crate::taskbar::status::network::project_visible_rows(
        &snapshot.system,
        query,
        scroll_offset,
    );
    let Some(row) = rows.iter().find(|row| row.path == path) else {
        return Ok(());
    };
    let access_point = row.path.rsplit('/').next().unwrap_or_default();
    let mut details = format!(
        "Signal {}% · {} · {} · AP {}",
        row.strength_percent,
        crate::taskbar::status::network::security_label(row.security, row.secured),
        if row.known {
            "saved profile"
        } else {
            "not saved"
        },
        access_point,
    );
    let network = &snapshot.system.network;
    let multiple_devices = multiple_adapter_devices(network);
    if let Some(adapter) = ap_adapter_label(network, &row.path, multiple_devices) {
        details.push_str(" · ");
        details.push_str(&adapter);
    }
    document.text(&format!("network-slot-{}-status", row.slot + 1), details)
}

pub fn project_network(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
) -> Result<(), String> {
    project_network_full(
        document,
        snapshot,
        &flamewm_shell_core::status::NetworkQuery::default(),
        0,
        None,
    )
}

/// Full network projection: Networks header, `WiFi` toggle, search filter over
/// the full snapshot, Connected/Available grouping, full AP scroll/
/// virtualization, secure Connect via `SecretAgent`. No fake hotspot/QR/
/// traffic. The secret value itself is never projected.
pub fn project_network_full(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    query: &flamewm_shell_core::status::NetworkQuery,
    scroll_offset: u32,
    forget_confirmation: Option<&(String, u64)>,
) -> Result<(), String> {
    // Rows keep model order and AP path identity; the page window maps into the
    // `network-slot-N` rows. The secret value is never projected.
    //
    // The popover model alone answers the scan/disconnect flags. Building the full
    // `NetworkPopoverView` here would clone the pending-secret path and up to eight
    // row labels on every network event, and its `visible_rows` are superseded by
    // `project_visible_rows` below, so it is not built.
    let network = &snapshot.system.network;
    let popover = crate::taskbar::status::network::popover(&snapshot.system);
    // Reused scratch strings: the eight slot ids and their status lines rebuild without a
    // per-slot allocation, and text is borrowed so an unchanged label is never cloned.
    let mut slot_id = String::with_capacity(16);
    let mut name_id = String::with_capacity(24);
    let mut status_id = String::with_capacity(28);
    let mut status = String::with_capacity(32);
    let mut forget_id = String::with_capacity(24);
    // Dedicated connected container: independent of paging, shown on every page.
    // The connected row is filtered by the same search query as Available rows.
    let connected = crate::taskbar::status::network::connected_row(&snapshot.system)
        .filter(|row| query.matches(&row.label));
    document.text_ref(
        "network-connected",
        connected.as_ref().map_or("", |row| row.label.as_str()),
    )?;
    status.clear();
    if let Some(row) = &connected {
        let _ = write!(status, "Connected · {}%", row.strength_percent);
    }
    document.text_ref("network-connected-status", &status)?;
    document.visible("network-connected-row", connected.is_some())?;
    document.visible("network-connected", connected.is_some())?;
    // Sign-in row: only while NetworkManager reports a portal with a URL that passes the check.
    document.visible("network-portal-row", captive_portal_url(network).is_some())?;
    document.visible(
        "network-hidden-join",
        network.wifi_enabled && network.wifi_hardware_enabled,
    )?;
    if let Some(popover) = popover {
        // The dedicated connected row above already names the connection; repeating
        // "Connected to X" in the subtitle would render the same state twice. The
        // sentence stays for every state without that row (and when the search
        // filter hides the row, this subtitle is the only place naming it).
        let sentence = if connected.is_some() {
            Cow::Borrowed("")
        } else {
            connection_sentence(&snapshot.system)
        };
        document.text_ref("wifi-connected-name", &sentence)?;
        // The label stays static; the query lives inside the input box so the
        // layout never shifts while typing.
        let filter_empty = query.filter.trim().is_empty();
        document.text_ref(
            "network-filter-value",
            if filter_empty {
                ""
            } else {
                query.filter.as_str()
            },
        )?;
        document.visible("network-filter-placeholder", filter_empty)?;
        document.visible("network-wifi-toggle", true)?;
        let airplane_on = airplane_radios_disabled(&snapshot.system);
        document.visible("network-airplane-toggle", true)?;
        document.attribute(
            "network-airplane-toggle",
            "aria-pressed",
            if airplane_on { "true" } else { "false" },
        )?;
        document.toggle(
            "network-airplane-track",
            "network-airplane-knob",
            airplane_on,
        )?;
        document.toggle(
            "network-wifi-track",
            "network-wifi-knob",
            snapshot.system.network.wifi_enabled,
        )?;
        let wifi_hard_blocked = !snapshot.system.network.wifi_hardware_enabled;
        document.attribute(
            "network-wifi-toggle",
            "disabled",
            if wifi_hard_blocked { "true" } else { "false" },
        )?;
        document.attribute(
            "network-wifi-toggle",
            "title",
            if wifi_hard_blocked {
                "Wi-Fi is blocked by a hardware switch"
            } else {
                "Toggle Wi-Fi"
            },
        )?;
        paint_toggle_fill(
            document,
            "network-wifi-track",
            snapshot.system.network.wifi_enabled,
        )?;
        // The connected tile follows the live accent; the stylesheet keeps no fixed blue.
        document.background("network-connected-tile", crate::projection::task_accent())?;
        document.visible(
            "network-scan",
            popover.can_scan
                && snapshot.system.network.wifi_enabled
                && snapshot.system.network.wifi_hardware_enabled,
        )?;
        document.visible("network-disconnect", popover.can_disconnect)?;
        let connected_profile = connected
            .as_ref()
            .map(|row| row.profile_path.as_str())
            .filter(|path| !path.is_empty());
        project_wifi_forget(
            document,
            "network-connected-forget",
            connected_profile,
            forget_confirmation,
            network.generation,
            true,
        )?;
        document.visible(
            "network-forget-note",
            crate::taskbar::status::network::has_unlisted_saved_profiles(network),
        )?;

        let pending_secret_path = network
            .pending_secret
            .as_ref()
            .map(|request| request.access_point_path.as_str());
        let window = crate::taskbar::status::network::project_visible_rows(
            &snapshot.system,
            query,
            scroll_offset,
        );
        let multiple_devices = multiple_adapter_devices(network);
        for index in 0..crate::taskbar::status::network::NETWORK_SLOT_COUNT {
            let row = window.get(index);
            slot_id.clear();
            let _ = write!(slot_id, "network-slot-{}", index + 1);
            name_id.clear();
            let _ = write!(name_id, "{slot_id}-name");
            status_id.clear();
            let _ = write!(status_id, "{slot_id}-status");
            status.clear();
            if let Some(row) = row {
                let _ = write!(status, "{}%", row.strength_percent);
                if row.secured {
                    status.push_str(" · secured");
                }
                if row.known {
                    status.push_str(" · known");
                }
                if row.connected {
                    status.push_str(" · connected");
                }
                if pending_secret_path == Some(row.path.as_str()) {
                    status.push_str(" · password required");
                }
                if let Some(adapter) = ap_adapter_label(network, &row.path, multiple_devices) {
                    status.push_str(" · ");
                    status.push_str(&adapter);
                }
            }
            forget_id.clear();
            let _ = write!(forget_id, "{slot_id}-forget");
            project_wifi_forget(
                document,
                &forget_id,
                row.map(|row| row.profile_path.as_str())
                    .filter(|path| !path.is_empty()),
                forget_confirmation,
                network.generation,
                false,
            )?;
            document.visible(&slot_id, row.is_some())?;
            document.text_ref(&name_id, row.map_or("", |row| row.label.as_str()))?;
            document.text_ref(&status_id, &status)?;
        }
    } else {
        // The dedicated connected row above already names the connection; repeating
        // "Connected to X" in the subtitle would render the same state twice. The
        // sentence stays for every state without that row (and when the search
        // filter hides the row, this subtitle is the only place naming it).
        let sentence = if connected.is_some() {
            Cow::Borrowed("")
        } else {
            connection_sentence(&snapshot.system)
        };
        document.text_ref("wifi-connected-name", &sentence)?;
        for index in 0..crate::taskbar::status::network::NETWORK_SLOT_COUNT {
            slot_id.clear();
            let _ = write!(slot_id, "network-slot-{}", index + 1);
            name_id.clear();
            let _ = write!(name_id, "{slot_id}-name");
            status_id.clear();
            let _ = write!(status_id, "{slot_id}-status");
            document.visible(&slot_id, false)?;
            document.text_ref(&name_id, "")?;
            document.text_ref(&status_id, "")?;
        }
        document.visible("network-wifi-toggle", false)?;
        document.visible("network-scan", false)?;
        document.visible("network-disconnect", false)?;
        document.visible("network-connected-forget", false)?;
        document.visible("network-forget-note", false)?;
    }
    // `NetworkView::visible` is the availability matrix: hidden only when Unavailable,
    // or when the dedicated connected row already renders the connection (above).
    document.visible(
        "wifi-connected-name",
        network.availability != flamewm_api::system::ServiceAvailability::Unavailable
            && connected.is_none(),
    )?;
    Ok(())
}

/// Show Forget only for an unambiguous saved profile. The confirmation is
/// fenced by the profile object path and the `NetworkManager` generation.
fn project_wifi_forget(
    document: &mut impl UiDocumentAccess,
    id: &str,
    profile: Option<&str>,
    confirmation: Option<&(String, u64)>,
    generation: u64,
    connected: bool,
) -> Result<(), String> {
    document.visible(id, profile.is_some())?;
    let confirming = profile.is_some_and(|path| {
        confirmation.is_some_and(|(selected, revision)| selected == path && *revision == generation)
    });
    document.text_ref(id, if confirming { "Confirm" } else { "Forget" })?;
    let title = match (connected, confirming) {
        (true, true) => "Confirm forgetting and disconnecting this network",
        (true, false) => "Forget and disconnect this network",
        (false, true) => "Confirm forgetting this network",
        (false, false) => "Forget saved network",
    };
    document.attribute(id, "title", title)
}

/// Names for the Bluetooth row status: alias when present, address otherwise.
fn bluetooth_device_names<'a>(
    devices: impl Iterator<Item = &'a flamewm_api::system::BluetoothDevice>,
) -> String {
    // One String built in place: no intermediate `Vec` of borrowed names, no second join copy.
    let mut names = String::new();
    for device in devices {
        if !names.is_empty() {
            names.push_str(", ");
        }
        if device.name.is_empty() {
            names.push_str(&device.address);
        } else {
            names.push_str(&device.name);
        }
    }
    names
}

/// Status line for the Bluetooth row in the network popup. `None` hides the row when no adapter
/// exists, and while a device is connected: each connected device is already its own list entry
/// with a Disconnect button, so the row is removed and the device list takes its space.
#[must_use]
pub fn bluetooth_row_status(bluetooth: &flamewm_api::system::BluetoothSnapshot) -> Option<String> {
    if bluetooth.blocked {
        return Some("Blocked by radio switch".to_owned());
    }
    let presence = flamewm_integrations_linux::bluetooth::classify_bluetooth(
        bluetooth.available,
        bluetooth.available,
        false,
        bluetooth.powered,
    );
    if !presence.tray_visible() {
        return None;
    }
    if presence == flamewm_integrations_linux::bluetooth::BluetoothPresence::Off {
        return Some(presence.status_text().to_owned());
    }
    if bluetooth.devices.iter().any(|device| device.connected) {
        return None;
    }
    let paired = bluetooth_device_names(bluetooth.devices.iter().filter(|device| device.paired));
    if !paired.is_empty() {
        return Some(format!("Paired: {paired}"));
    }
    Some("On, no paired devices".to_owned())
}

const BLUETOOTH_SLOTS: usize = 6;

/// The same row window is used to paint and to resolve actions on recycled slots.
#[derive(Debug, Clone, Copy)]
pub struct BluetoothPage {
    first: usize,
    rows: usize,
}

impl Default for BluetoothPage {
    fn default() -> Self {
        Self {
            first: 0,
            rows: BLUETOOTH_SLOTS,
        }
    }
}

impl BluetoothPage {
    pub(crate) fn fit(&mut self, height: f32) -> bool {
        use crate::taskbar::status::network::{NETWORK_ROW_GAP, NETWORK_ROW_PITCH};
        let rows = ((height + NETWORK_ROW_GAP as f32) / NETWORK_ROW_PITCH as f32) as usize;
        let rows = rows.clamp(1, BLUETOOTH_SLOTS);
        let changed = self.rows != rows;
        self.rows = rows;
        changed
    }

    fn max_first(self, bluetooth: &BluetoothSnapshot) -> usize {
        let count = if bluetooth.powered {
            bluetooth.devices.len()
        } else {
            0
        };
        count.saturating_sub(self.rows)
    }

    pub(crate) fn scroll(&mut self, bluetooth: &BluetoothSnapshot, dy: f32) -> bool {
        let max = self.max_first(bluetooth);
        let current = self.first.min(max);
        self.first = if dy > 0.0 {
            current.saturating_add(1).min(max)
        } else if dy < 0.0 {
            current.saturating_sub(1)
        } else {
            current
        };
        self.first != current
    }

    fn devices(self, bluetooth: &BluetoothSnapshot) -> impl Iterator<Item = &BluetoothDevice> {
        let first = self.first.min(self.max_first(bluetooth));
        let powered = bluetooth.powered;
        let devices = bluetooth.devices.iter();
        devices
            .clone()
            .filter(move |device| powered && device.connected)
            .chain(
                devices
                    .clone()
                    .filter(move |device| powered && device.paired && !device.connected),
            )
            .chain(devices.filter(move |device| powered && !device.paired && !device.connected))
            .skip(first)
            .take(self.rows)
    }

    pub(crate) fn device(
        self,
        bluetooth: &BluetoothSnapshot,
        slot: usize,
    ) -> Option<&BluetoothDevice> {
        if !bluetooth.available || !bluetooth.powered {
            return None;
        }
        self.devices(bluetooth).nth(slot.checked_sub(1)?)
    }
}

pub(crate) fn bluetooth_link_action(device: &BluetoothDevice) -> (&'static str, BluetoothDeviceOp) {
    if device.connected {
        ("Disconnect", BluetoothDeviceOp::Disconnect)
    } else if device.paired {
        ("Connect", BluetoothDeviceOp::Connect)
    } else {
        ("Pair", BluetoothDeviceOp::Pair)
    }
}

/// Primary device for the compatibility route: connected first, then paired. Unpaired,
/// unconnected scan results are never a target: trusting one would pre-authorise a device
/// the user never paired.
fn bluetooth_primary_device(
    bluetooth: &flamewm_api::system::BluetoothSnapshot,
) -> Option<&flamewm_api::system::BluetoothDevice> {
    bluetooth
        .devices
        .iter()
        .find(|device| device.connected)
        .or_else(|| bluetooth.devices.iter().find(|device| device.paired))
}

/// Compatibility route for the former single-device control and its callers.
#[must_use]
pub fn bluetooth_trust_action(
    bluetooth: &flamewm_api::system::BluetoothSnapshot,
) -> Option<flamewm_api::system::SystemAction> {
    if !bluetooth.available || !bluetooth.powered {
        return None;
    }
    let device = bluetooth_primary_device(bluetooth)?;
    let action = flamewm_api::system::BluetoothDeviceAction::new_on_adapter(
        flamewm_api::system::BluetoothDeviceOp::SetTrusted(!device.trusted),
        &device.address,
        &device.adapter,
    )?;
    Some(flamewm_api::system::SystemAction::BluetoothDevice(action))
}

/// VPN rows the network popup shows. Profiles past this count stay out of the popup.
pub const VPN_ROW_SLOTS: usize = 4;

/// Click on VPN row `slot` (1-based): activates an inactive profile, deactivates an active one.
/// `None` when the slot has no profile or the UUID is malformed.
#[must_use]
pub fn vpn_toggle_action(
    network: &flamewm_api::system::NetworkSnapshot,
    slot: usize,
) -> Option<flamewm_api::system::SystemAction> {
    // Only projected rows are targets: profiles past VPN_ROW_SLOTS are never shown, so a route
    // naming one of them must not toggle it.
    if slot == 0 || slot > VPN_ROW_SLOTS {
        return None;
    }
    let profile = network.vpn_profiles.get(slot - 1)?;
    let uuid = flamewm_api::system::VpnConnectionUuid::new(&profile.uuid)?;
    let op = if profile.active {
        flamewm_api::system::VpnConnectionOp::Deactivate
    } else {
        flamewm_api::system::VpnConnectionOp::Activate
    };
    Some(flamewm_api::system::SystemAction::VpnConnection(
        flamewm_api::system::VpnConnectionAction { op, uuid },
    ))
}

/// Projects the VPN rows: name, and connected or not connected. Unused slots are hidden.
pub fn project_vpn_rows(
    document: &mut impl UiDocumentAccess,
    network: &flamewm_api::system::NetworkSnapshot,
) -> Result<(), String> {
    // Reused ids: four rows rebuild without per-slot allocations, and the status
    // line is a borrowed literal, never a fresh `String`.
    let mut row_id = String::with_capacity(24);
    let mut name_id = String::with_capacity(28);
    let mut status_id = String::with_capacity(30);
    for slot in 1..=VPN_ROW_SLOTS {
        let profile = network.vpn_profiles.get(slot - 1);
        row_id.clear();
        let _ = write!(row_id, "network-vpn-row-{slot}");
        name_id.clear();
        let _ = write!(name_id, "network-vpn-name-{slot}");
        status_id.clear();
        let _ = write!(status_id, "network-vpn-status-{slot}");
        document.visible(&row_id, profile.is_some())?;
        document.text_ref(&name_id, profile.map_or("", |p| p.id.as_str()))?;
        document.text_ref(
            &status_id,
            profile.map_or("", |p| {
                if p.active {
                    "Connected"
                } else {
                    "Not connected"
                }
            }),
        )?;
    }
    Ok(())
}

/// Adapter power switch for the independent Bluetooth card. Hidden without an adapter;
/// the knob follows the confirmed `BlueZ` Powered property, never a click target.
pub fn project_bluetooth_power(
    document: &mut impl UiDocumentAccess,
    bluetooth: &flamewm_api::system::BluetoothSnapshot,
) -> Result<(), String> {
    document.visible("network-bluetooth-power", bluetooth.available)?;
    document.attribute(
        "network-bluetooth-power",
        "disabled",
        if bluetooth.available { "false" } else { "true" },
    )?;
    document.toggle(
        "network-bluetooth-track",
        "network-bluetooth-knob",
        bluetooth.powered,
    )?;
    paint_toggle_fill(document, "network-bluetooth-track", bluetooth.powered)?;
    Ok(())
}

pub fn project_bluetooth_row(
    document: &mut impl UiDocumentAccess,
    bluetooth: &flamewm_api::system::BluetoothSnapshot,
) -> Result<(), String> {
    // Device rows already show connection state. Reserve this line for
    // discovery, power and empty states instead of repeating device names.
    let status = if bluetooth.blocked {
        Some("Blocked by radio switch")
    } else if !bluetooth.available {
        Some("Bluetooth unavailable")
    } else if !bluetooth.powered {
        Some("Bluetooth is off")
    } else if bluetooth.discovering {
        Some("Searching for devices…")
    } else if bluetooth.devices.is_empty() {
        Some("No devices found")
    } else {
        None
    };
    document.visible("network-bluetooth-row", status.is_some())?;
    document.text_ref("network-bluetooth-status", status.unwrap_or_default())
}

/// Projects a page of devices with identity-resolved actions.
pub fn project_bluetooth_devices(
    document: &mut impl UiDocumentAccess,
    bluetooth: &BluetoothSnapshot,
    page: BluetoothPage,
    forget_confirmation: Option<&(String, u64)>,
    revision: u64,
) -> Result<(), String> {
    let multiple_adapters = bluetooth.devices.first().is_some_and(|first| {
        bluetooth
            .devices
            .iter()
            .any(|device| device.adapter != first.adapter)
    });
    let mut devices = page.devices(bluetooth);
    let mut row_id = String::with_capacity(26);
    let mut id = String::with_capacity(35);
    for slot in 1..=BLUETOOTH_SLOTS {
        let device = devices.next().filter(|_| bluetooth.available);
        row_id.clear();
        let _ = write!(row_id, "network-bluetooth-device-{slot}");
        document.visible(&row_id, device.is_some())?;
        let Some(device) = device else { continue };
        id.clear();
        let _ = write!(id, "{row_id}-connected");
        document.visible(&id, device.connected)?;
        let icon = match device.icon.as_str() {
            "audio-card" | "audio-headphones" | "audio-headset" | "audio-speakers"
            | "multimedia-player" => "audio",
            "input-keyboard" => "keyboard",
            "computer" | "computer-laptop" => "computer",
            "phone" => "phone",
            "input-mouse" => "mouse",
            "input-gaming" => "gamepad",
            _ => "generic",
        };
        for variant in [
            "generic", "audio", "keyboard", "computer", "phone", "mouse", "gamepad",
        ] {
            id.clear();
            let _ = write!(id, "{row_id}-{variant}");
            document.visible(&id, icon == variant)?;
            if icon == variant {
                let fill = if device.connected {
                    crate::projection::task_accent()
                } else {
                    flamewm_ui_x11::UiColor {
                        r: 255,
                        g: 255,
                        b: 255,
                        a: 36,
                    }
                };
                document.background(&id, fill)?;
            }
        }
        id.clear();
        let _ = write!(id, "{row_id}-name");
        let name = if device.name.is_empty() {
            &device.address
        } else {
            &device.name
        };
        document.text_ref(&id, name)?;
        let status = if device.connected {
            "Connected"
        } else if device.paired {
            "Paired"
        } else {
            "Available"
        };
        id.clear();
        let _ = write!(id, "{row_id}-status");
        if multiple_adapters {
            document.text_ref(&id, &format!("{status} · {}", device.adapter))?;
        } else {
            document.text_ref(&id, status)?;
        }
        let confirmed = forget_confirmation.is_some_and(|(path, confirmed_revision)| {
            path == &device.path && *confirmed_revision == revision
        });
        for (action, label, visible) in [
            (
                "trust",
                if device.trusted { "Untrust" } else { "Trust" },
                device.paired,
            ),
            (
                "forget",
                if confirmed { "Confirm" } else { "Forget" },
                device.paired,
            ),
            ("link", bluetooth_link_action(device).0, true),
        ] {
            id.clear();
            let _ = write!(id, "{row_id}-{action}");
            document.visible(&id, visible)?;
            document.text_ref(&id, label)?;
            document.attribute(
                &id,
                "disabled",
                if bluetooth.powered { "false" } else { "true" },
            )?;
        }
    }
    Ok(())
}

/// Projects the independent Bluetooth card (`ui/shell/bluetooth-popup.html`): the adapter
/// power switch, the adapter/connected status row and the device list. No Wi-Fi node
/// is touched: the document carries only Bluetooth nodes.
pub fn project_bluetooth_popup(
    document: &mut impl UiDocumentAccess,
    bluetooth: &BluetoothSnapshot,
    page: BluetoothPage,
    forget_confirmation: Option<&(String, u64)>,
    revision: u64,
) -> Result<(), String> {
    project_bluetooth_power(document, bluetooth)?;
    project_bluetooth_row(document, bluetooth)?;
    project_bluetooth_devices(document, bluetooth, page, forget_confirmation, revision)
}

#[cfg(test)]
mod vpn_row_tests {
    use super::*;
    use flamewm_api::system::{NetworkSnapshot, SystemAction, VpnConnectionOp, VpnProfileSnapshot};

    fn network(active: bool) -> NetworkSnapshot {
        NetworkSnapshot {
            vpn_profiles: vec![VpnProfileSnapshot {
                uuid: "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f".to_owned(),
                id: "Office".to_owned(),
                active,
            }],
            ..NetworkSnapshot::default()
        }
    }

    #[test]
    fn vpn_row_click_activates_inactive_and_deactivates_active_profile() {
        let op = |active| match vpn_toggle_action(&network(active), 1) {
            Some(SystemAction::VpnConnection(action)) => Some(action.op),
            _ => None,
        };
        assert_eq!(op(false), Some(VpnConnectionOp::Activate));
        assert_eq!(op(true), Some(VpnConnectionOp::Deactivate));
    }

    #[test]
    fn vpn_row_click_ignores_empty_slot_and_malformed_uuid() {
        assert_eq!(vpn_toggle_action(&network(false), 2), None);
        assert_eq!(vpn_toggle_action(&network(false), 0), None);
        let mut bad = network(false);
        bad.vpn_profiles[0].uuid = "not-a-uuid".to_owned();
        assert_eq!(vpn_toggle_action(&bad, 1), None);
    }

    #[test]
    fn vpn_route_never_targets_a_profile_past_the_projected_rows() {
        let mut many = network(false);
        let template = many.vpn_profiles[0].clone();
        many.vpn_profiles = (0..=VPN_ROW_SLOTS).map(|_| template.clone()).collect();
        assert!(vpn_toggle_action(&many, VPN_ROW_SLOTS).is_some());
        assert_eq!(vpn_toggle_action(&many, VPN_ROW_SLOTS + 1), None);
    }
}

#[cfg(test)]
mod bluetooth_row_tests {
    use super::*;
    use flamewm_api::system::{BluetoothDevice, BluetoothSnapshot, SystemAction};

    fn device(
        address: &str,
        name: &str,
        paired: bool,
        trusted: bool,
        connected: bool,
    ) -> BluetoothDevice {
        BluetoothDevice {
            path: format!("/org/bluez/hci0/dev_{}", address.replace(':', "_")),
            adapter: "hci0".to_owned(),
            address: address.to_owned(),
            name: name.to_owned(),
            icon: String::new(),
            paired,
            trusted,
            connected,
        }
    }

    fn snapshot(powered: bool, devices: Vec<BluetoothDevice>) -> BluetoothSnapshot {
        BluetoothSnapshot {
            adapter_path: String::new(),
            available: true,
            powered,
            blocked: false,
            discovering: false,
            devices,
        }
    }

    // REGRESSION: no adapter hides the row and offers no action.
    // MUTATION: ignoring `available` shows "Off" on machines without BlueZ.
    #[test]
    fn absent_adapter_hides_row_and_offers_no_action() {
        let bluetooth = BluetoothSnapshot::default();
        assert_eq!(bluetooth_row_status(&bluetooth), None);
        assert_eq!(bluetooth_trust_action(&bluetooth), None);
    }

    #[test]
    fn powered_off_adapter_reads_off_and_offers_no_action() {
        let bluetooth = snapshot(
            false,
            vec![device("AA:BB:CC:DD:EE:01", "Headset", true, true, true)],
        );
        assert_eq!(bluetooth_row_status(&bluetooth).as_deref(), Some("Off"));
        assert_eq!(bluetooth_trust_action(&bluetooth), None);
    }

    // REGRESSION: a connected device is its own list entry, so the status row is removed (no
    // "Connected: <name>" text) and the device list takes its space.
    // MUTATION: restoring a connected-name status, or showing the row while any device is
    // connected, fails here.
    #[test]
    fn connected_device_removes_the_status_row() {
        let connected = snapshot(
            true,
            vec![
                device("AA:BB:CC:DD:EE:02", "Mouse", true, false, false),
                device("AA:BB:CC:DD:EE:01", "Headset", true, false, true),
            ],
        );
        assert_eq!(bluetooth_row_status(&connected), None);
    }

    #[test]
    fn paired_only_and_bare_adapter_keep_their_status() {
        let paired = snapshot(
            true,
            vec![device("AA:BB:CC:DD:EE:02", "Mouse", true, false, false)],
        );
        assert_eq!(
            bluetooth_row_status(&paired).as_deref(),
            Some("Paired: Mouse")
        );

        let bare = snapshot(true, Vec::new());
        assert_eq!(
            bluetooth_row_status(&bare).as_deref(),
            Some("On, no paired devices")
        );
    }

    #[test]
    fn empty_alias_falls_back_to_address_in_paired_status() {
        let bluetooth = snapshot(
            true,
            vec![device("AA:BB:CC:DD:EE:03", "", true, false, false)],
        );
        assert_eq!(
            bluetooth_row_status(&bluetooth).as_deref(),
            Some("Paired: AA:BB:CC:DD:EE:03")
        );
    }

    // REGRESSION: the click targets the primary device and inverts its current trust.
    // MUTATION: sending the current trust instead of its negation, or the wrong device, fails here.
    #[test]
    fn click_toggles_trust_of_the_primary_device() {
        let bluetooth = snapshot(
            true,
            vec![
                device("AA:BB:CC:DD:EE:02", "Mouse", true, false, false),
                device("AA:BB:CC:DD:EE:01", "Headset", true, true, true),
            ],
        );
        let action = bluetooth_trust_action(&bluetooth).expect("trust action");
        let SystemAction::BluetoothDevice(action) = action else {
            panic!("expected a bluetooth device action");
        };
        assert_eq!(action.address, "AA:BB:CC:DD:EE:01");
        assert_eq!(action.adapter, "hci0");
        assert_eq!(
            action.op,
            flamewm_api::system::BluetoothDeviceOp::SetTrusted(false)
        );
    }

    #[test]
    fn click_without_devices_or_with_malformed_address_does_nothing() {
        assert_eq!(bluetooth_trust_action(&snapshot(true, Vec::new())), None);
        let bad = snapshot(true, vec![device("not-an-address", "X", true, false, true)]);
        assert_eq!(bluetooth_trust_action(&bad), None);
    }

    // REGRESSION: a scanned, unpaired, unconnected device is never the trust target, even when it
    // is listed first. MUTATION: restoring the `devices.first()` fallback trusts it and fails here.
    #[test]
    fn click_never_targets_an_unpaired_scan_result() {
        let scanned_only = snapshot(
            true,
            vec![device("AA:BB:CC:DD:EE:04", "Speaker", false, false, false)],
        );
        assert_eq!(bluetooth_trust_action(&scanned_only), None);

        let mixed = snapshot(
            true,
            vec![
                device("AA:BB:CC:DD:EE:04", "Speaker", false, false, false),
                device("AA:BB:CC:DD:EE:02", "Mouse", true, false, false),
            ],
        );
        let Some(SystemAction::BluetoothDevice(action)) = bluetooth_trust_action(&mixed) else {
            panic!("expected the paired mouse to be the trust target");
        };
        assert_eq!(action.address, "AA:BB:CC:DD:EE:02");
    }
}

#[cfg(test)]
mod network_template_tests;
