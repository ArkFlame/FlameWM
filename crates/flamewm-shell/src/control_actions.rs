//! J07 nonblocking control actions. The UI thread never calls
//! `ControlClient::call` directly: it enqueues onto the bounded
//! `ControlMutationQueue` owned by `MutationDispatcher` and returns
//! immediately. The worker owns its own control connection; results drain
//! via `wake_fd` on the reactor turn. Full/closed queue is a nonfatal
//! diagnostic (counter + stderr), never a panic or blocking call.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use flamewm_api::error::ErrorCode;
use flamewm_api::settings::SettingsSnapshot as ApiSettingsSnapshot;
use flamewm_api::system::SystemAction;
use flamewm_control_core::{ControlMutationQueue, ControlRequest, MutationLane};
use flamewm_control_dbus::MutationDispatcher;
use flamewm_weather::weather::WeatherSettings;

/// Result of a Start-menu launch, correlated back to the app that was asked
/// to start. `app` is the user-visible application name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartLaunchOutcome {
    Started {
        invocation: u64,
        app: String,
    },
    Failed {
        invocation: u64,
        app: String,
        message: String,
    },
}

/// One weather location pick: the settings transaction, the location it selects
/// (for the optimistic view), and how many times it was already resubmitted.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherPick {
    pub request: ControlRequest,
    pub settings: WeatherSettings,
    pub attempt: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WeatherPickOutcome {
    pub id: u64,
    pub pick: WeatherPick,
    /// The applied snapshot when the mutation succeeded (carries the new revision).
    pub result: Result<Option<ApiSettingsSnapshot>, ErrorCode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkSecretOutcome {
    pub id: u64,
    pub identity: (u64, u64),
    pub result: Result<(), ()>,
}

/// Result of one popup network action (Scan, Connect, Disconnect, Wi-Fi toggle). `message` is the
/// user-facing failure text ("Scan failed: ...") so the popup can show it instead of dropping it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkActionOutcome {
    pub id: u64,
    pub result: Result<(), String>,
}

