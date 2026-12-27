use std::os::fd::RawFd;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use flamewm_api::FlameResult;
use flamewm_api::settings::SettingValue;
use flamewm_control_core::{
    ControlError, ControlRequest, ControlResponse, IFACE_DISPLAYS, IFACE_PANELS, IFACE_SETTINGS,
    IFACE_SHORTCUTS,
};
use flamewm_control_dbus::{ControlClient, ControlSignalClient};
use flamewm_control_wire::ControlSignal;
use flamewm_dbus_reactor::BusKind;
use flamewm_settings_core::{
    ControlTransport, DragWriteOutcome, DragWriteQueue, SettingsClient, SettingsJob, SettingsState,
    apply_drag_batch, run_settings_job,
};

use crate::file_chooser::publish_background_completion;

pub struct SettingsControl {
    client: ControlClient,
}

impl SettingsControl {
    pub fn connect_session() -> FlameResult<Self> {
        Ok(Self {
            client: ControlClient::connect(BusKind::Session)?,
        })
    }
}

impl ControlTransport for SettingsControl {
    /// Every caller runs on a background thread (drag writer, settings refresh, preview start), so
    /// the default 10 s bound applies. A shorter bound would turn a slow but applied request into a
    /// reported failure, and a retry would then apply it twice (for example a second preview).
    fn call(&mut self, request: ControlRequest) -> Result<ControlResponse, ControlError> {
        self.client.call(&request)
    }
}

/// Session-bus connection that receives Flame Control change signals. It is receive-only: its
/// descriptor is registered with the UI reactor, which calls [`SettingsSignals::drain`] when the
/// bus becomes readable. No timer or per-frame polling is involved.
pub struct SettingsSignals {
    client: ControlSignalClient,
}

impl SettingsSignals {
    /// Subscribes to exactly the signals [`reproject_scope`] acts on. The bus daemon drops the rest,
    /// so window, workspace, system and weather snapshots never wake the Settings process.
    pub fn connect_session() -> FlameResult<Self> {
        Ok(Self {
            client: ControlSignalClient::connect_session_scoped_signals(&[
                (IFACE_SETTINGS, "SettingsSnapshotChanged"),
                (IFACE_DISPLAYS, "DisplaysSnapshotChanged"),
                (IFACE_DISPLAYS, "DisplayTransactionChanged"),
                (IFACE_SHORTCUTS, "ShortcutsChanged"),
                (IFACE_PANELS, "PanelsSnapshotChanged"),
            ])?,
        })
    }

    /// Descriptor to register as a readable wake source. It stays owned by this value.
    #[must_use]
    pub fn raw_fd(&self) -> RawFd {
        self.client.watch().fd
    }

    /// Reads the queued bus messages once and forwards each change signal in arrival order.
    pub fn drain(&self, handler: impl FnMut(ControlSignal)) -> FlameResult<usize> {
        self.client.on_ready(handler)
    }
}

/// One item queued from the reactor-side drain for the Settings UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsWake {
    Signal(ControlSignal),
    /// The signal connection failed. Live updates stop; the window keeps working.
    Lost(String),
}

/// The authoritative section a bus signal makes stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    Settings,
    Displays,
    Shortcuts,
    Panels,
}

/// Revisions the Settings client has already projected. `None` means the section was never read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KnownRevisions {
    pub settings: Option<u64>,
    pub displays_generation: Option<u64>,
    pub shortcuts: Option<u64>,
    pub panels: Option<u64>,
}

/// Maps one bus signal to the single section it makes stale.
///
/// Returns `None` when the signal carries the revision already projected (for example the echo of
/// this client's own mutation) or when the signal is not a settings-facing change. The display
/// transaction signal carries no snapshot revision, so it always reprojects displays.
#[must_use]
pub fn reproject_scope(signal: &ControlSignal, known: KnownRevisions) -> Option<SettingsScope> {
    let stale = |projected: Option<u64>, incoming: u64| projected != Some(incoming);
    match signal {
        ControlSignal::SettingsSnapshotChanged { snapshot } => {
            stale(known.settings, snapshot.revision).then_some(SettingsScope::Settings)
        }
        ControlSignal::DisplaysSnapshotChanged { snapshot } => {
            stale(known.displays_generation, snapshot.generation).then_some(SettingsScope::Displays)
        }
        ControlSignal::DisplayTransactionChanged { .. } => Some(SettingsScope::Displays),
        ControlSignal::ShortcutsChanged { revision } => {
            stale(known.shortcuts, *revision).then_some(SettingsScope::Shortcuts)
        }
        ControlSignal::PanelsSnapshotChanged { snapshot } => {
            stale(known.panels, snapshot.revision).then_some(SettingsScope::Panels)
        }
        _ => None,
    }
}

