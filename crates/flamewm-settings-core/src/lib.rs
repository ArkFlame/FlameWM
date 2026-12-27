//! `FlameWM` Settings application state and control-client contracts.
//!
//! The GUI process is intentionally separate from the WM process. It owns only transient UI state
//! and cached immutable snapshots; all authoritative mutations cross Flame Control.

use flamewm_api::display::{DisplayMode, DisplaySnapshot, OutputPlacement, Rotation};
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::settings::{SettingValue, SettingsChange, SettingsSnapshot, SettingsTransaction};
use flamewm_api::shortcuts::ShortcutSnapshot;
use flamewm_api::system::{
    OutputBrightnessAction, OutputBrightnessLevel, SystemAction, SystemSnapshot,
};
use flamewm_api::{ModeId, OutputId, PanelEdge, TransactionId};
use flamewm_control_core::{ControlError, ControlRequest, ControlResponse};
use flamewm_ui_core::IconRole;

mod night_light;
pub mod xdg_applications;
pub mod xdg_startup;
pub use night_light::{
    NightLightMinute, NightLightPreview, NightLightSchedule, NightLightTemperature,
};

pub trait ControlTransport {
    fn call(&mut self, request: ControlRequest) -> Result<ControlResponse, ControlError>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    Appearance,
    Desktop,
    Taskbar,
    Dock,
    Displays,
    Mouse,
    Fonts,
    Accessibility,
    Hotkeys,
    Startup,
    Defaults,
    Assistant,
    Usage,
    Performance,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSpec {
    pub page: SettingsPage,
    pub name: &'static str,
    pub description: &'static str,
    pub icon: IconRole,
}

#[must_use]
pub const fn page_specs() -> &'static [PageSpec; 7] {
    &[
        PageSpec {
            page: SettingsPage::Appearance,
            name: "Appearance",
            description: "Accent, icon theme and live preview",
            icon: IconRole::Appearance,
        },
        PageSpec {
            page: SettingsPage::Desktop,
            name: "Desktop",
            description: "Wallpaper, selection and snap preview",
            icon: IconRole::Desktop,
        },
        PageSpec {
            page: SettingsPage::Taskbar,
            name: "Taskbar",
            description: "Color, opacity, height and Start branding",
            icon: IconRole::Taskbar,
        },
        PageSpec {
            page: SettingsPage::Displays,
            name: "Displays",
            description: "Output mode, scale and reversible confirmation",
            icon: IconRole::Displays,
        },
        PageSpec {
            page: SettingsPage::Fonts,
            name: "Fonts",
            description: "Family, bold and size offset",
            icon: IconRole::Fonts,
        },
        PageSpec {
            page: SettingsPage::Hotkeys,
            name: "Hotkeys",
            description: "Capture, clear and reset shortcut rows",
            icon: IconRole::Hotkeys,
        },
        PageSpec {
            page: SettingsPage::About,
            name: "About",
            description: "A lightweight desktop by ArkFlame Studios",
            icon: IconRole::About,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyCapture {
    pub action: String,
    pub captured: Option<String>,
}

impl HotkeyCapture {
    #[must_use]
    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            captured: None,
        }
    }

    /// Escape means "Not assigned" in the V5 product contract.
    pub fn capture(&mut self, normalized_key: &str) {
        self.captured = if normalized_key.eq_ignore_ascii_case("Escape") {
            Some(String::new())
        } else {
            Some(normalized_key.to_owned())
        };
    }
}

/// Number of display-mode slots the Displays page exposes.
pub const DISPLAY_MODE_SLOTS: usize = 4;
/// Display scale is limited to 100%–200% in 5% steps (the range every applier accepts).
pub const DISPLAY_SCALE_MIN: u16 = 100;
pub const DISPLAY_SCALE_MAX: u16 = 200;
pub const DISPLAY_SCALE_STEP: u16 = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsUiState {
    pub page: SettingsPage,
    pub selected_output: Option<OutputId>,
    pub hotkey_capture: Option<HotkeyCapture>,
    /// Server-owned grab suspension; shortcut writes are forbidden until it is ended.
    pub hotkey_capture_lease: Option<u64>,
    pub pending_display_transaction: Option<TransactionId>,
}

pub struct SettingsClient<T: ControlTransport> {
    transport: T,
    ui: SettingsUiState,
    settings: Option<SettingsSnapshot>,
    displays: Option<DisplaySnapshot>,
    shortcuts: Option<ShortcutSnapshot>,
    panels: Option<PanelsSnapshot>,
    /// Last `GetSystem` read. Only the output brightness levels are read from it.
    system: Option<SystemSnapshot>,
}

impl<T: ControlTransport> SettingsClient<T> {
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            ui: SettingsUiState::default(),
            settings: None,
            displays: None,
            shortcuts: None,
            panels: None,
            system: None,
        }
    }

    #[must_use]
    pub fn ui(&self) -> &SettingsUiState {
        &self.ui
    }

    #[must_use]
    pub fn settings(&self) -> Option<&SettingsSnapshot> {
        self.settings.as_ref()
    }

    #[must_use]
    pub fn displays(&self) -> Option<&DisplaySnapshot> {
        self.displays.as_ref()
    }

    #[must_use]
    pub fn shortcuts(&self) -> Option<&ShortcutSnapshot> {
        self.shortcuts.as_ref()
    }

    #[must_use]
    pub fn panels(&self) -> Option<&PanelsSnapshot> {
        self.panels.as_ref()
    }

    pub fn set_page(&mut self, page: SettingsPage) {
        self.ui.page = page;
    }

    pub fn refresh_all(&mut self) -> Result<(), ControlError> {
        self.refresh_settings()?;
        self.refresh_displays()?;
        self.refresh_system()?;
        self.refresh_shortcuts()?;
        self.refresh_panels()?;
        Ok(())
    }

    pub fn refresh_settings(&mut self) -> Result<(), ControlError> {
        let response = self.transport.call(ControlRequest::GetSettings)?;
        let ControlResponse::Settings(snapshot) = response else {
            return Err(unexpected_response("settings snapshot"));
        };
        self.settings = Some(snapshot);
        Ok(())
    }

    pub fn refresh_displays(&mut self) -> Result<(), ControlError> {
        let response = self.transport.call(ControlRequest::GetDisplays)?;
        let ControlResponse::Displays(snapshot) = response else {
            return Err(unexpected_response("display snapshot"));
        };
        self.reconcile_selected_output(&snapshot);
        self.ui.pending_display_transaction =
            snapshot.pending.as_ref().map(|pending| pending.transaction);
        self.displays = Some(snapshot);
        Ok(())
    }

    /// Output brightness level the WM last published for `connector`; `None` before the first read
    /// or for a connector the WM does not list.
    #[must_use]
    pub fn output_brightness_percent(&self, connector: &str) -> Option<u8> {
        self.system
            .as_ref()?
            .output_brightness
            .levels
            .iter()
            .find(|level| level.connector == connector)
            .map(|level| level.percent)
    }

    pub fn refresh_system(&mut self) -> Result<(), ControlError> {
        let ControlResponse::System(snapshot) = self.transport.call(ControlRequest::GetSystem)?
        else {
            return Err(unexpected_response("system snapshot"));
        };
        self.system = Some(snapshot);
        Ok(())
    }

    /// Sets one external output's software brightness. The WM applies it on its next turn, so the
    /// cached level moves now and the next `refresh_system` confirms it.
    pub fn set_output_brightness(
        &mut self,
        connector: &str,
        percent: u8,
    ) -> Result<(), ControlError> {
        expect_unit(self.transport.call(ControlRequest::SystemAction {
            action: SystemAction::SetOutputBrightness(OutputBrightnessAction {
                connector: connector.to_owned(),
                percent,
            }),
            expected_revision: 0,
        })?)?;
        if let Some(system) = self.system.as_mut() {
            let levels = &mut system.output_brightness.levels;
            match levels.iter_mut().find(|level| level.connector == connector) {
                Some(level) => level.percent = percent,
                None => levels.push(OutputBrightnessLevel {
                    connector: connector.to_owned(),
                    percent,
                }),
            }
        }
        Ok(())
    }

    /// First-page modes offered as selectable slots for the selected output, in
    /// snapshot order. Slot `k` is `modes[k]`; later pages are available through
    /// [`Self::display_mode_page`]. Modes beyond [`DISPLAY_MODE_SLOTS`] are
    /// reported by [`Self::display_mode_overflow`].
    #[must_use]
    pub fn display_mode_slots(&self) -> &[DisplayMode] {
        self.selected_output_modes()
            .map_or(&[] as &[DisplayMode], |modes| {
                &modes[..modes.len().min(DISPLAY_MODE_SLOTS)]
            })
    }

    /// Number of selected-output modes beyond the first page.
    #[must_use]
    pub fn display_mode_overflow(&self) -> usize {
        self.selected_output_modes()
            .map_or(0, |modes| modes.len().saturating_sub(DISPLAY_MODE_SLOTS))
    }

    /// `ModeId` behind slot `slot` of the selected output, if that slot exists.
    #[must_use]
    pub fn display_mode_for_slot(&self, slot: usize) -> Option<ModeId> {
        self.display_mode_slots().get(slot).map(|mode| mode.id)
    }

    /// `ModeId` at `index` across every mode of the selected output, including modes beyond
    /// [`DISPLAY_MODE_SLOTS`] (indices `0..DISPLAY_MODE_SLOTS` are the slots, the rest overflow).
    #[must_use]
    pub fn display_mode_for_index(&self, index: usize) -> Option<ModeId> {
        self.selected_output_modes()
            .and_then(|modes| modes.get(index))
            .map(|mode| mode.id)
    }

    /// Modes on one page of the selected output: `modes[page*DISPLAY_MODE_SLOTS ..
    /// min(len, (page+1)*DISPLAY_MODE_SLOTS)]`.
    /// Empty past the last page. Read-only: never changes selection or the snapshot cache.
    #[must_use]
    pub fn display_mode_page(&self, page: usize) -> &[DisplayMode] {
        self.selected_output_modes()
            .map_or(&[] as &[DisplayMode], |modes| {
                let start = page.saturating_mul(DISPLAY_MODE_SLOTS).min(modes.len());
                let end = start.saturating_add(DISPLAY_MODE_SLOTS).min(modes.len());
                &modes[start..end]
            })
    }

    /// Number of modes the selected output reports across all pages (0 when none).
    #[must_use]
    pub fn display_mode_count(&self) -> usize {
        self.selected_output_modes().map_or(0, <[DisplayMode]>::len)
    }

    fn selected_output_modes(&self) -> Option<&[DisplayMode]> {
        let output = self.ui.selected_output.as_ref()?;
        self.displays
            .as_ref()?
            .outputs
            .iter()
            .find(|candidate| &candidate.id == output)
            .map(|output| output.modes.as_slice())
    }

    pub fn refresh_shortcuts(&mut self) -> Result<(), ControlError> {
        let response = self.transport.call(ControlRequest::GetShortcuts)?;
        let ControlResponse::Shortcuts(snapshot) = response else {
            return Err(unexpected_response("shortcut snapshot"));
        };
        self.shortcuts = Some(snapshot);
        Ok(())
    }

    pub fn refresh_panels(&mut self) -> Result<(), ControlError> {
        let response = self.transport.call(ControlRequest::GetPanels)?;
        let ControlResponse::Panels(snapshot) = response else {
            return Err(unexpected_response("panels snapshot"));
        };
        self.panels = Some(snapshot);
        Ok(())
    }

    pub fn select_output(&mut self, output: &OutputId) -> bool {
        let exists = self.displays.as_ref().is_some_and(|snapshot| {
            snapshot
                .outputs
                .iter()
                .any(|candidate| &candidate.id == output)
        });
        if exists {
            self.ui.selected_output = Some(output.clone());
        }
        exists
    }

    pub fn apply_setting(
        &mut self,
        key: impl Into<String>,
        value: SettingValue,
    ) -> Result<(), ControlError> {
        self.apply_changes(vec![SettingsChange {
            key: key.into(),
            value: Some(value),
        }])
    }

    /// Applies several keys in one authoritative transaction (for example a glass preset).
    pub fn apply_settings(&mut self, changes: Vec<SettingsChange>) -> Result<(), ControlError> {
        self.apply_changes(changes)
    }

    /// Apply one native Settings-page transaction and replace the cached snapshot only after the
    /// authoritative WM process accepts it. This is the common immediate-apply path.
    fn apply_changes(&mut self, changes: Vec<SettingsChange>) -> Result<(), ControlError> {
        let expected_revision = self
            .settings
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        self.apply_transaction(SettingsTransaction {
            expected_revision,
            changes,
            reset_section: None,
        })
    }

    pub fn reset_section(&mut self, section: impl Into<String>) -> Result<(), ControlError> {
        let expected_revision = self
            .settings
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        self.apply_transaction(SettingsTransaction {
            expected_revision,
            changes: Vec::new(),
            reset_section: Some(section.into()),
        })
    }

    fn apply_transaction(&mut self, transaction: SettingsTransaction) -> Result<(), ControlError> {
        let response = self
            .transport
            .call(ControlRequest::ApplySettings(transaction))?;
        let ControlResponse::Settings(snapshot) = response else {
            return Err(unexpected_response("updated settings snapshot"));
        };
        self.settings = Some(snapshot);
        Ok(())
    }

    /// Adopts a snapshot a background writer produced. A cache that already holds a newer
    /// revision (an external change read after that write) is kept. Returns whether it adopted.
    pub fn adopt_settings(&mut self, snapshot: SettingsSnapshot) -> bool {
        if self
            .settings
            .as_ref()
            .is_some_and(|current| current.revision > snapshot.revision)
        {
            return false;
        }
        self.settings = Some(snapshot);
        true
    }

    pub fn set_wallpaper(&mut self, path: impl Into<String>) -> Result<(), ControlError> {
        self.apply_setting("wallpaper", SettingValue::Text(path.into()))
    }

    pub fn set_taskbar_height(&mut self, height: u16) -> Result<(), ControlError> {
        self.apply_setting("taskbarHeight", SettingValue::Integer(i64::from(height)))
    }

    pub fn set_fonts(
        &mut self,
        family: impl Into<String>,
        bold: bool,
        size_offset: i8,
    ) -> Result<(), ControlError> {
        self.apply_changes(vec![
            SettingsChange {
                key: "fontFamily".to_owned(),
                value: Some(SettingValue::Text(family.into())),
            },
            SettingsChange {
                key: "fontBold".to_owned(),
                value: Some(SettingValue::Boolean(bold)),
            },
            SettingsChange {
                key: "fontSizeOffset".to_owned(),
                value: Some(SettingValue::Integer(i64::from(size_offset))),
            },
        ])
    }

    pub fn begin_hotkey_capture(&mut self, action: impl Into<String>) -> Result<(), ControlError> {
        self.cancel_hotkey_capture()?;
        let action = action.into();
        let expected_revision = self
            .shortcuts
            .as_ref()
            .map(|snapshot| snapshot.revision)
            .ok_or_else(|| missing_snapshot("shortcut"))?;
        let response = self.transport.call(ControlRequest::BeginHotkeyCapture {
            action: action.clone(),
            expected_revision,
        })?;
        let ControlResponse::CaptureLease(lease) = response else {
            return Err(unexpected_response("hotkey capture lease"));
        };
        self.ui.hotkey_capture_lease = Some(lease);
        self.ui.hotkey_capture = Some(HotkeyCapture::new(action));
        Ok(())
    }

    /// Ends the server grab lease and discards any locally captured key.
    pub fn cancel_hotkey_capture(&mut self) -> Result<(), ControlError> {
        if let Some(lease) = self.ui.hotkey_capture_lease {
            expect_unit(
                self.transport
                    .call(ControlRequest::EndHotkeyCapture { lease })?,
            )?;
        }
        self.ui.hotkey_capture_lease = None;
        self.ui.hotkey_capture = None;
        Ok(())
    }

    pub fn capture_hotkey(&mut self, normalized_key: &str) -> bool {
        let Some(capture) = self.ui.hotkey_capture.as_mut() else {
            return false;
        };
        capture.capture(normalized_key);
        true
    }

    pub fn commit_hotkey_capture(&mut self) -> Result<(), ControlError> {
        let Some(capture) = self.ui.hotkey_capture.clone() else {
            return Ok(());
        };
        let lease = self
            .ui
            .hotkey_capture_lease
            .ok_or_else(|| unexpected_response("hotkey capture lease"))?;
        // Restore WM grabs before the shortcut mutation. If End fails, retain the lease
        // and capture so the UI can retry or cancel instead of mutating under suspension.
        expect_unit(
            self.transport
                .call(ControlRequest::EndHotkeyCapture { lease })?,
        )?;
        self.ui.hotkey_capture_lease = None;
        self.ui.hotkey_capture = None;
        let expected_revision = self
            .shortcuts
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        let binding = capture.captured.unwrap_or_default();
        let unchanged = self.shortcuts.as_ref().is_some_and(|snapshot| {
            let assigned = snapshot
                .bindings
                .get(&capture.action)
                .and_then(|flamewm_api::shortcuts::KeyBinding(value)| value.as_deref())
                .filter(|value| !value.is_empty());
            assigned == (!binding.is_empty()).then_some(binding.as_str())
        });
        if unchanged {
            return Ok(());
        }
        let request = if binding.is_empty() {
            ControlRequest::ClearShortcut {
                action: capture.action,
                expected_revision,
            }
        } else {
            ControlRequest::SetShortcut {
                action: capture.action,
                binding,
                expected_revision,
            }
        };
        expect_unit(self.transport.call(request)?)?;
        self.refresh_shortcuts()?;
        self.refresh_settings()
    }

    /// Clears a binding without suspending global shortcut grabs for capture.
    pub fn clear_hotkey(&mut self, action: impl Into<String>) -> Result<(), ControlError> {
        if self.ui.hotkey_capture_lease.is_some() {
            return Err(ControlError {
                name: "com.arkflame.FlameWM1.Error.Busy",
                code: flamewm_api::ErrorCode::Busy,
                message: "end hotkey capture before changing shortcuts".to_owned(),
            });
        }
        let expected_revision = self
            .shortcuts
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        expect_unit(self.transport.call(ControlRequest::ClearShortcut {
            action: action.into(),
            expected_revision,
        })?)?;
        self.refresh_shortcuts()?;
        self.refresh_settings()
    }

    pub fn reset_hotkey(&mut self, action: impl Into<String>) -> Result<(), ControlError> {
        if self.ui.hotkey_capture_lease.is_some() {
            return Err(ControlError {
                name: "com.arkflame.FlameWM1.Error.Busy",
                code: flamewm_api::ErrorCode::Busy,
                message: "end hotkey capture before changing shortcuts".to_owned(),
            });
        }
        let expected_revision = self
            .shortcuts
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        expect_unit(self.transport.call(ControlRequest::ResetShortcut {
            action: action.into(),
            expected_revision,
        })?)?;
        self.refresh_shortcuts()?;
        self.refresh_settings()
    }

    pub fn begin_display_mode(
        &mut self,
        mode: ModeId,
        now_ms: u64,
    ) -> Result<TransactionId, ControlError> {
        let snapshot = self
            .displays
            .as_ref()
            .ok_or_else(|| missing_snapshot("display"))?;
        let output = self
            .ui
            .selected_output
            .clone()
            .ok_or_else(|| missing_snapshot("selected output"))?;
        let response = self.transport.call(ControlRequest::BeginDisplayMode {
            output,
            mode,
            expected_generation: snapshot.generation,
            now_ms,
        })?;
        let ControlResponse::Transaction(transaction) = response else {
            return Err(unexpected_response("display transaction"));
        };
        self.ui.pending_display_transaction = Some(transaction);
        Ok(transaction)
    }

    /// Starts the WM-owned arrangement transaction.
    pub fn set_display_arrangement(
        &mut self,
        placements: Vec<OutputPlacement>,
        now_ms: u64,
    ) -> Result<TransactionId, ControlError> {
        self.begin_display_topology(
            |expected_generation| ControlRequest::SetDisplayArrangement {
                placements,
                expected_generation,
                now_ms,
            },
        )
    }

    /// Makes `output` the primary display, as a revertible WM transaction.
    pub fn set_primary_display(
        &mut self,
        output: OutputId,
        now_ms: u64,
    ) -> Result<TransactionId, ControlError> {
        self.begin_display_topology(|expected_generation| ControlRequest::SetPrimaryDisplay {
            output,
            expected_generation,
            now_ms,
        })
    }

    /// Rotates `output`, as a revertible WM transaction.
    pub fn set_display_rotation(
        &mut self,
        output: OutputId,
        rotation: Rotation,
        now_ms: u64,
    ) -> Result<TransactionId, ControlError> {
        self.begin_display_topology(|expected_generation| ControlRequest::SetDisplayRotation {
            output,
            rotation,
            expected_generation,
            now_ms,
        })
    }

    fn begin_display_topology(
        &mut self,
        request: impl FnOnce(u64) -> ControlRequest,
    ) -> Result<TransactionId, ControlError> {
        let generation = self
            .displays
            .as_ref()
            .ok_or_else(|| missing_snapshot("display"))?
            .generation;
        let response = self.transport.call(request(generation))?;
        let ControlResponse::Transaction(transaction) = response else {
            return Err(unexpected_response("display transaction"));
        };
        self.ui.pending_display_transaction = Some(transaction);
        Ok(transaction)
    }

    pub fn keep_display_mode(&mut self, now_ms: u64) -> Result<(), ControlError> {
        let Some(transaction) = self.ui.pending_display_transaction else {
            return Ok(());
        };
        expect_unit(self.transport.call(ControlRequest::KeepDisplayMode {
            transaction,
            now_ms,
        })?)?;
        self.ui.pending_display_transaction = None;
        self.refresh_displays()
    }

    pub fn revert_display_mode(&mut self) -> Result<(), ControlError> {
        let Some(transaction) = self.ui.pending_display_transaction else {
            return Ok(());
        };
        expect_unit(
            self.transport
                .call(ControlRequest::RevertDisplayMode { transaction })?,
        )?;
        self.ui.pending_display_transaction = None;
        self.refresh_displays()
    }

    pub fn set_shell_scale(&mut self, percent: u16) -> Result<(), ControlError> {
        if !(DISPLAY_SCALE_MIN..=DISPLAY_SCALE_MAX).contains(&percent)
            || !(percent - DISPLAY_SCALE_MIN).is_multiple_of(DISPLAY_SCALE_STEP)
        {
            return Err(ControlError {
                name: "com.arkflame.FlameWM1.Error.InvalidArgument",
                code: flamewm_api::ErrorCode::InvalidArgument,
                message: format!(
                    "display scale must be {DISPLAY_SCALE_MIN}..={DISPLAY_SCALE_MAX} in {DISPLAY_SCALE_STEP}% steps"
                ),
            });
        }
        let snapshot = self
            .displays
            .as_ref()
            .ok_or_else(|| missing_snapshot("display"))?;
        let output = self
            .ui
            .selected_output
            .clone()
            .ok_or_else(|| missing_snapshot("selected output"))?;
        expect_unit(self.transport.call(ControlRequest::SetShellScale {
            output,
            percent,
            expected_revision: snapshot.generation,
        })?)?;
        self.refresh_displays()
    }

    pub fn set_panel_edge(
        &mut self,
        output: OutputId,
        edge: PanelEdge,
    ) -> Result<(), ControlError> {
        let expected_revision = self.panels.as_ref().map_or(0, |snapshot| snapshot.revision);
        self.apply_panel_mutation(ControlRequest::SetPanelEdge {
            output,
            edge,
            expected_revision,
        })
    }

    pub fn set_panel_size(
        &mut self,
        output: OutputId,
        logical_size: u16,
    ) -> Result<(), ControlError> {
        let expected_revision = self.panels.as_ref().map_or(0, |snapshot| snapshot.revision);
        self.apply_panel_mutation(ControlRequest::SetPanelSize {
            output,
            logical_size,
            expected_revision,
        })
    }

    fn apply_panel_mutation(&mut self, request: ControlRequest) -> Result<(), ControlError> {
        match self.transport.call(request.clone()) {
            Ok(response) => {
                expect_unit(response)?;
                self.refresh_panels()
            }
            Err(error) if error.code == flamewm_api::ErrorCode::StaleRevision => {
                self.refresh_panels()?;
                let expected_revision =
                    self.panels.as_ref().map_or(0, |snapshot| snapshot.revision);
                let retry_request = match request {
                    ControlRequest::SetPanelEdge { output, edge, .. } => {
                        ControlRequest::SetPanelEdge {
                            output,
                            edge,
                            expected_revision,
                        }
                    }
                    ControlRequest::SetPanelSize {
                        output,
                        logical_size,
                        ..
                    } => ControlRequest::SetPanelSize {
                        output,
                        logical_size,
                        expected_revision,
                    },
                    _ => return Err(unexpected_response("panel mutation request")),
                };
                expect_unit(self.transport.call(retry_request)?)?;
                self.refresh_panels()
            }
            Err(error) => Err(error),
        }
    }

    fn reconcile_selected_output(&mut self, snapshot: &DisplaySnapshot) {
        let selected_still_exists =
            self.ui.selected_output.as_ref().is_some_and(|selected| {
                snapshot.outputs.iter().any(|output| &output.id == selected)
            });
        if selected_still_exists {
            return;
        }
        self.ui.selected_output = snapshot
            .outputs
            .iter()
            .find(|output| output.primary && output.connected)
            .or_else(|| snapshot.outputs.iter().find(|output| output.connected))
            .map(|output| output.id.clone());
    }
}

