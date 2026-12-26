//! Settings writes and reactive reads on the settings control worker.
//!
//! A write is queued as a [`SettingsJob`] and the UI thread returns at once. The reply is adopted
//! in `poll_background`, in queue order, and the job's [`JobFollow`] runs then. Without a worker
//! (fixture runs, or a worker that could not start) the same job runs on the UI-side client, as it
//! did before the worker existed.

use std::sync::mpsc::TryRecvError;
use std::time::Instant;

use flamewm_api::OutputId;
use flamewm_api::display::Rotation;
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::settings::SettingValue;
use flamewm_settings_core::{ControlTransport, SettingsJob, run_settings_job_cached};

use crate::control::{SettingsReply, SettingsScope, SettingsWorker, SettingsWorkerEvent};
use crate::display_layout::{self, Arrangement};
use crate::fixture_transport::FIXTURE_ENV;
use crate::{SettingsApplication, control_error};

/// UI work that waits for a job's reply. It runs once the reply arrives.
pub(crate) enum JobFollow {
    None,
    /// A hotkey capture began: key handling arms now that its lease exists.
    ArmHotkey,
    /// A hotkey commit is in flight with key handling disarmed. A refused commit re-arms it, so
    /// the capture can be retried.
    CommitHotkey,
    /// A display arrangement was applied and automatically kept.
    Arrangement(Arrangement),
    Rotation(OutputId, Rotation),
    /// A keep landed. It takes the pending arrangement and rotation, and when a transaction was
    /// pending it saves the kept layout from the snapshot the keep's reply refreshed. `persist` is
    /// the decision taken before the job ran on this thread; a worker reply takes it again when it
    /// lands, because a keep queued before the begin's reply still has to save.
    KeepDisplay {
        persist: bool,
    },
    /// A managed media value moved from `previous` to `managed`. The old copy is released once
    /// no other setting names it.
    ReleaseManaged {
        key: String,
        previous: String,
        managed: String,
    },
    /// A panels read. It holds the panels before the read; an unchanged result needs no projection.
    PanelsRead(Option<PanelsSnapshot>),
}

/// A job queued on the worker and waiting for its reply.
pub(crate) struct PendingJob {
    seq: u64,
    follow: JobFollow,
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// A capture cancelled before its begin's reply lands must not re-arm key handling then, so
    /// every queued begin loses its arming follow. `submit_job` calls this for every cancel.
    pub(crate) fn disarm_pending_hotkey_arms(&mut self) {
        for pending in &mut self.pending_jobs {
            if matches!(pending.follow, JobFollow::ArmHotkey) {
                pending.follow = JobFollow::None;
            }
        }
        for (_, follow) in &mut self.deferred_writes {
            if matches!(follow, JobFollow::ArmHotkey) {
                *follow = JobFollow::None;
            }
        }
    }

    /// Starts the control worker for a live window. Fixture runs keep every write on the UI-side
    /// client.
    pub(crate) fn start_settings_worker(&mut self) {
        if std::env::var_os(FIXTURE_ENV).is_some() {
            return;
        }
        self.settings_worker_enabled = true;
        self.settings_worker = SettingsWorker::start().ok();
    }

    /// Queues one job. Without a worker the job runs on this thread and its result is returned now.
    ///
    /// While a drag write is unacknowledged, or an earlier job is still waiting behind one, the job
    /// waits in `deferred_writes` rather than racing the drag writer's own connection. It is
    /// submitted by [`Self::release_deferred_writes`] once the drag writer has acknowledged. The UI
    /// thread never waits for the writer.
    pub(crate) fn submit_job(&mut self, job: SettingsJob, follow: JobFollow) -> Result<(), String> {
        if matches!(job, SettingsJob::CancelHotkeyCapture) {
            self.disarm_pending_hotkey_arms();
        }
        self.show_planned(&follow);
        if !self.deferred_writes.is_empty() || !self.drag_pending.is_empty() {
            self.drag_flush_started.get_or_insert_with(Instant::now);
            self.deferred_writes.push_back((job, follow));
            return Ok(());
        }
        self.submit_job_now(job, follow)
    }

