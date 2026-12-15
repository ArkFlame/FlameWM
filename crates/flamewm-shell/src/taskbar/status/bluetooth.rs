use flamewm_api::system::{BluetoothSnapshot, SystemSnapshot};

use super::super::intent::StatusIntent;

/// Bluetooth tray visibility and label use only authoritative `BlueZ` state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothView {
    pub visible: bool,
    pub enabled: bool,
    pub powered: bool,
    pub label: String,
}

#[must_use]
pub fn project(snapshot: &SystemSnapshot) -> BluetoothView {
    project_state(&snapshot.bluetooth)
}

/// Tray entry visibility: only an authoritative adapter makes the entry real.
/// Unknown or unavailable Bluetooth stays hidden instead of showing a dead control.
#[must_use]
pub fn tray_visible(bluetooth: &BluetoothSnapshot) -> bool {
    bluetooth.available
}

#[must_use]
pub fn project_state(bluetooth: &BluetoothSnapshot) -> BluetoothView {
    BluetoothView {
        visible: tray_visible(bluetooth),
        enabled: tray_visible(bluetooth),
        powered: bluetooth.powered,
        label: if bluetooth.powered {
            "Bluetooth on"
        } else {
            "Bluetooth off"
        }
        .to_owned(),
    }
}

#[must_use]
pub fn intent(snapshot: &SystemSnapshot) -> Option<StatusIntent> {
    tray_visible(&snapshot.bluetooth).then_some(StatusIntent::Bluetooth)
}
