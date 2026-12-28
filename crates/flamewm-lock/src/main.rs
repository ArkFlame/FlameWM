use std::path::PathBuf;
use std::process::ExitCode;

use flamewm_lock::instance::{Acquire, acquire};
use flamewm_lock::{document, pam, session, signals};

fn main() -> ExitCode {
    #[cfg(feature = "wayland")]
    if std::env::args().any(|arg| arg == "--preview-screensaver-wayland") {
        return match flamewm_lock::wayland_preview::run(session::load_settings().saver) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-lock: Wayland screensaver preview: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if std::env::args().any(|arg| arg == "--self-test") {
        return match document::self_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-lock: self-test failed: {error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(feature = "x11")]
    if std::env::args().any(|arg| arg == "--preview") {
        // Settings preview: no single-instance guard (the spawner owns it), no grabs, no PAM.
        let Some(username) = session::username() else {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: cannot determine the session user; no preview"
            );
            return ExitCode::FAILURE;
        };
        let settings = session::load_settings();
        return match flamewm_lock::run::run_preview(&settings, &username) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-lock: preview: {error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(feature = "x11")]
    if std::env::args().any(|arg| arg == "--preview-screensaver") {
        // Settings screensaver preview: ribbons only, no grabs, no PAM, no DPMS.
        let Some(username) = session::username() else {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: cannot determine the session user; no screensaver preview"
            );
            return ExitCode::FAILURE;
        };
        let settings = session::load_settings();
        return match flamewm_lock::run::run_screensaver_preview(&settings, &username) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-lock: screensaver preview: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // The locker holds the typed password (and libpam keeps its own freed copies): refuse core
    // dumps and same-uid ptrace/`/proc/PID/mem` reads. Best effort, a failure never blocks locking.
    if let Err(error) =
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
    {
        flamewm_api::diag_eprintln!("flamewm-lock: cannot mark the process undumpable: {error}");
    }
    if let Err(error) = rustix::process::setrlimit(
        rustix::process::Resource::Core,
        rustix::process::Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    ) {
        flamewm_api::diag_eprintln!("flamewm-lock: cannot disable core dumps: {error}");
    }
    // A dead WM must never leave an orphan holding the single-instance flock.
    // Set the parent-death signal first, then close the race where the parent
    // died before this call: neither path may claim the flock. SIGKILL cannot be
    // ignored, so the signal-ignore below does not keep the orphan alive.
    if let Err(error) =
        rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
    {
        flamewm_api::diag_eprintln!("flamewm-lock: cannot set parent-death signal: {error}");
        return ExitCode::FAILURE;
    }
    if orphaned_before_lock(rustix::process::getppid()) {
        flamewm_api::diag_eprintln!("flamewm-lock: parent is gone; not locking");
        return ExitCode::FAILURE;
    }
    // Ignore before any lock work so a stray SIGTERM/SIGINT/SIGHUP never unlocks.
    signals::ignore_unlock_signals();
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        flamewm_api::diag_eprintln!("flamewm-lock: XDG_RUNTIME_DIR is not set; refusing to lock");
        return ExitCode::FAILURE;
    };
    let pid_path = PathBuf::from(runtime_dir).join("flamewm-lock.pid");
    let _guard = match acquire(&pid_path) {
        Ok(Acquire::Acquired(guard)) => guard,
        // Never success: the X11 supervisor reads exit 0 as "unlocked" and clears the lock flag, so a
        // locker that did not take the lock must fail and be respawned instead.
        Ok(Acquire::AlreadyRunning) => {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: another lock screen already holds the instance lock"
            );
            return ExitCode::FAILURE;
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-lock: cannot take single-instance lock: {error}");
            return ExitCode::FAILURE;
        }
    };
    // Refuse after the instance lock and before any grab. Only the process holding the instance lock
    // may refuse: a refusal from another process could clear the session flag over a live locker. Without
    // a usable service file libpam takes the missing groups from the `other` rules, so a locked session
    // could be left with no way to authenticate. The dedicated exit code tells the supervisor nothing
    // was locked, so it ends instead of respawning; every other failure exits 1 and is respawned.
    if !pam::service_configured() {
        flamewm_api::diag_eprintln!(
            "flamewm-lock: PAM service `{}` is missing, or lacks auth/account rules or an include, in /etc/pam.d or /usr/lib/pam.d; refusing to lock",
            pam::SERVICE
        );
        return ExitCode::from(flamewm_session_core::LOCK_REFUSED_EXIT_CODE);
    }
    let Some(username) = session::username() else {
        flamewm_api::diag_eprintln!("flamewm-lock: cannot determine the session user; not locking");
        return ExitCode::FAILURE;
    };
    // X11 takes the keyboard grab before loading settings: the settings D-Bus call can take
    // seconds to time out, and keys typed meanwhile must never reach another client.
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return present_x11(&username);
    }
    present_wayland_session(&username)
}

/// Locks a Wayland session through the lock protocol. It has no X server to paint through, so it
/// paints the same document with the software renderer.
fn present_wayland_session(username: &str) -> ExitCode {
    #[cfg(feature = "wayland")]
    return present_wayland(username);
    #[cfg(not(feature = "wayland"))]
    {
        let _ = username;
        flamewm_api::diag_eprintln!(
            "flamewm-lock: a Wayland session needs the `wayland` feature; not locking"
        );
        ExitCode::FAILURE
    }
}

