//! X11 resource snapshot emitter: owns the snapshot builder and the mailbox sender.

use flamewm_api::resource_mailbox::Mailbox;
use flamewm_api::resource_policy::{Fact, MemberSafety, Rect, SessionId, UnitId, WindowResourceSnapshot};
use flamewm_api::resource_worker::Prefs;
use flamewm_integrations_linux::resource_backend::NoopResourceBackend;
use flamewm_integrations_linux::resource_conflicts::ResourceConflicts;
use flamewm_integrations_linux::resource_facts::LinuxFactSource;
use flamewm_integrations_linux::resource_runner::{self, RunnerHandle};
use flamewm_platform::settings::ResourceSchedulerPrefs;

use crate::resource_snapshot::{
    AppView, OutputView, ResourceSnapshotBuilder, ResourceViews, SnapshotError, WindowView,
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

/// Owned app facts gathered from the cached client state. Identity is unproven until a verified
/// unit exists, so the WM reports `unit: None` and fails closed on safety, exclusion and boost.
pub struct AppFacts {
    pub unit: Option<UnitId>,
    pub safety: MemberSafety,
    pub excluded: bool,
    pub fullscreen_opt_out: bool,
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
}

impl ResourceEmitter {
    #[must_use]
    pub fn new(session: SessionId, prefs: &ResourceSchedulerPrefs) -> Self {
        let sender = Mailbox::new();
        let runner = if prefs.adaptive_priority {
            let runner_prefs = Prefs {
                enabled: true,
                quota_opt_in: prefs.background_quota_percent.is_some(),
            };
            match resource_runner::spawn(
                runner_prefs,
                sender.receiver(),
                LinuxFactSource::new(ResourceConflicts::default()),
                NoopResourceBackend::default(),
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
        }
    }

    /// Posts the snapshot when the authoritative content changed since the last emit. Returns
    /// `Ok(false)` without building anything when no runner owns the stream.
    pub fn emit(&mut self, facts: &WmFacts) -> Result<bool, SnapshotError> {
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
            .map(|app| AppView {
                unit: app.unit.as_ref(),
                safety: app.safety,
                excluded: app.excluded,
                fullscreen_opt_out: app.fullscreen_opt_out,
                pid: None,
                windows: &app.windows,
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