thread_local! {
    // Reactor-thread only: enqueue and drain both run on the shell loop.
    // Queue ids correlate replies; invocation ids fence replies from older
    // Start-menu sessions after a close/reopen.
    static PENDING_LAUNCHES: RefCell<Vec<(u64, u64, String)>> = const { RefCell::new(Vec::new()) };
    static LAUNCH_OUTCOMES: RefCell<VecDeque<StartLaunchOutcome>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_NETWORK_SECRETS: RefCell<Vec<(u64, (u64, u64))>> = const { RefCell::new(Vec::new()) };
    static NETWORK_SECRET_OUTCOMES: RefCell<VecDeque<NetworkSecretOutcome>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_NETWORK_ACTIONS: RefCell<Vec<(u64, String)>> = const { RefCell::new(Vec::new()) };
    static NETWORK_ACTION_OUTCOMES: RefCell<VecDeque<NetworkActionOutcome>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_WEATHER_PICKS: RefCell<Vec<(u64, WeatherPick)>> = const { RefCell::new(Vec::new()) };
    static WEATHER_PICK_OUTCOMES: RefCell<VecDeque<WeatherPickOutcome>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_CLIPBOARD_LISTS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static CLIPBOARD_LIST_OUTCOMES: RefCell<VecDeque<Result<Vec<flamewm_api::clipboard::ClipboardHistoryEntry>, String>>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_WORKSPACE_REMOVALS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    // Window and workspace mutations whose rejection means the cached topology may be stale.
    static PENDING_STATE_SENSITIVE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    // Workspace activations in flight: (queue id, target index, already re-sent after a refetch).
    static PENDING_WORKSPACE_ACTIVATIONS: RefCell<Vec<(u64, usize, bool)>> = const { RefCell::new(Vec::new()) };
    // Index of an activation the WM rejected as stale; re-sent once with the refetched revision.
    static WORKSPACE_RETRY_AFTER_REFRESH: Cell<Option<usize>> = const { Cell::new(None) };
    // Queue id of the one `GetShellBootstrap` refetch in flight; later requests coalesce onto it.
    static SHELL_REFRESH_IN_FLIGHT: Cell<Option<u64>> = const { Cell::new(None) };
    // Volume, mute, brightness and Bluetooth requests whose failure must reach the desktop.
    static PENDING_FAILURE_NOTICES: RefCell<Vec<(u64, &'static str)>> = const { RefCell::new(Vec::new()) };
    static LAST_FAILURE_NOTICE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Shortest gap between two failure notifications for user actions. A device that keeps
/// failing (a stuck Bluetooth adapter, a dragged volume slider) must not flood the desktop.
const FAILURE_NOTICE_INTERVAL: Duration = Duration::from_secs(10);

const STALE_WORKSPACE_REMOVAL: &str = "The workspace list changed. Open the menu again and retry.";

fn workspace_removal_failure(code: Option<ErrorCode>, detail: &str) -> String {
    if code == Some(ErrorCode::StaleRevision) {
        STALE_WORKSPACE_REMOVAL.to_owned()
    } else {
        detail.to_owned()
    }
}

/// Report a removal rejected locally because the workspace menu is out of date.
pub fn notify_stale_workspace_removal() {
    notify_workspace_removal_failure(STALE_WORKSPACE_REMOVAL);
}

fn notify_workspace_removal_failure(message: &str) {
    notify_user_failure("Could not remove workspace", message);
}

fn notify_user_failure(summary: &str, message: &str) {
    let mut command = std::process::Command::new("notify-send");
    command
        .arg("--app-name=FlameWM")
        .arg("--")
        .arg(summary)
        .arg(message)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(error) =
        flamewm_integrations_linux::realtime::spawn_user_program_reaped(&mut command)
    {
        flamewm_api::diag_eprintln!("flamewm-shell: failure notification unavailable: {error}");
    }
}

/// Notification title for a user action whose failure the user must see, or `None` when the
/// action reports its failure elsewhere or is not a user-facing control.
fn failure_notice_title(request: &ControlRequest) -> Option<&'static str> {
    let ControlRequest::SystemAction { action, .. } = request else {
        return None;
    };
    match action {
        SystemAction::SetVolume(_) => Some("Could not change volume"),
        SystemAction::SetMute(_) => Some("Could not change mute"),
        SystemAction::SetBrightness(_) | SystemAction::SetOutputBrightness(_) => {
            Some("Could not change brightness")
        }
        SystemAction::SetBluetoothPowered { .. }
        | SystemAction::SetBluetoothDiscovering { .. }
        | SystemAction::BluetoothDevice(_) => Some("Could not change Bluetooth"),
        _ => None,
    }
}

/// Title for a user action with no more specific notice, so a rejected or dropped request is
/// never silent.
const GENERIC_ACTION_FAILURE: &str = "Could not complete the action";

/// User-facing text for a failed mutation. A stalled, lost or saturated service is transient: the
/// mutation worker rebuilds its bus link on a later attempt, so the text asks for a retry instead
/// of quoting the transport error. Other failures keep the service's own message.
fn user_failure_message(code: ErrorCode, detail: &str) -> String {
    match code {
        ErrorCode::Unavailable | ErrorCode::Timeout | ErrorCode::Busy => {
            "The desktop service is busy or not responding. Try again in a moment.".to_owned()
        }
        _ => detail.to_owned(),
    }
}

/// Show a failure notice unless one was shown less than [`FAILURE_NOTICE_INTERVAL`] ago.
/// Suppressed failures still reach the stderr diagnostic.
fn notify_action_failure(title: &'static str, message: &str) {
    let now = Instant::now();
    let due = LAST_FAILURE_NOTICE.with(|last| {
        let due = last
            .get()
            .is_none_or(|previous| now.duration_since(previous) >= FAILURE_NOTICE_INTERVAL);
        if due {
            last.set(Some(now));
        }
        due
    });
    if due {
        notify_user_failure(title, message);
    }
}

fn take_pending_failure_notice(id: u64) -> Option<&'static str> {
    PENDING_FAILURE_NOTICES.with(|pending| {
        let mut pending = pending.borrow_mut();
        let index = pending
            .iter()
            .position(|(pending_id, _)| *pending_id == id)?;
        Some(pending.swap_remove(index).1)
    })
}

fn take_pending_workspace_removal(id: u64) -> bool {
    PENDING_WORKSPACE_REMOVALS.with(|pending| {
        let mut pending = pending.borrow_mut();
        if let Some(index) = pending.iter().position(|pending_id| *pending_id == id) {
            pending.swap_remove(index);
            true
        } else {
            false
        }
    })
}

/// Enqueue a weather location settings transaction; its result is reported by
/// [`take_weather_pick_outcomes`]. Never blocks.
#[must_use]
pub fn enqueue_weather_pick(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    pick: WeatherPick,
) -> Option<u64> {
    let id = enqueue_action(dispatcher, pick.request.clone())?;
    PENDING_WEATHER_PICKS.with(|pending| pending.borrow_mut().push((id, pick)));
    Some(id)
}

#[must_use]
pub fn take_weather_pick_outcomes() -> Vec<WeatherPickOutcome> {
    WEATHER_PICK_OUTCOMES.with(|outcomes| outcomes.borrow_mut().drain(..).collect())
}

#[must_use]
pub fn enqueue_network_secret(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    identity: (u64, u64),
    request: ControlRequest,
) -> Option<u64> {
    let id = enqueue_action(dispatcher, request)?;
    PENDING_NETWORK_SECRETS.with(|pending| pending.borrow_mut().push((id, identity)));
    Some(id)
}

#[must_use]
pub fn take_network_secret_outcomes() -> Vec<NetworkSecretOutcome> {
    NETWORK_SECRET_OUTCOMES.with(|outcomes| outcomes.borrow_mut().drain(..).collect())
}

