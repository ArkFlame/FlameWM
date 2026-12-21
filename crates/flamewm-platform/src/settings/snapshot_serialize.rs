use super::*;

impl ConfigStore {
    #[must_use]
    pub fn serialize(snapshot: &ProductSettings) -> String {
        use std::fmt::Write;

        let defaults = default_settings();
        // One buffer for the whole file instead of one `String` per row plus a second full copy
        // in `join`. Capacity is a typical settings file; the buffer grows once if it is larger.
        let mut text = String::with_capacity(8 * 1024);
        let _ = writeln!(text, "revision={}", snapshot.revision);
        // Base rows are always written. Optional rows are written only when they differ from
        // defaults, so settings files that never set them keep their existing byte-for-byte shape.
        for row in STABLE_SETTINGS {
            if matches!(row.key, "wallpaperMode" | "lockBackgroundMode") {
                continue;
            }
            let value = (row.get)(snapshot);
            // A switch is written while its group holds a non-default stored value, so turning it
            // off never drops the saved members on reload.
            if row.base
                || value != (row.get)(defaults)
                || switch_guards_custom_values(snapshot, row.key)
            {
                let _ = writeln!(text, "{}={}", row.key, wire_text(&value, row.base));
            }
        }
        // A mode is written only when the legacy inference from the saved values would pick a
        // different one, so defaults stay silent and Default with a saved path still round-trips.
        if snapshot.wallpaper_mode != legacy_wallpaper_mode(snapshot) {
            let _ = writeln!(text, "wallpaperMode={}", snapshot.wallpaper_mode.as_str());
        }
        if snapshot.lock_background_mode != legacy_lock_background_mode(snapshot) {
            let _ = writeln!(
                text,
                "lockBackgroundMode={}",
                snapshot.lock_background_mode.as_str()
            );
        }
        for (output, scale) in &snapshot.per_output_scale {
            let _ = writeln!(text, "scale.{output}={scale}");
        }
        for (output, edge) in &snapshot.panel_edges {
            let _ = writeln!(text, "panel.edge.{output}={}", edge.as_str());
        }
        for (action, binding) in &snapshot.hotkeys {
            let _ = writeln!(text, "hotkey.{action}={binding}");
        }
        for (key, value) in &snapshot.unknown_keys {
            let _ = writeln!(text, "{key}={value}");
        }
        text
    }
}
