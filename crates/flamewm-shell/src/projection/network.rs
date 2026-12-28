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
mod network_template_tests {
    use super::*;
    use crate::taskbar::status::network::{network_viewport_height, NETWORK_ROW_PITCH};
    use flamewm_api::system::ServiceAvailability;

    const NETWORK_ARTIFACT: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-network.rwr"));

    fn network_document() -> flamewm_ui_x11::UiDocument {
        flamewm_ui_x11::decode_document(NETWORK_ARTIFACT).expect("network artifact must decode")
    }

    #[test]
    fn wifi_heading_and_refresh_have_separate_aligned_boxes() {
        let mut document = network_document();
        for width in [240.0, 320.0, 461.0] {
            let viewport = (width, 470.0);
            let title = document
                .layout_box_by_id("network-header-title", viewport)
                .unwrap();
            let refresh = document.layout_box_by_id("network-scan", viewport).unwrap();
            assert!(
                title.0 + title.2 <= refresh.0 + 0.5,
                "{title:?} {refresh:?}"
            );
            assert!(refresh.0 > width / 2.0, "{refresh:?}");
            assert!(
                (title.1 + title.3 / 2.0 - refresh.1 - refresh.3 / 2.0).abs() < 1.0,
                "{title:?} {refresh:?}"
            );
        }
        // Optional software-rendered frame for inspecting the header layout.
        if let Some(path) = std::env::var_os("FLAMEWM_NETWORK_SHOT") {
            let mut snapshot = network_snapshot(
                "/ap/1",
                "Home network",
                vec![
                    ("/ap/1", "Home network", 82),
                    ("/ap/2", "Guest network", 64),
                ],
            );
            std::rc::Rc::make_mut(&mut snapshot.system)
                .network
                .wifi_hardware_enabled = true;
            let mut recorder = NetworkRecorder::new(&mut document);
            project_network(&mut recorder, &snapshot).expect("project preview network");
            project_vpn_rows(&mut recorder, &snapshot.system.network)
                .expect("project preview VPNs");
            let frame = flamewm_ui_x11::test_support::paint_popup_software(
                document,
                (461.0, 470.0),
                [30, 33, 35, 255],
            );
            std::fs::write(path, frame).expect("write network popup frame");
        }
    }

    // CONTRACT-REGRESSION: every text target the network projection writes must be a
    // single-text-node element in the compiled network template.
    // TRIGGER: network.html id/child edits or project_network_full id changes.
    // OBSERVABLE: set_text on each projected id succeeds against the real artifact.
    // MUTATION: drop the text child of #network-connected; the open must be refused.
    #[test]
    fn every_projected_network_id_is_a_text_target() {
        let mut document = network_document();
        let mut ids = vec![
            "network-connected".to_owned(),
            "network-connected-status".to_owned(),
            "wifi-connected-name".to_owned(),
            "network-filter-value".to_owned(),
            "network-action-error".to_owned(),
        ];
        for slot in 1..=8 {
            ids.push(format!("network-slot-{slot}-name"));
            ids.push(format!("network-slot-{slot}-status"));
        }
        for id in &ids {
            document
                .text(id, String::new())
                .unwrap_or_else(|error| panic!("network text target '{id}' refused: {error}"));
        }
    }

    const NETWORK_HTML: &str = include_str!("../../../../ui/shell/network.html");
    const BLUETOOTH_POPUP_HTML: &str = include_str!("../../../../ui/shell/bluetooth-popup.html");
    const BLUETOOTH_POPUP_ARTIFACT: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-bluetooth-popup.rwr"));