/// Enqueue a popup network action. `label` names the action in the failure text. A refused enqueue
/// is reported as an immediate failed outcome so the popup never drops it silently.
pub fn enqueue_network_action(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    label: &str,
    request: ControlRequest,
) {
    match enqueue_action(dispatcher, request) {
        Some(id) => {
            PENDING_NETWORK_ACTIONS
                .with(|pending| pending.borrow_mut().push((id, label.to_owned())));
        }
        None => NETWORK_ACTION_OUTCOMES.with(|outcomes| {
            outcomes.borrow_mut().push_back(NetworkActionOutcome {
                id: 0,
                result: Err(format!("{label} failed: control queue refused the request")),
            });
        }),
    }
}

/// Take the network action results recorded since the last call, oldest first.
#[must_use]
pub fn take_network_action_outcomes() -> Vec<NetworkActionOutcome> {
    NETWORK_ACTION_OUTCOMES.with(|outcomes| outcomes.borrow_mut().drain(..).collect())
}

/// Enqueue the clipboard history query on the control mutation queue. The reply is delivered by
/// [`take_clipboard_list_outcomes`] on a later tick, so the Super+Shift+V open path never waits on
/// a bus round trip. A refused enqueue becomes an immediate error outcome. Never blocks.
#[must_use]
pub fn enqueue_clipboard_list(dispatcher: Option<&Arc<MutationDispatcher>>) -> Option<u64> {
    if let Some(id) = enqueue_action(dispatcher, ControlRequest::ListClipboardHistory) {
        PENDING_CLIPBOARD_LISTS.with(|pending| pending.borrow_mut().push(id));
        Some(id)
    } else {
        CLIPBOARD_LIST_OUTCOMES.with(|outcomes| {
            outcomes
                .borrow_mut()
                .push_back(Err("clipboard history query was not submitted".to_owned()));
        });
        None
    }
}

/// Take the clipboard list results recorded since the last call, oldest first.
#[must_use]
pub fn take_clipboard_list_outcomes(
) -> Vec<Result<Vec<flamewm_api::clipboard::ClipboardHistoryEntry>, String>> {
    CLIPBOARD_LIST_OUTCOMES.with(|outcomes| outcomes.borrow_mut().drain(..).collect())
}

/// Forgets the clipboard list queries still in flight and any reply not yet taken. Call it when
/// the user clears the history: a reply to a query sent before the clear would otherwise refill
/// the popup with entries that were just removed. The late reply then finds no pending id and is
/// counted as a generic success.
pub fn discard_clipboard_lists() {
    PENDING_CLIPBOARD_LISTS.with(|pending| pending.borrow_mut().clear());
    CLIPBOARD_LIST_OUTCOMES.with(|outcomes| outcomes.borrow_mut().clear());
}

/// Enqueue a Start-menu launch and remember the app name against the queue
/// id so the matching result can be correlated. A refused enqueue is recorded
/// as an immediate failed outcome. Never blocks.
pub fn enqueue_start_launch(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    app: String,
    request: ControlRequest,
) -> u64 {
    static NEXT_INVOCATION: AtomicU64 = AtomicU64::new(1);
    let invocation = NEXT_INVOCATION.fetch_add(1, Ordering::Relaxed);
    match enqueue_action(dispatcher, request) {
        Some(id) => {
            PENDING_LAUNCHES.with(|pending| pending.borrow_mut().push((id, invocation, app)));
        }
        None => record_launch_outcome(StartLaunchOutcome::Failed {
            invocation,
            app,
            message: "control queue refused the launch request".to_owned(),
        }),
    }
    invocation
}

/// Take all launch outcomes recorded since the last call, oldest first.
#[must_use]
pub fn take_launch_outcomes() -> Vec<StartLaunchOutcome> {
    LAUNCH_OUTCOMES.with(|outcomes| outcomes.borrow_mut().drain(..).collect())
}

/// Select only the result belonging to the currently active Start launch.
/// Draining the queue first ensures stale completions cannot be replayed.
#[must_use]
pub fn matching_launch_outcome(
    outcomes: Vec<StartLaunchOutcome>,
    invocation: u64,
) -> Option<StartLaunchOutcome> {
    outcomes.into_iter().find(|outcome| match outcome {
        StartLaunchOutcome::Started { invocation: id, .. }
        | StartLaunchOutcome::Failed { invocation: id, .. } => *id == invocation,
    })
}

/// Pure mapping from a launch outcome to the Start error line: a failure
/// names the application, a success clears the line.
#[must_use]
pub fn start_error_after_launch(outcome: &StartLaunchOutcome) -> Option<String> {
    match outcome {
        StartLaunchOutcome::Started { .. } => None,
        StartLaunchOutcome::Failed { app, .. } => Some(format!("Could not start {app}")),
    }
}

fn record_launch_outcome(outcome: StartLaunchOutcome) {
    LAUNCH_OUTCOMES.with(|outcomes| outcomes.borrow_mut().push_back(outcome));
}

fn take_pending_launch(id: u64) -> Option<(u64, String)> {
    PENDING_LAUNCHES.with(|pending| {
        let mut pending = pending.borrow_mut();
        let index = pending
            .iter()
            .position(|(pending_id, _, _)| *pending_id == id)?;
        let (_, invocation, app) = pending.swap_remove(index);
        Some((invocation, app))
    })
}

