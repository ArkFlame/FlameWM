use super::*;

/// Longest output id accepted as a `scale.<output>` key. Keeps one settings row bounded so a
/// hostile or corrupt name cannot push the whole file past the config size limit.
pub(crate) const MAX_OUTPUT_ID_BYTES: usize = 64;

// Enum-shaped settings values this build accepts. `validate` rejects anything else, and the
// clamped parse resets an unknown value to its default (`reset_unknown`) instead of letting the
// rejection quarantine the whole file.
const TASKBAR_MATERIAL_MODES: &[&str] = &["blur-only", "inherit", "custom-tint"];
const COLOUR_FILTERS: &[&str] = &[
    "none",
    "grayscale",
    "invert",
    "protanopia",
    "deuteranopia",
    "tritanopia",
];
const ZOOM_FOLLOW_MODES: &[&str] = &["proportional", "centred", "push"];
const RENDER_ACCELERATIONS: &[&str] = &["cpu", "gpu"];
// `vulkan` is not offered, but a saved one must still load; it behaves as `auto`.
const RENDER_BACKENDS: &[&str] = &["auto", "cpu", "opengl", "vulkan"];
const DECORATIONS: &[&str] = &["rounded", "squared"];
const TITLEBAR_BUTTON_STYLES: &[&str] = &["circle", "square"];

/// Replaces an unrecognised enum-shaped value with `default`. Returns true when it changed.
fn reset_unknown(value: &mut String, allowed: &[&str], default: &str) -> bool {
    if allowed.contains(&value.as_str()) {
        return false;
    }
    default.clone_into(value);
    true
}