/// How long a synchronous flush waits for the writer to go idle before it finishes the queue
/// on the UI thread.
pub(crate) const DRAG_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// What the drag writer thread publishes. `Unavailable` means the thread could not connect (or
/// lost its connection) and has stopped; the UI then finishes the queued writes synchronously.
/// `Idle` follows a batch's outcomes once no command is waiting, so a flush ends only after
/// every command sent before it has been answered.
#[derive(Debug, Clone, PartialEq)]
pub enum DragWriteReply {
    Outcome(DragWriteOutcome),
    Unavailable(String),
    Idle,
}

/// Off-thread writer for live slider drags. The thread opens its own control connection inside
/// itself, so only the channels and plain data cross threads.
pub struct DragWriter {
    commands: Sender<(String, SettingValue)>,
    replies: Receiver<DragWriteReply>,
}

impl DragWriter {
    pub fn start() -> Result<Self, String> {
        let (commands, command_rx) = mpsc::channel::<(String, SettingValue)>();
        let (reply_tx, replies) = mpsc::channel::<DragWriteReply>();
        thread::Builder::new()
            .name("flamewm-settings-drag-write".to_owned())
            .spawn(move || run_drag_writer(&command_rx, &reply_tx))
            .map_err(|error| format!("could not start drag writer: {error}"))?;
        Ok(Self { commands, replies })
    }

    /// Queues one write. `false` means the writer thread has already exited.
    #[must_use]
    pub fn send(&self, key: &str, value: SettingValue) -> bool {
        self.commands.send((key.to_owned(), value)).is_ok()
    }

    pub fn try_recv(&self) -> Result<DragWriteReply, TryRecvError> {
        self.replies.try_recv()
    }
}

#[cfg(test)]
impl DragWriter {
    /// A writer whose thread never replies. The channel ends are returned so the test keeps them
    /// alive: a dropped reply sender would read as a writer that exited, not one that is silent.
    pub(crate) fn silent_for_test() -> (
        Self,
        Sender<DragWriteReply>,
        Receiver<(String, SettingValue)>,
    ) {
        let (commands, command_rx) = mpsc::channel();
        let (reply_tx, replies) = mpsc::channel();
        (Self { commands, replies }, reply_tx, command_rx)
    }
}

fn run_drag_writer(commands: &Receiver<(String, SettingValue)>, replies: &Sender<DragWriteReply>) {
    let unavailable = |message: String| {
        publish_background_completion(replies, DragWriteReply::Unavailable(message));
    };
    let connection = match SettingsControl::connect_session() {
        Ok(connection) => connection,
        Err(error) => return unavailable(error.to_string()),
    };
    let mut client = SettingsClient::new(connection);
    if let Err(error) = client.refresh_settings() {
        return unavailable(format!("{}: {}", error.name, error.message));
    }
    let mut queue = DragWriteQueue::new(client.settings().map_or(0, |s| s.revision));
    let Ok(first) = commands.recv() else {
        return;
    };
    let mut next = Some(first);
    while let Some(first) = next.take() {
        // A synchronous control on the UI thread may have moved the revision since the last batch,
        // so each batch starts from the server's view. A failed read surfaces as a refused write.
        let _ = client.refresh_settings();
        let batch = std::iter::once(first).chain(commands.try_iter());
        for outcome in apply_drag_batch(&mut client, &mut queue, batch) {
            publish_background_completion(replies, DragWriteReply::Outcome(outcome));
        }
        // `Idle` only when nothing arrived during the batch; a late command is served first.
        match commands.try_recv() {
            Ok(late) => next = Some(late),
            Err(TryRecvError::Empty) => {
                publish_background_completion(replies, DragWriteReply::Idle);
                next = commands.recv().ok();
            }
            Err(TryRecvError::Disconnected) => return,
        }
    }
}

/// Reply the settings worker publishes after each job, in the order the jobs ran.
pub(crate) struct SettingsReply {
    pub(crate) seq: u64,
    pub(crate) result: Result<(), ControlError>,
    pub(crate) state: SettingsState,
}

/// What the settings worker publishes: a finished job, or why it stopped.
pub(crate) enum SettingsWorkerEvent {
    /// Boxed: a reply carries a whole settings state, far larger than `Lost`.
    Done(Box<SettingsReply>),
    /// The worker could not connect and has stopped. The next action starts a new one.
    Lost(String),
}

/// Owns one control connection for the Settings UI's writes and reactive reads. Jobs run one at a
/// time in queue order, so a write never overtakes an earlier one. The UI thread queues jobs and
/// adopts the replies in `poll_background`; it never waits on the bus.
pub(crate) struct SettingsWorker {
    jobs: Sender<(u64, SettingsJob)>,
    replies: Receiver<SettingsWorkerEvent>,
    thread: thread::JoinHandle<()>,
}