/// Enqueue one control mutation; returns the queue id on success, `None`
/// on full/closed queue (counted, stderr diagnostic, loop survives).
#[allow(clippy::must_use_candidate)]
pub fn enqueue_action(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    request: ControlRequest,
) -> Option<u64> {
    enqueue_with_failure_notice(dispatcher, request, None)
}

/// Enqueue a mutation the user asked for directly (a shell control, an IPC request or a clipboard
/// choice). A failure with no notice of its own gets the generic one, so a rejected or dropped
/// request is never silent. Replies that another surface already shows (weather, network, launch,
/// clipboard list) keep to [`enqueue_action`].
#[allow(clippy::must_use_candidate)]
pub fn enqueue_user_action(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    request: ControlRequest,
) -> Option<u64> {
    enqueue_with_failure_notice(dispatcher, request, Some(GENERIC_ACTION_FAILURE))
}

fn enqueue_with_failure_notice(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    request: ControlRequest,
    fallback_title: Option<&'static str>,
) -> Option<u64> {
    let removing_workspace = matches!(&request, ControlRequest::RemoveWorkspace { .. });
    let state_sensitive = is_state_sensitive(&request);
    // A workspace removal has its own notice, so the fallback does not add a second one.
    let failure_title =
        failure_notice_title(&request).or(fallback_title.filter(|_| !removing_workspace));
    let activated_workspace = match &request {
        ControlRequest::ActivateWorkspace { index, .. } => Some(*index),
        _ => None,
    };
    let Some(dispatcher) = dispatcher else {
        action_fail_counter().increment();
        flamewm_api::diag_eprintln!(
            "flamewm-shell: mutation dropped: no control dispatcher (action unavailable)"
        );
        if removing_workspace {
            notify_workspace_removal_failure("The workspace service is unavailable. Try again.");
        }
        if let Some(title) = failure_title {
            notify_action_failure(title, "The control service is unavailable. Try again.");
        }
        return None;
    };
    let id = enqueue_on_queue(dispatcher.queue(), request);
    if let (true, Some(id)) = (state_sensitive, id) {
        PENDING_STATE_SENSITIVE.with(|pending| pending.borrow_mut().push(id));
    }
    if let Some(index) = activated_workspace {
        // A newer user activation supersedes a rejected one still waiting for its refetch.
        WORKSPACE_RETRY_AFTER_REFRESH.with(|slot| slot.set(None));
        if let Some(id) = id {
            PENDING_WORKSPACE_ACTIVATIONS
                .with(|pending| pending.borrow_mut().push((id, index, false)));
        }
    }
    if removing_workspace {
        if let Some(id) = id {
            PENDING_WORKSPACE_REMOVALS.with(|pending| pending.borrow_mut().push(id));
        } else {
            notify_workspace_removal_failure(
                "The workspace request could not be submitted. Try again.",
            );
        }
    }
    if let Some(title) = failure_title {
        match id {
            Some(id) => {
                PENDING_FAILURE_NOTICES.with(|pending| pending.borrow_mut().push((id, title)));
            }
            None => notify_action_failure(title, "The request could not be submitted. Try again."),
        }
    }
    id
}

/// Window and workspace mutations. Their cached inputs (`expected_revision`, window generation)
/// go stale whenever another actor changes the topology, so a rejection means the cache is behind.
fn is_state_sensitive(request: &ControlRequest) -> bool {
    matches!(
        request,
        ControlRequest::ActivateWindow(_)
            | ControlRequest::MinimizeWindow(_)
            | ControlRequest::RestoreWindow(_)
            | ControlRequest::CloseWindow(_)
            | ControlRequest::ActivateWorkspace { .. }
            | ControlRequest::InsertWorkspaceAfter { .. }
            | ControlRequest::RemoveWorkspace { .. }
            | ControlRequest::MoveWindowToWorkspace { .. }
            | ControlRequest::MoveWindowToOutput { .. }
    )
}

/// Ask the mutation worker for a fresh `GetShellBootstrap` snapshot. Requests coalesce onto the
/// one in flight, so a burst of rejections costs one round trip. Nonblocking; the answer is
/// applied by the drain (see [`drain_results_with_shell_refresh`]).
pub fn request_shell_refresh(dispatcher: Option<&Arc<MutationDispatcher>>) {
    if let Some(dispatcher) = dispatcher {
        request_shell_refresh_on_queue(dispatcher.queue());
    }
}

/// Queue-level half of [`request_shell_refresh`], so the coalescing is testable without a bus.
fn request_shell_refresh_on_queue(queue: &Arc<ControlMutationQueue>) {
    if SHELL_REFRESH_IN_FLIGHT.with(Cell::get).is_some() {
        return;
    }
    if let Some(id) = enqueue_on_queue(queue, ControlRequest::GetShellBootstrap) {
        SHELL_REFRESH_IN_FLIGHT.with(|slot| slot.set(Some(id)));
    }
}

