use flamewm_api::system::{
    NetworkAccessPointSnapshot, NetworkSecurity, NetworkSnapshot, ServiceAvailability,
    SystemAction, SystemSnapshot,
};
use flamewm_control_core::ControlRequest;
use flamewm_shell_core::{NetworkPopoverModel, NetworkView};

use super::super::intent::StatusIntent;
use super::ceil_div;

/// Maximum network rows a popover page can show. The compiled network
/// template exposes eight `network-slot-N` rows; paging selects which AP
/// model rows map into those slots. The model itself is never truncated.
///
/// This is template capacity, not the visible row count: the scrollable
/// `.network-slots` viewport only shows [`NETWORK_VISIBLE_ROWS`] rows at a
/// time. `project_visible_rows` derives its window from the geometry below
/// and caps it at this capacity.
pub const NETWORK_SLOT_COUNT: usize = 8;

/// Slot row box from `ui/shell/network.html`: `.network-row { height:48px }`.
pub const NETWORK_ROW_HEIGHT: u32 = 48;
/// Inter-row gap from `.network-slots { gap: var(--sp-1) }` (`--sp-1: 2px`
/// in `ui/base/tokens.css`).
pub const NETWORK_ROW_GAP: u32 = 2;
/// Effective row pitch. `VirtualListModel::row_height` is a pitch, so the
/// gap is folded in here rather than modeled separately.
pub const NETWORK_ROW_PITCH: u32 = NETWORK_ROW_HEIGHT + NETWORK_ROW_GAP;
/// List height in the Wi-Fi card when a connection is present. Measured with the shell
/// layout engine on the 470px popup (controls, subtitle and connected row shown, no VPN
/// rows or unlisted note): `#network-slots` is 285.7px. 250 leaves a 37px gap under the
/// fifth row; 300 gives six rows but no scroll headroom, so the sixth stays cut off.
pub const NETWORK_VIEWPORT_HEIGHT: u32 = 286;

/// True when a saved profile has no visible Forget row: it is out of range, or its
/// active connection cannot be matched to exactly one profile. The popup states this
/// limitation instead of silently making those profiles impossible to forget.
#[must_use]
pub fn has_unlisted_saved_profiles(network: &NetworkSnapshot) -> bool {
    let active_count = network
        .wifi_profiles
        .iter()
        .filter(|profile| profile.active)
        .count();
    let active_path = network.active_access_point_path.as_str();
    let active_ap_present = network
        .access_points
        .iter()
        .any(|access_point| access_point.path == active_path);
    network.wifi_profiles.iter().any(|profile| {
        let in_scan = network
            .access_points
            .iter()
            .any(|access_point| access_point.profile_path == profile.path);
        let connected_fallback =
            profile.active && active_count == 1 && !active_path.is_empty() && !active_ap_present;
        !in_scan && !connected_fallback
    })
}

/// The connected row occupies one row of the card when present; VPN rows and the
/// out-of-range note consume list space.
#[must_use]
pub fn network_viewport_height(network: &NetworkSnapshot) -> u32 {
    let mut available = NETWORK_VIEWPORT_HEIGHT
        + if network.active_access_point_path.is_empty() {
            NETWORK_ROW_PITCH
        } else {
            0
        };
    // VPN controls precede the Wi-Fi rows in the same list.
    available =
        available.saturating_sub((network.vpn_profiles.len().min(4) as u32) * NETWORK_ROW_PITCH);
    if has_unlisted_saved_profiles(network) {
        available = available.saturating_sub(NETWORK_ROW_PITCH);
    }
    available.max(NETWORK_ROW_PITCH)
}

/// Count the same filtered rows that the viewport projects.
#[must_use]
pub fn filtered_network_count(
    network: &NetworkSnapshot,
    query: &flamewm_shell_core::status::NetworkQuery,
) -> usize {
    available_access_points(network)
        .filter(|ap| query.matches(&row_label(ap)))
        .count()
}

