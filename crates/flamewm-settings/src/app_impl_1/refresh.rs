use super::*;

impl<T: ControlTransport> SettingsApplication<T> {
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
    pub(super) fn poll_settings_refresh(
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
}
