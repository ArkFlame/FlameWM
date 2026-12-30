use super::defaults_text::{
    application_settings, effective_handler_id, mime_list, mime_value_text, primary_handler_id,
};
use super::*;

impl<T: ControlTransport> SettingsApplication<T> {
    pub(crate) fn settle(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.error = None;
        self.sync_cursor_theme();
        self.reconcile_pages();
        self.prepare_font_scan_if_shown();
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
            self.defaults_menu = None;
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
    pub(super) fn note_settled(&mut self) {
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
                    let selected_row = selected_mime(&self.selected_mime, slot, group.mimes.len());
                    // The dropdown trigger names the handler of the row its menu writes.
                    document.text(
                        &format!("defaults-value-{slot}"),
                        group.mimes.get(selected_row).map_or_else(
                            || "Unavailable".to_owned(),
                            |mime| mime_value_text(mime, group.none_installed),
                        ),
                    )?;
                    for mime_slot in 0..DEFAULTS_MIME_SLOTS {
                        let id = format!("defaults-type-{slot}-{mime_slot}");
                        if let Some(mime) = group.mimes.get(mime_slot) {
                            document.visible(&id, true)?;
                            document.text(
                                &id,
                                format!(
                                    "{}: {}",
                                    mime.mime,
                                    mime_value_text(mime, group.none_installed)
                                ),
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
                                // Quiet marker of the row the dropdown writes.
                                UiColor { a: 0x26, ..accent },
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
                            highlight_segment(
                                &mut *document,
                                &id,
                                selected_current == Some(choice.id.as_str()),
                                UiColor {
                                    a: flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA,
                                    ..accent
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
            document.visible(
                &format!("defaults-menu-{slot}"),
                self.defaults_menu == Some(slot),
            )?;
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
            // A page change to Fonts is the first moment the picker needs the scan.
            self.prepare_font_scan();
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
    pub(super) fn confirm_default_mime(&self, slot: usize, choice: usize) -> Result<(), String> {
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
    pub(super) fn confirm_default_group(&self, slot: usize) -> Result<(), String> {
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
}