impl SettingsWorker {
    pub(crate) fn start() -> Result<Self, String> {
        let (jobs, job_rx) = mpsc::channel::<(u64, SettingsJob)>();
        let (reply_tx, replies) = mpsc::channel::<SettingsWorkerEvent>();
        let thread = thread::Builder::new()
            .name("flamewm-settings-control".to_owned())
            .spawn(move || run_settings_worker(&job_rx, &reply_tx))
            .map_err(|error| format!("could not start settings control worker: {error}"))?;
        Ok(Self {
            jobs,
            replies,
            thread,
        })
    }

    /// Queues one job. `false` means the worker thread has exited.
    #[must_use]
    pub(crate) fn send(&self, seq: u64, job: SettingsJob) -> bool {
        self.jobs.send((seq, job)).is_ok()
    }

    pub(crate) fn try_recv(&self) -> Result<SettingsWorkerEvent, TryRecvError> {
        self.replies.try_recv()
    }

    /// Ends the worker after its queued jobs run, and waits for it. Used on exit, where a job
    /// queued last (the hotkey lease release) must finish before the process ends.
    pub(crate) fn shutdown(self) {
        let Self {
            jobs,
            replies,
            thread,
        } = self;
        drop(jobs);
        drop(replies);
        let _ = thread.join();
    }
}

#[cfg(test)]
impl SettingsWorker {
    /// A worker with no thread behind its job queue. Queued jobs land on the returned receiver, so a
    /// test can check what was queued without a bus.
    pub(crate) fn detached() -> (Self, Receiver<(u64, SettingsJob)>) {
        let (jobs, job_rx) = mpsc::channel::<(u64, SettingsJob)>();
        let (_reply_tx, replies) = mpsc::channel::<SettingsWorkerEvent>();
        let thread = thread::spawn(|| {});
        (
            Self {
                jobs,
                replies,
                thread,
            },
            job_rx,
        )
    }
}

fn run_settings_worker(jobs: &Receiver<(u64, SettingsJob)>, replies: &Sender<SettingsWorkerEvent>) {
    let connection = match SettingsControl::connect_session() {
        Ok(connection) => connection,
        Err(error) => {
            publish_background_completion(replies, SettingsWorkerEvent::Lost(error.to_string()));
            return;
        }
    };
    let mut client = SettingsClient::new(connection);
    while let Ok((seq, job)) = jobs.recv() {
        let result = run_settings_job(&mut client, job);
        let reply = SettingsReply {
            seq,
            result,
            state: client.state(),
        };
        publish_background_completion(replies, SettingsWorkerEvent::Done(Box::new(reply)));
    }
}

/// Reads the authoritative settings snapshot on a short-lived worker with its own control
/// connection, so a hung control bus cannot stall the reactor. The worker publishes one result.
pub(crate) fn spawn_settings_refresh()
-> Result<Receiver<Result<flamewm_api::settings::SettingsSnapshot, String>>, String> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("flamewm-settings-refresh".to_owned())
        .spawn(move || {
            let outcome = SettingsControl::connect_session()
                .map_err(|error| error.to_string())
                .and_then(|connection| {
                    let mut client = SettingsClient::new(connection);
                    client
                        .refresh_settings()
                        .map_err(|error| format!("{}: {}", error.name, error.message))?;
                    client
                        .settings()
                        .cloned()
                        .ok_or_else(|| "settings snapshot missing".to_owned())
                });
            publish_background_completion(&sender, outcome);
        })
        .map_err(|error| format!("could not start settings refresh: {error}"))?;
    Ok(receiver)
}

/// Result of one authoritative settings read.
pub(crate) type SettingsReadOutcome = Result<flamewm_api::settings::SettingsSnapshot, String>;

/// Long-lived settings read worker. It owns one control connection, opened on its first read, and
/// answers each queued request with a read. It stops after a failed connect or read, so the next
/// request starts a fresh worker and its connection.
pub(crate) struct SettingsRefresher {
    requests: Sender<Sender<SettingsReadOutcome>>,
}

impl SettingsRefresher {
    /// Starts the worker thread. It connects only when the first request arrives.
    pub(crate) fn start() -> Result<Self, String> {
        let (requests, request_rx) = mpsc::channel::<Sender<SettingsReadOutcome>>();
        thread::Builder::new()
            .name("flamewm-settings-refresh-worker".to_owned())
            .spawn(move || run_settings_refresher(&request_rx))
            .map_err(|error| format!("could not start settings refresh: {error}"))?;
        Ok(Self { requests })
    }

