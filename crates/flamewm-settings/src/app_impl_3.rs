//! Split from `lib.rs` (`app_impl_3`); see crate docs.

use super::*;
use std::fmt::Write as _;

/// The palette grid's ids and colours never change: build them once instead of formatting and
/// re-parsing 78 hex colours on every settle (the picker projects on every input event).
fn picker_palette() -> Result<&'static [(String, UiColor)], String> {
    static PALETTE: OnceLock<Result<Vec<(String, UiColor)>, String>> = OnceLock::new();
    let palette = PALETTE.get_or_init(|| {
        let mut cells = Vec::with_capacity(PICKER_HUES * PICKER_SHADES + PICKER_GREYS);
        for hue in 0..PICKER_HUES {
            for shade in 0..PICKER_SHADES {
                cells.push((
                    format!("color-picker-grid-{hue}-{shade}"),
                    solid_color(&picker_grid_color(hue, shade))?,
                ));
            }
        }
        for step in 0..PICKER_GREYS {
            cells.push((
                format!("color-picker-grid-grey-{step}"),
                solid_color(&picker_grey(step))?,
            ));
        }
        Ok(cells)
    });
    palette.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Nav row index of the visible page: the six Appearance tabs first, then the rest.
    pub(crate) fn nav_index(&self) -> usize {
        match self.client.ui().page {
            SettingsPage::Appearance => self.appearance_tab as usize,
            SettingsPage::Desktop => 6,
            SettingsPage::Taskbar => 7,
            SettingsPage::Dock => 8,
            SettingsPage::Displays => 9,
            SettingsPage::Mouse => 10,
            SettingsPage::Fonts => 11,
            SettingsPage::Accessibility => 12,
            SettingsPage::Hotkeys => 13,
            SettingsPage::Startup => 14,
            SettingsPage::Defaults => 15,
            SettingsPage::Assistant => 16,
            SettingsPage::Usage => 17,
            SettingsPage::Performance => 18,
            SettingsPage::About => 19,
        }
    }

    /// Projects the Startup page rows from the live XDG autostart entries.
    pub(crate) fn sync_startup(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        // One facade read covers rows and the picker candidates, memoized until its XDG stamp
        // moves: this page resyncs on every input event, so a repaint must not re-read files,
        // re-parse the environment or re-join the watched XDG paths.
        let view = self.xdg_cache.borrow_mut().startup();
        let entries = &view.rows;
        document.visible("startup-empty", entries.is_empty())?;
        for slot in 0..crate::startup_page::SLOTS {
            let entry = entries.get(slot);
            document.visible(&format!("startup-row-{slot}"), entry.is_some())?;
            if let Some(entry) = entry {
                document.text(
                    &format!("startup-name-{slot}"),
                    crate::startup_page::display_name(entry),
                )?;
                document.text(
                    &format!("startup-toggle-{slot}"),
                    if entry.enabled { "On" } else { "Off" }.to_owned(),
                )?;
                document.text(
                    &format!("startup-delay-{slot}"),
                    crate::startup_page::delay_text(entry),
                )?;
            }
        }
        let overflow = crate::startup_page::overflow_note(entries.len());
        document.visible("startup-overflow", overflow.is_some())?;
        document.text("startup-overflow-note", overflow.unwrap_or_default())?;
        self.sync_startup_extras(document, &view.candidates)
    }

    /// Projects the current default handler name for each Default Applications row.
    pub(crate) fn sync_defaults(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let labels = self.xdg_cache.borrow_mut().defaults();
        // Reuse one id buffer and borrow each label: a repaint formats no per-row String.
        let mut id = String::new();
        for (slot, value) in labels.iter().enumerate() {
            id.clear();
            let _ = write!(id, "defaults-value-{slot}");
            document.text_ref(&id, value)?;
        }
        Ok(())
    }

    /// Draws the canvas: one node per output, positioned in the bounded canvas, with the
    /// selected output ringed and the snap target tinted while a drag is attached.
    pub(crate) fn sync_display_canvas(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let canvas = self.canvas_source().filter(|c| c.outputs().len() >= 2);
        document.visible("display-canvas", canvas.is_some())?;
        let accent = self.accent()?;
        let subtle = UiColor {
            r: 255,
            g: 255,
            b: 255,
            a: 0x1a,
        };
        // Reuse one id buffer for the whole node table instead of formatting each id per repaint.
        let mut id = String::new();
        for index in 0..display_canvas::CANVAS_NODES {
            id.clear();
            let _ = write!(id, "display-canvas-node-{index}");
            let Some(canvas) = canvas.as_ref().filter(|c| index < c.outputs().len()) else {
                document.visible(&id, false)?;
                continue;
            };
            document.visible(&id, true)?;
            let (left, top, width, height) = canvas.node_px(index);
            document.position(&id, left, top)?;
            document.size(&id, width, height)?;
            let output = &canvas.outputs()[index];
            let rect = output.rect;
            document.text_ref(&id, &output.connector)?;
            document.attribute(
                &id,
                "aria-label",
                &format!(
                    "{}, {} by {}, at {}, {}",
                    output.connector, rect.width, rect.height, rect.x, rect.y
                ),
            )?;
            let selected = index == canvas.selected_index();
            document.attribute(&id, "aria-pressed", if selected { "true" } else { "false" })?;
            document.border(&id, if selected { accent } else { subtle })?;
            if self.canvas_snap == Some(index) {
                document.background(
                    &id,
                    UiColor {
                        r: accent.r,
                        g: accent.g,
                        b: accent.b,
                        a: 0x40,
                    },
                )?;
            } else {
                document.background_clear(&id)?;
            }
        }
        let status = canvas
            .as_ref()
            .map_or_else(String::new, display_canvas::CanvasLayout::status);
        let text = match self.canvas_hint.as_deref() {
            Some(hint) if !status.is_empty() => format!("{status}. {hint}"),
            _ => status,
        };
        document.text("display-canvas-status", text)
    }

    /// The selected output's connector when its brightness is software-controlled. A panel answers
    /// `None`: its backlight belongs to the panel path, not this slider.
    pub(crate) fn selected_brightness_connector(&self) -> Option<String> {
        self.selected_display()
            .map(|output| output.connector.clone())
            .filter(|connector| !flamewm_api::output_brightness::is_panel_connector(connector))
    }

    /// Brightness slider of the selected external output. The preview wins during a drag; otherwise
    /// the WM's last published level shows. Without a target the slider reads as disabled.
    pub(crate) fn sync_display_brightness(
        &self,
        document: &mut impl UiDocumentAccess,
        preview: Option<u8>,
    ) -> Result<(), String> {
        let value = preview.or_else(|| {
            self.selected_brightness_connector()
                .and_then(|connector| self.client.output_brightness_percent(&connector))
        });
        let Some(value) = value else {
            document.text("display-brightness-value", "\u{200b}".to_owned())?;
            document.attribute("display-brightness-track", "aria-disabled", "true")?;
            document.attribute(
                "display-brightness-track",
                "aria-valuetext",
                "No external display selected",
            )?;
            document.size(
                "display-brightness-fill",
                0.0,
                GLASS_SLIDER_TRACK_HEIGHT as f32,
            )?;
            return document.position("display-brightness-thumb", 0.0, DISPLAY_SCALE_THUMB_TOP);
        };
        document.text("display-brightness-value", format!("{value}%"))?;
        document.attribute("display-brightness-track", "aria-disabled", "false")?;
        document.attribute(
            "display-brightness-track",
            "aria-valuenow",
            &value.to_string(),
        )?;
        document.attribute(
            "display-brightness-track",
            "aria-valuetext",
            &format!("{value}%"),
        )?;
        let floor = flamewm_api::output_brightness::BRIGHTNESS_FLOOR_PERCENT;
        let ratio = f32::from(value.clamp(floor, 100) - floor) / f32::from(100 - floor);
        let thumb = ratio * GLASS_SLIDER_TRAVEL as f32;
        document.size(
            "display-brightness-fill",
            thumb + (GLASS_SLIDER_THUMB / 2.0) as f32,
            GLASS_SLIDER_TRACK_HEIGHT as f32,
        )?;
        document.position("display-brightness-thumb", thumb, DISPLAY_SCALE_THUMB_TOP)
    }

    pub(crate) fn sync_display_scale(
        &self,
        document: &mut impl UiDocumentAccess,
        preview: Option<u16>,
    ) -> Result<(), String> {
        let value = preview.or_else(|| {
            self.selected_display()
                .map(|output| output.shell_scale_percent)
        });
        // No selected output: the pill must not claim a scale the slider cannot change.
        let Some(value) = value else {
            document.text("display-scale-value", "\u{200b}".to_owned())?;
            document.attribute("display-scale-track", "aria-disabled", "true")?;
            document.attribute(
                "display-scale-track",
                "aria-valuetext",
                "No display selected",
            )?;
            document.size("display-scale-fill", 0.0, GLASS_SLIDER_TRACK_HEIGHT as f32)?;
            return document.position("display-scale-thumb", 0.0, DISPLAY_SCALE_THUMB_TOP);
        };
        document.text("display-scale-value", format!("{value}%"))?;
        document.attribute("display-scale-track", "aria-disabled", "false")?;
        document.attribute("display-scale-track", "aria-valuenow", &value.to_string())?;
        document.attribute(
            "display-scale-track",
            "aria-valuetext",
            &format!("{value}%"),
        )?;
        let ratio =
            f32::from(value.clamp(DISPLAY_SCALE_MIN, DISPLAY_SCALE_MAX) - DISPLAY_SCALE_MIN)
                / f32::from(DISPLAY_SCALE_MAX - DISPLAY_SCALE_MIN);
        let thumb = ratio * GLASS_SLIDER_TRAVEL as f32;
        document.size(
            "display-scale-fill",
            thumb + (GLASS_SLIDER_THUMB / 2.0) as f32,
            GLASS_SLIDER_TRACK_HEIGHT as f32,
        )?;
        document.position("display-scale-thumb", thumb, DISPLAY_SCALE_THUMB_TOP)
    }

    pub(crate) fn sync_appearance(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // Colour rows read the settings snapshot; the picker and slider rows below read UI state.
        self.keyed_section(
            "color-rows",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_color_rows(document),
        )?;
        self.sync_color_picker(document)?;
        self.sync_glass_rows(document)?;
        if let Ok(value) = self.percent_setting("surfaceSaturationPercent") {
            document.text("surface-saturation-value", format!("{value}%"))?;
        }
        self.sync_animation_speed(document)?;
        Ok(())
    }

    /// Projects only the animation-speed value pill, fill and thumb. The speed drag calls this on
    /// every pointer motion instead of settling every page for a value no other node shows.
    pub(crate) fn sync_animation_speed(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let speed = self
            .drag_value("animationSpeed")
            .or_else(|| self.integer_setting("animationSpeed").ok())
            .unwrap_or(ANIMATION_SPEED_DEFAULT);
        document.text(
            "animation-speed-value",
            format!("{:.2}x", speed as f64 / 100.0),
        )?;
        let span = (ANIMATION_SPEED_MAX - ANIMATION_SPEED_MIN) as f64;
        // Stored speeds are not range-checked here: saturate so an out-of-range value cannot overflow.
        let ratio = (speed.saturating_sub(ANIMATION_SPEED_MIN) as f64 / span).clamp(0.0, 1.0);
        let fill = ratio * ANIMATION_SPEED_TRACK_TRAVEL;
        let fill_width = (fill + ANIMATION_SPEED_THUMB / 2.0).min(ANIMATION_SPEED_TRACK_WIDTH);
        document.size(
            "animation-speed-fill",
            fill_width as f32,
            GLASS_SLIDER_TRACK_HEIGHT as f32,
        )?;
        document.position(
            "animation-speed-thumb",
            fill as f32,
            GLASS_SLIDER_THUMB_TOP as f32,
        )
    }

    /// Projects one setting slider's value pill, fill, thumb and accessibility value. A drag calls
    /// this per pointer sample, so it touches only the row being dragged.
    pub(crate) fn sync_glass_slider(
        &self,
        document: &mut impl UiDocumentAccess,
        slider: &GlassSlider,
        value: i64,
    ) -> Result<(), String> {
        project_slider(
            document,
            slider.slug,
            slider.minimum,
            slider.maximum,
            slider.unit,
            value,
        )
    }

    /// Projects setting sliders, taskbar material segments and the twins that show
    /// the unavailable state (inherit mode hides the opacity slider, blur-only and inherit hide the tint).
    pub(crate) fn sync_glass_rows(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let accent = self.accent()?;
        for slider in &GLASS_SLIDERS {
            let Some(value) = self
                .drag_value(slider.key)
                .or_else(|| self.number_setting(slider.key))
            else {
                continue;
            };
            self.sync_glass_slider(document, slider, value)?;
        }
        for slider in &INTEGER_SLIDERS {
            if let Some(value) = self
                .drag_value(slider.key)
                .or_else(|| self.number_setting(slider.key))
            {
                project_slider(
                    document,
                    slider.slug,
                    slider.minimum,
                    slider.maximum,
                    slider.unit,
                    value,
                )?;
            }
        }
        let mode = self
            .text_setting("taskbarMaterialMode")
            .unwrap_or_else(|_| "inherit".to_owned());
        highlight_options(
            document,
            Some(mode.as_str()),
            &[
                ("blur-only", "taskbar-material-blur-only"),
                ("inherit", "taskbar-material-inherit"),
                ("custom-tint", "taskbar-material-custom-tint"),
            ],
            accent,
        )?;
        let inherits = mode == "inherit";
        document.visible("taskbar-opacity-row", !inherits)?;
        document.visible("taskbar-opacity-live", !inherits)?;
        let custom = mode == "custom-tint";
        document.visible("taskbar-tint-row", custom)?;
        document.visible("taskbar-tint-live", custom)?;
        Ok(())
    }

    /// Highlights the option matching the authoritative `key` setting; an unset key leaves the row alone.
    pub(crate) fn sync_option_setting(
        &self,
        document: &mut impl UiDocumentAccess,
        key: &str,
        options: &[(&str, &str)],
    ) -> Result<(), String> {
        let Ok(current) = self.text_setting(key) else {
            return Ok(());
        };
        let accent = self.accent()?;
        highlight_options(document, Some(&current), options, accent)
    }

    /// Highlights the preset that matches each surface setting, and shows each
    /// setting's current colour on its wheel circle.
    pub(crate) fn sync_color_rows(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let outlines = self.bool_setting("outlines");
        for row in [
            "outline-color-row",
            "outline-opacity-row",
            "surface-outline-width-row",
            "custom-window-outline-row",
        ] {
            document.visible(row, outlines)?;
        }
        // Each progressive-disclosure body shows only while its switch is on (members keep their
        // stored values while hidden). The window outline body also needs the outline master on.
        for (group, _, body) in SWITCH_BODIES {
            let parent = *group != "outline" || outlines;
            document.visible(body, parent && self.group_custom(group))?;
        }
        // The screensaver page shows only what the chosen mode uses.
        let saver = self.bool_setting("screensaverEnabled");
        let ribbons = saver && self.text_setting("screensaverMode").as_deref() == Ok("ribbons");
        document.visible("screensaver-custom-body", saver)?;
        document.visible("screensaver-ribbons-rows", ribbons)?;
        document.visible("screensaver-ribbons-card", ribbons)?;
        for (target, key) in COLOR_TARGETS {
            let Ok(value) = self.text_setting(key) else {
                continue;
            };
            let current = solid_color(&value)?;
            document.background(&format!("color-{target}-current"), current)?;
            if target == "accent" {
                let name = crate::nodes::kde_accent_name(current.r, current.g, current.b);
                document.text("color-accent-name", name.to_owned())?;
                continue;
            }
            for (index, preset) in SURFACE_PRESETS.iter().enumerate() {
                document.background(
                    &format!("color-{target}-preset-{index}"),
                    solid_color(preset)?,
                )?;
                document.visible(
                    &format!("color-{target}-selected-{index}"),
                    preset.eq_ignore_ascii_case(&value),
                )?;
            }
        }
        Ok(())
    }

    /// Projects the shared picker panel: open state, the hex buffer with its focus
    /// caret, the preview, the inline error and the palette cells.
    pub(crate) fn sync_color_picker(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        for (id, color) in picker_palette()? {
            document.background(id, *color)?;
        }
        let Some(picker) = self.color_picker.as_ref() else {
            document.visible("color-picker", false)?;
            return Ok(());
        };
        document.visible("color-picker", true)?;
        let caret = if picker.focused { "|" } else { "" };
        let hex = if picker.buffer.is_empty() {
            "#RRGGBB".to_owned()
        } else {
            format!("{}{caret}", picker.buffer)
        };
        document.text("color-picker-hex", hex)?;
        let shown = parse_hex_color(&picker.buffer)
            .ok()
            .or_else(|| self.text_setting(picker.key).ok())
            .unwrap_or_else(|| SURFACE_PRESETS[0].to_owned());
        document.background("color-picker-preview", solid_color(&shown)?)?;
        optional_text(
            document,
            "color-picker-error",
            picker
                .error
                .clone()
                .unwrap_or_else(|| "\u{200b}".to_owned()),
        );
        Ok(())
    }

    /// Highlights, in each animation style row, the segment whose value matches the stored style.
    pub(crate) fn sync_animation_styles(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let accent = self.accent()?;
        for (key, values) in ANIMATION_STYLE_ROWS {
            let Ok(current) = self.text_setting(key) else {
                continue;
            };
            for value in values {
                let id = animation_style_node(key, value);
                highlight_segment(document, &id, current == *value, accent)?;
            }
        }
        Ok(())
    }

    /// Projects the lock-screen background path (or `None`) and highlights the clock and timeout segments.
    pub(crate) fn sync_lock_screen(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if let Ok(mode) = self.text_setting("lockBackgroundMode") {
            let label = match mode.as_str() {
                "solid" => "Solid colour".to_owned(),
                "custom" => self.text_setting("lockBackgroundImage").unwrap_or_default(),
                _ => "Built-in".to_owned(),
            };
            document.text("lock-background-image-value", label)?;
        }
        if let Ok(path) = self.text_setting("avatarImage") {
            document.text("avatar-value", avatar_label(&path))?;
        }
        let accent = self.accent()?;
        let clock = self.text_setting("lockClockFormat").ok();
        highlight_options(
            document,
            clock.as_deref(),
            &[("24h", "lock-clock-24h"), ("12h", "lock-clock-12h")],
            accent,
        )?;
        let timeout = self.integer_setting("lockTimeoutMinutes").ok();
        for minutes in LOCK_TIMEOUT_CHOICES {
            let id = format!("lock-timeout-{minutes}");
            highlight_segment(document, &id, timeout == Some(minutes), accent)?;
        }
        Ok(())
    }

    /// Highlights the segment rows (taskbar layout, clock, cursor size, screensaver mode) and shows
    /// the floating-only taskbar steppers only while `taskbarStyle` is `floating`.
    pub(crate) fn sync_segment_rows(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let accent = self.accent()?;
        let night_mode = self.text_setting("nightShiftMode").ok();
        highlight_options(
            document,
            night_mode.as_deref(),
            &[
                ("manual", "night-shift-mode-manual"),
                ("sunset", "night-shift-mode-sunset"),
            ],
            accent,
        )?;
        let fullscreen = self.text_setting("fullscreenScaling").ok();
        highlight_options(
            document,
            fullscreen.as_deref(),
            &[
                ("stretch", "fullscreen-scaling-stretch"),
                ("fit", "fullscreen-scaling-fit"),
                ("integer", "fullscreen-scaling-integer"),
            ],
            accent,
        )?;
        let style = self.text_setting("taskbarStyle").ok();
        highlight_options(
            document,
            style.as_deref(),
            &[
                ("classic", "taskbar-style-classic"),
                ("floating", "taskbar-style-floating"),
            ],
            accent,
        )?;
        let floating = style.as_deref() == Some("floating");
        document.visible("taskbar-floating-margin-row", floating)?;
        document.visible("taskbar-floating-radius-row", floating)?;
        let fill = self.text_setting("taskbar.fill").ok();
        highlight_options(
            document,
            fill.as_deref(),
            &[
                ("solid", "taskbar-fill-solid"),
                ("gradient", "taskbar-fill-gradient"),
            ],
            accent,
        )?;
        document.visible(
            "taskbar-gradient-edge-row",
            fill.as_deref() == Some("gradient"),
        )?;
        let edge = self.text_setting("taskbar.gradientEdge").ok();
        highlight_options(
            document,
            edge.as_deref(),
            &[
                ("auto", "taskbar-gradient-edge-auto"),
                ("top", "taskbar-gradient-edge-top"),
                ("bottom", "taskbar-gradient-edge-bottom"),
                ("left", "taskbar-gradient-edge-left"),
                ("right", "taskbar-gradient-edge-right"),
            ],
            accent,
        )?;
        let position = self.text_setting("dock.position").ok();
        highlight_options(
            document,
            position.as_deref(),
            &[
                ("bottom", "dock-position-bottom"),
                ("left", "dock-position-left"),
                ("right", "dock-position-right"),
                ("top", "dock-position-top"),
            ],
            accent,
        )?;
        if let Ok(size) = self.integer_setting("dock.iconSize") {
            document.text("dock-icon-size-value", format!("{size} px"))?;
        }
        highlight_options(
            document,
            self.text_setting("dock.cornerStyle").ok().as_deref(),
            &[
                ("rounded", "dock-corner-rounded"),
                ("squared", "dock-corner-squared"),
            ],
            accent,
        )?;
        let dock = crate::dock_page::dock_rows(
            self.bool_setting("dock.enabled"),
            self.bool_setting("dock.autoHide"),
            self.bool_setting("dock.surfaceCustom"),
        );
        document.visible("dock-options", dock.options)?;
        document.visible("dock-reserve-row", dock.reserve_space)?;
        document.visible("dock-surface-body", dock.surface_controls)?;
        let pinned = self.text_setting("dock.pinned").unwrap_or_default();
        let count = pinned.split(',').filter(|id| !id.trim().is_empty()).count();
        document.text("dock-pinned-value", format!("{count} pinned"))?;
        let clock = self.text_setting("taskbarClockFormat").ok();
        highlight_options(
            document,
            clock.as_deref(),
            &[("24h", "taskbar-clock-24h"), ("12h", "taskbar-clock-12h")],
            accent,
        )?;
        let appearance = self.text_setting("appearance").ok();
        highlight_options(
            document,
            appearance.as_deref(),
            &[
                ("dark", "appearance-apps-dark"),
                ("light", "appearance-apps-light"),
            ],
            accent,
        )?;
        let size = self.integer_setting("cursorSize").ok();
        for value in CURSOR_SIZE_CHOICES {
            highlight_segment(
                document,
                &format!("cursor-size-{value}"),
                size == Some(value),
                accent,
            )?;
        }
        // Flat and Adaptive are two explicit segments; `pointerRawInput` true is Flat.
        let flat = self.bool_setting("pointerRawInput");
        highlight_segment(document, "pointer-accel-flat", flat, accent)?;
        highlight_segment(document, "pointer-accel-adaptive", !flat, accent)?;
        // libinput scales wheel scrolling only in the Wayland compositor; X11 has no equivalent
        // property, so the row is hidden there rather than offering a value that does nothing.
        document.visible(
            "pointer-scroll-row",
            flamewm_session_core::is_wayland_session(),
        )?;
        let double_click = self.integer_setting("pointerDoubleClickMs").ok();
        for value in flamewm_api::settings::DOUBLE_CLICK_MS_CHOICES {
            highlight_segment(
                document,
                &format!("pointer-double-click-{value}"),
                double_click == Some(i64::from(value)),
                accent,
            )?;
        }
        let layout = self.text_setting("keyboardLayout").ok();
        for value in flamewm_api::settings::KEYBOARD_LAYOUT_CHOICES {
            highlight_segment(
                document,
                &format!("keyboard-layout-{value}"),
                layout.as_deref() == Some(value),
                accent,
            )?;
        }
        let mode = self.text_setting("screensaverMode").ok();
        highlight_options(
            document,
            mode.as_deref(),
            &[
                ("ribbons", "screensaver-mode-ribbons"),
                ("off", "screensaver-mode-off"),
            ],
            accent,
        )?;
        Ok(())
    }

    /// Settings-only switch rows: each toggle's on/off twins, the animation sub-rows and the
    /// `SETTING_TWINS` pairs. Inputs: the settings snapshot only (keyed by the caller).
    pub(crate) fn sync_setting_toggles(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        for (key, on_id, off_id) in [
            (
                "adaptivePriorityEnabled",
                "adaptive-priority-on",
                "adaptive-priority-off",
            ),
            (
                "gameModeQuotasEnabled",
                "hard-cpu-quota-on",
                "hard-cpu-quota-off",
            ),
            (
                "stickyNotesEnabled",
                "sticky-toggle-on",
                "sticky-toggle-off",
            ),
            ("fontBold", "font-toggle-on", "font-toggle-off"),
            (
                "textShadow",
                "font-shadow-toggle-on",
                "font-shadow-toggle-off",
            ),
            (
                "highContrast",
                "a11y-high-contrast-on",
                "a11y-high-contrast-off",
            ),
            (
                "reducedMotion",
                "a11y-reduced-motion-on",
                "a11y-reduced-motion-off",
            ),
            ("stickyKeys", "a11y-sticky-keys-on", "a11y-sticky-keys-off"),
            (
                "shakeToLocate",
                "a11y-shake-locate-on",
                "a11y-shake-locate-off",
            ),
            ("animationsEnabled", "anim-global-on", "anim-global-off"),
            ("startAnimationEnabled", "anim-start-on", "anim-start-off"),
            (
                "windowOpenAnimationEnabled",
                "anim-window-on",
                "anim-window-off",
            ),
            (
                "minimizeAnimationEnabled",
                "anim-minimize-on",
                "anim-minimize-off",
            ),
            (
                "maximizeAnimationEnabled",
                "anim-maximize-on",
                "anim-maximize-off",
            ),
            ("lockShowDate", "lock-date-on", "lock-date-off"),
            ("lockShowUsername", "lock-username-on", "lock-username-off"),
            (
                "organizeDownloads",
                "downloads-organize-on",
                "downloads-organize-off",
            ),
            (
                "taskbarShowSeconds",
                "taskbar-seconds-on",
                "taskbar-seconds-off",
            ),
            ("taskbarShowDate", "taskbar-date-on", "taskbar-date-off"),
            ("snapPreviewEnabled", "snap-preview-on", "snap-preview-off"),
            (
                "reduceTransparency",
                "reduce-transparency-on",
                "reduce-transparency-off",
            ),
            (
                "showContentWhileDragging",
                "show-content-on",
                "show-content-off",
            ),
            ("focusFollowsMouse", "focus-mouse-on", "focus-mouse-off"),
            (
                "showAllProgramsByDefault",
                "start-all-programs-on",
                "start-all-programs-off",
            ),
        ] {
            let enabled = self.setting_value(key).and_then(|value| match value {
                SettingValue::Boolean(value) => Some(*value),
                _ => None,
            });
            let checked = enabled == Some(true);
            document.visible(on_id, checked)?;
            document.visible(off_id, enabled == Some(false))?;
            // The visible twin reports the live state; the off twin keeps its static aria-checked="false".
            document.attribute(on_id, "aria-checked", &checked.to_string())?;
        }
        let animations_enabled = !matches!(
            self.setting_value("animationsEnabled"),
            Some(SettingValue::Boolean(false))
        );
        for id in [
            "animation-speed-setting",
            "animation-start-settings",
            "animation-window-settings",
            "animation-minmax-settings",
        ] {
            document.visible(id, animations_enabled)?;
        }
        for (key, on_id, off_id, default) in SETTING_TWINS {
            let enabled = match self.setting_value(key) {
                Some(SettingValue::Boolean(value)) => *value,
                _ => *default,
            };
            document.visible(on_id, enabled)?;
            document.visible(off_id, !enabled)?;
        }
        Ok(())
    }

    /// Applies the stored `fontFamily` to the document (a blank family falls back to the default).
    /// Inputs: the settings snapshot only (keyed by the caller).
    pub(crate) fn sync_font_family(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if let Some(SettingValue::Text(family)) = self.setting_value("fontFamily") {
            // A blank family would fail the whole page; the default keeps Settings drawing.
            let family = if family.trim().is_empty() {
                installed_fonts::DEFAULT_FAMILY.to_owned()
            } else {
                family.clone()
            };
            document.font_family(family)?;
        }
        Ok(())
    }

    pub(crate) fn sync_error(&self, document: &mut impl UiDocumentAccess) {
        optional_text(document, ERROR_NODE, self.error.clone().unwrap_or_default());
    }

    /// Names the output the Taskbar page configures and lists the outputs it can switch to.
    /// The selection is the shared `selected_output` authority.
    pub(crate) fn sync_taskbar_outputs(&self, document: &mut impl UiDocumentAccess) {
        let title = match self.selected_display() {
            Some(output) => format!("Configuring output: {}", output.connector),
            None => "No output selected".to_owned(),
        };
        optional_text(document, "taskbar-output-title", title);
        // One visual-order sort feeds every slot; a per-slot lookup would sort each time.
        let order = self.ordered_output_indices();
        let mut id = String::new();
        for slot in 0..OUTPUT_PAGE_SLOTS {
            id.clear();
            let _ = write!(id, "taskbar-output-{slot}");
            match self.output_page_slot_in(&order, slot) {
                Some(output) => {
                    let selected = self.client.ui().selected_output.as_ref() == Some(&output.id);
                    let label = if selected {
                        format!("{} (selected)", output.connector)
                    } else {
                        output.connector.clone()
                    };
                    optional_visible(document, &id, true);
                    optional_text(document, &id, label);
                }
                None => optional_visible(document, &id, false),
            }
        }
        let _ = project_pager(
            document,
            &TASKBAR_OUTPUT_PAGER,
            self.pages.output_page,
            page_count(self.output_count(), OUTPUT_PAGE_SLOTS),
            page_label(
                self.pages.output_page,
                OUTPUT_PAGE_SLOTS,
                self.output_count(),
            ),
        );
    }

    /// Projects each curated row's authoritative binding, or the active capture prompt.
    pub(crate) fn sync_hotkeys(&self, document: &mut impl UiDocumentAccess) {
        let capturing = if self.hotkey_armed {
            self.client
                .ui()
                .hotkey_capture
                .as_ref()
                .map(|capture| capture.action.clone())
        } else {
            None
        };
        for row in &HOTKEY_ROWS {
            if capturing.as_deref() == Some(row.action) {
                optional_text(document, row.node, "Press a key...".to_owned());
                continue;
            }
            let Some(snapshot) = self.client.shortcuts() else {
                continue;
            };
            let Some(flamewm_api::shortcuts::KeyBinding(binding)) =
                snapshot.bindings.get(row.action)
            else {
                continue;
            };
            let text = binding
                .as_deref()
                .filter(|value| !value.is_empty())
                .unwrap_or("Not assigned")
                .to_owned();
            optional_text(document, row.node, text);
        }
    }

    /// Projects the resolution and refresh-rate steppers of the selected output. A stepper hides
    /// the arrow that has no neighbour, so no visible control does nothing.
    fn sync_display_steps(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let (resolution, refresh) = match self.selected_display() {
            Some(output) => (
                crate::display_steps::resolution_view(&output.modes, output.current_mode),
                crate::display_steps::refresh_view(&output.modes, output.current_mode),
            ),
            None => (
                crate::display_steps::StepView::blank(),
                crate::display_steps::StepView::blank(),
            ),
        };
        project_pager(
            document,
            &RESOLUTION_PAGER,
            resolution.index,
            resolution.count,
            resolution.label,
        )?;
        project_pager(
            document,
            &REFRESH_PAGER,
            refresh.index,
            refresh.count,
            refresh.label,
        )
    }

    /// Projects the selected output's mode slots, overflow count and the
    /// Keep/Revert confirmation row from the authoritative display snapshot.
    pub(crate) fn sync_display_modes(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.sync_display_steps(document)?;
        let slots = self.client.display_mode_page(self.pages.mode_page);
        let current = self.selected_display().map(|output| output.current_mode);
        for slot in 0..DISPLAY_MODE_SLOTS {
            let id = format!("display-mode-slot-{slot}");
            match slots.get(slot) {
                Some(mode) => {
                    document.visible(&id, true)?;
                    document.text(&id, display_mode_label(mode, current == Some(mode.id)))?;
                }
                None => document.visible(&id, false)?,
            }
        }
        let total = self.client.display_mode_count();
        let pages = page_count(total, DISPLAY_MODE_SLOTS);
        project_pager(
            document,
            &MODE_PAGER,
            self.pages.mode_page,
            pages,
            page_label(self.pages.mode_page, DISPLAY_MODE_SLOTS, total),
        )?;
        let note = if total == 0 {
            "This output reports no selectable modes".to_owned()
        } else {
            "\u{200b}".to_owned()
        };
        document.visible("display-mode-overflow", total == 0)?;
        document.text("display-mode-overflow", note)?;
        self.sync_keep_dialog(document)
    }

    /// Shows provider settings only while AI usage is enabled and highlights the refresh interval.
    pub(crate) fn sync_usage(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let enabled = !matches!(
            self.setting_value("usage.enabled"),
            Some(SettingValue::Boolean(false))
        );
        document.visible("usage-provider-settings", enabled)?;
        let accent = self.accent()?;
        let seconds = self
            .client
            .settings()
            .and_then(|snapshot| {
                flamewm_api::settings::integer_value(snapshot, "usage.refreshSeconds")
            })
            .unwrap_or(300)
            .to_string();
        highlight_options(
            document,
            Some(&seconds),
            &[
                ("60", "usage-refresh-60"),
                ("300", "usage-refresh-300"),
                ("900", "usage-refresh-900"),
                ("1800", "usage-refresh-1800"),
            ],
            accent,
        )
    }

    /// Highlights the saved units and shows the saved weather city (or the unset hint).
    pub(crate) fn sync_weather(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.sync_usage(document)?;
        let units = self
            .text_setting("weatherUnits")
            .unwrap_or_else(|_| "celsius".to_owned());
        let accent = self.accent()?;
        highlight_options(
            document,
            Some(&units),
            &[
                ("celsius", "weather-units-celsius"),
                ("fahrenheit", "weather-units-fahrenheit"),
            ],
            accent,
        )?;
        let location = self.text_setting("weatherLocation").unwrap_or_default();
        let automatic = self.bool_setting("autoLocationEnabled");
        document.text(
            "weather-location-value",
            weather_location_text(&location, automatic),
        )
    }

    pub(crate) fn sync_time_zone(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let automatic_zone = self.bool_setting("autoTimeZoneEnabled");
        let cached = self.text_setting("autoTimeZone").unwrap_or_default();
        let zone = time_zone_label(automatic_zone, &cached);
        let city = if self.bool_setting("autoLocationEnabled") {
            let location = self.text_setting("weatherLocation").unwrap_or_default();
            weather_location_label(&location)
        } else {
            "not detected".to_owned()
        };
        document.text(
            "time-zone-value",
            format!("Current time zone: {zone} - detected city: {city}"),
        )
    }

    /// Writes the authoritative value text into every value pill and select
    /// label. Missing snapshot values leave the authored placeholder untouched.
    pub(crate) fn sync_value_text(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let percent = |key: &str| match self.setting_value(key) {
            Some(SettingValue::Percent(value)) => Some(*value),
            _ => None,
        };
        let integer = |key: &str| match self.setting_value(key) {
            Some(SettingValue::Integer(value)) => Some(*value),
            Some(SettingValue::Percent(value)) => Some(i64::from(*value)),
            _ => None,
        };
        let text = |key: &str| match self.setting_value(key) {
            Some(SettingValue::Text(value)) => Some(value.clone()),
            _ => None,
        };
        self.keyed_section(
            "value-text",
            self.settings_revision(),
            &mut *document,
            |document| {
                if let Some(value) = percent("DesktopSelectionFillOpacity") {
                    document.text("selection-opacity-value", format!("{value}%"))?;
                }
                if let Some(value) = percent("WindowSnapPreviewFillOpacity") {
                    document.text("snap-opacity-value", format!("{value}%"))?;
                }
                if let Some(value) = integer("DesktopEntryScalePercent") {
                    document.text("desktop-entry-size-value", format!("{value}%"))?;
                }
                if let Some(value) = percent("windowOutlineOpacity") {
                    document.text("window-outline-opacity-value", format!("{value}%"))?;
                }
                if let Some(value) = text("customStartIcon") {
                    document.text("start-icon-value", start_icon_label(&value))?;
                }
                for row in INTEGER_STEPPERS {
                    if let Some(value) = integer(row.key) {
                        document.text(&format!("{}-value", row.slug), row.unit.label(value))?;
                    }
                }
                // Night Shift owns three dependent rows: the schedule switch needs Night Shift, and
                // the two times need the schedule. Nothing else on the page moves.
                let night_shift = self.bool_setting("nightShift");
                let scheduled = self.bool_setting("nightShiftSchedule");
                document.visible("blue-light-row", night_shift)?;
                document.visible("night-shift-schedule-row", night_shift)?;
                document.visible("night-shift-mode-row", night_shift && scheduled)?;
                let manual = self.text_setting("nightShiftMode").ok().as_deref() != Some("sunset");
                document.visible("night-shift-start-row", night_shift && scheduled && manual)?;
                document.visible("night-shift-end-row", night_shift && scheduled && manual)?;
                if let Some(value) = text("wallpaperFit") {
                    document.text("wallpaper-fit-value", wallpaper_fit_label(&value))?;
                }
                if let Some(value) = integer("taskbarHeight") {
                    document.text("taskbar-size-value", format!("{value} px (all outputs)"))?;
                }
                if let Some(value) = text("fontFamily") {
                    document.text("font-family-value", value)?;
                }
                if let Some(value) = integer("fontSizeOffset") {
                    document.text("font-size-value", font_size_label(value))?;
                }
                Ok(())
            },
        )?;
        for kind in [
            theme_picker::PickerKind::Icon,
            theme_picker::PickerKind::Cursor,
        ] {
            if let Some(value) = text(kind.setting_key()) {
                document.text(
                    if kind == theme_picker::PickerKind::Icon {
                        "icon-theme-selected-name"
                    } else {
                        kind.select_box()
                    },
                    self.themes.label(kind, &value),
                )?;
                if kind == theme_picker::PickerKind::Icon {
                    let preview = self.themes.selected_preview(kind, &value);
                    document.visible("icon-theme-selected-preview", preview.is_some())?;
                    if let Some(image) = preview {
                        document.image_rgba8_shared(
                            "icon-theme-selected-preview",
                            image.source.clone(),
                            image.width,
                            image.height,
                            Arc::clone(&image.pixels),
                        )?;
                    }
                }
            }
        }
        document.text_ref("file-manager-value", &self.file_manager_label)?;
        let selected_edge = self
            .selected_display()
            .and_then(|output| {
                self.client.panels().and_then(|snapshot| {
                    snapshot
                        .panels
                        .iter()
                        .find(|panel| panel.output == output.id)
                })
            })
            .map(|panel| panel.edge);
        if let Some(edge) = selected_edge {
            document.text("taskbar-edge-value", panel_edge_label(edge).to_owned())?;
        }
        Ok(())
    }
}