/// Rows the viewport covers: `ceil(viewport / pitch)`. The ceiling is the
/// bounded overscan policy shared with `VirtualListModel` (and the audio
/// popover): the partially visible bottom row is included, then the window is
/// capped at [`NETWORK_SLOT_COUNT`]. With 286 / 50 this is 6.
pub const NETWORK_VISIBLE_ROWS: usize = {
    let rows = NETWORK_VIEWPORT_HEIGHT.div_ceil(NETWORK_ROW_PITCH) as usize;
    if rows < NETWORK_SLOT_COUNT {
        rows
    } else {
        NETWORK_SLOT_COUNT
    }
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRowView {
    pub slot: usize,
    pub path: String,
    /// `NetworkManager` interface owning this AP (`NetworkAccessPointSnapshot::interface`);
    /// empty when unknown. The absent-AP fallback row in `connected_row` has no AP to read,
    /// so it uses `NetworkSnapshot::interface`. Identity only — selection stays keyed by AP
    /// `path`, never by this or the SSID.
    pub interface: String,
    pub label: String,
    pub strength_percent: u8,
    pub secured: bool,
    pub security: NetworkSecurity,
    pub known: bool,
    pub profile_path: String,
    pub connected: bool,
}

/// Short human label for a security identity; `secured` covers peers that predate the enum.
#[must_use]
pub const fn security_label(security: NetworkSecurity, secured: bool) -> &'static str {
    match security {
        NetworkSecurity::Open => "open",
        NetworkSecurity::WpaPsk => "WPA personal",
        NetworkSecurity::Sae => "WPA3 personal",
        NetworkSecurity::WpaEap => "enterprise",
        NetworkSecurity::Owe => "encrypted",
        NetworkSecurity::Enterprise192 => "enterprise 192-bit",
        NetworkSecurity::Unknown if secured => "secured",
        NetworkSecurity::Unknown => "open",
    }
}

/// Paged AP rows with stable AP path identity plus the wifi/scan/disconnect
/// state and masked secret prompt carried by the snapshot.
///
/// Rows come only from `snapshot.access_points` projected through the
/// existing [`NetworkPopoverModel`] ordering. No synthetic rows are
/// fabricated; paging selects a stable window and the full AP list is
/// preserved. Stable IDs are the AP `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPopoverView {
    pub popover: NetworkPopoverModel,
    pub connected_label: String,
    pub wifi_enabled: bool,
    pub can_scan: bool,
    pub can_disconnect: bool,
    pub active_page: usize,
    pub page_count: usize,
    pub visible_rows: Vec<NetworkRowView>,
    pub pending_secret_path: Option<String>,
    pub secret_masked: bool,
}

fn row_label(access_point: &NetworkAccessPointSnapshot) -> String {
    label_or_hidden(&access_point.ssid)
}

/// Display-only SSID label. Control characters and Unicode bidi controls are
/// replaced with U+FFFD so a hostile SSID cannot split or reorder a row. The
/// raw `ssid_bytes` identity used for profile matching is never touched.
fn label_or_hidden(label: &str) -> String {
    if label.is_empty() {
        return "Hidden network".to_owned();
    }
    let mut sanitized = String::with_capacity(label.len());
    for character in label.chars() {
        if character.is_control()
            || matches!(
                character,
                '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        {
            sanitized.push('\u{FFFD}');
        } else {
            sanitized.push(character);
        }
    }
    sanitized
}

fn visible_row(slot: usize, access_point: &NetworkAccessPointSnapshot) -> NetworkRowView {
    NetworkRowView {
        slot,
        path: access_point.path.clone(),
        interface: access_point.interface.clone(),
        label: row_label(access_point),
        strength_percent: access_point.strength_percent.min(100),
        secured: access_point.secured,
        security: access_point.security,
        known: access_point.known,
        profile_path: access_point.profile_path.clone(),
        connected: false,
    }
}