    /// Submits deferred writes, in arrival order, once no drag write is unacknowledged. Each one
    /// goes straight to the control worker. A failed submit is returned; the rest still go.
    pub(crate) fn release_deferred_writes(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        if !self.drag_pending.is_empty() {
            return errors;
        }
        self.drag_flush_started = None;
        while let Some((job, follow)) = self.deferred_writes.pop_front() {
            if let Err(error) = self.submit_job_now(job, follow) {
                errors.push(error);
            }
        }
        errors
    }

    /// Queues one job now, without the drag-write ordering check. `show_planned` ran when the job was
    /// first submitted, so it is not repeated here.
    pub(crate) fn submit_job_now(
        &mut self,
        job: SettingsJob,
        follow: JobFollow,
    ) -> Result<(), String> {
        if self.settings_worker.is_none() && self.settings_worker_enabled {
            self.settings_worker = SettingsWorker::start().ok();
        }
        if self.settings_worker.is_none() {
            let result = run_settings_job_cached(&mut self.client, job).map_err(control_error);
            return self.finish_job(follow, result);
        }
        self.job_seq += 1;
        let seq = self.job_seq;
        let queued = queued_settings(&job);
        let sent = self
            .settings_worker
            .as_ref()
            .is_some_and(|worker| worker.send(seq, job));
        if !sent {
            // The worker thread has exited. Its end arrives as an event that clears what it held.
            return self.finish_job(
                follow,
                Err("settings control worker stopped; retry the change".to_owned()),
            );
        }
        self.queued_settings
            .extend(queued.into_iter().map(|(key, value)| (seq, key, value)));
        self.pending_jobs.push_back(PendingJob { seq, follow });
        Ok(())
    }

    /// Queues the authoritative read of one section. Its reply is adopted, and projected, in
    /// `poll_background`. `Settings` reads have their own worker and go through
    /// [`Self::request_settings_refresh`]; this covers the other sections.
    pub(crate) fn request_section(&mut self, scope: SettingsScope) -> Result<(), String> {
        let (job, follow) = match scope {
            SettingsScope::Settings => (SettingsJob::RefreshSettings, JobFollow::None),
            SettingsScope::Displays => (SettingsJob::RefreshDisplays, JobFollow::None),
            SettingsScope::Shortcuts => (SettingsJob::RefreshShortcuts, JobFollow::None),
            SettingsScope::Panels => (
                SettingsJob::RefreshPanels,
                JobFollow::PanelsRead(self.client.panels().cloned()),
            ),
        };
        self.submit_job(job, follow)
    }

    /// Queues the authoritative read of every section, in the order the window projects them. Each
    /// reply is adopted and projected in `poll_background`, so the UI thread never waits on the bus.
    pub(crate) fn request_all_sections(&mut self) -> Result<(), String> {
        for scope in [
            SettingsScope::Settings,
            SettingsScope::Displays,
            SettingsScope::Shortcuts,
            SettingsScope::Panels,
        ] {
            self.request_section(scope)?;
        }
        Ok(())
    }

    /// Adopts every worker reply that has landed. Returns whether the document needs a settle, and
    /// the errors to show.
    pub(crate) fn poll_settings_jobs(&mut self) -> (bool, Vec<String>) {
        let mut changed = false;
        let mut errors = Vec::new();
        // A dialog that could not be presented reverts its transaction instead of leaving it live.
        if self.keep_dialog.get_mut().take_failed().is_some()
            && let Err(error) = self.submit_job(SettingsJob::RevertDisplayMode, JobFollow::None)
        {
            errors.push(error);
        }
        while let Some(event) = self.settings_worker.as_ref().map(SettingsWorker::try_recv) {
            match event {
                Ok(SettingsWorkerEvent::Done(reply)) => {
                    let (job_changed, error) = self.adopt_finished_job(*reply);
                    changed |= job_changed;
                    if let Some(error) = error {
                        errors.push(error);
                    }
                }
                Ok(SettingsWorkerEvent::Lost(message)) => {
                    // The optimistic values went with the worker: project the authoritative ones.
                    changed = true;
                    self.lose_settings_worker(
                        &format!("settings control unavailable: {message}"),
                        &mut errors,
                    );
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    changed = true;
                    self.lose_settings_worker(
                        "settings control worker stopped; the last change may not have applied",
                        &mut errors,
                    );
                    break;
                }
            }
        }
        (changed, errors)
    }

