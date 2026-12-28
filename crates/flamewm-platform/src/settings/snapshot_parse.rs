use super::*;

/// Notes on stderr that a setting was ignored. Used only by the clamped parse.
fn ignore_unsupported(key: &str) {
    flamewm_api::diag_eprintln!("flamewm: setting {key} has an unsupported value; ignoring it");
}

/// Clamped parse: a value this build cannot read is ignored, so the field keeps its default and
/// the rest of the file survives. Strict callers still get the error.
fn tolerate<T>(result: FlameResult<T>, clamp_ranges: bool, key: &str) -> FlameResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if !clamp_ranges => Err(error),
        Err(_) => {
            ignore_unsupported(key);
            Ok(None)
        }
    }
}

impl ConfigStore {
    pub fn parse_snapshot(&self, text: &str) -> FlameResult<ProductSettings> {
        self.parse_snapshot_with(text, false)
            .map(|(snapshot, _)| snapshot)
    }

    /// Re-parses live text for a write-back. Numeric values outside this version's ranges are
    /// clamped instead of discarding the snapshot (and its unknown keys); strict file load and
    /// API validation keep rejecting out-of-range values.
    pub fn parse_snapshot_clamped(&self, text: &str) -> FlameResult<(ProductSettings, bool)> {
        self.parse_snapshot_with(text, true)
    }

