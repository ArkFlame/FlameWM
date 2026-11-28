//! Magnifier state on X11: the `zoomLevel` setting and the Super+Alt zoom shortcuts.
//!
//! This module owns the level: it is committed from the settings sync point and stepped by the
//! shortcuts. The output side is `zoom_transform`, which sends the level to the server as a `RandR`
//! CRTC transform (the X11 analogue of the Wayland composite scale).
//!
//! Precedent: `wm-wayland/src/zoom.rs` (same step and clamp, mirrored here because that module
//! is Smithay-facing and this crate must not depend on it). Choice only; nothing copied.

use std::cell::Cell;

use flamewm_api::settings::{SettingValue, SettingsSnapshot, ZOOM_LEVEL_MIN, parse_zoom_level};
#[cfg(test)]
use flamewm_api::shortcuts::{ACTION_ZOOM_IN, ACTION_ZOOM_RESET};
pub(crate) use flamewm_api::zoom::{FollowMode, Viewport, after_action, viewport};

thread_local! {
    /// Level committed from `zoomLevel` at the last settings sync; reset target for runtime zoom.
    static COMMITTED: Cell<f64> = const { Cell::new(ZOOM_LEVEL_MIN) };
    /// Runtime magnifier level, changed by the zoom shortcuts and reset by a settings sync.
    static LEVEL: Cell<f64> = const { Cell::new(ZOOM_LEVEL_MIN) };
    /// Committed `zoomFollowMode`, read by the output path each turn.
    static FOLLOW: Cell<FollowMode> = const { Cell::new(FollowMode::Proportional) };
}

/// The committed follow mode; the output path reads it on each turn.
pub(crate) fn follow() -> FollowMode {
    FOLLOW.with(Cell::get)
}

/// The committed `zoomFollowMode`; missing or unknown text is `Proportional`.
pub(crate) fn follow_from_snapshot(snapshot: &SettingsSnapshot) -> FollowMode {
    match snapshot.values.get("zoomFollowMode") {
        Some(SettingValue::Text(value)) => FollowMode::from_setting(value).unwrap_or_default(),
        _ => FollowMode::default(),
    }
}

/// Records the committed follow mode from the settings sync point.
pub(crate) fn set_follow(mode: FollowMode) {
    FOLLOW.with(|slot| slot.set(mode));
}

/// The committed `zoomLevel`, clamped to 1.0..=8.0; a missing or non-numeric value is 1.0.
pub(crate) fn committed_from_snapshot(snapshot: &SettingsSnapshot) -> f64 {
    match snapshot.values.get("zoomLevel") {
        Some(SettingValue::Text(value)) => parse_zoom_level(value).unwrap_or(ZOOM_LEVEL_MIN),
        _ => ZOOM_LEVEL_MIN,
    }
}

/// Records the committed level from the settings sync point and resets the runtime level to it.
pub(crate) fn set_committed(level: f64) {
    COMMITTED.with(|slot| slot.set(level));
    LEVEL.with(|slot| slot.set(level));
}

/// The runtime magnifier level, read by the output path and by tests.
pub(crate) fn level() -> f64 {
    LEVEL.with(Cell::get)
}

/// Applies a zoom shortcut to the runtime level. Returns false for any other action.
pub(crate) fn dispatch(action: &str) -> bool {
    let Some(next) = LEVEL.with(|slot| {
        let next = after_action(slot.get(), action)?;
        slot.set(next);
        Some(next)
    }) else {
        return false;
    };
    eprintln!("flamewm: zoom level {next}");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_state() {
        set_committed(ZOOM_LEVEL_MIN);
    }

    #[test]
    fn dispatch_steps_the_runtime_level_and_ignores_other_actions() {
        reset_state();
        assert!(dispatch(ACTION_ZOOM_IN));
        assert!(dispatch(ACTION_ZOOM_IN));
        assert_eq!(level(), 2.0);
        assert!(dispatch(ACTION_ZOOM_RESET));
        assert_eq!(level(), 1.0);
        assert!(!dispatch("WindowClose"));
        assert_eq!(level(), 1.0);
    }

    #[test]
    fn settings_sync_resets_runtime_zoom_to_the_committed_level() {
        reset_state();
        set_committed(2.5);
        assert_eq!(level(), 2.5);
        assert!(dispatch(ACTION_ZOOM_IN));
        assert_eq!(level(), 3.0);
        set_committed(2.5);
        assert_eq!(level(), 2.5);
        reset_state();
    }

    #[test]
    fn committed_level_is_read_clamped_and_defaults_to_one() {
        let mut snapshot = SettingsSnapshot::new(0);
        assert_eq!(committed_from_snapshot(&snapshot), 1.0);
        snapshot
            .values
            .insert("zoomLevel".to_owned(), SettingValue::Text("99".to_owned()));
        assert_eq!(committed_from_snapshot(&snapshot), 8.0);
        snapshot.values.insert(
            "zoomLevel".to_owned(),
            SettingValue::Text("nope".to_owned()),
        );
        assert_eq!(committed_from_snapshot(&snapshot), 1.0);
    }
}