/// One ordered unit of Settings control work. The Settings UI queues these on a control worker
/// that owns its own connection, so the UI thread never waits on the bus. Each variant maps to one
/// [`SettingsClient`] method. The worker runs [`run_settings_job`]; the synchronous fallback runs
/// [`run_settings_job_cached`]. Jobs carry their inputs, so a worker needs no UI state to run them.
pub enum SettingsJob {
    SetSetting {
        key: String,
        value: SettingValue,
    },
    ApplySettings(Vec<SettingsChange>),
    ResetSection(String),
    SetTaskbarHeight(u16),
    SetShellScale {
        output: OutputId,
        percent: u16,
    },
    SetOutputBrightness {
        connector: String,
        percent: u8,
    },
    SetPanelEdge {
        output: OutputId,
        edge: PanelEdge,
    },
    /// `expected_generation` is the topology the caller planned from; a changed topology is refused.
    BeginDisplayMode {
        output: OutputId,
        mode: ModeId,
        expected_generation: u64,
        now_ms: u64,
    },
    SetDisplayArrangement {
        placements: Vec<OutputPlacement>,
        expected_generation: u64,
        now_ms: u64,
    },
    SetPrimaryDisplay {
        output: OutputId,
        now_ms: u64,
    },
    SetDisplayRotation {
        output: OutputId,
        rotation: Rotation,
        now_ms: u64,
    },
    /// Resolve only the transaction that the user was actually shown.
    ResolveDisplayConfirmation {
        transaction: TransactionId,
        keep: bool,
        now_ms: u64,
    },
    KeepDisplayMode {
        now_ms: u64,
    },
    RevertDisplayMode,
    BeginHotkeyCapture(String),
    /// Captures `binding` into the open capture and commits it; `Escape` clears the row.
    CommitHotkeyCapture(String),
    CancelHotkeyCapture,
    ClearHotkey(String),
    ResetHotkey(String),
    RefreshSettings,
    RefreshDisplays,
    RefreshShortcuts,
    RefreshPanels,
}

