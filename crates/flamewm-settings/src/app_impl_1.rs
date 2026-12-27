//! Split from `lib.rs` (`app_impl_1`); see crate docs.

use super::*;
use crate::default_apps_page::EffectiveHandler;
use crate::output_hold::OutputHold;
use crate::settings_jobs::JobFollow;
use flamewm_api::settings::SettingsChange;
use flamewm_settings_core::SettingsJob;

/// Fixed inline slots of the Default Applications markup: MIME rows per group and handler
/// choices projected for the selected MIME. Bounded so the template needs no dynamic nodes.
const DEFAULTS_MIME_SLOTS: usize = 4;
const DEFAULTS_CHOICE_SLOTS: usize = 6;
const DEFAULTS_GROUP_SLOTS: usize = crate::default_apps_page::GROUPS.len();

/// True when typed draft text only edits the draft: Enter saves (a settings write) and Escape
/// discards the draft, so both still take the full settle.
fn draft_text_is_plain(text: &str) -> bool {
    !text.contains(['\n', '\r', '\u{1b}'])
}

/// Clamps a MIME row to `mime_count`, falling back to the primary row 0 when out of range.
fn clamp_mime_row(row: usize, mime_count: usize) -> usize {
    if row < mime_count { row } else { 0 }
}

/// Selected MIME row of group `slot`, clamped to `mime_count` (primary is row 0).
fn selected_mime(rows: &[usize; DEFAULTS_GROUP_SLOTS], slot: usize, mime_count: usize) -> usize {
    clamp_mime_row(rows.get(slot).copied().unwrap_or(0), mime_count)
}

/// Queues `value` as the latest write for `key`, replacing any earlier unacknowledged value.
fn queue_latest<V>(pending: &mut Vec<(String, V)>, key: &str, value: V) {
    pending.retain(|(queued, _)| queued.as_str() != key);
    pending.push((key.to_owned(), value));
}

