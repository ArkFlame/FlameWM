//! FlameWM Keyboard: an on-screen keyboard for the FlameWM Wayland session.
//!
//! `flamewm-osk` with no argument (or `toggle`) shows the keyboard, or hides it if it is already
//! running. `show`, `hide` and `quit` do the same by name, so a script or a taskbar item can use them.

mod app;
mod control;
mod inject;
mod stroke;

use std::process::ExitCode;

use control::{Claim, Command, claim, runtime_dir};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("flamewm-osk: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let command = match std::env::args().nth(1) {
        None => Command::Toggle,
        Some(word) => Command::parse(&word)
            .ok_or_else(|| format!("unknown command `{word}`; use toggle, show, hide or quit"))?,
    };
    let dir = runtime_dir().ok_or("XDG_RUNTIME_DIR is not set")?;
    match claim(&dir, command).map_err(|error| format!("{}: {error}", dir.display()))? {
        // A running keyboard received the command.
        Claim::Forwarded => Ok(()),
        Claim::Owner { lock, listener } => match command {
            // Nothing is running, so there is nothing to hide or quit.
            Command::Hide | Command::Quit => Ok(()),
            Command::Toggle | Command::Show => app::run(lock, listener),
        },
    }
}