fn take_pending_state_sensitive(id: u64) -> bool {
    PENDING_STATE_SENSITIVE.with(|pending| {
        let mut pending = pending.borrow_mut();
        if let Some(index) = pending.iter().position(|pending_id| *pending_id == id) {
            pending.swap_remove(index);
            true
        } else {
            false
        }
    })
}

/// Takes the workspace activation recorded for a queue id: its target index and whether it is
/// already the one retry. `None` for every other request.
fn take_pending_workspace_activation(id: u64) -> Option<(usize, bool)> {
    PENDING_WORKSPACE_ACTIVATIONS.with(|pending| {
        let mut pending = pending.borrow_mut();
        let index = pending
            .iter()
            .position(|(pending_id, _, _)| *pending_id == id)?;
        let (_, target, retried) = pending.swap_remove(index);
        Some((target, retried))
    })
}

/// The single retry of a workspace activation the WM rejected as stale: its target index and
/// the revision of the refetched snapshot. `None` when nothing was rejected, the refetch has no
/// workspace list, or the target no longer exists.
#[must_use]
fn workspace_retry_after_refresh(
    rejected: Option<usize>,
    snapshot: &crate::runtime::ShellSnapshot,
) -> Option<(usize, u64)> {
    let index = rejected?;
    let workspaces = snapshot.workspaces.as_ref()?;
    (index < workspaces.count).then_some((index, workspaces.revision))
}

/// Enqueues the one retry; its result is not retried again, so a stale answer cannot loop.
fn submit_workspace_retry(queue: &Arc<ControlMutationQueue>, index: usize, expected_revision: u64) {
    let request = ControlRequest::ActivateWorkspace {
        index,
        expected_revision,
    };
    if let Some(id) = enqueue_on_queue(queue, request) {
        PENDING_WORKSPACE_ACTIVATIONS.with(|pending| pending.borrow_mut().push((id, index, true)));
    }
}

/// Queue-level submit used by tests that cannot open a bus.
pub fn enqueue_on_queue(queue: &Arc<ControlMutationQueue>, request: ControlRequest) -> Option<u64> {
    let lane = MutationLane::for_request(&request);
    match queue.submit(lane, request) {
        Ok(id) => {
            action_ok_counter().increment();
            Some(id)
        }
        Err(error) => {
            action_fail_counter().increment();
            flamewm_api::diag_eprintln!(
                "flamewm-shell: mutation enqueue failed: {}",
                error.message
            );
            None
        }
    }
}

/// Nonblocking result drain for the reactor turn. Failures are nonfatal
/// diagnostics; the event loop survives either way.
pub fn drain_results(dispatcher: Option<&Arc<MutationDispatcher>>) {
    drain_results_with_settings(dispatcher, |_| {});
}

/// Drain the bounded mutation result queue on the reactor turn. Settings
/// mutation responses retain their typed snapshot and are handed to the shell
/// state owner; all other successful responses remain intentionally generic.
pub fn drain_results_with_settings(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    apply_settings: impl FnMut(ApiSettingsSnapshot),
) {
    drain_results_with_shell_refresh(dispatcher, apply_settings, |_| {});
}