/// Removes the queued entry an acknowledgement settles. Only an exact key and value match counts.
fn remove_acknowledged<V: PartialEq>(pending: &mut Vec<(String, V)>, key: &str, value: &V) {
    if let Some(index) = pending
        .iter()
        .position(|(queued, queued_value)| queued.as_str() == key && queued_value == value)
    {
        pending.remove(index);
    }
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Starts a lock or screensaver preview on a worker thread. The control call can wait out the bus timeout, so the
    /// outcome comes back through `pending_open` and `poll_open_uri` reports any failure on a later frame.
    pub(crate) fn start_session_preview_async(
        &mut self,
        action: SessionAction,
    ) -> Result<(), String> {
        if self.pending_open.is_some() {
            return Err(
                "another background action is still running; try again in a moment".to_owned(),
            );
        }
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("flamewm-settings-preview".to_owned())
            .spawn(move || {
                file_chooser::publish_background_completion(&sender, start_session_preview(action));
            })
            .map_err(|error| format!("could not start preview: {error}"))?;
        self.pending_open = Some(receiver);
        Ok(())
    }

    pub fn new(transport: T) -> Self {
        Self {
            client: SettingsClient::new(transport),
            wallpaper_chooser: None,
            chooser_target: ChooserTarget::Wallpaper,
            pending_open: None,
            hotkey_armed: false,
            error: None,
            obscured: false,
            pages: DisplayPages::default(),
            themes: theme_picker::ThemeRegistry::default(),
            theme_picker: None,
            color_picker: None,
            theme_scan: None,
            theme_install: None,
            theme_status: None,
            appearance_tab: AppearanceTab::Theme,
            applied_cursor_theme: None,
            applied_cursor_request: None,
            monitor_drag: None,
            pending_arrangement: None,
            pending_rotation: None,
            display_prompt: None,
            canvas_drag: None,
            canvas_hint: None,
            canvas_snap: None,
            display_canvas: None,
            drag_write: None,
            drag_preview: None,
            drag_writer: None,
            drag_pending: Vec::new(),
            deferred_writes: std::collections::VecDeque::new(),
            drag_flush_started: None,
            settings_refresh: None,
            settings_refresh_stale: false,
            settled_settings: None,
            settings_refresher: None,
            settings_worker: None,
            settings_worker_enabled: false,
            pending_jobs: std::collections::VecDeque::new(),
            queued_settings: Vec::new(),
            job_seq: 0,
            open_picker_rows: std::cell::Cell::new(None),
            theme_rows: std::cell::RefCell::new(theme_picker::ThemeRowCache::new()),
            token_revision: std::cell::Cell::new(None),
            section_revisions: std::cell::RefCell::new(std::collections::HashMap::new()),
            scale_drag: None,
            brightness_drag: None,
            brightness_hold: None,
            scale_hold: None,
            scale_slider_focused: false,
            font_scan: None,
            font_scan_job: None,
            font_query: String::new(),
            font_search_focused: false,
            font_page: 0,
            nav_query: String::new(),
            nav_search_focused: false,
            api_key_draft: None,
            exclusions_draft: None,
            startup_command: None,
            render_probe: None,
            startup_pick: 0,
            file_manager_label: "FlameWM Explorer".into(),
            file_manager_probe: file_manager::worker(),
            render_probe_worker: crate::probe_worker::ProbeWorker::new(
                "settings-gpu-probe",
                render_backend_row::run_probe_child,
            ),
            xdg_cache: std::cell::RefCell::new(xdg_cache::XdgCache::default()),
            selected_mime: [0; DEFAULTS_GROUP_SLOTS],
        }
    }

    pub fn client(&self) -> &SettingsClient<T> {
        &self.client
    }
    pub fn client_mut(&mut self) -> &mut SettingsClient<T> {
        &mut self.client
    }

    /// Message from the last failed request, shown inline until the next success.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn refresh(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        // A refresh marks a page entry or an authoritative change, so the XDG pages re-read
        // their files once instead of trusting a projection from before the change.
        self.xdg_cache.borrow_mut().clear();
        // Background read; `poll_background` projects the label when it lands.
        self.file_manager_probe.request();
        if self.settings_worker.is_some() {
            // The control worker reads every section. Each reply settles the window as it lands,
            // so the UI thread never waits on the bus here.
            return self.request_all_sections();
        }
        // No worker (fixture runs, or it could not start): read on this thread, as before.
        self.client.refresh_all().map_err(control_error)?;
        self.sync_cursor_theme();
        self.reconcile_pages();
        self.prepare_font_scan();
        self.sync(document)
    }

    /// Shows a failed request inline. The authoritative snapshots are left as
    /// they were, so the previous values stay on screen.
    pub fn report_error(&mut self, document: &mut impl UiDocumentAccess, message: String) {
        self.error = Some(message);
        self.sync_error(document);
    }

    pub fn handle_action(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // Any press moves keyboard-slider intent to the pressed control; the display-scale
        // handler re-arms its own flag on press. Clearing before the slider dispatch matters:
        // those handlers return early and would otherwise leave a stale scale focus behind.
        if event.phase == UiActionPhase::Press {
            self.scale_slider_focused = false;
        }
        if event.action == DISPLAY_SCALE_SLIDER {
            return self.handle_display_scale_drag(event, document);
        }
        if event.action == DISPLAY_BRIGHTNESS_SLIDER {
            return self.handle_display_brightness_drag(event, document);
        }
        if event.action == ANIMATION_SPEED_SLIDER {
            return self.handle_animation_speed_drag(event, document);
        }
        if let Some(slider) = glass_slider(&event.action) {
            return self.handle_glass_slider_drag(slider, event, document);
        }
        if let Some(slider) = integer_slider(&event.action) {
            return self.handle_integer_slider_drag(slider, event, document);
        }
        if let Some(raw_index) = event.action.strip_prefix("settings.display.canvas.")
            && let Ok(index) = raw_index.parse::<usize>()
        {
            return self.handle_canvas_pointer(index, event, document);
        }
        if let Some(raw_slot) = event.action.strip_prefix("settings.display.select.")
            && let Ok(slot) = raw_slot.parse::<usize>()
        {
            if event.phase == UiActionPhase::Press {
                self.monitor_drag = self.output_page_slot(slot).and_then(|output| {
                    self.client
                        .displays()
                        .map(|snapshot| (slot, event.x, snapshot.generation, output.id.clone()))
                });
                return Ok(());
            }
            if event.phase == UiActionPhase::Motion {
                if let Some((pressed_slot, origin_x, _, _)) = &self.monitor_drag
                    && *pressed_slot == slot
                    && (event.x - origin_x).abs() >= 40.0
                {
                    // Only visual feedback while dragging, never native RandR state.
                    let accent = self.accent()?;
                    document.border(&format!("display-output-{slot}"), accent)?;
                }
                return Ok(());
            }
            if event.phase == UiActionPhase::Release {
                let origin = self.monitor_drag.take();
                if let Some((_pressed_slot, initial_x, generation, pressed_id)) =
                    origin.filter(|(pressed_slot, _, _, _)| *pressed_slot == slot)
                {
                    let distance = event.x - initial_x;
                    if distance.abs() >= 40.0 {
                        let current_generation = self.client.displays().map_or(0, |s| s.generation);
                        if generation != current_generation
                            || self
                                .output_page_slot(slot)
                                .is_none_or(|o| o.id != pressed_id)
                        {
                            return Err("display topology changed during monitor drag".into());
                        }
                        self.client.select_output(&pressed_id);
                        return self.settle(document);
                    }
                }
            }
        }
        if event.phase != UiActionPhase::Release || !event.inside {
            return Ok(());
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.nav_search_focused {
            self.nav_search_text(event.text.as_deref().unwrap_or_default())?;
            // Typing edits only the sidebar filter (rows, empty marker, search text) and, on Enter, the
            // page, exactly what the page-change path projects; no snapshot input moved, so the full
            // settle sweep over every section would rewrite nothing new.
            return self.sync_page(document);
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.font_search_focused {
            self.font_search_text(event.text.as_deref().unwrap_or_default());
            // The font filter only narrows the picker rows and its paging (`sync_font_picker`, run by
            // `sync_page` on the Fonts page, where this field lives); no snapshot input moved.
            return self.sync_page(document);
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.api_key_draft.is_some() {
            let text = event.text.as_deref().unwrap_or_default();
            self.api_key_text(text);
            if draft_text_is_plain(text) {
                // Typing or Backspace edits only the draft text and its inline message: no snapshot
                // input moved and nothing is written, so the full settle sweep would rewrite nothing.
                self.error = None;
                self.sync_error(document);
                return self.sync_api_key(document);
            }
            return self.settle(document);
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.exclusions_draft.is_some() {
            let text = event.text.as_deref().unwrap_or_default();
            self.exclusions_text(text);
            if draft_text_is_plain(text) {
                // Same as the API key draft: only the draft node and its message change.
                self.error = None;
                self.sync_error(document);
                return self.sync_exclusions(document);
            }
            return self.settle(document);
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.startup_command.is_some() {
            let text = event.text.as_deref().unwrap_or_default();
            self.startup_command_text(text);
            if draft_text_is_plain(text) && self.client.ui().page == SettingsPage::Startup {
                // Typing edits only the command field and its message; the memoized rows and
                // candidates are re-projected unchanged, no snapshot input moved.
                self.error = None;
                self.sync_error(document);
                return self.sync_startup(document);
            }
            return self.settle(document);
        }
        if event.action == KEYBOARD_INPUT_ACTION && self.color_picker.is_some() {
            let text = event.text.as_deref().unwrap_or_default();
            self.color_picker_text(text)?;
            if draft_text_is_plain(text) {
                // Hex digits and Backspace edit only the picker buffer; Enter writes the colour
                // and Escape closes the picker, so those keep the full settle.
                self.error = None;
                self.sync_error(document);
                return self.sync_color_picker(document);
            }
            return self.settle(document);
        }
        let action = parse_action(event.action.as_str())?;
        let page_only = matches!(
            action,
            SettingsAction::Page(_) | SettingsAction::AppearanceTab(_)
        );
        self.execute(action)?;
        // A page change leaves every authoritative snapshot untouched; only the nav marker/ink,
        // page visibility and the lazy XDG page need projecting, not the whole document.
        if page_only {
            self.sync_page(document)
        } else {
            self.settle(document)
        }
    }

    /// Drag preview is display-local and never persists until the pointer releases,
    /// including release outside the original slider bounds.
    /// Drags the selected external output's brightness. Motion previews on the track, and release
    /// submits one absolute level. A panel, or no selection, has no target, so a press does nothing.
    pub(crate) fn handle_display_brightness_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.button != 1 {
            return Ok(());
        }
        match event.phase {
            UiActionPhase::Press => {
                let Some(connector) = self.selected_brightness_connector() else {
                    return Ok(());
                };
                self.brightness_drag = Some(connector);
            }
            UiActionPhase::Motion | UiActionPhase::Release => {
                let Some(connector) = self.brightness_drag.clone() else {
                    return Ok(());
                };
                let Some(text) = event.text.as_deref() else {
                    if event.phase == UiActionPhase::Release {
                        self.brightness_drag = None;
                        return self.settle(document);
                    }
                    return Ok(());
                };
                let percent = match display_brightness_from_slider(text) {
                    Ok(percent) => percent,
                    Err(error) if event.phase == UiActionPhase::Release => {
                        self.brightness_drag = None;
                        return self.settle_slider_release(Err(error), document);
                    }
                    Err(error) => return Err(error),
                };
                if event.phase == UiActionPhase::Release {
                    self.brightness_drag = None;
                    // Read before the write: a synchronous write moves the cache at once.
                    let baseline = self.client.output_brightness_percent(&connector);
                    let write = self.submit_job(
                        SettingsJob::SetOutputBrightness {
                            connector: connector.clone(),
                            percent,
                        },
                        JobFollow::None,
                    );
                    if write.is_ok() {
                        self.brightness_hold = Some(OutputHold::new(
                            connector,
                            baseline,
                            percent,
                            Instant::now(),
                        ));
                    }
                    return self.settle_slider_release(write, document);
                }
                self.sync_display_brightness(document, Some(percent))?;
            }
            UiActionPhase::Hover => {}
        }
        Ok(())
    }

    pub(crate) fn handle_display_scale_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.button != 1 {
            return Ok(());
        }
        match event.phase {
            UiActionPhase::Press => {
                let (id, generation, value) = self.scale_selection()?;
                self.scale_drag = Some((id, generation, value));
                self.scale_slider_focused = true;
            }
            UiActionPhase::Motion | UiActionPhase::Release => {
                let Some((id, generation, _)) = self.scale_drag.clone() else {
                    return Ok(());
                };
                let Some(text) = event.text.as_deref() else {
                    if event.phase == UiActionPhase::Release {
                        self.scale_drag = None;
                        return self.settle(document);
                    }
                    return Ok(());
                };
                let percent = match display_scale_from_slider(text) {
                    Ok(percent) => percent,
                    Err(error) if event.phase == UiActionPhase::Release => {
                        self.scale_drag = None;
                        return self.settle_slider_release(Err(error), document);
                    }
                    Err(error) => return Err(error),
                };
                if event.phase == UiActionPhase::Release {
                    self.scale_drag = None;
                    let write = match self.scale_selection() {
                        Ok((current_id, current_generation, current_scale))
                            if current_id == id && current_generation == generation =>
                        {
                            if percent == current_scale {
                                Ok(())
                            } else {
                                let write = self.submit_job(
                                    SettingsJob::SetShellScale {
                                        output: id.clone(),
                                        percent,
                                    },
                                    JobFollow::None,
                                );
                                if write.is_ok() {
                                    self.scale_hold = Some(OutputHold::new(
                                        id.clone(),
                                        Some(current_scale),
                                        percent,
                                        Instant::now(),
                                    ));
                                }
                                write
                            }
                        }
                        Ok(_) => Err("display topology changed during scale adjustment".to_owned()),
                        Err(error) => Err(error),
                    };
                    return self.settle_slider_release(write, document);
                }
                self.scale_drag = Some((id, generation, percent));
                self.sync_display_scale(document, Some(percent))?;
            }
            UiActionPhase::Hover => {}
        }
        Ok(())
    }

    pub(crate) fn scale_selection(&self) -> Result<(OutputId, u64, u16), String> {
        let snapshot = self
            .client
            .displays()
            .ok_or("display snapshot unavailable")?;
        let output = self.selected_display().ok_or("no selected display")?;
        Ok((
            output.id.clone(),
            snapshot.generation,
            output.shell_scale_percent,
        ))
    }

    /// Drag of a stepped integer slider (`INTEGER_SLIDERS`): the same contract as the animation
    /// speed. The pill, fill and thumb follow each motion from the preview, the write is coalesced,
    /// and the release settles once.
    pub(crate) fn handle_integer_slider_drag(
        &mut self,
        slider: &'static IntegerSlider,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value(slider.key).is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        let value = match integer_slider_from_text(text, slider) {
            Ok(value) => value,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number(slider.key) != Some(value);
        if event.phase == UiActionPhase::Motion {
            self.error = None;
            self.drag_preview = Some((slider.key, value));
            if changed && self.drag_write_due(slider.key) {
                self.write_drag_value(slider.key, SettingValue::Integer(value))?;
            }
            return project_slider(
                document,
                slider.slug,
                slider.minimum,
                slider.maximum,
                slider.unit,
                value,
            );
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if drag_release_writes(changed, sent) {
            self.release_drag_write(slider.key, value, SettingValue::Integer(value))
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// The native range drag reports the pointer as `text` (0..=100) on every
    /// Motion and on the final Release, even when the pointer left the track.
    pub(crate) fn handle_animation_speed_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value("animationSpeed").is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        let speed = match animation_speed_from_slider(text) {
            Ok(speed) => speed,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number("animationSpeed") != Some(speed);
        if event.phase == UiActionPhase::Motion {
            // The pill, fill and thumb follow every pointer sample from the preview; the
            // authoritative write is coalesced, so a drag sends one transaction per interval
            // instead of one blocking round trip per sample.
            self.error = None;
            self.drag_preview = Some(("animationSpeed", speed));
            if changed && self.drag_write_due("animationSpeed") {
                self.write_drag_value("animationSpeed", SettingValue::Integer(speed))?;
            }
            return self.sync_animation_speed(document);
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if drag_release_writes(changed, sent) {
            self.release_drag_write("animationSpeed", speed, SettingValue::Integer(speed))
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// Live drag for settings sliders: the native track reports 0..=100 on Motion and Release.
    /// The taskbar opacity slider is inert while the taskbar inherits its material.
    pub(crate) fn handle_glass_slider_drag(
        &mut self,
        slider: &GlassSlider,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value(slider.key).is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        if slider.key == "taskbarOpacityPercent" && self.taskbar_inherits() {
            // The row is hidden while the taskbar inherits its material: never write, and do not
            // leave a preview or throttle marker behind if the mode changed mid-drag.
            if event.phase == UiActionPhase::Release {
                self.drag_preview = None;
                self.drag_write = None;
            }
            return Ok(());
        }
        let value = match glass_slider_value(text, slider) {
            Ok(value) => value,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number(slider.key) != Some(value);
        if event.phase == UiActionPhase::Motion {
            // The slider redraws from the preview on every sample; the blocking
            // control write is coalesced so a drag is not one round trip per pointer sample.
            self.error = None;
            self.drag_preview = Some((slider.key, value));
            if changed && self.drag_write_due(slider.key) {
                let percent =
                    u8::try_from(value).map_err(|_| "settings slider value out of range")?;
                self.write_drag_value(slider.key, SettingValue::Percent(percent))?;
            }
            return self.sync_glass_slider(document, slider, value);
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if drag_release_writes(changed, sent) {
            match u8::try_from(value) {
                Ok(percent) => {
                    self.release_drag_write(slider.key, value, SettingValue::Percent(percent))
                }
                Err(_) => Err("settings slider value out of range".to_owned()),
            }
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// A slider whose value is unread is inert: a drag makes no preview and no write. A release
    /// still ends the gesture, so its throttle marker and the page settle.
    fn refuse_unread_drag(
        &mut self,
        phase: UiActionPhase,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.drag_preview = None;
        if phase != UiActionPhase::Release {
            return Ok(());
        }
        self.drag_write = None;
        self.settle_slider_release(Ok(()), document)
    }

    /// A live drag sends at most one authoritative write per interval; the release path is never
    /// throttled, so the final value is always written.
    fn drag_write_due(&mut self, key: &'static str) -> bool {
        let now = monotonic_now_ms();
        if !drag_write_is_due(self.drag_write, key, now) {
            return false;
        }
        self.drag_write = Some((key, now));
        true
    }

    /// Starts the off-thread drag writer. Fixture runs keep every write on the synchronous path,
    /// and so does a writer that fails to start.
    pub(crate) fn start_drag_writer(&mut self) {
        if std::env::var_os(crate::fixture_transport::FIXTURE_ENV).is_some() {
            return;
        }
        self.drag_writer = crate::control::DragWriter::start().ok();
    }

    /// Sends one live drag write to the writer thread. Without a writer it is applied
    /// synchronously. Returns `true` when the write is queued and its acknowledgement will land.
    pub(crate) fn write_drag_value(
        &mut self,
        key: &'static str,
        value: SettingValue,
    ) -> Result<bool, String> {
        // A discrete write still queued on the control worker lands first: this sample follows it on
        // the worker's queue instead of racing it on the writer's own connection.
        // A deferred discrete write also goes first: this sample queues behind it, never ahead.
        let writer = self
            .drag_writer
            .as_ref()
            .filter(|_| self.queued_settings.is_empty() && self.deferred_writes.is_empty());
        let Some(writer) = writer else {
            self.submit_job(
                SettingsJob::SetSetting {
                    key: key.to_owned(),
                    value,
                },
                JobFollow::None,
            )?;
            return Ok(false);
        };
        queue_latest(&mut self.drag_pending, key, value.clone());
        if writer.send(key, value) {
            return Ok(true);
        }
        self.fall_back_to_sync_drag_writes()?;
        Ok(false)
    }

    /// The final value of a drag. A queued write keeps `shown` on screen until it is acknowledged,
    /// so the slider does not snap back to the cache for the round trip.
    fn release_drag_write(
        &mut self,
        key: &'static str,
        shown: i64,
        value: SettingValue,
    ) -> Result<(), String> {
        if self.write_drag_value(key, value)? {
            self.drag_preview = Some((key, shown));
        }
        Ok(())
    }

    /// Re-projects after a slider release, even when its write was refused: a drag preview must
    /// never outlive a failed commit. The write error wins over a projection error, so the
    /// refusal is what the user sees.
    fn settle_slider_release(
        &mut self,
        write: Result<(), String>,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let settled = self.settle(document);
        write.and(settled)
    }

    /// Applies every writer reply that has landed. Returns whether the document needs a settle,
    /// plus the errors to show.
    pub(crate) fn poll_drag_writes(&mut self) -> (bool, Vec<String>) {
        let mut changed = false;
        let mut errors = Vec::new();
        while let Some(writer) = self.drag_writer.as_ref() {
            match writer.try_recv() {
                Ok(reply) => self.absorb_drag_reply(reply, &mut changed, &mut errors),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    changed = true;
                    if let Err(error) = self.fall_back_to_sync_drag_writes() {
                        errors.push(error);
                    }
                    break;
                }
            }
        }
        // A writer that stays silent past the flush window is dropped, so the writes waiting on it
        // are not held forever. Checked here, on each poll: the UI thread never blocks on it.
        let silent = self
            .drag_flush_started
            .is_some_and(|since| since.elapsed() >= crate::control::DRAG_FLUSH_TIMEOUT);
        if silent && self.drag_writer.is_some() && !self.drag_pending.is_empty() {
            changed = true;
            if let Err(error) = self.fall_back_to_sync_drag_writes() {
                errors.push(error);
            }
        }
        errors.extend(self.release_deferred_writes());
        (changed, errors)
    }

    /// Never waits on the writer. Replies that have already landed are absorbed now, so the
    /// acknowledgements a following write depends on are applied. A write still in flight is not
    /// waited for: a discrete write submitted after this call is deferred by `submit_job` until the
    /// writer acknowledges, and released by `poll_drag_writes`. This keeps the UI thread free while
    /// a writer is slow or silent, and keeps each write behind the drag writes queued before it.
    /// Refused writes land in `self.error`; they never abort the unrelated caller.
    pub(crate) fn flush_drag_writes(&mut self) -> Result<(), String> {
        let (_, errors) = self.poll_drag_writes();
        if let Some(error) = errors.into_iter().next() {
            self.error = Some(error);
        }
        Ok(())
    }

    fn absorb_drag_reply(
        &mut self,
        reply: crate::control::DragWriteReply,
        changed: &mut bool,
        errors: &mut Vec<String>,
    ) {
        use crate::control::DragWriteReply;
        use flamewm_settings_core::DragWriteOutcome;
        if matches!(reply, DragWriteReply::Idle) {
            return;
        }
        *changed = true;
        match reply {
            DragWriteReply::Idle => {}
            DragWriteReply::Unavailable(_) => {
                // The writer never connected or stopped: finish its queue synchronously.
                if let Err(error) = self.fall_back_to_sync_drag_writes() {
                    errors.push(error);
                }
            }
            DragWriteReply::Outcome(DragWriteOutcome::Applied {
                key,
                value,
                snapshot,
            }) => {
                self.settle_drag_pending(&key, &value);
                self.client.adopt_settings(snapshot);
            }
            DragWriteReply::Outcome(DragWriteOutcome::Failed { key, value, error }) => {
                self.settle_drag_pending(&key, &value);
                // The refused value may have left the cache behind the server: resync it on the
                // control worker, never on this thread. The write error is the one the user
                // needs; a resync that cannot be queued is reported with it.
                match self.submit_job(SettingsJob::RefreshSettings, JobFollow::None) {
                    Ok(()) => errors.push(error),
                    Err(resync) => errors.push(format!("{error} (resync failed: {resync})")),
                }
            }
        }
    }

    /// Forgets an acknowledged value unless a newer one was queued behind it. The preview is
    /// released once nothing is queued and the drag has ended.
    fn settle_drag_pending(&mut self, key: &str, value: &SettingValue) {
        remove_acknowledged(&mut self.drag_pending, key, value);
        if self.drag_pending.is_empty() && self.drag_write.is_none() {
            self.drag_preview = None;
        }
    }

    /// Starts one authoritative settings read on a worker, so a hung control bus cannot stall the
    /// reactor. A wake during a read marks it stale and one more read runs after it lands.
    pub(crate) fn request_settings_refresh(
        &mut self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if self.settings_refresh.is_some() {
            self.settings_refresh_stale = true;
            return Ok(());
        }
        let queued = self
            .settings_refresher
            .as_ref()
            .and_then(crate::control::SettingsRefresher::request)
            .or_else(|| {
                // First read, or the worker stopped: start one and queue this read on it.
                self.settings_refresher = crate::control::SettingsRefresher::start().ok();
                self.settings_refresher
                    .as_ref()
                    .and_then(crate::control::SettingsRefresher::request)
            });
        if let Some(receiver) = queued {
            self.settings_refresh = Some(receiver);
            return Ok(());
        }
        if let Ok(receiver) = crate::control::spawn_settings_refresh() {
            self.settings_refresh = Some(receiver);
            Ok(())
        } else {
            // No thread could start: read on this thread, as before the worker existed.
            // Mirror `poll_settings_refresh`: a snapshot equal to the cache needs no
            // projection. The clone runs only on this failed-spawn fallback, never per tick.
            let before = self.client.settings().cloned();
            self.client.refresh_settings().map_err(control_error)?;
            if self.is_obscured() {
                return Ok(());
            }
            let unchanged = before.as_ref().is_some_and(|before| {
                self.client.settings().is_some_and(|current| {
                    current == before && self.settled_settings.as_ref() == Some(current)
                })
            });
            if unchanged {
                return Ok(());
            }
            self.settle(document)
        }
    }

    /// Adopts a finished settings read. A snapshot older than the cache is ignored; a newer one
    /// is projected unless the window is hidden (the uncover turn projects it).
    fn poll_settings_refresh(
        &mut self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let Some(receiver) = self.settings_refresh.as_ref() else {
            return Ok(());
        };
        let outcome = match receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => {
                Err("settings refresh worker ended without a result".to_owned())
            }
        };
        self.settings_refresh = None;
        if std::mem::take(&mut self.settings_refresh_stale) {
            self.request_settings_refresh(document)?;
        }
        let snapshot = outcome?;
        // A revision alone does not identify content: a restarted service can republish a
        // revision with different values. Compare the cached snapshot too, so an equal revision
        // with changed content still settles. The comparison runs once per completed read, not
        // per tick, and the setting map is small. A missing cache or a newer revision still
        // settles; a stale one is refused by `adopt`. The settled snapshot must match the cache
        // as well: an identical read after a failed settle retries instead of being skipped.
        let unchanged = self.client.settings().is_some_and(|current| {
            *current == snapshot && self.settled_settings.as_ref() == Some(current)
        });
        if self.client.adopt_settings(snapshot) && !unchanged && !self.is_obscured() {
            self.settle(document)?;
        }
        Ok(())
    }

    /// Adopts the complete settings snapshot a bus signal carried. `adopt_settings` refuses a
    /// snapshot older than the cache, so a live drag preview is never regressed; an equal
    /// snapshot still settles when the document has not projected it yet.
    pub(crate) fn adopt_settings_signal(
        &mut self,
        snapshot: flamewm_api::settings::SettingsSnapshot,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let unchanged = self.client.settings().is_some_and(|current| {
            *current == snapshot && self.settled_settings.as_ref() == Some(current)
        });
        if self.client.adopt_settings(snapshot) && !unchanged && !self.is_obscured() {
            self.settle(document)?;
        }
        Ok(())
    }

    /// Stops the writer and applies every unacknowledged value synchronously, in arrival order.
    /// The authoritative revision is read first, because the writer may have landed writes the
    /// cache has not seen.
    fn fall_back_to_sync_drag_writes(&mut self) -> Result<(), String> {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            eprintln!("flamewm-settings: drag writer unavailable; drag writes run synchronously");
        });
        self.drag_writer = None;
        let pending = std::mem::take(&mut self.drag_pending);
        if self.drag_write.is_none() {
            self.drag_preview = None;
        }
        if pending.is_empty() {
            return Ok(());
        }
        // Queued on the control worker like every other write, so these cannot overtake a write
        // already queued there, and the worker's cache sees them.
        if self.settings_worker.is_none() {
            // Without a worker the writes run here, and the batch re-reads once first, as it did
            // before the worker existed.
            self.client.refresh_settings().map_err(control_error)?;
        }
        let mut first_error = None;
        // These are older than any write deferred behind them, so they go straight to the worker,
        // then the deferred writes follow in their original order.
        for (key, value) in pending {
            let job = SettingsJob::SetSetting { key, value };
            if let Err(error) = self.submit_job_now(job, JobFollow::None) {
                first_error.get_or_insert(error);
            }
        }
        for error in self.release_deferred_writes() {
            first_error.get_or_insert(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// The value a live drag currently shows, before its coalesced write lands.
    pub(crate) fn drag_value(&self, key: &str) -> Option<i64> {
        self.drag_preview
            .as_ref()
            .filter(|(preview_key, _)| *preview_key == key)
            .map(|(_, value)| *value)
    }

    /// The latest value this client intends for `key`: an unacknowledged queued write wins over
    /// the cache, so dragging back to the cached value still supersedes the queued one.
    fn desired_number(&self, key: &str) -> Option<i64> {
        self.drag_pending
            .iter()
            .rev()
            .find_map(|(queued, value)| match value {
                SettingValue::Percent(percent) if queued.as_str() == key => {
                    Some(i64::from(*percent))
                }
                SettingValue::Integer(integer) if queued.as_str() == key => Some(*integer),
                _ => None,
            })
            .or_else(|| self.number_setting(key))
    }

    /// `taskbarMaterialMode` is `inherit`, which makes the taskbar opacity unavailable.
    pub(crate) fn taskbar_inherits(&self) -> bool {
        self.text_setting("taskbarMaterialMode")
            .map_or(true, |mode| mode == "inherit")
    }

    /// Whether typed keys belong to an open text field or an armed shortcut recorder. Keyboard
    /// focus yields then, so Space, Tab and Enter reach that owner rather than a focused control.
    pub(crate) fn keyboard_captured(&self) -> bool {
        self.hotkey_armed
            || self.nav_search_focused
            || self.font_search_focused
            || self.api_key_draft.is_some()
            || self.exclusions_draft.is_some()
            || self.startup_command.is_some()
            || self.color_picker.is_some()
    }

    pub fn handle_key_event(
        &mut self,
        event: &UiKeyEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // Ctrl+Q closes the window, as KDE systemsettings does (KStandardShortcut::Quit).
        if event.phase == UiKeyPhase::Press
            && event.key.eq_ignore_ascii_case("q")
            && event
                .modifiers
                .iter()
                .any(|modifier| modifier.eq_ignore_ascii_case("ctrl"))
        {
            document.request_close();
            return Ok(());
        }
        // Escape cancels an in-progress monitor gesture without ever applying RandR.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && self.monitor_drag.take().is_some()
        {
            return self.settle(document);
        }
        // Escape during a canvas pointer drag puts the node back where the press found it.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && let Some(drag) = self.canvas_drag.take()
        {
            self.canvas_snap = None;
            self.canvas_hint = None;
            if let Some(canvas) = self.display_canvas.as_mut() {
                *canvas = drag.initial;
            }
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Release
            && event.modifiers.is_empty()
            && self.client.ui().page == SettingsPage::Displays
            && !self.keyboard_captured()
        {
            let focused = document.focused_action().map(str::to_owned);
            if self.display_canvas_key(&event.key, focused.as_deref())? {
                return self.settle(document);
            }
        }
        // Escape clears the sidebar search after following a filtered page as well as while typing.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && (self.nav_search_focused
                || (!self.keyboard_captured() && !self.nav_query.is_empty()))
        {
            self.nav_query.clear();
            self.nav_search_focused = false;
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Release && event.key == "Escape" && self.font_search_focused {
            self.font_query.clear();
            self.font_search_focused = false;
            self.font_page = 0;
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Press
            && !self.keyboard_captured()
            && event.key.eq_ignore_ascii_case("f")
            && event
                .modifiers
                .iter()
                .any(|modifier| modifier.eq_ignore_ascii_case("ctrl"))
        {
            self.execute(SettingsAction::SearchFocus)?;
            return self.settle(document);
        }
        let focused = document.focused_action();
        // Derive every focused-control fact before any branch mutates the document: the branches
        // below need `&mut document` while the `focused` borrow would otherwise still be live.
        // A pointer press does not move keyboard focus, so the pressed-scale flag stands in for
        // it, but another slider that Tab focused owns the arrow keys instead.
        let animation_focused = focused == Some(ANIMATION_SPEED_SLIDER);
        let glass_focused = focused.and_then(glass_slider);
        let integer_focused = focused.and_then(integer_slider);
        let scale_focused = focused == Some(DISPLAY_SCALE_SLIDER)
            || (self.scale_slider_focused
                && glass_focused.is_none()
                && integer_focused.is_none()
                && !animation_focused);
        if event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && !self.keyboard_captured()
            && scale_focused
        {
            if event.key == "Escape" {
                self.scale_slider_focused = false;
                self.scale_drag = None;
                return self.settle(document);
            }
            if event.modifiers.is_empty()
                && matches!(
                    event.key.as_str(),
                    "Left" | "Down" | "Right" | "Up" | "Home" | "End"
                )
            {
                let (output, _, current) = self.scale_selection()?;
                let Some(target) = stepped_slider_key_target(
                    &event.key,
                    i64::from(current),
                    i64::from(DISPLAY_SCALE_MIN),
                    i64::from(DISPLAY_SCALE_MAX),
                    i64::from(DISPLAY_SCALE_STEP),
                ) else {
                    return Ok(());
                };
                let write = match u16::try_from(target) {
                    Ok(target) if target != current => self.submit_job(
                        SettingsJob::SetShellScale {
                            output,
                            percent: target,
                        },
                        JobFollow::None,
                    ),
                    Ok(_) => Ok(()),
                    Err(_) => Err("display scale out of range".to_owned()),
                };
                return self.settle_slider_release(write, document);
            }
        }
        if let Some(slider) = glass_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && !(slider.key == "taskbarOpacityPercent" && self.taskbar_inherits())
            && let Some(current) = self.number_setting(slider.key)
            && let Some(target) =
                slider_key_target(&event.key, current, slider.minimum, slider.maximum)
        {
            let write = if target == current {
                Ok(())
            } else {
                match u8::try_from(target) {
                    Ok(target) => {
                        self.flush_drag_writes()?;
                        self.submit_job(
                            SettingsJob::SetSetting {
                                key: slider.key.to_owned(),
                                value: SettingValue::Percent(target),
                            },
                            JobFollow::None,
                        )
                    }
                    Err(_) => Err("settings slider value out of range".to_owned()),
                }
            };
            return self.settle_slider_release(write, document);
        }
        if let Some(slider) = integer_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && let Ok(current) = self.integer_setting(slider.key)
            && let Some(target) = stepped_slider_key_target(
                if matches!(slider.unit, ValueUnit::Kelvin) {
                    match event.key.as_str() {
                        "Left" | "Up" => "Right",
                        "Right" | "Down" => "Left",
                        "Home" => "End",
                        "End" => "Home",
                        "PageUp" => "PageDown",
                        "PageDown" => "PageUp",
                        key => key,
                    }
                } else {
                    &event.key
                },
                current,
                slider.minimum,
                slider.maximum,
                slider.step,
            )
        {
            let write = if target == current {
                Ok(())
            } else {
                self.flush_drag_writes()?;
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: slider.key.to_owned(),
                        value: SettingValue::Integer(target),
                    },
                    JobFollow::None,
                )
            };
            return self.settle_slider_release(write, document);
        }
        if animation_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && let Ok(current) = self.integer_setting("animationSpeed")
            && let Some(target) = stepped_slider_key_target(
                &event.key,
                current,
                ANIMATION_SPEED_MIN,
                ANIMATION_SPEED_MAX,
                ANIMATION_SPEED_STEP as i64,
            )
        {
            let write = if target == current {
                Ok(())
            } else {
                self.flush_drag_writes()?;
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: "animationSpeed".to_owned(),
                        value: SettingValue::Integer(target),
                    },
                    JobFollow::None,
                )
            };
            return self.settle_slider_release(write, document);
        }
        let mut captured_key = false;
        if event.phase == UiKeyPhase::Release && self.hotkey_armed {
            self.flush_drag_writes()?;
            if let Some(binding) = bare_super_binding(event) {
                self.finish_hotkey_capture(binding)?;
                captured_key = true;
            } else if !is_modifier_key(&event.key) {
                let binding = if event.modifiers.is_empty() {
                    event.key.clone()
                } else {
                    format!("{}+{}", event.modifiers.join("+"), event.key)
                };
                self.finish_hotkey_capture(&binding)?;
                captured_key = true;
            }
        }
        // Every branch above that touched state already projected it. A key no control consumed
        // (modifier-only presses, text routed to a field, arrow keys on an unfocused slider) must
        // not rebuild every page's nodes; only a committed recorder row needs the full settle.
        if captured_key {
            self.settle(document)
        } else {
            Ok(())
        }
    }

    pub fn poll_background(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let mut completion_errors: Vec<String> = self.poll_open_uri().err().into_iter().collect();
        if let Err(error) = self.poll_settings_refresh(document) {
            completion_errors.push(error);
        }
        // Jobs and authoritative writes still land while hidden; only the invisible node writes
        // move to the uncover frame.
        let jobs_changed = self.poll_theme_jobs();
        let fonts_changed = self.poll_font_scan();
        // A failed read keeps the last-good label; only a successful, different label is projected.
        let label_changed = file_manager::apply_probe(
            &mut self.file_manager_label,
            self.file_manager_probe
                .poll()
                .map(|outcome| outcome.unwrap_or_else(|reason| Err(reason.to_owned()))),
        );
        // A probe that produced no value still ends the "running" line, with its reason.
        let gpu_changed = match self.render_probe_worker.poll() {
            Some(outcome) => {
                self.render_probe =
                    Some(outcome.unwrap_or_else(|reason| format!("GPU check: {reason}")));
                true
            }
            None => false,
        };
        // Drag acknowledgements land here, woken by the same completion source as other jobs.
        let (drag_changed, drag_errors) = self.poll_drag_writes();
        completion_errors.extend(drag_errors);
        // A released brightness or scale ends its hold on the WM's publish or at the timeout.
        let holds_changed = self.expire_output_holds();
        // Control-worker replies adopt the state their jobs left, in queue order.
        let (job_changed, job_errors) = self.poll_settings_jobs();
        completion_errors.extend(job_errors);
        // Startup and Default Applications reads land here, woken by the same completion source.
        let xdg_changed = self.xdg_cache.get_mut().poll();
        if let Err(error) = self.poll_display_prompt() {
            completion_errors.push(error);
        }
        if !self.obscured {
            if job_changed {
                // A job reply can move the display pages, the shortcuts or the cursor theme. `settle`
                // projects them, as the reactive reads did before they moved to the worker, and
                // records the projected cache.
                if let Err(error) = self.settle(document) {
                    completion_errors.push(error);
                }
            } else if jobs_changed || fonts_changed || drag_changed || holds_changed || xdg_changed
            {
                match self.sync(document) {
                    Ok(()) => {
                        if drag_changed {
                            // A drag acknowledgement adopts a snapshot outside `settle`.
                            self.note_settled();
                        }
                    }
                    Err(error) => completion_errors.push(error),
                }
            } else {
                if label_changed
                    && let Err(error) =
                        document.text_ref("file-manager-value", &self.file_manager_label)
                {
                    completion_errors.push(error);
                }
                if gpu_changed && let Err(error) = self.sync_render_backend(document) {
                    completion_errors.push(error);
                }
            }
        }
        let result = self
            .wallpaper_chooser
            .as_mut()
            .and_then(file_chooser::WallpaperChooserWorker::poll);
        if let Some(result) = result {
            self.wallpaper_chooser = None;
            let mut wallpaper_changed = false;
            match result {
                Ok(Some(path)) => {
                    self.flush_drag_writes()?;
                    let applied = match import_for_setting(self.chooser_target.media_kind(), &path)
                    {
                        Ok(managed) => match self.chooser_target {
                            // The first write lands before the mode write, so a failed
                            // mode write is still a partial apply that must resync the UI.
                            ChooserTarget::Wallpaper => {
                                // One transaction: the image and its mode land together, and the
                                // old copy is released once the reply shows what names it.
                                let previous = self.text_setting("wallpaper").unwrap_or_default();
                                let changes = vec![
                                    SettingsChange {
                                        key: "wallpaper".to_owned(),
                                        value: Some(SettingValue::Text(managed.clone())),
                                    },
                                    SettingsChange {
                                        key: "wallpaperMode".to_owned(),
                                        value: Some(SettingValue::Text("custom".to_owned())),
                                    },
                                ];
                                let follow = JobFollow::ReleaseManaged {
                                    key: "wallpaper".to_owned(),
                                    previous,
                                    managed: managed.clone(),
                                };
                                self.submit_settings_changes(changes, follow)
                            }
                            ChooserTarget::LockBackground => self
                                .replace_managed_copy("lockBackgroundImage", managed)
                                .and_then(|()| {
                                    wallpaper_changed = true;
                                    self.apply_text("lockBackgroundMode", "custom".to_owned())
                                }),
                            ChooserTarget::Avatar => {
                                self.replace_managed_copy("avatarImage", managed)
                            }
                            ChooserTarget::StartIcon => {
                                self.replace_managed_copy("customStartIcon", managed)
                            }
                        },
                        Err(error) => Err(error),
                    };
                    match applied {
                        Ok(()) => wallpaper_changed = true,
                        Err(error) => completion_errors.push(error),
                    }
                }
                Ok(None) => {}
                Err(error) => completion_errors.push(error),
            }
            if wallpaper_changed && !self.obscured {
                self.settle(document)?;
            }
        }
        if completion_errors.is_empty() {
            Ok(())
        } else {
            Err(completion_errors.join("; "))
        }
    }

    /// Clears the inline error and projects the authoritative snapshots. Called
    /// only after a request succeeded.
    /// Reloads this window's cursor owners when the resolved `cursorTheme` changed. A failed
    /// reload keeps the previous theme (rollback) and is retried at the next settings snapshot.
    pub(crate) fn sync_cursor_theme(&mut self) {
        let Ok(requested) = self.text_setting("cursorTheme") else {
            return;
        };
        // Resolution stats theme directories; once this exact request was dealt with, only a
        // change of `cursorTheme` can make it stale. A failed load clears the request so the
        // next settle retries it.
        if self.applied_cursor_request.as_deref() == Some(requested.as_str()) {
            return;
        }
        let search_path = std::env::var("XCURSOR_PATH").unwrap_or_default();
        let Some(theme) = flamewm_session_core::cursor_theme_reload(
            self.applied_cursor_theme.as_deref(),
            &requested,
            &search_path,
        ) else {
            // `None` means the applied theme already equals the resolved request; remember the
            // request so the next settle does not probe again.
            self.applied_cursor_request = Some(requested);
            return;
        };
        let errors = flamewm_ui_x11::apply_cursor_theme(&theme);
        if errors.is_empty() {
            self.applied_cursor_theme = Some(theme);
            self.applied_cursor_request = Some(requested);
        } else {
            self.applied_cursor_request = None;
        }
        for error in errors {
            eprintln!("settings: cursor theme reload failed: {error}");
        }
    }

    /// Keyboard path of the Displays canvas. Arrows nudge the selected output, Tab cycles
    /// outputs, Enter keeps a dirty layout through the WM transaction, and Escape discards it.
    /// Returns `false` when the key belongs to the focused control instead.
    pub(crate) fn display_canvas_key(
        &mut self,
        key: &str,
        focused: Option<&str>,
    ) -> Result<bool, String> {
        if focused.is_some_and(|action| !action.starts_with("settings.display.")) {
            return Ok(false);
        }
        let dirty = self
            .display_canvas
            .as_ref()
            .is_some_and(display_canvas::CanvasLayout::is_dirty);
        match key {
            "Left" | "Right" | "Up" | "Down" | "Tab" if self.output_count() >= 2 => {
                if self.display_canvas.is_none() {
                    // Built from the mirror the Displays signal keeps current. A commit carries the
                    // canvas generation and the worker refuses it if the topology has moved since.
                    let snapshot = self
                        .client
                        .displays()
                        .ok_or_else(|| "display state unavailable".to_owned())?;
                    let selected = self
                        .client
                        .ui()
                        .selected_output
                        .clone()
                        .ok_or_else(|| "select an active monitor first".to_owned())?;
                    self.display_canvas = Some(display_canvas::CanvasLayout::from_snapshot(
                        snapshot, &selected,
                    )?);
                }
                let canvas = self
                    .display_canvas
                    .as_mut()
                    .ok_or("display canvas missing")?;
                if key == "Tab" {
                    canvas.select_next();
                    let id = canvas.selected_id().clone();
                    self.client.select_output(&id);
                    return Ok(true);
                }
                let dir = match key {
                    "Left" => display_canvas::Dir::Left,
                    "Right" => display_canvas::Dir::Right,
                    "Up" => display_canvas::Dir::Up,
                    _ => display_canvas::Dir::Down,
                };
                canvas.nudge(dir)?;
                Ok(true)
            }
            // X11 names the Return key "Return" (ui-x11 key events); keypad Enter is "KP_Enter".
            "Return" | "KP_Enter" if dirty => {
                self.commit_display_canvas()?;
                Ok(true)
            }
            "Escape" if self.display_canvas.is_some() => {
                self.display_canvas = None;
                Ok(true)
            }
            // With no canvas edit left to discard, Escape declines the pending Keep/Revert change,
            // the same call as the Revert button.
            "Escape" if self.client.ui().pending_display_transaction.is_some() => {
                if let Some(transaction) = self.client.ui().pending_display_transaction {
                    self.resolve_display_prompt(transaction, false)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The canvas to draw or drag: the pending layout if any, else one built from the last WM
    /// snapshot without a round trip.
    pub(crate) fn canvas_source(&self) -> Option<display_canvas::CanvasLayout> {
        self.display_canvas.clone().or_else(|| {
            let snapshot = self.client.displays()?;
            let selected = self.client.ui().selected_output.as_ref()?;
            display_canvas::CanvasLayout::from_snapshot(snapshot, selected).ok()
        })
    }

    /// A canvas built from a fresh WM snapshot, for starting an edit.
    fn fresh_canvas(&mut self) -> Result<display_canvas::CanvasLayout, String> {
        // The mirror is kept current by the Displays signal; the commit's generation check guards
        // against a topology change since this canvas was built.
        let snapshot = self
            .client
            .displays()
            .ok_or_else(|| "display state unavailable".to_owned())?;
        let selected = self
            .client
            .ui()
            .selected_output
            .clone()
            .ok_or_else(|| "select an active monitor first".to_owned())?;
        display_canvas::CanvasLayout::from_snapshot(snapshot, &selected)
    }

    /// Press, move and release on canvas node `index`. Release commits a moved layout through
    /// the keep/revert transaction; a press without movement only selects the output.
    pub(crate) fn handle_canvas_pointer(
        &mut self,
        index: usize,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        match event.phase {
            UiActionPhase::Press => {
                let mut canvas = match self.display_canvas.take() {
                    Some(canvas) => canvas,
                    None => self.fresh_canvas()?,
                };
                if index >= canvas.outputs().len() {
                    self.display_canvas = Some(canvas);
                    return Ok(());
                }
                let start = canvas.outputs()[index].rect;
                canvas.select_index(index);
                let id = canvas.selected_id().clone();
                self.client.select_output(&id);
                self.display_canvas = Some(canvas);
                self.canvas_drag = Some(display_canvas::CanvasDrag {
                    index,
                    pointer: (event.x, event.y),
                    start: (start.x, start.y),
                    moved: false,
                    initial: self
                        .display_canvas
                        .as_ref()
                        .expect("canvas just set")
                        .clone(),
                });
                self.settle(document)
            }
            UiActionPhase::Motion => {
                let Some(drag) = self.canvas_drag.as_mut() else {
                    return Ok(());
                };
                if drag.index != index {
                    return Ok(());
                }
                let dx = event.x - drag.pointer.0;
                let dy = event.y - drag.pointer.1;
                if !drag.moved && dx.abs() + dy.abs() < 4.0 {
                    return Ok(());
                }
                drag.moved = true;
                let start = drag.start;
                let Some(canvas) = self.display_canvas.as_mut() else {
                    return Ok(());
                };
                canvas.clone_from(&drag.initial);
                let (lx, ly) = canvas.px_to_logical(dx, dy);
                let preview = canvas.drag_with_swap(index, (start.0 + lx, start.1 + ly));
                self.canvas_snap = preview.snapped_to;
                self.canvas_hint = Some(
                    if preview.swapped {
                        "Swapped monitor positions"
                    } else if !preview.legal {
                        "Blocked: overlaps a monitor or splits the group"
                    } else if preview.snapped_to.is_some() {
                        "Snapped to an edge"
                    } else {
                        "Free position"
                    }
                    .to_owned(),
                );
                // The drag changes only the canvas preview, its snap and its hint, and those are read
                // by `sync_display_canvas` alone. A full settle would re-walk every section per motion.
                self.error = None;
                self.sync_error(document);
                self.sync_display_canvas(document)
            }
            UiActionPhase::Release => {
                let drag = self.canvas_drag.take();
                self.canvas_snap = None;
                self.canvas_hint = None;
                if drag.is_some_and(|drag| drag.index == index && drag.moved)
                    && self
                        .display_canvas
                        .as_ref()
                        .is_some_and(display_canvas::CanvasLayout::is_dirty)
                {
                    self.commit_display_canvas()?;
                }
                self.settle(document)
            }
            UiActionPhase::Hover => Ok(()),
        }
    }

    /// Commits the canvas layout as one keep/revert arrangement, refusing stale positions.
    fn commit_display_canvas(&mut self) -> Result<(), String> {
        let canvas = self
            .display_canvas
            .clone()
            .ok_or_else(|| "no display layout to keep".to_owned())?;
        // The worker refreshes the topology and refuses a canvas built from another one. A refused
        // or queued commit drops the dragged preview; the stored layout re-projects.
        self.display_canvas = None;
        self.submit_job(
            SettingsJob::SetDisplayArrangement {
                placements: canvas.placements(),
                expected_generation: canvas.generation(),
                now_ms: monotonic_now_ms(),
            },
            JobFollow::Arrangement(
                canvas.arrangement(),
                crate::display_prompt::confirmation_deadline(),
            ),
        )
    }

    pub(crate) fn settle(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.error = None;
        self.sync_cursor_theme();
        self.reconcile_pages();
        self.prepare_font_scan();
        self.normalize_selected_mimes();
        self.sync(document)?;
        self.note_settled();
        Ok(())
    }

    /// Drops a selected MIME row the refreshed selector no longer has, so a list that grows
    /// later cannot revive it. Only the `&mut` projection paths call this: the `&self` read
    /// clamps for display and must not write. Reading selectors only while the page is visible
    /// matches `sync_defaults_selectors`, so other pages pay nothing.
    fn normalize_selected_mimes(&mut self) {
        if self.client.ui().page != SettingsPage::Defaults {
            return;
        }
        let selectors = self.xdg_cache.borrow_mut().defaults_selectors();
        for (slot, selector) in selectors.iter().enumerate() {
            let Ok(group) = selector else {
                continue;
            };
            let row = selected_mime(&self.selected_mime, slot, group.mimes.len());
            if let Some(selected) = self.selected_mime.get_mut(slot) {
                *selected = row;
            }
        }
    }

    /// Records that the current cache is projected, so an identical read can be skipped. A hidden
    /// window defers document writes, so it is recorded only after the uncover settle.
    fn note_settled(&mut self) {
        if self.obscured {
            return;
        }
        if self.settled_settings.as_ref() != self.client.settings() {
            self.settled_settings = self.client.settings().cloned();
        }
    }

    /// Tracks the window's obscured state. Returns true only on the hidden-to-visible transition,
    /// the one frame that must flush every projection deferred while the window was hidden.
    pub(crate) fn set_obscured(&mut self, obscured: bool) -> bool {
        let uncovered = self.obscured && !obscured;
        self.obscured = obscured;
        uncovered
    }

    #[must_use]
    pub(crate) fn is_obscured(&self) -> bool {
        self.obscured
    }

    /// Projects the explicit Default Applications selectors: each MIME type's effective handler,
    /// the primary type's choices, and the pending group-scope preview.
    pub(crate) fn sync_defaults_selectors(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let accent = self.accent()?;
        let mut cache = self.xdg_cache.borrow_mut();
        let selectors = cache.defaults_selectors();
        for slot in 0..crate::default_apps_page::GROUPS.len() {
            let mut has_handler = false;
            match selectors.get(slot) {
                Some(Ok(group)) => {
                    let primary = group.mimes.first();
                    document.text(
                        &format!("defaults-value-{slot}"),
                        primary.map_or_else(
                            || "Unavailable".to_owned(),
                            |mime| effective_handler_text(&mime.current),
                        ),
                    )?;
                    let selected_row = selected_mime(&self.selected_mime, slot, group.mimes.len());
                    for mime_slot in 0..DEFAULTS_MIME_SLOTS {
                        let id = format!("defaults-type-{slot}-{mime_slot}");
                        if let Some(mime) = group.mimes.get(mime_slot) {
                            document.visible(&id, true)?;
                            document.text(
                                &id,
                                format!("{}: {}", mime.mime, effective_handler_text(&mime.current)),
                            )?;
                            document.attribute(
                                &id,
                                "aria-pressed",
                                if mime_slot == selected_row {
                                    "true"
                                } else {
                                    "false"
                                },
                            )?;
                            highlight_segment(
                                &mut *document,
                                &id,
                                mime_slot == selected_row,
                                accent,
                            )?;
                        } else {
                            document.visible(&id, false)?;
                        }
                    }
                    has_handler = primary
                        .and_then(|mime| effective_handler_id(&mime.current))
                        .is_some();
                    let selected = group.mimes.get(selected_row);
                    let selected_current =
                        selected.and_then(|mime| effective_handler_id(&mime.current));
                    for choice_slot in 0..DEFAULTS_CHOICE_SLOTS {
                        let id = format!("defaults-choice-{slot}-{choice_slot}");
                        if let Some(choice) =
                            selected.and_then(|mime| mime.choices.get(choice_slot))
                        {
                            document.visible(&id, true)?;
                            document.text_ref(&id, &choice.name)?;
                            document.attribute(
                                &id,
                                "aria-pressed",
                                if selected_current == Some(choice.id.as_str()) {
                                    "true"
                                } else {
                                    "false"
                                },
                            )?;
                        } else {
                            document.visible(&id, false)?;
                        }
                    }
                }
                other => {
                    let message = match other {
                        Some(Err(error)) => error.clone(),
                        _ => "Unavailable".to_owned(),
                    };
                    document.text(&format!("defaults-value-{slot}"), message)?;
                    for mime_slot in 0..DEFAULTS_MIME_SLOTS {
                        document.visible(&format!("defaults-type-{slot}-{mime_slot}"), false)?;
                    }
                    for choice_slot in 0..DEFAULTS_CHOICE_SLOTS {
                        document
                            .visible(&format!("defaults-choice-{slot}-{choice_slot}"), false)?;
                    }
                }
            }
            let scope = cache.scope_preview(slot).map_or_else(String::new, |scope| {
                format!(
                    "Applies to {}; leaves {}",
                    mime_list(&scope.changes),
                    mime_list(&scope.unsupported)
                )
            });
            document.text(&format!("defaults-scope-{slot}"), scope)?;
            document.visible(&format!("defaults-preview-{slot}"), has_handler)?;
            document.visible(&format!("defaults-group-{slot}"), has_handler)?;
        }
        Ok(())
    }

    /// Page-switch projection: the nodes a page change can alter. A full `settle` walks every
    /// page's nodes, but the settings/displays/panels snapshots and the nav query are unchanged
    /// here; `sync_nodes` writes everything else from those same values.
    /// Page and appearance-tab visibility, plus the live XDG projection of the two pages that need it.
    /// Startup and Defaults read XDG state only while visible (memoized per XDG stamp, see `xdg_cache`).
    pub(crate) fn sync_page_visibility(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        for tab in AppearanceTab::ALL {
            document.visible(
                &format!("page-{}", tab.node()),
                self.client.ui().page == SettingsPage::Appearance && self.appearance_tab == tab,
            )?;
        }
        for (name, page) in crate::actions::PAGE_NAMES {
            document.visible(&format!("page-{name}"), self.client.ui().page == page)?;
        }
        // These two pages project live XDG state only while visible, exactly as in `sync_nodes`.
        match self.client.ui().page {
            SettingsPage::Startup => self.sync_startup(document)?,
            SettingsPage::Defaults => self.sync_defaults_selectors(document)?,
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn sync_page(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.error = None;
        self.sync_error(document);
        self.sync_nav_selection_position(document)?;
        let selected = NAV_PAGES[self.nav_index()].0;
        let accent_text = match self.setting_value("accent") {
            Some(SettingValue::Text(value)) => Some(value.as_str()),
            _ => None,
        };
        let accent = accent_text.map(solid_color).transpose()?;
        self.project_nav_search(
            document,
            selected,
            accent_text,
            accent.map(flamewm_ui_x11::on_accent_color),
        )?;
        self.sync_page_visibility(document)?;
        self.normalize_selected_mimes();
        if self.client.ui().page == SettingsPage::Fonts {
            self.sync_font_picker(document)?;
        }
        Ok(())
    }

    /// Clamps both page cursors to the authoritative snapshots and stamps them with the
    /// current display generation. Runs after every successful refresh or action.
    pub(crate) fn reconcile_pages(&mut self) {
        let generation = self
            .client
            .displays()
            .map_or(0, |snapshot| snapshot.generation);
        let output_pages = page_count(self.output_count(), OUTPUT_PAGE_SLOTS);
        let mode_pages = page_count(self.client.display_mode_count(), DISPLAY_MODE_SLOTS);
        self.pages = DisplayPages {
            generation: Some(generation),
            output_page: self.pages.output_page.min(output_pages.saturating_sub(1)),
            mode_page: self.pages.mode_page.min(mode_pages.saturating_sub(1)),
        };
    }

    pub(crate) fn output_count(&self) -> usize {
        self.client
            .displays()
            .map_or(0, |snapshot| snapshot.outputs.len())
    }

    /// Stable visual left-to-right ordering derived from actual `RandR` geometry,
    /// not X server enumeration order. Output IDs remain the native authority.
    pub(crate) fn ordered_output_indices(&self) -> Vec<usize> {
        let Some(snapshot) = self.client.displays() else {
            return vec![];
        };
        let mut indices: Vec<_> = (0..snapshot.outputs.len()).collect();
        // The key is built once per output: `sort_by_key` rebuilt it (and re-tested the
        // geometry validity three times) for every comparison.
        indices.sort_by_cached_key(|&i| {
            let o = &snapshot.outputs[i];
            if o.geometry.is_valid() {
                (false, o.geometry.x, o.geometry.y, i)
            } else {
                (true, i32::MAX, i32::MAX, i)
            }
        });
        indices
    }

    fn output_page_index_in(&self, order: &[usize], slot: usize) -> Option<usize> {
        let absolute = self
            .pages
            .output_page
            .checked_mul(OUTPUT_PAGE_SLOTS)?
            .checked_add(slot)?;
        order.get(absolute).copied()
    }

    /// [`Self::output_page_slot`] for a caller that already has the visual order, so a loop over
    /// slots sorts once instead of once per slot.
    pub(crate) fn output_page_slot_in(
        &self,
        order: &[usize],
        slot: usize,
    ) -> Option<&flamewm_api::display::OutputSnapshot> {
        self.client
            .displays()?
            .outputs
            .get(self.output_page_index_in(order, slot)?)
    }

    /// Output row `slot` in visual left-to-right order; page/slot and the
    /// selection/drag input path MUST use this same mapping.
    pub(crate) fn output_page_slot(
        &self,
        slot: usize,
    ) -> Option<&flamewm_api::display::OutputSnapshot> {
        self.output_page_slot_in(&self.ordered_output_indices(), slot)
    }

    /// Writes the chosen handler for the selected MIME row of group `slot`. The caller drops the
    /// XDG projections whatever this returns, because a failed write can still have changed a file.
    fn confirm_default_mime(&self, slot: usize, choice: usize) -> Result<(), String> {
        let settings = application_settings()?;
        let selector = default_apps_page::selector_with(&settings, slot)?;
        let selected_row = selected_mime(&self.selected_mime, slot, selector.mimes.len());
        let mime = selector
            .mimes
            .get(selected_row)
            .or_else(|| selector.mimes.first())
            .ok_or("defaults row has no MIME type")?;
        let handler = mime
            .choices
            .get(choice)
            .ok_or("unknown defaults handler choice")?;
        default_apps_page::confirm_mime_with(&settings, slot, mime.mime, &handler.id).map(|_| ())
    }

    /// Applies the previewed (or primary) handler to every MIME type of group `slot` it declares.
    /// The caller drops the XDG projections whatever this returns, as for `confirm_default_mime`.
    fn confirm_default_group(&self, slot: usize) -> Result<(), String> {
        let settings = application_settings()?;
        let selector = default_apps_page::selector_with(&settings, slot)?;
        let preview = self
            .xdg_cache
            .borrow()
            .scope_preview(slot)
            .map(|scope| scope.handler_id.clone());
        let handler = match preview {
            Some(handler) => handler,
            None => primary_handler_id(&selector)?,
        };
        default_apps_page::confirm_group_with(&settings, slot, &handler).map(|_| ())
    }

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
                let result = self.confirm_default_mime(slot, choice);
                self.xdg_cache.borrow_mut().clear();
                result?;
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
        }
        Ok(())
    }
}

/// Whether a live Motion sample may send its coalesced write now. `last` is the key and time of
/// the previous write in this drag. Another key, or no earlier write, is always due.
fn drag_write_is_due(last: Option<(&str, u64)>, key: &str, now: u64) -> bool {
    match last {
        Some((last_key, last_ms)) if last_key == key => {
            now.wrapping_sub(last_ms) >= SLIDER_WRITE_INTERVAL_MS
        }
        _ => true,
    }
}

/// Whether a drag Release writes. A throttled Motion sample changes no cache, so a drag that
/// already sent a write must still send its final value: the cached snapshot may match the
/// final value while the authoritative setting holds an earlier sample.
fn drag_release_writes(changed: bool, sent_during_drag: bool) -> bool {
    changed || sent_during_drag
}

/// Opens the XDG application facade for one Default Applications action.
fn application_settings()
-> Result<flamewm_settings_core::xdg_applications::ApplicationSettings, String> {
    flamewm_settings_core::xdg_applications::ApplicationSettings::from_environment()
        .map_err(|error| error.to_string())
}

/// Desktop ID of a group's primary MIME handler, or why a group action cannot run.
fn primary_handler_id(
    selector: &crate::default_apps_page::GroupSelector,
) -> Result<String, String> {
    match selector.mimes.first().map(|mime| &mime.current) {
        Some(EffectiveHandler::Handler { id, .. }) => Ok(id.clone()),
        Some(EffectiveHandler::NotSet) | None => {
            Err("Choose a handler for this MIME type first".to_owned())
        }
        Some(EffectiveHandler::Unavailable(error)) => Err(error.clone()),
    }
}

/// Desktop ID of one MIME type's effective handler, or `None` when it is unset or unavailable.
fn effective_handler_id(current: &EffectiveHandler) -> Option<&str> {
    match current {
        EffectiveHandler::Handler { id, .. } => Some(id.as_str()),
        EffectiveHandler::NotSet | EffectiveHandler::Unavailable(_) => None,
    }
}

/// Human text for one MIME type's effective handler, keeping read failures visible.
fn effective_handler_text(current: &EffectiveHandler) -> String {
    match current {
        EffectiveHandler::Handler { name, .. } => name.clone(),
        EffectiveHandler::NotSet => "Not set".to_owned(),
        EffectiveHandler::Unavailable(error) => format!("Unavailable: {error}"),
    }
}

/// Comma-separated MIME list, or `none` when the scope changes nothing.
fn mime_list(mimes: &[&'static str]) -> String {
    if mimes.is_empty() {
        "none".to_owned()
    } else {
        mimes.join(", ")
    }
}

#[cfg(test)]
mod drag_write_tests {
    use super::*;

    #[test]
    fn first_sample_of_a_drag_is_always_due() {
        assert!(drag_write_is_due(None, "animationSpeed", 1_000));
    }

    #[test]
    fn samples_inside_the_interval_coalesce_and_the_interval_edge_is_due() {
        let last = Some(("opacity", 1_000));
        let edge = 1_000 + SLIDER_WRITE_INTERVAL_MS;
        assert!(!drag_write_is_due(last, "opacity", 1_000));
        assert!(!drag_write_is_due(last, "opacity", edge - 1));
        assert!(drag_write_is_due(last, "opacity", edge));
    }

    #[test]
    fn a_different_key_is_never_throttled_by_another_slider() {
        let last = Some(("opacity", 1_000));
        assert!(drag_write_is_due(last, "blur", 1_000));
    }

    #[test]
    fn release_writes_when_the_snapshot_changed_or_a_drag_write_was_sent() {
        assert!(drag_release_writes(true, false));
        assert!(drag_release_writes(false, true));
        assert!(!drag_release_writes(false, false));
    }

    #[test]
    fn release_after_throttled_samples_still_writes_the_final_value() {
        // A write of 60 went out at t=0 and the cached snapshot still says 40, so the Release
        // value 40 matches the cache (changed=false). A throttled sample at t=50 changed nothing.
        // Release must still write, because the authoritative setting holds 60.
        let sent = Some(("opacity", 0));
        assert!(!drag_write_is_due(sent, "opacity", 50));
        assert!(drag_release_writes(false, sent.is_some()));
    }

    /// Sequence A, B, A: the second A supersedes the first in the queue, and every
    /// acknowledgement removes only its own entry, so the queue drains once all three land.
    #[test]
    fn settle_sequence_a_b_a_drains_the_queue() {
        let mut pending: Vec<(String, u8)> = Vec::new();
        queue_latest(&mut pending, "a", 1);
        queue_latest(&mut pending, "b", 2);
        queue_latest(&mut pending, "a", 1);
        assert_eq!(pending, vec![("b".to_owned(), 2), ("a".to_owned(), 1)]);
        // The first A is acknowledged while B and the second A are still queued.
        remove_acknowledged(&mut pending, "a", &1);
        assert_eq!(pending, vec![("b".to_owned(), 2)]);
        remove_acknowledged(&mut pending, "b", &2);
        assert_eq!(pending.len(), 0);
        // A stale acknowledgement for a value no longer queued changes nothing.
        remove_acknowledged(&mut pending, "a", &1);
        assert_eq!(pending.len(), 0);
    }
}