/// Project the filtered Available AP list (connected AP excluded) into the
/// exact row slots shown by the network surface. `slot` is the visible slot (not a provider
/// list index); `path` remains the stable `NetworkManager` object identity.
#[must_use]
pub fn project_visible_rows(
    snapshot: &SystemSnapshot,
    query: &flamewm_shell_core::status::NetworkQuery,
    scroll_offset: u32,
) -> Vec<NetworkRowView> {
    let network = &snapshot.network;
    // Filter by reference and clone only the visible window: the list can hold far more
    // access points than the slots shown.
    let needle = query.needle();
    let range_for = |row_count: usize| {
        flamewm_ui_core::virtual_list::VirtualListModel {
            row_count,
            row_height: NETWORK_ROW_PITCH,
            viewport_height: network_viewport_height(network),
            scroll_offset,
        }
        .visible_rows()
    };
    if needle.is_empty() {
        // `matches_needle` short-circuits an empty needle, so streaming the
        // connected-filtered list twice allocates nothing and needs no Vec.
        let range = range_for(available_access_points(network).count());
        return available_access_points(network)
            .skip(range.start)
            .take(
                range
                    .end
                    .saturating_sub(range.start)
                    .min(NETWORK_SLOT_COUNT),
            )
            .enumerate()
            .map(|(slot, access_point)| visible_row(slot, access_point))
            .collect();
    }
    // A non-empty needle makes `matches_needle` lowercase (allocate) every
    // label it tests, so filter once and slice the window out of the matched
    // references instead of paying that allocation in a second full pass.
    let matched: Vec<&NetworkAccessPointSnapshot> = available_access_points(network)
        .filter(|access_point| {
            flamewm_shell_core::status::NetworkQuery::matches_needle(
                &needle,
                &row_label(access_point),
            )
        })
        .collect();
    let range = range_for(matched.len());
    matched
        .iter()
        .skip(range.start)
        .take(
            range
                .end
                .saturating_sub(range.start)
                .min(NETWORK_SLOT_COUNT),
        )
        .enumerate()
        .map(|(slot, access_point)| visible_row(slot, access_point))
        .collect()
}

/// Deprecated duplicate of the core gated network view: no production
/// callers (grep: no `network::project(` outside this file; the in-file
/// availability-matrix test is the only remaining caller).
///
/// Parity verified field-by-field against
/// `StatusViews::from_snapshot_gated` in `flamewm-shell-core/src/status.rs`:
/// `visible` (`availability != Unavailable`), `enabled` (`== Available`),
/// the kind/wifi-strength icon, the visibility-gated `label`,
/// `strength_percent.min(100)`, and `wifi_enabled`/`networking_enabled`
/// all match exactly. `StatusViews::from_snapshot` delegates to the gated
/// constructor, so `apply` re-setting `visible`/`enabled` is idempotent,
/// with no intentional divergence. Unlike `project_visible_rows`,
/// `popover_view`, and `connected_row`, this carries no shell-only fields
/// (paged rows, per-AP `interface`, pending-secret state).
/// Use `StatusViews::from_snapshot_gated(snapshot).network` instead.
#[must_use]
#[deprecated(
    since = "0.2.48",
    note = "use StatusViews::from_snapshot_gated(snapshot).network"
)]
pub fn project(snapshot: &SystemSnapshot) -> NetworkView {
    apply(
        flamewm_shell_core::StatusViews::from_snapshot(snapshot).network,
        snapshot,
    )
}

/// Applies the network availability matrix to a base view already derived from
/// the same snapshot. Availability matrix: Unknown visible but disabled,
/// Available visible and enabled, Unavailable hidden. Intent/popover stay
/// Available-only.
#[must_use]
pub fn apply(mut view: NetworkView, snapshot: &SystemSnapshot) -> NetworkView {
    view.visible = snapshot.network.availability != ServiceAvailability::Unavailable;
    view.enabled = snapshot.network.availability == ServiceAvailability::Available;
    view
}

#[must_use]
pub fn page_count(snapshot: &NetworkSnapshot) -> usize {
    ceil_div(
        available_access_points(snapshot).count(),
        NETWORK_SLOT_COUNT,
    )
}

/// Access points shown in the Available slots: every scanned AP except the
/// connected network. The connected AP has its own `#network-connected` container,
/// and every other AP that shares its SSID (other BSSIDs of the same network) is
/// the same network, so it is hidden too. This is the single filter behind the
/// slots, paging and popover rows; the full AP list stays in the snapshot.
pub fn available_access_points(
    snapshot: &NetworkSnapshot,
) -> impl Iterator<Item = &flamewm_api::system::NetworkAccessPointSnapshot> {
    let active_ssid = active_ssid(snapshot);
    snapshot.access_points.iter().filter(move |access_point| {
        !is_connected_path(snapshot, &access_point.path)
            && (active_ssid.is_empty() || access_point.ssid_bytes != active_ssid)
    })
}

