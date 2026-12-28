//! Split from `lib.rs` (`app_impl_2`); see crate docs.

use super::*;
use crate::settings_jobs::JobFollow;
use flamewm_api::settings::SettingsChange;
use flamewm_settings_core::SettingsJob;

/// Projects one visible theme row, writing only the nodes whose cached key changed. A row
/// whose name and preview keys match `row` issues no write.
fn project_theme_row(
    document: &mut impl UiDocumentAccess,
    kind: theme_picker::PickerKind,
    slot: usize,
    item: &theme_picker::ThemeItem,
    row: &mut theme_picker::Cached<theme_picker::RowState>,
) -> Result<(), String> {
    let node = kind.node();
    let nodes = theme_picker::row_images(kind);
    // The cache entry is taken out first, so a failed write leaves the row Unknown and the next
    // projection rewrites it rather than trusting a half-applied state.
    let mut state = if let theme_picker::Cached::Shown(state) =
        std::mem::replace(row, theme_picker::Cached::Unknown)
    {
        state
    } else {
        document.visible(&format!("{node}-row-{slot}"), true)?;
        theme_picker::RowState {
            name: None,
            previews: vec![theme_picker::Cached::Unknown; nodes],
        }
    };
    if state.name.as_deref() != Some(item.name.as_str()) {
        document.text_ref(&format!("{node}-name-{slot}"), &item.name)?;
        state.name = Some(item.name.clone());
    }
    for (index, preview_state) in state.previews.iter_mut().enumerate().take(nodes) {
        let preview = theme_picker::preview_node(kind, slot, index);
        let want = item.previews.get(index);
        let unchanged = match (&*preview_state, want) {
            (theme_picker::Cached::Shown(key), Some(image)) => key.matches(image),
            (theme_picker::Cached::Hidden, None) => true,
            _ => false,
        };
        if unchanged {
            continue;
        }
        if let Some(image) = want {
            document.visible(&preview, true)?;
            document.image_rgba8_shared(
                &preview,
                image.source.clone(),
                image.width,
                image.height,
                Arc::clone(&image.pixels),
            )?;
            *preview_state = theme_picker::Cached::Shown(theme_picker::PreviewKey::of(image));
        } else {
            document.visible(&preview, false)?;
            *preview_state = theme_picker::Cached::Hidden;
        }
    }
    *row = theme_picker::Cached::Shown(state);
    Ok(())
}

impl<T: ControlTransport> SettingsApplication<T> {
    pub(crate) fn start_file_chooser(&mut self, target: ChooserTarget) -> Result<(), String> {
        if self.wallpaper_chooser.is_some() {
            return Err("file chooser is already open".to_owned());
        }
        let parent_window = file_chooser::portal_parent_window();
        self.wallpaper_chooser = Some(file_chooser::WallpaperChooserWorker::start(parent_window)?);
        self.chooser_target = target;
        Ok(())
    }

    /// Starts a catalog scan unless one is already in flight. Runs off the UI thread.
    pub fn start_theme_scan(&mut self) {
        if self.theme_scan.is_some() {
            return;
        }
        match theme_picker::start_scan(theme_picker::theme_data_dirs_from_env()) {
            Ok(receiver) => self.theme_scan = Some(receiver),
            Err(error) => self.theme_status = Some(error),
        }
    }

