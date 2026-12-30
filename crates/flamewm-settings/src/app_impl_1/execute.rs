use super::defaults_text::{application_settings, primary_handler_id};
use super::*;
use crate::settings_jobs::JobFollow;
use flamewm_api::settings::SettingsChange;
use flamewm_settings_core::SettingsJob;

impl<T: ControlTransport> SettingsApplication<T> {
    pub(crate) fn execute(&mut self, action: SettingsAction) -> Result<(), String> {
        // An unavailable control (its value is unread) is inert: it must not write over that value.
        if self.writes_unread_value(&action) {
            return Ok(());
        }
        // Percent steps queue latest-wins like a drag, so key repeats must not flush per repeat.
        let queued_step = matches!(
            action,
            SettingsAction::PercentStep(..)
                | SettingsAction::SelectionOpacity(_)
                | SettingsAction::SnapOpacity(_)
        );
        if !queued_step {
            // Synchronous controls need the authoritative revision: queued drag writes land first.
            self.flush_drag_writes()?;
            // Any non-drag control ends a live slider gesture; its preview must not outlive it.
            self.drag_write = None;
            self.drag_preview = None;
        }
        // A native key id (e.g. the Super release that ends a capture gesture)
        // must not disarm capture; the key-event path decides when it commits.
        if !matches!(
            action,
            SettingsAction::Hotkey(_, HotkeyOperation::Capture) | SettingsAction::NativeKeyEvent
        ) {
            if self.hotkey_capture_open() {
                self.submit_job(SettingsJob::CancelHotkeyCapture, JobFollow::None)?;
            }
            self.hotkey_armed = false;
        }
        if let Some(picker) = self.color_picker.as_mut()
            && !matches!(
                action,
                SettingsAction::ColorPickerFocus | SettingsAction::NativeKeyEvent
            )
        {
            picker.focused = false;
        }
        // Any other control leaves the API key field without saving its draft.
        if !matches!(
            action,
            SettingsAction::ApiKeyFocus
                | SettingsAction::ApiKeyReset
                | SettingsAction::NativeKeyEvent
        ) {
            self.api_key_draft = None;
        }
        if !matches!(
            action,
            SettingsAction::ExclusionsFocus | SettingsAction::NativeKeyEvent
        ) {
            self.exclusions_draft = None;
        }
        if !matches!(
            action,
            SettingsAction::StartupCommandFocus | SettingsAction::NativeKeyEvent
        ) {
            self.startup_command = None;
        }
        if !matches!(
            action,
            SettingsAction::SearchFocus
                | SettingsAction::FontSearchFocus
                | SettingsAction::NativeKeyEvent
        ) {
            self.nav_search_focused = false;
            self.font_search_focused = false;
        }
        match action {
            SettingsAction::RenderBackendUnavailable => {
                return Err("Vulkan is not built into this version".to_owned());
            }
            SettingsAction::RenderBackendCheck => {
                // The child may take up to 10 s; the UI thread only queues it.
                self.render_probe = Some(if self.render_probe_worker.request() {
                    "GPU check: running".to_owned()
                } else {
                    "GPU check: could not start a worker thread".to_owned()
                });
            }
            SettingsAction::FileManagerCycle => {
                self.file_manager_label = file_manager::toggle()?;
                // Any read that started before the write must not overwrite the new label.
                self.file_manager_probe.cancel();
            }
            SettingsAction::StartupToggle(slot) => {
                let id = self.xdg_cache.borrow().displayed_startup_id(slot);
                let result = id
                    .ok_or_else(|| "that startup row no longer exists".to_owned())
                    .and_then(|id| startup_page::toggle_id(&id));
                // A vanished row must repaint from the live list; the error line reports it.
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::StartupRemove(slot) => {
                let id = self.xdg_cache.borrow().displayed_startup_id(slot);
                let result = id
                    .ok_or_else(|| "that startup row no longer exists".to_owned())
                    .and_then(|id| startup_page::remove_id(&id));
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::StartupDelay(slot) => {
                let id = self.xdg_cache.borrow().displayed_startup_id(slot);
                let result = id
                    .ok_or_else(|| "that startup row no longer exists".to_owned())
                    .and_then(|id| startup_page::cycle_delay_id(&id));
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::StartupPick => self.startup_pick = self.startup_pick.wrapping_add(1),
            SettingsAction::StartupAddPicked => {
                startup_page::add_candidate(self.startup_pick)?;
                self.xdg_cache.borrow_mut().clear();
            }
            SettingsAction::StartupCommandFocus => {
                if self.startup_command.is_none() {
                    self.startup_command = Some(startup_extras::StartupCommandDraft {
                        buffer: String::new(),
                        error: None,
                    });
                }
            }
            SettingsAction::DefaultCycle(slot) => {
                let result = default_apps_page::cycle(slot);
                // A failed write may still have changed a file; drop the projections either way.
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::DefaultMimeConfirm { slot, choice } => {
                self.defaults_menu = None;
                let result = self.confirm_default_mime(slot, choice);
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::DefaultMenuToggle(slot) => {
                self.defaults_menu = (self.defaults_menu != Some(slot)).then_some(slot);
            }
            SettingsAction::DefaultMimeSelect { slot, mime_slot } => {
                // Validate against the live selector now, so an out-of-range row is never stored
                // even before the next settle normalizes it. An unavailable selector keeps the
                // row: there is no MIME count to clamp against, and settle re-checks later.
                let mime_count = self
                    .xdg_cache
                    .borrow_mut()
                    .defaults_selectors()
                    .get(slot)
                    .and_then(|selector| selector.as_ref().ok())
                    .map(|group| group.mimes.len());
                if let Some(row) = self.selected_mime.get_mut(slot) {
                    *row = mime_count.map_or(mime_slot, |count| clamp_mime_row(mime_slot, count));
                }
            }
            SettingsAction::DefaultGroupScope(slot) => {
                let settings = application_settings()?;
                let selector = default_apps_page::selector_with(&settings, slot)?;
                let handler = primary_handler_id(&selector)?;
                let scope = default_apps_page::group_scope_with(&settings, slot, &handler)?;
                self.xdg_cache.borrow_mut().set_scope_preview(slot, scope);
            }
            SettingsAction::DefaultGroupConfirm(slot) => {
                let result = self.confirm_default_group(slot);
                self.xdg_cache.borrow_mut().clear();
                result?;
            }
            SettingsAction::NativeKeyEvent => {}
            SettingsAction::ApiKeyFocus => {
                if self.api_key_draft.is_none() {
                    let buffer = self.text_setting("assistant.apiKey").unwrap_or_default();
                    self.api_key_draft = Some(ApiKeyDraft {
                        buffer,
                        error: None,
                    });
                }
            }
            SettingsAction::ExclusionsFocus => {
                if self.exclusions_draft.is_none() {
                    let buffer = self.text_setting("gameModeExclusions").unwrap_or_default();
                    self.exclusions_draft = Some(exclusions_editor::ExclusionsDraft {
                        buffer,
                        error: None,
                    });
                }
            }
            SettingsAction::ApiKeyReset => {
                self.api_key_draft = None;
                self.apply_text("assistant.apiKey", String::new())?;
            }
            SettingsAction::AssistantOpen => {
                let mut child = std::process::Command::new("flamewm-assistant")
                    .spawn()
                    .map_err(|error| format!("Could not open ARK AI: {error}"))?;
                // Dropping a `Child` does not reap it: a waiter thread keeps repeated clicks from
                // leaving one zombie per press (same rule as `actions::start_voice_setup`).
                let _ = std::thread::Builder::new()
                    .name("flamewm-settings-assistant-reaper".to_owned())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
            SettingsAction::ColorPickerOpen(key) => {
                self.color_picker = Some(ColorPicker {
                    key,
                    buffer: String::new(),
                    focused: true,
                    error: None,
                });
            }
            SettingsAction::ColorPickerClose => self.color_picker = None,
            SettingsAction::ColorPickerFocus => {
                if let Some(picker) = self.color_picker.as_mut() {
                    picker.focused = true;
                }
            }
            SettingsAction::ColorPickerPick(value) => {
                let key = self.open_color_picker()?.key;
                self.apply_text(key, value.clone())?;
                if let Some(picker) = self.color_picker.as_mut() {
                    picker.buffer = value;
                    picker.error = None;
                }
            }
            SettingsAction::ColorPickerApply => self.apply_picker_buffer()?,
            SettingsAction::Page(page) => {
                self.scale_slider_focused = false;
                self.scale_drag = None;
                self.client.set_page(page);
            }
            SettingsAction::AccentSwatch(accent) => {
                self.apply_text("accent", accent.to_owned())?;
            }
            SettingsAction::AppearanceTab(tab) => {
                self.appearance_tab = tab;
                self.client.set_page(SettingsPage::Appearance);
            }
            SettingsAction::StartIconChoose => self.start_file_chooser(ChooserTarget::StartIcon)?,
            SettingsAction::StartIconClear => {
                self.replace_managed_copy("customStartIcon", String::new())?;
            }
            SettingsAction::ThemePickerOpen(kind) => self.theme_picker = Some(kind),
            SettingsAction::ThemePickerClose => self.theme_picker = None,
            SettingsAction::ThemePickerSelect(kind, slot) => {
                self.require_open_theme_picker(kind)?;
                let id = self
                    .themes
                    .items(kind)
                    .get(slot)
                    .map(|item| item.id.clone())
                    .ok_or_else(|| format!("no theme at row {slot}; rescan the themes"))?;
                if let Err(error) = self.apply_text(kind.setting_key(), id) {
                    self.theme_status = Some(error.clone());
                    return Err(error);
                }
                self.theme_picker = None;
            }
            SettingsAction::ThemeInstallChoose { folder } => self.start_theme_install(folder)?,
            SettingsAction::WallpaperChoose => self.start_file_chooser(ChooserTarget::Wallpaper)?,
            SettingsAction::WallpaperDefault => {
                self.apply_text("wallpaperMode", "default".to_owned())?;
            }
            SettingsAction::WallpaperClear => {
                self.apply_text("wallpaperMode", "solid".to_owned())?;
            }
            SettingsAction::LockBackgroundChoose => {
                self.start_file_chooser(ChooserTarget::LockBackground)?;
            }
            SettingsAction::LockBackgroundClear => {
                self.apply_text("lockBackgroundMode", "solid".to_owned())?;
            }
            SettingsAction::LockBackgroundDefault => {
                self.apply_text("lockBackgroundMode", "default".to_owned())?;
            }
            SettingsAction::AvatarChoose => {
                self.start_file_chooser(ChooserTarget::Avatar)?;
            }
            SettingsAction::AvatarClear => {
                self.replace_managed_copy("avatarImage", String::new())?;
            }
            SettingsAction::LockPreview => {
                self.start_session_preview_async(SessionAction::LockPreview)?;
            }
            SettingsAction::ScreensaverPreview => {
                self.start_session_preview_async(SessionAction::ScreensaverPreview)?;
            }
            SettingsAction::IntegerSelect { key, value } => {
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: key.to_owned(),
                        value: SettingValue::Integer(value),
                    },
                    JobFollow::None,
                )?;
            }
            SettingsAction::BooleanSelect { key, value } => {
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: key.to_owned(),
                        value: SettingValue::Boolean(value),
                    },
                    JobFollow::None,
                )?;
            }
            SettingsAction::Toggle(key) => {
                let enabled = self
                    .setting_value(key)
                    .and_then(|value| match value {
                        SettingValue::Boolean(value) => Some(!value),
                        _ => None,
                    })
                    .ok_or_else(|| format!("toggle '{key}' has no authoritative boolean value"))?;
                if !enabled && (key == "taskbar.enabled" || key == "dock.enabled") {
                    let other = if key == "taskbar.enabled" {
                        "dock.enabled"
                    } else {
                        "taskbar.enabled"
                    };
                    if !matches!(self.setting_value(other), Some(SettingValue::Boolean(true))) {
                        return Err(
                            "At least one of the taskbar or dock must remain enabled".to_owned()
                        );
                    }
                }
                // A speech switch turns on only once its setup has started: a failed start must
                // leave the switch off, not stored on while the error says it did not work.
                if enabled && SPEECH_TOGGLES.contains(&key) {
                    start_voice_setup()?;
                }
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: key.to_owned(),
                        value: SettingValue::Boolean(enabled),
                    },
                    JobFollow::None,
                )?;
                // Switch-group off keeps stored member values; the snapshot resolves them to defaults.
            }
            SettingsAction::SelectionOpacity(direction) => {
                self.step_percent("DesktopSelectionFillOpacity", direction, 60)?;
            }
            SettingsAction::SnapOpacity(direction) => {
                self.step_percent("WindowSnapPreviewFillOpacity", direction, 60)?;
            }
            SettingsAction::DesktopEntrySize(direction) => {
                self.step_integer(
                    "DesktopEntryScalePercent",
                    i64::from(direction) * 10,
                    50,
                    200,
                )?;
            }
            SettingsAction::DockIconSize(direction) => {
                self.step_integer("dock.iconSize", i64::from(direction) * 4, 24, 96)?;
            }
            SettingsAction::FontSize(direction) => {
                self.step_integer("fontSizeOffset", i64::from(direction), -2, 4)?;
            }
            SettingsAction::ColorSwatch { key, value } => self.apply_text(key, value.to_owned())?,
            SettingsAction::PercentStep(key, direction) => {
                let maximum = if key == "surfaceSaturationPercent" {
                    200
                } else {
                    100
                };
                self.step_percent(key, direction, maximum)?;
            }
            SettingsAction::GlassPreset(preset) => {
                // A preset is an explicit choice of both groups' values. Without their switches
                // those stored values resolve to defaults and nothing changes on screen, so the
                // preset turns both switches on in the same transaction.
                let switches = ["surfaceCustom", "glassCustom"].map(|key| SettingsChange {
                    key: key.to_owned(),
                    value: Some(SettingValue::Boolean(true)),
                });
                let changes = preset
                    .settings_values()
                    .into_iter()
                    .map(|(key, value)| SettingsChange {
                        key: key.to_owned(),
                        value: Some(value),
                    })
                    .chain(switches)
                    .collect();
                self.submit_job(SettingsJob::ApplySettings(changes), JobFollow::None)?;
            }
            SettingsAction::IntegerStep {
                key,
                delta,
                minimum,
                maximum,
            } => self.step_integer(key, delta, minimum, maximum)?,
            SettingsAction::DecimalStep {
                key,
                delta,
                minimum,
                maximum,
            } => self.step_decimal(key, delta, minimum, maximum)?,
            // Value is applied from the drag text in `handle_animation_speed_drag`.
            SettingsAction::AnimationSpeedSlider
            | SettingsAction::DisplayScaleSlider
            | SettingsAction::DisplayBrightnessSlider
            | SettingsAction::GlassSlider
            | SettingsAction::IntegerSlider => {}
            SettingsAction::SearchFocus => {
                self.nav_search_focused = true;
                self.font_search_focused = false;
            }
            SettingsAction::ResetGlass => {
                self.submit_job(
                    SettingsJob::ResetSection("glass".to_owned()),
                    JobFollow::None,
                )?;
            }
            SettingsAction::TextCycle { key, values } => {
                let current = self.text_setting(key)?;
                self.apply_text(key, cycle_text(values, &current).to_owned())?;
            }
            SettingsAction::TextSelect { key, value } => self.apply_text(key, value.to_owned())?,
            SettingsAction::TaskbarEdgeCycle => self.cycle_panel_edge()?,
            SettingsAction::TaskbarEdge(edge) => {
                let (output, _) = self.selected_panel()?;
                self.submit_job(SettingsJob::SetPanelEdge { output, edge }, JobFollow::None)?;
            }
            // Size is the global `taskbarHeight` service setting, shared by all outputs.
            SettingsAction::TaskbarSizeCycle => self.set_taskbar_size(1)?,
            SettingsAction::FontFamilyStep(step) => self.step_font_family(step)?,
            SettingsAction::FontSearchFocus => {
                self.font_search_focused = true;
                self.nav_search_focused = false;
            }
            SettingsAction::FontRescan => self.rescan_fonts()?,
            SettingsAction::FontPage(step) => self.step_font_page(step)?,
            SettingsAction::FontPick(slot) => self.pick_font_row(slot)?,
            SettingsAction::Hotkey(action, operation) => self.handle_hotkey(action, operation)?,
            SettingsAction::DisplayArrange(side) => self.arrange_display(side)?,
            SettingsAction::DisplayCanvasNode => {}
            SettingsAction::DisplaySelect(slot) => {
                let generation = self
                    .client
                    .displays()
                    .map_or(0, |snapshot| snapshot.generation);
                let index = page_slot_index(
                    self.pages.generation.unwrap_or(generation),
                    generation,
                    self.pages.output_page,
                    OUTPUT_PAGE_SLOTS,
                    slot,
                    self.output_count(),
                    "display output",
                )?;
                let output_id = self
                    .ordered_output_indices()
                    .get(index)
                    .and_then(|&physical| {
                        self.client
                            .displays()
                            .and_then(|snapshot| snapshot.outputs.get(physical))
                    })
                    .map(|output| output.id.clone())
                    .ok_or_else(|| format!("no display output at index {index}"))?;
                if !self.client.select_output(&output_id) {
                    return Err(format!(
                        "display output {index} is not an authoritative output"
                    ));
                }
                // Modes belong to the selected output, so its mode list starts on page 1.
                self.pages.mode_page = 0;
                self.scale_slider_focused = false;
                self.scale_drag = None;
            }
            SettingsAction::DisplaySlot(slot) => {
                let generation = self
                    .client
                    .displays()
                    .map_or(0, |snapshot| snapshot.generation);
                let index = page_slot_index(
                    self.pages.generation.unwrap_or(generation),
                    generation,
                    self.pages.mode_page,
                    DISPLAY_MODE_SLOTS,
                    slot,
                    self.client.display_mode_count(),
                    "display mode",
                )?;
                let mode = self.client.display_mode_for_index(index).ok_or_else(|| {
                    format!("display mode at index {index} has no authoritative mode")
                })?;
                self.begin_display_mode(mode)?;
            }
            SettingsAction::OutputPage(step) => {
                let pages = page_count(self.output_count(), OUTPUT_PAGE_SLOTS);
                self.pages.output_page = step_page(self.pages.output_page, step, pages);
            }
            SettingsAction::ModePage(step) => {
                let pages = page_count(self.client.display_mode_count(), DISPLAY_MODE_SLOTS);
                self.pages.mode_page = step_page(self.pages.mode_page, step, pages);
            }
            SettingsAction::DisplayResolutionStep(step) => {
                self.step_display_mode(crate::display_steps::resolution_step, step)?;
            }
            SettingsAction::DisplayRefreshStep(step) => {
                self.step_display_mode(crate::display_steps::refresh_step, step)?;
            }
            SettingsAction::DisplayBegin(mode) => self.begin_display_mode(mode)?,
            SettingsAction::DisplayScale(percent) => {
                let output = self
                    .client
                    .ui()
                    .selected_output
                    .clone()
                    .ok_or_else(|| "select an active monitor first".to_owned())?;
                self.submit_job(
                    SettingsJob::SetShellScale { output, percent },
                    JobFollow::None,
                )?;
            }
            SettingsAction::DisplayPrimary => self.set_primary_display()?,
            SettingsAction::DisplayRotation(rotation) => self.set_display_rotation(rotation)?,
            SettingsAction::DisplayKeep => {
                if let Some(transaction) = self.client.ui().pending_display_transaction {
                    self.resolve_display_prompt(transaction, true)?;
                }
            }
            SettingsAction::DisplayRevert => {
                self.display_canvas = None;
                if let Some(transaction) = self.client.ui().pending_display_transaction {
                    self.resolve_display_prompt(transaction, false)?;
                }
            }
            SettingsAction::OpenUri(uri) => self.start_open_uri(uri)?,
            SettingsAction::UpdateCheck => {
                std::process::Command::new("flamewm-update")
                    .arg("--check")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|error| format!("could not start update check: {error}"))?;
            }
        }
        Ok(())
    }
}
