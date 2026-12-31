use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use flamewm_api::applications::{ApplicationLaunchOptions, DesktopApplication};
use flamewm_api::capabilities::Capabilities;
use flamewm_api::clipboard::{ClipboardHistoryEntry, ClipboardRequest};
use flamewm_api::display::DisplaySnapshot;
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::ports::EnginePorts;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_api::settings::{
    SettingValue, SettingsChange, SettingsSnapshot, SettingsTransaction, setting_bool,
};
use flamewm_api::shortcuts::ShortcutSnapshot;
use flamewm_api::system::{SystemAction, SystemSnapshot};
use flamewm_api::wm_features::{FullscreenMonitorSpan, InteractiveMoveResize};
use flamewm_api::workspace::WorkspaceSnapshot;
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, FlameResult, ModeId, OutputId, PanelEdge, Rect,
    TaskEntryId, TransactionId, WindowRef,
};

use crate::panel::TaskbarFrame;

/// Session log that receives the settings notice. When no state directory is usable it falls back
/// to the per-user `/tmp` log that every other binary uses; a fixed `/tmp` name would be shared by
/// all accounts on the machine.
fn settings_notice_log(uid: u32, xdg_state_home: Option<&OsStr>, home: Option<&Path>) -> PathBuf {
    flamewm_session_core::diagnostics::session_log_path(
        xdg_state_home,
        home,
        &flamewm_session_core::diagnostics::fallback_log_path(uid),
    )
}

/// The desktop selection rubber band a compositor draws for the desktop: logical rect in the
/// desktop window's own coordinates. The band is a ring only (same as the snap preview); it has
/// no fill and no fill parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopMarquee {
    pub rect: Rect,
}
use crate::scale::is_supported_scale;
use crate::services::applications::ApplicationService;
use crate::services::background::BackgroundService;
use crate::services::display::DisplayService;
use crate::services::panels::PanelService;
use crate::services::session::SessionService;
use crate::services::settings::{SettingEffects, SettingsService};
use crate::services::shortcuts::{ShortcutService, effective_registry};
use crate::services::weather::WeatherFeedService;
use crate::services::windows::WindowService;
use crate::services::workspaces::{WorkspaceService, count_store_path};
use crate::shortcuts::ShortcutRegistry;
use crate::system::{AUDIO_RAISE_MAXIMUM_KEY, SystemActionHandler, SystemService};

/// Process composition root for `FlameWM` product state.
///
/// The engine adapter is owned once. Product services never retain pointers/references into it;
/// every command borrows the required port for exactly the duration of that command. This avoids
/// the native shutdown/UAF class where views outlived raw service/engine pointers.
pub struct PlatformHost<E: EnginePorts> {
    engine: E,
    started: bool,
    /// Login-screen host: `start` reads, sweeps and migrates no user settings file. Set through
    /// `with_greeter_mode` before `start`.
    greeter: bool,
    generation: u64,
    windows: WindowService,
    workspaces: WorkspaceService,
    displays: DisplayService,
    panels: PanelService,
    settings: SettingsService,
    shortcuts: ShortcutService,
    applications: ApplicationService,
    session: SessionService,
    background: BackgroundService,
    system: SystemService,
    weather: WeatherFeedService,
    clipboard_entries: Vec<ClipboardHistoryEntry>,
    /// Clipboard history requests from this control turn, oldest first. A queue, not a single slot: two
    /// requests in one turn (for example two per-entry removes) must both apply.
    clipboard_requests: VecDeque<ClipboardRequest>,
    /// Set by the backend that draws the desktop marquee itself (the Wayland compositor).
    marquee_overlay: bool,
    /// Latest marquee the desktop asked for; `None` while hidden.
    marquee: Option<DesktopMarquee>,
    /// `marquee` changed since the backend last took it.
    marquee_changed: bool,
    /// Connected output IDs the persisted per-output scales were last applied against. A DRM
    /// output that appears after startup is not in this set, so `display_snapshot` re-seeds.
    scale_seed_outputs: std::collections::BTreeSet<OutputId>,
}