/// Raw SSID bytes of the connected network, or empty when nothing is connected
/// or the SSID is unknown. Read from the active AP, or from the network label
/// when the active AP is missing from the scan (the connected-row fallback).
/// Empty never matches, so hidden (zero-length SSID) APs are not collapsed.
fn active_ssid(snapshot: &NetworkSnapshot) -> &[u8] {
    if snapshot.active_access_point_path.is_empty() {
        return &[];
    }
    snapshot
        .access_points
        .iter()
        .find(|access_point| access_point.path == snapshot.active_access_point_path)
        .map_or(snapshot.label.as_bytes(), |access_point| {
            access_point.ssid_bytes.as_slice()
        })
}

/// True when `path` is the connected access-point object path. Keyed by AP
/// path (never SSID), so duplicate SSIDs yield exactly one connected row.
#[must_use]
pub fn is_connected_path(snapshot: &NetworkSnapshot, path: &str) -> bool {
    !snapshot.active_access_point_path.is_empty() && path == snapshot.active_access_point_path
}

/// The single connected row, for the dedicated `#network-connected` container.
/// It is independent of paging, so it stays visible on every page. When the
/// active AP path is set but absent from the scan, the row is built from the
/// active path and the network label so the connection is never hidden.
#[must_use]
pub fn connected_row(snapshot: &SystemSnapshot) -> Option<NetworkRowView> {
    let network = &snapshot.network;
    if network.active_access_point_path.is_empty() {
        return None;
    }
    let row = match network
        .access_points
        .iter()
        .find(|access_point| access_point.path == network.active_access_point_path)
    {
        Some(access_point) => {
            let mut row = visible_row(0, access_point);
            row.connected = true;
            row
        }
        None => NetworkRowView {
            slot: 0,
            path: network.active_access_point_path.clone(),
            interface: network.interface.clone(),
            label: label_or_hidden(&network.label),
            strength_percent: network.strength_percent.min(100),
            secured: false,
            security: NetworkSecurity::Unknown,
            known: network
                .wifi_profiles
                .iter()
                .filter(|profile| profile.active)
                .count()
                == 1,
            profile_path: network
                .wifi_profiles
                .iter()
                .find(|profile| profile.active)
                .filter(|_| {
                    network
                        .wifi_profiles
                        .iter()
                        .filter(|profile| profile.active)
                        .count()
                        == 1
                })
                .map_or_else(String::new, |profile| profile.path.clone()),
            connected: true,
        },
    };
    Some(row)
}

/// Available slots always start on the first page; the connected AP is
/// never paged into the slot list.
#[must_use]
pub fn active_page(_snapshot: &NetworkSnapshot) -> usize {
    0
}

#[must_use]
pub fn popover(snapshot: &SystemSnapshot) -> Option<NetworkPopoverModel> {
    if snapshot.network.availability != ServiceAvailability::Available {
        return None;
    }
    // Only the network model: the shared popover projection would also build the
    // audio and media models.
    NetworkPopoverModel::from_snapshot(snapshot)
}

/// Intentional shell-only projection, not a core duplicate: the gated core
/// network view and `NetworkPopoverModel` carry no paged AP rows, per-AP
/// `interface`, or pending-secret state. Rows are the first page of
/// `available_access_points` (connected AP excluded, keyed by AP `path`),
/// matching `project_visible_rows`/`visible_row`; the connected AP is
/// rendered separately by `connected_row`.
#[must_use]
pub fn popover_view(snapshot: &SystemSnapshot) -> Option<NetworkPopoverView> {
    let popover = popover(snapshot)?;
    let network = &snapshot.network;
    let count = page_count(network);
    let page = active_page(network).min(count.saturating_sub(1));
    let visible_rows = available_access_points(network)
        .skip(page * NETWORK_SLOT_COUNT)
        .take(NETWORK_SLOT_COUNT)
        .enumerate()
        .map(|(slot, access_point)| visible_row(slot, access_point))
        .collect();
    Some(NetworkPopoverView {
        connected_label: popover.details.clone(),
        wifi_enabled: popover.wifi_enabled,
        can_scan: popover.can_scan,
        can_disconnect: popover.can_disconnect,
        active_page: page,
        page_count: count,
        visible_rows,
        pending_secret_path: network
            .pending_secret
            .as_ref()
            .map(|request| request.access_point_path.clone()),
        secret_masked: network.pending_secret.is_some(),
        popover,
    })
}