    /// Applies finished scan and install results. Returns true when the view must be projected.
    pub(crate) fn poll_theme_jobs(&mut self) -> bool {
        let mut changed = false;
        match self.theme_scan.as_ref().map(Receiver::try_recv) {
            Some(Ok(registry)) => {
                self.theme_scan = None;
                self.themes = registry;
                // The scan thread's decode temporaries stay resident in its malloc arena after it
                // exits; the registry keeps only the small previews, so trim once here.
                flamewm_ui_x11::release_free_heap();
                changed = true;
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.theme_scan = None;
                self.theme_status = Some("theme scan ended without a result".to_owned());
                changed = true;
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        match self.theme_install.as_ref().map(Receiver::try_recv) {
            Some(Ok(outcome)) => {
                self.theme_install = None;
                self.theme_status = Some(match outcome {
                    Ok(Some(installed)) => {
                        // Rescan so the installed theme appears in the picker.
                        self.theme_scan = None;
                        self.start_theme_scan();
                        format!("Installed {}", installed.id)
                    }
                    Ok(None) => "Install cancelled".to_owned(),
                    Err(error) => error,
                });
                changed = true;
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.theme_install = None;
                self.theme_status = Some("theme install ended without a result".to_owned());
                changed = true;
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        changed
    }

    pub(crate) fn start_theme_install(&mut self, folder: bool) -> Result<(), String> {
        if self.theme_install.is_some() {
            return Err("a theme install is already running".to_owned());
        }
        let icons_dir = theme_picker::user_icons_dir_from_env()
            .ok_or_else(|| "no user data home: set XDG_DATA_HOME or HOME".to_owned())?;
        let parent_window = file_chooser::portal_parent_window();
        self.theme_install = Some(theme_picker::start_install(
            icons_dir,
            folder,
            parent_window,
        )?);
        self.theme_status = Some("Choose a theme archive or folder".to_owned());
        Ok(())
    }

    /// A row action for a closed picker is rejected.
    pub(crate) fn require_open_theme_picker(
        &self,
        kind: theme_picker::PickerKind,
    ) -> Result<(), String> {
        match self.theme_picker {
            Some(open) if open == kind => Ok(()),
            _ => Err(format!("the {} theme picker is not open", kind.word())),
        }
    }

    pub(crate) fn sync_theme_pickers(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let projected = self.open_picker_rows.get();
        // Every write is compared against the typed state the document already holds, so an
        // unchanged row, count or container issues nothing. Projection inputs are the open
        // picker and the registry only; a settings snapshot tick with no picker change is a no-op.
        let mut cache = self.theme_rows.borrow_mut();
        for kind in [
            theme_picker::PickerKind::Icon,
            theme_picker::PickerKind::Cursor,
        ] {
            let open = self.theme_picker == Some(kind);
            let node = kind.node();
            let picker = cache.picker_mut(kind);
            if picker.open != Some(open) {
                document.visible(&format!("{node}-picker"), open)?;
                picker.open = Some(open);
            }
            if !open {
                // A closed picker hides its rows once, on the settle that closes it. Rows already
                // hidden in the cache are not rewritten while it stays closed.
                if projected == Some(kind) {
                    for (slot, row) in picker
                        .rows
                        .iter_mut()
                        .enumerate()
                        .take(theme_picker::THEME_ROW_SLOTS)
                    {
                        if !matches!(*row, theme_picker::Cached::Hidden) {
                            document.visible(&format!("{node}-row-{slot}"), false)?;
                            *row = theme_picker::Cached::Hidden;
                        }
                    }
                }
                continue;
            }
            let items = self.themes.items(kind);
            let shown = items.len().min(theme_picker::THEME_ROW_SLOTS);
            let count = if shown < items.len() {
                format!("first {shown} of {} themes", items.len())
            } else {
                format!("{} themes", items.len())
            };
            if picker.count.as_deref() != Some(count.as_str()) {
                document.text_ref(&format!("{node}-count"), &count)?;
                picker.count = Some(count);
            }
            // Rows and their images are uploaded only while the picker is open; a
            // closed picker keeps its previews in the registry, not in the document.
            for (slot, row) in picker
                .rows
                .iter_mut()
                .enumerate()
                .take(theme_picker::THEME_ROW_SLOTS)
            {
                match items.get(slot) {
                    Some(item) => {
                        project_theme_row(document, kind, slot, item, row)?;
                    }
                    None => {
                        if !matches!(*row, theme_picker::Cached::Hidden) {
                            document.visible(&format!("{node}-row-{slot}"), false)?;
                            *row = theme_picker::Cached::Hidden;
                        }
                    }
                }
            }
        }
        drop(cache);
        self.open_picker_rows.set(self.theme_picker);
        Ok(())
    }

    /// Points the text setting `key` at `managed` (empty clears it), then deletes the previous
    /// managed copy once nothing else names it.
    pub(crate) fn replace_managed_copy(
        &mut self,
        key: &str,
        managed: String,
    ) -> Result<(), String> {
        let previous = self.text_setting(key).unwrap_or_default();
        let follow = JobFollow::ReleaseManaged {
            key: key.to_owned(),
            previous,
            managed: managed.clone(),
        };
        self.apply_text_then(key, managed, follow)
    }

    /// Deletes the managed copy `previous` after `key` moved from it to `current`. Imports are
    /// content-addressed, so one file can back several settings: it stays while any other stored
    /// text value names it. Unmanaged and empty paths are left alone by `remove_managed_media`.
    pub(crate) fn release_managed_copy(
        &self,
        key: &str,
        previous: &str,
        current: &str,
    ) -> Result<(), String> {
        if previous == current || previous.is_empty() {
            return Ok(());
        }
        // No cached snapshot means nothing proves the copy unused, so keep it.
        let Some(snapshot) = self.client.settings() else {
            return Ok(());
        };
        let referenced_elsewhere = snapshot.values.iter().any(|(other, value)| {
            other.as_str() != key && matches!(value, SettingValue::Text(text) if text == previous)
        });
        if referenced_elsewhere {
            return Ok(());
        }
        remove_managed_media(previous)
    }

    pub(crate) fn apply_text(&mut self, key: &str, value: String) -> Result<(), String> {
        self.apply_text_then(key, value, JobFollow::None)
    }

    /// Queues a text write; `follow` runs once the write's reply is adopted.
    pub(crate) fn apply_text_then(
        &mut self,
        key: &str,
        value: String,
        follow: JobFollow,
    ) -> Result<(), String> {
        // Accent has no switch: choosing one turns its progressive-disclosure switch on in the same
        // transaction, so the chosen colour applies (switch off resolves accent to the default).
        let enable_animations = ANIMATION_STYLE_ROWS.iter().any(|(style, _)| *style == key)
            && value != "none"
            && matches!(
                self.setting_value("animationsEnabled"),
                Some(SettingValue::Boolean(false))
            );
        let mut changes = vec![SettingsChange {
            key: key.to_owned(),
            value: Some(SettingValue::Text(value)),
        }];
        // A disabled legacy global switch projects every style as None. Preserve that
        // visible state for the other effects when enabling the selected style.
        if enable_animations {
            changes.push(SettingsChange {
                key: "animationsEnabled".to_owned(),
                value: Some(SettingValue::Boolean(true)),
            });
            for (other, _) in ANIMATION_STYLE_ROWS {
                if other != key {
                    changes.push(SettingsChange {
                        key: other.to_owned(),
                        value: Some(SettingValue::Text("none".to_owned())),
                    });
                }
            }
        }
        if key == "accent" && !self.bool_setting("accentCustom") {
            changes.push(SettingsChange {
                key: "accentCustom".to_owned(),
                value: Some(SettingValue::Boolean(true)),
            });
        }
        // Enabling the former shared switch must not revive the other effect's
        // stored style. Its explicit None selection remains independent.
        if matches!(key, "minimizeAnimation" | "maximizeAnimation")
            && matches!(
                self.setting_value("minimizeMaximizeCustom"),
                Some(SettingValue::Boolean(false))
            )
        {
            let other_gate = if key == "minimizeAnimation" {
                "maximizeAnimationEnabled"
            } else {
                "minimizeAnimationEnabled"
            };
            changes.push(SettingsChange {
                key: other_gate.to_owned(),
                value: Some(SettingValue::Boolean(false)),
            });
        }
        for &gate in animation_style_gates(key) {
            // The API snapshot resolves disabled groups to defaults. Always write the
            // gate, because the stored value can differ from the projected one.
            changes.push(SettingsChange {
                key: gate.to_owned(),
                value: Some(SettingValue::Boolean(true)),
            });
        }
        self.submit_settings_changes(changes, follow)
    }

    /// Queues one transaction of setting writes, after this thread's pending drag writes land.
    pub(crate) fn submit_settings_changes(
        &mut self,
        changes: Vec<SettingsChange>,
        follow: JobFollow,
    ) -> Result<(), String> {
        self.flush_drag_writes()?;
        self.submit_job(SettingsJob::ApplySettings(changes), follow)
    }

    /// True when a progressive-disclosure group's switch is on (`settings_groups::is_group_custom`).
    pub(crate) fn group_custom(&self, group: &str) -> bool {
        self.client
            .settings()
            .is_some_and(|snapshot| flamewm_api::settings_groups::is_group_custom(snapshot, group))
    }

    pub(crate) fn open_color_picker(&self) -> Result<&ColorPicker, String> {
        self.color_picker
            .as_ref()
            .ok_or_else(|| "colour picker is not open".to_owned())
    }

    /// Edits the API key draft from typed text: printable characters append, Backspace
    /// deletes, Escape discards the draft, Enter saves a valid value (an invalid one stays
    /// in the field with its inline message and writes nothing).
    pub(crate) fn api_key_text(&mut self, text: &str) {
        // Enter submits only as its own key event. A line break inside pasted text is wrapped text:
        // submitting there would save the truncated head and silently drop the rest.
        let whole_key = text.chars().nth(1).is_none();
        for ch in text.chars() {
            match ch {
                '\u{1b}' => {
                    self.api_key_draft = None;
                    return;
                }
                '\n' | '\r' if whole_key => {
                    if let Err(error) = self.apply_api_key_draft() {
                        self.error = Some(error);
                    }
                    if self.api_key_draft.is_none() {
                        return;
                    }
                }
                '\u{8}' => {
                    if let Some(draft) = self.api_key_draft.as_mut() {
                        draft.buffer.pop();
                        draft.error = None;
                    }
                }
                ch if !ch.is_control() => {
                    if let Some(draft) = self.api_key_draft.as_mut()
                        && draft.buffer.chars().count()
                            < flamewm_api::settings::ASSISTANT_API_KEY_MAX_CHARS
                    {
                        draft.buffer.push(ch);
                        draft.error = None;
                    }
                }
                _ => {}
            }
        }
    }

    /// Saves the trimmed draft when it is a valid `assistant.apiKey`; an empty draft clears the key
    /// to the built-in default. Otherwise shows the message inline and writes nothing.
    pub(crate) fn apply_api_key_draft(&mut self) -> Result<(), String> {
        let Some(draft) = self.api_key_draft.as_mut() else {
            return Ok(());
        };
        let value = draft.buffer.trim().to_owned();
        if let Some(message) = flamewm_api::settings::assistant_api_key_error(&value) {
            draft.error = Some(message.to_owned());
        } else {
            self.api_key_draft = None;
            self.apply_text("assistant.apiKey", value)?;
        }
        Ok(())
    }

    /// Projects the API key field: the draft with a caret while editing, else the saved key masked
    /// to its first 8 characters (the built-in label when unset), plus the inline message.
    pub(crate) fn sync_api_key(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let (text, error) = if let Some(draft) = &self.api_key_draft {
            (format!("{}|", draft.buffer), draft.error.clone())
        } else {
            let saved = self.text_setting("assistant.apiKey").unwrap_or_default();
            (masked_api_key(&saved), None)
        };
        document.text("assistant-api-key", text)?;
        optional_text(
            document,
            "assistant-api-key-error",
            error.unwrap_or_else(|| "\u{200b}".to_owned()),
        );
        Ok(())
    }

    /// Edits the sidebar search from typed text. Enter opens the first matching page and clears the
    /// filter, so the selection indicator returns; Escape clears the filter and leaves the field.
    pub(crate) fn nav_search_text(&mut self, text: &str) -> Result<(), String> {
        if apply_search_keys(&mut self.nav_query, &mut self.nav_search_focused, text)
            && let Some(slug) = SearchNeedle::new(&self.nav_query).first_match()
        {
            self.nav_query.clear();
            self.execute(parse_action(&format!("settings.page.{slug}"))?)?;
        }
        Ok(())
    }

    /// Applies typed keys to the picker: Escape closes, Enter applies, Backspace
    /// edits and hex digits append only while the field is focused.
    pub(crate) fn color_picker_text(&mut self, text: &str) -> Result<(), String> {
        for ch in text.chars() {
            match ch {
                '\u{1b}' => {
                    self.color_picker = None;
                    return Ok(());
                }
                '\n' | '\r' => self.apply_picker_buffer()?,
                '\u{8}' => {
                    if let Some(picker) = self.color_picker.as_mut().filter(|picker| picker.focused)
                    {
                        picker.buffer.pop();
                        picker.error = None;
                    }
                }
                ch if ch == '#' || ch.is_ascii_hexdigit() => {
                    if let Some(picker) = self
                        .color_picker
                        .as_mut()
                        .filter(|picker| picker.focused && picker.buffer.len() < PICKER_BUFFER_MAX)
                    {
                        picker.buffer.push(ch);
                        picker.error = None;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Writes the buffer as the picker's setting. An invalid buffer is shown inline
    /// and writes nothing.
    pub(crate) fn apply_picker_buffer(&mut self) -> Result<(), String> {
        let picker = self.open_color_picker()?;
        let key = picker.key;
        match parse_hex_color(&picker.buffer) {
            Ok(value) => {
                self.apply_text(key, value.clone())?;
                if let Some(picker) = self.color_picker.as_mut() {
                    picker.buffer = value;
                    picker.error = None;
                }
            }
            Err(message) => {
                if let Some(picker) = self.color_picker.as_mut() {
                    picker.error = Some(message);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn arrange_display(&mut self, side: display_layout::Side) -> Result<(), String> {
        let output = self
            .client
            .ui()
            .selected_output
            .as_ref()
            .ok_or_else(|| "select an active monitor before arranging".to_owned())?
            .clone();
        // Plan from the WM snapshot the Displays signal keeps current. The worker refreshes the
        // topology before it applies, and refuses the plan if the generation has moved.
        let snapshot = self
            .client
            .displays()
            .ok_or_else(|| "display state unavailable".to_owned())?;
        let Some(layout) = display_layout::plan(snapshot, &output, side)? else {
            return Ok(());
        };
        let expected_generation = snapshot.generation;
        // The layout is saved only after the user confirms the applied placement.
        self.submit_job(
            SettingsJob::SetDisplayArrangement {
                placements: display_layout::placements(&layout),
                expected_generation,
                now_ms: monotonic_now_ms(),
            },
            JobFollow::Arrangement(layout, crate::display_prompt::confirmation_deadline()),
        )?;
        self.pending_rotation = None;
        Ok(())
    }

    pub(crate) fn set_primary_display(&mut self) -> Result<(), String> {
        let output = self
            .selected_display()
            .ok_or_else(|| {
                "select an active monitor before changing the primary display".to_owned()
            })?
            .id
            .clone();
        self.pending_arrangement = None;
        self.pending_rotation = None;
        self.display_canvas = None;
        self.submit_job(
            SettingsJob::SetPrimaryDisplay {
                output,
                now_ms: monotonic_now_ms(),
            },
            JobFollow::DisplayBegin(crate::display_prompt::confirmation_deadline()),
        )
    }

    pub(crate) fn set_display_rotation(
        &mut self,
        rotation: flamewm_api::display::Rotation,
    ) -> Result<(), String> {
        let output = self
            .selected_display()
            .ok_or_else(|| "select an active monitor before rotating it".to_owned())?
            .id
            .clone();
        self.pending_arrangement = None;
        self.display_canvas = None;
        self.submit_job(
            SettingsJob::SetDisplayRotation {
                output: output.clone(),
                rotation,
                now_ms: monotonic_now_ms(),
            },
            JobFollow::Rotation(
                output,
                rotation,
                crate::display_prompt::confirmation_deadline(),
            ),
        )
    }

    /// Begins a change to the neighbouring resolution or refresh rate of the selected output.
    /// A step with no neighbour leaves the display untouched.
    pub(crate) fn step_display_mode(
        &mut self,
        step_mode: fn(
            &[flamewm_api::display::DisplayMode],
            ModeId,
            crate::pager::PageStep,
        ) -> Option<ModeId>,
        step: crate::pager::PageStep,
    ) -> Result<(), String> {
        let output = self
            .selected_display()
            .ok_or_else(|| "select an active monitor first".to_owned())?;
        let target = step_mode(&output.modes, output.current_mode, step);
        match target {
            Some(mode) => self.begin_display_mode(mode),
            None => Ok(()),
        }
    }

    pub(crate) fn begin_display_mode(&mut self, mode: ModeId) -> Result<(), String> {
        let now_ms = monotonic_now_ms();
        self.pending_arrangement = None;
        self.pending_rotation = None;
        self.display_canvas = None;
        let output = self
            .client
            .ui()
            .selected_output
            .clone()
            .ok_or_else(|| "select an active monitor first".to_owned())?;
        let expected_generation = self
            .client
            .displays()
            .ok_or_else(|| "display state unavailable".to_owned())?
            .generation;
        self.submit_job(
            SettingsJob::BeginDisplayMode {
                output,
                mode,
                expected_generation,
                now_ms,
            },
            JobFollow::DisplayBegin(crate::display_prompt::confirmation_deadline()),
        )
    }

    pub(crate) fn handle_hotkey(
        &mut self,
        action: &'static str,
        operation: HotkeyOperation,
    ) -> Result<(), String> {
        match operation {
            HotkeyOperation::Capture => {
                self.hotkey_armed = false;
                self.submit_job(
                    SettingsJob::BeginHotkeyCapture(action.to_owned()),
                    JobFollow::ArmHotkey,
                )
            }
            HotkeyOperation::Clear => {
                self.submit_job(SettingsJob::ClearHotkey(action.to_owned()), JobFollow::None)
            }
            HotkeyOperation::Reset => {
                self.submit_job(SettingsJob::ResetHotkey(action.to_owned()), JobFollow::None)
            }
        }
    }

    /// Queues the commit of the open capture as `binding`. Key handling is disarmed while it is in
    /// flight, and a refused commit re-arms it so the capture can be retried.
    fn submit_hotkey_commit(&mut self, binding: &str) -> Result<(), String> {
        self.hotkey_armed = false;
        self.submit_job(
            SettingsJob::CommitHotkeyCapture(binding.to_owned()),
            JobFollow::CommitHotkey,
        )
    }

    /// Commits the armed hotkey capture on a non-modifier key release.
    /// Escape clears the row, Backspace restores its default, and a binding
    /// already used by another row is rejected while the capture stays armed.
    pub(crate) fn finish_hotkey_capture(&mut self, binding: &str) -> Result<(), String> {
        let Some(action) = self
            .client
            .ui()
            .hotkey_capture
            .as_ref()
            .map(|capture| capture.action.clone())
        else {
            self.hotkey_armed = false;
            return Ok(());
        };
        match binding {
            "Backspace" => {
                self.hotkey_armed = false;
                self.submit_job(SettingsJob::CancelHotkeyCapture, JobFollow::None)?;
                self.submit_job(SettingsJob::ResetHotkey(action), JobFollow::None)
            }
            "Escape" => self.submit_hotkey_commit("Escape"),
            _ => {
                if let Some(owner) = self.duplicate_owner(&action, binding) {
                    return Err(format!(
                        "{binding} is already assigned to {}; press another key, Escape clears, Backspace restores the default",
                        shortcut_label(&owner)
                    ));
                }
                self.submit_hotkey_commit(binding)
            }
        }
    }

    /// Another row that already owns `binding`, if any.
    pub(crate) fn duplicate_owner(&self, action: &str, binding: &str) -> Option<String> {
        // Compare canonical chords, so `Super+Shift+Left` and `Shift+Super+Left` (or `Control+Left`
        // and `Ctrl+Left`) count as the same key.
        let wanted = flamewm_api::chord::canonical_chord(binding);
        self.client
            .shortcuts()?
            .bindings
            .iter()
            .find(|(owner, value)| {
                owner.as_str() != action
                    && value.0.as_deref().is_some_and(|assigned| {
                        flamewm_api::chord::canonical_chord(assigned).eq_ignore_ascii_case(&wanted)
                    })
            })
            .map(|(owner, _)| owner.clone())
    }

    pub(crate) fn start_open_uri(&mut self, uri: &'static str) -> Result<(), String> {
        // Do not replace the only receiver for an in-flight opener: its completion
        // carries the only authoritative success/failure result for the user.
        self.poll_open_uri()?;
        if self.pending_open.is_some() {
            return Err(
                "a link is still opening; wait for it to finish before opening another".to_owned(),
            );
        }
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("flamewm-settings-open-uri".to_owned())
            .spawn(move || {
                // A broken handler (portal or D-Bus activation that never answers) must not pin
                // `pending_open` forever: bound the wait and kill the opener at the deadline.
                const OPEN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);
                let outcome = match Command::new("xdg-open")
                    .arg(uri)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        // xdg-open is usually instant; when a handler hangs, probe on a
                        // widening interval instead of a fixed 50 ms tick for 30 s.
                        match flamewm_api::child_wait::wait_until(
                            &mut child,
                            OPEN_DEADLINE,
                            std::time::Duration::from_millis(50),
                            std::time::Duration::from_millis(250),
                        ) {
                            Ok(Some(status)) if status.success() => Ok(()),
                            Ok(Some(status)) => Err(format!(
                                "could not open {uri}: xdg-open exited with {status}"
                            )),
                            Ok(None) => {
                                let _ = child.kill();
                                let _ = child.wait();
                                Err(format!("could not open {uri}: xdg-open timed out"))
                            }
                            Err(error) => Err(format!("could not open {uri}: {error}")),
                        }
                    }
                    Err(error) => Err(format!("could not open {uri}: {error}")),
                };
                file_chooser::publish_background_completion(&sender, outcome);
            })
            .map_err(|error| format!("could not start link opener: {error}"))?;
        self.pending_open = Some(receiver);
        Ok(())
    }

    pub(crate) fn poll_open_uri(&mut self) -> Result<(), String> {
        let Some(receiver) = self.pending_open.as_ref() else {
            return Ok(());
        };
        match receiver.try_recv() {
            Ok(outcome) => {
                self.pending_open = None;
                outcome
            }
            Err(TryRecvError::Empty) => Ok(()),
            Err(TryRecvError::Disconnected) => {
                self.pending_open = None;
                Err("link opener ended without a result".to_owned())
            }
        }
    }

    /// Steps a percent setting by 5 through the latest-wins drag queue. The base is the queued
    /// value when one is unacknowledged, so repeats before an ack still advance.
    pub(crate) fn step_percent(
        &mut self,
        key: &'static str,
        direction: i8,
        maximum: u8,
    ) -> Result<(), String> {
        let current = match queued_percent(&self.drag_pending, key) {
            Some(value) => value,
            None => self.percent_setting(key)?,
        };
        let next = stepped_percent(current, direction, maximum);
        // A step already at the bound writes nothing: no churn for an unchanged value.
        if next == current {
            return Ok(());
        }
        // A stepped member of a switched group turns its group on in the same transaction. Its
        // stored value resolves to the default while the switch is off, so a step without this
        // would store a value that changes nothing on screen.
        if let Some(group) = flamewm_api::settings_groups::group_of(key)
            && group.switch != key
            && !self.group_custom(group.name)
        {
            return self.submit_settings_changes(
                vec![
                    flamewm_api::settings::SettingsChange {
                        key: key.to_owned(),
                        value: Some(SettingValue::Percent(next)),
                    },
                    flamewm_api::settings::SettingsChange {
                        key: group.switch.to_owned(),
                        value: Some(SettingValue::Boolean(true)),
                    },
                ],
                JobFollow::None,
            );
        }
        // The queued write keeps the stepped value on screen until its ack lands, so the glass
        // rows do not snap back to the cache between repeats.
        if self.write_drag_value(key, SettingValue::Percent(next))? {
            self.drag_preview = Some((key, i64::from(next)));
        }
        Ok(())
    }

    pub(crate) fn step_integer(
        &mut self,
        key: &str,
        delta: i64,
        minimum: i64,
        maximum: i64,
    ) -> Result<(), String> {
        let current = self.integer_setting(key)?;
        let next = current.saturating_add(delta).clamp(minimum, maximum);
        if next == current {
            return Ok(());
        }
        let value = stepped_setting(self.setting_value(key), next)?;
        self.submit_job(
            SettingsJob::SetSetting {
                key: key.to_owned(),
                value,
            },
            JobFollow::None,
        )
    }

    /// Steps a decimal setting stored as text (`zoomLevel`). `delta`, `minimum` and `maximum` are in
    /// hundredths, so a 0.25 step is exact; the written text is the shortest form that parses back.
    pub(crate) fn step_decimal(
        &mut self,
        key: &str,
        delta: i64,
        minimum: i64,
        maximum: i64,
    ) -> Result<(), String> {
        let stored = self.text_setting(key)?;
        let current = stored
            .parse::<f64>()
            .map(|value| (value * 100.0).round() as i64)
            .map_err(|_| format!("{key} is not a number"))?;
        let next = current.saturating_add(delta).clamp(minimum, maximum);
        if next == current {
            return Ok(());
        }
        self.submit_job(
            SettingsJob::SetSetting {
                key: key.to_owned(),
                value: SettingValue::Text(decimal_text(next)),
            },
            JobFollow::None,
        )
    }

    pub(crate) fn set_taskbar_size(&mut self, direction: i8) -> Result<(), String> {
        let height = self.integer_setting("taskbarHeight")?;
        let sizes = [34_i64, 44, 52, 64, 72];
        let height = cycle_value(&sizes, height, direction) as u16;
        self.submit_job(SettingsJob::SetTaskbarHeight(height), JobFollow::None)
    }

    /// Steps `fontFamily` through every installed family (`step` 1 = next, -1 = previous), wrapping.
    pub(crate) fn step_font_family(&mut self, step: i8) -> Result<(), String> {
        let current = self.text_setting("fontFamily")?;
        let Some(scan) = self.font_scan.as_ref() else {
            self.prepare_font_scan();
            return Err("installed fonts are still scanning".to_owned());
        };
        let families = installed_fonts::family_names(&scan.picker);
        let next = installed_fonts::step_family(&families, &current, step)
            .ok_or_else(|| "no installed font families found".to_owned())?
            .to_owned();
        self.apply_text("fontFamily", next)
    }

    /// Edits the installed-font filter from typed text: printable characters append, backspace deletes, Escape
    /// clears and leaves the field, Enter leaves it with the filter kept. Any edit returns to the first page.
    pub(crate) fn font_search_text(&mut self, text: &str) {
        apply_search_keys(&mut self.font_query, &mut self.font_search_focused, text);
        self.font_page = 0;
    }

    /// The page of the filtered picker for the current scan, filter and page. Never scans on the UI
    /// thread: with no scan held it starts the background job and reports no rows until `poll_font_scan`
    /// installs it.
    fn font_picker_page(&mut self) -> installed_fonts::PickerPage {
        let Some(scan) = self.font_scan.as_ref() else {
            self.prepare_font_scan();
            return installed_fonts::PickerPage::default();
        };
        installed_fonts::picker_page(&scan.picker, &self.font_query, self.font_page)
    }

    /// Starts the font scan off the UI thread when none is held or in flight. The page shows
    /// "Scanning installed fonts" until `poll_font_scan` installs the result. The early return only
    /// suppresses a duplicate worker: explicit rescan clears any in-flight job first (see
    /// `rescan_fonts`), so a hung worker cannot block a rescan. The scan itself is bounded --
    /// `fc-list` runs under a deadline that kills the child, and the directory fallback is bounded
    /// in depth and file count (`installed_fonts`) -- so a live worker ends on its own; only a
    /// hung filesystem syscall can stall it, and rescan abandons that receiver.
    pub(crate) fn prepare_font_scan(&mut self) {
        self.prepare_font_scan_inner(false);
    }

    /// Starts the font scan only while the Fonts page is the page shown. Only that page reads the scan, so a
    /// Settings window opened on any other page never forks `fc-list` or walks the font directories.
    pub(crate) fn prepare_font_scan_if_shown(&mut self) {
        if self.client.ui().page == SettingsPage::Fonts {
            self.prepare_font_scan();
        }
    }

    fn prepare_font_scan_inner(&mut self, force: bool) {
        if self.font_scan_job.is_some() || (!force && self.font_scan.is_some()) {
            return;
        }
        let current = self.configured_font_family();
        let job = installed_fonts::FontScanJob::start_with({
            let current = current.clone();
            move || installed_fonts::scan_installed_fonts(&current)
        });
        match job {
            Some(job) => self.font_scan_job = Some(job),
            // No worker thread: never scan on the UI thread. The page reports the unavailable list
            // and "Rescan fonts" is the retry, so a spawn failure cannot stall the event loop.
            None => self.font_scan = Some(installed_fonts::unavailable_scan(&current)),
        }
    }

    fn configured_font_family(&self) -> String {
        match self.setting_value("fontFamily") {
            Some(SettingValue::Text(family)) => family.clone(),
            _ => String::new(),
        }
    }

    /// Installs a finished background font scan. Returns true when the picker must be projected.
    /// The `Ok(Some)` arm runs once: it clears the job before installing, so a later poll sees no
    /// job and returns false instead of reinstalling. A result from a job abandoned by rescan is
    /// sent on a channel whose receiver was dropped, so it is discarded, never installed here.
    pub(crate) fn poll_font_scan(&mut self) -> bool {
        let Some(job) = self.font_scan_job.as_ref() else {
            return false;
        };
        match job.poll() {
            Ok(None) => false,
            Ok(Some(scan)) => {
                self.font_scan_job = None;
                self.font_scan = Some(scan);
                self.font_page = 0;
                true
            }
            // The worker died without a result: show the unavailable list instead of leaving "Scanning"
            // forever, and do not rescan here. "Rescan fonts" starts a new worker explicitly.
            Err(()) => {
                self.font_scan_job = None;
                let current = self.configured_font_family();
                self.font_scan = Some(installed_fonts::unavailable_scan(&current));
                self.font_page = 0;
                true
            }
        }
    }

    /// Runs a fresh bounded scan now (fontconfig, then the font folders).
    /// Clearing the in-flight job here (rather than relying on `prepare_font_scan`'s duplicate
    /// guard) is the escape hatch for a hung worker: its result channel loses its receiver, so its
    /// eventual result is discarded even if it finishes after the replacement job starts.
    pub(crate) fn rescan_fonts(&mut self) -> Result<(), String> {
        self.text_setting("fontFamily")?;
        // Keep the current scan visible until the replacement installs:
        // clearing it here flashed an empty picker for the whole scan.
        self.font_scan_job = None;
        self.prepare_font_scan_inner(true);
        Ok(())
    }

    /// Moves the picker one page: `step` 1 = next, -1 = previous. Stops at the first and last pages.
    pub(crate) fn step_font_page(&mut self, step: i8) -> Result<(), String> {
        let picker = self.font_picker_page();
        let last = installed_fonts::page_count(picker.row_count) - 1;
        self.font_page = if step >= 0 {
            (picker.page + 1).min(last)
        } else {
            picker.page.saturating_sub(1)
        };
        Ok(())
    }

    /// Applies the family in picker row `slot` of the current page. Heading rows do nothing.
    pub(crate) fn pick_font_row(&mut self, slot: usize) -> Result<(), String> {
        let picker = self.font_picker_page();
        let Some(installed_fonts::PickerRow::Family(family)) = picker.rows.into_iter().nth(slot)
        else {
            return Ok(());
        };
        self.apply_text("fontFamily", family)
    }

    /// Projects the installed-font picker: the filter text, the rows of the current page, the page and scan
    /// status lines and the selected-family line. A blank or missing family shows as the fallback.
    pub(crate) fn sync_font_picker(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let configured = match self.setting_value("fontFamily") {
            Some(SettingValue::Text(family)) => family.clone(),
            _ => String::new(),
        };
        // The scan is taken by `prepare_font_scan` before projection; until then the page says so.
        let Some(scan) = self.font_scan.as_ref() else {
            document.text("font-scan-status", "Scanning installed fonts".to_owned())?;
            return Ok(());
        };
        let active = installed_fonts::resolve_active_family(&configured, &scan.installed);
        let picker = installed_fonts::picker_page(&scan.picker, &self.font_query, self.font_page);
        let search_text = match (self.font_search_focused, self.font_query.is_empty()) {
            (false, true) => "Type to filter".to_owned(),
            (true, _) => format!("{}|", self.font_query),
            (false, false) => self.font_query.clone(),
        };
        document.text("font-search-text", search_text)?;
        for slot in 0..installed_fonts::FONT_ROW_SLOTS {
            let id = format!("font-row-{slot}");
            match picker.rows.get(slot) {
                Some(installed_fonts::PickerRow::Heading { group, count }) => {
                    document.text(&id, format!("— {} ({count})", group.label()))?;
                    document.visible(&id, true)?;
                }
                Some(installed_fonts::PickerRow::Family(name)) => {
                    document.text_ref(&id, name)?;
                    document.visible(&id, true)?;
                }
                None => document.visible(&id, false)?,
            }
        }
        let pages = installed_fonts::page_count(picker.row_count);
        document.text(
            "font-page-status",
            format!(
                "Page {} of {pages} · {} families",
                picker.page + 1,
                picker.family_count
            ),
        )?;
        document.text(
            "font-scan-status",
            installed_fonts::status_text(scan, &active),
        )?;
        let selected = match &active {
            installed_fonts::ActiveFamily::Installed(name) => name.clone(),
            installed_fonts::ActiveFamily::Fallback { .. } => {
                format!("{} (fallback)", installed_fonts::DEFAULT_FAMILY)
            }
        };
        document.text("font-preview-name", format!("Selected: {selected}"))?;
        // The preview line is drawn in the chosen family only when it is installed; a fallback keeps
        // the document family so the sample never shows a face the user did not pick. `active` comes
        // only from the configured `fontFamily` setting (set on picker selection/step and resolved
        // against the installed scan above), never from `font_query`: typing in the search
        // field only filters picker rows, so `preview_family` cannot take a new value per keystroke and
        // the downstream resolve cache sees only repeat values between actual selections.
        let preview_family = match &active {
            installed_fonts::ActiveFamily::Installed(name) => Some(name.as_str()),
            installed_fonts::ActiveFamily::Fallback { .. } => None,
        };
        document.text_family("font-preview", preview_family)?;
        Ok(())
    }

    pub(crate) fn cycle_panel_edge(&mut self) -> Result<(), String> {
        let (output, edge) = self.selected_panel()?;
        self.submit_job(
            SettingsJob::SetPanelEdge {
                output,
                edge: next_edge(edge),
            },
            JobFollow::None,
        )
    }

    pub(crate) fn selected_panel(&self) -> Result<(OutputId, PanelEdge), String> {
        let output = self
            .client
            .ui()
            .selected_output
            .clone()
            .ok_or_else(|| "no authoritative display output is selected".to_owned())?;
        let edge = self
            .client
            .panels()
            .and_then(|snapshot| snapshot.panels.iter().find(|panel| panel.output == output))
            .map(|panel| panel.edge)
            .ok_or_else(|| "selected output has no authoritative panel".to_owned())?;
        Ok((output, edge))
    }

    pub(crate) fn selected_display(&self) -> Option<&flamewm_api::display::OutputSnapshot> {
        let id = self.client.ui().selected_output.as_ref()?;
        self.client
            .displays()?
            .outputs
            .iter()
            .find(|output| &output.id == id)
    }

    pub(crate) fn setting_value(&self, key: &str) -> Option<&SettingValue> {
        self.queued_setting(key).or_else(|| {
            self.client
                .settings()
                .and_then(|snapshot| snapshot.values.get(key))
        })
    }

    pub(crate) fn percent_setting(&self, key: &str) -> Result<u8, String> {
        if let Some(SettingValue::Percent(value)) = self.queued_setting(key) {
            return Ok(*value);
        }
        self.client
            .settings()
            .and_then(|snapshot| flamewm_api::settings::percent_value(snapshot, key))
            .ok_or_else(|| format!("setting '{key}' has no authoritative percent value"))
    }

    /// A percent or integer value as an integer, for keys that the wire types either way.
    pub(crate) fn number_setting(&self, key: &str) -> Option<i64> {
        match self.setting_value(key)? {
            SettingValue::Percent(value) => Some(i64::from(*value)),
            SettingValue::Integer(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn integer_setting(&self, key: &str) -> Result<i64, String> {
        if let Some(SettingValue::Integer(value)) = self.queued_setting(key) {
            return Ok(*value);
        }
        self.client
            .settings()
            .and_then(|snapshot| {
                flamewm_api::settings::integer_value(snapshot, key)
                    .or_else(|| flamewm_api::settings::percent_value(snapshot, key).map(i64::from))
            })
            .ok_or_else(|| format!("setting '{key}' has no authoritative integer value"))
    }

    /// The configured accent, falling back to `DEFAULT_ACCENT` when the setting is absent.
    pub(crate) fn accent(&self) -> Result<UiColor, String> {
        accent_color(
            &self
                .text_setting("accent")
                .unwrap_or_else(|_| DEFAULT_ACCENT.to_owned()),
        )
    }

    pub(crate) fn text_setting(&self, key: &str) -> Result<String, String> {
        match self.setting_value(key) {
            Some(SettingValue::Text(value)) => Ok(value.clone()),
            _ => Err(format!("setting '{key}' has no authoritative text value")),
        }
    }

    /// Boolean setting value; an absent or non-boolean key reads as OFF.
    pub(crate) fn bool_setting(&self, key: &str) -> bool {
        if let Some(SettingValue::Boolean(value)) = self.queued_setting(key) {
            return *value;
        }
        self.client
            .settings()
            .and_then(|snapshot| flamewm_api::settings::boolean_value(snapshot, key))
            == Some(true)
    }

    /// Writes every node; a failed node write is recorded and the rest still apply.
    pub(crate) fn sync(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let mut nodes = NodeFailures {
            inner: document,
            failures: Vec::new(),
        };
        let result = self.sync_nodes(&mut nodes);
        // A section keyed as projected may have had a write rejected; forget every key so the next
        // sync re-projects all of them instead of trusting a document that lost a node.
        if !nodes.failures.is_empty() {
            self.section_revisions.borrow_mut().clear();
        }
        match (result, nodes.into_result()) {
            (Ok(()), recorded) => recorded,
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(recorded)) => Err(format!("{error}; {recorded}")),
        }
    }

    /// Runs one settings-only projection unless the settings revision it reads is unchanged since it
    /// last completed. `None` (no snapshot) always projects and forgets the key. A key is recorded only
    /// after `project` returns `Ok`, so a section that errored retries on the next sync.
    pub(crate) fn keyed_section<D: UiDocumentAccess + ?Sized>(
        &self,
        name: &'static str,
        revision: Option<u64>,
        document: &mut D,
        project: impl FnOnce(&mut D) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(revision) = revision else {
            self.section_revisions.borrow_mut().remove(name);
            return project(document);
        };
        if self.section_revisions.borrow().get(name) == Some(&revision) {
            return Ok(());
        }
        project(document)?;
        self.section_revisions.borrow_mut().insert(name, revision);
        Ok(())
    }

    /// The settings projection key: the snapshot revision, folded with the writes still queued on
    /// the worker. It is the input every keyed settings-only section is keyed on.
    pub(crate) fn settings_revision(&self) -> Option<u64> {
        Some(settings_projection_key(
            self.client.settings()?.revision,
            &self.queued_settings,
        ))
    }

    pub(crate) fn sync_nav_selection_position(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let index = self.nav_index();
        self.keyed_section(
            "nav-selection-position",
            Some(index as u64),
            document,
            |document| document.position("nav-selection", 8.0, nav_top(index)),
        )
    }

    /// Projects the sidebar search from one folded needle: row and group-heading visibility,
    /// per-row result counts, empty state, search text and the focus retarget to the first match.
    /// `sync_nodes` and the page-switch path both call this, so one key always writes the same
    /// nodes whichever path runs first.
    pub(crate) fn project_nav_search(
        &self,
        document: &mut impl UiDocumentAccess,
        selected_slug: &str,
        accent_text: Option<&str>,
        ink: Option<UiColor>,
    ) -> Result<(), String> {
        let filtering = !self.nav_query.trim().is_empty();
        let nav_matches = filtering.then(|| SearchNeedle::new(&self.nav_query).nav_matches());
        let nav_rows_key = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            selected_slug.hash(&mut hasher);
            filtering.hash(&mut hasher);
            self.nav_query.hash(&mut hasher);
            accent_text.hash(&mut hasher);
            hasher.finish()
        };
        let prior_focus = document.focused_action().map(str::to_owned);
        self.keyed_section("nav-rows", Some(nav_rows_key), &mut *document, |document| {
            for (index, (slug, _title, _keywords)) in NAV_PAGES.into_iter().enumerate() {
                let Some(ids) = nav_ids_at(index) else {
                    continue;
                };
                let visible = nav_matches.as_ref().is_none_or(|rows| rows[index].visible);
                document.visible(&ids.nav, visible)?;
                let count = nav_matches.as_ref().map_or(0, |rows| rows[index].count);
                document.visible(&ids.group, filtering && visible)?;
                let count_text = if count == 0 {
                    String::new()
                } else {
                    count.to_string()
                };
                document.text_ref(&ids.count, &count_text)?;
                if let Some(ink) = ink {
                    if slug == selected_slug && !filtering {
                        document.foreground(&ids.nav, ink)?;
                    } else {
                        document.foreground_clear(&ids.nav)?;
                    }
                }
            }
            Ok(())
        })?;
        if filtering
            && prior_focus.as_deref().is_some_and(|focus| {
                focus.starts_with("settings.page.") || focus == "settings.search.focus"
            })
        {
            let node = nav_matches
                .as_ref()
                .and_then(|rows| rows.iter().position(|row| row.visible))
                .and_then(nav_ids_at)
                .map(|ids| ids.nav.as_str());
            document.set_focus_node(node)?;
        }
        document.visible("nav-selection", !filtering)?;
        document.visible(
            "nav-empty",
            nav_matches
                .as_ref()
                .is_some_and(|rows| !rows.iter().any(|row| row.visible)),
        )?;
        let search_text = match (self.nav_search_focused, self.nav_query.is_empty()) {
            (false, true) => "Search".to_owned(),
            (true, _) => format!("{}|", self.nav_query),
            (false, false) => self.nav_query.clone(),
        };
        document.text("nav-search-text", search_text)
    }

    pub(crate) fn sync_nodes(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        if let Some(snapshot) = self.client.settings() {
            self.keyed_section(
                "surface-root",
                Some(snapshot.revision),
                &mut *document,
                |document| {
                    flamewm_ui_x11::surface_style::project_surface_outline(
                        document,
                        "settings-root",
                        snapshot,
                    )?;
                    project_glass_roles(document, snapshot)
                },
            )?;
        }
        self.sync_nav_selection_position(document)?;
        let selected_slug = NAV_PAGES[self.nav_index()].0;
        // Both the accent fill and the contrast-picked ink come from one resolved accent, so a
        // single pass formats each row id once for its visibility and its label colour.
        let accent_text = match self.setting_value("accent") {
            Some(SettingValue::Text(accent)) => Some(accent),
            _ => None,
        };
        let accent_color = match accent_text {
            Some(accent) => Some(solid_color(accent.as_str())?),
            None => None,
        };
        let nav_ink = accent_color.map(flamewm_ui_x11::on_accent_color);
        self.project_nav_search(
            &mut *document,
            selected_slug,
            accent_text.map(String::as_str),
            nav_ink,
        )?;
        if let (Some(accent), Some(color)) = (accent_text, accent_color) {
            // Inputs: the `accent` setting only. Swatch visibility and the accent nodes share that key.
            self.keyed_section(
                "accent-nodes",
                self.settings_revision(),
                &mut *document,
                |document| {
                    document.background("nav-selection", color)?;
                    sync_accent_nodes(document, accent)?;
                    for name in ["black", "white", "red", "blue", "purple", "teal"] {
                        let palette = accent_for_swatch(name);
                        document.visible(
                            &format!("accent-selected-{name}"),
                            palette.is_some_and(|value| value.eq_ignore_ascii_case(accent)),
                        )?;
                    }
                    Ok(())
                },
            )?;
        }
        self.sync_page_visibility(document)?;
        // One visual-order sort feeds every slot; `output_page_slot` would sort per lookup.
        let output_order = self.ordered_output_indices();
        let outputs = self.output_count();
        for slot in 0..OUTPUT_PAGE_SLOTS {
            let id = format!("display-output-{slot}");
            let absolute = self
                .pages
                .output_page
                .saturating_mul(OUTPUT_PAGE_SLOTS)
                .saturating_add(slot);
            let Some(output) = self.client.displays().and_then(|snapshot| {
                output_order
                    .get(absolute)
                    .and_then(|index| snapshot.outputs.get(*index))
            }) else {
                document.visible(&id, false)?;
                continue;
            };
            document.visible(&id, true)?;
            let shown = output.connected && output.geometry.is_valid();
            document.text(
                &format!("display-output-name-{slot}"),
                format!(
                    "{} · {}",
                    self.pages.output_page * OUTPUT_PAGE_SLOTS + slot + 1,
                    output.connector
                ),
            )?;
            let mode = output
                .modes
                .iter()
                .find(|mode| mode.id == output.current_mode);
            let resolution = mode.map_or(output.geometry.size(), |mode| mode.resolution);
            let summary = if shown {
                let refresh = mode
                    .filter(|mode| mode.refresh_millihz > 0)
                    .map(|mode| format!(" · {}", refresh_hz_label(mode.refresh_millihz)))
                    .unwrap_or_default();
                format!(
                    "{} × {}{refresh} · {}%",
                    resolution.width, resolution.height, output.shell_scale_percent
                )
            } else {
                "Disconnected".to_owned()
            };
            document.text(&format!("display-output-size-{slot}"), summary)?;
            let selected = self.client.ui().selected_output.as_ref() == Some(&output.id);
            document.visible(&format!("display-output-selected-{slot}"), selected)?;
            document.visible(&format!("display-output-unselected-{slot}"), !selected)?;
            document.border(
                &id,
                if selected {
                    self.accent()?
                } else {
                    UiColor {
                        r: 255,
                        g: 255,
                        b: 255,
                        a: 0x1a,
                    }
                },
            )?;
        }
        self.sync_display_canvas(document)?;
        project_pager(
            document,
            &OUTPUT_PAGER,
            self.pages.output_page,
            page_count(outputs, OUTPUT_PAGE_SLOTS),
            page_label(self.pages.output_page, OUTPUT_PAGE_SLOTS, outputs),
        )?;
        if let Some(output) = self.selected_display() {
            document.attribute(
                "display-primary",
                "aria-checked",
                &output.primary.to_string(),
            )?;
            for (id, rotation) in [
                (
                    "display-rotation-normal",
                    flamewm_api::display::Rotation::Normal,
                ),
                (
                    "display-rotation-left",
                    flamewm_api::display::Rotation::Left,
                ),
                (
                    "display-rotation-inverted",
                    flamewm_api::display::Rotation::Inverted,
                ),
                (
                    "display-rotation-right",
                    flamewm_api::display::Rotation::Right,
                ),
            ] {
                document.attribute(
                    id,
                    "aria-checked",
                    &(output.rotation == rotation).to_string(),
                )?;
            }
            self.sync_display_scale(
                document,
                self.scale_drag
                    .as_ref()
                    .and_then(|(id, generation, preview)| {
                        (self
                            .client
                            .displays()
                            .is_some_and(|snap| snap.generation == *generation)
                            && id == &output.id)
                            .then_some(*preview)
                    }),
            )?;
        } else {
            self.sync_display_scale(document, None)?;
        }
        self.sync_display_brightness(document, None)?;
        self.sync_display_modes(document)?;
        self.keyed_section(
            "toggles",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_setting_toggles(document),
        )?;
        self.keyed_section(
            "font-family",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_font_family(document),
        )?;
        if self.client.ui().page == SettingsPage::Fonts {
            self.sync_font_picker(document)?;
        }
        self.keyed_section(
            "ui-font-defaults",
            self.settings_revision(),
            &mut *document,
            |document| {
                document.ui_font_defaults(
                    // Same -2..=4 range the desktop projection clamps to; a config value outside
                    // it must not reach the layout as an absurd font size.
                    self.integer_setting("fontSizeOffset")
                        .unwrap_or(0)
                        .clamp(-2, 4) as f32,
                    self.bool_setting("fontBold"),
                )?;
                document.ui_text_shadow(!matches!(
                    self.setting_value("textShadow"),
                    Some(SettingValue::Boolean(false))
                ))
            },
        )?;
        self.sync_value_text(document)?;
        self.keyed_section(
            "weather",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_weather(document),
        )?;
        self.sync_time_zone(document)?;
        self.sync_theme_pickers(document)?;
        if let Some(status) = &self.theme_status {
            optional_text(document, "theme-install-status", status.clone());
        }
        self.sync_appearance(document)?;
        // Settings is its own document: it projects the appearance's text and overlay tokens here,
        // the same owner the desktop, Explorer and Task Manager use. Those tokens depend only on
        // the settings projection key, so an unchanged snapshot (input, page switch, cursor drag)
        // keeps the variables already in the document instead of rewriting them on every settle.
        let token_key = self.settings_revision();
        if let Some(snapshot) = self.client.settings()
            && self.token_revision.get() != token_key
        {
            flamewm_ui_x11::project_appearance_tokens(document, snapshot)?;
            flamewm_ui_x11::project_nav_row_tokens(document, snapshot)?;
            self.token_revision.set(token_key);
        }
        self.keyed_section(
            "option:decoration",
            self.settings_revision(),
            &mut *document,
            |document| {
                self.sync_option_setting(
                    document,
                    "decoration",
                    &[
                        ("rounded", "decoration-rounded"),
                        ("squared", "decoration-squared"),
                    ],
                )
            },
        )?;
        self.keyed_section(
            "option:appearanceStyle",
            self.settings_revision(),
            &mut *document,
            |document| {
                self.sync_option_setting(
                    document,
                    "appearanceStyle",
                    &[
                        ("default", "appearance-style-default"),
                        ("inir", "appearance-style-inir"),
                    ],
                )
            },
        )?;
        self.sync_render_backend(document)?;
        self.keyed_section(
            "option:titlebarButtonStyle",
            self.settings_revision(),
            &mut *document,
            |document| {
                self.sync_option_setting(
                    document,
                    "titlebarButtonStyle",
                    &[
                        ("circle", "titlebar-button-style-circle"),
                        ("square", "titlebar-button-style-square"),
                    ],
                )
            },
        )?;
        self.keyed_section(
            "animation-styles",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_animation_styles(document),
        )?;
        self.keyed_section(
            "lock-screen",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_lock_screen(document),
        )?;
        self.keyed_section(
            "segment-rows",
            self.settings_revision(),
            &mut *document,
            |document| self.sync_segment_rows(document),
        )?;
        self.sync_taskbar_outputs(document);
        self.sync_hotkeys(document);
        self.sync_api_key(document)?;
        self.sync_exclusions(document)?;
        optional_text(
            document,
            ABOUT_VERSION_NODE,
            format!("Version {APP_VERSION}"),
        );
        self.sync_error(document);
        Ok(())
    }
}

/// Value written back by an integer stepper. Keys the snapshot stores as `Percent` (for example
/// `blueLightFilter`) must be written as `Percent`: the control wire rejects an `Integer` for them.
pub(crate) fn stepped_setting(
    stored: Option<&SettingValue>,
    next: i64,
) -> Result<SettingValue, String> {
    match stored {
        Some(SettingValue::Percent(_)) => u8::try_from(next)
            .map(SettingValue::Percent)
            .map_err(|_| format!("percent step {next} out of range")),
        _ => Ok(SettingValue::Integer(next)),
    }
}

/// The unacknowledged percent queued for `key`, which a percent step starts from.
fn queued_percent(pending: &[(String, SettingValue)], key: &str) -> Option<u8> {
    pending.iter().find_map(|(queued, value)| match value {
        SettingValue::Percent(percent) if queued.as_str() == key => Some(*percent),
        _ => None,
    })
}

/// One 5-point step from `current`, clamped to `0..=maximum`.
fn stepped_percent(current: u8, direction: i8, maximum: u8) -> u8 {
    let next = i16::from(current) + i16::from(direction) * 5;
    next.clamp(0, i16::from(maximum)) as u8
}

/// The projection key for the settings snapshot: its revision, folded with the writes still queued
/// on the worker. A queued write shows its optimistic value before the snapshot holds it, and its
/// reply replaces that value with the authoritative one, so the key moves at both ends even when
/// the adopted revision does not.
fn settings_projection_key(revision: u64, queued: &[(u64, String, SettingValue)]) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    revision.hash(&mut hasher);
    queued.len().hash(&mut hasher);
    for (seq, key, _) in queued {
        seq.hash(&mut hasher);
        key.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod settings_projection_tests {
    use super::settings_projection_key;
    use flamewm_api::settings::SettingValue;

    fn queued(seq: u64, key: &str) -> (u64, String, SettingValue) {
        (seq, key.to_owned(), SettingValue::Integer(1))
    }

    #[test]
    fn a_queued_write_moves_the_projection_key_away_and_back() {
        let idle = settings_projection_key(7, &[]);
        let queued_accent = settings_projection_key(7, &[queued(1, "accent")]);
        assert_ne!(idle, queued_accent);
        // The reply clears the queued write: the key returns to the idle one even when the adopted
        // revision did not move, so the authoritative value is projected again.
        assert_eq!(settings_projection_key(7, &[]), idle);
    }

    #[test]
    fn each_queued_job_is_its_own_projection_key() {
        let first = settings_projection_key(7, &[queued(1, "accent")]);
        let second = settings_projection_key(7, &[queued(2, "accent")]);
        let two_queued = settings_projection_key(7, &[queued(1, "accent"), queued(2, "accent")]);
        assert_ne!(first, second);
        // The first reply drops one write while the second stays optimistic: the key still moves.
        assert_ne!(second, two_queued);
    }

    #[test]
    fn an_adopted_revision_is_its_own_projection_key() {
        assert_ne!(
            settings_projection_key(7, &[]),
            settings_projection_key(8, &[])
        );
    }
}

#[cfg(test)]
mod percent_step_tests {
    use super::{queued_percent, stepped_percent};
    use flamewm_api::settings::SettingValue;

    #[test]
    fn step_moves_by_five_and_clamps_to_the_range() {
        assert_eq!(stepped_percent(50, 1, 100), 55);
        assert_eq!(stepped_percent(50, -1, 100), 45);
        assert_eq!(stepped_percent(98, 1, 100), 100);
        assert_eq!(stepped_percent(2, -1, 100), 0);
        assert_eq!(stepped_percent(90, 1, 92), 92);
    }

    #[test]
    fn queued_percent_is_found_only_for_its_own_key() {
        let pending = vec![("blueLightFilter".to_owned(), SettingValue::Percent(60))];
        assert_eq!(queued_percent(&pending, "blueLightFilter"), Some(60));
        assert_eq!(queued_percent(&pending, "glassBlurPx"), None);
        assert_eq!(queued_percent(&[], "blueLightFilter"), None);
    }

    #[test]
    fn repeat_before_ack_advances_from_the_queued_base() {
        // The first step queued 55 over a cached 50; the repeat must start from 55, not 50.
        let pending = vec![("blueLightFilter".to_owned(), SettingValue::Percent(55))];
        let base = queued_percent(&pending, "blueLightFilter").unwrap_or(50);
        assert_eq!(stepped_percent(base, 1, 100), 60);
    }
}
