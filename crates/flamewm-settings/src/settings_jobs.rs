//! Settings writes and reactive reads on the settings control worker.
//!
//! A write is queued as a [`SettingsJob`] and the UI thread returns at once. The reply is adopted
//! in `poll_background`, in queue order, and the job's [`JobFollow`] runs then. Without a worker
//! (fixture runs, or a worker that could not start) the same job runs on the UI-side client, as it
//! did before the worker existed.

use std::sync::mpsc::TryRecvError;

use flamewm_api::OutputId;
use flamewm_api::display::Rotation;
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::settings::SettingValue;
use flamewm_settings_core::{ControlTransport, SettingsJob, run_settings_job};

use crate::control::{SettingsScope, SettingsWorker, SettingsWorkerEvent};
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
    /// A display arrangement began. It is persisted only once it is kept.
    Arrangement(Arrangement),
    Rotation(OutputId, Rotation),
    /// A keep landed. It takes the pending arrangement and rotation, and when a transaction was
    /// pending it saves the kept layout from the snapshot the keep's reply refreshed.
    KeepDisplay { persist: bool },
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
    pub(crate) fn submit_job(&mut self, job: SettingsJob, follow: JobFollow) -> Result<(), String> {
        if self.settings_worker.is_none() && self.settings_worker_enabled {
            self.settings_worker = SettingsWorker::start().ok();
        }
        if self.settings_worker.is_none() {
            let result = run_settings_job(&mut self.client, job).map_err(control_error);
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

    /// Adopts every worker reply that has landed. Returns whether the document needs a settle, and
    /// the errors to show.
    pub(crate) fn poll_settings_jobs(&mut self) -> (bool, Vec<String>) {
        let mut changed = false;
        let mut errors = Vec::new();
        loop {
            let event = match self.settings_worker.as_ref() {
                Some(worker) => worker.try_recv(),
                None => break,
            };
            match event {
                Ok(SettingsWorkerEvent::Done(reply)) => {
                    let follow = self.take_job_follow(reply.seq);
                    self.queued_settings
                        .retain(|(queued_seq, _, _)| *queued_seq != reply.seq);
                    self.client.adopt_state(reply.state);
                    changed |= match &follow {
                        JobFollow::PanelsRead(before) => crate::runtime::panels_refresh_changed(
                            SettingsScope::Panels,
                            before.as_ref(),
                            self.client.panels(),
                        ),
                        _ => true,
                    };
                    let result = reply.result.map_err(control_error);
                    if let Err(error) = self.finish_job(follow, result) {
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
            self.pending_jobs.clear();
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
                Err(error)
            }
        }
    }

    fn complete_job(&mut self, follow: JobFollow) -> Result<(), String> {
        match follow {
            JobFollow::None | JobFollow::CommitHotkey | JobFollow::PanelsRead(_) => Ok(()),
            JobFollow::ArmHotkey => {
                self.hotkey_armed = true;
                Ok(())
            }
            JobFollow::Arrangement(layout) => {
                self.pending_arrangement = Some(layout);
                Ok(())
            }
            JobFollow::Rotation(output, rotation) => {
                self.pending_rotation = Some((output, rotation));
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
                    Ok(_) => Ok(()),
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