/// Resolve a real AP path (or a scan/disconnect command) from this snapshot.
#[must_use]
pub fn system_action_for_path(
    snapshot: &SystemSnapshot,
    path: &str,
    scan: bool,
    disconnect: bool,
) -> Option<ControlRequest> {
    if snapshot.network.availability != ServiceAvailability::Available {
        return None;
    }
    if scan && disconnect {
        return None;
    }
    if scan && (!snapshot.network.wifi_enabled || !snapshot.network.wifi_hardware_enabled) {
        return None;
    }
    let action = if scan {
        SystemAction::Scan
    } else if disconnect {
        // The popup disconnect action targets NetworkManager's active connection, not a
        // particular Wi-Fi AP. Never let this Wi-Fi surface deactivate a wired connection.
        if snapshot.network.kind != flamewm_api::system::NetworkKind::Wireless
            || snapshot.network.active_path.is_empty()
        {
            return None;
        }
        SystemAction::Disconnect
    } else {
        if !snapshot.network.wifi_enabled || !snapshot.network.wifi_hardware_enabled {
            return None;
        }
        let access_point = snapshot
            .network
            .access_points
            .iter()
            .find(|point| point.path == path)?;
        // A stale row activation can arrive after this AP became the active one.
        // Connecting it again is redundant and may restart an otherwise healthy link.
        if is_connected_path(&snapshot.network, &access_point.path) {
            return None;
        }
        // NetworkManager rejects an empty `802-11-wireless.ssid`, so activating a
        // zero-length-SSID (hidden) AP could only fail silently forever. Mirror
        // the other disabled rows: no action.
        if access_point.ssid_bytes.is_empty() {
            return None;
        }
        if access_point.known {
            SystemAction::ConnectKnown {
                access_point_path: access_point.path.clone(),
            }
        } else if access_point.secured {
            SystemAction::ConnectWifi {
                access_point_path: access_point.path.clone(),
                generation: snapshot.network.generation,
            }
        } else {
            // Unknown open AP: no `SystemAction::ConnectOpen` exists in the
            // shell-facing contract. Route through `ConnectKnown`; the
            // NetworkManager adapter detects the open+unknown AP and maps it
            // to `NetworkIntent::ConnectOpen`. `ConnectWifi` would be rejected
            // here (secure-new-network intent requires unknown secured AP).
            SystemAction::ConnectKnown {
                access_point_path: access_point.path.clone(),
            }
        }
    };
    Some(ControlRequest::SystemAction {
        action,
        expected_revision: snapshot.revision,
    })
}

