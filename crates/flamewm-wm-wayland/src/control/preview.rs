//! Settings previews of the lock screen and the screensaver on the Wayland session.
//!
//! The lock preview is the locker's X11 `--preview`, drawn through `XWayland`; the screensaver preview
//! is its native `--preview-screensaver-wayland`. Neither takes a grab, PAM or DPMS, and both exit on
//! input, so a preview never locks the session.

use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard, PoisonError};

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

    /// The single live child of this kind. A preview of each kind runs at most once.
    fn slot(self) -> &'static Mutex<Option<Child>> {
        static LOCK: Mutex<Option<Child>> = Mutex::new(None);
        static SCREENSAVER: Mutex<Option<Child>> = Mutex::new(None);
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
    let mut slot: MutexGuard<'static, Option<Child>> =
        kind.slot().lock().unwrap_or_else(PoisonError::into_inner);
    if !reap_or_keep(&mut slot) {
        return;
    }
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
    match command.spawn() {
        Ok(child) => *slot = Some(child),
        Err(error) => flamewm_api::diag_eprintln!(
            "flamewm-wayland: {} preview launch failed: {error}",
            kind.flag()
        ),
    }
}

/// Reaps a preview that has exited and clears its slot. `true` when no preview of this kind is
/// still running, so a new one may start.
fn reap_or_keep(slot: &mut Option<Child>) -> bool {
    match slot.as_mut().map(Child::try_wait) {
        None => true,
        Some(Ok(None)) => false,
        Some(_) => {
            *slot = None;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::{Child, Kind, reap_or_keep};

    #[test]
    fn the_flags_are_the_locker_preview_flags() {
        assert_eq!(Kind::Lock.flag(), "--preview");
        assert_eq!(Kind::Screensaver.flag(), "--preview-screensaver-wayland");
    }

    #[test]
    fn an_exited_preview_frees_its_slot() {
        let mut child: Option<Child> = Some(Command::new("true").spawn().expect("spawn true"));
        child.as_mut().expect("child").wait().expect("wait");
        assert!(reap_or_keep(&mut child));
        assert!(child.is_none());
    }

    #[test]
    fn a_running_preview_blocks_a_second_one() {
        let mut child: Option<Child> =
            Some(Command::new("sleep").arg("30").spawn().expect("sleep"));
        assert!(
            !reap_or_keep(&mut child),
            "a live preview must not be doubled"
        );
        let running = child.as_mut().expect("still tracked");
        running.kill().expect("kill");
        running.wait().expect("reap");
    }
}
