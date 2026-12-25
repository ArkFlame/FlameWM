//! Launch a single ordinary Wayland preview client, without invoking the lock protocol.
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use flamewm_api::{ErrorCode, FlameError, FlameResult};

static PREVIEW: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

pub(super) fn start() -> FlameResult<()> {
    let program = super::super::session_lock::default_lock_client().ok_or_else(|| {
        FlameError::new(
            ErrorCode::NotFound,
            "flamewm-lock not found; screensaver preview unavailable",
        )
    })?;
    let mut slot = PREVIEW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot
        .as_ref()
        .is_some_and(|running| running.load(Ordering::Acquire))
    {
        return Ok(());
    }
    let socket =
        std::env::var("FLAMEWM_WAYLAND_SOCKET").unwrap_or_else(|_| "wayland-flame".to_owned());
    let child = Command::new(program)
        .arg("--preview-screensaver-wayland")
        .env("WAYLAND_DISPLAY", socket)
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(FlameError::io)?;
    let child = Arc::new(Mutex::new(child));
    let running = Arc::new(AtomicBool::new(true));
    let reaper_child = Arc::clone(&child);
    let reaper_running = Arc::clone(&running);
    if let Err(error) = std::thread::Builder::new()
        .name("screensaver-preview".into())
        .spawn(move || {
            let _ = reaper_child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .wait();
            reaper_running.store(false, Ordering::Release);
        })
    {
        let mut child = child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
        return Err(FlameError::io(error));
    }
    *slot = Some(running);
    Ok(())
}