    /// Bytes of the element that owns `id`, from its opening tag to the first
    /// `</button>` or `</div>` (enough to assert what the control renders).
    fn element<'a>(html: &'a str, id: &str) -> &'a str {
        let needle = format!("id=\"{id}\"");
        let start = html
            .find(&needle)
            .unwrap_or_else(|| panic!("{id} missing from template"));
        let end = html[start..]
            .find("</button>")
            .or_else(|| html[start..].find("</div>"))
            .map_or(html.len(), |offset| start + offset);
        &html[start..end]
    }

    #[test]
    fn wifi_document_has_one_list_with_forget_on_each_row() {
        assert!(!NETWORK_HTML.contains("network-saved-"));
        assert!(NETWORK_HTML.contains("id=\"network-connected-forget\""));
        for n in 1..=8 {
            assert!(NETWORK_HTML.contains(&format!("id=\"network-slot-{n}-forget\"")));
        }
    }

    // REGRESSION (requirements 2, 3, 5, 6): the controls are icon affordances.
    // No "Wi-Fi", "Airplane", "Scan" or "Filter" label text remains; the airplane
    // indicator precedes the Wi-Fi toggle in the same control row.
    // MUTATION: restoring any removed label, or moving the airplane after the
    // toggle, flips one assertion below.
    #[test]
    fn wifi_controls_are_icon_only_and_airplane_precedes_the_toggle() {
        let wifi = element(NETWORK_HTML, "network-wifi-toggle");
        assert!(wifi.contains("network-wireless.svg"), "{wifi}");
        assert!(
            !wifi.contains(">Wi-Fi<"),
            "Wi-Fi label must be gone: {wifi}"
        );

        let airplane = element(NETWORK_HTML, "network-airplane-toggle");
        assert!(airplane.contains("airplane-mode.svg"), "{airplane}");
        assert!(
            !airplane.contains(">Airplane<"),
            "Airplane label: {airplane}"
        );

        let scan = element(NETWORK_HTML, "network-scan");
        assert!(scan.contains("view-refresh.svg"), "refresh icon: {scan}");
        assert!(!scan.contains(">Scan<"), "Scan label: {scan}");

        assert!(!NETWORK_HTML.contains("network-filter-label"));
        assert!(!NETWORK_HTML.contains(">Filter<"));
        assert!(NETWORK_HTML.contains(">Search</div>"));

        let airplane_at = NETWORK_HTML
            .find("id=\"network-airplane-toggle\"")
            .expect("airplane");
        let wifi_at = NETWORK_HTML
            .find("id=\"network-wifi-toggle\"")
            .expect("wifi");
        assert!(
            airplane_at < wifi_at,
            "airplane indicator must sit left of the toggle"
        );
    }

    // REGRESSION (requirements 7, 8): the Wi-Fi card has no tabs, no shared
    // Bluetooth pane and no tab-dependent power control; the Bluetooth card has
    // no Wi-Fi node. Each popup is its own document.
    #[test]
    fn wifi_and_bluetooth_popups_are_independent_documents() {
        assert!(!NETWORK_HTML.contains("network-tab"));
        assert!(!NETWORK_HTML.contains("network-bluetooth-content"));
        assert!(!NETWORK_HTML.contains("network-bluetooth-power"));
        assert!(
            !NETWORK_HTML.to_ascii_lowercase().contains("bluetooth"),
            "the Wi-Fi document must not carry Bluetooth content"
        );

        assert!(BLUETOOTH_POPUP_HTML.contains("id=\"bluetooth-popup\""));
        assert!(BLUETOOTH_POPUP_HTML.contains("network-bluetooth-power"));
        let lower = BLUETOOTH_POPUP_HTML.to_ascii_lowercase();
        for wifi_only in [
            "network-wifi",
            "network-slot-",
            "network-saved-",
            "network-filter",
            "network-tab",
            "network-wireless",
        ] {
            assert!(
                !lower.contains(wifi_only),
                "Bluetooth document carries Wi-Fi content: {wifi_only}"
            );
        }
    }

    // CONTRACT-REGRESSION: the Bluetooth popup projects only Bluetooth targets and
    // every one resolves in the real compiled Bluetooth artifact.
    #[test]
    fn bluetooth_popup_projects_its_own_targets() {
        let mut document = flamewm_ui_x11::decode_document(BLUETOOTH_POPUP_ARTIFACT)
            .expect("bluetooth popup artifact must decode");
        let bluetooth = flamewm_api::system::BluetoothSnapshot {
            available: true,
            powered: true,
            devices: vec![flamewm_api::system::BluetoothDevice {
                path: "/org/bluez/hci0/dev_AA".to_owned(),
                adapter: "hci0".to_owned(),
                address: "AA:BB:CC:DD:EE:FF".to_owned(),
                name: "Headset".to_owned(),
                icon: "audio-headset".to_owned(),
                paired: true,
                trusted: false,
                connected: true,
            }],
            ..flamewm_api::system::BluetoothSnapshot::default()
        };
        let mut recorder = NetworkRecorder::new(&mut document);
        project_bluetooth_popup(&mut recorder, &bluetooth, BluetoothPage::default(), None, 7)
            .expect("bluetooth popup projects");
        assert_eq!(recorder.texts["network-bluetooth-device-1-name"], "Headset");
        assert!(recorder.visible["network-bluetooth-device-1-connected"]);
        assert!(!recorder.visible["network-bluetooth-row"]);
        assert!(recorder.visible["network-bluetooth-device-1-audio"]);
        assert!(!recorder.visible["network-bluetooth-device-1-generic"]);
        assert_eq!(
            recorder.texts["network-bluetooth-device-1-link"],
            "Disconnect"
        );
        assert_eq!(
            recorder.texts["network-bluetooth-device-1-forget"],
            "Forget"
        );
        assert!(
            recorder
                .texts
                .keys()
                .all(|id| !id.starts_with("network-slot") && !id.starts_with("network-wifi")),
            "Bluetooth card wrote a Wi-Fi target: {:?}",
            recorder.texts.keys().collect::<Vec<_>>()
        );

        // Each BlueZ Icon name shows only its own glyph and no other variant.
        for (icon, variant) in [
            ("phone", "phone"),
            ("input-mouse", "mouse"),
            ("input-gaming", "gamepad"),
            ("input-keyboard", "keyboard"),
            ("audio-headset", "audio"),
        ] {
            let mut document = flamewm_ui_x11::decode_document(BLUETOOTH_POPUP_ARTIFACT)
                .expect("bluetooth popup artifact must decode");
            let mut bluetooth = bluetooth.clone();
            bluetooth.devices[0].icon = icon.to_owned();
            let mut recorder = NetworkRecorder::new(&mut document);
            project_bluetooth_popup(&mut recorder, &bluetooth, BluetoothPage::default(), None, 7)
                .expect("bluetooth popup projects");
            for candidate in [
                "generic", "audio", "keyboard", "computer", "phone", "mouse", "gamepad",
            ] {
                let id = format!("network-bluetooth-device-1-{candidate}");
                assert_eq!(
                    recorder.visible[&id],
                    candidate == variant,
                    "icon {icon:?} must show only the {variant} glyph, not {candidate}"
                );
            }
        }
    }

    #[test]
    fn bluetooth_page_shows_paired_first_and_scrolls_by_whole_rows() {
        let device = |index: usize, paired: bool| flamewm_api::system::BluetoothDevice {
            path: format!("/org/bluez/hci0/dev_{index}"),
            adapter: "hci0".to_owned(),
            address: format!("AA:BB:CC:DD:EE:{index:02X}"),
            name: format!("Device {index}"),
            icon: String::new(),
            paired,
            trusted: false,
            connected: false,
        };
        let bluetooth = flamewm_api::system::BluetoothSnapshot {
            available: true,
            powered: true,
            devices: (0..8).map(|index| device(index, index < 2)).collect(),
            ..flamewm_api::system::BluetoothSnapshot::default()
        };
        let name = |page: BluetoothPage, slot: usize| {
            page.device(&bluetooth, slot)
                .map(|device| device.name.clone())
        };
        let mut page = BluetoothPage::default();
        // Three rows occupy 3 * 48 px plus two 2 px gaps.
        assert!(page.fit(3.0 * 48.0 + 2.0 * 2.0));
        assert_eq!(name(page, 1).as_deref(), Some("Device 0"));
        assert_eq!(name(page, 3).as_deref(), Some("Device 2"));
        assert!(name(page, 4).is_none());
        assert!(page.scroll(&bluetooth, 1.0));
        assert_eq!(name(page, 1).as_deref(), Some("Device 1"));
        assert_eq!(name(page, 3).as_deref(), Some("Device 3"));
        for _ in 0..8 {
            page.scroll(&bluetooth, 1.0);
        }
        assert_eq!(name(page, 3).as_deref(), Some("Device 7"));
        assert!(name(page, 4).is_none());
    }

    #[test]
    fn bluetooth_connected_devices_lead_and_empty_states_are_clear() {
        let device = |name: &str, paired, connected| BluetoothDevice {
            path: format!("/org/bluez/{name}"),
            adapter: "hci0".into(),
            address: name.into(),
            name: name.into(),
            icon: "input-mouse".into(),
            paired,
            trusted: false,
            connected,
        };
        let mut bluetooth = BluetoothSnapshot {
            available: true,
            powered: true,
            devices: vec![
                device("New", false, false),
                device("Paired", true, false),
                device("Connected", true, true),
            ],
            ..BluetoothSnapshot::default()
        };
        let page = BluetoothPage::default();
        assert_eq!(page.device(&bluetooth, 1).unwrap().name, "Connected");
        assert_eq!(page.device(&bluetooth, 2).unwrap().name, "Paired");
        assert_eq!(page.device(&bluetooth, 3).unwrap().name, "New");
        let mut document = flamewm_ui_x11::decode_document(BLUETOOTH_POPUP_ARTIFACT).unwrap();
        let mut recorder = NetworkRecorder::new(&mut document);
        project_bluetooth_popup(&mut recorder, &bluetooth, page, None, 1).unwrap();
        assert!(recorder.visible["network-bluetooth-device-1-connected"]);
        assert!(!recorder.visible["network-bluetooth-device-2-connected"]);
        assert_eq!(recorder.texts["network-bluetooth-device-2-link"], "Connect");
        assert_eq!(recorder.texts["network-bluetooth-device-3-link"], "Pair");
        bluetooth.powered = false;
        project_bluetooth_popup(&mut recorder, &bluetooth, page, None, 2).unwrap();
        assert!(!recorder.visible["network-bluetooth-device-1"]);
        assert_eq!(
            recorder.texts["network-bluetooth-status"],
            "Bluetooth is off"
        );
        bluetooth.powered = true;
        bluetooth.devices.clear();
        bluetooth.discovering = true;
        project_bluetooth_popup(&mut recorder, &bluetooth, page, None, 3).unwrap();
        assert_eq!(
            recorder.texts["network-bluetooth-status"],
            "Searching for devices…"
        );
    }

    // REGRESSION: the list is connected, then known (paired, not connected), then to-pair. Inside
    // each group the order follows the snapshot's device order, so a scan that adds a device or
    // renames one does not move the other rows.
    // MUTATION: sorting by name, or ranking by discovery order, reorders rows and fails here.
    #[test]
    fn bluetooth_list_order_is_connected_known_then_to_pair_and_stable() {
        let device = |address: &str, paired, connected| BluetoothDevice {
            path: format!("/org/bluez/hci0/dev_{}", address.replace(':', "_")),
            adapter: "hci0".into(),
            address: address.into(),
            name: format!("Device {address}"),
            icon: "input-mouse".into(),
            paired,
            trusted: false,
            connected,
        };
        let names = |bluetooth: &BluetoothSnapshot| -> Vec<String> {
            let page = BluetoothPage::default();
            (1..=BLUETOOTH_SLOTS)
                .filter_map(|slot| page.device(bluetooth, slot))
                .map(|device| device.address.clone())
                .collect()
        };
        // The snapshot is in D-Bus path order, which is the address order here: 02 < 05 < 07 < 09.
        let mut bluetooth = BluetoothSnapshot {
            available: true,
            powered: true,
            devices: vec![
                device("AA:00:00:00:00:02", true, true),
                device("AA:00:00:00:00:05", false, true),
                device("AA:00:00:00:00:07", true, false),
                device("AA:00:00:00:00:09", false, false),
            ],
            ..BluetoothSnapshot::default()
        };
        assert_eq!(
            names(&bluetooth),
            vec![
                "AA:00:00:00:00:02", // connected, paired
                "AA:00:00:00:00:05", // connected, not paired: still connected, so it leads
                "AA:00:00:00:00:07", // known: paired, not connected
                "AA:00:00:00:00:09", // to pair
            ]
        );
        // A new discovery and a rename of an existing device leave the existing order intact.
        bluetooth
            .devices
            .push(device("AA:00:00:00:00:04", false, false));
        bluetooth.devices[1].name = "Renamed".into();
        assert_eq!(
            names(&bluetooth),
            vec![
                "AA:00:00:00:00:02",
                "AA:00:00:00:00:05",
                "AA:00:00:00:00:07",
                "AA:00:00:00:00:09",
                "AA:00:00:00:00:04",
            ]
        );
    }

    // Forwards every write to the real decoded template while recording the
    // text and visibility the projection assigned to each id.
    struct NetworkRecorder<'a> {
        document: &'a mut flamewm_ui_x11::UiDocument,
        texts: std::collections::HashMap<String, String>,
        visible: std::collections::HashMap<String, bool>,
        toggles: std::collections::HashMap<String, bool>,
    }

    impl<'a> NetworkRecorder<'a> {
        fn new(document: &'a mut flamewm_ui_x11::UiDocument) -> Self {
            Self {
                document,
                texts: Default::default(),
                visible: Default::default(),
                toggles: Default::default(),
            }
        }
    }

    impl UiDocumentAccess for NetworkRecorder<'_> {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            self.texts.insert(id.to_owned(), text.clone());
            UiDocumentAccess::text(self.document, id, text)
        }
        fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
            self.visible.insert(id.to_owned(), visible);
            UiDocumentAccess::visible(self.document, id, visible)
        }
        fn toggle(&mut self, track_id: &str, knob_id: &str, checked: bool) -> Result<(), String> {
            self.toggles.insert(track_id.to_owned(), checked);
            UiDocumentAccess::toggle(self.document, track_id, knob_id, checked)
        }
        forward!(
            image_rgb8(id: &str, image: RuntimeImage),
            image_rgba8(id: &str, image: RuntimeImage),
            position(id: &str, left: f32, top: f32),
            size(id: &str, width: f32, height: f32),
            background(id: &str, color: UiColor),
            border(id: &str, color: UiColor),
            foreground(id: &str, color: UiColor),
            background_clear(id: &str),
            border_clear(id: &str),
            foreground_clear(id: &str),
            font_size(id: &str, size_px: f32),
            font_weight(id: &str, weight: u16),
            overflow(id: &str, x: flamewm_ui_x11::Overflow, y: flamewm_ui_x11::Overflow),
            layer(id: &str, layer: flamewm_ui_core::style::UiLayer),
            attribute(id: &str, name: &str, value: &str),
        );
    }

    // REGRESSION: with two access points (one connected), the real network
    // template must receive the connected row in #network-connected and the
    // first two Available slots must carry name text and visible=true.
    // OBSERVABLE: slot-1 name is the strongest AP, slot-2 the next; the
    // connected AP appears in the Connected container and the slot list.
    // REGRESSION: active AP path set but absent from scan must keep the
    // connected container visible with the active network label.
    #[test]
    fn absent_connected_access_point_keeps_connected_container_visible() {
        let mut document = network_document();
        let snapshot = network_snapshot(
            "/org/freedesktop/NetworkManager/AccessPoint/9",
            "LinsaFTW",
            vec![(
                "/org/freedesktop/NetworkManager/AccessPoint/2",
                "StubNeighbor",
                42,
            )],
        );
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_ne!(recorder.texts["network-connected"].len(), 0);
        assert_eq!(recorder.texts["network-connected"], "LinsaFTW");
        assert_eq!(recorder.visible.get("network-connected"), Some(&true));
    }

    #[test]
    fn projected_access_points_reach_slot_name_and_visible_flags() {
        let mut document = network_document();
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .wifi_enabled = true;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .networking_enabled = true;
        std::rc::Rc::make_mut(&mut snapshot.system).network.label = "LinsaFTW".to_owned();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .active_access_point_path = "/org/freedesktop/NetworkManager/AccessPoint/1".to_owned();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .access_points = vec![
            flamewm_api::system::NetworkAccessPointSnapshot {
                path: "/org/freedesktop/NetworkManager/AccessPoint/1".to_owned(),
                ssid: "LinsaFTW".to_owned(),
                strength_percent: 80,
                secured: true,
                known: true,
                ..flamewm_api::system::NetworkAccessPointSnapshot::default()
            },
            flamewm_api::system::NetworkAccessPointSnapshot {
                path: "/org/freedesktop/NetworkManager/AccessPoint/2".to_owned(),
                ssid: "StubNeighbor".to_owned(),
                strength_percent: 42,
                secured: false,
                known: false,
                ..flamewm_api::system::NetworkAccessPointSnapshot::default()
            },
        ];
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.texts["network-connected"], "LinsaFTW");
        assert_eq!(recorder.visible.get("network-connected"), Some(&true));
        // The connected AP lives only in the connected container; the Available
        // slots list the remaining APs without repeating it.
        assert_eq!(recorder.texts["network-slot-1-name"], "StubNeighbor");
        assert_eq!(recorder.visible.get("network-slot-1"), Some(&true));
        assert_eq!(recorder.texts["network-slot-1-status"], "42%");
        assert_eq!(recorder.visible.get("network-slot-2"), Some(&false));
        assert_eq!(recorder.texts["network-slot-2-name"], "");
    }

    // REGRESSION: the subtitle is a full sentence per state; the template has no fixed "Connected to"
    // prefix, so a disconnected label can never read "Connected to Not connected".
    // MUTATION: restoring the static prefix or writing the raw label "Not connected" fails below.
    #[test]
    fn connection_subtitle_is_truthful_for_each_state() {
        let mut document = network_document();
        let connected = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &connected).expect("projection must succeed");
        // The dedicated connected row names the network, so the subtitle stays
        // empty here instead of repeating "Connected to …".
        assert_eq!(recorder.texts["wifi-connected-name"], "");

        let mut disconnected =
            network_snapshot("", "Not connected", vec![("/ap/2", "Neighbor", 40)]);
        std::rc::Rc::make_mut(&mut disconnected.system).network.kind =
            flamewm_api::system::NetworkKind::Disconnected;
        project_network(&mut recorder, &disconnected).expect("projection must succeed");
        assert_eq!(recorder.texts["wifi-connected-name"], "Not connected");

        let mut off = network_snapshot("", "", vec![]);
        std::rc::Rc::make_mut(&mut off.system).network.wifi_enabled = false;
        project_network(&mut recorder, &off).expect("projection must succeed");
        assert_eq!(recorder.texts["wifi-connected-name"], "Wi-Fi is off");

        let mut connecting = network_snapshot("", "", vec![]);
        std::rc::Rc::make_mut(&mut connecting.system).network.kind =
            flamewm_api::system::NetworkKind::Connecting;
        project_network(&mut recorder, &connecting).expect("projection must succeed");
        assert_eq!(recorder.texts["wifi-connected-name"], "Connecting");
    }

    // REGRESSION: ">" on an Available row expands that row's details from model fields only.
    // MUTATION: expanding the wrong slot or inventing a value fails the assertions.
    #[test]
    fn expanded_row_status_lists_model_details_for_that_slot() {
        let mut document = network_document();
        let snapshot = network_snapshot(
            "/ap/1",
            "LinsaFTW",
            vec![("/ap/1", "LinsaFTW", 72), ("/ap/2", "StubNeighbor", 42)],
        );
        let mut recorder = NetworkRecorder::new(&mut document);
        let snapshot_ref = &snapshot;
        super::project_network_details(
            &mut recorder,
            snapshot_ref,
            &flamewm_shell_core::status::NetworkQuery::default(),
            0,
            Some("/ap/2"),
        )
        .expect("details projection must succeed");
        assert_eq!(
            recorder.texts["network-slot-1-status"],
            "Signal 42% · secured · not saved · AP 2"
        );
        assert!(!recorder.texts.contains_key("network-slot-2-status"));
    }

    // FAILURE PATH: a details request for an AP that is not on this page changes nothing.
    #[test]
    fn details_for_unknown_path_projects_nothing() {
        let mut document = network_document();
        let snapshot = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/2", "StubNeighbor", 42)]);
        let mut recorder = NetworkRecorder::new(&mut document);
        super::project_network_details(
            &mut recorder,
            &snapshot,
            &flamewm_shell_core::status::NetworkQuery::default(),
            0,
            Some("/ap/404"),
        )
        .expect("details projection must succeed");
        assert_eq!(recorder.texts.len(), 0);
    }

    // FAILURE PATH: a failed popup action is shown as text, and a later success clears it.
    #[test]
    fn action_error_is_projected_then_cleared() {
        let mut document = network_document();
        let mut recorder = NetworkRecorder::new(&mut document);
        super::project_network_status(&mut recorder, Some("Scan failed: NetworkManager busy"))
            .expect("status projection must succeed");
        assert_eq!(
            recorder.texts["network-action-error"],
            "Scan failed: NetworkManager busy"
        );
        super::project_network_status(&mut recorder, None).expect("status projection must succeed");
        assert_eq!(recorder.texts["network-action-error"], "");
    }

    fn network_snapshot(
        active_ap: &str,
        label: &str,
        access_points: Vec<(&str, &str, u8)>,
    ) -> crate::ShellSnapshot {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .wifi_enabled = true;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .networking_enabled = true;
        std::rc::Rc::make_mut(&mut snapshot.system).network.label = label.to_owned();
        std::rc::Rc::make_mut(&mut snapshot.system).network.kind =
            flamewm_api::system::NetworkKind::Wireless;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .strength_percent = 72;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .active_access_point_path = active_ap.to_owned();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .access_points = access_points
            .into_iter()
            .map(
                |(path, ssid, strength)| flamewm_api::system::NetworkAccessPointSnapshot {
                    path: path.to_owned(),
                    ssid: ssid.to_owned(),
                    strength_percent: strength,
                    secured: true,
                    known: false,
                    ..flamewm_api::system::NetworkAccessPointSnapshot::default()
                },
            )
            .collect();
        snapshot
    }

    // REGRESSION: the Connected row carries the status line "Connected · N%" from
    // the model strength only; no traffic rates are fabricated.
    #[test]
    fn connected_row_status_line_uses_model_strength_only() {
        let mut document = network_document();
        let snapshot = network_snapshot(
            "/ap/1",
            "LinsaFTW",
            vec![("/ap/1", "LinsaFTW", 72), ("/ap/2", "StubNeighbor", 42)],
        );
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(
            recorder.texts["network-connected-status"],
            "Connected · 72%"
        );
        assert_eq!(recorder.visible.get("network-connected-row"), Some(&true));
    }

    // REGRESSION: an active AP absent from the scan keeps the Connected row
    // visible, named from the network label, and never duplicated in Available.
    #[test]
    fn absent_connected_ap_keeps_connected_row_and_adds_no_available_duplicate() {
        let mut document = network_document();
        let snapshot = network_snapshot("/ap/9", "LinsaFTW", vec![("/ap/2", "StubNeighbor", 42)]);
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.texts["network-connected"], "LinsaFTW");
        assert_eq!(recorder.visible.get("network-connected-row"), Some(&true));
        assert_eq!(recorder.texts["network-slot-1-name"], "StubNeighbor");
        assert_eq!(recorder.visible.get("network-slot-2"), Some(&false));
    }

    // REGRESSION: duplicate SSIDs are keyed by AP path. The active path (/ap/2)
    // is the connected container only; the same-SSID /ap/1 stays an Available slot.
    #[test]
    fn duplicate_ssids_keep_the_non_active_access_point_in_available_slots() {
        let mut document = network_document();
        let snapshot = network_snapshot(
            "/ap/2",
            "FlameNet",
            vec![("/ap/1", "FlameNet", 80), ("/ap/2", "FlameNet", 50)],
        );
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.texts["network-connected"], "FlameNet");
        assert_eq!(recorder.texts["network-slot-1-name"], "FlameNet");
        assert_eq!(recorder.texts["network-slot-1-status"], "80% · secured");
        assert_eq!(recorder.visible.get("network-slot-2"), Some(&false));
        assert_eq!(recorder.texts["network-slot-2-name"], "");
    }

    // REGRESSION: the search query filters both groups. A non-matching
    // Connected row is hidden and only matching Available rows remain.
    #[test]
    fn search_filters_connected_and_available_groups() {
        let mut document = network_document();
        let snapshot = network_snapshot(
            "/ap/1",
            "LinsaFTW",
            vec![
                ("/ap/1", "LinsaFTW", 72),
                ("/ap/2", "StubNeighbor", 42),
                ("/ap/3", "OtherStub", 30),
            ],
        );
        let query = flamewm_shell_core::status::NetworkQuery {
            filter: "stub".to_owned(),
        };
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network_full(&mut recorder, &snapshot, &query, 0, None)
            .expect("network projection must succeed");
        assert_eq!(recorder.visible.get("network-connected-row"), Some(&false));
        assert_eq!(recorder.texts["network-slot-1-name"], "StubNeighbor");
        assert_eq!(recorder.texts["network-slot-2-name"], "OtherStub");
        assert_eq!(recorder.visible.get("network-slot-3"), Some(&false));
    }

    // REGRESSION: the query is projected into the input box value node, not the
    // static label. The label is never rewritten ("Filter: stub" would shift the
    // input), and the placeholder shows only while the query is empty.
    // MUTATION: a fix that writes "Filter: <query>" into the label, or leaves the
    // placeholder visible for a non-empty query, fails these assertions.
    #[test]
    fn filter_query_is_projected_inside_the_input_box() {
        let mut document = network_document();
        let snapshot = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        let mut recorder = NetworkRecorder::new(&mut document);
        let typed = flamewm_shell_core::status::NetworkQuery {
            filter: "stub".to_owned(),
        };
        project_network_full(&mut recorder, &snapshot, &typed, 0, None)
            .expect("network projection must succeed");
        assert_eq!(recorder.texts["network-filter-value"], "stub");
        assert_eq!(
            recorder.visible.get("network-filter-placeholder"),
            Some(&false)
        );
        assert!(!recorder.texts.contains_key("network-filter-label"));

        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.texts["network-filter-value"], "");
        assert_eq!(
            recorder.visible.get("network-filter-placeholder"),
            Some(&true)
        );
    }

    // REGRESSION: the Wi-Fi control is the canonical switch. Its track reflects
    // the real wifi_enabled state (on), with no optimistic local state.
    // MUTATION: a hard-coded or inverted toggle state fails this assertion.
    #[test]
    fn wifi_toggle_projects_enabled_state_as_on() {
        let mut document = network_document();
        let snapshot = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.visible.get("network-wifi-toggle"), Some(&true));
        assert_eq!(recorder.toggles.get("network-wifi-track"), Some(&true));
    }

    // REGRESSION: wifi_enabled=false projects the switch as OFF, so a wrong fix that
    // always projects ON (or ignores the snapshot) is rejected.
    #[test]
    fn wifi_toggle_projects_disabled_state_as_off() {
        let mut document = network_document();
        let mut snapshot = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .wifi_enabled = false;
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(recorder.visible.get("network-wifi-toggle"), Some(&true));
        assert_eq!(recorder.toggles.get("network-wifi-track"), Some(&false));
    }

    // REGRESSION: the Wi-Fi switch is a data-action button whose track and knob are
    // children. Hit-testing only resolves the button rect, so the track and knob must
    // lie inside the button, and the button must not cover the Connected row.
    // MUTATION: a button without a row layout (children stacked below its box) fails.
    #[test]
    fn wifi_switch_geometry_is_inside_button_and_clear_of_connected_row() {
        const POPUP: (f32, f32) = (461.0, 470.0);
        let mut document = network_document();
        let snapshot = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        {
            let mut recorder = NetworkRecorder::new(&mut document);
            project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        }
        let rect = |id: &str| {
            document
                .layout_box_by_id(id, POPUP)
                .unwrap_or_else(|| panic!("layout box for '{id}' missing"))
        };
        let button = rect("network-wifi-toggle");
        let track = rect("network-wifi-track");
        let knob = rect("network-wifi-knob");
        let connected = rect("network-connected-row");
        let contains = |outer: (f32, f32, f32, f32), inner: (f32, f32, f32, f32)| {
            inner.0 >= outer.0
                && inner.1 >= outer.1
                && inner.0 + inner.2 <= outer.0 + outer.2
                && inner.1 + inner.3 <= outer.1 + outer.3
        };
        let center = |r: (f32, f32, f32, f32)| (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
        let inside = |outer: (f32, f32, f32, f32), point: (f32, f32)| {
            point.0 >= outer.0
                && point.0 < outer.0 + outer.2
                && point.1 >= outer.1
                && point.1 < outer.1 + outer.3
        };
        assert!(
            inside(button, center(track)),
            "track centre {track:?} outside button {button:?}"
        );
        assert!(
            inside(button, center(knob)),
            "knob centre {knob:?} outside button {button:?}"
        );
        assert!(
            contains(button, track),
            "track {track:?} not inside button {button:?}"
        );
        let intersects = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
            a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
        };
        assert!(
            !intersects(button, connected),
            "wifi button {button:?} overlaps connected row {connected:?}"
        );
    }

    // REGRESSION: the page window is the only formatting work. With more access
    // points than slots, exactly the visible window is named and no row past it is
    // ever projected.
    // MUTATION: formatting or cloning every scanned AP (instead of the window)
    // shows Nets beyond the window and fails the last assertion.
    #[test]
    fn only_the_visible_window_reaches_the_slot_rows() {
        let mut document = network_document();
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .wifi_enabled = true;
        std::rc::Rc::make_mut(&mut snapshot.system).network.kind =
            flamewm_api::system::NetworkKind::Wireless;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .access_points = (0..20)
            .map(|index| flamewm_api::system::NetworkAccessPointSnapshot {
                path: format!("/ap/{index}"),
                ssid: format!("Net{index}"),
                strength_percent: 50,
                secured: false,
                known: false,
                ..flamewm_api::system::NetworkAccessPointSnapshot::default()
            })
            .collect();
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        // The window `project_visible_rows` derives from the same row height/viewport.
        let (first, last) = flamewm_shell_core::status::visible_window(
            20,
            NETWORK_ROW_PITCH,
            network_viewport_height(&snapshot.system.network),
            0,
        );
        let shown = last - first;
        assert!(shown < 20, "the fixture must exceed one page");
        assert_eq!(recorder.texts["network-slot-1-name"], "Net0");
        assert_eq!(
            recorder.texts[&format!("network-slot-{shown}-name")],
            format!("Net{}", shown - 1)
        );
        assert_eq!(
            recorder.texts[&format!("network-slot-{shown}-status")],
            "50%"
        );
        assert_eq!(
            recorder.visible.get(&format!("network-slot-{shown}")),
            Some(&true)
        );
        // Everything below the window stays empty and hidden; no off-window AP was formatted.
        assert_eq!(
            recorder.visible.get(&format!("network-slot-{}", shown + 1)),
            Some(&false)
        );
        assert_eq!(
            recorder.texts[&format!("network-slot-{}-name", shown + 1)],
            ""
        );
        assert!(
            !recorder
                .texts
                .values()
                .any(|text| text == &format!("Net{shown}")),
            "an AP outside the visible window was formatted"
        );
    }

    // REGRESSION: the pending-secret AP is the only row flagged "password required",
    // keyed by AP path and read from the model, not from a copied popover view.
    // MUTATION: dropping the flag, or keying it by SSID, fails here.
    #[test]
    fn pending_secret_marks_only_its_access_point_row() {
        let mut document = network_document();
        let mut snapshot = network_snapshot(
            "/ap/1",
            "LinsaFTW",
            vec![("/ap/2", "StubNeighbor", 42), ("/ap/3", "OtherStub", 30)],
        );
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .pending_secret = Some(flamewm_api::system::NetworkSecretRequestSnapshot {
            request_id: 7,
            access_point_path: "/ap/2".to_owned(),
            authentication_retry: false,
        });
        let mut recorder = NetworkRecorder::new(&mut document);
        project_network(&mut recorder, &snapshot).expect("network projection must succeed");
        assert_eq!(
            recorder.texts["network-slot-1-status"],
            "42% · secured · password required"
        );
        assert_eq!(recorder.texts["network-slot-2-status"], "30% · secured");
    }

    // REGRESSION: static connection sentences are borrowed from the binary; only the
    // "Connected to X" phrase is built per projection.
    // MUTATION: returning owned copies for the static states fails the Borrowed checks.
    #[test]
    fn static_connection_states_are_borrowed() {
        let mut off = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut off.system).network.wifi_enabled = false;
        assert!(matches!(
            connection_sentence(&off.system),
            std::borrow::Cow::Borrowed(_)
        ));
        let mut connecting = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut connecting.system)
            .network
            .wifi_enabled = true;
        std::rc::Rc::make_mut(&mut connecting.system).network.kind =
            flamewm_api::system::NetworkKind::Connecting;
        assert!(matches!(
            connection_sentence(&connecting.system),
            std::borrow::Cow::Borrowed(_)
        ));
        let connected = network_snapshot("/ap/1", "LinsaFTW", vec![("/ap/1", "LinsaFTW", 72)]);
        assert!(matches!(
            connection_sentence(&connected.system),
            std::borrow::Cow::Owned(_)
        ));
    }
}
