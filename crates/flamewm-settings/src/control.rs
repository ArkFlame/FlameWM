use std::os::fd::RawFd;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::{ErrorCode, FlameResult};
use flamewm_api::settings::SettingValue;
use flamewm_control_core::{ControlError, ControlRequest, ControlResponse};
use flamewm_control_dbus::{ControlClient, ControlSignalClient};
use flamewm_control_wire::ControlSignal;
use flamewm_dbus_reactor::BusKind;
use flamewm_settings_core::{
    ControlTransport, DragWriteOutcome, DragWriteQueue, SettingsClient, apply_drag_batch,
};

use crate::file_chooser::publish_background_completion;

/// Bound on one request from the Settings UI thread. A service that does not answer inside it is
/// reported unavailable rather than frozen on for the 10 s background default.
const SETTINGS_CALL_TIMEOUT: Duration = Duration::from_millis(500);

/// After a request finds the service unavailable, requests fail fast for this window instead of
/// waiting again on every click.
const SETTINGS_DOWN_WINDOW: Duration = Duration::from_secs(2);

pub struct SettingsControl {
    client: ControlClient,
    /// Set while the service is considered down; requests before it passes return at once.
    down_until: Option<Instant>,
}

impl SettingsControl {
    pub fn connect_session() -> FlameResult<Self> {
        Ok(Self {
            client: ControlClient::connect(BusKind::Session)?,
            down_until: None,
        })
    }
}

impl ControlTransport for SettingsControl {
    fn call(&mut self, request: ControlRequest) -> Result<ControlResponse, ControlError> {
        let now = Instant::now();
        if self.down_until.is_some_and(|until| now < until) {
            return Err(ControlError {
                name: flamewm_control_core::error_name(ErrorCode::Unavailable),
                code: ErrorCode::Unavailable,
                message: "control service unavailable, retrying shortly".to_owned(),
            });
        }
        let outcome = self
            .client
            .call_with_timeout(&request, SETTINGS_CALL_TIMEOUT);
        self.down_until = match &outcome {
            Err(error) if error.code == ErrorCode::Unavailable => Some(now + SETTINGS_DOWN_WINDOW),
            _ => None,
        };
        outcome
    }
}

/// Session-bus connection that receives Flame Control change signals. It is receive-only: its
/// descriptor is registered with the UI reactor, which calls [`SettingsSignals::drain`] when the
/// bus becomes readable. No timer or per-frame polling is involved.
pub struct SettingsSignals {
    client: ControlSignalClient,
}

impl SettingsSignals {
    pub fn connect_session() -> FlameResult<Self> {
        Ok(Self {
            client: ControlSignalClient::connect_session()?,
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

    /// Blocks for the next reply up to `timeout`. `None` on timeout or once the writer has exited.
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<DragWriteReply> {
        self.replies.recv_timeout(timeout).ok()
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