impl<E: EnginePorts> PlatformHost<E> {
    #[must_use]
    pub fn new(engine: E, settings_path: PathBuf) -> Self {
        Self {
            engine,
            started: false,
            greeter: false,
            generation: 0,
            windows: WindowService::default(),
            workspaces: WorkspaceService::new(count_store_path(&settings_path)),
            displays: DisplayService::default(),
            panels: PanelService::default(),
            settings: SettingsService::new(settings_path),
            shortcuts: ShortcutService::default(),
            applications: ApplicationService::default(),
            session: SessionService,
            background: BackgroundService::default(),
            system: SystemService::default(),
            weather: WeatherFeedService::default(),
            clipboard_entries: Vec::new(),
            clipboard_requests: VecDeque::new(),
            marquee_overlay: false,
            marquee: None,
            marquee_changed: false,
            scale_seed_outputs: std::collections::BTreeSet::new(),
        }
    }

    /// Selects the login-screen host. Call it before `start`: the host then reads, sweeps and migrates
    /// no user settings file, and the settings service refuses every save, so the greeter runs on the
    /// product defaults.
    #[must_use]
    pub fn with_greeter_mode(mut self, enabled: bool) -> Self {
        self.greeter = enabled;
        if enabled {
            self.settings.disable_persistence();
        }
        self
    }

    pub fn start(&mut self) -> FlameResult<()> {
        if self.started {
            return Ok(());
        }
        // The login screen reads no user file and keeps the product defaults.
        if !self.greeter {
            self.load_user_settings()?;
        }
        self.sync_volume_cap();
        self.windows.refresh(&self.engine)?;
        self.displays.refresh(&mut self.engine)?;
        if !self.greeter {
            self.archive_legacy_output_settings();
        }
        self.seed_persisted_shell_scales()?;
        let displays = self.displays.cached().cloned().ok_or_else(|| {
            FlameError::new(ErrorCode::InternalFailure, "display snapshot missing")
        })?;
        self.panels.sync_outputs_with_coordinate_scale(
            &displays,
            self.engine.panel_coordinate_scale_percent(),
        );
        self.seed_persisted_panel_edges();
        self.panels
            .reconcile_taskbar_height(self.settings.current().effective().taskbar_height);
        self.panels
            .reconcile_taskbar_frame(TaskbarFrame::from_settings(self.settings.current()));
        self.panels
            .reconcile_taskbar_enabled(self.settings.current().effective().taskbar_enabled);
        self.started = true;
        self.generation = self.generation.saturating_add(1).max(1);
        Ok(())
    }

    /// Reads the signed-in user's settings file at startup and makes it the live settings.
    fn load_user_settings(&mut self) -> FlameResult<()> {
        let path = self.settings.path().to_path_buf();
        let epoch_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        // Before the writer thread exists: drop temp files an earlier interrupted write of this pid left.
        #[cfg(not(test))]
        crate::settings::cleanup_own_temps(&path, std::process::id());
        let loaded = crate::settings::load_settings(&path, epoch_secs);
        // One notice per quarantine event. `load_settings` already printed its single `flamewm:`
        // line; the returned text is recorded once as the user notice in the shared session log.
        // There is no shell notification port here (the shell's NotificationProvider is a D-Bus
        // server, not a client this crate can call), so the failure-record API is the sink.
        // Unit tests load quarantined fixtures many times; their notices stay out of the live log.
        if let Some(notice) = loaded.notice.filter(|_| cfg!(not(test))) {
            use flamewm_session_core::diagnostics::{
                BlastRadius, FailureCode, FailureRecord, append_record,
            };
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let log = settings_notice_log(
                rustix::process::getuid().as_raw(),
                std::env::var_os("XDG_STATE_HOME").as_deref(),
                home.as_deref(),
            );
            let record = FailureRecord::new(
                "settings",
                FailureCode::SubsystemError,
                notice,
                BlastRadius::new(["session", "shell", "wm"], ["custom_settings"]),
                true,
                epoch_secs,
            );
            if let Err(error) = append_record(&log, &record) {
                flamewm_api::diag_eprintln!(
                    "flamewm: settings notice record write failed: {error}"
                );
            }
        }
        // A file that could not be read holds the user's settings, which the defaults above do not
        // reflect. Saves wait until it reads again, so the defaults never replace it.
        if loaded.unreadable {
            self.settings.mark_unreadable();
        }
        // Only a parsed file bumps the revision away from defaults, so a missing or quarantined
        // file keeps the untouched default store and revision.
        if loaded.settings != crate::settings::ProductSettings::default() {
            self.settings
                .load_text(&crate::settings::ConfigStore::serialize(&loaded.settings))?;
        }
        Ok(())
    }

