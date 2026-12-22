//! X11 resource snapshot emitter: owns the snapshot builder and the mailbox sender.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use flamewm_api::resource_mailbox::Mailbox;
use flamewm_api::resource_policy::{Fact, Rect, SessionId, UnitId, WindowResourceSnapshot};
use flamewm_api::resource_status::{StatusCell, StatusPublisher, StatusSlot};
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_integrations_linux::process_identity::{app_excluded, classify_scope, user_listed};
use flamewm_integrations_linux::resource_conflicts::ResourceConflicts;
use flamewm_integrations_linux::resource_facts::LinuxFactSource;
use flamewm_integrations_linux::resource_runner::{self, RunnerHandle};
use flamewm_platform::settings::ResourceSchedulerPrefs;

use crate::resource_snapshot::{
    AppView, OutputView, ResourceSnapshotBuilder, ResourceViews, SnapshotError, WindowView, XresPid,
};

/// Maps an observation to a policy fact; an absent observation stays `Fact::Unknown`.
#[must_use]
pub fn fact(observed: Option<bool>) -> Fact {
    match observed {
        Some(true) => Fact::Yes,
        Some(false) => Fact::No,
        None => Fact::Unknown,
    }
}

/// Owned output facts gathered from the cached display state.
pub struct OutputFacts {
    pub id: String,
    pub powered: Fact,
    pub bounds: Option<Rect>,
}

/// Owned app facts gathered from the cached client state. Identity is unproven until a validated
/// PID names a launcher scope, so the unit stays `None` otherwise. Safety and exclusion are derived
/// by the emitter from `app_id`, the window's `WM_CLASS`.
pub struct AppFacts {
    pub unit: Option<UnitId>,
    pub app_id: String,
    pub fullscreen_opt_out: bool,
    pub pid: Option<XresPid>,
    pub windows: Vec<WindowView>,
}

/// Owned authoritative facts for one emit; every unknown observation is `Fact::Unknown`.
pub struct WmFacts {
    pub enabled: bool,
    pub seat_active: Fact,
    pub locked: Fact,
    pub outputs: Option<Vec<OutputFacts>>,
    pub apps: Vec<AppFacts>,
}

/// Emits change-only resource snapshots to the mailbox consumer.
pub struct ResourceEmitter {
    builder: ResourceSnapshotBuilder,
    sender: Mailbox<WindowResourceSnapshot, ()>,
    /// `None` when adaptive priority is off or the runner could not start: nothing is built or posted.
    runner: Option<RunnerHandle>,
    /// Written by the runner, read by the control server through `status_publisher`.
    status: StatusSlot,
    /// Latest lock fact from `emit`; unknown counts as locked.
    locked: Rc<Cell<bool>>,
    /// User game-mode exclusions, applied per app on every emit.
    exclusions: Vec<String>,
    settings_revision: Option<u64>,
}

impl ResourceEmitter {
    #[must_use]
    pub fn new(session: SessionId, prefs: &ResourceSchedulerPrefs) -> Self {
        flamewm_applications::set_app_scopes(prefs.adaptive_priority);
        let sender = Mailbox::new();
        let status: StatusSlot = Arc::new(StatusCell::default());
        let runner = if prefs.adaptive_priority {
            let runner_prefs = prefs.runner_prefs();
            match resource_runner::spawn(
                runner_prefs,
                sender.receiver(),
                LinuxFactSource::new(ResourceConflicts::default()),
                Arc::clone(&status),
            ) {
                Ok(runner) => Some(runner),
                Err(error) => {
                    eprintln!("flamewm: resource runner start failed: {error}");
                    None
                }
            }
        } else {
            None
        };
        Self {
            builder: ResourceSnapshotBuilder::new(session),
            sender,
            runner,
            status,
            locked: Rc::new(Cell::new(true)),
            exclusions: prefs.exclusions.0.clone(),
            settings_revision: None,
        }
    }

    /// Applies exclusions from a newer committed settings snapshot.
    pub(crate) fn update_settings(&mut self, snapshot: &SettingsSnapshot) {
        if self
            .settings_revision
            .is_some_and(|revision| snapshot.revision <= revision)
        {
            return;
        }
        self.settings_revision = Some(snapshot.revision);
        if let Some(SettingValue::Text(value)) = snapshot.values.get("gameModeExclusions") {
            self.exclusions = value
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }

    /// Status publisher for the control server. `None` when no runner owns the stream, so the
    /// `ResourceScheduler.Status` call reports unavailable instead of a fabricated status.
    #[must_use]
    pub fn status_publisher(&self) -> Option<StatusPublisher> {
        self.runner.as_ref()?;
        let locked = Rc::clone(&self.locked);
        Some(StatusPublisher::new(
            Arc::clone(&self.status),
            Rc::new(move || locked.get()),
        ))
    }

    /// Posts the snapshot when the authoritative content changed since the last emit. Returns
    /// `Ok(false)` without building anything when no runner owns the stream.
    pub fn emit(&mut self, facts: &WmFacts) -> Result<bool, SnapshotError> {
        self.locked.set(!matches!(facts.locked, Fact::No));
        if self.runner.is_none() {
            return Ok(false);
        }
        let outputs: Option<Vec<OutputView<'_>>> = facts.outputs.as_ref().map(|outputs| {
            outputs
                .iter()
                .map(|output| OutputView {
                    id: &output.id,
                    powered: output.powered,
                    bounds: output.bounds,
                })
                .collect()
        });
        let apps: Vec<AppView<'_>> = facts
            .apps
            .iter()
            .map(|app| {
                let excluded = app_excluded(&app.app_id, &self.exclusions);
                AppView {
                    unit: app.unit.as_ref(),
                    safety: classify_scope(app.unit.as_ref(), excluded),
                    excluded,
                    game_mode_excluded: user_listed(&app.app_id, &self.exclusions),
                    fullscreen_opt_out: app.fullscreen_opt_out,
                    pid: app.pid,
                    windows: &app.windows,
                }
            })
            .collect();
        let views = ResourceViews {
            enabled: facts.enabled,
            seat_active: facts.seat_active,
            locked: facts.locked,
            outputs: outputs.as_deref(),
            apps: &apps,
        };
        self.builder.emit(&views, &self.sender)
    }

    /// Shutdown: post a disabled snapshot so the consumer releases everything, close the lane, then
    /// stop the runner so it processes the release before it exits.
    pub fn release_all(&mut self) {
        let facts = WmFacts {
            enabled: false,
            seat_active: Fact::Unknown,
            locked: Fact::Unknown,
            outputs: None,
            apps: Vec::new(),
        };
        if let Err(error) = self.emit(&facts) {
            eprintln!("flamewm: resource snapshot release failed: {error:?}");
        }
        self.sender.close();
        drop(self.runner.take());
    }
}