/// Most `GetSystem` reads a brightness write makes while the WM publishes its new level.
const OUTPUT_BRIGHTNESS_READS: usize = 3;

/// Runs one job against `client`, as the control worker does. A write first refreshes the section
/// it reads its revision from, so a change made elsewhere is never written over. The job's own
/// refresh and write share the client's cache, so a later job in the same queue sees this one's
/// result.
pub fn run_settings_job<T: ControlTransport>(
    client: &mut SettingsClient<T>,
    job: SettingsJob,
) -> Result<(), ControlError> {
    run_job(client, job, true)
}

/// Runs one job against the client's own cache, with no re-read before a write. This is how the UI
/// thread ran writes before the control worker existed: each write carries the cached revision. A
/// display arrangement still reads the displays first, because its plan is checked against them.
pub fn run_settings_job_cached<T: ControlTransport>(
    client: &mut SettingsClient<T>,
    job: SettingsJob,
) -> Result<(), ControlError> {
    run_job(client, job, false)
}

/// Runs `refresh` first when `refresh_first` is set. Only write paths use it: reads always refresh.
fn maybe_refresh(
    refresh_first: bool,
    refresh: impl FnOnce() -> Result<(), ControlError>,
) -> Result<(), ControlError> {
    if refresh_first { refresh() } else { Ok(()) }
}