    /// The legacy single-output settings key is `default`. `XWayland`'s `RandR` output is
    /// named `wayland-0`; resolve this alias only when exactly one output is connected.
    /// Never guess an output on multi-monitor systems.
    fn persisted_output_id(&self, name: &str) -> OutputId {
        if name == "default"
            && let Some(snapshot) = self.displays.cached()
        {
            let mut connected = snapshot.outputs.iter().filter(|out| out.connected);
            if let Some(only) = connected.next()
                && connected.next().is_none()
            {
                return only.id.clone();
            }
        }
        OutputId::new(name.to_owned())
    }

    fn archive_legacy_output_settings(&mut self) {
        if !self.engine.uses_connector_output_ids() {
            return;
        }
        let primary = self.displays.cached().and_then(|snapshot| {
            snapshot
                .outputs
                .iter()
                .find(|output| output.connected && output.primary)
                .map(|output| output.id.as_str().to_owned())
        });
        if let Err(error) = self
            .settings
            .migrate_wayland_output_slots(primary.as_deref())
        {
            flamewm_api::diag_eprintln!(
                "flamewm: could not archive legacy output settings: {error}"
            );
        }
    }

    /// Re-applies persisted panel edges after panels exist for the connected outputs. An entry for a
    /// disconnected output is skipped with a stderr diagnostic so it cannot block startup.
    fn seed_persisted_panel_edges(&mut self) {
        for (output, edge) in &self.settings.current().panel_edges {
            let revision = self.panels.revision();
            let target = self.persisted_output_id(output);
            if let Err(error) = self.panels.set_edge(&target, *edge, revision) {
                flamewm_api::diag_eprintln!(
                    "flamewm: persisted panel edge for {output} not applied: {error}"
                );
            }
        }
    }

