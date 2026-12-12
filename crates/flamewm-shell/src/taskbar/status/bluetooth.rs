use flamewm_api::system::{BluetoothSnapshot, SystemSnapshot};

use super::super::intent::StatusIntent;

/// Bluetooth tray visibility and label use only authoritative BlueZ state.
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

#[must_use]
pub fn project_state(bluetooth: &BluetoothSnapshot) -> BluetoothView {
    BluetoothView {
        visible: bluetooth.available,
        enabled: bluetooth.available,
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
    snapshot
        .bluetooth
        .available
        .then_some(StatusIntent::Bluetooth)
}