impl ProductSettings {
    /// Clamps every numeric range checked by validate into its accepted bounds.
    /// Used only when re-parsing live text for a write-back: a newer-version snapshot can carry
    /// values outside this version's ranges, and falling back to defaults there would lose the
    /// user's unknown keys. Strict file load and API validation still reject out-of-range values.
    pub(crate) fn clamp_ranges(&mut self) -> bool {
        let mut changed = false;
        // Assigns only when the clamped value differs, and records it, so a caller does not
        // need a full snapshot copy to learn whether anything was clamped.
        macro_rules! clamp {
            ($field:ident, $value:expr) => {{
                let value = $value;
                if self.$field != value {
                    self.$field = value;
                    changed = true;
                }
            }};
        }
        clamp!(window_outline_opacity, self.window_outline_opacity.min(100));
        clamp!(window_outline_width, self.window_outline_width.clamp(1, 4));
        clamp!(
            surface_outline_width,
            self.surface_outline_width.clamp(1, 4)
        );
        clamp!(
            surface_outline_opacity,
            self.surface_outline_opacity.min(100)
        );
        clamp!(
            surface_saturation_percent,
            self.surface_saturation_percent.min(200)
        );
        clamp!(
            glass_opacity_percent,
            self.glass_opacity_percent.clamp(4, 100)
        );
        clamp!(glass_blur_px, self.glass_blur_px.min(54));
        clamp!(
            taskbar_opacity_percent,
            self.taskbar_opacity_percent.min(75)
        );
        clamp!(
            desktop_selection_fill_opacity,
            self.desktop_selection_fill_opacity.min(60)
        );
        clamp!(
            desktop_entry_scale_percent,
            self.desktop_entry_scale_percent.clamp(50, 200)
        );
        clamp!(
            window_snap_preview_fill_opacity,
            self.window_snap_preview_fill_opacity.min(60)
        );
        clamp!(font_size_offset, self.font_size_offset.clamp(-2, 4));
        clamp!(taskbar_opacity, self.taskbar_opacity.min(100));
        clamp!(dock_surface_opacity, self.dock_surface_opacity.min(100));
        clamp!(
            dock_surface_outline_opacity,
            self.dock_surface_outline_opacity.min(100)
        );
        clamp!(
            dock_surface_blur_percent,
            self.dock_surface_blur_percent.min(100)
        );
        clamp!(
            dock_surface_outline_width,
            self.dock_surface_outline_width.clamp(1, 4)
        );
        clamp!(dock_icon_size, self.dock_icon_size.clamp(24, 96));
        clamp!(taskbar_height, self.taskbar_height.clamp(30, 80));
        clamp!(
            edge_snap_threshold_px,
            self.edge_snap_threshold_px.clamp(4, 64)
        );
        clamp!(window_margin, self.window_margin.min(32));
        clamp!(
            taskbar_floating_margin,
            self.taskbar_floating_margin.min(32)
        );
        clamp!(
            taskbar_floating_radius,
            self.taskbar_floating_radius.min(24)
        );
        clamp!(taskbar_blur_percent, self.taskbar_blur_percent.min(100));
        clamp!(surface_opacity, self.surface_opacity.min(100));
        clamp!(surface_blur_percent, self.surface_blur_percent.min(100));
        clamp!(blue_light_filter, self.blue_light_filter.min(100));
        clamp!(
            blue_light_temperature_k,
            ((self.blue_light_temperature_k.clamp(1000, 6500) + 50) / 100) * 100
        );
        let minutes_per_day =
            u16::try_from(flamewm_api::blue_light::MINUTES_PER_DAY).unwrap_or(u16::MAX);
        clamp!(
            night_shift_start,
            self.night_shift_start
                .min(minutes_per_day.saturating_sub(1))
        );
        clamp!(
            night_shift_end,
            self.night_shift_end.min(minutes_per_day.saturating_sub(1))
        );
        clamp!(text_scale_percent, self.text_scale_percent.clamp(100, 200));
        clamp!(
            cursor_size,
            match self.cursor_size {
                0..=27 => 24,
                28..=39 => 32,
                40..=55 => 48,
                _ => 64,
            }
        );
        clamp!(
            pointer_speed,
            self.pointer_speed.clamp(
                flamewm_api::settings::POINTER_SPEED_MIN,
                flamewm_api::settings::POINTER_SPEED_MAX,
            )
        );
        clamp!(
            pointer_scroll_speed,
            self.pointer_scroll_speed.clamp(
                flamewm_api::settings::POINTER_SCROLL_SPEED_MIN,
                flamewm_api::settings::POINTER_SCROLL_SPEED_MAX,
            )
        );
        clamp!(
            pointer_double_click_ms,
            self.pointer_double_click_ms.clamp(
                flamewm_api::settings::DOUBLE_CLICK_MS_MIN,
                flamewm_api::settings::DOUBLE_CLICK_MS_MAX,
            )
        );
        clamp!(accent_opacity, self.accent_opacity.min(100));
        clamp!(
            corner_radius_px,
            self.corner_radius_px
                .min(flamewm_api::settings::CORNER_RADIUS_MAX_PX)
        );
        clamp!(
            surface_padding_px,
            self.surface_padding_px
                .min(flamewm_api::settings::SURFACE_PADDING_MAX_PX)
        );
        clamp!(
            keyboard_repeat_delay_ms,
            self.keyboard_repeat_delay_ms.clamp(
                flamewm_api::settings::KEYBOARD_REPEAT_DELAY_MS_MIN,
                flamewm_api::settings::KEYBOARD_REPEAT_DELAY_MS_MAX,
            )
        );
        clamp!(
            keyboard_repeat_rate,
            self.keyboard_repeat_rate.clamp(
                flamewm_api::settings::KEYBOARD_REPEAT_RATE_MIN,
                flamewm_api::settings::KEYBOARD_REPEAT_RATE_MAX,
            )
        );
        clamp!(
            widget_opacity_percent,
            self.widget_opacity_percent.clamp(
                flamewm_api::settings::WIDGET_OPACITY_MIN_PERCENT,
                flamewm_api::settings::WIDGET_OPACITY_MAX_PERCENT,
            )
        );
        // Enum-shaped values: an unknown one (a newer build's choice, a hand edit) becomes the
        // default for that key only, so `validate` passes and the other settings survive.
        let defaults = default_settings();
        changed |= reset_unknown(
            &mut self.appearance_style,
            flamewm_api::settings::APPEARANCE_STYLES,
            &defaults.appearance_style,
        );
        changed |= reset_unknown(
            &mut self.keyboard_layout,
            flamewm_api::settings::KEYBOARD_LAYOUTS,
            &defaults.keyboard_layout,
        );
        changed |= reset_unknown(
            &mut self.taskbar_material_mode,
            TASKBAR_MATERIAL_MODES,
            &defaults.taskbar_material_mode,
        );
        changed |= reset_unknown(
            &mut self.colour_filter,
            COLOUR_FILTERS,
            &defaults.colour_filter,
        );
        changed |= reset_unknown(
            &mut self.zoom_follow_mode,
            ZOOM_FOLLOW_MODES,
            &defaults.zoom_follow_mode,
        );
        changed |= reset_unknown(
            &mut self.render_acceleration,
            RENDER_ACCELERATIONS,
            &defaults.render_acceleration,
        );
        changed |= reset_unknown(
            &mut self.render_backend,
            RENDER_BACKENDS,
            &defaults.render_backend,
        );
        changed |= reset_unknown(&mut self.decoration, DECORATIONS, &defaults.decoration);
        changed |= reset_unknown(
            &mut self.titlebar_button_style,
            TITLEBAR_BUTTON_STYLES,
            &defaults.titlebar_button_style,
        );
        clamp!(animation_speed, self.animation_speed.clamp(25, 200));
        clamp!(
            lock_background_blur_percent,
            self.lock_background_blur_percent.min(100)
        );
        clamp!(
            lock_background_dim_percent,
            self.lock_background_dim_percent.min(80)
        );
        clamp!(lock_timeout_minutes, self.lock_timeout_minutes.min(240));
        clamp!(
            screensaver_after_lock_minutes,
            self.screensaver_after_lock_minutes.min(60)
        );
        clamp!(
            screensaver_num_ribbons,
            self.screensaver_num_ribbons.clamp(1, 12)
        );
        clamp!(
            screensaver_ribbon_width_tenths,
            self.screensaver_ribbon_width_tenths.clamp(20, 280)
        );
        clamp!(
            screensaver_display_off_minutes,
            self.screensaver_display_off_minutes.min(240)
        );
        clamp!(
            idle_display_off_minutes,
            self.idle_display_off_minutes.min(240)
        );
        clamp!(idle_dim_minutes, self.idle_dim_minutes.min(240));
        clamp!(
            weather_refresh_minutes,
            self.weather_refresh_minutes.clamp(1, 60)
        );
        for scale in self.per_output_scale.values_mut() {
            let snapped = (*scale).clamp(100, 200);
            let clamped = snapped - (snapped - 100) % 5;
            if *scale != clamped {
                *scale = clamped;
                changed = true;
            }
        }
        changed
    }
    pub fn validate(&self) -> FlameResult<()> {
        validate_color(&self.taskbar_color, false, "taskbarColor")?;
        validate_color(&self.surface_color, false, "surfaceColor")?;
        validate_color(&self.surface_outline_color, false, "surfaceOutlineColor")?;
        validate_color(&self.window_outline_color, false, "windowOutlineColor")?;
        if self.window_outline_opacity > 100 {
            return invalid("windowOutlineOpacity must be 0..100");
        }
        if !(1..=4).contains(&self.window_outline_width) {
            return invalid("windowOutlineWidth must be 1..4");
        }
        if !(1..=4).contains(&self.surface_outline_width) {
            return invalid("surfaceOutlineWidth must be 1..4");
        }
        if self.surface_outline_opacity > 100 {
            return invalid("surfaceOutlineOpacity must be 0..100");
        }
        if self.surface_saturation_percent > 200 {
            return invalid("surfaceSaturationPercent must be 0..200");
        }
        if !(4..=100).contains(&self.glass_opacity_percent) {
            return invalid("glassOpacityPercent must be 4..100");
        }
        if self.glass_blur_px > 54 {
            return invalid("glassBlurPx must be 0..54");
        }
        if !TASKBAR_MATERIAL_MODES.contains(&self.taskbar_material_mode.as_str()) {
            return invalid("taskbarMaterialMode must be blur-only, inherit or custom-tint");
        }
        if self.taskbar_opacity_percent > 75 {
            return invalid("taskbarOpacityPercent must be 0..75");
        }
        validate_color(&self.taskbar_custom_tint, false, "taskbarCustomTint")?;
        validate_color(&self.accent, true, "accent")?;
        if self
            .wallpaper
            .chars()
            .any(|c| c == '\n' || c == '\r' || c == '\0')
        {
            return invalid("wallpaper path contains invalid control characters");
        }
        if self.desktop_selection_fill_opacity > 60 {
            return invalid("DesktopSelectionFillOpacity must be 0..60");
        }
        if !(50..=200).contains(&self.desktop_entry_scale_percent) {
            return invalid("DesktopEntryScalePercent must be 50..200");
        }
        if self.window_snap_preview_fill_opacity > 60 {
            return invalid("WindowSnapPreviewFillOpacity must be 0..60");
        }
        if !(-2..=4).contains(&self.font_size_offset) {
            return invalid("fontSizeOffset must be -2..4");
        }
        if self.taskbar_opacity > 100 {
            return invalid("taskbarOpacity must be 0..100");
        }
        validate_color(&self.dock_surface_color, false, "dock.surfaceColor")?;
        validate_color(
            &self.dock_surface_outline_color,
            false,
            "dock.surfaceOutlineColor",
        )?;
        if self.dock_surface_opacity > 100 || self.dock_surface_outline_opacity > 100 {
            return invalid("dock surface opacity values must be 0..100");
        }
        if self.dock_surface_blur_percent > 100 {
            return invalid("dock.surfaceBlurPercent must be 0..100");
        }
        if !(1..=4).contains(&self.dock_surface_outline_width) {
            return invalid("dock.surfaceOutlineWidth must be 1..4");
        }
        if !(24..=96).contains(&self.dock_icon_size) {
            return invalid("dock.iconSize must be 24..96");
        }
        if self.dock_pinned.len() > DOCK_PINNED_MAX
            || self.dock_pinned.iter().any(|id| !is_valid_dock_app_id(id))
        {
            return invalid("dock.pinned must hold at most 32 valid app ids");
        }
        if !(30..=80).contains(&self.taskbar_height) {
            return invalid("taskbarHeight must be 30..80");
        }
        if !(4..=64).contains(&self.edge_snap_threshold_px) {
            return invalid("edgeSnap.thresholdPx must be 4..64");
        }
        if self.window_margin > 32 {
            return invalid("windowMargin must be 0..32");
        }
        if self.taskbar_floating_margin > 32 {
            return invalid("taskbarFloatingMargin must be 0..32");
        }
        if self.taskbar_floating_radius > 24 {
            return invalid("taskbarFloatingRadius must be 0..24");
        }
        if self.taskbar_blur_percent > 100 {
            return invalid("taskbarBlurPercent must be 0..100");
        }
        if self.surface_opacity > 100 {
            return invalid("surfaceOpacity must be 0..100");
        }
        if self.surface_blur_percent > 100 {
            return invalid("surfaceBlurPercent must be 0..100");
        }
        if self.blue_light_filter > 100 {
            return invalid("blueLightFilter must be 0..100");
        }
        if !(1000..=6500).contains(&self.blue_light_temperature_k)
            || self.blue_light_temperature_k % 100 != 0
        {
            return invalid("blueLightTemperatureK must be 1000..6500 in steps of 100");
        }
        let minutes_per_day =
            u16::try_from(flamewm_api::blue_light::MINUTES_PER_DAY).unwrap_or(u16::MAX);
        if self.night_shift_start >= minutes_per_day {
            return invalid("nightShiftStart must be 0..1439");
        }
        if self.night_shift_end >= minutes_per_day {
            return invalid("nightShiftEnd must be 0..1439");
        }
        if !(100..=200).contains(&self.text_scale_percent) {
            return invalid("textScalePercent must be 100..200");
        }
        if !COLOUR_FILTERS.contains(&self.colour_filter.as_str()) {
            return invalid(
                "colourFilter must be none, grayscale, invert, protanopia, deuteranopia or tritanopia",
            );
        }
        if !ZOOM_FOLLOW_MODES.contains(&self.zoom_follow_mode.as_str()) {
            return invalid("zoomFollowMode must be proportional, centred or push");
        }
        if !matches!(self.cursor_size, 24 | 32 | 48 | 64) {
            return invalid("cursorSize must be 24, 32, 48 or 64");
        }
        if !(flamewm_api::settings::POINTER_SPEED_MIN..=flamewm_api::settings::POINTER_SPEED_MAX)
            .contains(&self.pointer_speed)
        {
            return invalid("pointerSpeed must be -100..100");
        }
        if !(flamewm_api::settings::POINTER_SCROLL_SPEED_MIN
            ..=flamewm_api::settings::POINTER_SCROLL_SPEED_MAX)
            .contains(&self.pointer_scroll_speed)
        {
            return invalid("pointerScrollSpeed must be 10..2000 percent");
        }
        if !(flamewm_api::settings::DOUBLE_CLICK_MS_MIN
            ..=flamewm_api::settings::DOUBLE_CLICK_MS_MAX)
            .contains(&self.pointer_double_click_ms)
        {
            return invalid("pointerDoubleClickMs must be 100..2000");
        }
        if !flamewm_api::settings::KEYBOARD_LAYOUTS.contains(&self.keyboard_layout.as_str()) {
            return invalid("keyboardLayout must be a supported xkb layout");
        }
        if !(flamewm_api::settings::KEYBOARD_REPEAT_DELAY_MS_MIN
            ..=flamewm_api::settings::KEYBOARD_REPEAT_DELAY_MS_MAX)
            .contains(&self.keyboard_repeat_delay_ms)
        {
            return invalid("keyboardRepeatDelayMs must be 100..5000");
        }
        if !(flamewm_api::settings::KEYBOARD_REPEAT_RATE_MIN
            ..=flamewm_api::settings::KEYBOARD_REPEAT_RATE_MAX)
            .contains(&self.keyboard_repeat_rate)
        {
            return invalid("keyboardRepeatRate must be 1..200");
        }
        if !flamewm_api::settings::APPEARANCE_STYLES.contains(&self.appearance_style.as_str()) {
            return invalid("appearanceStyle must be default or inir");
        }
        if self.surface_padding_px > flamewm_api::settings::SURFACE_PADDING_MAX_PX {
            return invalid("surfacePaddingPx must be 0..24");
        }
        if !(flamewm_api::settings::WIDGET_OPACITY_MIN_PERCENT
            ..=flamewm_api::settings::WIDGET_OPACITY_MAX_PERCENT)
            .contains(&self.widget_opacity_percent)
        {
            return invalid("widgetOpacityPercent must be 20..100");
        }
        if self.accent_opacity > 100 {
            return invalid("accentOpacity must be 0..100");
        }
        if !RENDER_ACCELERATIONS.contains(&self.render_acceleration.as_str()) {
            return invalid("renderAcceleration must be cpu or gpu");
        }
        if !RENDER_BACKENDS.contains(&self.render_backend.as_str()) {
            return invalid("renderBackend must be auto, cpu or opengl");
        }
        if !DECORATIONS.contains(&self.decoration.as_str()) {
            return invalid("decoration must be rounded or squared");
        }
        if !TITLEBAR_BUTTON_STYLES.contains(&self.titlebar_button_style.as_str()) {
            return invalid("titlebarButtonStyle must be circle or square");
        }
        if self.cursor_theme.len() > 64
            || self
                .cursor_theme
                .chars()
                .any(|c| c == '/' || c == '\\' || c.is_control())
        {
            return invalid("cursorTheme must be at most 64 characters without path separators");
        }
        if !(25..=200).contains(&self.animation_speed) {
            return invalid("animationSpeed must be 25..200");
        }
        validate_color(&self.wallpaper_color, false, "wallpaperColor")?;
        validate_color(&self.lock_background_color, false, "lockBackgroundColor")?;
        validate_lock_image_path(&self.lock_background_image, "lockBackgroundImage")?;
        validate_lock_image_path(&self.avatar_image, "avatarImage")?;
        validate_terminal_program(&self.default_terminal)?;
        if let Some(message) =
            flamewm_api::settings::assistant_api_key_error(&self.assistant_api_key)
        {
            return invalid(message);
        }
        if !matches!(self.weather_units.as_str(), "celsius" | "fahrenheit") {
            return invalid("weatherUnits must be celsius or fahrenheit");
        }
        if !(1..=60).contains(&self.weather_refresh_minutes) {
            return invalid("weatherRefreshMinutes must be 1..60");
        }
        if !self.auto_time_zone.is_empty() && !is_valid_time_zone_name(&self.auto_time_zone) {
            return invalid("autoTimeZone must be an IANA time zone name");
        }
        if self.lock_background_blur_percent > 100 {
            return invalid("lockBackgroundBlurPercent must be 0..100");
        }
        if self.lock_background_dim_percent > 80 {
            return invalid("lockBackgroundDimPercent must be 0..80");
        }
        if self.lock_timeout_minutes > 240 {
            return invalid("lockTimeoutMinutes must be 0..240");
        }
        if self.screensaver_after_lock_minutes > 60 {
            return invalid("screensaverAfterLockMinutes must be 0..60");
        }
        if !(1..=12).contains(&self.screensaver_num_ribbons) {
            return invalid("screensaverNumRibbons must be 1..12");
        }
        if !(20..=280).contains(&self.screensaver_ribbon_width_tenths) {
            return invalid("screensaverRibbonWidthTenths must be 20..280");
        }
        if self.screensaver_display_off_minutes > 240 {
            return invalid("screensaverDisplayOffMinutes must be 0..240");
        }
        for output in self.panel_edges.keys() {
            if !is_valid_output_id(output) {
                return invalid("panel.edge output id is invalid");
            }
        }
        for (output, scale) in &self.per_output_scale {
            if !is_valid_output_id(output) || output.len() > MAX_OUTPUT_ID_BYTES {
                return invalid("perOutputScale output id is invalid");
            }
            if !crate::scale::is_supported_scale(*scale) {
                return invalid("perOutputScale supports 100..=200 in 5% steps");
            }
        }
        for action in self.hotkeys.keys() {
            if !KNOWN_HOTKEYS.contains(&action.as_str()) {
                return invalid("unknown hotkey action id");
            }
        }
        for key in self.unknown_keys.keys() {
            if is_stable_key(key) && !is_unknown_hotkey_key(key) {
                return invalid("unknown key duplicates stable key");
            }
        }
        Ok(())
    }
}

