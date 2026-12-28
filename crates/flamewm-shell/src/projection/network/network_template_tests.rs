use super::*;
use crate::taskbar::status::network::{network_viewport_height, NETWORK_ROW_PITCH};
use flamewm_api::system::ServiceAvailability;

const NETWORK_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-network.rwr"));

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
        project_vpn_rows(&mut recorder, &snapshot.system.network).expect("project preview VPNs");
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

const NETWORK_HTML: &str = include_str!("../../../../../ui/shell/network.html");
const BLUETOOTH_POPUP_HTML: &str = include_str!("../../../../../ui/shell/bluetooth-popup.html");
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

    let mut disconnected = network_snapshot("", "Not connected", vec![("/ap/2", "Neighbor", 40)]);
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

#[test]
fn captive_portal_url_opens_only_a_plain_web_address() {
    let with = |url: &str| flamewm_api::system::NetworkSnapshot {
        captive_portal: Some(url.to_owned()),
        ..Default::default()
    };
    assert_eq!(
        captive_portal_url(&with("https://login.example/portal")),
        Some("https://login.example/portal")
    );
    assert_eq!(
        captive_portal_url(&with("http://192.0.2.1/?next=wifi")),
        Some("http://192.0.2.1/?next=wifi")
    );
    // A marker without a usable URL shows the row's marker but offers nothing to open.
    assert_eq!(captive_portal_url(&with("")), None);
    assert_eq!(captive_portal_url(&with("https://")), None);
    assert_eq!(captive_portal_url(&with("file:///etc/passwd")), None);
    assert_eq!(captive_portal_url(&with("https://a b.example/")), None);
    assert_eq!(captive_portal_url(&with("https://a\nb.example/")), None);
    let long = format!("https://a.example/{}", "p".repeat(2048));
    assert_eq!(captive_portal_url(&with(&long)), None);
    assert_eq!(
        captive_portal_url(&flamewm_api::system::NetworkSnapshot::default()),
        None
    );
}