fn run_job<T: ControlTransport>(
    client: &mut SettingsClient<T>,
    job: SettingsJob,
    refresh_first: bool,
) -> Result<(), ControlError> {
    match job {
        SettingsJob::SetSetting { key, value } => {
            maybe_refresh(refresh_first, || client.refresh_settings())?;
            client.apply_setting(key, value)
        }
        SettingsJob::ApplySettings(changes) => {
            maybe_refresh(refresh_first, || client.refresh_settings())?;
            client.apply_settings(changes)
        }
        SettingsJob::ResetSection(section) => {
            maybe_refresh(refresh_first, || client.refresh_settings())?;
            client.reset_section(section)
        }
        SettingsJob::SetTaskbarHeight(height) => {
            maybe_refresh(refresh_first, || client.refresh_settings())?;
            client.set_taskbar_height(height)
        }
        SettingsJob::SetShellScale { output, percent } => {
            maybe_refresh(refresh_first, || client.refresh_displays())?;
            select_job_output(client, &output)?;
            client.set_shell_scale(percent)
        }
        SettingsJob::SetOutputBrightness { connector, percent } => {
            client.set_output_brightness(&connector, percent)?;
            // The WM applies the level after its bus pass, so an early read can still show the old
            // level. Re-read until it shows the written one, at most a few times. The reads carry
            // the published level back in the reply, so the UI slider shows it when its hold ends.
            for _ in 0..OUTPUT_BRIGHTNESS_READS {
                client.refresh_system()?;
                if client.output_brightness_percent(&connector) == Some(percent) {
                    break;
                }
            }
            Ok(())
        }
        SettingsJob::SetPanelEdge { output, edge } => {
            maybe_refresh(refresh_first, || client.refresh_panels())?;
            client.set_panel_edge(output, edge)
        }
        SettingsJob::BeginDisplayMode {
            output,
            mode,
            expected_generation,
            now_ms,
        } => {
            maybe_refresh(refresh_first, || client.refresh_displays())?;
            check_generation(client, expected_generation)?;
            select_job_output(client, &output)?;
            client.begin_display_mode(mode, now_ms).map(|_| ())
        }
        SettingsJob::SetDisplayArrangement {
            placements,
            expected_generation,
            now_ms,
        } => {
            client.refresh_displays()?;
            check_generation(client, expected_generation)?;
            client
                .set_display_arrangement(placements, now_ms)
                .map(|_| ())
        }
        SettingsJob::SetPrimaryDisplay { output, now_ms } => {
            maybe_refresh(refresh_first, || client.refresh_displays())?;
            client.set_primary_display(output, now_ms).map(|_| ())
        }
        SettingsJob::SetDisplayRotation {
            output,
            rotation,
            now_ms,
        } => {
            maybe_refresh(refresh_first, || client.refresh_displays())?;
            client
                .set_display_rotation(output, rotation, now_ms)
                .map(|_| ())
        }
        SettingsJob::KeepDisplayMode { now_ms } => client.keep_display_mode(now_ms),
        SettingsJob::RevertDisplayMode => client.revert_display_mode(),
        SettingsJob::ResolveDisplayConfirmation {
            transaction,
            keep,
            now_ms,
        } => {
            client.refresh_displays()?;
            if client.ui.pending_display_transaction != Some(transaction) {
                return Err(ControlError {
                    name: "com.arkflame.FlameWM1.Error.StaleRevision",
                    code: flamewm_api::ErrorCode::StaleRevision,
                    message: "display confirmation is no longer current".to_owned(),
                });
            }
            if keep {
                client.keep_display_mode(now_ms)
            } else {
                client.revert_display_mode()
            }
        }
        SettingsJob::BeginHotkeyCapture(action) => {
            maybe_refresh(refresh_first, || client.refresh_shortcuts())?;
            client.begin_hotkey_capture(action)
        }
        SettingsJob::CommitHotkeyCapture(binding) => {
            // No open capture means the begin failed; its error is already reported.
            if !client.capture_hotkey(&binding) {
                return Ok(());
            }
            maybe_refresh(refresh_first, || client.refresh_shortcuts())?;
            client.commit_hotkey_capture()
        }
        SettingsJob::CancelHotkeyCapture => client.cancel_hotkey_capture(),
        SettingsJob::ClearHotkey(action) => {
            maybe_refresh(refresh_first, || client.refresh_shortcuts())?;
            client.clear_hotkey(action)
        }
        SettingsJob::ResetHotkey(action) => {
            maybe_refresh(refresh_first, || client.refresh_shortcuts())?;
            client.reset_hotkey(action)
        }
        SettingsJob::RefreshSettings => client.refresh_settings(),
        SettingsJob::RefreshDisplays => {
            client.refresh_displays()?;
            client.refresh_system()
        }
        SettingsJob::RefreshShortcuts => client.refresh_shortcuts(),
        SettingsJob::RefreshPanels => client.refresh_panels(),
    }
}

