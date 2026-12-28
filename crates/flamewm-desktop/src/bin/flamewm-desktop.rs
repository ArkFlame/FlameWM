use std::env;
use std::path::PathBuf;

use flamewm_session_core::diagnostics::{
    current_user_fallback_log_path, install_panic_hook, session_log_path,
};

fn main() -> Result<(), String> {
    // Shell priority (KWin-style): the desktop shell's main thread asks RealtimeKit for real-time,
    // then a nice boost, then keeps the default. Denial is logged, never fatal.
    flamewm_api::diag_eprintln!(
        "{}",
        flamewm_integrations_linux::realtime::boost_shell_thread().line()
    );
    let fallback = current_user_fallback_log_path();
    let home = env::var_os("HOME").map(PathBuf::from);
    install_panic_hook(session_log_path(
        env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    ));
    flamewm_desktop::entry::main()
}
