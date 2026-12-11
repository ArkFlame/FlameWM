//! Stage-classified fatal startup failure for the X11 WM. Each fatal startup step tags its
//! error with its stage through `AnyError`; the binary prints one classified line before exit(1).
use std::error::Error;
use std::fmt;

use crate::atoms::AnyError;

/// A fatal startup error tagged with the stage that raised it. `Display` is the cause only,
/// so the operator-facing `flamewm: {error}` text is unchanged.
#[derive(Debug)]
pub struct X11StartupFailure {
    pub stage: &'static str,
    pub cause: String,
}

impl fmt::Display for X11StartupFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.cause)
    }
}

impl Error for X11StartupFailure {}

/// Tag a fatal startup error with its stage.
pub fn startup_stage<E: fmt::Display>(stage: &'static str, error: E) -> AnyError {
    Box::new(X11StartupFailure {
        stage,
        cause: error.to_string(),
    })
}

/// Pure: the X connect failure cause. Connect failures are almost always a missing or
/// unreachable DISPLAY, so the operator is told that first.
#[must_use]
pub fn connect_cause(error: &str) -> String {
    format!("DISPLAY unset or unreachable: {error}")
}

/// Pure: notice for startup shortcuts that could not be grabbed. The WM keeps running, so
/// this is a notice rather than a fatal record; the blast radius names what the operator loses.
#[must_use]
pub fn shortcut_grab_notice(error: &str) -> String {
    format!(
        "flamewm: startup shortcuts were not grabbed: {error}; blast_radius=keyboard shortcuts are unavailable until the WM is restarted"
    )
}

/// Pure: one non-fatal integration line. The WM keeps running without the named integration step;
/// `blast_radius` says what the operator loses, so the degrade is visible in the session log.
#[must_use]
pub fn integration_degraded_line(stage: &str, cause: &str) -> String {
    let blast = match stage {
        "connect" => {
            "session integrations (network, media, power, bluetooth) disabled; WM runs without them"
        }
        "start" => "session integrations stopped; WM runs without them until restart",
        "register" => {
            "one integration source is not watched; its panel state will not refresh until restart"
        }
        _ => "one session integration disabled; WM keeps running",
    };
    format!("FLAMEWM-X11-INTEGRATION-DEGRADED stage={stage} cause={cause} blast_radius={blast}")
}

/// Pure: one non-fatal catalog line. The WM keeps running with an empty application catalog,
/// so the launcher and application menu show nothing until the session restarts.
#[must_use]
pub fn catalog_degraded_line(cause: &str) -> String {
    format!(
        "FLAMEWM-X11-CATALOG-DEGRADED stage=catalog cause={cause} blast_radius=application catalog is empty; launcher and application menu show nothing until restart, WM keeps running"
    )
}

/// Pure: one classified startup-failure line. Unknown stages are reported as `unclassified`.
#[must_use]
pub fn startup_failure_line(stage: &str, cause: &str) -> String {
    let (name, blast) = match stage {
        "connect" => ("connect", "WM cannot start; no X11 session is managed"),
        "reactor" => (
            "reactor",
            "event loop could not be created; WM cannot start",
        ),
        "icons" => ("icons", "icon service could not start; WM cannot start"),
        "integrations" => (
            "integrations",
            "session integrations (network, media, power, bluetooth) unavailable; WM cannot start",
        ),
        "catalog" => (
            "catalog",
            "application catalog unavailable; WM cannot start",
        ),
        "audio-wake" => (
            "audio-wake",
            "audio snapshot wake channel could not be created; WM cannot start",
        ),
        "backdrop-wake" => (
            "backdrop-wake",
            "titlebar backdrop wake channel could not be created; WM cannot start",
        ),
        "become-wm" => ("become-wm", "root window not claimed; WM cannot operate"),
        "scan" => (
            "scan",
            "existing windows could not be adopted; WM cannot start",
        ),
        "provider" => (
            "provider",
            "session provider unavailable; WM exits and must be restarted to reconnect providers",
        ),
        _ => ("unclassified", "startup stopped before the WM was running"),
    };
    format!("FLAMEWM-X11-STARTUP-FAIL stage={name} cause={cause} blast_radius={blast}")
}

/// Classify a fatal startup error for the binary. Errors without a stage tag are `unclassified`.
pub fn startup_failure_report(error: &(dyn Error + 'static)) -> String {
    match error.downcast_ref::<X11StartupFailure>() {
        Some(failure) => startup_failure_line(failure.stage, &failure.cause),
        None => startup_failure_line("unclassified", &error.to_string()),
    }
}

#[cfg(test)]
mod integration_degraded_tests {
    use super::*;

    #[test]
    fn degraded_line_names_stage_cause_and_blast_radius() {
        let line = integration_degraded_line("connect", "no bus");
        assert!(line.starts_with(
            "FLAMEWM-X11-INTEGRATION-DEGRADED stage=connect cause=no bus blast_radius="
        ));
        assert!(line.contains("WM runs without them"));
    }

    #[test]
    fn catalog_degrade_line_names_stage_and_keeps_wm_running() {
        let line = catalog_degraded_line("no xdg dirs");
        assert!(line.starts_with(
            "FLAMEWM-X11-CATALOG-DEGRADED stage=catalog cause=no xdg dirs blast_radius="
        ));
        assert!(line.contains("WM keeps running"));
    }

    #[test]
    fn wake_pair_failures_are_classified_with_blast_radius() {
        let line = startup_failure_line("audio-wake", "EMFILE");
        assert!(line.starts_with("FLAMEWM-X11-STARTUP-FAIL stage=audio-wake cause=EMFILE"));
        assert!(line.contains("WM cannot start"));
        let line = startup_failure_line("backdrop-wake", "EMFILE");
        assert!(line.starts_with("FLAMEWM-X11-STARTUP-FAIL stage=backdrop-wake"));
    }
}

/// One debug timing line for a completed startup stage. Pure: no clock, no env, no I/O, so the
/// exact format can be asserted in tests. Ported from smithay anvil's `start.elapsed()` trace
/// line (`.vendor/smithay-master/anvil/src/udev.rs:1552-1553`): capture a monotonic origin once,
/// subtract it at each stage, log the elapsed value. `elapsed_ms` is milliseconds since the
/// first marked startup stage.
#[must_use]
pub fn startup_stage_timing_line(stage: &str, elapsed_ms: u128) -> String {
    format!("FLAMEWM-X11-STARTUP-STAGE stage={stage} elapsed_ms={elapsed_ms}")
}

/// Monotonic origin for startup timing, anchored lazily on the first marked stage.
fn startup_clock() -> &'static std::time::Instant {
    static CLOCK: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    CLOCK.get_or_init(std::time::Instant::now)
}

/// Emit one debug line for a completed startup stage when `FLAMEWM_DEBUG=1`. The gate returns
/// before the clock read and before formatting, so a normal startup pays nothing here.
pub fn mark_startup_stage(stage: &'static str) {
    if !flamewm_debug::enabled() {
        return;
    }
    let elapsed_ms = startup_clock().elapsed().as_millis();
    eprintln!("{}", startup_stage_timing_line(stage, elapsed_ms));
}