fn select_job_output<T: ControlTransport>(
    client: &mut SettingsClient<T>,
    output: &OutputId,
) -> Result<(), ControlError> {
    if client.select_output(output) {
        Ok(())
    } else {
        Err(missing_snapshot("selected output"))
    }
}

fn check_generation<T: ControlTransport>(
    client: &SettingsClient<T>,
    expected: u64,
) -> Result<(), ControlError> {
    if client.displays().map_or(0, |snapshot| snapshot.generation) == expected {
        return Ok(());
    }
    Err(ControlError {
        name: "com.arkflame.FlameWM1.Error.StaleRevision",
        code: flamewm_api::ErrorCode::StaleRevision,
        message: "display topology changed; the change was not applied, retry it".to_owned(),
    })
}

/// What a worker's [`SettingsClient`] holds beyond the UI-only page and selected output. The worker
/// sends it back after each job, and the UI-side client adopts it in the order the jobs ran.
#[derive(Debug, Clone, Default)]
pub struct SettingsState {
    settings: Option<SettingsSnapshot>,
    displays: Option<DisplaySnapshot>,
    shortcuts: Option<ShortcutSnapshot>,
    panels: Option<PanelsSnapshot>,
    system: Option<SystemSnapshot>,
    pending_display_transaction: Option<TransactionId>,
    hotkey_capture_lease: Option<u64>,
    hotkey_capture: Option<HotkeyCapture>,
}