    /// Applies persisted per-output shell scales to the display snapshot at startup.
    ///
    /// Entries for outputs that are not connected are skipped (`NotFound`) with a one-line stderr diagnostic. Entries rejected by the
    /// setter as invalid (`InvalidArgument`) are skipped so a bad persisted value cannot block startup.
    /// The generation is re-read per entry because each applied scale bumps it.
    fn seed_persisted_shell_scales(&mut self) -> FlameResult<()> {
        for (output, scale) in &self.settings.current().per_output_scale {
            let generation = self.cached_generation();
            let target = self.persisted_output_id(output);
            match self.displays.set_shell_scale(&target, *scale, generation) {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => {
                    let connected = self.displays.cached().map_or_else(
                        || "none (display snapshot not cached)".to_owned(),
                        |snapshot| {
                            snapshot
                                .outputs
                                .iter()
                                .filter(|candidate| candidate.connected)
                                .map(|candidate| candidate.id.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                    );
                    flamewm_api::diag_eprintln!(
                        "flamewm: persisted scale.{output} matches no connected output; connected outputs: {connected}"
                    );
                }
                Err(error) if error.code == ErrorCode::InvalidArgument => {}
                Err(error) => return Err(error),
            }
        }
        self.scale_seed_outputs = displays::connected_output_ids(self.displays.cached());
        Ok(())
    }

    /// Pushes per-output scale changes from a committed settings transaction into the display snapshot.
    ///
    /// Runs only after the settings are persisted. Outputs whose scale was removed (or reset by the
    /// `displays` section) return to 100. Failures are diagnosed on stderr rather than failing the
    /// already-committed transaction; when no display snapshot is cached yet, startup seeding applies it.
    fn sync_runtime_shell_scales(
        &mut self,
        before: &std::collections::BTreeMap<String, u16>,
        after: &std::collections::BTreeMap<String, u16>,
    ) {
        let mut targets: Vec<(&String, u16)> = after
            .iter()
            .filter(|(output, scale)| before.get(*output) != Some(*scale))
            .map(|(output, scale)| (output, *scale))
            .collect();
        targets.extend(
            before
                .keys()
                .filter(|output| !after.contains_key(*output))
                .map(|output| (output, 100)),
        );
        for (output, scale) in targets {
            let Some(generation) = self.displays.cached().map(|snapshot| snapshot.generation)
            else {
                return;
            };
            match self
                .displays
                .set_shell_scale(&OutputId::new(output.clone()), scale, generation)
            {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => {
                    flamewm_api::diag_eprintln!(
                        "flamewm: scale.{output} matches no connected output"
                    );
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm: failed to apply scale.{output}: {}",
                        error.message
                    );
                }
            }
        }
    }

    /// Generation of the cached display snapshot; 0 before the first display refresh.
    fn cached_generation(&self) -> u64 {
        self.displays
            .cached()
            .map_or(0, |snapshot| snapshot.generation)
    }

    pub fn stop(&mut self) {
        if !self.started {
            return;
        }
        self.panels.close_start();
        self.started = false;
        self.generation = self.generation.saturating_add(1).max(1);
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// The shared list plus the capabilities only this backend can honour.
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        let capabilities = Capabilities::current();
        if self.marquee_overlay {
            capabilities.with(flamewm_api::capabilities::names::DESKTOP_MARQUEE_OVERLAY)
        } else {
            capabilities
        }
    }

    /// Enables the desktop marquee requests for a backend that draws them. Disabling hides a
    /// marquee that is still shown.
    pub fn set_marquee_overlay(&mut self, enabled: bool) {
        self.marquee_overlay = enabled;
        if !enabled {
            self.desktop_marquee_end();
        }
    }

    /// Shows the desktop marquee at `rect` (desktop-window logical px). Refused unless enabled.
    pub fn desktop_marquee_begin(&mut self, rect: Rect) -> FlameResult<()> {
        self.require_marquee_overlay()?;
        Self::marquee_rect_is_valid(rect)?;
        let next = DesktopMarquee { rect };
        if self.marquee != Some(next) {
            self.marquee = Some(next);
            self.marquee_changed = true;
        }
        Ok(())
    }

    /// Moves the shown marquee to `rect`. Refused unless a marquee is shown.
    pub fn desktop_marquee_update(&mut self, rect: Rect) -> FlameResult<()> {
        self.require_marquee_overlay()?;
        Self::marquee_rect_is_valid(rect)?;
        let Some(current) = self.marquee else {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "no desktop marquee is shown",
            ));
        };
        if current.rect != rect {
            self.marquee = Some(DesktopMarquee { rect });
            self.marquee_changed = true;
        }
        Ok(())
    }

    /// Hides the desktop marquee. Idempotent.
    pub fn desktop_marquee_end(&mut self) {
        if self.marquee.take().is_some() {
            self.marquee_changed = true;
        }
    }

    /// The marquee state after the last change, once per change: `Some(None)` means hidden.
    /// Returns `None` when nothing changed since the previous take.
    pub fn take_desktop_marquee(&mut self) -> Option<Option<DesktopMarquee>> {
        std::mem::take(&mut self.marquee_changed).then_some(self.marquee)
    }

    fn require_marquee_overlay(&self) -> FlameResult<()> {
        if self.marquee_overlay {
            Ok(())
        } else {
            Err(FlameError::unsupported(
                "desktop marquee overlay is not available on this backend",
            ))
        }
    }

    fn marquee_rect_is_valid(rect: Rect) -> FlameResult<()> {
        if rect.width > 0 && rect.height > 0 {
            Ok(())
        } else {
            Err(FlameError::invalid("desktop marquee needs a positive size"))
        }
    }

    pub fn refresh_windows(&mut self) -> FlameResult<bool> {
        let changed = self.windows.refresh(&self.engine)?;
        if changed {
            let _ = self.panels.reconcile_windows(self.windows.cached());
        }
        Ok(changed)
    }

    /// The windows as of the last `refresh_windows`, without another port sweep.
    #[must_use]
    pub fn cached_windows(&self) -> &[flamewm_api::window::WindowSnapshot] {
        self.windows.cached()
    }

    pub fn activate_window(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows.activate(&mut self.engine, window)
    }

    pub fn minimize_window(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows.minimize(&mut self.engine, window)
    }

    pub fn restore_window(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows.restore(&mut self.engine, window)
    }

    pub fn close_window(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows.close(&mut self.engine, window)
    }

    pub fn workspace_snapshot(&self) -> FlameResult<WorkspaceSnapshot> {
        let mut snapshot = self.workspaces.snapshot(&self.engine)?;
        snapshot.occupancy = flamewm_api::workspace::occupancy_counts(
            self.windows
                .cached()
                .iter()
                .map(|window| window.workspace.index),
            snapshot.count,
        );
        Ok(snapshot)
    }

    /// The persisted workspace count, when the session has one.
    ///
    /// A compositor that owns its own topology (Wayland) needs the count before it can build a
    /// snapshot, so this reads the store rather than requiring a working [`WorkspacePort`].
    #[must_use]
    pub fn workspace_count(&self) -> Option<usize> {
        self.workspaces.load_count()
    }

    pub fn activate_workspace(&mut self, index: usize, expected_revision: u64) -> FlameResult<()> {
        self.workspaces
            .activate(&mut self.engine, index, expected_revision)
    }

    pub fn insert_workspace_after(
        &mut self,
        index: usize,
        expected_revision: u64,
    ) -> FlameResult<()> {
        self.workspaces
            .insert_after(&mut self.engine, index, expected_revision)
    }

    pub fn remove_workspace(&mut self, index: usize, expected_revision: u64) -> FlameResult<()> {
        self.workspaces
            .remove(&mut self.engine, index, expected_revision)
    }

    /// Reconcile the saved workspace count after a backend rejects a queued topology plan.
    pub fn restore_workspace_count(&self, count: usize) -> FlameResult<()> {
        self.workspaces.restore_count(count)
    }

    pub fn move_window_to_workspace(
        &mut self,
        window: WindowRef,
        index: usize,
        expected_revision: u64,
    ) -> FlameResult<()> {
        // Reject a stale window generation before the workspace engine sees it, as close does.
        self.windows.get(&self.engine, window)?;
        self.workspaces
            .move_window(&mut self.engine, window, index, expected_revision)
    }

    pub fn request_window_preview(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows.get(&self.engine, window)?;
        self.engine.request_preview(window)
    }

    /// Moves a managed window to a connected output; the backend owns the geometry policy.
    pub fn move_window_to_output(
        &mut self,
        window: WindowRef,
        output: &OutputId,
    ) -> FlameResult<()> {
        // Reject a stale window generation before the engine sees it, as close does.
        self.windows.get(&self.engine, window)?;
        self.engine.move_window_to_output(window, output)
    }

    pub fn showing_desktop(&self) -> FlameResult<bool> {
        self.windows.showing_desktop(&self.engine)
    }

    pub fn set_showing_desktop(&mut self, show: bool) -> FlameResult<()> {
        self.windows.set_showing_desktop(&mut self.engine, show)?;
        let _ = self.refresh_windows()?;
        Ok(())
    }

    pub fn set_fullscreen_monitors(
        &mut self,
        window: WindowRef,
        span: FullscreenMonitorSpan,
    ) -> FlameResult<()> {
        self.windows
            .set_fullscreen_monitors(&mut self.engine, window, span)
    }

    pub fn begin_interactive_move_resize(
        &mut self,
        request: InteractiveMoveResize,
    ) -> FlameResult<()> {
        self.windows
            .begin_interactive_move_resize(&mut self.engine, request)
    }

    pub fn cancel_interactive_move_resize(&mut self, window: WindowRef) -> FlameResult<()> {
        self.windows
            .cancel_interactive_move_resize(&mut self.engine, window)
    }

    /// Flips `dock.autoHide` (Alt+Super+D). A missing key counts as the default, which is on.
    pub fn toggle_dock_auto_hide(&mut self) -> FlameResult<SettingsSnapshot> {
        let transaction = dock_auto_hide_transaction(&self.settings_snapshot());
        self.apply_settings(&transaction)
    }

    #[must_use]
    pub fn settings_snapshot(&self) -> SettingsSnapshot {
        self.settings.snapshot()
    }

    /// Borrowed [`Self::settings_snapshot`] for readers that only look at a few keys.
    #[must_use]
    pub fn settings_snapshot_ref(&self) -> &SettingsSnapshot {
        self.settings.snapshot_ref()
    }

    /// Pushes the committed "raise maximum volume" value into the system service, the one
    /// authority every volume write (UI, keys, IPC) is clamped against.
    fn sync_volume_cap(&mut self) {
        let raise = setting_bool(&self.settings.snapshot(), AUDIO_RAISE_MAXIMUM_KEY, false);
        self.system.set_raise_maximum_volume(raise);
    }

    /// Writes debounced settings state to disk before returning.
    pub fn flush_settings(&self) -> FlameResult<()> {
        self.settings.flush()
    }

    pub fn apply_settings(
        &mut self,
        transaction: &SettingsTransaction,
    ) -> FlameResult<SettingsSnapshot> {
        // Validate scale values before any side effect so an invalid scale rejects the whole transaction.
        validate_requested_scales(transaction)?;
        let effects = SettingEffects::for_transaction(transaction);
        // Only a scale-changing transaction needs the before map; cloning it for every settings
        // edit was pure overhead.
        let scales_before = effects
            .shell_scales
            .then(|| self.settings.current().per_output_scale.clone());
        let snapshot = self.settings.apply(&mut self.engine, transaction)?;
        self.sync_volume_cap();
        // Settings are now committed; push the resulting per-output scales into the display snapshot.
        if let Some(scales_before) = scales_before {
            let scales_after = self.settings.current().per_output_scale.clone();
            self.sync_runtime_shell_scales(&scales_before, &scales_after);
            // Panel thickness is derived from the display scale at sync time, so re-run the
            // startup reconcile for outputs once scales have moved.
            if let Some(displays) = self.displays.cached().cloned() {
                self.panels.sync_outputs_with_coordinate_scale(
                    &displays,
                    self.engine.panel_coordinate_scale_percent(),
                );
            }
        }
        if effects.taskbar_height
            && let Some(flamewm_api::settings::SettingValue::Integer(logical_size)) =
                snapshot.values.get("taskbarHeight")
        {
            let logical_size = (*logical_size).try_into().map_err(|_| {
                FlameError::new(ErrorCode::InvalidArgument, "taskbarHeight is out of range")
            })?;
            self.panels.reconcile_taskbar_height(logical_size);
        }
        if effects.taskbar_frame {
            self.panels
                .reconcile_taskbar_frame(TaskbarFrame::from_settings(self.settings.current()));
            self.panels
                .reconcile_taskbar_enabled(self.settings.current().effective().taskbar_enabled);
        }
        Ok(snapshot)
    }

    /// Revision of the panels state (edges, sizes, task strip, pins) without copying it; pair with
    /// `panels_snapshot` only when it moved.
    #[must_use]
    pub fn panels_revision(&self) -> u64 {
        self.panels.revision()
    }

    /// Generation of the settings data `settings_snapshot` is built from. It moves on every real
    /// change (committed, scale, panel edge, derived), so a reader may reuse a snapshot it already took.
    #[must_use]
    pub fn settings_generation(&self) -> u64 {
        self.settings.change_generation()
    }

    #[must_use]
    pub fn panels_snapshot(&self) -> PanelsSnapshot {
        self.panels.snapshot()
    }

    /// Physical output geometry and panel-reserved work area for WM geometry decisions.
    #[must_use]
    pub fn output_work_areas(&self) -> Vec<(OutputId, flamewm_api::Rect, flamewm_api::Rect, bool)> {
        self.panels.work_area_view()
    }

    pub fn set_panel_edge(
        &mut self,
        output: &OutputId,
        edge: PanelEdge,
        expected_revision: u64,
    ) -> FlameResult<()> {
        let previous = self.panels.manager().panel(output).map(|panel| panel.edge);
        self.panels.set_edge(output, edge, expected_revision)?;
        let Err(error) = self.settings.persist_panel_edge(output.as_str(), edge) else {
            return Ok(());
        };
        // Roll the panel back so the live edge and the settings file never diverge.
        if let Some(previous) = previous {
            let revision = self.panels.revision();
            if let Err(restore_error) = self.panels.set_edge(output, previous, revision) {
                flamewm_api::diag_eprintln!(
                    "flamewm: panel edge rollback failed after persistence error: {restore_error}"
                );
            }
        }
        Err(error)
    }

    pub fn set_panel_size(
        &mut self,
        output: &OutputId,
        logical_size: u16,
        expected_revision: u64,
    ) -> FlameResult<()> {
        self.panels
            .set_size(output, logical_size, expected_revision)
    }

    pub fn pin_app(&mut self, app: DesktopAppId, expected_revision: u64) -> FlameResult<bool> {
        self.panels.pin_app(app, expected_revision)
    }

    pub fn unpin_app(&mut self, app: &DesktopAppId, expected_revision: u64) -> FlameResult<bool> {
        self.panels.unpin_app(app, expected_revision)
    }

    pub fn reorder_task_entry(
        &mut self,
        entry_id: &TaskEntryId,
        to: usize,
        expected_revision: u64,
    ) -> FlameResult<bool> {
        self.panels.reorder_entry(entry_id, to, expected_revision)
    }

    pub fn toggle_start(&mut self) -> bool {
        self.panels.toggle_start()
    }

    pub fn replace_applications(&mut self, applications: Vec<DesktopApplication>) -> bool {
        self.applications.replace_catalog(applications)
    }

    #[must_use]
    pub fn search_applications(&self, query: &str) -> Vec<DesktopApplication> {
        self.applications.search(query)
    }

    pub fn launch_application(
        &mut self,
        app: &DesktopAppId,
        options: &ApplicationLaunchOptions,
    ) -> FlameResult<()> {
        self.applications.launch(&mut self.engine, app, options)
    }

    #[must_use]
    pub fn session_capabilities(&self) -> SessionCapabilities {
        self.session.capabilities(&self.engine)
    }

    pub fn session_action(&mut self, action: SessionAction) -> FlameResult<()> {
        self.session.perform(&mut self.engine, action)
    }

    /// History the compositor last published (newest first). Empty for engines without clipboard history.
    #[must_use]
    pub fn clipboard_history_snapshot(&self) -> Vec<ClipboardHistoryEntry> {
        self.clipboard_entries.clone()
    }

    /// The compositor republishes its clipboard history at the start of every control turn.
    pub fn set_clipboard_history(&mut self, entries: Vec<ClipboardHistoryEntry>) {
        self.clipboard_entries = entries;
    }

    /// Queues selection of a listed entry; the compositor applies it after the turn. Unknown ids are refused.
    pub fn request_clipboard_select(&mut self, id: u64) -> FlameResult<()> {
        if !self.clipboard_entries.iter().any(|entry| entry.id == id) {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "clipboard history entry is not listed",
            ));
        }
        self.clipboard_requests
            .push_back(ClipboardRequest::Select(id));
        Ok(())
    }

    /// Queues removal of one listed entry; the listing drops it at once, and the compositor applies
    /// the removal after the turn. Unknown ids are refused. The CLIPBOARD selection is not changed.
    pub fn request_clipboard_remove(&mut self, id: u64) -> FlameResult<()> {
        if !self.clipboard_entries.iter().any(|entry| entry.id == id) {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "clipboard history entry is not listed",
            ));
        }
        self.clipboard_entries.retain(|entry| entry.id != id);
        self.clipboard_requests
            .push_back(ClipboardRequest::Remove(id));
        Ok(())
    }

    /// Queues clearing the clipboard history; the listed entries are dropped at once.
    pub fn request_clipboard_clear(&mut self) {
        self.clipboard_entries.clear();
        self.clipboard_requests.push_back(ClipboardRequest::Clear);
    }

    /// Takes the oldest request queued by the control surface, for the compositor to apply.
    pub fn take_clipboard_request(&mut self) -> Option<ClipboardRequest> {
        self.clipboard_requests.pop_front()
    }

    /// Latest weather payload published by the shell (revision 0 when none was published).
    #[must_use]
    pub fn weather_feed_snapshot(&self) -> flamewm_api::weather::WeatherFeedSnapshot {
        self.weather.snapshot()
    }

    /// Caches a shell-published weather payload; `true` when the cached payload changed.
    pub fn publish_weather_feed(&mut self, payload: String) -> FlameResult<bool> {
        self.weather.publish(payload)
    }

    #[must_use]
    pub fn background(&self) -> &BackgroundService {
        &self.background
    }

    #[must_use]
    pub fn engine(&self) -> &E {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }
}