#[must_use]
pub fn intent(snapshot: &SystemSnapshot) -> Option<StatusIntent> {
    (snapshot.network.availability == ServiceAvailability::Available)
        .then_some(StatusIntent::Network)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::system::NetworkAccessPointSnapshot;

    #[test]
    fn availability_matrix_unknown_visible_disabled_available_enabled_unavailable_hidden() {
        let mut snapshot = SystemSnapshot::default();
        snapshot.network.availability = ServiceAvailability::Unknown;
        let view = flamewm_shell_core::StatusViews::from_snapshot_gated(&snapshot).network;
        assert!(view.visible, "Unknown stays visible");
        assert!(!view.enabled, "Unknown stays disabled");
        assert!(intent(&snapshot).is_none(), "intent stays Available-only");
        assert!(popover(&snapshot).is_none(), "popover stays Available-only");
        snapshot.network.availability = ServiceAvailability::Available;
        let view = flamewm_shell_core::StatusViews::from_snapshot_gated(&snapshot).network;
        assert!(view.visible && view.enabled);
        snapshot.network.availability = ServiceAvailability::Unavailable;
        let view = flamewm_shell_core::StatusViews::from_snapshot_gated(&snapshot).network;
        assert!(!view.visible, "Unavailable hidden");
        assert!(!view.enabled);
    }

    #[test]
    fn known_path_maps_to_revision_fenced_connect() {
        let mut snapshot = SystemSnapshot {
            revision: 5,
            ..SystemSnapshot::default()
        };
        snapshot.network.availability = ServiceAvailability::Available;
        snapshot.network.wifi_enabled = true;
        snapshot
            .network
            .access_points
            .push(NetworkAccessPointSnapshot {
                path: "/ap/1".to_owned(),
                ssid: "known".to_owned(),
                strength_percent: 80,
                secured: true,
                known: true,
                ssid_bytes: b"known".to_vec(),
                ..NetworkAccessPointSnapshot::default()
            });
        assert_eq!(
            system_action_for_path(&snapshot, "/ap/1", false, false),
            Some(ControlRequest::SystemAction {
                action: SystemAction::ConnectKnown {
                    access_point_path: "/ap/1".to_owned()
                },
                expected_revision: 5
            })
        );
    }

    fn duplicate_ssid_snapshot(active_ap: &str) -> SystemSnapshot {
        let mut snapshot = SystemSnapshot::default();
        snapshot.network.availability = ServiceAvailability::Available;
        snapshot.network.active_path = "/nm/ac/1".to_owned();
        snapshot.network.active_access_point_path = active_ap.to_owned();
        snapshot.network.access_points = ["/nm/ap/1", "/nm/ap/2"]
            .iter()
            .map(|path| NetworkAccessPointSnapshot {
                path: (*path).to_owned(),
                ssid: "FlameNet".to_owned(),
                ssid_bytes: b"FlameNet".to_vec(),
                strength_percent: 60,
                secured: true,
                known: true,
                ..NetworkAccessPointSnapshot::default()
            })
            .collect();
        snapshot
    }

    #[test]
    fn duplicate_ssids_yield_one_connected_row_and_hide_the_same_network() {
        let snapshot = duplicate_ssid_snapshot("/nm/ap/2");
        let query = flamewm_shell_core::status::NetworkQuery::default();
        // /nm/ap/1 is another BSSID of the connected FlameNet: same network, not listed.
        assert_eq!(project_visible_rows(&snapshot, &query, 0).len(), 0);
        let header = connected_row(&snapshot).expect("connected row");
        assert_eq!(header.path, "/nm/ap/2");
        assert!(header.connected);
    }

    fn ap(path: &str, ssid: &str) -> NetworkAccessPointSnapshot {
        NetworkAccessPointSnapshot {
            path: path.to_owned(),
            ssid: ssid.to_owned(),
            ssid_bytes: ssid.as_bytes().to_vec(),
            strength_percent: 50,
            ..NetworkAccessPointSnapshot::default()
        }
    }

    #[test]
    fn connected_network_filter_excludes_connected_and_same_ssid_only() {
        let mut network = NetworkSnapshot {
            active_access_point_path: "/nm/ap/1".to_owned(),
            access_points: vec![
                ap("/nm/ap/1", "Home"),
                ap("/nm/ap/2", "Home"),
                ap("/nm/ap/3", "Cafe"),
                ap("/nm/ap/4", "Office"),
            ],
            ..NetworkSnapshot::default()
        };
        let paths: Vec<&str> = available_access_points(&network)
            .map(|access_point| access_point.path.as_str())
            .collect();
        assert_eq!(paths, ["/nm/ap/3", "/nm/ap/4"]);
        assert_eq!(page_count(&network), 1);

        // Nothing connected: nothing excluded, even with duplicate SSIDs.
        network.active_access_point_path.clear();
        assert_eq!(available_access_points(&network).count(), 4);

        // Hidden (zero-length SSID) connected AP must not collapse other hidden APs.
        network.active_access_point_path = "/nm/ap/1".to_owned();
        network.access_points = vec![
            ap("/nm/ap/1", ""),
            ap("/nm/ap/2", ""),
            ap("/nm/ap/3", "Cafe"),
        ];
        let paths: Vec<&str> = available_access_points(&network)
            .map(|access_point| access_point.path.as_str())
            .collect();
        assert_eq!(paths, ["/nm/ap/2", "/nm/ap/3"]);

        // Wired or unknown connection (no active AP path): no SSID-based exclusion.
        network.active_access_point_path.clear();
        network.label = "Home".to_owned();
        assert_eq!(available_access_points(&network).count(), 3);
    }

    #[test]
    fn absent_connected_ap_hides_same_ssid_rows_by_label() {
        let mut network = NetworkSnapshot {
            active_access_point_path: "/nm/ap/9".to_owned(),
            label: "Home".to_owned(),
            access_points: vec![ap("/nm/ap/1", "Home"), ap("/nm/ap/2", "Cafe")],
            ..NetworkSnapshot::default()
        };
        let paths: Vec<&str> = available_access_points(&network)
            .map(|access_point| access_point.path.as_str())
            .collect();
        assert_eq!(paths, ["/nm/ap/2"]);
        network.label.clear();
        assert_eq!(available_access_points(&network).count(), 2);
    }

    #[test]
    fn connection_path_alone_never_marks_an_access_point_connected() {
        // ActiveConnection ("/nm/ac/1") is not an AP path and must not match any row.
        let snapshot = duplicate_ssid_snapshot("");
        let query = flamewm_shell_core::status::NetworkQuery::default();
        assert!(project_visible_rows(&snapshot, &query, 0)
            .iter()
            .all(|row| !row.connected));
        assert!(connected_row(&snapshot).is_none());
        assert!(!is_connected_path(&snapshot.network, "/nm/ac/1"));
    }

    #[test]
    fn absent_connected_ap_still_yields_connected_row_from_active_path() {
        // Active AP path is set but the AP is missing from the scan: the connected
        // row must stay visible, built from the active path and the network label.
        let mut snapshot = duplicate_ssid_snapshot("/nm/ap/9");
        snapshot.network.label = "LinsaFTW".to_owned();
        snapshot.network.strength_percent = 70;
        let row = connected_row(&snapshot).expect("absent AP keeps connected row");
        assert_eq!(row.path, "/nm/ap/9");
        assert_eq!(row.label, "LinsaFTW");
        assert_eq!(row.strength_percent, 70);
        assert!(row.connected);
        let query = flamewm_shell_core::status::NetworkQuery::default();
        let rows = project_visible_rows(&snapshot, &query, 0);
        assert!(rows.iter().all(|row| row.path != "/nm/ap/9"));
    }

    #[test]
    fn absent_connected_ap_without_name_is_hidden_network() {
        let mut snapshot = duplicate_ssid_snapshot("/nm/ap/9");
        snapshot.network.label = String::new();
        let row = connected_row(&snapshot).expect("absent AP keeps connected row");
        assert_eq!(row.label, "Hidden network");
    }

    #[test]
    fn present_connected_ap_is_not_duplicated_by_fallback() {
        let snapshot = duplicate_ssid_snapshot("/nm/ap/2");
        let row = connected_row(&snapshot).expect("connected row");
        assert_eq!(row.path, "/nm/ap/2");
        assert_eq!(row.label, "FlameNet");
    }

    #[test]
    fn connected_row_is_available_on_every_page() {
        let mut snapshot = duplicate_ssid_snapshot("/nm/ap/10");
        snapshot.network.access_points = (1..=10)
            .map(|index| NetworkAccessPointSnapshot {
                path: format!("/nm/ap/{index}"),
                ssid: format!("Net{index}"),
                strength_percent: 50,
                secured: false,
                known: false,
                ..NetworkAccessPointSnapshot::default()
            })
            .collect();
        // Connected AP is on page 2 (index 9) of the model, but it is excluded
        // from the Available slots: 9 remaining rows still fill 2 pages from page 0.
        assert_eq!(active_page(&snapshot.network), 0);
        assert_eq!(
            connected_row(&snapshot).expect("connected").path,
            "/nm/ap/10"
        );
        assert_eq!(page_count(&snapshot.network), 2);
        let query = flamewm_shell_core::status::NetworkQuery::default();
        assert!(project_visible_rows(&snapshot, &query, 0)
            .iter()
            .all(|row| row.path != "/nm/ap/10"));
    }

    #[test]
    fn connected_ap_and_same_ssid_are_absent_from_available_slots() {
        let mut snapshot = duplicate_ssid_snapshot("/nm/ap/2");
        snapshot.network.access_points.push(ap("/nm/ap/3", "Other"));
        let query = flamewm_shell_core::status::NetworkQuery::default();
        let rows = project_visible_rows(&snapshot, &query, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, "/nm/ap/3");
        assert_eq!(rows[0].slot, 0);
        assert_eq!(rows[0].label, "Other");
        assert!(!rows[0].connected);
        assert_eq!(
            connected_row(&snapshot).expect("connected").path,
            "/nm/ap/2"
        );
    }
}