/// [`drain_results_with_settings`] plus the shell-snapshot refetch: the answer to
/// [`request_shell_refresh`] is handed to `apply_shell_snapshot`, and a rejected window or
/// workspace mutation queues a refetch so the next click is judged against current state.
pub fn drain_results_with_shell_refresh(
    dispatcher: Option<&Arc<MutationDispatcher>>,
    mut apply_settings: impl FnMut(ApiSettingsSnapshot),
    mut apply_shell_snapshot: impl FnMut(crate::runtime::ShellSnapshot),
) {
    let Some(dispatcher) = dispatcher else {
        return;
    };
    while let Some(result) = dispatcher.try_recv_result() {
        if SHELL_REFRESH_IN_FLIGHT.with(Cell::get) == Some(result.id) {
            SHELL_REFRESH_IN_FLIGHT.with(|slot| slot.set(None));
            let rejected_workspace = WORKSPACE_RETRY_AFTER_REFRESH.with(Cell::take);
            let retry = match result.outcome {
                Ok(flamewm_control_core::ControlResponse::ShellBootstrap(bootstrap)) => {
                    let snapshot = crate::runtime::ShellSnapshot::from_bootstrap(bootstrap);
                    let retry = workspace_retry_after_refresh(rejected_workspace, &snapshot);
                    apply_shell_snapshot(snapshot);
                    retry
                }
                Ok(_) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: shell refresh reply had the wrong shape"
                    );
                    None
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: shell refresh failed: {}",
                        error.message
                    );
                    None
                }
            };
            if let Some((index, expected_revision)) = retry {
                submit_workspace_retry(dispatcher.queue(), index, expected_revision);
            }
            continue;
        }
        let state_sensitive = take_pending_state_sensitive(result.id);
        let failure = result.outcome.as_ref().err();
        if let Some(error) = failure.filter(|error| error.code == ErrorCode::StaleRevision) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: control request {} superseded: {}",
                result.id,
                error.message
            );
        }
        // A first activation rejected as stale is re-sent once after the refetch that the
        // state-sensitive branch below requests; the retry itself is never re-sent.
        if let (Some((index, false)), Some(_)) = (
            take_pending_workspace_activation(result.id),
            failure.filter(|error| error.code == ErrorCode::StaleRevision),
        ) {
            WORKSPACE_RETRY_AFTER_REFRESH.with(|slot| slot.set(Some(index)));
        }
        if let (true, Some(error)) = (state_sensitive, failure) {
            // The rejection means the cache is behind the WM: refetch so the next click is
            // judged against current state, and say why this one did not land.
            flamewm_api::diag_eprintln!(
                "flamewm-shell: window or workspace request {} rejected ({:?}): {}; \
                 refreshing state",
                result.id,
                error.code,
                error.message
            );
            request_shell_refresh(Some(dispatcher));
        }
        if take_pending_workspace_removal(result.id) {
            // A stale workspace removal keeps its notice: the user must reopen the menu and retry.
            if let Some(error) = failure {
                notify_workspace_removal_failure(&workspace_removal_failure(
                    Some(error.code),
                    &error.message,
                ));
            }
        }
        if let Some(title) = take_pending_failure_notice(result.id) {
            // `StaleRevision` is transient: a slider drag sends each step against the state of the
            // previous one, so a newer request supersedes a rejected one and no notice is due.
            if let Some(error) = failure.filter(|error| error.code != ErrorCode::StaleRevision) {
                notify_action_failure(title, &user_failure_message(error.code, &error.message));
            }
        }
        let clipboard_list = PENDING_CLIPBOARD_LISTS.with(|pending| {
            let mut pending = pending.borrow_mut();
            let position = pending.iter().position(|id| *id == result.id)?;
            pending.swap_remove(position);
            Some(())
        });
        if clipboard_list.is_some() {
            let outcome = match result.outcome {
                Ok(flamewm_control_core::ControlResponse::ClipboardHistory(entries)) => Ok(entries),
                Ok(_) => Err("clipboard history reply had the wrong shape".to_owned()),
                Err(error) => Err(error.message),
            };
            CLIPBOARD_LIST_OUTCOMES.with(|outcomes| outcomes.borrow_mut().push_back(outcome));
            continue;
        }
        let network_identity = PENDING_NETWORK_SECRETS.with(|pending| {
            let mut pending = pending.borrow_mut();
            let position = pending.iter().position(|(id, _)| *id == result.id)?;
            Some(pending.swap_remove(position).1)
        });
        let network_action = PENDING_NETWORK_ACTIONS.with(|pending| {
            let mut pending = pending.borrow_mut();
            let position = pending.iter().position(|(id, _)| *id == result.id)?;
            Some(pending.swap_remove(position).1)
        });
        if let Some(label) = network_action {
            NETWORK_ACTION_OUTCOMES.with(|outcomes| {
                outcomes.borrow_mut().push_back(NetworkActionOutcome {
                    id: result.id,
                    result: result
                        .outcome
                        .as_ref()
                        .map(|_| ())
                        .map_err(|error| format!("{label} failed: {}", error.message)),
                });
            });
        }
        let weather_pick = PENDING_WEATHER_PICKS.with(|pending| {
            let mut pending = pending.borrow_mut();
            let position = pending.iter().position(|(id, _)| *id == result.id)?;
            Some(pending.swap_remove(position).1)
        });
        if let Some(pick) = weather_pick {
            WEATHER_PICK_OUTCOMES.with(|outcomes| {
                outcomes.borrow_mut().push_back(WeatherPickOutcome {
                    id: result.id,
                    pick,
                    result: match &result.outcome {
                        Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => {
                            Ok(Some(snapshot.clone()))
                        }
                        Ok(_) => Ok(None),
                        Err(error) => Err(error.code),
                    },
                });
            });
        }
        if let Some(identity) = network_identity {
            NETWORK_SECRET_OUTCOMES.with(|outcomes| {
                outcomes.borrow_mut().push_back(NetworkSecretOutcome {
                    id: result.id,
                    identity,
                    result: result.outcome.as_ref().map(|_| ()).map_err(|_| ()),
                });
            });
        }
        let launch_outcome =
            take_pending_launch(result.id).map(|(invocation, app)| match &result.outcome {
                Ok(_) => StartLaunchOutcome::Started { invocation, app },
                Err(error) => StartLaunchOutcome::Failed {
                    invocation,
                    app,
                    message: error.message.clone(),
                },
            });
        match result.outcome {
            Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => {
                result_ok_counter().increment();
                apply_settings(snapshot);
            }
            Ok(_) => result_ok_counter().increment(),
            Err(error) => {
                result_err_counter().increment();
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: mutation {} failed: {}",
                    result.id,
                    error.message
                );
            }
        }
        if let Some(outcome) = launch_outcome {
            record_launch_outcome(outcome);
        }
    }
}