    /// Adopts one finished job: its follow-up is taken, the reply's state is adopted, and the
    /// follow-up completes. Returns whether the document needs a settle, and the error to show.
    fn adopt_finished_job(&mut self, reply: SettingsReply) -> (bool, Option<String>) {
        let mut follow = self.take_job_follow(reply.seq);
        // The keep's own reply clears the pending transaction, so whether one was pending is read
        // from the state that reply replaces. A keep clicked before the begin's or rotation's reply
        // landed found no transaction at queue time, and still saves the layout it kept.
        if let JobFollow::KeepDisplay { persist } = &mut follow {
            *persist = self.client.ui().pending_display_transaction.is_some();
        }
        self.queued_settings
            .retain(|(queued_seq, _, _)| *queued_seq != reply.seq);
        self.client.adopt_state(reply.state);
        let changed = match &follow {
            JobFollow::PanelsRead(before) => crate::runtime::panels_refresh_changed(
                SettingsScope::Panels,
                before.as_ref(),
                self.client.panels(),
            ),
            _ => true,
        };
        let error = self
            .finish_job(follow, reply.result.map_err(control_error))
            .err();
        (changed, error)
    }

    /// Takes the follow-up of the job `seq`. Replies arrive in queue order, so it is the oldest.
    fn take_job_follow(&mut self, seq: u64) -> JobFollow {
        match self
            .pending_jobs
            .iter()
            .position(|pending| pending.seq == seq)
            .and_then(|index| self.pending_jobs.remove(index))
        {
            Some(pending) => pending.follow,
            None => JobFollow::None,
        }
    }

    /// The worker has stopped: its queued jobs will never reply, so they are dropped and reported
    /// once. The next action starts a new worker.
    fn lose_settings_worker(&mut self, message: &str, errors: &mut Vec<String>) {
        self.settings_worker = None;
        self.queued_settings.clear();
        if !self.pending_jobs.is_empty() {
            let dropped = std::mem::take(&mut self.pending_jobs);
            for pending in &dropped {
                self.refuse_plan(&pending.follow);
            }
            errors.push(message.to_owned());
        }
        // A capture whose reply never comes must not leave key handling armed.
        self.hotkey_armed = false;
    }

    /// Applies a job's outcome to the UI. A refused write returns its error and leaves the UI
    /// otherwise unchanged.
    fn finish_job(&mut self, follow: JobFollow, result: Result<(), String>) -> Result<(), String> {
        match result {
            Ok(()) => self.complete_job(follow),
            Err(error) => {
                if matches!(follow, JobFollow::CommitHotkey) {
                    self.hotkey_armed = true;
                }
                self.refuse_plan(&follow);
                Err(error)
            }
        }
    }

    /// Shows the display plan a job sets, as soon as it is queued. A UI action that clears the plan
    /// (begin, revert, primary) then cannot be undone by this job's reply landing afterwards.
    fn show_planned(&mut self, follow: &JobFollow) {
        match follow {
            JobFollow::Arrangement(layout) => self.pending_arrangement = Some(layout.clone()),
            JobFollow::Rotation(output, rotation) => {
                self.pending_rotation = Some((output.clone(), *rotation));
            }
            _ => {}
        }
    }

    /// Clears the plan a refused or lost job showed, unless a later job has replaced it.
    fn refuse_plan(&mut self, follow: &JobFollow) {
        match follow {
            JobFollow::Arrangement(layout) if self.pending_arrangement.as_ref() == Some(layout) => {
                self.pending_arrangement = None;
            }
            JobFollow::Rotation(output, rotation)
                if self
                    .pending_rotation
                    .as_ref()
                    .is_some_and(|(pending, turn)| pending == output && turn == rotation) =>
            {
                self.pending_rotation = None;
            }
            _ => {}
        }
    }