/// A `hotkey.<action>` key whose action this build does not know. Parsing keeps it as an unknown
/// key so a save writes it back; a known action in `unknown_keys` is still a duplicate.
fn is_unknown_hotkey_key(key: &str) -> bool {
    key.strip_prefix("hotkey.")
        .is_some_and(|action| !KNOWN_HOTKEYS.contains(&action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_per_output_scale_key_is_rejected() {
        let mut settings = ProductSettings::default();
        let long = "x".repeat(MAX_OUTPUT_ID_BYTES + 1);
        settings.per_output_scale.insert(long, 100);
        assert!(settings.validate().is_err());
    }

    #[test]
    fn per_output_scale_key_at_the_cap_is_accepted() {
        let mut settings = ProductSettings::default();
        settings
            .per_output_scale
            .insert("x".repeat(MAX_OUTPUT_ID_BYTES), 100);
        assert!(settings.validate().is_ok());
    }

    /// Every member of each shared list passes `validate`; a stranger fails it, and the clamped
    /// parse's reset makes it pass again. Keeps the reset lists in step with `validate`.
    #[test]
    fn enum_lists_match_validate_and_strangers_reset_to_a_valid_default() {
        type Setter = fn(&mut ProductSettings, &str);
        let cases: &[(&[&str], Setter)] = &[
            (TASKBAR_MATERIAL_MODES, |s, v| {
                s.taskbar_material_mode = v.to_owned();
            }),
            (COLOUR_FILTERS, |s, v| s.colour_filter = v.to_owned()),
            (ZOOM_FOLLOW_MODES, |s, v| s.zoom_follow_mode = v.to_owned()),
            (RENDER_ACCELERATIONS, |s, v| {
                s.render_acceleration = v.to_owned();
            }),
            (RENDER_BACKENDS, |s, v| s.render_backend = v.to_owned()),
            (DECORATIONS, |s, v| s.decoration = v.to_owned()),
            (TITLEBAR_BUTTON_STYLES, |s, v| {
                s.titlebar_button_style = v.to_owned();
            }),
            (flamewm_api::settings::APPEARANCE_STYLES, |s, v| {
                s.appearance_style = v.to_owned();
            }),
            (flamewm_api::settings::KEYBOARD_LAYOUTS, |s, v| {
                s.keyboard_layout = v.to_owned();
            }),
        ];
        for (allowed, set) in cases {
            for value in *allowed {
                let mut settings = ProductSettings::default();
                set(&mut settings, value);
                assert!(settings.validate().is_ok(), "{value} must pass validate");
            }
            let mut stranger = ProductSettings::default();
            set(&mut stranger, "not-a-listed-value");
            assert!(
                stranger.validate().is_err(),
                "a stranger must fail validate"
            );
            assert!(stranger.clamp_ranges(), "the clamped path resets it");
            assert!(stranger.validate().is_ok(), "and the reset passes validate");
        }
    }

    #[test]
    fn key_repeat_bounds_are_enforced_at_both_edges() {
        let with = |delay: u16, rate: u16| ProductSettings {
            keyboard_repeat_delay_ms: delay,
            keyboard_repeat_rate: rate,
            ..ProductSettings::default()
        };
        assert!(with(100, 1).validate().is_ok());
        assert!(with(5000, 200).validate().is_ok());
        assert!(with(99, 25).validate().is_err());
        assert!(with(5001, 25).validate().is_err());
        assert!(with(600, 0).validate().is_err());
        assert!(with(600, 201).validate().is_err());
    }

    #[test]
    fn key_repeat_clamp_pins_out_of_range_values_to_the_bounds() {
        let mut low = ProductSettings {
            keyboard_repeat_delay_ms: 50,
            keyboard_repeat_rate: 0,
            ..ProductSettings::default()
        };
        assert!(low.clamp_ranges());
        assert_eq!(low.keyboard_repeat_delay_ms, 100);
        assert_eq!(low.keyboard_repeat_rate, 1);

        let mut high = ProductSettings {
            keyboard_repeat_delay_ms: 9000,
            keyboard_repeat_rate: 500,
            ..ProductSettings::default()
        };
        assert!(high.clamp_ranges());
        assert_eq!(high.keyboard_repeat_delay_ms, 5000);
        assert_eq!(high.keyboard_repeat_rate, 200);
        assert!(high.validate().is_ok());
    }

    #[test]
    fn key_repeat_text_round_trips_through_the_stable_row() {
        let delay = super::super::stable::stable_setting("keyboardRepeatDelayMs")
            .expect("keyboardRepeatDelayMs has a stable row");
        let rate = super::super::stable::stable_setting("keyboardRepeatRate")
            .expect("keyboardRepeatRate has a stable row");
        let mut settings = ProductSettings::default();
        (delay.parse)(&mut settings, "700", "keyboardRepeatDelayMs").expect("700 parses");
        (rate.parse)(&mut settings, "30", "keyboardRepeatRate").expect("30 parses");
        assert_eq!(settings.keyboard_repeat_delay_ms, 700);
        assert_eq!(settings.keyboard_repeat_rate, 30);
        assert_eq!(
            (delay.get)(&settings),
            flamewm_api::settings::SettingValue::Integer(700)
        );
        assert_eq!(
            (rate.get)(&settings),
            flamewm_api::settings::SettingValue::Integer(30)
        );
        assert!((delay.parse)(&mut settings, "70000", "keyboardRepeatDelayMs").is_err());
        assert!((rate.parse)(&mut settings, "fast", "keyboardRepeatRate").is_err());

        let zoom = super::super::stable::stable_setting("zoomLevel").expect("zoomLevel row");
        (zoom.parse)(&mut settings, "2.5", "zoomLevel").expect("2.5 parses");
        assert!((settings.zoom_level - 2.5).abs() < f64::EPSILON);
        assert_eq!(
            (zoom.get)(&settings),
            flamewm_api::settings::SettingValue::Text("2.5".to_owned())
        );
    }
}
