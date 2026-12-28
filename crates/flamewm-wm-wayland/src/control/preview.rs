//! Settings previews of the lock screen and the screensaver on the Wayland session.
//!
//! The lock preview is the locker's X11 `--preview`, drawn through `XWayland`; the screensaver preview
//! is its native `--preview-screensaver-wayland`. Neither takes a grab, PAM or DPMS, and both exit on
//! input, so a preview never locks the session.

use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;

use super::*;

/// Which preview to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Lock,
    Screensaver,
}

impl Kind {
    /// The locker flag that starts this preview.
    fn flag(self) -> &'static str {
        match self {
            Self::Lock => "--preview",
            Self::Screensaver => "--preview-screensaver-wayland",
        }
    }

    /// Set while the single live preview of this kind runs. Its waiter thread clears it when the
    /// preview exits, so no exited child is kept around.
    fn running(self) -> &'static AtomicBool {
        static LOCK: AtomicBool = AtomicBool::new(false);
        static SCREENSAVER: AtomicBool = AtomicBool::new(false);
        match self {
            Self::Lock => &LOCK,
            Self::Screensaver => &SCREENSAVER,
        }
    }
}

/// Starts one preview of `kind`. A request while the previous one is still on screen
/// does nothing, so repeated requests never stack processes.
pub(super) fn start(state: &State, kind: Kind) {
    let Some(program) = crate::session_lock::default_lock_client() else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: flamewm-lock not found beside the compositor; {} preview not started",
            kind.flag()
        );
        return;
    };
    let mut command = Command::new(&program);
    command.arg(kind.flag());
    match (kind, state.display_number) {
        (Kind::Screensaver, _) => {
            let socket = std::env::var("FLAMEWM_WAYLAND_SOCKET")
                .unwrap_or_else(|_| "wayland-flame".to_owned());
            command.env("WAYLAND_DISPLAY", socket).env_remove("DISPLAY");
        }
        (Kind::Lock, Some(display)) => {
            command
                .env("DISPLAY", format!(":{display}"))
                .env_remove("WAYLAND_DISPLAY");
        }
        (Kind::Lock, None) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: lock preview needs XWayland; not started"
            );
            return;
        }
    }
    let running = kind.running();
    // A request while the previous preview is still on screen does nothing: requests never stack.
    if running.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = spawn_preview(command, running) {
        running.store(false, Ordering::Release);
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: {} preview launch failed: {error}",
            kind.flag()
        );
    }
}

/// Spawns `command` and a thread that waits for the child and then clears `running`. The thread
/// starts before the child and receives it over a channel, so a thread that cannot start leaves no
/// unreaped child behind. The handle is only for tests: dropping it detaches the waiter.
fn spawn_preview(
    mut command: Command,
    running: &'static AtomicBool,
) -> std::io::Result<thread::JoinHandle<()>> {
    let (sender, receiver) = mpsc::channel::<Child>();
    let waiter = thread::Builder::new()
        .name("flamewm-preview-wait".into())
        .spawn(move || {
            // Without a child (the spawn below failed) the sender is dropped and the caller clears
            // `running` itself; clearing it here could free a slot a newer request has since claimed.
            if let Ok(mut child) = receiver.recv() {
                let _ = child.wait();
                running.store(false, Ordering::Release);
            }
        })?;
    let child = command.spawn()?;
    if let Err(mpsc::SendError(mut child)) = sender.send(child) {
        // The waiter ended before it received the child: stop the child, do not leave it unreaped.
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("preview waiter stopped"));
    }
    Ok(waiter)
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{Kind, spawn_preview};

    #[test]
    fn the_flags_are_the_locker_preview_flags() {
        assert_eq!(Kind::Lock.flag(), "--preview");
        assert_eq!(Kind::Screensaver.flag(), "--preview-screensaver-wayland");
    }

    #[test]
    fn an_exited_preview_clears_its_running_flag() {
        static RUNNING: AtomicBool = AtomicBool::new(true);
        let waiter = spawn_preview(Command::new("true"), &RUNNING).expect("spawn true");
        waiter.join().expect("waiter");
        assert!(
            !RUNNING.load(Ordering::Acquire),
            "an exited preview frees its kind"
        );
    }

    #[test]
    fn a_running_preview_keeps_its_flag_until_it_exits() {
        static RUNNING: AtomicBool = AtomicBool::new(true);
        let mut sleep = Command::new("sleep");
        sleep.arg("0.2");
        let waiter = spawn_preview(sleep, &RUNNING).expect("spawn sleep");
        assert!(
            RUNNING.load(Ordering::Acquire),
            "a live preview must not be doubled"
        );
        waiter.join().expect("waiter");
        assert!(!RUNNING.load(Ordering::Acquire));
    }

    #[test]
    fn a_preview_that_cannot_start_is_an_error() {
        static RUNNING: AtomicBool = AtomicBool::new(true);
        let missing = Command::new("/nonexistent/flamewm-no-such-preview");
        assert!(spawn_preview(missing, &RUNNING).is_err());
    }
}