    fn complete_job(&mut self, follow: JobFollow) -> Result<(), String> {
        match follow {
            JobFollow::None
            | JobFollow::CommitHotkey
            | JobFollow::PanelsRead(_)
            | JobFollow::Rotation(..) => Ok(()),
            JobFollow::Arrangement(layout) => {
                if self.pending_arrangement.as_ref() == Some(&layout) {
                    self.pending_arrangement = None;
                }
                let snapshot = self.client.displays().ok_or_else(|| {
                    "monitor layout kept, not saved: display state unavailable".to_owned()
                })?;
                // Save the authoritative post-Keep positions. A hotplug or a refused native
                // change must never replace the user's last known-good layout with a stale plan.
                if snapshot.pending.is_some()
                    || layout.outputs.iter().any(|placed| {
                        !snapshot.outputs.iter().any(|output| {
                            output.connected
                                && output.id == placed.id
                                && output.geometry.x == placed.after.x
                                && output.geometry.y == placed.after.y
                        })
                    })
                {
                    return Err("monitor layout kept, not saved: display positions changed".into());
                }
                display_layout::persist_kept(&layout, snapshot, None)
                    .map_err(|error| format!("monitor layout kept, not saved: {error}"))
            }
            JobFollow::ArmHotkey => {
                self.hotkey_armed = true;
                Ok(())
            }
            JobFollow::KeepDisplay { persist } => {
                let rotation = self.pending_rotation.take();
                let arrangement = self.pending_arrangement.take();
                if !persist {
                    return Ok(());
                }
                // A save failure is only a warning: the kept transaction already took effect.
                let Some(snapshot) = self.client.displays() else {
                    return Err(
                        "monitor layout kept, not saved: display state unavailable".to_owned()
                    );
                };
                let plan =
                    arrangement.unwrap_or_else(|| display_layout::current_arrangement(snapshot));
                let rotation = rotation
                    .as_ref()
                    .map(|(output, rotation)| (output, *rotation));
                match display_layout::persist_kept(&plan, snapshot, rotation) {
                    Ok(()) => Ok(()),
                    Err(error) => Err(format!("monitor layout kept, not saved: {error}")),
                }
            }
            JobFollow::ReleaseManaged {
                key,
                previous,
                managed,
            } => self.release_managed_copy(&key, &previous, &managed),
        }
    }

    /// Whether a hotkey capture is open or on its way: armed, leased on the worker, or begun by a
    /// job whose reply has not landed. A cancel is needed exactly then.
    pub(crate) fn hotkey_capture_open(&self) -> bool {
        self.hotkey_armed
            || self.client.ui().hotkey_capture_lease.is_some()
            || self
                .pending_jobs
                .iter()
                .any(|pending| matches!(pending.follow, JobFollow::ArmHotkey))
    }

    /// The latest queued value of `key`, while the write that carries it has no reply yet.
    pub(crate) fn queued_setting(&self, key: &str) -> Option<&SettingValue> {
        self.queued_settings
            .iter()
            .rev()
            .find(|(_, queued, _)| queued.as_str() == key)
            .map(|(_, _, value)| value)
    }
}

/// The settings a job writes, so reads made before its reply see them. Keys the job cannot name
/// (a section reset) are not listed; their reply settles the view.
fn queued_settings(job: &SettingsJob) -> Vec<(String, SettingValue)> {
    match job {
        SettingsJob::SetSetting { key, value } => vec![(key.clone(), value.clone())],
        SettingsJob::ApplySettings(changes) => changes
            .iter()
            .filter_map(|change| {
                change
                    .value
                    .clone()
                    .map(|value| (change.key.clone(), value))
            })
            .collect(),
        SettingsJob::SetTaskbarHeight(height) => vec![(
            "taskbarHeight".to_owned(),
            SettingValue::Integer(i64::from(*height)),
        )],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod keep_display_tests {
    use flamewm_api::display::{DisplaySnapshot, PendingModeChange};
    use flamewm_api::{ModeId, OutputId, TransactionId};
    use flamewm_control_core::ControlResponse;
    use flamewm_settings_core::{SettingsClient, SettingsState};

    use super::*;
    use crate::control::SettingsReply;
    use crate::test_transport::ScriptedTransport;

    /// The display state a reply carries back, with `pending` the transaction it leaves open.
    fn display_state(pending: Option<TransactionId>) -> SettingsState {
        let mut transport = ScriptedTransport::default();
        let snapshot = DisplaySnapshot {
            generation: 1,
            outputs: Vec::new(),
            pending: pending.map(|transaction| PendingModeChange {
                transaction,
                output: OutputId::new("DP-0"),
                mode: ModeId(1),
                deadline_ms: 0,
            }),
        };
        transport
            .responses
            .push_back(Ok(ControlResponse::Displays(snapshot)));
        let mut client = SettingsClient::new(transport);
        client
            .refresh_displays()
            .expect("scripted display snapshot");
        client.state()
    }

    #[test]
    fn a_keep_queued_before_the_begin_reply_still_saves_the_layout() {
        let mut app = SettingsApplication::new(ScriptedTransport::default());
        // The begin's reply lands first and leaves its transaction pending.
        app.pending_jobs.push_back(PendingJob {
            seq: 1,
            follow: JobFollow::None,
        });
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 1,
            result: Ok(()),
            state: display_state(Some(TransactionId(7))),
        });
        assert!(error.is_none());
        // The keep was queued before that reply, so the mirror showed no transaction then.
        app.pending_jobs.push_back(PendingJob {
            seq: 2,
            follow: JobFollow::KeepDisplay { persist: false },
        });
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 2,
            result: Ok(()),
            state: display_state(None),
        });
        // It saves anyway: the snapshot holds no output to save, which is how the attempt shows.
        assert!(error.is_some_and(|error| error.starts_with("monitor layout kept, not saved")));
    }

    #[test]
    fn a_keep_without_a_pending_transaction_saves_nothing() {
        let mut app = SettingsApplication::new(ScriptedTransport::default());
        app.pending_jobs.push_back(PendingJob {
            seq: 1,
            follow: JobFollow::KeepDisplay { persist: true },
        });
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 1,
            result: Ok(()),
            state: display_state(None),
        });
        assert!(error.is_none());
    }
}