    /// Queues one read and returns the receiver for its result. `None` means the worker has
    /// stopped; the caller then starts a new one.
    pub(crate) fn request(&self) -> Option<Receiver<SettingsReadOutcome>> {
        let (reply, receiver) = mpsc::channel();
        self.requests.send(reply).ok()?;
        Some(receiver)
    }
}

fn run_settings_refresher(requests: &Receiver<Sender<SettingsReadOutcome>>) {
    let mut client: Option<SettingsClient<SettingsControl>> = None;
    while let Ok(first) = requests.recv() {
        // Requests queued while this read runs are answered by one shared read.
        let waiters: Vec<Sender<SettingsReadOutcome>> =
            std::iter::once(first).chain(requests.try_iter()).collect();
        let outcome = read_settings(&mut client);
        let failed = outcome.is_err();
        for waiter in &waiters {
            publish_background_completion(waiter, outcome.clone());
        }
        if failed {
            return;
        }
    }
}

fn read_settings(client: &mut Option<SettingsClient<SettingsControl>>) -> SettingsReadOutcome {
    if client.is_none() {
        let connection = SettingsControl::connect_session().map_err(|error| error.to_string())?;
        *client = Some(SettingsClient::new(connection));
    }
    let Some(client) = client.as_mut() else {
        return Err("settings connection missing".to_owned());
    };
    client
        .refresh_settings()
        .map_err(|error| format!("{}: {}", error.name, error.message))?;
    client
        .settings()
        .cloned()
        .ok_or_else(|| "settings snapshot missing".to_owned())
}

#[cfg(test)]
mod signal_tests {
    use flamewm_api::display::DisplaySnapshot;
    use flamewm_api::panels::PanelsSnapshot;
    use flamewm_api::settings::SettingsSnapshot;
    use flamewm_control_wire::ControlSignal;

    use super::{KnownRevisions, SettingsScope, reproject_scope};

    fn projected() -> KnownRevisions {
        KnownRevisions {
            settings: Some(7),
            displays_generation: Some(3),
            shortcuts: Some(4),
            panels: Some(5),
        }
    }

    fn scope_of(signal: &ControlSignal) -> Option<SettingsScope> {
        reproject_scope(signal, projected())
    }

    fn settings(revision: u64) -> ControlSignal {
        ControlSignal::SettingsSnapshotChanged {
            snapshot: SettingsSnapshot::new(revision),
        }
    }

    fn displays(generation: u64) -> ControlSignal {
        ControlSignal::DisplaysSnapshotChanged {
            snapshot: DisplaySnapshot {
                generation,
                outputs: Vec::new(),
                pending: None,
            },
        }
    }

    #[test]
    fn settings_signal_at_projected_revision_is_a_noop() {
        assert_eq!(scope_of(&settings(7)), None);
    }

    #[test]
    fn settings_signal_with_newer_revision_reprojects_only_settings() {
        assert_eq!(scope_of(&settings(8)), Some(SettingsScope::Settings));
    }

    #[test]
    fn displays_signal_at_projected_generation_is_a_noop() {
        assert_eq!(scope_of(&displays(3)), None);
    }

    #[test]
    fn displays_signal_with_new_generation_reprojects_displays() {
        assert_eq!(scope_of(&displays(4)), Some(SettingsScope::Displays));
    }

    #[test]
    fn display_transaction_signal_always_reprojects_displays() {
        let signal = ControlSignal::DisplayTransactionChanged {
            transaction: 9,
            state: "pending".to_owned(),
            deadline_ms: 0,
        };
        assert_eq!(scope_of(&signal), Some(SettingsScope::Displays));
    }

    #[test]
    fn shortcut_and_panel_revisions_gate_their_own_scope() {
        let same = ControlSignal::ShortcutsChanged { revision: 4 };
        let newer = ControlSignal::ShortcutsChanged { revision: 5 };
        assert_eq!(scope_of(&same), None);
        assert_eq!(scope_of(&newer), Some(SettingsScope::Shortcuts));

        let panels = ControlSignal::PanelsSnapshotChanged {
            snapshot: PanelsSnapshot {
                revision: 6,
                panels: Vec::new(),
                tasks: Vec::new(),
                pinned_apps: Vec::new(),
            },
        };
        assert_eq!(scope_of(&panels), Some(SettingsScope::Panels));
    }

    #[test]
    fn unprojected_sections_reproject_on_first_signal() {
        assert_eq!(
            reproject_scope(&settings(1), KnownRevisions::default()),
            Some(SettingsScope::Settings)
        );
    }

    #[test]
    fn unrelated_signals_never_reproject() {
        assert_eq!(scope_of(&ControlSignal::StartMenuToggleRequested), None);
        assert_eq!(
            scope_of(&ControlSignal::WorkspacesChanged { revision: 2 }),
            None
        );
    }
}
