//! The Rendering row on the Appearance page: CPU, OpenGL and a disabled Vulkan segment.
//! It reads only the stored `renderBackend`. The Settings process never loads a GPU library.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Segment ids in `ui/settings.html`. Vulkan is shown disabled until it is built (phase 4).
pub(crate) const RENDER_BACKEND_OPTIONS: &[(&str, &str)] = &[
    ("cpu", "render-backend-cpu"),
    ("opengl", "render-backend-opengl"),
];

/// Status line for a stored `renderBackend`. Live device and fallback state comes from the
/// running session, which this page does not probe.
pub(crate) fn status_text(backend: &str) -> String {
    match backend {
        "opengl" => "OpenGL runs blur and backdrops on the GPU and switches live on X11. A failure falls back to CPU and logs one line. Wayland applies after restart."
            .to_owned(),
        _ => "CPU renders blur and backdrops. No GPU library is loaded.".to_owned(),
    }
}

impl<T: ControlTransport> SettingsApplication<T> {
    pub(crate) fn sync_render_backend(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // An unreadable setting must not borrow CPU's description: the option row stays unhighlighted
        // (see `sync_option_setting`), so the note says the same thing.
        let status = match self.text_setting("renderBackend") {
            Ok(current) => status_text(&current),
            Err(_) => "Unavailable".to_owned(),
        };
        // The status always describes the stored backend. A GPU check line, if any, is appended,
        // so an old check never replaces the description of a backend chosen since.
        let note = match &self.render_probe {
            Some(probe) => format!("{status} {probe}"),
            None => status,
        };
        optional_text(document, "render-backend-note", note);
        self.sync_option_setting(document, "renderBackend", RENDER_BACKEND_OPTIONS)
    }
}

/// Retained stdout ceiling for the GPU probe. The reader keeps draining past it (discarding),
/// so only retention is bounded and the child never blocks on a full pipe.
const MAX_PROBE_BYTES: usize = 64 * 1024;

/// Set once a probe ran into a driver that did not answer. The stuck helper stays in the driver
/// while the kernel holds it, so a later probe would only start another into the same lock.
static PROBE_STUCK: AtomicBool = AtomicBool::new(false);

/// Note shown while [`PROBE_STUCK`] is set.
const PROBE_STUCK_NOTE: &str =
    "GPU check: the driver did not answer earlier in this session; restart Settings to check again";

/// Runs `flamewm-render-x11 --gpu-probe` next to this binary (PATH as fallback) and returns
/// the note line. The child owns every GL load; a hung driver is killed after 10 seconds.
pub(crate) fn run_probe_child() -> String {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    if PROBE_STUCK.load(Ordering::Acquire) {
        return PROBE_STUCK_NOTE.to_owned();
    }
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("flamewm-render-x11")))
        .filter(|path| path.exists());
    let program = sibling.unwrap_or_else(|| "flamewm-render-x11".into());
    let spawned = Command::new(program)
        .arg("--gpu-probe")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return "GPU check: flamewm-render-x11 could not be started".to_owned();
    };
    // Drain the pipe on a reader thread while waiting: polling for exit first can deadlock
    // once the probe writes more than the pipe buffer.
    let reader = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut bytes: Vec<u8> = Vec::new();
            let mut chunk = [0_u8; 8192];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        // Keep reading past the ceiling (discarding) so the child can
                        // exit promptly; only retention is bounded.
                        let keep = read.min(MAX_PROBE_BYTES - bytes.len());
                        bytes.extend_from_slice(&chunk[..keep]);
                    }
                    Err(_) => break,
                }
            }
            String::from_utf8(bytes).unwrap_or_default()
        })
    });
    // Exponential backoff from 5 ms to 50 ms: a fast probe exits quickly, a slow one is polled cheaply.
    let exited = flamewm_api::child_wait::wait_until(
        &mut child,
        Duration::from_secs(10),
        Duration::from_millis(5),
        Duration::from_millis(50),
    );
    if !matches!(exited, Ok(Some(_))) {
        // A child stuck in a driver call ignores SIGKILL until the kernel releases it. Waiting here
        // would pin this probe worker for good, so the child goes to a reaper thread, and the
        // reader is detached: it ends on its own when the pipe closes.
        let _ = child.kill();
        let _ =
            flamewm_api::child_wait::reap_on_thread(child, "settings-gpu-probe-reap".to_owned());
        drop(reader);
        PROBE_STUCK.store(true, Ordering::Release);
        return "GPU check: timed out after 10 s; restart Settings to check again".to_owned();
    }
    let out = reader.map_or_else(String::new, |reader| reader.join().unwrap_or_default());
    // The probe reports its own helper timeout and exits normally, but its helper is left stuck in
    // the driver. Latch the same way so a new probe does not start another helper into it.
    if out.contains("reason=helper reply timed out") {
        PROBE_STUCK.store(true, Ordering::Release);
    }
    format!("GPU check: {}", out.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text_names_the_backend_and_never_claims_vulkan_works() {
        assert!(status_text("opengl").starts_with("OpenGL"));
        assert!(status_text("cpu").contains("No GPU library"));
        assert!(!status_text("vulkan").contains("GPU runs"));
        assert!(
            RENDER_BACKEND_OPTIONS
                .iter()
                .all(|(value, _)| *value != "vulkan")
        );
    }
}