impl<E: EnginePorts> Drop for PlatformHost<E> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Rejects `scale.<output>` values outside the supported bucket set before the transaction is committed.
/// Uses the same validator as `DisplayService::set_shell_scale`, so no state is touched on failure.
fn validate_requested_scales(transaction: &SettingsTransaction) -> FlameResult<()> {
    for change in &transaction.changes {
        if !change.key.starts_with("scale.") {
            continue;
        }
        if let Some(flamewm_api::settings::SettingValue::Integer(scale)) = change.value.as_ref() {
            let supported = u16::try_from(*scale).is_ok_and(is_supported_scale);
            if !supported {
                return Err(FlameError::new(
                    ErrorCode::InvalidArgument,
                    "shell scale must be 100..=200 in 5% steps",
                ));
            }
        }
    }
    Ok(())
}

mod displays;
mod shortcuts;
mod system;

/// The transaction that flips `dock.autoHide` against the current revision.
fn dock_auto_hide_transaction(snapshot: &SettingsSnapshot) -> SettingsTransaction {
    let auto_hide = setting_bool(snapshot, "dock.autoHide", true);
    SettingsTransaction {
        expected_revision: snapshot.revision,
        changes: vec![SettingsChange {
            key: "dock.autoHide".to_owned(),
            value: Some(SettingValue::Boolean(!auto_hide)),
        }],
        reset_section: None,
    }
}

#[cfg(test)]
mod tests;