impl<T: ControlTransport> SettingsClient<T> {
    #[must_use]
    pub fn state(&self) -> SettingsState {
        SettingsState {
            settings: self.settings.clone(),
            displays: self.displays.clone(),
            shortcuts: self.shortcuts.clone(),
            panels: self.panels.clone(),
            system: self.system.clone(),
            pending_display_transaction: self.ui.pending_display_transaction,
            hotkey_capture_lease: self.ui.hotkey_capture_lease,
            hotkey_capture: self.ui.hotkey_capture.clone(),
        }
    }

    /// Adopts a worker's state. Settings keeps the revision rule of [`Self::adopt_settings`]. The
    /// transaction and capture fields follow the worker, whose jobs are their only writers.
    pub fn adopt_state(&mut self, state: SettingsState) {
        if let Some(settings) = state.settings {
            self.adopt_settings(settings);
        }
        if let Some(displays) = state.displays {
            self.reconcile_selected_output(&displays);
            self.displays = Some(displays);
            // A worker sets its pending transaction only by reading displays (the read takes it from
            // the WM snapshot), so its value is authoritative only once it has read them. A fresh
            // worker has read none and must not clear the transaction the UI still holds.
            self.ui.pending_display_transaction = state.pending_display_transaction;
        }
        if state.shortcuts.is_some() {
            self.shortcuts = state.shortcuts;
        }
        if state.panels.is_some() {
            self.panels = state.panels;
        }
        if state.system.is_some() {
            self.system = state.system;
        }
        self.ui.hotkey_capture_lease = state.hotkey_capture_lease;
        self.ui.hotkey_capture = state.hotkey_capture;
    }
}