    fn parse_snapshot_with(
        &self,
        text: &str,
        clamp_ranges: bool,
    ) -> FlameResult<(ProductSettings, bool)> {
        let mut snapshot = self.current.clone();
        let mut has_surface_key = false;
        let mut has_legacy_taskbar_surface_key = false;
        let mut has_wallpaper_mode = false;
        let mut has_lock_background_mode = false;
        let mut has_button_style = false;
        let mut has_render_backend = false;
        let mut seen_keys = std::collections::BTreeSet::new();
        // Legacy per-button styles: read only, each reduced to "is square".
        let mut legacy_square_flags = Vec::new();
        // An editor may save a UTF-8 byte-order mark. `trim` does not remove it, so left in place
        // it would make the first key unknown and silently drop that setting.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return invalid_owned(format!("missing '=' in line: {line}"));
            };
            let key = key.trim();
            let value = value.trim();
            let flags_before = (
                has_surface_key,
                has_legacy_taskbar_surface_key,
                has_wallpaper_mode,
                has_lock_background_mode,
                has_button_style,
                has_render_backend,
            );
            has_surface_key |= matches!(
                key,
                "surfaceColor" | "surfaceOpacity" | "surfaceBlurPercent"
            );
            has_legacy_taskbar_surface_key |= matches!(
                key,
                "taskbarColor" | "taskbarOpacity" | "taskbarBlurPercent"
            );
            has_wallpaper_mode |= key == "wallpaperMode";
            has_lock_background_mode |= key == "lockBackgroundMode";
            has_button_style |= key == "titlebarButtonStyle";
            has_render_backend |= key == "renderBackend";
            let newly_seen = seen_keys.insert(key);
            if let Some(row) = stable_setting(key) {
                if let Err(error) = (row.parse)(&mut snapshot, value, key) {
                    // A value this build does not know (a newer build's choice, a hand edit) must
                    // not reset the whole file on load: `parse` assigns only on success, so the
                    // field keeps its default. Strict callers still get the error.
                    if !clamp_ranges {
                        return Err(error);
                    }
                    ignore_unsupported(key);
                    // An ignored row is not an explicit choice: migrations keyed on "was this key
                    // present" (render backend, wallpaper mode, button style, surface colour) must
                    // still run as if it were absent.
                    (
                        has_surface_key,
                        has_legacy_taskbar_surface_key,
                        has_wallpaper_mode,
                        has_lock_background_mode,
                        has_button_style,
                        has_render_backend,
                    ) = flags_before;
                    if newly_seen {
                        seen_keys.remove(key);
                    }
                }
                continue;
            }
            match key {
                // A malformed revision keeps the current one on the clamped path, like any other
                // value-level error; load bumps it past the defaults' revision as usual.
                "revision" => {
                    if let Some(revision) = tolerate(parse(value, key), clamp_ranges, key)? {
                        snapshot.revision = revision;
                    }
                }
                // Legacy titlebar button styles: read only, never kept as unknown keys.
                "titlebarMinimizeStyle" | "titlebarMaximizeStyle" | "titlebarCloseStyle" => {
                    if let Some(square) =
                        tolerate(legacy_button_style_is_square(value), clamp_ranges, key)?
                    {
                        legacy_square_flags.push(square);
                    }
                }
                // Legacy titlebar background colour: tolerated and ignored, never stored or written.
                "titlebarColor" => {}
                // Removed contrast-zone option: tolerated and dropped; contrast zones are always glass.
                "glassifyContrastZones" => {}
                // Renamed to surfaceOutline*: the old border values are dropped so the new white,
                // 50 %, 1 px default applies.
                "surfaceBorderColor" | "surfaceBorderOpacity" => {}
                // Removed Hermes URL key: tolerated and dropped, never stored or written.
                "assistant.hermesUrl" => {}
                // Legacy taskbar surface keys: read only, promoted to surface* below.
                "taskbarColor" => {
                    if let Some(color) = tolerate(Slot::from_text(value, key), clamp_ranges, key)? {
                        snapshot.taskbar_color = color;
                    }
                }
                "taskbarOpacity" => {
                    if let Some(opacity) = tolerate(Slot::from_text(value, key), clamp_ranges, key)?
                    {
                        snapshot.taskbar_opacity = opacity;
                    }
                }
                "taskbarBlurPercent" => {
                    if let Some(blur) = tolerate(Slot::from_text(value, key), clamp_ranges, key)? {
                        snapshot.taskbar_blur_percent = blur;
                    }
                }
                _ if key.starts_with("scale.") => {
                    let output = key.trim_start_matches("scale.");
                    // The clamped path would otherwise quarantine the file on an id `validate`
                    // rejects; the strict path keeps reporting it from `validate`.
                    let usable_id = is_valid_output_id(output)
                        && output.len() <= super::product_validate::MAX_OUTPUT_ID_BYTES;
                    if clamp_ranges && !usable_id {
                        ignore_unsupported(key);
                    } else if let Some(scale) = tolerate(parse(value, key), clamp_ranges, key)? {
                        snapshot.per_output_scale.insert(output.to_owned(), scale);
                    }
                }
                _ if key.starts_with("panel.edge.") => {
                    let output = key.trim_start_matches("panel.edge.");
                    let edge = parse_panel_edge(value);
                    if clamp_ranges && (edge.is_none() || !is_valid_output_id(output)) {
                        ignore_unsupported(key);
                    } else if let Some(edge) = edge {
                        snapshot.panel_edges.insert(output.to_owned(), edge);
                    } else {
                        return invalid("panel.edge must be bottom/top/left/right");
                    }
                }
                _ if key.starts_with("hotkey.") => {
                    let action = key.trim_start_matches("hotkey.");
                    // An id this build does not know (a newer build's action) is kept verbatim as an
                    // unknown key, so the next save writes the binding back instead of dropping it.
                    // `validate` accepts exactly these keys; a known id in `unknown_keys` still fails.
                    if KNOWN_HOTKEYS.contains(&action) {
                        snapshot.hotkeys.insert(action.to_owned(), value.to_owned());
                    } else {
                        snapshot
                            .unknown_keys
                            .insert(key.to_owned(), value.to_owned());
                    }
                }
                _ => {
                    snapshot
                        .unknown_keys
                        .insert(key.to_owned(), value.to_owned());
                }
            }
        }
        if seen_keys.contains("blueLightFilter") && !seen_keys.contains("blueLightTemperatureK") {
            snapshot.blue_light_temperature_k =
                flamewm_api::blue_light::legacy_kelvin(snapshot.blue_light_filter);
        }
        if has_legacy_taskbar_surface_key && !has_surface_key {
            snapshot.surface_color.clone_from(&snapshot.taskbar_color);
            snapshot.surface_opacity = snapshot.taskbar_opacity;
            snapshot.surface_blur_percent = snapshot.taskbar_blur_percent;
        }
        // Files written before the mode keys existed derive the mode from the saved values.
        if !has_wallpaper_mode {
            snapshot.wallpaper_mode = legacy_wallpaper_mode(&snapshot);
        }
        if !has_lock_background_mode {
            snapshot.lock_background_mode = legacy_lock_background_mode(&snapshot);
        }
        // One shared shape: square only when every present legacy button agrees; otherwise circle.
        if !has_button_style && !legacy_square_flags.is_empty() {
            let all_square = legacy_square_flags.iter().all(|square| *square);
            if all_square { "square" } else { "circle" }
                .clone_into(&mut snapshot.titlebar_button_style);
        }
        // Files without a group switch migrate: a group holding any non-default member is switched on.
        // Clean groups stay off. A file that names its switch keeps the stated value.
        let defaults = default_settings();
        for group in flamewm_api::settings_groups::SWITCH_GROUPS {
            if seen_keys.contains(group.switch) {
                continue;
            }
            let custom = group.members.iter().any(|(member, _)| {
                stable_setting(member)
                    .is_some_and(|row| (row.get)(&snapshot) != (row.get)(defaults))
            });
            if let Some(row) = stable_setting(group.switch) {
                (row.set)(
                    &mut snapshot,
                    defaults,
                    Some(&SettingValue::Boolean(custom)),
                    group.switch,
                )?;
            }
        }
        // Legacy files (no `dock.autoHide` key) meant auto-hide on, and reserved the Dock's strip
        // exactly when auto-hide was off. Current files always write both keys (see stable.rs).
        if !seen_keys.contains("dock.autoHide") {
            snapshot.dock_auto_hide = true;
        }
        if !seen_keys.contains("dock.reserveSpace") {
            snapshot.dock_reserve_space = !snapshot.dock_auto_hide;
        }
        if snapshot.decoration == "ios" {
            "rounded".clone_into(&mut snapshot.decoration);
        }
        // Files clamp an out-of-range edge-snap distance instead of rejecting the whole file.
        snapshot.edge_snap_threshold_px = snapshot.edge_snap_threshold_px.clamp(4, 64);
        // `clamp_ranges` reports whether it changed anything, so no full snapshot copy is needed.
        let clamped_any = clamp_ranges && snapshot.clamp_ranges();
        snapshot.validate()?;
        migrate_legacy_acceleration(&mut snapshot, has_render_backend);
        Ok((snapshot, clamped_any))
    }
}
