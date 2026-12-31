//! `flamewm-xembed-tray`: owns the `XEmbed` system tray selection and exports each docked icon as a
//! `StatusNotifierItem`, so the WM's tray host lists it and forwards its clicks back as X events.

use std::process::ExitCode;

fn main() -> ExitCode {
    match flamewm_xembed_tray::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("flamewm-xembed-tray: {error}");
            ExitCode::FAILURE
        }
    }
}