fn expect_unit(response: ControlResponse) -> Result<(), ControlError> {
    if response == ControlResponse::Unit {
        Ok(())
    } else {
        Err(unexpected_response("unit response"))
    }
}

fn unexpected_response(expected: &str) -> ControlError {
    ControlError {
        name: "com.arkflame.FlameWM1.Error.InternalFailure",
        code: flamewm_api::ErrorCode::InternalFailure,
        message: format!("control transport returned unexpected response; expected {expected}"),
    }
}

fn missing_snapshot(name: &str) -> ControlError {
    ControlError {
        name: "com.arkflame.FlameWM1.Error.Unavailable",
        code: flamewm_api::ErrorCode::Unavailable,
        message: format!("{name} snapshot is not loaded"),
    }
}

/// One coalesced live-drag write and the revision it must be checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragWrite {
    pub key: String,
    pub value: SettingValue,
    pub revision: u64,
}

/// Latest-value-wins queue for live slider drags. Pure: it owns no transport, so a writer
/// thread (or the UI thread) feeds it and drains it.
///
/// `offer` keeps one pending value per key, replacing the older sample. At most one write is in
/// flight: `take_next` hands out the oldest pending key with its latest value and holds the slot
/// until `complete`. A value offered while a write is in flight stays queued, so the release
/// value is sent after the in-flight write and is never dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragWriteQueue {
    pending: Vec<(String, SettingValue)>,
    in_flight: bool,
    revision: u64,
}

impl DragWriteQueue {
    #[must_use]
    pub fn new(revision: u64) -> Self {
        Self {
            pending: Vec::new(),
            in_flight: false,
            revision,
        }
    }

    /// Replaces the queued value for `key`, or queues it behind the other keys.
    pub fn offer(&mut self, key: impl Into<String>, value: SettingValue) {
        let key = key.into();
        if let Some(slot) = self.pending.iter_mut().find(|(queued, _)| *queued == key) {
            slot.1 = value;
        } else {
            self.pending.push((key, value));
        }
    }

    /// Takes the oldest pending key with its latest value, if no write is in flight.
    pub fn take_next(&mut self) -> Option<DragWrite> {
        if self.in_flight || self.pending.is_empty() {
            return None;
        }
        let (key, value) = self.pending.remove(0);
        self.in_flight = true;
        Some(DragWrite {
            key,
            value,
            revision: self.revision,
        })
    }

    /// Releases the in-flight slot. `Some(revision)` adopts the snapshot revision the server
    /// returned. `None` means the write failed: it is not re-queued, because the UI reports the
    /// error as it does today, but any newer value offered for another write stays pending.
    pub fn complete(&mut self, revision: Option<u64>) {
        self.in_flight = false;
        if let Some(revision) = revision {
            self.revision = revision;
        }
    }

    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// True when nothing is queued and nothing is in flight.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        !self.in_flight && self.pending.is_empty()
    }
}

/// One settled live-drag write, handed from the writer thread back to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum DragWriteOutcome {
    /// The server accepted the write; `snapshot` is the authoritative state after it.
    Applied {
        key: String,
        value: SettingValue,
        snapshot: SettingsSnapshot,
    },
    /// The write was refused or the transport failed; `error` is shown as an ordinary error.
    Failed {
        key: String,
        value: SettingValue,
        error: String,
    },
}

/// Folds `incoming` into `queue` (latest value per key wins), then applies the queue one write at
/// a time. `SettingsClient` chains each write on the revision of the last accepted snapshot. A
/// refused write resynchronises the client, so the write after it carries the server's revision.
pub fn apply_drag_batch<T: ControlTransport>(
    client: &mut SettingsClient<T>,
    queue: &mut DragWriteQueue,
    incoming: impl IntoIterator<Item = (String, SettingValue)>,
) -> Vec<DragWriteOutcome> {
    for (key, value) in incoming {
        queue.offer(key, value);
    }
    let mut outcomes = Vec::new();
    while let Some(DragWrite { key, value, .. }) = queue.take_next() {
        match client.apply_setting(key.clone(), value.clone()) {
            Ok(()) => {
                if let Some(snapshot) = client.settings().cloned() {
                    queue.complete(Some(snapshot.revision));
                    outcomes.push(DragWriteOutcome::Applied {
                        key,
                        value,
                        snapshot,
                    });
                } else {
                    queue.complete(None);
                    outcomes.push(DragWriteOutcome::Failed {
                        key,
                        value,
                        error: "settings snapshot missing".to_owned(),
                    });
                }
            }
            Err(error) => {
                queue.complete(None);
                let _ = client.refresh_settings();
                outcomes.push(DragWriteOutcome::Failed {
                    key,
                    value,
                    error: format!("{}: {}", error.name, error.message),
                });
            }
        }
    }
    outcomes
}