#[cfg(feature = "x11")]
fn present_x11(username: &str) -> ExitCode {
    use flamewm_lock::x11::Session;

    let session = match Session::open_grabbed() {
        Ok(session) => session,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = flamewm_lock::run::run(session, session::load_settings, username);
    // The X11 lock surfaces are gone on either outcome. Release the process-local decoded
    // wallpapers (built-in and custom) now instead of leaving them resident until process exit;
    // a later lock show re-reads the same bytes, so the pixels are unchanged.
    document::release_wallpaper_caches();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "x11"))]
fn present_x11(_username: &str) -> ExitCode {
    flamewm_api::diag_eprintln!(
        "flamewm-lock: an X11 session needs the `x11` feature; not locking"
    );
    ExitCode::FAILURE
}

/// True when no live parent spawned this lock process; PID 1 is the reparent target.
fn orphaned_before_lock(parent: Option<rustix::process::Pid>) -> bool {
    parent.is_none_or(|pid| pid == rustix::process::Pid::INIT)
}

/// Paints the lock for each configured surface: the same document the X11 path shows.
#[cfg(feature = "wayland")]
fn present_wayland(username: &str) -> ExitCode {
    use std::cell::RefCell;
    use std::rc::Rc;

    use flamewm_lock::document;
    use flamewm_lock::present::paint_document;
    use flamewm_lock::wayland;
    use flamewm_render_core::RuntimeDocument;
    use flamewm_ui_document::UiDocumentView;

    /// What the frame closure reuses between repaints.
    #[derive(Default)]
    struct FrameBase {
        /// The compiled lock template, decoded on the first paint and kept.
        template: Option<RuntimeDocument>,
        /// The template with the settings-derived content applied, per output size. Oldest first;
        /// capped so two or more outputs of different sizes do not evict each other every frame.
        sized: Vec<(u32, u32, RuntimeDocument)>,
    }

    /// Output sizes whose applied document stays cached at once.
    const MAX_SIZED_DOCUMENTS: usize = 4;

    // Settings load after the lock request (see `wayland::run_with`) and feed the frame closure.
    let shared = Rc::new(RefCell::new(flamewm_lock::settings::LockSettings::default()));
    let painted = Rc::clone(&shared);
    // The frame closure keeps the decoded lock template for the process, and for each output size
    // the document with its settings-derived content already applied: the blurred wallpaper (about
    // 90% of a repaint, about 200 ms at 1080p), the layout and the icons. Those change only with the
    // settings or the output size, so a repaint clones the cached document and applies just the view.
    let bases: Rc<RefCell<FrameBase>> = Rc::new(RefCell::new(FrameBase::default()));
    // A second handle survives the frame closure so the cache can be emptied on unlock, before
    // this function returns, rather than at process teardown.
    let cache = Rc::clone(&bases);
    // `wayland::run` calls this once, before the first frame, so the per-size cache is still empty
    // here and needs no reset.
    let load = move || {
        let loaded = session::load_settings();
        *shared.borrow_mut() = loaded.clone();
        loaded
    };
    let result = wayland::run(load, username, move |view, width, height| {
        let current = painted.borrow();
        let settings = &*current;
        let mut guard = bases.borrow_mut();
        let base = &mut *guard;
        if base.template.is_none() {
            base.template = Some(document::template()?.into_runtime_document());
        }
        if !base
            .sized
            .iter()
            .any(|(w, h, _)| (*w, *h) == (width, height))
        {
            let template = base
                .template
                .as_ref()
                .ok_or_else(|| "lock template missing".to_string())?;
            let mut runtime = template.clone();
            let background = document::SharedBackground::from(document::background_image(
                settings, width, height,
            ));
            {
                let mut access = UiDocumentView::from_runtime(&mut runtime, None);
                document::apply_document(&mut access, settings, width, height, &background)?;
            }
            if base.sized.len() >= MAX_SIZED_DOCUMENTS {
                base.sized.remove(0);
            }
            base.sized.push((width, height, runtime));
        }
        let Some((_, _, sized)) = base
            .sized
            .iter()
            .find(|(w, h, _)| (*w, *h) == (width, height))
        else {
            return Err("lock document missing for this size".to_string());
        };
        let mut runtime = sized.clone();
        {
            let mut access = UiDocumentView::from_runtime(&mut runtime, None);
            document::apply_view(&mut access, view)?;
            // The lock has no power actions on Wayland: the idle view keeps the rows disabled and
            // hides the confirm dialog and the Other list, which the document ships visible.
            let power = flamewm_lock::power::PowerUi::new(
                flamewm_api::session::SessionCapabilities::default(),
            )
            .view();
            document::apply_power(&mut access, width, height, &power)?;
            document::apply_keyboard(&mut access, width, height, view)?;
        }
        paint_document(&runtime, width, height, 1.0)
    });
    // The lock surfaces are gone on either outcome. Drop the cached documents and the
    // process-local decoded wallpapers (built-in and custom) before returning; a later lock show
    // re-reads the same bytes, so the pixels are unchanged.
    *cache.borrow_mut() = FrameBase::default();
    document::release_wallpaper_caches();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::orphaned_before_lock;
    use rustix::process::Pid;

    #[test]
    fn orphaned_lock_rejects_missing_parent() {
        assert!(orphaned_before_lock(None));
        assert!(orphaned_before_lock(Some(Pid::INIT)));
        assert!(!orphaned_before_lock(Pid::from_raw(4242)));
    }
}