fn action_ok_counter() -> &'static flamewm_profiler::CounterPoint {
    static C: OnceLock<flamewm_profiler::CounterPoint> = OnceLock::new();
    C.get_or_init(|| flamewm_profiler::CounterPoint::new("shell.action.enqueue_ok"))
}

fn action_fail_counter() -> &'static flamewm_profiler::CounterPoint {
    static C: OnceLock<flamewm_profiler::CounterPoint> = OnceLock::new();
    C.get_or_init(|| flamewm_profiler::CounterPoint::new("shell.action.enqueue_fail"))
}

fn result_ok_counter() -> &'static flamewm_profiler::CounterPoint {
    static C: OnceLock<flamewm_profiler::CounterPoint> = OnceLock::new();
    C.get_or_init(|| flamewm_profiler::CounterPoint::new("shell.action.result_ok"))
}

fn result_err_counter() -> &'static flamewm_profiler::CounterPoint {
    static C: OnceLock<flamewm_profiler::CounterPoint> = OnceLock::new();
    C.get_or_init(|| flamewm_profiler::CounterPoint::new("shell.action.result_err"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use flamewm_control_core::{
        ControlMutationQueue, ControlMutationResult, ControlResponse, MutationLane,
    };

    fn production_source() -> &'static str {
        include_str!("control_actions.rs")
            .split_once("\n#[cfg(test)]\nmod tests")
            .map(|(source, _)| source)
            .expect("control action tests must have a production section")
    }

    #[test]
    fn user_failure_message_asks_for_retry_on_transport_errors_only() {
        let retry = "The desktop service is busy or not responding. Try again in a moment.";
        assert_eq!(
            user_failure_message(ErrorCode::Unavailable, "mutation worker bus unavailable"),
            retry
        );
        assert_eq!(user_failure_message(ErrorCode::Timeout, "stalled"), retry);
        assert_eq!(user_failure_message(ErrorCode::Busy, "queue full"), retry);
        assert_eq!(
            user_failure_message(ErrorCode::NotFound, "window is gone"),
            "window is gone"
        );
    }

    fn settings_result_fixture() -> ControlMutationResult {
        let mut snapshot = SettingsSnapshot::new(7);
        snapshot.values.insert(
            "audio.raise_maximum".to_owned(),
            SettingValue::Boolean(true),
        );
        ControlMutationResult {
            id: 11,
            lane: MutationLane::Settings,
            outcome: Ok(ControlResponse::Settings(snapshot)),
        }
    }

    #[test]
    fn discarded_clipboard_list_query_leaves_no_reply_to_apply() {
        PENDING_CLIPBOARD_LISTS.with(|pending| pending.borrow_mut().push(77));
        CLIPBOARD_LIST_OUTCOMES
            .with(|outcomes| outcomes.borrow_mut().push_back(Err("stale".to_owned())));
        discard_clipboard_lists();
        assert_eq!(take_clipboard_list_outcomes().len(), 0);
        PENDING_CLIPBOARD_LISTS.with(|pending| assert_eq!(pending.borrow().len(), 0));
    }

    #[test]
    fn stale_workspace_activation_retries_only_with_refetched_revision_and_existing_target() {
        let mut snapshot = crate::runtime::ShellSnapshot::default();
        snapshot.workspaces = Some(flamewm_api::workspace::WorkspaceSnapshot {
            revision: 9,
            count: 4,
            active_index: 0,
            last_index: None,
            names: Vec::new(),
            occupancy: Vec::new(),
        });
        assert_eq!(
            workspace_retry_after_refresh(Some(2), &snapshot),
            Some((2, 9))
        );
        assert_eq!(workspace_retry_after_refresh(Some(4), &snapshot), None);
        assert_eq!(workspace_retry_after_refresh(None, &snapshot), None);
        assert_eq!(
            workspace_retry_after_refresh(Some(0), &crate::runtime::ShellSnapshot::default()),
            None
        );
    }

    // FAILURE PATH: with no control dispatcher the popup action is not dropped; it becomes a
    // visible failed outcome naming the action.
    #[test]
    fn network_action_without_dispatcher_reports_failure_outcome() {
        let _ = take_network_action_outcomes();
        enqueue_network_action(
            None,
            "Scan",
            ControlRequest::SystemAction {
                action: flamewm_api::system::SystemAction::Scan,
                expected_revision: 0,
            },
        );
        let outcomes = take_network_action_outcomes();
        assert_eq!(outcomes.len(), 1);
        let message = outcomes[0].result.as_ref().expect_err("must be a failure");
        assert!(message.starts_with("Scan failed"), "{message}");
    }

    #[test]
    fn workspace_removal_failure_retains_actionable_errors() {
        assert_eq!(
            workspace_removal_failure(Some(ErrorCode::IoFailure), "Free disk space and try again."),
            "Free disk space and try again."
        );
        assert!(
            workspace_removal_failure(Some(ErrorCode::StaleRevision), "stale")
                .contains("Open the menu again")
        );
    }

    #[test]
    fn workspace_removal_results_are_matched_by_request_id_once() {
        PENDING_WORKSPACE_REMOVALS.with(|pending| pending.borrow_mut().extend([41, 42]));
        assert!(!take_pending_workspace_removal(40));
        assert!(take_pending_workspace_removal(42));
        assert!(!take_pending_workspace_removal(42));
        assert!(take_pending_workspace_removal(41));
    }

    #[test]
    fn enqueue_returns_immediately_and_full_is_nonfatal() {
        let queue = Arc::new(ControlMutationQueue::new(1));
        let first = enqueue_on_queue(&queue, ControlRequest::Ping);
        assert!(first.is_some());
        let second = enqueue_on_queue(&queue, ControlRequest::Ping);
        assert!(
            second.is_none(),
            "full queue must be nonfatal None, not panic"
        );
        assert_eq!(queue.pending_len(), 1, "full entry retained, not dropped");
    }

    #[test]
    fn only_window_and_workspace_mutations_are_state_sensitive() {
        assert!(is_state_sensitive(&ControlRequest::ActivateWorkspace {
            index: 1,
            expected_revision: 3,
        }));
        assert!(is_state_sensitive(&ControlRequest::InsertWorkspaceAfter {
            index: 0,
            expected_revision: 3,
        }));
        assert!(is_state_sensitive(&ControlRequest::RemoveWorkspace {
            index: 2,
            expected_revision: 3,
        }));
        assert!(!is_state_sensitive(&ControlRequest::Ping));
        assert!(!is_state_sensitive(&ControlRequest::GetShellBootstrap));
        assert!(!is_state_sensitive(&ControlRequest::GetWorkspaces));
    }

    #[test]
    fn state_sensitive_result_is_consumed_once_by_id() {
        PENDING_STATE_SENSITIVE.with(|pending| pending.borrow_mut().extend([51, 52]));
        assert!(!take_pending_state_sensitive(50));
        assert!(take_pending_state_sensitive(52));
        assert!(!take_pending_state_sensitive(52));
        assert!(take_pending_state_sensitive(51));
    }

    #[test]
    fn shell_refresh_requests_coalesce_onto_one_in_flight_fetch() {
        SHELL_REFRESH_IN_FLIGHT.with(|slot| slot.set(None));
        let queue = Arc::new(ControlMutationQueue::new(4));
        request_shell_refresh_on_queue(&queue);
        request_shell_refresh_on_queue(&queue);
        assert_eq!(queue.pending_len(), 1, "a burst costs one bootstrap fetch");
        assert!(SHELL_REFRESH_IN_FLIGHT.with(Cell::get).is_some());
        SHELL_REFRESH_IN_FLIGHT.with(|slot| slot.set(None));
    }

    #[test]
    fn missing_dispatcher_is_a_diagnosed_none_not_a_silent_drop() {
        let request = ControlRequest::Ping;
        assert_eq!(enqueue_action(None, request), None);
    }

    #[test]
    fn red_t06_settings_mutation_result_requires_direct_snapshot_application() {
        // RED(T06): the current drain path matches Ok(_) and discards this
        // Settings snapshot instead of handing it to the shell state owner.
        let result = settings_result_fixture();
        assert!(matches!(
            result.outcome,
            Ok(ControlResponse::Settings(snapshot))
                if snapshot.revision == 7
                    && snapshot.values.get("audio.raise_maximum")
                        == Some(&SettingValue::Boolean(true))
        ));
        assert!(
            production_source().contains("ControlResponse::Settings"),
            "T06 RED: drain_results must consume Settings(snapshot) directly; current mutation only logs generic Ok(_)"
        );
    }

    #[test]
    fn red_start_launch_failure_sets_error_and_success_clears_it() {
        // Launch failure must surface as Start error state; success clears it.
        let failed = StartLaunchOutcome::Failed {
            invocation: 1,
            app: "Calculator".to_owned(),
            message: "exec failed".to_owned(),
        };
        assert_eq!(
            start_error_after_launch(&failed),
            Some("Could not start Calculator".to_owned()),
            "a failed launch must set the Start error message"
        );
        let started = StartLaunchOutcome::Started {
            invocation: 2,
            app: "Calculator".to_owned(),
        };
        assert_eq!(
            start_error_after_launch(&started),
            None,
            "a successful launch must clear the Start error message"
        );
    }

    #[test]
    fn stale_out_of_order_launch_results_do_not_match_active_invocation() {
        let outcomes = vec![
            StartLaunchOutcome::Failed {
                invocation: 1,
                app: "Old app".to_owned(),
                message: "old failure".to_owned(),
            },
            StartLaunchOutcome::Started {
                invocation: 2,
                app: "Current app".to_owned(),
            },
        ];
        let current = matching_launch_outcome(outcomes, 2).expect("current result is retained");
        assert!(matches!(
            current,
            StartLaunchOutcome::Started { invocation: 2, .. }
        ));
        assert!(matching_launch_outcome(
            vec![StartLaunchOutcome::Failed {
                invocation: 1,
                app: "Old app".to_owned(),
                message: "old failure".to_owned(),
            }],
            2,
        )
        .is_none());
    }
}