#[cfg(test)]
mod drag_batch_tests {
    use std::collections::VecDeque;

    use flamewm_api::ErrorCode;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use flamewm_control_core::{ControlError, ControlRequest, ControlResponse};

    use super::{
        ControlTransport, DragWriteOutcome, DragWriteQueue, SettingsClient, apply_drag_batch,
    };

    #[derive(Default)]
    struct Scripted {
        responses: VecDeque<Result<ControlResponse, ControlError>>,
    }

    impl ControlTransport for Scripted {
        fn call(&mut self, _request: ControlRequest) -> Result<ControlResponse, ControlError> {
            self.responses.pop_front().expect("scripted response")
        }
    }

    fn settings(revision: u64) -> Result<ControlResponse, ControlError> {
        Ok(ControlResponse::Settings(SettingsSnapshot::new(revision)))
    }

    fn refused() -> Result<ControlResponse, ControlError> {
        Err(ControlError {
            name: "com.arkflame.FlameWM1.Error.InternalFailure",
            code: ErrorCode::InternalFailure,
            message: "stale revision".to_owned(),
        })
    }

    #[test]
    fn latest_value_per_key_is_written_once_and_the_snapshot_is_returned() {
        let mut client = SettingsClient::new(Scripted {
            responses: VecDeque::from(vec![settings(5), settings(6)]),
        });
        assert!(client.refresh_settings().is_ok());
        let mut queue = DragWriteQueue::new(5);
        let outcomes = apply_drag_batch(
            &mut client,
            &mut queue,
            vec![
                ("opacity".to_owned(), SettingValue::Integer(40)),
                ("opacity".to_owned(), SettingValue::Integer(60)),
            ],
        );
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(
            &outcomes[0],
            DragWriteOutcome::Applied { key, value: SettingValue::Integer(60), snapshot }
                if key == "opacity" && snapshot.revision == 6
        ));
        assert!(queue.is_idle());
    }

    #[test]
    fn refused_write_is_reported_and_the_client_resynchronises() {
        let mut client = SettingsClient::new(Scripted {
            responses: VecDeque::from(vec![settings(5), refused(), settings(7)]),
        });
        assert!(client.refresh_settings().is_ok());
        let mut queue = DragWriteQueue::new(5);
        let outcomes = apply_drag_batch(
            &mut client,
            &mut queue,
            vec![("blur".to_owned(), SettingValue::Integer(3))],
        );
        assert_eq!(
            outcomes,
            vec![DragWriteOutcome::Failed {
                key: "blur".to_owned(),
                value: SettingValue::Integer(3),
                error: "com.arkflame.FlameWM1.Error.InternalFailure: stale revision".to_owned(),
            }]
        );
        assert!(queue.is_idle());
        assert_eq!(client.settings().map(|s| s.revision), Some(7));
    }
}

#[cfg(test)]
mod drag_queue_tests {
    use super::{DragWrite, DragWriteQueue, SettingValue};

    fn int(value: i64) -> SettingValue {
        SettingValue::Integer(value)
    }

    #[test]
    fn samples_coalesce_to_the_latest_value() {
        let mut queue = DragWriteQueue::new(7);
        queue.offer("animationSpeed", int(10));
        queue.offer("animationSpeed", int(20));
        queue.offer("animationSpeed", int(30));
        assert_eq!(queue.pending_count(), 1);
        let write = queue.take_next().expect("one coalesced write");
        assert_eq!(
            write,
            DragWrite {
                key: "animationSpeed".to_owned(),
                value: int(30),
                revision: 7,
            }
        );
        assert!(queue.take_next().is_none());
    }

    #[test]
    fn only_one_write_is_in_flight_at_a_time() {
        let mut queue = DragWriteQueue::new(1);
        queue.offer("opacity", int(10));
        assert!(queue.take_next().is_some());
        queue.offer("opacity", int(50));
        assert!(
            queue.take_next().is_none(),
            "second write waits for the first"
        );
        queue.complete(Some(2));
        let write = queue.take_next().expect("latest sample after completion");
        assert_eq!(write.value, int(50));
        assert_eq!(write.revision, 2);
    }

    #[test]
    fn release_value_offered_during_flight_is_sent_last() {
        let mut queue = DragWriteQueue::new(3);
        queue.offer("blur", int(5));
        let first = queue.take_next().expect("first write");
        assert_eq!(first.value, int(5));
        queue.offer("blur", int(9));
        queue.complete(Some(4));
        let last = queue.take_next().expect("final value must be sent");
        assert_eq!(last.value, int(9));
        assert_eq!(last.revision, 4);
        queue.complete(Some(5));
        assert!(queue.is_idle());
    }

    #[test]
    fn keys_keep_their_first_come_order_with_their_own_latest_value() {
        let mut queue = DragWriteQueue::new(0);
        queue.offer("opacity", int(1));
        queue.offer("blur", int(2));
        queue.offer("opacity", int(3));
        assert_eq!(queue.pending_count(), 2);
        let first = queue.take_next().expect("opacity first");
        assert_eq!((first.key.as_str(), first.value), ("opacity", int(3)));
        queue.complete(Some(1));
        let second = queue.take_next().expect("blur second");
        assert_eq!((second.key.as_str(), second.value), ("blur", int(2)));
    }

    #[test]
    fn failed_write_frees_the_slot_without_requeueing_it() {
        let mut queue = DragWriteQueue::new(1);
        queue.offer("opacity", int(1));
        let _ = queue.take_next();
        queue.complete(None);
        assert!(queue.is_idle());
        assert_eq!(queue.revision(), 1);
    }
}

#[cfg(test)]
mod tests;
