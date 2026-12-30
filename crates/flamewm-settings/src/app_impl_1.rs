//! Split from `lib.rs` (`app_impl_1`); see crate docs.

use super::*;

mod canvas;
mod defaults_text;
mod drag;
mod execute;
mod key;
mod pages;
mod poll;
mod refresh;

/// Fixed inline slots of the Default Applications markup: MIME rows per group and handler
/// choices projected for the selected MIME. Bounded so the template needs no dynamic nodes.
const DEFAULTS_MIME_SLOTS: usize = 6;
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
            defaults_menu: None,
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
        self.prepare_font_scan_if_shown();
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
}
