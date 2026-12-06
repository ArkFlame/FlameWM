use std::env;
use std::path::PathBuf;

use flamewm_session_core::diagnostics::{fallback_log_path, install_panic_hook, session_log_path};
use rustix::process::getuid;

fn main() {
    let fallback = fallback_log_path(getuid().as_raw());
    let home = env::var_os("HOME").map(PathBuf::from);
    let primary_log = session_log_path(
        env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
    install_panic_hook(primary_log.clone());
    flamewm_wm_x11::startup_safety::install_last_gasp_hook(
        "flamewm",
        vec![primary_log, fallback.clone()],
    );
    flamewm_wm::entry::main();
}
