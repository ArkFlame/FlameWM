mod app;
mod event_router;
mod launch_feedback;
mod notification_host;
mod startup;
use flamewm_shell::settings_projection;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_control_dbus::{ControlClient, ControlSignalClient};
use flamewm_control_wire::ControlSignal;
use flamewm_dbus_reactor::{BusKind, BusWatch};
use flamewm_integrations_linux::agent_registration::OnRegisterFailure;
use flamewm_integrations_linux::bluetooth_agent::{BluetoothAgent, BLUETOOTH_AGENT_CAN_ANSWER};
use flamewm_integrations_linux::notifications;
use flamewm_integrations_linux::polkit_agent::{AuthOutcome, PolkitAgent, PolkitEvent};
use flamewm_reactor::Reactor;
use flamewm_shell::async_projection;
use flamewm_shell::bus_offline;
use flamewm_shell::icon_loader::{IconLoader, IconTarget};
use flamewm_shell::notification_center;
use flamewm_shell::projection;
use flamewm_shell::start;
use flamewm_shell::{ShellSnapshot, ShellSurfaces};
use flamewm_ui_x11::{
    decode_document, run_surface_runtime_with_reactor_access, RuntimeImage, SurfaceConfig,
    SurfaceEvent, SurfaceHandle, SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiDocumentAccess,
    UiTemplate,
};

use app::ShellLoop;

pub fn main() {
    flamewm_ui_x11::return_large_frees_to_system();
    // J07 role branching at process entry: `--quick-control-host` runs the
    // helper role (profiler `flamewm-quick-control`, owns
    // audio/network/calendar surfaces); otherwise the normal shell role
    // (profiler `flamewm-shell`, owns panel/start/task menu/media).
    if std::env::args().any(|arg| arg == "--quick-control-host") {
        if let Err(error) = flamewm_shell::quick_controls::run_quick_control_host(
            flamewm_api::paths::workspace_packaged_root(),
        ) {
            flamewm_api::diag_eprintln!("flamewm-quick-control: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = startup::execute() {
        flamewm_api::diag_eprintln!("flamewm-shell: {error}");
        std::process::exit(1);
    }
}