#[cfg(test)]
mod hotkey_arm_tests {
    use flamewm_settings_core::SettingsClient;

    use super::*;
    use crate::control::SettingsReply;
    use crate::test_transport::ScriptedTransport;

    #[test]
    fn a_begin_reply_landing_after_a_focus_loss_cancel_leaves_the_recorder_disarmed() {
        let mut app = SettingsApplication::new(ScriptedTransport::default());
        // The begin is queued with its arming follow; a cancel (focus loss, or another control
        // clicked) queues behind it, and submit_job disarms the begin as it queues that cancel.
        app.pending_jobs.push_back(PendingJob {
            seq: 1,
            follow: JobFollow::ArmHotkey,
        });
        app.disarm_pending_hotkey_arms();
        app.pending_jobs.push_back(PendingJob {
            seq: 2,
            follow: JobFollow::None,
        });
        let idle = || SettingsClient::new(ScriptedTransport::default()).state();
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 1,
            result: Ok(()),
            state: idle(),
        });
        assert!(error.is_none());
        assert!(
            !app.hotkey_armed,
            "a late begin reply must not re-arm a cancelled capture"
        );
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 2,
            result: Ok(()),
            state: idle(),
        });
        assert!(error.is_none());
        assert!(!app.hotkey_armed);
    }

    #[test]
    fn a_begin_still_queued_arms_when_no_focus_loss_cancelled_it() {
        let mut app = SettingsApplication::new(ScriptedTransport::default());
        app.pending_jobs.push_back(PendingJob {
            seq: 1,
            follow: JobFollow::ArmHotkey,
        });
        let (_, error) = app.adopt_finished_job(SettingsReply {
            seq: 1,
            result: Ok(()),
            state: SettingsClient::new(ScriptedTransport::default()).state(),
        });
        assert!(error.is_none());
        assert!(app.hotkey_armed);
    }
}

#[cfg(test)]
mod startup_refresh_tests {
    use super::*;
    use crate::test_transport::ScriptedTransport;

    #[test]
    fn startup_refresh_queues_every_section_and_reads_nothing_on_the_ui_thread() {
        let mut app = SettingsApplication::new(ScriptedTransport::default());
        let (worker, queued) = SettingsWorker::detached();
        app.settings_worker = Some(worker);
        let mut document = crate::view::document().expect("compiled settings document");
        app.refresh(&mut document)
            .expect("startup refresh queues on the worker");
        let jobs: Vec<SettingsJob> = queued.try_iter().map(|(_, job)| job).collect();
        assert!(matches!(
            jobs.as_slice(),
            [
                SettingsJob::RefreshSettings,
                SettingsJob::RefreshDisplays,
                SettingsJob::RefreshShortcuts,
                SettingsJob::RefreshPanels,
            ]
        ));
        assert_eq!(app.pending_jobs.len(), 4);
        assert!(app.client().settings().is_none());
    }
}
